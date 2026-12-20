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
    dispatch_keyboard_shortcut, is_command_enabled, palette_matches, shortcut_label, CommandId,
    KeyEventInput,
};
use crate::files::{PickerMode, SaveDestination, SaveOutcome};
use crate::font_cache::PackSource;
use crate::graphemes::{GraphemeIndex, Snap};
use crate::icons;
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
use crate::worker_host::{EngineEvent, EngineHost, EngineView, CANVAS_ID, SEMANTICS_ID};
use js_sys::Array;
use leptos::ev;
use leptos::html::{Button, Input, Textarea};
use leptos::prelude::*;
use maktab_protocol::web::frame::{CommandFamily, PixelMode};
use maktab_protocol::web::{
    LocalFormat, RegionalCloudStatus, WebEngine, WebErrorCode, DEFAULT_SESSION_MEMORY_ALLOWANCE,
};
use maktab_protocol::HomeRegion;
use std::collections::VecDeque;
use std::rc::Rc;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::spawn_local;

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
                let text = source.can_edit_text()
                    && CommandFamily::of_engine(source.engine) == CommandFamily::Text;
                if engine_session.get_value() != Some(st.session) {
                    engine_session.set_value(Some(st.session));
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
                if engine_session.get_value().is_some() {
                    engine_session.set_value(None);
                    rich.reset();
                    ime_draft.set(None);
                    export_pending.set_value(None);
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
                if supervisor.write_value().record_engine_edit().is_ok() {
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
    });
    Effect::new(move |_| {
        if engine_view.get().rich {
            set_is_composing.set(rich.composing.get());
        }
    });
    Effect::new(move |_| {
        let Some((notice, _)) = rich.notice.get() else {
            return;
        };
        let s = strings.get_untracked();
        announce_error(match notice {
            Notice::Conflict => s.ime_conflict,
            Notice::TooLong => s.rich_too_long,
            Notice::Rejected => s.rich_rejected,
        });
    });
    let engine_mode = move || {
        let view = engine_view.get();
        semantics::mode(view.active, view.rich, editable.get())
    };
    let on_canvas_click = move |ev: ev::MouseEvent| {
        let view = engine_view.get_untracked();
        if view.rich {
            let (x, y) = canvas_point(&ev, view.scroll);
            rich.pointer(x, y);
        }
    };
    let on_canvas_wheel = move |ev: ev::WheelEvent| {
        let view = engine_view.get_untracked();
        if view.rich {
            let delta = ev.delta_y().clamp(-2000.0, 2000.0) as i32;
            engine_host
                .get_value()
                .scroll_to(view.scroll.saturating_add(delta));
        }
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
                area.set_value(&editor_text.get_untracked());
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
    let on_editor_input = move |ev: ev::Event| {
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
            let composing = ev.is_composing() || is_composing.get_untracked();
            let in_editor = web_sys::window()
                .and_then(|w| w.document())
                .and_then(|d| d.active_element())
                .map(|el| el.id() == "editorSurface" || el.id() == semantics::OVERLAY_ID)
                .unwrap_or(false);
            let ctx = supervisor.read_value().command_context(composing);
            let key_str = ev.key();
            let input = KeyEventInput {
                key: &key_str,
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
                            spellcheck="false"
                            aria-label=move || strings.get().editor_label
                            hidden=move || engine_view.get().rich
                            readonly=move || !editable.get() || has_dirty_prompt.get()
                            placeholder=move || if editable.get() { strings.get().placeholder } else if binary_draft.get() { strings.get().binary_draft } else { strings.get().read_only }
                            prop:value=move || editor_text.get()
                            on:compositionstart=on_composition_start
                            on:compositionend=on_composition_end
                            on:input=on_editor_input
                            on:blur=on_editor_blur
                        />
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
                            <div class="engine-stage" class:rich=move || engine_view.get().rich>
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
                    <div class="app-grid" role="list">
                        <span class="app-cell" role="listitem">
                            <button
                                type="button"
                                class="app-card"
                                class:active-app=move || active_app_key() == Some(WebEngine::Wathaeq)
                                data-app="wathaeq"
                                aria-label=move || format!("{} · {}", strings.get().app_wathaeq, strings.get().type_wathaeq)
                                aria-describedby="tip-app-wathaeq"
                                data-tip="tip-app-wathaeq"
                                aria-keyshortcuts="1"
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
                                aria-keyshortcuts="2"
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
                                aria-keyshortcuts="3"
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
                                aria-keyshortcuts="4"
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
                                aria-keyshortcuts="5"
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
