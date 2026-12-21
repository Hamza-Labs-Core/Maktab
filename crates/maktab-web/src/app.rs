//! Leptos 0.8 CSR bilingual shell for the Maktab workspace, in the Maktab design language:
//! a 40px title bar (suite switcher, Ctrl+K command field, theme and language toggles)
//! over the document toolbar, workspace and status bar.
//!
//! Zero engine crates are linked here: the shell owns locale, accessibility landmarks,
//! keyboard/IME dispatch, local file picking/saving, and crash-recovery UX.

use crate::a11y::{FocusTarget, Landmark, LivePoliteness};
use crate::browser::{
    picker, picker_error, picker_result, save_to_handle, suggested_name, Candidate, Downloads,
    MAX_QUEUE,
};
use crate::commands::{
    dispatch_keyboard_shortcut, is_command_enabled, palette_matches, shortcut_key, shortcut_label,
    CommandId, KeyEventInput,
};
use crate::files::{PickerMode, SaveDestination, SaveOutcome};
use crate::font_cache::PackSource;
use crate::graphemes::{typed_surface_change, GraphemeIndex, Snap};
use crate::icons;
use crate::jadawel::formula_bar::FormulaBarState;
use crate::jadawel::grid::JadawelGridState;
use crate::jadawel::queue::{is_cell_block, SheetEffect, SheetInput, SheetKey};
use crate::jadawel::semantics::{
    announce_active_cell, announce_recalc_status, cell_dom_id, cell_state_label,
    project_accessible_rows_with_selection, sheet_edit_refusal,
};
use crate::jadawel::{a1_address, local_civil_date, parse_a1_jump};
use crate::locale::{format_localized_count, sanitize_display_filename, Locale, LocaleStrings};
use crate::nosos::document::Notice;
use crate::nosos::semantics::{self, Mode};
use crate::nosos::toolbar::RichToolbar;
use crate::nosos::{canvas_point, DraftReview, RichEditor, RichOverlay};
use crate::overlay::{is_rtl_text, Outcome, Reconciler};
use crate::recovery::DocSource;
use crate::regions::REGIONAL_TARGETS;
use crate::session::{InMemorySessionPort, Phase, PreparedSave, Route, SessionSupervisor};
use crate::suite::{SuiteApp, SUITE_APPS};
use crate::supervisor::EngineStatus;
use crate::theme::{Theme, THEME_STORAGE_KEY};
use crate::tooltip::{self, tip};
use crate::wathaeq::organizer::{
    delete_slot_count, handle_organizer_key_at, move_slot_earlier_at, move_slot_later_at,
    move_slot_to, redo_edit, rotate_slot_cw, undo_edit, OrganizerIntent,
};
use crate::wathaeq::search::WathaeqSearchState;
use crate::wathaeq::semantics::{format_page_position, format_partial_reason, PdfSemanticsStore};
use crate::wathaeq::viewer::{LinkActivation, PageNavOutcome, SummaryFollowup, WathaeqViewerState};
use crate::worker_host::{
    EngineEvent, EngineHost, EngineView, PdfHostEvent, SheetHostEvent, CANVAS_ID, SEMANTICS_ID,
};
use js_sys::Array;
use leptos::ev;
use leptos::html::{Button, Input, Textarea};
use leptos::prelude::*;
use maktab_protocol::web::frame::{CommandFamily, PdfEdit, PixelMode};
use maktab_protocol::web::pdf::{LinkKind, PageSlotId, PdfReadOnlyReason, UnlockInput};
use maktab_protocol::web::sheet::{CellValueState, GridEdit};
use maktab_protocol::web::{
    LocalFormat, RegionalCloudStatus, WebEngine, WebErrorCode, DEFAULT_SESSION_MEMORY_ALLOWANCE,
};
use maktab_protocol::HomeRegion;
use std::collections::VecDeque;
use std::rc::Rc;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::spawn_local;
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

/// What a command-palette entry runs. Every entry maps to an existing shell action.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PaletteAction {
    Command(CommandId),
    LaunchSign,
    NextQueuedFile,
    RetryDownload,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct PaletteItem {
    action: PaletteAction,
    label: String,
    shortcut: Option<&'static str>,
}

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

/// Root Leptos 0.8 CSR component for the anonymous Maktab web shell.
#[component]
pub fn AppShell() -> impl IntoView {
    let browser_prefs = browser_languages();
    let initial_supervisor =
        SessionSupervisor::mount(InMemorySessionPort::default(), None, &browser_prefs);
    let initial_locale = initial_supervisor.state().locale;
    apply_document_locale(initial_locale);

    let supervisor = StoredValue::new_local(initial_supervisor);
    let queue = StoredValue::new_local(VecDeque::<Candidate>::new());
    let active_handle = StoredValue::new_local(None::<JsValue>);
    let pending_index = StoredValue::new_local(None::<usize>);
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
    let (status_live, set_status_live) = signal(String::new());
    let (status_assertive, set_status_assertive) = signal(false);
    let saved_on_device = RwSignal::new(false);
    // The engine worker of the active document. It is started lazily, on first open.
    let engine_view = RwSignal::new(EngineView::default());
    let engine_host = StoredValue::new_local(EngineHost::new(move |view| engine_view.set(view)));
    let engine_session = StoredValue::new_local(None::<[u8; 16]>);
    // A document the engine edits in place: one paragraph at a time, under a native
    // textarea. The engine writes the file, so each acknowledged edit is followed by
    // an export that the session keeps for saving.
    let rich = RichEditor::new(engine_host);
    // A composition that ended on text the user was not looking at. It is kept here
    // until the user decides what to do with it.
    let ime_draft = RwSignal::new(None::<String>);
    let export_pending = StoredValue::new_local(None::<u32>);
    let export_tick = RwSignal::new(0u32);
    let engine_saved = RwSignal::new(true);
    let is_pdf_document = RwSignal::new(false);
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
    let pdf_dragged_slot = StoredValue::new_local(None::<PageSlotId>);
    let pdf_edit_pending = StoredValue::new_local(false);
    let is_sheet_document = RwSignal::new(false);
    let sheet_grid = RwSignal::new(JadawelGridState::default());
    let sheet_formula = RwSignal::new(FormulaBarState::default());
    let sheet_name_input = RwSignal::new(String::from("A1"));
    let sheet_zoom_input = RwSignal::new(String::from("100%"));
    let sheet_live = RwSignal::new(String::new());
    let sheet_formula_ref = NodeRef::<Input>::new();
    let sheet_inline_ref = NodeRef::<Input>::new();
    let sheet_grid_ref = NodeRef::<leptos::html::Div>::new();
    let initial_theme = initial_theme();
    apply_document_theme(initial_theme);
    let theme = RwSignal::new(initial_theme);
    let switcher_open = RwSignal::new(false);
    let palette_open = RwSignal::new(false);
    let palette_query = RwSignal::new(String::new());
    let palette_index = RwSignal::new(0_usize);
    let palette_input_ref = NodeRef::<Input>::new();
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
    Effect::new(move |_| apply_document_locale(locale.get()));
    Effect::new(move |_| apply_document_theme(theme.get()));
    Effect::new(move |_| {
        if palette_open.get() {
            request_animation_frame(move || {
                if let Some(input) = palette_input_ref.get_untracked() {
                    let _ = input.focus();
                }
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
    let restore_focus = move || {
        let previous = invoker.write_value().take();
        request_animation_frame(move || {
            if has_dirty_prompt.get_untracked() || phase.get_untracked() == Phase::Recovering {
                return;
            }
            // The user went on before this frame, for example into the Name Box: the focus
            // stays where they put it, and their next key goes there.
            let moved_on = document().active_element().is_some_and(|el| {
                el.is_connected()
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
            let id = if filename.with_untracked(Option::is_some) {
                semantics::textbox_id(engine_view.get_untracked().rich)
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
    };
    let announce_error = move |msg: String| {
        set_status_live.set(msg.clone());
        set_status_assertive.set(true);
        set_toast_message.set(Some(msg));
    };
    let render_pdf_tiles = move || {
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
            let (pw, ph) = viewer.active_page_device_size();
            cw = viewer.viewport_w.min(pw).max(1);
            ch = viewer.viewport_h.min(ph).max(1);
            tiles = viewer.plan_active_tiles();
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
            engine_host.get_value().pdf_render_tiles(tiles, cw, ch);
        }
    };
    let handle_page_nav = move |outcome: PageNavOutcome| match outcome {
        PageNavOutcome::Selected(idx) => {
            pdf_page_input.set(format_localized_count(locale.get_untracked(), idx + 1));
            render_pdf_tiles();
        }
        PageNavOutcome::NeedPageMeta(idx) => {
            engine_host.get_value().pdf_page_meta(idx as u32);
        }
        PageNavOutcome::Unchanged => {}
    };
    engine_host
        .get_value()
        .set_pdf_listener(move |event| match event {
            PdfHostEvent::Document(summary) => {
                let followup = pdf_viewer
                    .try_update(|viewer| viewer.on_summary(summary))
                    .unwrap_or(SummaryFollowup::None);
                match followup {
                    SummaryFollowup::NeedPageMetaBySlot(slot) => {
                        // Keep `pdf_edit_pending` armed until the by-slot lookup resolves
                        // the moved page's new index (or fails).
                        engine_host.get_value().pdf_page_meta_by_slot(slot);
                    }
                    SummaryFollowup::None => {
                        pdf_edit_pending.set_value(false);
                        if let Some(idx) =
                            pdf_viewer.with_untracked(WathaeqViewerState::active_page_index)
                        {
                            pdf_page_input
                                .set(format_localized_count(locale.get_untracked(), idx + 1));
                        }
                        // Render tiles for every Wathaeq session, including blank launcher docs
                        // (which keep `is_pdf_document == false` for `#editorSurface` while
                        // presenting frames exclusively through bounded PDF tiles).
                        render_pdf_tiles();
                    }
                }
            }
            PdfHostEvent::InspectFailed(_) => {
                pdf_edit_pending.set_value(false);
            }
            PdfHostEvent::PageMeta { index, page } => {
                let (selected, still_resolving) = pdf_viewer
                    .try_update(|viewer| {
                        let selected = viewer.on_page_meta(index as usize, page);
                        (selected, viewer.pending_page_slot.is_some())
                    })
                    .unwrap_or((false, false));
                if !still_resolving {
                    pdf_edit_pending.set_value(false);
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
                pdf_edit_pending.set_value(false);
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
                pdf_edit_pending.set_value(false);
                if code == WebErrorCode::Permission {
                    announce_error(strings.get_untracked().pdf_save_refused);
                }
            }
            PdfHostEvent::UnlockFailed(_) => {
                pdf_viewer.update(|v| v.password_error = true);
                announce_error(strings.get_untracked().pdf_password_wrong);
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
            PdfHostEvent::TileDiscarded => {
                pdf_viewer.update(WathaeqViewerState::record_stale_tile_discarded);
            }
            PdfHostEvent::Exported { format, bytes } => {
                let name = supervisor
                    .read_value()
                    .active_source()
                    .map(suggested_name)
                    .unwrap_or_else(|| format!("maktab-copy.{}", format.extension()));
                if downloads.offer(&bytes, &name, format.mime_type()).is_ok() {
                    let msg = strings.get_untracked().toast_download_offered;
                    set_status_live.set(msg.clone());
                    set_status_assertive.set(false);
                    set_toast_message.set(Some(msg));
                } else {
                    announce_error(strings.get_untracked().save_failed);
                }
            }
            PdfHostEvent::ExportFailed(code) => {
                let s = strings.get_untracked();
                if code == WebErrorCode::UnsafeExport || code == WebErrorCode::Permission {
                    pdf_viewer.update(|v| v.save_refused = true);
                    announce_error(s.pdf_save_refused);
                } else {
                    announce_error(s.save_failed);
                }
            }
            PdfHostEvent::WorkerRestarted => {
                pdf_edit_pending.set_value(false);
                pdf_viewer.update(WathaeqViewerState::on_worker_restarted);
                scrub_pdf_unlock_value();
            }
        });
    let is_element_focused = |id: &str| -> bool {
        web_sys::window()
            .and_then(|w| w.document())
            .and_then(|d| d.active_element())
            .is_some_and(|el| el.id() == id)
    };
    let focus_sheet_grid = move || {
        if let Some(grid_el) = sheet_grid_ref.get_untracked() {
            let _ = grid_el.focus();
        }
    };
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
    let show_sheet_draft = move |caret_end: bool| {
        let draft = sheet_formula.with_untracked(|f| f.draft.clone());
        for field in [
            sheet_inline_ref.get_untracked(),
            sheet_formula_ref.get_untracked(),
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
    };
    // The cell editor takes the focus inside the key press that opens it, so the browser
    // gives it the text of that key, accent or input method, and of every key after it.
    let open_sheet_editor = move || {
        let Some(input) = sheet_inline_ref.get_untracked() else {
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
    let sync_sheet_viewport = move || {
        let dark = theme.get_untracked() == Theme::Dark;
        let (view, at, zoom) = sheet_grid
            .try_update(|g| {
                g.dark = dark;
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
    };
    let apply_sheet_edit = move |edit: GridEdit| {
        if let Err(code) = engine_host.get_value().sheet_edit(edit.clone()) {
            announce_error(sheet_edit_refusal(&strings.get_untracked(), code));
            // An entry is kept for the user to correct, as if the worker had refused it.
            sheet_grid.update(|g| g.on_refused(vec![edit]));
        }
    };
    let run_sheet_effects = move |effects: Vec<SheetEffect>| {
        let mut sync = false;
        for effect in effects {
            match effect {
                SheetEffect::Held => {}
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
                SheetEffect::Apply(edit) => apply_sheet_edit(edit),
                SheetEffect::FocusEditor => open_sheet_editor(),
                SheetEffect::FocusGrid => focus_sheet_grid(),
                SheetEffect::ShowDraft => show_sheet_draft(true),
                SheetEffect::Save(format) => {
                    if engine_host.get_value().export(format).is_err() {
                        announce_error(strings.get_untracked().save_failed);
                    }
                }
                SheetEffect::ExportCsv(sheet) => {
                    if engine_host
                        .get_value()
                        .sheet_export_delimited(sheet, b',')
                        .is_err()
                    {
                        announce_error(strings.get_untracked().sheet_export_refused);
                    }
                }
                SheetEffect::FinishFirst => {
                    announce_error(strings.get_untracked().sheet_finish_first);
                    // Back to the open draft, which is kept as it is.
                    if sheet_formula.with_untracked(|f| f.inline_open) {
                        open_sheet_editor();
                    } else if let Some(bar) = sheet_formula_ref.get_untracked() {
                        let _ = bar.focus();
                    }
                }
                SheetEffect::Busy => announce_error(strings.get_untracked().sheet_busy),
            }
        }
        if sync {
            sync_sheet_viewport();
        }
    };
    // A question to the worker that is never answered must not stall the sheet. The
    // worker host restarts a worker that stops answering; if an answer is lost on the way
    // anyway, everything still open is asked again once nothing came back for a while.
    let sheet_answers = StoredValue::new(0u64);
    let watch_sheet = move || {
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
                let effects = sheet_step(sheet_grid, sheet_formula, |g, f| {
                    let mut out = g.repeat_requests();
                    out.extend(g.run(f, local_civil_date()));
                    out
                });
                run_sheet_effects(effects);
            },
            std::time::Duration::from_millis(SHEET_ANSWER_MS),
        );
    };
    // Every key, click and button that acts on the sheet goes through its queue, in the
    // order the user gave them. Returns whether the sheet used the input.
    let sheet_input = move |input: SheetInput| -> bool {
        let effects = sheet_step(sheet_grid, sheet_formula, |g, f| {
            g.input(f, input, local_civil_date())
        });
        let used = !effects.is_empty();
        run_sheet_effects(effects);
        watch_sheet();
        used
    };
    // The worker answered, or its edits moved on: run what can run now.
    let settle_sheet = move || {
        if !is_sheet_document.get_untracked() {
            return;
        }
        sheet_answers.update_value(|n| *n = n.wrapping_add(1));
        let (pending, stalled) = engine_host.get_value().sheet_edit_state();
        let room = engine_host.get_value().sheet_edit_room();
        let effects = sheet_step(sheet_grid, sheet_formula, |g, f| {
            let mut out = Vec::new();
            g.set_edit_room(room);
            if g.set_edit_state(f, pending, stalled) {
                out.push(SheetEffect::Sync);
            }
            out.extend(g.repeat_requests());
            out.extend(g.run(f, local_civil_date()));
            out
        });
        run_sheet_effects(effects);
        watch_sheet();
    };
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
    engine_host
        .get_value()
        .set_sheet_listener(move |event| match event {
            SheetHostEvent::Workbook(summary) => {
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
                let announcement = announce_active_cell(
                    loc,
                    patch.active_row_index,
                    patch.active_col_index,
                    &patch.active_display,
                    patch.active_state,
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
                announce_error(sheet_edit_refusal(&strings.get_untracked(), code));
                let refused = engine_host.get_value().take_refused_sheet_edits();
                sheet_grid.update(|g| g.on_refused(refused));
                settle_sheet();
            }
            SheetHostEvent::Exported { format, bytes } => {
                let base_name = supervisor
                    .read_value()
                    .active_source()
                    .map(suggested_name)
                    .unwrap_or_else(|| format!("maktab-copy.{}", format.extension()));
                let name = crate::files::sanitize_download_name(&base_name, format);
                if downloads.offer(&bytes, &name, format.mime_type()).is_ok() {
                    let msg = strings.get_untracked().toast_download_offered;
                    set_status_live.set(msg.clone());
                    set_status_assertive.set(false);
                    set_toast_message.set(Some(msg));
                } else {
                    announce_error(strings.get_untracked().save_failed);
                }
            }
            SheetHostEvent::ExportFailed(code) => {
                let s = strings.get_untracked();
                if code == WebErrorCode::UnsafeExport || code == WebErrorCode::Permission {
                    announce_error(s.sheet_export_refused);
                } else {
                    announce_error(s.save_failed);
                }
            }
            SheetHostEvent::Conflict => {
                sheet_grid.update(|g| g.recovery_conflict = true);
                announce_error(strings.get_untracked().sheet_conflict_banner);
            }
            SheetHostEvent::WorkerRestarted => {
                // An open draft stays open: it was never sent, so nothing is replayed.
                sheet_grid.update(JadawelGridState::on_worker_restarted);
            }
        });
    let apply_pdf_edit = move |edit: PdfEdit| {
        if pdf_edit_pending.get_value()
            || !pdf_viewer.with_untracked(WathaeqViewerState::can_organize)
        {
            return;
        }
        match engine_host.get_value().pdf_edit(edit) {
            Ok(()) => pdf_edit_pending.set_value(true),
            Err(WebErrorCode::Permission) => {
                announce_error(strings.get_untracked().pdf_save_refused);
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
    let sync = move || {
        let sup = supervisor.read_value();
        let st = sup.state();
        set_locale.set(st.locale);
        set_phase.set(st.phase);
        set_route.set(st.route);
        set_is_dirty.set(st.is_dirty());
        saved_on_device.set(st.saved_on_device());
        set_filename.set(sup.active_source().map(|s| s.display_name.clone()));
        closing.set(sup.pending_close());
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
                std::str::from_utf8(sup.draft_bytes()).unwrap_or_default()
            } else {
                ""
            };
            if editor_text.with_untracked(|last| last.as_str() != text) {
                set_editor_text.set(text.to_owned());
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
                let pdf_doc =
                    source.engine == WebEngine::Wathaeq && !source.original_bytes.is_empty();
                if is_pdf_document.get_untracked() != pdf_doc {
                    is_pdf_document.set(pdf_doc);
                }
                let sheet_doc =
                    source.engine == WebEngine::Jadawel && !source.original_bytes.is_empty();
                if is_sheet_document.get_untracked() != sheet_doc {
                    is_sheet_document.set(sheet_doc);
                }
                let text = source.can_edit_text()
                    && CommandFamily::of_engine(source.engine) == CommandFamily::Text;
                if engine_session.get_value() != Some(st.session) {
                    engine_session.set_value(Some(st.session));
                    pdf_edit_pending.set_value(false);
                    pdf_viewer.update(WathaeqViewerState::reset);
                    pdf_search.update(WathaeqSearchState::clear);
                    pdf_semantics.update(PdfSemanticsStore::clear);
                    pdf_page_input.set(String::new());
                    pdf_page_live.set(String::new());
                    scrub_pdf_unlock_value();
                    sheet_grid.update(JadawelGridState::reset);
                    sheet_formula.update(FormulaBarState::reset);
                    sheet_name_input.set(String::from("A1"));
                    sheet_zoom_input.set(String::from("100%"));
                    sheet_live.set(String::new());
                    rich.reset();
                    ime_draft.set(None);
                    export_pending.set_value(None);
                    let rtl = st.locale == Locale::Ar;
                    let document = if source.original_bytes.is_empty() {
                        if source.format == LocalFormat::Docx {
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
                if engine_session.get_value().is_some() {
                    engine_session.set_value(None);
                    rich.reset();
                    ime_draft.set(None);
                    export_pending.set_value(None);
                    pdf_edit_pending.set_value(false);
                    pdf_viewer.update(WathaeqViewerState::reset);
                    pdf_search.update(WathaeqSearchState::clear);
                    pdf_semantics.update(PdfSemanticsStore::clear);
                    scrub_pdf_unlock_value();
                    sheet_grid.update(JadawelGridState::reset);
                    sheet_formula.update(FormulaBarState::reset);
                    engine_host.get_value().close();
                }
            }
        }
    };
    let engine_status_text = move || {
        let view = engine_view.get();
        let s = strings.get();
        if !view.active {
            return String::new();
        }
        match view.status {
            EngineStatus::Starting => s.engine_starting,
            EngineStatus::LoadingFonts => s.engine_loading_fonts,
            EngineStatus::Opening => s.engine_opening,
            EngineStatus::Recovering => s.engine_recovering,
            EngineStatus::Ready => s.engine_ready,
            EngineStatus::FontsUnavailable => s.engine_fonts_unavailable,
            // The engine refused the file itself. Retrying cannot change that.
            EngineStatus::Stopped(WebErrorCode::Unsupported | WebErrorCode::Limit) => {
                s.engine_unreadable
            }
            EngineStatus::Stopped(_) => s.engine_stopped,
        }
    };
    let engine_retry = move |_: ev::MouseEvent| engine_host.get_value().retry();
    let engine_recover = move |_: ev::MouseEvent| {
        let host = engine_host.get_value();
        if engine_view.get_untracked().status.is_terminal() {
            // A stopped worker cannot take edits. Offer them as a local file instead.
            if let Some(bundle) = host.recovery_copy() {
                if downloads
                    .offer(&bundle, "maktab-recovery.bin", "application/octet-stream")
                    .is_err()
                {
                    set_status_live.set(strings.get_untracked().save_failed);
                    set_status_assertive.set(true);
                }
            }
        } else {
            host.recover_edits();
        }
    };
    let enabled = move |cmd| {
        // An edit still on its way to the engine is not in the file yet.
        let unsettled = cmd == CommandId::SaveCopy && {
            let view = engine_view.get_untracked();
            view.rich && (view.busy || rich.busy.get_untracked())
        };
        !busy.get_untracked()
            && !unsettled
            && is_command_enabled(
                cmd,
                supervisor
                    .read_value()
                    .command_context(is_composing.get_untracked()),
            )
    };
    let save_enabled = Memo::new(move |_| {
        export_tick.track();
        engine_view.track();
        rich.busy.track();
        phase.track();
        filename.track();
        has_dirty_prompt.track();
        busy.track();
        is_composing.track();
        enabled(CommandId::SaveCopy)
    });

    // Ask the engine for the file whenever the kept one is older than the document.
    let ensure_export = move || {
        if export_pending.get_value().is_some() {
            return;
        }
        let (stale, rev) = {
            let sup = supervisor.read_value();
            (sup.engine_draft_stale(), sup.state().rev)
        };
        if stale
            && engine_view.get_untracked().status == EngineStatus::Ready
            && engine_host.get_value().export_document()
        {
            export_pending.set_value(Some(rev));
        }
    };
    let on_engine_event = move |event: EngineEvent| {
        rich.event(&event);
        match event {
            EngineEvent::Advanced { .. } => {
                // A sheet or PDF edit is held by the worker only: the document has
                // unsaved work, and replacing or closing it asks first.
                let recorded = {
                    let mut sup = supervisor.write_value();
                    sup.record_engine_edit().is_ok() || sup.record_worker_edit().is_ok()
                };
                if recorded {
                    sync();
                }
                ensure_export();
            }
            EngineEvent::Exported(bytes) => {
                if let Some(rev) = export_pending.write_value().take() {
                    // A file of an older revision is dropped and asked for again.
                    let _ = supervisor.write_value().record_engine_draft(rev, bytes);
                }
                ensure_export();
            }
            EngineEvent::ExportFailed(_) => export_pending.set_value(None),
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
        rich.status(view);
        let changed = {
            let mut sup = supervisor.write_value();
            let was = sup.engine_writer();
            sup.set_engine_writer(view.rich);
            was != sup.engine_writer()
        };
        if changed {
            sync();
        }
        if view.status == EngineStatus::Ready {
            ensure_export();
        } else {
            // A restarted worker never answers the old request.
            export_pending.set_value(None);
        }
        engine_saved.set(!supervisor.read_value().engine_draft_stale());
        export_tick.update(|tick| *tick = tick.wrapping_add(1));
        // Edits moved on, or wait for the user's choice.
        settle_sheet();
    });
    Effect::new(move |_| {
        if engine_view.get().rich {
            set_is_composing.set(rich.composing.get());
        }
    });
    Effect::new(move |_| {
        let Some((notice, count)) = rich.notice.get() else {
            return;
        };
        let s = strings.get_untracked();
        if let Some(text) = semantics::notice_text(notice, &s, locale.get_untracked()) {
            // Said, not shown. A repeat differs by an invisible mark, so it is said again.
            let mark = if count % 2 == 0 { "" } else { "\u{200B}" };
            rich.said.set(format!("{text}{mark}"));
            return;
        }
        announce_error(match notice {
            Notice::Conflict => s.ime_conflict,
            Notice::TooLong => s.rich_too_long,
            _ => s.rich_rejected,
        });
    });
    let engine_mode = move || {
        let view = engine_view.get();
        semantics::mode(view.active, view.rich, editable.get())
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
            let extend = ev.shift_key();
            // The click takes its turn after what came before it. Only the worker can say
            // which cell is there; the queue keeps its turn until it does.
            let effects = sheet_step(sheet_grid, sheet_formula, |g, f| {
                g.viewport_w = rect.width().round().max(64.0) as u32;
                g.viewport_h = rect.height().round().max(64.0) as u32;
                g.input(f, SheetInput::Click { x, y, extend }, local_civil_date())
            });
            let finish_first = effects.contains(&SheetEffect::FinishFirst);
            run_sheet_effects(effects);
            if !finish_first {
                focus_sheet_grid();
            }
            return;
        }
        let view = engine_view.get_untracked();
        if view.rich {
            let (x, y) = canvas_point(&ev, view.scroll);
            rich.pointer(x, y);
        }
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
        let view = engine_view.get_untracked();
        if view.rich {
            let delta = ev.delta_y().clamp(-2000.0, 2000.0) as i32;
            engine_host
                .get_value()
                .scroll_to(view.scroll.saturating_add(delta));
        }
    };

    // Say whether anything is not part of the document yet, just before it may be
    // replaced or closed: then the user is asked first.
    let note_loose_work = move || {
        let view = engine_view.get_untracked();
        let loose = (is_sheet_document.get_untracked()
            && sheet_grid
                .with_untracked(|g| sheet_formula.with_untracked(|f| g.has_unfinished_input(f))))
            || pdf_edit_pending.get_value()
            || is_composing.get_untracked()
            || (view.active && (view.busy || view.drafts));
        supervisor.write_value().set_loose_work(loose);
    };
    let changed_document = move |handle| {
        downloads.clear();
        active_handle.set_value(handle);
        pending_index.set_value(None);
    };
    let activate = move |index: usize| {
        if !enabled(CommandId::OpenFile) {
            return;
        }
        let Some(item) = queue.with_value(|q| q.get(index).cloned()) else {
            return;
        };
        busy.set(true);
        spawn_local(async move {
            let source = item.load().await;
            busy.set(false);
            if !enabled(CommandId::OpenFile) {
                return;
            }
            note_loose_work();
            let opened = source.and_then(|src| supervisor.write_value().enqueue_sources([src]));
            if opened.is_ok() && supervisor.read_value().pending_replace().is_some() {
                // Keep the invoking control and its file alive if the user cancels.
                pending_index.set_value(Some(index));
            } else {
                queue.write_value().remove(index);
                if opened.is_ok() {
                    changed_document(item.handle);
                }
            }
            sync();
            if opened.is_err() {
                announce_error(strings.get_untracked().toast_unsupported);
                invoker.set_value(None);
                restore_focus();
            } else if pending_index.get_value().is_none() {
                invoker.set_value(None);
                restore_focus();
            }
        });
    };
    let ingest = move |files: Vec<Candidate>| {
        if !enabled(CommandId::OpenFile) || files.is_empty() {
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
            let mut admitted = false;
            for file in files {
                if queue.read_value().len() >= MAX_QUEUE {
                    break;
                }
                if file.admit(remaining).await.is_ok() {
                    remaining -= file.size();
                    queue.write_value().push_back(file);
                    admitted = true;
                }
            }
            busy.set(false);
            if admitted && enabled(CommandId::OpenFile) {
                activate(0);
            } else if admitted {
                sync();
            } else {
                announce_error(strings.get_untracked().toast_unsupported);
            }
        });
    };
    let ingest_list = move |files: web_sys::FileList, mode| {
        if files.length() as usize > MAX_QUEUE {
            announce_error(strings.get_untracked().toast_unsupported);
            return;
        }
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
            announce_error(strings.get_untracked().picker_failed);
        }
    };
    let trigger_open_picker = move || {
        if !enabled(CommandId::OpenFile) {
            return;
        }
        remember_focus();
        let Some(result) = picker("showOpenFilePicker", None) else {
            if let Some(input) = file_input_ref.get_untracked() {
                input.click();
            }
            return;
        };
        busy.set(true);
        spawn_local(async move {
            let mut files = Vec::new();
            let value = match picker_result(result).await {
                Ok(value) => value,
                Err(err) => {
                    busy.set(false);
                    report_picker_error(err);
                    return;
                }
            };
            let handles = Array::from(&value);
            if handles.length() as usize <= MAX_QUEUE {
                for handle in handles.iter() {
                    match Candidate::from_handle(handle).await {
                        Ok(item) => files.push(item),
                        Err(err) => {
                            busy.set(false);
                            report_picker_error(err);
                            return;
                        }
                    }
                }
            }
            if files.is_empty() {
                announce_error(strings.get_untracked().toast_unsupported);
            }
            busy.set(false);
            ingest(files);
        });
    };

    let trigger_save_copy = move || {
        if !enabled(CommandId::SaveCopy) {
            return;
        }
        remember_focus();
        if is_pdf_document.get_untracked() {
            if !pdf_viewer.with_untracked(WathaeqViewerState::can_export_copy) {
                pdf_viewer.update(|v| v.save_refused = true);
                announce_error(strings.get_untracked().pdf_save_refused);
                return;
            }
            if engine_host.get_value().export(LocalFormat::Pdf).is_err() {
                announce_error(strings.get_untracked().save_failed);
            }
            return;
        }
        if is_sheet_document.get_untracked() {
            let fmt = sheet_grid
                .with_untracked(|g| g.summary.as_ref().map(|s| s.source_format))
                .unwrap_or(LocalFormat::Xlsx);
            let export_fmt = if fmt == LocalFormat::Csv {
                LocalFormat::Csv
            } else {
                LocalFormat::Xlsx
            };
            // After everything typed before it.
            sheet_input(SheetInput::Save(export_fmt));
            return;
        }
        let Some(name) = supervisor.read_value().active_source().map(suggested_name) else {
            return;
        };
        // Input and drop sources have no handle to prove a chosen file is distinct.
        let selection = active_handle.get_value().and_then(|original| {
            picker("showSaveFilePicker", Some(&name)).map(|result| (original, result))
        });
        if let Some((original, result)) = selection {
            busy.set(true);
            spawn_local(async move {
                let result = match picker_result(result).await {
                    Ok(handle) => save_to_handle(supervisor, handle, original, is_composing).await,
                    Err(err) => {
                        busy.set(false);
                        report_picker_error(err);
                        return;
                    }
                };
                busy.set(false);
                sync();
                match result {
                    Err(SaveOutcome::RedirectedToCopy) => {
                        announce_error(strings.get_untracked().toast_redirected_copy)
                    }
                    Err(SaveOutcome::Failed(_)) => {
                        announce_error(strings.get_untracked().save_failed)
                    }
                    _ => {}
                }
            });
            return;
        }
        let prepared = supervisor
            .write_value()
            .prepare_save(SaveDestination::DownloadFallback);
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
            supervisor.write_value().complete_save(ticket, outcome);
        }
        sync();
    };
    let launch_named = move |engine, name: &'static str| {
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
    };
    let launch_engine_action = move |engine| launch_named(engine, default_app_filename(engine));
    let keep_editing_action = move || {
        if !enabled(CommandId::KeepEditing) {
            return;
        }
        if supervisor.read_value().active_source().is_none() {
            // A quick note is plain text. A new document comes from the app itself.
            launch_named(WebEngine::Nosos, "Untitled.txt");
        }
        // After the editor is on screen: a surface that is not shown takes no focus.
        request_animation_frame(move || {
            if engine_view.get_untracked().rich {
                rich.focus();
            } else if let Some(area) = editor_ref.get_untracked() {
                let _ = area.focus();
            }
        });
    };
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
    let commit_text = move |value: String| {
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
            announce_error(strings.get_untracked().save_failed);
        }
    };
    // Dropping pending edits puts the worker's text back into the editor, so the
    // shell and the preview agree again.
    let engine_discard = move |_: ev::MouseEvent| {
        if let Some(text) = engine_host.get_value().discard_edits() {
            surface_undoable.set_value(Some(text.clone()));
            commit_text(text);
        }
    };
    let engine_checkpoint = move |_: ev::MouseEvent| engine_host.get_value().checkpoint();
    // The reconciler decides whether an event commits. The committed value is the
    // whole surface text, and the engine receives its difference as one edit.
    let settle = move |outcome: Outcome, value: String| match outcome {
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
            announce_error(strings.get_untracked().ime_conflict);
        }
    };
    // One review bar for both surfaces: the caret overlay of a document edited in
    // place, and the plain text surface.
    let (rich_draft, rich_busy, rich_surface) = (rich.draft, rich.busy, rich.surface);
    let draft_shown = Signal::derive(move || {
        if engine_view.get().rich {
            rich_draft.get()
        } else {
            ime_draft.get()
        }
    });
    let draft_blocked = Signal::derive(move || {
        if engine_view.get().rich {
            rich_busy.get() || rich_surface.with(Option::is_none)
        } else {
            !editable.get() || is_composing.get()
        }
    });
    let apply_draft = move || {
        if engine_view.get_untracked().rich {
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
        if engine_view.get_untracked().rich {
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
    let close_to_launcher = move || {
        note_loose_work();
        let requested = supervisor.write_value().request_close();
        if requested.is_ok() && !supervisor.read_value().pending_close() {
            changed_document(None);
            invoker.set_value(None);
            restore_focus();
        }
        sync();
    };
    let on_back_to_launcher = move |ev: ev::MouseEvent| {
        ev.prevent_default();
        if !enabled(CommandId::BackToLauncher) {
            return;
        }
        remember_button(&ev);
        close_to_launcher();
    };
    let on_restart_recovery = move || {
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
    };
    let save_recovery = move || {
        if !enabled(CommandId::SaveRecoveryCopy) {
            return;
        }
        if let Ok(bundle) = supervisor.read_value().prepare_recovery_copy() {
            if downloads
                .offer(&bundle, "maktab-recovery.bin", "application/octet-stream")
                .is_err()
            {
                announce_error(strings.get_untracked().save_failed);
            }
        }
    };

    let toggle_theme = move || {
        let next = theme.get_untracked().toggle();
        theme.set(next);
        store_theme(next);
    };
    let open_palette = move || {
        if !enabled(CommandId::OpenCommandPalette) {
            return;
        }
        switcher_open.set(false);
        palette_query.set(String::new());
        palette_index.set(0);
        palette_open.set(true);
    };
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
        let s = strings.get();
        let query = palette_query.get();
        let mut items = Vec::new();
        let mut push = |action: PaletteAction, label: String| {
            let cmd = match action {
                PaletteAction::Command(cmd) => Some(cmd),
                PaletteAction::LaunchSign => Some(CommandId::LaunchEngine(WebEngine::Wathaeq)),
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
            PaletteAction::LaunchSign,
            format!("{} · {}", s.app_sign, s.type_sign),
        );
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
    let run_palette_action = move |action: PaletteAction| {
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
            PaletteAction::LaunchSign => launch_engine_action(WebEngine::Wathaeq),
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
    };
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
        on_cleanup(move || handle.remove());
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

    // Global keyboard shortcut listener respecting IME `isComposing`.
    {
        let handle = window_event_listener(ev::keydown, move |ev: ev::KeyboardEvent| {
            // The open palette owns the keyboard: its field handles keys itself.
            if palette_open.get_untracked() {
                return;
            }
            let composing = ev.is_composing()
                || is_composing.get_untracked()
                || pdf_search.with_untracked(|s| s.is_composing);
            let in_editor = web_sys::window()
                .and_then(|w| w.document())
                .and_then(|d| d.active_element())
                .is_some_and(|el| {
                    // Any field that takes text. With a document open no plain key starts
                    // an app at all: see `dispatch_keyboard_shortcut`.
                    el.id() == semantics::OVERLAY_ID
                        || el
                            .closest(
                                "input, textarea, select, \
                                 [contenteditable]:not([contenteditable='false'])",
                            )
                            .ok()
                            .flatten()
                            .is_some()
                });
            let ctx = supervisor.read_value().command_context(composing);
            let key_str = ev.key();
            let code = ev.code();
            // A shortcut letter is the same under an Arabic layout.
            let key = if ev.ctrl_key() || ev.meta_key() {
                shortcut_key(&key_str, &code)
            } else {
                key_str.as_str()
            };
            let input = KeyEventInput {
                key,
                ctrl: ev.ctrl_key(),
                meta: ev.meta_key(),
                alt: ev.alt_key(),
                shift: ev.shift_key(),
                is_composing: composing,
                in_editor,
            };
            if let Some(cmd) = dispatch_keyboard_shortcut(input, ctx) {
                ev.prevent_default();
                match cmd {
                    CommandId::OpenFile => trigger_open_picker(),
                    CommandId::SaveCopy => trigger_save_copy(),
                    CommandId::KeepEditing => keep_editing_action(),
                    CommandId::SwitchLanguage => {
                        toggle_locale_action(locale.get_untracked().toggle())
                    }
                    CommandId::LaunchEngine(engine) => launch_engine_action(engine),
                    CommandId::OpenCommandPalette => open_palette(),
                    CommandId::ToggleTheme
                    | CommandId::BackToLauncher
                    | CommandId::RestartSession
                    | CommandId::SaveRecoveryCopy => {}
                }
            }
        });
        on_cleanup(move || handle.remove());
    }

    let active_app_key = move || match route.get() {
        Route::Local(engine) => Some(engine),
        Route::Home | Route::RegionChoice => None,
    };

    let is_editor_open = move || filename.get().is_some();

    let word_meta_text = move || {
        let loc = locale.get();
        let s = strings.get();
        let words = count_words(&editor_text.get());
        format!("{} {}", format_localized_count(loc, words), s.words_label)
    };

    let mode_label = move || {
        if is_dirty.get() {
            strings.get().status_dirty
        } else {
            strings.get().local_only
        }
    };
    let queue_label = move || {
        format!(
            "{} ({})",
            strings.get().queued_files,
            format_localized_count(locale.get(), queued.get().len())
        )
    };
    let theme_label = move || {
        if theme.get() == Theme::Dark {
            strings.get().theme_to_light
        } else {
            strings.get().theme_to_dark
        }
    };

    view! {
        <a class="skip-link" href="#main-workspace">
            {move || strings.get().skip_to_main}
        </a>

        <input
            type="file"
            id="fileInput"
            class="visually-hidden-input"
            node_ref=file_input_ref
            multiple=true
            accept=".txt,.md,.csv,.svg,.pdf,.docx,.odt,.xlsx,.ods,.pptx,.odp,.mktb"
            on:change=on_file_input_change
        />

        <header class="titlebar" role="banner" aria-label=move || strings.get().titlebar_label>
            <div class="tb-start">
                <div class="tb-switcher" on:keydown=on_switcher_keydown>
                    <button
                        type="button"
                        class="tb-app-btn"
                        id="suiteSwitcher"
                        node_ref=switcher_button_ref
                        aria-haspopup="true"
                        aria-controls="suiteMenu"
                        aria-expanded=move || if switcher_open.get() { "true" } else { "false" }
                        aria-label=move || strings.get().suite_switcher_label
                        aria-describedby="tip-suite"
                        data-tip="tip-suite"
                        on:click=move |_| switcher_open.update(|open| *open = !*open)
                    >
                        <span class="tb-app-icon" inner_html=SuiteApp::Maktab.icon_svg()></span>
                        <svg class="tb-chevron" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                            <polyline points="6 9 12 15 18 9"/>
                        </svg>
                    </button>
                    {tip("tip-suite", move || strings.get().suite_switcher_label, None)}
                    <Show when=move || switcher_open.get()>
                        <nav class="tb-dropdown" id="suiteMenu" aria-label=move || strings.get().suite_heading>
                            <div class="tb-dropdown-label">{move || strings.get().suite_heading}</div>
                            {SUITE_APPS.into_iter().map(|app| {
                                let name = move || app.name(&strings.get());
                                let body = view! {
                                    <span class="tb-dropdown-start">
                                        <span class="dd-icon" inner_html=app.icon_svg()></span>
                                        <span class="dd-name">{name}</span>
                                    </span>
                                    <span class="dd-tag">{app.tag()}</span>
                                };
                                match app.page_url() {
                                    None => view! {
                                        <span class="tb-dropdown-item active" data-suite=app.slug() aria-current="page">
                                            {body}
                                            <span class="dd-state" role="img" aria-label=move || strings.get().suite_current inner_html=icons::CHECK></span>
                                        </span>
                                    }.into_any(),
                                    Some(url) => view! {
                                        <span class="tipw">
                                        <a
                                            class="tb-dropdown-item"
                                            data-suite=app.slug()
                                            href=url
                                            target="_blank"
                                            rel="noopener noreferrer"
                                            referrerpolicy="no-referrer"
                                            aria-describedby=format!("tip-suite-{}", app.slug())
                                            data-tip=format!("tip-suite-{}", app.slug())
                                            on:click=move |_| switcher_open.set(false)
                                        >
                                            {body}
                                        </a>
                                        {tip(format!("tip-suite-{}", app.slug()), move || format!("{} · {}", name(), strings.get().new_tab_hint), None)}
                                        </span>
                                    }.into_any(),
                                }
                            }).collect_view()}
                        </nav>
                    </Show>
                </div>
                <a class="brand" href="/" on:click=on_back_to_launcher aria-describedby="tip-brand" data-tip="tip-brand">
                    <span class="wordmark">{move || strings.get().brand}</span>
                </a>
                {tip("tip-brand", move || strings.get().host_tag, None)}
                <span class="tb-divider" aria-hidden="true"></span>
                <span class="tb-doc-title" class:has-file=is_editor_open id="tbDocTitle">
                    <bdi>{move || filename.get().unwrap_or_else(|| strings.get().untitled_file)}</bdi>
                </span>
                <Show when=move || saved_on_device.get() && !is_dirty.get()>
                    <span
                        class="state-icon state-ok"
                        id="tbSaved"
                        role="img"
                        aria-label=move || strings.get().saved_on_device
                        aria-describedby="tip-saved"
                        data-tip="tip-saved"
                        inner_html=icons::SAVED_DEVICE
                    ></span>
                    {tip("tip-saved", move || strings.get().saved_on_device, None)}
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
                    aria-expanded=move || if palette_open.get() { "true" } else { "false" }
                    on:click=move |_| open_palette()
                >
                    <span class="tb-command-left">
                        <svg class="tb-search-icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                            <circle cx="11" cy="11" r="7"/>
                            <line x1="21" y1="21" x2="16.65" y2="16.65"/>
                        </svg>
                        <span class="tb-command-text">{move || strings.get().command_placeholder}</span>
                    </span>
                    <kbd class="kbd-chip">"Ctrl+K"</kbd>
                </button>
            </div>

            <div class="tb-end">
                <button
                    type="button"
                    class="icon-btn tb-icon-btn"
                    id="themeToggle"
                    aria-label=theme_label
                    aria-describedby="tip-theme"
                    data-tip="tip-theme"
                    inner_html=icons::THEME
                    on:click=move |_| toggle_theme()
                ></button>
                {tip("tip-theme", theme_label, None)}
                <button
                    type="button"
                    class="icon-btn tb-icon-btn"
                    id="langToggle"
                    data-lang=move || locale.get().toggle().as_str()
                    aria-label=move || strings.get().switch_lang
                    aria-keyshortcuts="Control+L Meta+L"
                    aria-describedby="tip-lang"
                    data-tip="tip-lang"
                    inner_html=icons::LANGUAGE
                    on:click=move |_| toggle_locale_action(locale.get_untracked().toggle())
                ></button>
                {tip("tip-lang", move || strings.get().switch_lang, shortcut_label(CommandId::SwitchLanguage))}
            </div>
        </header>

        <nav class="toolbar-row" role="toolbar" aria-label=move || strings.get().toolbar_label>
            <button type="button" class="btn btn-primary" id="btnOpenTop" on:click=move |_| trigger_open_picker()>
                <svg class="icon-upload" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                    <path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/>
                    <polyline points="17 8 12 3 7 8"/>
                    <line x1="12" y1="3" x2="12" y2="15"/>
                </svg>
                <span>{move || strings.get().open_file}</span>
                <kbd class="kbd hide-sm">"⌘O"</kbd>
            </button>

            <button
                type="button"
                class="icon-btn"
                id="btnSaveTop"
                disabled=move || !save_enabled.get()
                aria-label=move || strings.get().save_copy
                aria-keyshortcuts="Control+S Meta+S"
                aria-describedby="tip-save-top"
                data-tip="tip-save-top"
                inner_html=icons::SAVE
                on:click=move |_| trigger_save_copy()
            ></button>
            {tip("tip-save-top", move || strings.get().save_copy, shortcut_label(CommandId::SaveCopy))}

            <button
                type="button"
                class="icon-btn"
                id="btnKeepTop"
                aria-label=move || strings.get().keep_editing
                aria-keyshortcuts="Control+E Meta+E"
                aria-describedby="tip-keep-top"
                data-tip="tip-keep-top"
                inner_html=icons::EDIT
                on:click=move |_| keep_editing_action()
            ></button>
            {tip("tip-keep-top", move || strings.get().keep_editing, shortcut_label(CommandId::KeepEditing))}
        </nav>

        <Show when=move || palette_open.get()>
            <div
                class="cmd-overlay"
                on:pointerdown=move |ev: ev::PointerEvent| {
                    let on_backdrop = ev
                        .target()
                        .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
                        .is_some_and(|el| el.class_list().contains("cmd-overlay"));
                    if on_backdrop {
                        ev.prevent_default();
                        close_palette();
                    }
                }
            >
                <div class="cmd-modal" role="dialog" aria-modal="true" aria-label=move || strings.get().command_palette_label>
                    <div class="cmd-input-row">
                        <svg class="tb-search-icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                            <circle cx="11" cy="11" r="7"/>
                            <line x1="21" y1="21" x2="16.65" y2="16.65"/>
                        </svg>
                        <input
                            type="text"
                            class="cmd-input"
                            id="commandInput"
                            node_ref=palette_input_ref
                            role="combobox"
                            aria-expanded="true"
                            aria-controls="commandList"
                            aria-autocomplete="list"
                            autocomplete="off"
                            spellcheck="false"
                            aria-activedescendant=move || {
                                let count = palette_items.with(Vec::len);
                                (count > 0).then(|| format!("cmd-opt-{}", palette_index.get().min(count - 1)))
                            }
                            aria-label=move || strings.get().command_palette_label
                            placeholder=move || strings.get().command_placeholder
                            prop:value=move || palette_query.get()
                            on:input=move |ev| {
                                palette_query.set(event_target_value(&ev));
                                palette_index.set(0);
                            }
                            on:keydown=on_palette_keydown
                        />
                        <kbd class="kbd-chip">"Esc"</kbd>
                    </div>
                    <ul class="cmd-list" id="commandList" role="listbox" aria-label=move || strings.get().command_palette_label>
                        {move || {
                            let items = palette_items.get();
                            if items.is_empty() {
                                return view! {
                                    <li class="cmd-empty" role="presentation">{strings.get().command_no_results}</li>
                                }.into_any();
                            }
                            let current = palette_index.get().min(items.len() - 1);
                            items.into_iter().enumerate().map(|(index, item)| {
                                let action = item.action;
                                view! {
                                    <li
                                        class="cmd-item"
                                        class:active=index == current
                                        id=format!("cmd-opt-{index}")
                                        role="option"
                                        aria-selected=if index == current { "true" } else { "false" }
                                        on:pointermove=move |_| {
                                            if palette_index.get_untracked() != index {
                                                palette_index.set(index);
                                            }
                                        }
                                        on:pointerdown=move |ev: ev::PointerEvent| ev.prevent_default()
                                        on:click=move |_| run_palette_action(action)
                                    >
                                        <span class="cmd-label"><bdi>{item.label}</bdi></span>
                                        {item.shortcut.map(|label| view! { <kbd class="kbd-chip">{label}</kbd> })}
                                    </li>
                                }
                            }).collect_view().into_any()
                        }}
                    </ul>
                </div>
            </div>
        </Show>

        <main class="shell" id="main-workspace" tabindex="-1" aria-label=move || strings.get().workspace_label>
            <section class="main-col" aria-label=move || strings.get().workspace_label>
                <div class="workspace-window">
                    <div class="window-toolbar">
                        <div class="toolbar-left">
                            <span class="doc-badge" aria-hidden="true">"M"</span>
                            <span class="doc-filename" class:has-file=is_editor_open id="docFilename">
                                <bdi>
                                    {move || filename.get().unwrap_or_else(|| strings.get().untitled_file)}
                                </bdi>
                            </span>
                        </div>
                        <div class="toolbar-right">
                            <span
                                class="state-icon mode-chip"
                                class:dirty=move || is_dirty.get()
                                id="modeChip"
                                role="img"
                                aria-label=mode_label
                                aria-describedby="tip-mode"
                                data-tip="tip-mode"
                                inner_html=move || if is_dirty.get() { icons::UNSAVED } else { icons::BROWSER }
                            ></span>
                            {tip("tip-mode", mode_label, None)}
                        </div>
                    </div>

                    <Show when=move || downloads.available.get()>
                        <a
                            id="retryDownload"
                            href="#"
                            class="icon-btn"
                            role="button"
                            aria-label=move || strings.get().retry_download
                            aria-describedby="tip-retry"
                            data-tip="tip-retry"
                            inner_html=icons::RETRY_DOWNLOAD
                            on:click=move |ev: ev::MouseEvent| {
                                ev.prevent_default();
                                let _ = downloads.click();
                            }
                        ></a>
                        {tip("tip-retry", move || strings.get().retry_download, None)}
                    </Show>
                    <Show when=move || !queued.get().is_empty()>
                        <div class="toolbar-right" id="queuedFiles">
                            <span
                                class="state-icon state-count"
                                id="queueState"
                                role="img"
                                aria-label=queue_label
                                aria-describedby="tip-queue"
                                data-tip="tip-queue"
                            >
                                <span class="state-glyph" inner_html=icons::QUEUE></span>
                                <span class="state-num" aria-hidden="true">{move || format_localized_count(locale.get(), queued.get().len())}</span>
                            </span>
                            {tip("tip-queue", queue_label, None)}
                            <button
                                type="button"
                                id="nextFile"
                                class="icon-btn"
                                aria-label=move || strings.get().next_file
                                aria-describedby="tip-next"
                                data-tip="tip-next"
                                inner_html=icons::NEXT
                                on:click=move |ev| { remember_button(&ev); activate(0); }
                            ></button>
                            {tip("tip-next", move || strings.get().next_file, None)}
                            {move || queued.get().into_iter().enumerate().map(|(index, name)| view! {
                                <button type="button" class="btn btn-ghost" on:click=move |ev| { remember_button(&ev); activate(index); }><bdi>{name}</bdi></button>
                            }).collect_view()}
                        </div>
                    </Show>

                    <Show when=move || phase.get() == Phase::Recovering>
                        <div class="recovery-banner" role="alert">
                            <div class="recovery-copy">
                                <span class="recovery-title">{move || strings.get().recovery_title}</span>
                                <span class="recovery-hint">{move || if restart_failed.get() { strings.get().restart_failed } else { strings.get().recovery_hint }}</span>
                            </div>
                            <div class="toolbar-right">
                                <button type="button" class="btn btn-primary" node_ref=restart_ref disabled=move || busy.get() || has_dirty_prompt.get() on:click=move |_| on_restart_recovery()>
                                    {move || strings.get().recovery_restart}
                                </button>
                                <button
                                    type="button"
                                    class="icon-btn"
                                    id="btnRecoverySave"
                                    node_ref=recovery_save_ref
                                    disabled=move || busy.get() || has_dirty_prompt.get()
                                    aria-label=move || strings.get().recovery_save
                                    aria-describedby="tip-recovery-save"
                                    data-tip="tip-recovery-save"
                                    inner_html=icons::DOWNLOAD
                                    on:click=move |_| save_recovery()
                                ></button>
                                {tip("tip-recovery-save", move || strings.get().recovery_save, None)}
                            </div>
                        </div>
                    </Show>

                    <Show when=move || has_dirty_prompt.get()>
                        <div class="confirm-dialog" role="alertdialog" aria-labelledby="dirtyTitle" aria-modal="false">
                            <div class="recovery-copy">
                                <span class="recovery-title" id="dirtyTitle">{move || strings.get().dirty_prompt_title}</span>
                                <span class="recovery-hint">{move || if closing.get() { strings.get().close_prompt } else { strings.get().dirty_prompt_body }}</span>
                            </div>
                            <div class="toolbar-right">
                                <button
                                    type="button"
                                    class="icon-btn"
                                    id="btnStay"
                                    node_ref=cancel_ref
                                    aria-label=move || strings.get().dirty_prompt_cancel
                                    aria-describedby="tip-stay"
                                    data-tip="tip-stay"
                                    inner_html=icons::CANCEL
                                    on:click=on_cancel_replace
                                ></button>
                                {tip("tip-stay", move || strings.get().dirty_prompt_cancel, None)}
                                <button type="button" class="btn btn-primary" on:click=on_confirm_replace>
                                    {move || if closing.get() { strings.get().discard_edits } else { strings.get().dirty_prompt_discard }}
                                </button>
                            </div>
                        </div>
                    </Show>

                    <div
                        class="dropzone"
                        class:dragover=move || is_dragover.get()
                        class:hidden=is_editor_open
                        id="dropzone"
                        tabindex="0"
                        role="region"
                        aria-label=move || strings.get().dropzone_label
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
                        <div class="drop-icon-wrap" aria-hidden="true">
                            <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round">
                                <path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z"/>
                                <polyline points="14 2 14 8 20 8"/>
                                <line x1="12" y1="18" x2="12" y2="12"/>
                                <polyline points="9 15 12 12 15 15"/>
                            </svg>
                        </div>
                        <h1 class="drop-title" id="dropTitle">
                            <span>{move || strings.get().drop_lead}</span>
                            " "
                            <span class="rose">{move || strings.get().drop_accent}</span>
                        </h1>
                        <div class="drop-actions">
                            <button type="button" class="btn btn-primary" id="btnOpenMain" on:click=move |_| trigger_open_picker()>
                                <svg class="icon-upload" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                                    <path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/>
                                    <polyline points="17 8 12 3 7 8"/>
                                    <line x1="12" y1="3" x2="12" y2="15"/>
                                </svg>
                                <span>{move || strings.get().open_file}</span>
                            </button>
                            <button
                                type="button"
                                class="icon-btn icon-btn-lg"
                                id="btnKeepMain"
                                aria-label=move || strings.get().keep_editing
                                aria-keyshortcuts="Control+E Meta+E"
                                aria-describedby="tip-keep-main"
                                data-tip="tip-keep-main"
                                inner_html=icons::EDIT
                                on:click=move |_| keep_editing_action()
                            ></button>
                            {tip("tip-keep-main", move || strings.get().keep_editing, shortcut_label(CommandId::KeepEditing))}
                        </div>
                        <p class="drop-formats">".pdf · .docx · .xlsx · .pptx · .mktb · .txt"</p>
                    </div>

                    // Keyed editor surface remains mounted across language toggles so active
                    // IME composition and draft edits are never lost.
                    <div class="editor-view" class:active=is_editor_open id="editorView">
                        <textarea
                            class="editor-surface"
                            id="editorSurface"
                            node_ref=editor_ref
                            // A PDF or sheet has its own surface, and a document edited in place
                            // has the caret overlay.
                            hidden=move || {
                                is_pdf_document.get()
                                    || is_sheet_document.get()
                                    || engine_view.get().rich
                            }
                            spellcheck="false"
                            aria-label=move || strings.get().editor_label
                            readonly=move || !editable.get() || has_dirty_prompt.get()
                            placeholder=move || if editable.get() { strings.get().placeholder } else if binary_draft.get() { strings.get().binary_draft } else { strings.get().read_only }
                            on:compositionstart=on_composition_start
                            on:compositionend=on_composition_end
                            on:input=on_editor_input
                            on:blur=on_editor_blur
                        />
                        <Show when=move || is_pdf_document.get()>
                            <section
                                class="pdf-viewer"
                                id="wathaeqViewer"
                                aria-label=move || strings.get().pdf_viewer_label
                                data-pdf-pages=move || pdf_viewer.with(|v| v.total_pages().to_string())
                                data-pdf-page=move || pdf_viewer.with(|v| v.active_page_index().map_or(0, |i| i + 1).to_string())
                                data-pdf-slot=move || pdf_viewer.with(|v| v.active_slot.map_or_else(String::new, PageSlotId::to_hex))
                                data-pdf-label=move || pdf_viewer.with(|v| v.active_page().map_or_else(String::new, |p| p.label.clone()))
                                data-pdf-rotation=move || pdf_viewer.with(|v| v.active_effective_rotation().to_string())
                                data-pdf-zoom=move || pdf_viewer.with(|v| (v.zoom * 100.0).round().to_string())
                                data-pdf-tiles=move || pdf_viewer.with(|v| v.tiles_rendered.to_string())
                                data-pdf-stale-discarded=move || pdf_viewer.with(|v| v.stale_tiles_discarded.to_string())
                                data-pdf-cache-bytes=move || pdf_viewer.with(|v| v.cache_live_bytes.to_string())
                                data-pdf-peak-cache-bytes=move || pdf_viewer.with(|v| v.cache_peak_bytes.to_string())
                                data-pdf-cache-hits=move || pdf_viewer.with(|v| v.cache_hits.to_string())
                                data-pdf-partial=move || pdf_viewer.with(|v| v.has_partial_warning().to_string())
                                data-pdf-signature=move || pdf_viewer.with(|v| if v.summary.as_ref().is_some_and(|s| s.security.has_signatures) { "unverified" } else { "none" })
                                data-pdf-encrypted=move || pdf_viewer.with(|v| v.summary.as_ref().is_some_and(|s| s.security.encrypted).to_string())
                                data-pdf-locked=move || pdf_viewer.with(|v| v.is_locked().to_string())
                                data-pdf-restricted=move || pdf_viewer.with(|v| v.summary.as_ref().is_some_and(|s| s.security.restricted).to_string())
                                data-pdf-image-only=move || pdf_viewer.with(|v| v.active_page().is_some_and(|p| p.image_only).to_string())
                                data-pdf-dirty=move || pdf_viewer.with(|v| v.summary.as_ref().is_some_and(|s| s.dirty).to_string())
                                data-pdf-can-export=move || pdf_viewer.with(|v| v.can_export_copy().to_string())
                                data-pdf-rev=move || pdf_viewer.with(|v| v.summary.as_ref().map_or(0, |s| s.rev).to_string())
                            >
                                <div class="pdf-toolbar" id="pdfToolbar" role="toolbar" aria-label=move || strings.get().pdf_toolbar_label>
                                    <div class="pdf-toolbar-group">
                                        <button
                                            type="button"
                                            class="btn btn-secondary btn-xs"
                                            id="pdfPrevPage"
                                            disabled=move || pdf_viewer.with(|v| v.active_page_index().unwrap_or(0) == 0)
                                            on:click=move |_| {
                                                let outcome = pdf_viewer
                                                    .try_update(WathaeqViewerState::prev_page)
                                                    .unwrap_or(PageNavOutcome::Unchanged);
                                                handle_page_nav(outcome);
                                            }
                                        >
                                            {move || strings.get().pdf_prev_page}
                                        </button>
                                        <form
                                            id="pdfPageJumpForm"
                                            class="pdf-toolbar-group"
                                            on:submit=move |ev: ev::SubmitEvent| {
                                                ev.prevent_default();
                                                let raw = pdf_page_input.get_untracked();
                                                let outcome = pdf_viewer
                                                    .try_update(|v| v.jump_to_input(&raw))
                                                    .unwrap_or(PageNavOutcome::Unchanged);
                                                handle_page_nav(outcome);
                                            }
                                        >
                                            <input
                                                type="text"
                                                id="pdfPageInput"
                                                class="pdf-page-input"
                                                inputmode="numeric"
                                                autocomplete="off"
                                                aria-label=move || strings.get().pdf_page_jump_label
                                                prop:value=move || pdf_page_input.get()
                                                on:input=move |ev| pdf_page_input.set(event_target_value(&ev))
                                            />
                                        </form>
                                        <span class="pdf-meta-chip" id="pdfPageCount">
                                            {move || format_localized_count(locale.get(), pdf_viewer.with(|v| v.total_pages() as usize))}
                                        </span>
                                        <button
                                            type="button"
                                            class="btn btn-secondary btn-xs"
                                            id="pdfNextPage"
                                            disabled=move || pdf_viewer.with(|v| {
                                                let len = v.total_pages() as usize;
                                                len == 0 || v.active_page_index().unwrap_or(0) + 1 >= len
                                            })
                                            on:click=move |_| {
                                                let outcome = pdf_viewer
                                                    .try_update(WathaeqViewerState::next_page)
                                                    .unwrap_or(PageNavOutcome::Unchanged);
                                                handle_page_nav(outcome);
                                            }
                                        >
                                            {move || strings.get().pdf_next_page}
                                        </button>
                                    </div>
                                    <div class="pdf-toolbar-group">
                                        <button
                                            type="button"
                                            class="btn btn-secondary btn-xs"
                                            id="pdfZoomOut"
                                            on:click=move |_| {
                                                pdf_viewer.update(WathaeqViewerState::zoom_out);
                                                render_pdf_tiles();
                                            }
                                        >
                                            {move || strings.get().pdf_zoom_out}
                                        </button>
                                        <span class="pdf-meta-chip" id="pdfZoomLevel">
                                            {move || format!("{}%", pdf_viewer.with(|v| (v.zoom * 100.0).round() as u32))}
                                        </span>
                                        <button
                                            type="button"
                                            class="btn btn-secondary btn-xs"
                                            id="pdfZoomIn"
                                            on:click=move |_| {
                                                pdf_viewer.update(WathaeqViewerState::zoom_in);
                                                render_pdf_tiles();
                                            }
                                        >
                                            {move || strings.get().pdf_zoom_in}
                                        </button>
                                        <button
                                            type="button"
                                            class="btn btn-secondary btn-xs"
                                            id="pdfRotateView"
                                            on:click=move |_| {
                                                pdf_viewer.update(WathaeqViewerState::rotate_view_cw);
                                                render_pdf_tiles();
                                            }
                                        >
                                            {move || strings.get().pdf_rotate_view}
                                        </button>
                                    </div>
                                    <div class="pdf-toolbar-group">
                                        <input
                                            type="search"
                                            id="pdfSearchInput"
                                            class="pdf-search-input"
                                            autocomplete="off"
                                            spellcheck="false"
                                            aria-label=move || strings.get().pdf_search_label
                                            placeholder=move || strings.get().pdf_search_placeholder
                                            prop:value=move || pdf_search.with(|s| s.query.clone())
                                            on:compositionstart=move |_| pdf_search.update(|s| s.is_composing = true)
                                            on:compositionend=move |ev: ev::CompositionEvent| {
                                                pdf_search.update(|s| s.is_composing = false);
                                                run_pdf_search(event_target_value(&ev));
                                            }
                                            on:input=move |ev| {
                                                let val = event_target_value(&ev);
                                                if pdf_search.with_untracked(|s| s.is_composing) {
                                                    pdf_search.update(|s| s.query = val);
                                                } else {
                                                    run_pdf_search(val);
                                                }
                                            }
                                        />
                                        <button
                                            type="button"
                                            class="btn btn-secondary btn-xs"
                                            id="pdfSearchPrev"
                                            disabled=move || pdf_search.with(|s| s.results.matches.is_empty())
                                            on:click=move |_| {
                                                let target = pdf_search
                                                    .try_update(|s| s.prev_match().map(|m| (m.slot, m.page_index as usize)))
                                                    .flatten();
                                                if let Some((slot, page_idx)) = target {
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
                                        >
                                            {move || strings.get().pdf_search_prev}
                                        </button>
                                        <button
                                            type="button"
                                            class="btn btn-secondary btn-xs"
                                            id="pdfSearchNext"
                                            disabled=move || pdf_search.with(|s| s.results.matches.is_empty())
                                            on:click=move |_| {
                                                let target = pdf_search
                                                    .try_update(|s| s.next_match().map(|m| (m.slot, m.page_index as usize)))
                                                    .flatten();
                                                if let Some((slot, page_idx)) = target {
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
                                        >
                                            {move || strings.get().pdf_search_next}
                                        </button>
                                        <span class="pdf-meta-chip" id="pdfSearchStatus" role="status" aria-live="polite">
                                            {move || {
                                                let s = strings.get();
                                                let loc = locale.get();
                                                pdf_search.with(|st| {
                                                    if st.query.trim().is_empty() {
                                                        String::new()
                                                    } else if st.results.matches.is_empty() {
                                                        s.pdf_search_no_matches.clone()
                                                    } else {
                                                        let cur = format_localized_count(loc, st.active_index + 1);
                                                        let tot = format_localized_count(loc, st.results.matches.len());
                                                        if st.results.capped {
                                                            format!("{cur}/{tot}+ · {}", s.pdf_search_capped)
                                                        } else {
                                                            format!("{cur}/{tot}")
                                                        }
                                                    }
                                                })
                                            }}
                                        </span>
                                    </div>
                                    <div class="pdf-toolbar-group">
                                        <button
                                            type="button"
                                            class="btn btn-secondary btn-xs"
                                            id="pdfUndo"
                                            disabled=move || pdf_viewer.with(|v| !v.can_organize() || !v.summary.as_ref().is_some_and(|s| s.can_undo))
                                            on:click=move |_| {
                                                let can = pdf_viewer.with_untracked(|v| v.summary.as_ref().is_some_and(|s| s.can_undo));
                                                if let Some(edit) = undo_edit(can) {
                                                    apply_pdf_edit(edit);
                                                }
                                            }
                                        >
                                            {move || strings.get().pdf_undo}
                                        </button>
                                        <button
                                            type="button"
                                            class="btn btn-secondary btn-xs"
                                            id="pdfRedo"
                                            disabled=move || pdf_viewer.with(|v| !v.can_organize() || !v.summary.as_ref().is_some_and(|s| s.can_redo))
                                            on:click=move |_| {
                                                let can = pdf_viewer.with_untracked(|v| v.summary.as_ref().is_some_and(|s| s.can_redo));
                                                if let Some(edit) = redo_edit(can) {
                                                    apply_pdf_edit(edit);
                                                }
                                            }
                                        >
                                            {move || strings.get().pdf_redo}
                                        </button>
                                        <button
                                            type="button"
                                            class="btn btn-primary btn-xs"
                                            id="pdfSaveCopy"
                                            on:click=move |_| trigger_save_copy()
                                        >
                                            {move || strings.get().save_copy}
                                        </button>
                                    </div>
                                </div>

                                <div class="pdf-banners">
                                    <Show when=move || pdf_viewer.with(WathaeqViewerState::has_partial_warning)>
                                        <div class="pdf-banner" id="pdfPartialBanner" role="status">
                                            <span>
                                                <strong>{move || strings.get().pdf_partial_badge}</strong>
                                                " · "
                                                {move || {
                                                    let loc = locale.get();
                                                    pdf_viewer.with(|v| {
                                                        v.all_partial_reasons()
                                                            .into_iter()
                                                            .map(|r| format_partial_reason(loc, r))
                                                            .filter(|t| !t.is_empty())
                                                            .collect::<Vec<_>>()
                                                            .join(" · ")
                                                    })
                                                }}
                                            </span>
                                        </div>
                                    </Show>
                                    <Show when=move || pdf_viewer.with(|v| v.summary.as_ref().is_some_and(|s| s.security.has_signatures))>
                                        <div class="pdf-banner" id="pdfSignatureBanner" role="status">
                                            <span>
                                                <strong>{move || strings.get().pdf_signature_unverified}</strong>
                                                " · "
                                                {move || strings.get().pdf_signature_note}
                                            </span>
                                        </div>
                                    </Show>
                                    <Show when=move || pdf_viewer.with(|v| matches!(v.read_only_reason(), PdfReadOnlyReason::Encrypted | PdfReadOnlyReason::Restricted))>
                                        <div class="pdf-banner pdf-banner-error" id="pdfSecurityBanner" role="status">
                                            <span>
                                                {move || {
                                                    let s = strings.get();
                                                    if pdf_viewer.with(|v| v.read_only_reason() == PdfReadOnlyReason::Encrypted) {
                                                        s.pdf_encrypted_read_only
                                                    } else {
                                                        s.pdf_restricted_read_only
                                                    }
                                                }}
                                            </span>
                                        </div>
                                    </Show>
                                    <Show when=move || pdf_viewer.with(|v| v.summary.as_ref().is_some_and(|s| s.has_deleted_pages))>
                                        <div class="pdf-banner" id="pdfDeleteWarning" role="status">
                                            <span>{move || strings.get().pdf_delete_warning}</span>
                                        </div>
                                    </Show>
                                    <Show when=move || pdf_viewer.with(|v| v.active_page().is_some_and(|p| p.image_only))>
                                        <div class="pdf-banner" id="pdfImageOnlyStatus" role="status">
                                            <span>{move || strings.get().pdf_image_only}</span>
                                        </div>
                                    </Show>
                                    <Show when=move || pdf_viewer.with(|v| v.is_locked() && v.password_cancelled)>
                                        <div class="pdf-banner pdf-banner-error" id="pdfLockedNotice" role="status">
                                            <span>{move || strings.get().pdf_locked_status}</span>
                                        </div>
                                    </Show>
                                </div>

                                <Show when=move || pdf_viewer.with(WathaeqViewerState::needs_password_prompt)>
                                    <div class="confirm-dialog" id="pdfPasswordDialog" role="dialog" aria-modal="true" aria-labelledby="pdfPasswordTitle">
                                        <div class="recovery-copy">
                                            <span class="recovery-title" id="pdfPasswordTitle">{move || strings.get().pdf_password_title}</span>
                                            <span class="recovery-hint">{move || strings.get().pdf_password_hint}</span>
                                            <Show when=move || pdf_viewer.with(|v| v.password_error)>
                                                <span class="recovery-hint" id="pdfPasswordError" role="alert">{move || strings.get().pdf_password_wrong}</span>
                                            </Show>
                                        </div>
                                        <form
                                            class="pdf-dialog-row"
                                            on:submit=move |ev: ev::SubmitEvent| {
                                                ev.prevent_default();
                                                let raw = pdf_unlock_value.get_untracked();
                                                scrub_pdf_unlock_value();
                                                if let Ok(input) = UnlockInput::new(raw) {
                                                    let _ = engine_host.get_value().pdf_unlock(input);
                                                }
                                            }
                                        >
                                            <input
                                                type="password"
                                                id="pdfPasswordInput"
                                                class="pdf-password-input"
                                                autocomplete="off"
                                                aria-label=move || strings.get().pdf_password_placeholder
                                                placeholder=move || strings.get().pdf_password_placeholder
                                                prop:value=move || pdf_unlock_value.get()
                                                on:input=move |ev| {
                                                    let next = event_target_value(&ev);
                                                    pdf_unlock_value.update(|buf| {
                                                        buf.zeroize();
                                                        *buf = next;
                                                    });
                                                }
                                            />
                                            <button type="submit" class="btn btn-primary btn-xs" id="pdfPasswordSubmit">
                                                {move || strings.get().pdf_password_unlock}
                                            </button>
                                            <button
                                                type="button"
                                                class="btn btn-secondary btn-xs"
                                                id="pdfPasswordCancel"
                                                on:click=move |_| {
                                                    scrub_pdf_unlock_value();
                                                    pdf_viewer.update(|v| v.password_cancelled = true);
                                                }
                                            >
                                                {move || strings.get().pdf_password_cancel}
                                            </button>
                                        </form>
                                    </div>
                                </Show>

                                <Show when=move || pdf_viewer.with(|v| v.pending_delete_slot.is_some())>
                                    <div class="confirm-dialog" id="pdfDeleteConfirmDialog" role="alertdialog" aria-labelledby="pdfDeleteConfirmTitle">
                                        <div class="recovery-copy">
                                            <span class="recovery-title" id="pdfDeleteConfirmTitle">{move || strings.get().pdf_delete_confirm_title}</span>
                                            <span class="recovery-hint">{move || strings.get().pdf_delete_confirm_body}</span>
                                        </div>
                                        <div class="pdf-dialog-row">
                                            <button
                                                type="button"
                                                class="btn btn-secondary btn-xs"
                                                id="pdfDeleteCancelBtn"
                                                on:click=move |_| pdf_viewer.update(|v| v.pending_delete_slot = None)
                                            >
                                                {move || strings.get().pdf_password_cancel}
                                            </button>
                                            <button
                                                type="button"
                                                class="btn btn-primary btn-xs"
                                                id="pdfDeleteConfirmBtn"
                                                on:click=move |_| {
                                                    let edit = pdf_viewer.with_untracked(|v| {
                                                        v.pending_delete_slot.and_then(|slot| {
                                                            delete_slot_count(slot, v.total_pages() as usize)
                                                        })
                                                    });
                                                    pdf_viewer.update(|v| v.pending_delete_slot = None);
                                                    if let Some(edit) = edit {
                                                        apply_pdf_edit(edit);
                                                    }
                                                }
                                            >
                                                {move || strings.get().pdf_delete_page}
                                            </button>
                                        </div>
                                    </div>
                                </Show>

                                <Show when=move || pdf_viewer.with(|v| v.pending_external_link.is_some())>
                                    <div class="confirm-dialog" id="pdfLinkConfirmDialog" role="alertdialog" aria-labelledby="pdfLinkConfirmTitle">
                                        <div class="recovery-copy">
                                            <span class="recovery-title" id="pdfLinkConfirmTitle">{move || strings.get().pdf_link_confirm_title}</span>
                                            <span class="recovery-hint">
                                                {move || strings.get().pdf_link_confirm_body}
                                                " "
                                                <bdi id="pdfLinkConfirmTarget">{move || pdf_viewer.with(|v| v.pending_external_link.clone().unwrap_or_default())}</bdi>
                                            </span>
                                        </div>
                                        <div class="pdf-dialog-row">
                                            <button
                                                type="button"
                                                class="btn btn-secondary btn-xs"
                                                id="pdfLinkConfirmCancel"
                                                on:click=move |_| pdf_viewer.update(WathaeqViewerState::cancel_external_link)
                                            >
                                                {move || strings.get().pdf_password_cancel}
                                            </button>
                                            <a
                                                class="btn btn-primary btn-xs"
                                                id="pdfLinkConfirmOpen"
                                                href=move || pdf_viewer.with(|v| v.pending_external_link.clone().unwrap_or_default())
                                                target="_blank"
                                                rel="noopener noreferrer"
                                                referrerpolicy="no-referrer"
                                                on:click=move |_| pdf_viewer.update(WathaeqViewerState::cancel_external_link)
                                            >
                                                {move || strings.get().pdf_link_confirm_open}
                                            </a>
                                        </div>
                                    </div>
                                </Show>

                                <div class="pdf-workspace-grid">
                                    <aside
                                        class="pdf-organizer"
                                        id="pdfOrganizer"
                                        tabindex="0"
                                        role="region"
                                        aria-label=move || strings.get().pdf_organizer_label
                                        on:keydown=move |ev: ev::KeyboardEvent| {
                                            if !pdf_viewer.with_untracked(WathaeqViewerState::can_organize) {
                                                return;
                                            }
                                            let intent = pdf_viewer.with_untracked(|v| {
                                                let active = v.active_slot?;
                                                let active_idx = v.active_page_index()?;
                                                let can_undo = v.summary.as_ref().is_some_and(|s| s.can_undo);
                                                let can_redo = v.summary.as_ref().is_some_and(|s| s.can_redo);
                                                handle_organizer_key_at(
                                                    &ev.key(),
                                                    ev.alt_key(),
                                                    ev.ctrl_key() || ev.meta_key(),
                                                    ev.shift_key(),
                                                    ev.is_composing(),
                                                    active,
                                                    active_idx,
                                                    v.total_pages() as usize,
                                                    can_undo,
                                                    can_redo,
                                                )
                                            });
                                            if let Some(intent) = intent {
                                                ev.prevent_default();
                                                match intent {
                                                    OrganizerIntent::Edit(edit) => apply_pdf_edit(edit),
                                                    OrganizerIntent::RequestDelete(slot) => {
                                                        pdf_viewer.update(|v| v.pending_delete_slot = Some(slot));
                                                    }
                                                }
                                            }
                                        }
                                    >
                                        <div class="pdf-organizer-title">{move || strings.get().pdf_organizer_label}</div>
                                        <ul class="pdf-organizer-list" id="pdfOrganizerList" role="list">
                                            {move || {
                                                let s = strings.get();
                                                let loc = locale.get();
                                                let can_org = pdf_viewer.with(WathaeqViewerState::can_organize);
                                                let active_slot = pdf_viewer.with(|v| v.active_slot);
                                                let pages = pdf_viewer.with(|v| v.pages().to_vec());
                                                let total = pdf_viewer.with(|v| v.total_pages() as usize);
                                                pages.into_iter().enumerate().map(|(index, page)| {
                                                    let slot = page.slot;
                                                    let slot_hex = slot.to_hex();
                                                    let is_active = active_slot == Some(slot);
                                                    let eff_rot = page.effective_rotation();
                                                    let label = page.label.clone();
                                                    let pos_text = format_localized_count(loc, index + 1);
                                                    let move_up_label = s.pdf_move_earlier.clone();
                                                    let move_down_label = s.pdf_move_later.clone();
                                                    let rot_label = s.pdf_rotate_page.clone();
                                                    let del_label = s.pdf_delete_page.clone();
                                                    let disable_up = !can_org || index == 0;
                                                    let disable_down = !can_org || index + 1 >= total;
                                                    let disable_del = !can_org || total <= 1;
                                                    view! {
                                                        <li
                                                            class="pdf-org-item"
                                                            class:active=is_active
                                                            role="listitem"
                                                            data-slot-id=slot_hex
                                                            data-page-index=index.to_string()
                                                            data-rotation=eff_rot.to_string()
                                                            data-label=label.clone()
                                                            draggable=if can_org { "true" } else { "false" }
                                                            on:dragstart=move |_| pdf_dragged_slot.set_value(Some(slot))
                                                            on:dragover=move |ev: ev::DragEvent| {
                                                                if can_org {
                                                                    ev.prevent_default();
                                                                }
                                                            }
                                                            on:drop=move |ev: ev::DragEvent| {
                                                                ev.prevent_default();
                                                                if let Some(dragged) = pdf_dragged_slot.write_value().take() {
                                                                    let edit = pdf_viewer.with_untracked(|v| {
                                                                        let from = v.pages().iter().position(|p| p.slot == dragged)?;
                                                                        move_slot_to(dragged, from, index, v.total_pages() as usize)
                                                                    });
                                                                    if let Some(edit) = edit {
                                                                        apply_pdf_edit(edit);
                                                                    }
                                                                }
                                                            }
                                                        >
                                                            <div class="pdf-org-head">
                                                                <button
                                                                    type="button"
                                                                    class="btn btn-ghost btn-xs pdf-page-select"
                                                                    on:click=move |_| {
                                                                        pdf_viewer.update(|v| { let _ = v.select_slot(slot); });
                                                                        pdf_page_input.set(format_localized_count(locale.get_untracked(), index + 1));
                                                                        render_pdf_tiles();
                                                                    }
                                                                >
                                                                    <bdi>{format!("{pos_text} · {label}")}</bdi>
                                                                </button>
                                                                <span class="pdf-meta-chip">{format!("{eff_rot}°")}</span>
                                                            </div>
                                                            <div class="pdf-org-actions">
                                                                <button
                                                                    type="button"
                                                                    class="btn btn-secondary btn-xs pdf-move-earlier"
                                                                    disabled=disable_up
                                                                    on:click=move |_| {
                                                                        let edit = pdf_viewer.with_untracked(|v| {
                                                                            move_slot_earlier_at(slot, index, v.total_pages() as usize)
                                                                        });
                                                                        if let Some(edit) = edit {
                                                                            apply_pdf_edit(edit);
                                                                        }
                                                                    }
                                                                >
                                                                    {move_up_label}
                                                                </button>
                                                                <button
                                                                    type="button"
                                                                    class="btn btn-secondary btn-xs pdf-move-later"
                                                                    disabled=disable_down
                                                                    on:click=move |_| {
                                                                        let edit = pdf_viewer.with_untracked(|v| {
                                                                            move_slot_later_at(slot, index, v.total_pages() as usize)
                                                                        });
                                                                        if let Some(edit) = edit {
                                                                            apply_pdf_edit(edit);
                                                                        }
                                                                    }
                                                                >
                                                                    {move_down_label}
                                                                </button>
                                                                <button
                                                                    type="button"
                                                                    class="btn btn-secondary btn-xs pdf-rotate-cw"
                                                                    disabled=!can_org
                                                                    on:click=move |_| apply_pdf_edit(rotate_slot_cw(slot))
                                                                >
                                                                    {rot_label}
                                                                </button>
                                                                <button
                                                                    type="button"
                                                                    class="btn btn-secondary btn-xs pdf-delete-page"
                                                                    disabled=disable_del
                                                                    on:click=move |_| pdf_viewer.update(|v| v.pending_delete_slot = Some(slot))
                                                                >
                                                                    {del_label}
                                                                </button>
                                                            </div>
                                                        </li>
                                                    }
                                                }).collect_view()
                                            }}
                                        </ul>
                                    </aside>

                                    <div>
                                        <div class="pdf-meta-chip" id="pdfPageLive" role="status" aria-live="polite">
                                            {move || pdf_page_live.get()}
                                        </div>
                                        <div class="pdf-reading-sections" id="pdfReadingSections" role="region" aria-label=move || strings.get().pdf_reading_label>
                                            {move || {
                                                let s = strings.get();
                                                let sections = pdf_viewer.with(|v| {
                                                    v.summary.as_ref().map(|sum| {
                                                        pdf_semantics.with(|store| store.sections(sum))
                                                    }).unwrap_or_default()
                                                });
                                                sections.into_iter().map(|sec| {
                                                    let dir = if sec.rtl { "rtl" } else { "ltr" };
                                                    let img_msg = s.pdf_image_only.clone();
                                                    let sec_label_attr = sec.label.clone();
                                                    view! {
                                                        <section
                                                            class="pdf-page-section"
                                                            data-slot-id=sec.slot_hex
                                                            data-label=sec_label_attr
                                                            dir=dir
                                                        >
                                                            <div class="pdf-page-section-label">
                                                                <bdi>{sec.label}</bdi>
                                                            </div>
                                                            {if sec.image_only {
                                                                view! { <p class="pdf-image-only-note">{img_msg}</p> }.into_any()
                                                            } else {
                                                                view! { <p class="pdf-page-text">{sec.text}</p> }.into_any()
                                                            }}
                                                        </section>
                                                    }
                                                }).collect_view()
                                            }}
                                        </div>
                                    </div>
                                </div>
                            </section>
                        </Show>
                        <Show when=move || is_sheet_document.get()>
                            <section
                                class="sheet-workspace"
                                id="jadawelWorkspace"
                                aria-label=move || strings.get().sheet_workspace_label
                                data-sheet-rtl=move || sheet_grid.with(|g| g.is_rtl().to_string())
                                data-sheet-editable=move || sheet_grid.with(|g| g.is_editable().to_string())
                                data-sheet-protected=move || sheet_grid.with(|g| g.is_protected().to_string())
                                data-sheet-truncated=move || sheet_grid.with(|g| g.is_truncated().to_string())
                                data-sheet-active=move || sheet_grid.with(|g| {
                                    let (r, c) = g.confirmed_active_coords();
                                    a1_address(r, c)
                                })
                                data-sheet-zoom=move || sheet_grid.with(|g| g.zoom_percent().to_string())
                                data-sheet-cache-only=move || sheet_grid.with(|g| g.patch.as_ref().is_some_and(|p| p.recalc.cache_only).to_string())
                                data-sheet-incomplete=move || sheet_grid.with(|g| g.patch.as_ref().is_some_and(|p| p.recalc.incomplete).to_string())
                                data-sheet-active-state=move || sheet_grid.with(|g| g.patch.as_ref().map_or("literal", |p| p.active_state.as_str()))
                                data-sheet-conflict=move || sheet_grid.with(|g| g.recovery_conflict.to_string())
                                data-sheet-settled=move || sheet_grid.with(|g| g.is_settled().to_string())
                                data-sheet-cells-projected=move || sheet_grid.with(|g| g.patch.as_ref().map_or(0, |p| p.cells.len()).to_string())
                            >
                                <div class="sheet-toolbar" id="sheetToolbar" role="toolbar" aria-label=move || strings.get().sheet_toolbar_label>
                                    <div class="sheet-toolbar-group">
                                        <form
                                            class="sheet-toolbar-group"
                                            id="sheetNameBoxForm"
                                            on:submit=move |ev: ev::SubmitEvent| {
                                                ev.prevent_default();
                                                let raw = sheet_name_input.get_untracked();
                                                if let Some((row, col)) = parse_a1_jump(&raw) {
                                                    sheet_input(SheetInput::Select {
                                                        sheet: None,
                                                        row,
                                                        col,
                                                        extend: false,
                                                    });
                                                    if let Some(grid_el) = sheet_grid_ref.get_untracked() {
                                                        let _ = grid_el.focus();
                                                    }
                                                }
                                            }
                                        >
                                            <input
                                                type="text"
                                                id="sheetNameBox"
                                                class="sheet-name-box"
                                                dir="ltr"
                                                autocomplete="off"
                                                spellcheck="false"
                                                aria-label=move || strings.get().sheet_name_box_label
                                                prop:value=move || sheet_name_input.get()
                                                on:input=move |ev| sheet_name_input.set(event_target_value(&ev))
                                                on:blur=move |_| {
                                                    let addr = sheet_grid.with_untracked(|g| a1_address(g.active_row, g.active_col));
                                                    sheet_name_input.set(addr);
                                                }
                                            />
                                        </form>
                                        <button
                                            type="button"
                                            class="btn btn-secondary btn-xs"
                                            id="sheetZoomOut"
                                            on:click=move |_| {
                                                if sheet_grid.try_update(JadawelGridState::zoom_out).unwrap_or(false) {
                                                    sync_sheet_viewport();
                                                }
                                            }
                                        >
                                            {move || strings.get().pdf_zoom_out}
                                        </button>
                                        <form
                                            class="sheet-toolbar-group"
                                            id="sheetZoomForm"
                                            on:submit=move |ev: ev::SubmitEvent| {
                                                ev.prevent_default();
                                                let raw = sheet_zoom_input.get_untracked();
                                                if sheet_grid.try_update(|g| g.set_zoom_percent_input(&raw)).unwrap_or(false) {
                                                    if let Some(grid_el) = sheet_grid_ref.get_untracked() {
                                                        let _ = grid_el.focus();
                                                    }
                                                    sync_sheet_viewport();
                                                }
                                            }
                                        >
                                            <input
                                                type="text"
                                                id="sheetZoomInput"
                                                class="sheet-zoom-input"
                                                inputmode="numeric"
                                                autocomplete="off"
                                                aria-label=move || strings.get().sheet_zoom_label
                                                prop:value=move || sheet_zoom_input.get()
                                                on:input=move |ev| sheet_zoom_input.set(event_target_value(&ev))
                                            />
                                        </form>
                                        <button
                                            type="button"
                                            class="btn btn-secondary btn-xs"
                                            id="sheetZoomIn"
                                            on:click=move |_| {
                                                if sheet_grid.try_update(JadawelGridState::zoom_in).unwrap_or(false) {
                                                    sync_sheet_viewport();
                                                }
                                            }
                                        >
                                            {move || strings.get().pdf_zoom_in}
                                        </button>
                                    </div>
                                    <div class="sheet-toolbar-group">
                                        <button
                                            type="button"
                                            class="btn btn-secondary btn-xs"
                                            id="sheetRecalcBtn"
                                            disabled=move || sheet_grid.with(|g| !g.is_editable())
                                            on:click=move |_| {
                                                sheet_input(SheetInput::Command(SheetKey::new("F9")));
                                            }
                                        >
                                            {move || strings.get().sheet_recalc}
                                        </button>
                                        <button
                                            type="button"
                                            class="btn btn-secondary btn-xs"
                                            id="sheetUndoBtn"
                                            disabled=move || sheet_grid.with(|g| !g.is_editable() || !g.patch.as_ref().is_some_and(|p| p.can_undo))
                                            on:click=move |_| { sheet_input(SheetInput::Command(SheetKey::ctrl("z"))); }
                                        >
                                            {move || strings.get().pdf_undo}
                                        </button>
                                        <button
                                            type="button"
                                            class="btn btn-secondary btn-xs"
                                            id="sheetRedoBtn"
                                            disabled=move || sheet_grid.with(|g| !g.is_editable() || !g.patch.as_ref().is_some_and(|p| p.can_redo))
                                            on:click=move |_| { sheet_input(SheetInput::Command(SheetKey::ctrl("y"))); }
                                        >
                                            {move || strings.get().pdf_redo}
                                        </button>
                                        <button
                                            type="button"
                                            class="btn btn-secondary btn-xs"
                                            id="sheetFillDownBtn"
                                            disabled=move || sheet_grid.with(|g| {
                                                let (r0, _, r1, _) = g.selection_bounds();
                                                !g.is_editable() || (r1 <= r0 && r0 == 0)
                                            })
                                            on:click=move |_| { sheet_input(SheetInput::Command(SheetKey::ctrl("d"))); }
                                        >
                                            {move || strings.get().sheet_fill_down}
                                        </button>
                                        <button
                                            type="button"
                                            class="btn btn-primary btn-xs"
                                            id="sheetExportXlsx"
                                            on:click=move |_| {
                                                sheet_input(SheetInput::Save(LocalFormat::Xlsx));
                                            }
                                        >
                                            {move || strings.get().sheet_export_xlsx}
                                        </button>
                                        <button
                                            type="button"
                                            class="btn btn-secondary btn-xs"
                                            id="sheetExportCsv"
                                            on:click=move |_| {
                                                let active = sheet_grid.with_untracked(|g| g.active_sheet);
                                                sheet_grid.update(|g| g.pending_csv_confirm = Some(active));
                                            }
                                        >
                                            {move || strings.get().sheet_export_csv}
                                        </button>
                                    </div>
                                </div>

                                <div class="sheet-formula-row" id="sheetFormulaBarWrap">
                                    <span class="sheet-fx-badge" aria-hidden="true">"fx"</span>
                                    <input
                                        type="text"
                                        id="sheetFormulaInput"
                                        class="sheet-formula-input"
                                        node_ref=sheet_formula_ref
                                        autocomplete="off"
                                        spellcheck="false"
                                        dir=move || {
                                            let rtl = sheet_grid.with(JadawelGridState::is_rtl);
                                            sheet_formula.with(|f| f.input_dir(rtl))
                                        }
                                        data-formula-mode=move || sheet_formula.with(|f| f.is_formula().to_string())
                                        aria-label=move || strings.get().sheet_formula_bar_label
                                        placeholder=move || strings.get().sheet_formula_placeholder
                                        readonly=move || !sheet_grid.with(JadawelGridState::is_editable)
                                        prop:value=move || sheet_formula.with(|f| f.draft.clone())
                                        on:focus=move |_| {
                                            // While the sheet catches up the bar shows a cell that
                                            // is about to change: typing waits for the right one.
                                            let effects = sheet_step(sheet_grid, sheet_formula, |g, f| g.focus_formula_bar(f));
                                            if !effects.is_empty() {
                                                show_sheet_draft(false);
                                            }
                                            run_sheet_effects(effects);
                                        }
                                        on:compositionstart=move |_| sheet_formula.update(FormulaBarState::on_composition_start)
                                        on:compositionend=move |ev: ev::CompositionEvent| {
                                            let val = ev
                                                .target()
                                                .and_then(|t| t.dyn_into::<web_sys::HtmlInputElement>().ok())
                                                .map(|el| el.value())
                                                .unwrap_or_default();
                                            sheet_formula.update(|f| f.on_composition_end(val));
                                            settle_sheet();
                                        }
                                        on:input=move |ev| {
                                            let val = event_target_value(&ev);
                                            sheet_formula.update(|f| f.on_input(val));
                                        }
                                        on:paste=sheet_field_paste
                                        on:keydown=sheet_editor_key
                                    />
                                    <span class="sheet-state-pill" id="sheetValueStateBadge">
                                        {move || {
                                            let loc = locale.get();
                                            let st = sheet_grid.with(|g| {
                                                g.patch.as_ref().map_or(CellValueState::Literal, |p| p.active_state)
                                            });
                                            cell_state_label(loc, st)
                                        }}
                                    </span>
                                </div>

                                <div class="sheet-banners">
                                    <Show when=move || sheet_grid.with(|g| g.patch.as_ref().is_some_and(|p| p.recalc.cache_only))>
                                        <div class="pdf-banner" id="sheetCacheOnlyBanner" role="status">
                                            <span>{move || strings.get().sheet_cache_only_banner}</span>
                                        </div>
                                    </Show>
                                    <Show when=move || sheet_grid.with(|g| g.patch.as_ref().is_some_and(|p| p.recalc.incomplete))>
                                        <div class="pdf-banner pdf-banner-error" id="sheetIncompleteBanner" role="status">
                                            <span>{move || strings.get().sheet_incomplete_banner}</span>
                                        </div>
                                    </Show>
                                    <Show when=move || sheet_grid.with(JadawelGridState::is_protected)>
                                        <div class="pdf-banner" id="sheetProtectedBanner" role="status">
                                            <span>{move || strings.get().sheet_protected_banner}</span>
                                        </div>
                                    </Show>
                                    <Show when=move || sheet_grid.with(JadawelGridState::is_truncated)>
                                        <div class="pdf-banner pdf-banner-error" id="sheetTruncatedBanner" role="status">
                                            <span>{move || strings.get().sheet_truncated_banner}</span>
                                        </div>
                                    </Show>
                                    <Show when=move || sheet_grid.with(|g| g.summary.as_ref().is_some_and(|s| s.has_external_refs))>
                                        <div class="pdf-banner" id="sheetExternalRefsBanner" role="status">
                                            <span>{move || strings.get().sheet_external_refs_banner}</span>
                                        </div>
                                    </Show>
                                    <Show when=move || sheet_grid.with(|g| g.recovery_conflict)>
                                        <div class="pdf-banner pdf-banner-error" id="sheetConflictBanner" role="alert">
                                            <span>{move || strings.get().sheet_conflict_banner}</span>
                                        </div>
                                    </Show>
                                    <Show when=move || sheet_formula.with(|f| f.conflict_candidate.is_some())>
                                        <div class="pdf-banner" id="sheetDraftCandidateBanner" role="status">
                                            <span>{move || strings.get().sheet_draft_candidate}</span>
                                            <button
                                                type="button"
                                                class="btn btn-secondary btn-xs"
                                                id="sheetReapplyDraft"
                                                on:click=move |_| {
                                                    sheet_formula.update(|f| {
                                                        let _ = f.restore_conflict_candidate();
                                                    });
                                                }
                                            >
                                                {move || strings.get().sheet_reapply_draft}
                                            </button>
                                        </div>
                                    </Show>
                                    <Show when=move || sheet_grid.with(|g| g.refused_entry().is_some())>
                                        <div class="pdf-banner pdf-banner-error" id="sheetRefusedBanner" role="alert">
                                            <span>
                                                {move || strings.get().sheet_refused_entry}
                                                " "
                                                <bdi dir="ltr">{move || sheet_grid.with(|g| g.refused_entry().map(|(at, _)| a1_address(at.row.0, at.col.0)).unwrap_or_default())}</bdi>
                                                " · "
                                                <bdi id="sheetRefusedText">{move || sheet_grid.with(|g| g.refused_entry().map(|(_, raw)| raw.clone()).unwrap_or_default())}</bdi>
                                            </span>
                                            <button
                                                type="button"
                                                class="btn btn-secondary btn-xs"
                                                id="sheetEditRefused"
                                                on:click=move |_| {
                                                    let effects = sheet_step(sheet_grid, sheet_formula, |g, f| g.edit_refused(f, local_civil_date()));
                                                    run_sheet_effects(effects);
                                                }
                                            >
                                                {move || strings.get().sheet_edit_refused}
                                            </button>
                                            <button
                                                type="button"
                                                class="btn btn-secondary btn-xs"
                                                id="sheetDismissRefused"
                                                on:click=move |_| sheet_grid.update(JadawelGridState::dismiss_refused)
                                            >
                                                {move || strings.get().sheet_dismiss_refused}
                                            </button>
                                        </div>
                                    </Show>
                                </div>

                                <Show when=move || sheet_grid.with(|g| g.pending_csv_confirm.is_some())>
                                    <div class="confirm-dialog" id="sheetCsvConfirmDialog" role="alertdialog" aria-labelledby="sheetCsvConfirmTitle">
                                        <div class="recovery-copy">
                                            <span class="recovery-title" id="sheetCsvConfirmTitle">{move || strings.get().sheet_csv_confirm_title}</span>
                                            <span class="recovery-hint">{move || strings.get().sheet_csv_confirm_body}</span>
                                        </div>
                                        <div class="pdf-dialog-row">
                                            <button
                                                type="button"
                                                class="btn btn-secondary btn-xs"
                                                id="sheetCsvCancelBtn"
                                                on:click=move |_| sheet_grid.update(|g| g.pending_csv_confirm = None)
                                            >
                                                {move || strings.get().pdf_password_cancel}
                                            </button>
                                            <button
                                                type="button"
                                                class="btn btn-primary btn-xs"
                                                id="sheetCsvConfirmBtn"
                                                on:click=move |_| {
                                                    let target = sheet_grid.with_untracked(|g| g.pending_csv_confirm);
                                                    sheet_grid.update(|g| g.pending_csv_confirm = None);
                                                    if let Some(sheet) = target {
                                                        sheet_input(SheetInput::ExportCsv(sheet));
                                                    }
                                                }
                                            >
                                                {move || strings.get().sheet_csv_confirm_btn}
                                            </button>
                                        </div>
                                    </div>
                                </Show>

                                <div
                                    class="sheet-a11y-grid"
                                    id="jadawelGrid"
                                    node_ref=sheet_grid_ref
                                    role="grid"
                                    tabindex="0"
                                    dir=move || if sheet_grid.with(JadawelGridState::is_rtl) { "rtl" } else { "ltr" }
                                    aria-label=move || strings.get().sheet_grid_label
                                    aria-rowcount=move || sheet_grid.with(|g| g.max_rows().to_string())
                                    aria-colcount=move || sheet_grid.with(|g| g.max_cols().to_string())
                                    aria-activedescendant=move || sheet_grid.with(|g| cell_dom_id(g.active_row, g.active_col))
                                    on:keydown=move |ev: ev::KeyboardEvent| {
                                        let key = sheet_key(&ev);
                                        // Text keys open the cell editor and go on to it: the
                                        // browser types them there.
                                        let typing = key.types_text();
                                        if sheet_input(SheetInput::Key(key)) && !typing {
                                            ev.prevent_default();
                                        }
                                    }
                                    on:paste=move |ev: ev::ClipboardEvent| {
                                        let pasted = ev
                                            .clipboard_data()
                                            .and_then(|dt| dt.get_data("text/plain").ok())
                                            .unwrap_or_default();
                                        if pasted.is_empty() {
                                            return;
                                        }
                                        ev.prevent_default();
                                        // Copied cells fill a block, as in Excel.
                                        if is_cell_block(&pasted) {
                                            sheet_input(SheetInput::Paste(pasted));
                                            return;
                                        }
                                        let effects = sheet_step(sheet_grid, sheet_formula, |g, f| {
                                            let out = g.start_typing(f);
                                            if !out.is_empty() {
                                                let _ = f.apply_paste(&pasted, None, None);
                                            }
                                            out
                                        });
                                        run_sheet_effects(effects);
                                    }
                                >
                                    {move || {
                                        let rows = sheet_grid.with(|g| {
                                            let sel = g.selection_bounds();
                                            g.patch
                                                .as_ref()
                                                .map(|p| project_accessible_rows_with_selection(p, sel))
                                                .unwrap_or_default()
                                        });
                                        rows.into_iter().map(|row| {
                                            view! {
                                                <div
                                                    class="sheet-a11y-row"
                                                    role="row"
                                                    aria-rowindex=row.aria_rowindex.to_string()
                                                >
                                                    {row.cells.into_iter().map(|cell| {
                                                        let r_idx = cell.row_index;
                                                        let c_idx = cell.col_index;
                                                        let dir = if cell.rtl { "rtl" } else { "ltr" };
                                                        let state_str = cell.state.as_str();
                                                        let rowspan = cell.aria_rowspan.map(|n| n.to_string());
                                                        let colspan = cell.aria_colspan.map(|n| n.to_string());
                                                        view! {
                                                            <div
                                                                class="sheet-a11y-cell"
                                                                class:active=cell.active
                                                                class:selected=cell.selected
                                                                id=cell.dom_id
                                                                role="gridcell"
                                                                dir=dir
                                                                aria-colindex=cell.aria_colindex.to_string()
                                                                aria-rowspan=rowspan
                                                                aria-colspan=colspan
                                                                aria-selected=if cell.selected { "true" } else { "false" }
                                                                data-cell-addr=cell.address
                                                                data-cell-state=state_str
                                                                on:click=move |ev: ev::MouseEvent| {
                                                                    // Like a click on the picture, it
                                                                    // takes its turn after the steps
                                                                    // before it, sheet changes too.
                                                                    sheet_input(SheetInput::Select {
                                                                        sheet: None,
                                                                        row: r_idx,
                                                                        col: c_idx,
                                                                        extend: ev.shift_key(),
                                                                    });
                                                                }
                                                                on:dblclick=move |_| {
                                                                    let effects = sheet_step(sheet_grid, sheet_formula, |g, f| g.edit_contents(f, true));
                                                                    run_sheet_effects(effects);
                                                                }
                                                            >
                                                                {cell.display}
                                                            </div>
                                                        }
                                                    }).collect_view()}
                                                </div>
                                            }
                                        }).collect_view()
                                    }}
                                </div>

                                // Always in the page, so it can take the focus inside the key
                                // press that opens it.
                                <div
                                    class="sheet-inline-editor-wrap"
                                    class:open=move || sheet_formula.with(|f| f.inline_open)
                                    id="sheetInlineEditorWrap"
                                >
                                    <input
                                        type="text"
                                        id="sheetInlineEditor"
                                        class="sheet-formula-input"
                                        node_ref=sheet_inline_ref
                                        autocomplete="off"
                                        spellcheck="false"
                                        dir=move || {
                                            let rtl = sheet_grid.with(JadawelGridState::is_rtl);
                                            sheet_formula.with(|f| f.input_dir(rtl))
                                        }
                                        aria-label=move || strings.get().sheet_inline_editor_label
                                        prop:value=move || sheet_formula.with(|f| f.draft.clone())
                                        on:compositionstart=move |_| sheet_formula.update(FormulaBarState::on_composition_start)
                                        on:compositionend=move |ev: ev::CompositionEvent| {
                                            let val = ev
                                                .target()
                                                .and_then(|t| t.dyn_into::<web_sys::HtmlInputElement>().ok())
                                                .map(|el| el.value())
                                                .unwrap_or_default();
                                            sheet_formula.update(|f| f.on_composition_end(val));
                                            settle_sheet();
                                        }
                                        on:input=move |ev| {
                                            let val = event_target_value(&ev);
                                            sheet_formula.update(|f| f.on_input(val));
                                        }
                                        on:paste=sheet_field_paste
                                        on:keydown=sheet_editor_key
                                    />
                                </div>

                                <div class="sheet-tabs-row" id="sheetTabs" role="tablist" aria-label=move || strings.get().sheet_tabs_label>
                                    {move || {
                                        let tabs = sheet_grid.with(|g| {
                                            g.summary.as_ref().map(|s| s.sheets.clone()).unwrap_or_default()
                                        });
                                        let active_id = sheet_grid.with(|g| g.active_sheet);
                                        tabs.into_iter().map(|tab| {
                                            let id = tab.id;
                                            let is_active = id == active_id;
                                            view! {
                                                <button
                                                    type="button"
                                                    class="btn btn-secondary btn-xs sheet-tab"
                                                    class:active=is_active
                                                    role="tab"
                                                    aria-selected=if is_active { "true" } else { "false" }
                                                    data-sheet-tab=id.0.to_string()
                                                    on:click=move |_| {
                                                        sheet_input(SheetInput::Sheet(id));
                                                    }
                                                >
                                                    <bdi>{tab.name}</bdi>
                                                </button>
                                            }
                                        }).collect_view()
                                    }}
                                    <span class="pdf-meta-chip" id="sheetLiveStatus" role="status" aria-live="polite">
                                        {move || sheet_live.get()}
                                    </span>
                                </div>
                            </section>
                        </Show>
                        // Pixels come from the engine worker. The canvas belongs to the
                        // shell, so a stopped worker never strands it.
                        <section
                            class="engine-panel"
                            id="enginePanel"
                            aria-label=move || strings.get().engine_label
                            data-engine-status=move || engine_view.get().status.as_str()
                            data-engine-generation=move || engine_view.get().generation.to_string()
                            data-engine-rev=move || engine_view.get().rev.to_string()
                            data-engine-frames=move || engine_view.get().frames.to_string()
                            data-engine-mode=move || engine_view.get().mode.map_or("none", PixelMode::as_str)
                            data-engine-fonts=move || engine_view.get().pack_source.map_or("none", PackSource::as_str)
                            data-engine-drafts=move || engine_view.get().drafts.to_string()
                            data-engine-sync=move || engine_view.get().in_sync.to_string()
                            data-engine-rich=move || engine_view.get().rich.to_string()
                            data-engine-use=move || engine_mode().map_or("text", Mode::as_str)
                            data-engine-scroll=move || engine_view.get().scroll.to_string()
                            data-engine-saved=move || engine_saved.get().to_string()
                        >
                            <div hidden=move || !engine_view.get().rich>
                                <RichToolbar editor=rich strings=strings />
                            </div>
                            <div
                                class="engine-canvas-stage engine-stage"
                                class:rich=move || engine_view.get().rich
                                id="pdfViewport"
                                dir="ltr"
                                tabindex=move || if is_pdf_document.get() { "0" } else { "-1" }
                                on:keydown=move |ev: ev::KeyboardEvent| {
                                    if !is_pdf_document.get_untracked() || ev.is_composing() {
                                        return;
                                    }
                                    let delta = match ev.key().as_str() {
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
                                <canvas
                                    class="engine-canvas"
                                    id=CANVAS_ID
                                    aria-hidden="true"
                                    on:click=on_canvas_click
                                    on:wheel=on_canvas_wheel
                                ></canvas>
                                <div class="engine-overlay" hidden=move || !engine_view.get().rich>
                                    <RichOverlay editor=rich view=engine_view strings=strings locale=locale />
                                </div>
                                <Show when=move || is_pdf_document.get()>
                                    <div class="pdf-overlay" id="pdfOverlay">
                                        {move || {
                                            let (slot, rot) = pdf_viewer.with(|v| (v.active_slot, v.active_effective_rotation()));
                                            let boxes = slot
                                                .map(|s| pdf_search.with(|st| st.highlights_for_slot(s, rot)))
                                                .unwrap_or_default();
                                            boxes.into_iter().map(|b| {
                                                let left = format!("{:.3}%", b.left_pct);
                                                let top = format!("{:.3}%", b.top_pct);
                                                let width = format!("{:.3}%", b.width_pct);
                                                let height = format!("{:.3}%", b.height_pct);
                                                view! {
                                                    <span
                                                        class="pdf-highlight"
                                                        class:active=b.active
                                                        data-box-left=left.clone()
                                                        data-box-top=top.clone()
                                                        style:left=left
                                                        style:top=top
                                                        style:width=width
                                                        style:height=height
                                                    ></span>
                                                }
                                            }).collect_view()
                                        }}
                                        {move || {
                                            let rot = pdf_viewer.with(WathaeqViewerState::active_effective_rotation);
                                            let links = pdf_viewer.with(WathaeqViewerState::active_page_links);
                                            let blocked_txt = strings.get().pdf_blocked_link;
                                            links.into_iter().map(|link| {
                                                let (x0, y0, x1, y1) = link.rect.rotated_unit(rot);
                                                let left = format!("{:.3}%", (x0 * 100.0).clamp(0.0, 100.0));
                                                let top = format!("{:.3}%", (y0 * 100.0).clamp(0.0, 100.0));
                                                let width = format!("{:.3}%", ((x1 - x0) * 100.0).clamp(4.0, 100.0));
                                                let height = format!("{:.3}%", ((y1 - y0) * 100.0).clamp(3.0, 100.0));
                                                let link_id = link.id.to_string();
                                                match link.kind {
                                                    LinkKind::BlockedAction => view! {
                                                        <span
                                                            class="pdf-link pdf-link-blocked"
                                                            aria-disabled="true"
                                                            data-link-id=link_id
                                                            style:left=left
                                                            style:top=top
                                                            style:width=width
                                                            style:height=height
                                                        >
                                                            {blocked_txt.clone()}
                                                        </span>
                                                    }.into_any(),
                                                    LinkKind::SafeExternal => {
                                                        let link_clone = link.clone();
                                                        view! {
                                                            <button
                                                                type="button"
                                                                class="pdf-link pdf-link-safe"
                                                                data-link-id=link_id
                                                                style:left=left
                                                                style:top=top
                                                                style:width=width
                                                                style:height=height
                                                                on:click=move |_| {
                                                                    pdf_viewer.update(|v| {
                                                                        let _ = v.activate_link(&link_clone);
                                                                    });
                                                                }
                                                            >
                                                                <bdi>{link.target.clone()}</bdi>
                                                            </button>
                                                        }.into_any()
                                                    }
                                                    LinkKind::InternalPage(_) => {
                                                        let link_clone = link.clone();
                                                        view! {
                                                            <button
                                                                type="button"
                                                                class="pdf-link pdf-link-internal"
                                                                data-link-id=link_id
                                                                style:left=left
                                                                style:top=top
                                                                style:width=width
                                                                style:height=height
                                                                on:click=move |_| {
                                                                    let act = pdf_viewer
                                                                        .try_update(|v| v.activate_link(&link_clone))
                                                                        .unwrap_or(LinkActivation::Blocked);
                                                                    match act {
                                                                        LinkActivation::NavigatedPage(idx) => {
                                                                            handle_page_nav(PageNavOutcome::Selected(idx));
                                                                        }
                                                                        LinkActivation::NeedPageMeta(idx) => {
                                                                            handle_page_nav(PageNavOutcome::NeedPageMeta(idx));
                                                                        }
                                                                        LinkActivation::Blocked
                                                                        | LinkActivation::ConfirmExternal(_) => {}
                                                                    }
                                                                }
                                                            >
                                                                "#"
                                                            </button>
                                                        }.into_any()
                                                    }
                                                }
                                            }).collect_view()
                                        }}
                                    </div>
                                </Show>
                            </div>
                            <DraftReview
                                draft=draft_shown
                                blocked=draft_blocked
                                on_apply=apply_draft
                                on_discard=discard_draft
                                strings=strings
                            />
                            <div class="engine-semantics" id=SEMANTICS_ID aria-hidden=move || editable.get().to_string()></div>
                            <div class="engine-bar">
                                <span class="engine-status" id="engineStatus" role="status">{engine_status_text}</span>
                                <span class="engine-status" id="engineMode" hidden=move || engine_mode().is_none()>
                                    {move || match engine_mode() {
                                        Some(Mode::Editing) => strings.get().rich_mode_editing,
                                        Some(Mode::Reading) => strings.get().rich_mode_reading,
                                        None => String::new(),
                                    }}
                                </span>
                                <span class="engine-status" id="engineSubstituted" hidden=move || !engine_view.get().substituted>
                                    {move || strings.get().engine_substituted}
                                </span>
                                <span class="engine-status" id="enginePartial" role="status" hidden=move || !engine_view.get().partial>
                                    {move || strings.get().engine_partial}
                                </span>
                                <button
                                    type="button"
                                    class="btn"
                                    id="engineRetry"
                                    hidden=move || !engine_view.get().status.is_terminal()
                                    on:click=engine_retry
                                >
                                    {move || strings.get().engine_retry}
                                </button>
                                <button
                                    type="button"
                                    class="btn"
                                    id="engineRecover"
                                    hidden=move || {
                                        let view = engine_view.get();
                                        !(view.drafts || view.status.is_terminal())
                                    }
                                    on:click=engine_recover
                                >
                                    {move || strings.get().engine_recover_edits}
                                </button>
                                <span class="engine-status" id="engineUnsynced" role="status" hidden=move || !engine_view.get().unsynced>
                                    {move || strings.get().engine_unsynced}
                                </span>
                                <button
                                    type="button"
                                    class="btn"
                                    id="engineDiscard"
                                    hidden=move || {
                                        let view = engine_view.get();
                                        view.status.is_terminal() || !(view.drafts || view.unsynced)
                                    }
                                    // An edit that is still on its way decides the text.
                                    disabled=move || engine_view.get().busy
                                    on:click=engine_discard
                                >
                                    {move || strings.get().engine_discard_edits}
                                </button>
                                <span class="engine-status" id="engineCheckpointNote" role="status" hidden=move || !engine_view.get().checkpoint>
                                    {move || strings.get().engine_checkpoint_note}
                                </span>
                                <button
                                    type="button"
                                    class="btn"
                                    id="engineCheckpoint"
                                    hidden=move || !engine_view.get().checkpoint
                                    on:click=engine_checkpoint
                                >
                                    {move || strings.get().engine_checkpoint}
                                </button>
                            </div>
                        </section>
                        <div class="editor-footer-bar">
                            <span class="editor-meta" id="editorMeta">{word_meta_text}</span>
                            <div class="toolbar-right">
                                <button
                                    type="button"
                                    class="icon-btn"
                                    id="btnCloseDoc"
                                    aria-label=move || strings.get().back_to_launcher
                                    aria-describedby="tip-close-doc"
                                    data-tip="tip-close-doc"
                                    inner_html=icons::LAUNCHER
                                    on:click=on_back_to_launcher
                                ></button>
                                {tip("tip-close-doc", move || strings.get().back_to_launcher, None)}
                                <button
                                    type="button"
                                    class="btn btn-primary"
                                    id="btnSaveDoc"
                                    disabled=move || !save_enabled.get()
                                    on:click=move |_| {
                                        trigger_save_copy();
                                        // A button that acts on the document gives the
                                        // keyboard back to it, so the next key, such as
                                        // undo, goes to the text. Tab still reaches the
                                        // button: only activating it moves focus.
                                        if engine_view.get_untracked().rich {
                                            rich.focus();
                                        } else if let Some(surface) = editor_ref.get_untracked() {
                                            let _ = surface.focus();
                                        }
                                    }
                                >
                                    {move || strings.get().save_copy}
                                </button>
                            </div>
                        </div>
                    </div>
                </div>

                <div>
                    <div class="section-header">
                        <span class="section-label">{move || strings.get().apps_heading}</span>
                    </div>
                    <div class="app-grid" class:doc-open=move || filename.get().is_some() role="list">
                        <span class="app-cell" role="listitem">
                            <button
                                type="button"
                                class="app-card"
                                class:active-app=move || active_app_key() == Some(WebEngine::Wathaeq)
                                data-app="wathaeq"
                                aria-label=move || format!("{} · {}", strings.get().app_wathaeq, strings.get().type_wathaeq)
                                aria-describedby="tip-app-wathaeq"
                                data-tip="tip-app-wathaeq"
                                aria-keyshortcuts=move || filename.get().is_none().then_some("1")
                                on:click=move |_| launch_engine_action(WebEngine::Wathaeq)
                            >
                                <span class="app-badge" aria-hidden="true">
                                    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round">
                                        <path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z"/>
                                        <polyline points="14 2 14 8 20 8"/>
                                        <path d="M9 15l6-6"/>
                                    </svg>
                                </span>
                                <span class="app-key" aria-hidden="true">"1"</span>
                            </button>
                            {tip("tip-app-wathaeq", move || format!("{} · {}", strings.get().app_wathaeq, strings.get().type_wathaeq), Some("1"))}
                        </span>

                        <span class="app-cell" role="listitem">
                            <button
                                type="button"
                                class="app-card"
                                class:active-app=move || active_app_key() == Some(WebEngine::Nosos)
                                data-app="nosos"
                                aria-label=move || format!("{} · {}", strings.get().app_nosos, strings.get().type_nosos)
                                aria-describedby="tip-app-nosos"
                                data-tip="tip-app-nosos"
                                aria-keyshortcuts=move || filename.get().is_none().then_some("2")
                                on:click=move |_| launch_engine_action(WebEngine::Nosos)
                            >
                                <span class="app-badge" aria-hidden="true">
                                    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round">
                                        <path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z"/>
                                        <polyline points="14 2 14 8 20 8"/>
                                        <line x1="8" y1="13" x2="16" y2="13"/>
                                        <line x1="8" y1="17" x2="13" y2="17"/>
                                    </svg>
                                </span>
                                <span class="app-key" aria-hidden="true">"2"</span>
                            </button>
                            {tip("tip-app-nosos", move || format!("{} · {}", strings.get().app_nosos, strings.get().type_nosos), Some("2"))}
                        </span>

                        <span class="app-cell" role="listitem">
                            <button
                                type="button"
                                class="app-card"
                                class:active-app=move || active_app_key() == Some(WebEngine::Jadawel)
                                data-app="jadawel"
                                aria-label=move || format!("{} · {}", strings.get().app_jadawel, strings.get().type_jadawel)
                                aria-describedby="tip-app-jadawel"
                                data-tip="tip-app-jadawel"
                                aria-keyshortcuts=move || filename.get().is_none().then_some("3")
                                on:click=move |_| launch_engine_action(WebEngine::Jadawel)
                            >
                                <span class="app-badge" aria-hidden="true">
                                    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round">
                                        <rect x="3" y="4" width="18" height="16" rx="2"/>
                                        <line x1="3" y1="10" x2="21" y2="10"/>
                                        <line x1="3" y1="15" x2="21" y2="15"/>
                                        <line x1="9" y1="4" x2="9" y2="20"/>
                                        <line x1="15" y1="4" x2="15" y2="20"/>
                                    </svg>
                                </span>
                                <span class="app-key" aria-hidden="true">"3"</span>
                            </button>
                            {tip("tip-app-jadawel", move || format!("{} · {}", strings.get().app_jadawel, strings.get().type_jadawel), Some("3"))}
                        </span>

                        <span class="app-cell" role="listitem">
                            <button
                                type="button"
                                class="app-card"
                                class:active-app=move || active_app_key() == Some(WebEngine::Shara2e7)
                                data-app="shara2e7"
                                aria-label=move || format!("{} · {}", strings.get().app_shara2e7, strings.get().type_shara2e7)
                                aria-describedby="tip-app-shara2e7"
                                data-tip="tip-app-shara2e7"
                                aria-keyshortcuts=move || filename.get().is_none().then_some("4")
                                on:click=move |_| launch_engine_action(WebEngine::Shara2e7)
                            >
                                <span class="app-badge" aria-hidden="true">
                                    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round">
                                        <rect x="3" y="4" width="18" height="13" rx="2"/>
                                        <polygon points="10 8 15 10.5 10 13 10 8"/>
                                        <line x1="12" y1="17" x2="12" y2="21"/>
                                        <line x1="8" y1="21" x2="16" y2="21"/>
                                    </svg>
                                </span>
                                <span class="app-key" aria-hidden="true">"4"</span>
                            </button>
                            {tip("tip-app-shara2e7", move || format!("{} · {}", strings.get().app_shara2e7, strings.get().type_shara2e7), Some("4"))}
                        </span>

                        <span class="app-cell" role="listitem">
                            <button
                                type="button"
                                class="app-card"
                                class:active-app=move || active_app_key() == Some(WebEngine::Rosoom)
                                data-app="rosoom"
                                aria-label=move || format!("{} · {}", strings.get().app_rosoom, strings.get().type_rosoom)
                                aria-describedby="tip-app-rosoom"
                                data-tip="tip-app-rosoom"
                                aria-keyshortcuts=move || filename.get().is_none().then_some("5")
                                on:click=move |_| launch_engine_action(WebEngine::Rosoom)
                            >
                                <span class="app-badge" aria-hidden="true">
                                    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round">
                                        <rect x="3" y="4" width="7" height="6" rx="1.5"/>
                                        <rect x="14" y="14" width="7" height="6" rx="1.5"/>
                                        <path d="M10 7h4a3 3 0 0 1 3 3v4"/>
                                    </svg>
                                </span>
                                <span class="app-key" aria-hidden="true">"5"</span>
                            </button>
                            {tip("tip-app-rosoom", move || format!("{} · {}", strings.get().app_rosoom, strings.get().type_rosoom), Some("5"))}
                        </span>

                        <span class="app-cell" role="listitem">
                            <button
                                type="button"
                                class="app-card"
                                data-app="sign"
                                aria-label=move || format!("{} · {}", strings.get().app_sign, strings.get().type_sign)
                                aria-describedby="tip-app-sign"
                                data-tip="tip-app-sign"
                                on:click=move |_| launch_engine_action(WebEngine::Wathaeq)
                            >
                                <span class="app-badge" aria-hidden="true">
                                    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round">
                                        <path d="M3 17c3-6 5-10 7-10 1.5 0 1 6 3 6 1.5 0 3-4 4.5-4 1 0 1.5 2 3.5 2"/>
                                        <line x1="3" y1="20" x2="21" y2="20"/>
                                    </svg>
                                </span>
                            </button>
                            {tip("tip-app-sign", move || format!("{} · {}", strings.get().app_sign, strings.get().type_sign), None)}
                        </span>
                    </div>
                </div>
            </section>

            <aside class="side-rail" aria-label=move || strings.get().side_rail_label>
                <div class="rail-card">
                    <h2 class="rail-title">{move || strings.get().cloud_title}</h2>
                    <p class="rail-sub">{move || strings.get().cloud_sub}</p>
                    <div class="region-list">
                        {REGIONAL_TARGETS.into_iter().map(|entry| {
                            let label = move || {
                                let s = strings.get();
                                match entry.region {
                                    HomeRegion::MeKsa => s.region_sa,
                                    HomeRegion::Eu => s.region_eu,
                                    HomeRegion::Us => s.region_us,
                                    HomeRegion::Ae => s.region_ae,
                                }
                            };
                            if entry.status == RegionalCloudStatus::Active {
                                view! {
                                    <a
                                        class="region-item"
                                        href=entry.origin_url
                                        target="_blank"
                                        rel="noopener noreferrer"
                                        referrerpolicy="no-referrer"
                                    >
                                        <span class="region-meta">
                                            <span class="region-name">{label}</span>
                                            <span class="region-host">{entry.host}</span>
                                        </span>
                                        <svg class="region-arrow" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                                            <line x1="5" y1="12" x2="19" y2="12"/>
                                            <polyline points="12 5 19 12 12 19"/>
                                        </svg>
                                    </a>
                                }.into_any()
                            } else {
                                view! {
                                    <div class="region-item coming-soon" aria-disabled="true">
                                        <span class="region-meta">
                                            <span class="region-name">{label}</span>
                                            <span class="region-host">{entry.host}</span>
                                        </span>
                                        <span
                                            class="state-icon soon-pill"
                                            role="img"
                                            aria-label=move || strings.get().coming_soon
                                            aria-describedby=format!("tip-soon-{}", entry.host)
                                            data-tip=format!("tip-soon-{}", entry.host)
                                            inner_html=icons::CLOCK
                                        ></span>
                                        {tip(format!("tip-soon-{}", entry.host), move || strings.get().coming_soon, None)}
                                    </div>
                                }.into_any()
                            }
                        }).collect_view()}
                    </div>
                </div>

                <div class="shortcuts-card">
                    <div class="shortcuts-title">{move || strings.get().shortcuts_title}</div>
                    <div class="shortcut-list">
                        <div class="shortcut-row">
                            <span>{move || strings.get().open_file}</span>
                            <kbd class="kbd">"⌘O"</kbd>
                        </div>
                        <div class="shortcut-row">
                            <span>{move || strings.get().save_copy}</span>
                            <kbd class="kbd">"⌘S"</kbd>
                        </div>
                        <div class="shortcut-row">
                            <span>{move || strings.get().keep_editing}</span>
                            <kbd class="kbd">"⌘E"</kbd>
                        </div>
                        <div class="shortcut-row">
                            <span>{move || strings.get().switch_lang}</span>
                            <kbd class="kbd">"⌘L"</kbd>
                        </div>
                    </div>
                </div>
            </aside>
        </main>

        <footer
            class="statusbar"
            role="status"
            aria-label=move || strings.get().status_local
            aria-live=move || if status_assertive.get() { "assertive" } else { "polite" }
        >
            <div class="status-group">
                <span
                    class="state-icon state-ok"
                    id="stateNoSignIn"
                    role="img"
                    aria-label=move || strings.get().status_local
                    aria-describedby="tip-no-sign-in"
                    data-tip="tip-no-sign-in"
                    inner_html=icons::UNLOCKED
                ></span>
                {tip("tip-no-sign-in", move || strings.get().status_local, None)}
                <span class="status-divider hide-sm">"|"</span>
                <span class="status-file hide-sm" id="statusFile">
                    <bdi>
                        {move || {
                            let live = status_live.get();
                            if !live.is_empty() {
                                live
                            } else {
                                filename.get().unwrap_or_else(|| strings.get().status_ready)
                            }
                        }}
                    </bdi>
                </span>
            </div>
            <div class="status-group">
                <span
                    class="state-icon"
                    id="stateNotUploaded"
                    role="img"
                    aria-label=move || strings.get().status_offline
                    aria-describedby="tip-not-uploaded"
                    data-tip="tip-not-uploaded"
                    inner_html=icons::CLOUD_OFF
                ></span>
                {tip("tip-not-uploaded", move || strings.get().status_offline, None)}
                <span class="status-divider">"·"</span>
                <span>"Hamza Labs"</span>
            </div>
        </footer>

        <div
            class="toast"
            class:show=move || toast_message.get().is_some()
            id="toast"
            role="status"
            aria-live="polite"
        >
            {move || toast_message.get().unwrap_or_default()}
        </div>
    }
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

/// A key press, as the sheet reads it. AltGr types a character: it is no shortcut.
/// How long the sheet waits for any answer from its worker before it asks again.
const SHEET_ANSWER_MS: u64 = 6_000;

fn sheet_key(ev: &ev::KeyboardEvent) -> SheetKey {
    let alt_gr = ev.get_modifier_state("AltGraph");
    SheetKey {
        key: ev.key(),
        ctrl: (ev.ctrl_key() || ev.meta_key()) && !alt_gr,
        shift: ev.shift_key(),
        alt: ev.alt_key() && !alt_gr,
        composing: ev.is_composing() || ev.key_code() == 229,
        option_types: is_mac(),
    }
}

/// A Mac, where Option types characters.
fn is_mac() -> bool {
    thread_local! {
        static MAC: bool = web_sys::window()
            .and_then(|w| w.navigator().platform().ok())
            .is_some_and(|p| p.starts_with("Mac") || p.starts_with("iP"));
    }
    MAC.with(|mac| *mac)
}
