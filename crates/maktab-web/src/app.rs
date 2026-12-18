//! Leptos 0.8 CSR bilingual shell faithfully implementing the Maktab local-first workspace.
//!
//! Zero engine crates are linked here: the shell owns locale, accessibility landmarks,
//! keyboard/IME dispatch, local file picking/saving, and crash-recovery UX.

use crate::a11y::{FocusTarget, Landmark, LivePoliteness};
use crate::browser::{
    picker, picker_error, picker_result, save_to_handle, suggested_name, Candidate, Downloads,
    MAX_QUEUE,
};
use crate::commands::{dispatch_keyboard_shortcut, is_command_enabled, CommandId, KeyEventInput};
use crate::files::{PickerMode, SaveDestination, SaveOutcome};
use crate::locale::{format_localized_count, sanitize_display_filename, Locale, LocaleStrings};
use crate::regions::REGIONAL_TARGETS;
use crate::session::{InMemorySessionPort, Phase, PreparedSave, Route, SessionSupervisor};
use js_sys::Array;
use leptos::ev;
use leptos::html::{Button, Input, Textarea};
use leptos::prelude::*;
use maktab_protocol::web::{
    RegionalCloudStatus, WebEngine, WebErrorCode, DEFAULT_SESSION_MEMORY_ALLOWANCE,
};
use maktab_protocol::HomeRegion;
use std::collections::VecDeque;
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

fn default_app_filename(engine: WebEngine) -> &'static str {
    match engine {
        WebEngine::Wathaeq => "Document.pdf",
        WebEngine::Nosos => "Untitled.txt",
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
    let (is_dragover, set_is_dragover) = signal(false);
    let (has_dirty_prompt, set_has_dirty_prompt) = signal(false);
    let (toast_message, set_toast_message) = signal(Option::<String>::None);
    let (status_live, set_status_live) = signal(String::new());
    let (status_assertive, set_status_assertive) = signal(false);
    let strings = Memo::new(move |_| LocaleStrings::load(locale.get()));
    let file_input_ref = NodeRef::<Input>::new();
    let editor_ref = NodeRef::<Textarea>::new();
    let cancel_ref = NodeRef::<Button>::new();
    let restart_ref = NodeRef::<Button>::new();
    let recovery_save_ref = NodeRef::<Button>::new();
    let invoker = StoredValue::new_local(None::<web_sys::HtmlElement>);

    Effect::new(move |_| apply_document_locale(locale.get()));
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
                "editorSurface"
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
            }
        }
        let announcement = sup.last_announcement();
        set_status_live.set(announcement.map(|a| a.message.clone()).unwrap_or_default());
        set_status_assertive
            .set(announcement.is_some_and(|a| a.politeness == LivePoliteness::Assertive));
        set_toast_message.set(announcement.map(|a| a.message.clone()));
    };
    let enabled = move |cmd| {
        !busy.get_untracked()
            && is_command_enabled(
                cmd,
                supervisor
                    .read_value()
                    .command_context(is_composing.get_untracked()),
            )
    };
    let save_enabled = Memo::new(move |_| {
        phase.track();
        filename.track();
        has_dirty_prompt.track();
        busy.track();
        is_composing.track();
        enabled(CommandId::SaveCopy)
    });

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
    let launch_engine_action = move |engine| {
        if !enabled(CommandId::LaunchEngine(engine)) {
            return;
        }
        remember_focus();
        if supervisor
            .write_value()
            .launch_engine(engine, default_app_filename(engine))
            .is_ok()
        {
            if supervisor.read_value().pending_replace().is_none() {
                changed_document(None);
            } else {
                pending_index.set_value(None);
            }
        }
        sync();
    };
    let keep_editing_action = move || {
        if !enabled(CommandId::KeepEditing) {
            return;
        }
        if supervisor.read_value().active_source().is_none() {
            launch_engine_action(WebEngine::Nosos);
        }
        if let Some(area) = editor_ref.get_untracked() {
            let _ = area.focus();
        }
    };
    let toggle_locale_action = move |next| {
        supervisor.write_value().set_locale(next);
        sync();
    };

    // Global keyboard shortcut listener respecting IME `isComposing`.
    {
        let handle = window_event_listener(ev::keydown, move |ev: ev::KeyboardEvent| {
            let composing = ev.is_composing() || is_composing.get_untracked();
            let in_editor = web_sys::window()
                .and_then(|w| w.document())
                .and_then(|d| d.active_element())
                .map(|el| el.id() == "editorSurface")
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
                    CommandId::BackToLauncher
                    | CommandId::RestartSession
                    | CommandId::SaveRecoveryCopy => {}
                }
            }
        });
        on_cleanup(move || handle.remove());
    }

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
    let on_editor_input = move |ev: ev::Event| {
        if !is_composing.get_untracked() {
            commit_text(event_target_value(&ev));
        }
    };
    let on_composition_end = move |ev: ev::CompositionEvent| {
        commit_text(event_target_value(&ev));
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
    let on_back_to_launcher = move |ev: ev::MouseEvent| {
        ev.prevent_default();
        if !enabled(CommandId::BackToLauncher) {
            return;
        }
        remember_button(&ev);
        let requested = supervisor.write_value().request_close();
        if requested.is_ok() && !supervisor.read_value().pending_close() {
            changed_document(None);
            invoker.set_value(None);
            restore_focus();
        }
        sync();
    };
    let on_restart_recovery = move |_: ev::MouseEvent| {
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

        <header class="topbar" role="banner" aria-label=move || strings.get().brand>
            <a class="brand" href="/" on:click=on_back_to_launcher aria-label=move || strings.get().brand>
                <span class="logo-square" aria-hidden="true">
                    <svg width="21" height="21" viewBox="0 0 24 24" fill="none" stroke="#381424" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round">
                        <path d="M6 3h8l5 5v12a1.5 1.5 0 0 1-1.5 1.5h-11A1.5 1.5 0 0 1 5 20V4.5A1.5 1.5 0 0 1 6.5 3Z"/>
                        <polyline points="14 3 14 8 19 8"/>
                        <line x1="9" y1="14" x2="9" y2="18"/>
                    </svg>
                </span>
                <span class="brand-text">
                    <span class="wordmark">{move || strings.get().brand}</span>
                    <span class="host-tag">{move || strings.get().host_tag}</span>
                </span>
            </a>

            <nav class="topbar-actions" role="toolbar" aria-label=move || strings.get().toolbar_label>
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
                    class="btn btn-secondary"
                    id="btnSaveTop"
                    disabled=move || !save_enabled.get()
                    on:click=move |_| trigger_save_copy()
                >
                    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                        <path d="M19 21H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h11l5 5v11a2 2 0 0 1-2 2z"/>
                        <polyline points="17 21 17 13 7 13 7 21"/>
                        <polyline points="7 3 7 8 15 8"/>
                    </svg>
                    <span>{move || strings.get().save_copy}</span>
                    <kbd class="kbd hide-sm">"⌘S"</kbd>
                </button>

                <button type="button" class="btn btn-ghost" id="btnKeepTop" on:click=move |_| keep_editing_action()>
                    <span>{move || strings.get().keep_editing}</span>
                </button>
            </nav>

            <div class="lang-pill" role="group" aria-label=move || strings.get().lang_switcher_label>
                <button
                    type="button"
                    class="lang-btn"
                    class:active=move || locale.get() == Locale::Ar
                    data-lang="ar"
                    attr:aria-pressed=move || if locale.get() == Locale::Ar { "true" } else { "false" }
                    on:click=move |_| toggle_locale_action(Locale::Ar)
                >
                    "العربية"
                </button>
                <button
                    type="button"
                    class="lang-btn"
                    class:active=move || locale.get() == Locale::En
                    data-lang="en"
                    attr:aria-pressed=move || if locale.get() == Locale::En { "true" } else { "false" }
                    on:click=move |_| toggle_locale_action(Locale::En)
                >
                    "English"
                </button>
            </div>
        </header>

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
                            <span class="mode-chip" class:dirty=move || is_dirty.get() id="modeChip">
                                {move || if is_dirty.get() {
                                    strings.get().status_dirty
                                } else {
                                    strings.get().local_only
                                }}
                            </span>
                        </div>
                    </div>

                    <Show when=move || downloads.available.get()>
                        <a id="retryDownload" href="#" class="btn btn-ghost" on:click=move |ev: ev::MouseEvent| {
                            ev.prevent_default();
                            let _ = downloads.click();
                        }>{move || strings.get().retry_download}</a>
                    </Show>
                    <Show when=move || !queued.get().is_empty()>
                        <div class="toolbar-right" id="queuedFiles">
                            <span role="status">{move || format!("{} ({})", strings.get().queued_files, format_localized_count(locale.get(), queued.get().len()))}</span>
                            <button type="button" id="nextFile" class="btn btn-secondary" on:click=move |ev| { remember_button(&ev); activate(0); }>
                                {move || strings.get().next_file}
                            </button>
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
                                <button type="button" class="btn btn-primary" node_ref=restart_ref disabled=move || busy.get() || has_dirty_prompt.get() on:click=on_restart_recovery>
                                    {move || strings.get().recovery_restart}
                                </button>
                                <button type="button" class="btn btn-secondary" node_ref=recovery_save_ref disabled=move || busy.get() || has_dirty_prompt.get() on:click=move |_| save_recovery()>
                                    {move || strings.get().recovery_save}
                                </button>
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
                                <button type="button" class="btn btn-secondary" node_ref=cancel_ref on:click=on_cancel_replace>
                                    {move || strings.get().dirty_prompt_cancel}
                                </button>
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
                            <button type="button" class="btn btn-secondary" id="btnKeepMain" on:click=move |_| keep_editing_action()>
                                <span>{move || strings.get().keep_editing}</span>
                            </button>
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
                            readonly=move || !editable.get() || has_dirty_prompt.get()
                            placeholder=move || if editable.get() { strings.get().placeholder } else if binary_draft.get() { strings.get().binary_draft } else { strings.get().read_only }
                            prop:value=move || editor_text.get()
                            on:compositionstart=move |_| set_is_composing.set(true)
                            on:compositionend=on_composition_end
                            on:input=on_editor_input
                        />
                        <div class="editor-footer-bar">
                            <span class="editor-meta" id="editorMeta">{word_meta_text}</span>
                            <div class="toolbar-right">
                                <button type="button" class="btn btn-ghost" id="btnCloseDoc" on:click=on_back_to_launcher>
                                    {move || strings.get().back_to_launcher}
                                </button>
                                <button
                                    type="button"
                                    class="btn btn-primary"
                                    id="btnSaveDoc"
                                    disabled=move || !save_enabled.get()
                                    on:click=move |_| trigger_save_copy()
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
                        <button
                            type="button"
                            class="app-card"
                            class:active-app=move || active_app_key() == Some(WebEngine::Wathaeq)
                            data-app="wathaeq"
                            role="listitem"
                            on:click=move |_| launch_engine_action(WebEngine::Wathaeq)
                        >
                            <span class="app-badge" aria-hidden="true">
                                <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round">
                                    <path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z"/>
                                    <polyline points="14 2 14 8 20 8"/>
                                    <path d="M9 15l6-6"/>
                                </svg>
                            </span>
                            <span class="app-info">
                                <span class="app-name">{move || strings.get().app_wathaeq}</span>
                                <span class="app-type">{move || strings.get().type_wathaeq}</span>
                            </span>
                            <span class="app-key">"1"</span>
                        </button>

                        <button
                            type="button"
                            class="app-card"
                            class:active-app=move || active_app_key() == Some(WebEngine::Nosos)
                            data-app="nosos"
                            role="listitem"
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
                            <span class="app-info">
                                <span class="app-name">{move || strings.get().app_nosos}</span>
                                <span class="app-type">{move || strings.get().type_nosos}</span>
                            </span>
                            <span class="app-key">"2"</span>
                        </button>

                        <button
                            type="button"
                            class="app-card"
                            class:active-app=move || active_app_key() == Some(WebEngine::Jadawel)
                            data-app="jadawel"
                            role="listitem"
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
                            <span class="app-info">
                                <span class="app-name">{move || strings.get().app_jadawel}</span>
                                <span class="app-type">{move || strings.get().type_jadawel}</span>
                            </span>
                            <span class="app-key">"3"</span>
                        </button>

                        <button
                            type="button"
                            class="app-card"
                            class:active-app=move || active_app_key() == Some(WebEngine::Shara2e7)
                            data-app="shara2e7"
                            role="listitem"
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
                            <span class="app-info">
                                <span class="app-name">{move || strings.get().app_shara2e7}</span>
                                <span class="app-type">{move || strings.get().type_shara2e7}</span>
                            </span>
                            <span class="app-key">"4"</span>
                        </button>

                        <button
                            type="button"
                            class="app-card"
                            class:active-app=move || active_app_key() == Some(WebEngine::Rosoom)
                            data-app="rosoom"
                            role="listitem"
                            on:click=move |_| launch_engine_action(WebEngine::Rosoom)
                        >
                            <span class="app-badge" aria-hidden="true">
                                <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round">
                                    <rect x="3" y="4" width="7" height="6" rx="1.5"/>
                                    <rect x="14" y="14" width="7" height="6" rx="1.5"/>
                                    <path d="M10 7h4a3 3 0 0 1 3 3v4"/>
                                </svg>
                            </span>
                            <span class="app-info">
                                <span class="app-name">{move || strings.get().app_rosoom}</span>
                                <span class="app-type">{move || strings.get().type_rosoom}</span>
                            </span>
                            <span class="app-key">"5"</span>
                        </button>

                        <button
                            type="button"
                            class="app-card"
                            data-app="sign"
                            role="listitem"
                            on:click=move |_| launch_engine_action(WebEngine::Wathaeq)
                        >
                            <span class="app-badge" aria-hidden="true">
                                <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round">
                                    <path d="M3 17c3-6 5-10 7-10 1.5 0 1 6 3 6 1.5 0 3-4 4.5-4 1 0 1.5 2 3.5 2"/>
                                    <line x1="3" y1="20" x2="21" y2="20"/>
                                </svg>
                            </span>
                            <span class="app-info">
                                <span class="app-name">{move || strings.get().app_sign}</span>
                                <span class="app-type">{move || strings.get().type_sign}</span>
                            </span>
                            <span class="app-key">"6"</span>
                        </button>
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
                                        <span class="soon-pill">{move || strings.get().coming_soon}</span>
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
                <span class="status-pill">
                    <span class="status-dot" aria-hidden="true"></span>
                    <span>{move || strings.get().status_local}</span>
                </span>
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
                <span>{move || strings.get().status_offline}</span>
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
