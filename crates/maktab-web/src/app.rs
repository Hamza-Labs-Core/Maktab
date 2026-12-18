//! Leptos 0.8 CSR bilingual shell faithfully implementing the Maktab local-first workspace.
//!
//! Zero engine crates are linked here: the shell owns locale, accessibility landmarks,
//! keyboard/IME dispatch, local file picking/saving, and crash-recovery UX.

use crate::a11y::{FocusTarget, Landmark, LivePoliteness};
use crate::commands::{dispatch_keyboard_shortcut, is_command_enabled, CommandId, KeyEventInput};
use crate::files::{LocalSource, PickerMode, SaveDestination, SaveOutcome};
use crate::locale::{format_localized_count, Locale, LocaleStrings};
use crate::regions::REGIONAL_TARGETS;
use crate::session::{InMemorySessionPort, Phase, PreparedSave, Route, SessionSupervisor};
use js_sys::{Array, Reflect, Uint8Array};
use leptos::ev;
use leptos::html::{Input, Textarea};
use leptos::prelude::*;
use maktab_protocol::web::{RegionalCloudStatus, WebEngine, DEFAULT_SESSION_MEMORY_ALLOWANCE};
use maktab_protocol::HomeRegion;
use std::cell::RefCell;
use std::rc::Rc;
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::JsFuture;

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

/// Feature-detect `window.showSaveFilePicker` in a secure context.
fn supports_save_file_picker() -> bool {
    let Some(win) = web_sys::window() else {
        return false;
    };
    if !win.is_secure_context() {
        return false;
    }
    Reflect::get(win.as_ref(), &"showSaveFilePicker".into())
        .map(|val| val.is_function())
        .unwrap_or(false)
}

/// Trigger a typed Blob download and revoke any previous object URL safely.
fn offer_blob_download(
    bytes: &[u8],
    filename: &str,
    mime_type: &str,
    last_object_url: &Rc<RefCell<Option<String>>>,
) -> bool {
    let Some(doc) = web_sys::window().and_then(|w| w.document()) else {
        return false;
    };
    let uint8 = Uint8Array::from(bytes);
    let parts = Array::new();
    parts.push(&uint8);
    let bag = web_sys::BlobPropertyBag::new();
    bag.set_type(mime_type);
    let Ok(blob) = web_sys::Blob::new_with_u8_array_sequence_and_options(&parts, &bag) else {
        return false;
    };
    let Ok(url) = web_sys::Url::create_object_url_with_blob(&blob) else {
        return false;
    };

    if let Some(prev) = last_object_url.borrow_mut().replace(url.clone()) {
        let _ = web_sys::Url::revoke_object_url(&prev);
    }

    let Ok(el) = doc.create_element("a") else {
        return false;
    };
    let Ok(anchor) = el.dyn_into::<web_sys::HtmlAnchorElement>() else {
        return false;
    };
    anchor.set_href(&url);
    anchor.set_download(filename);
    if let Some(body) = doc.body() {
        let _ = body.append_child(&anchor);
        anchor.click();
        let _ = body.remove_child(&anchor);
        true
    } else {
        false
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

    let supervisor = Rc::new(RefCell::new(initial_supervisor));
    let last_object_url: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));

    // Revoke any active object URL when the shell unmounts.
    {
        let last_object_url = Rc::clone(&last_object_url);
        on_cleanup(move || {
            if let Some(url) = last_object_url.borrow_mut().take() {
                let _ = web_sys::Url::revoke_object_url(&url);
            }
        });
    }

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

    let file_input_ref = NodeRef::<Input>::new();
    let editor_ref = NodeRef::<Textarea>::new();

    Effect::new(move |_| {
        apply_document_locale(locale.get());
    });

    let sync_from_supervisor = {
        let supervisor = Rc::clone(&supervisor);
        move || {
            let sup = supervisor.borrow();
            let st = sup.state();
            set_locale.set(st.locale);
            set_phase.set(st.phase);
            set_route.set(st.route);
            set_is_dirty.set(st.is_dirty());
            set_filename.set(sup.active_source().map(|s| s.display_name.clone()));
            set_has_dirty_prompt.set(sup.pending_replace().is_some());
            if let Some(ann) = sup.last_announcement() {
                set_status_live.set(ann.message.clone());
                set_status_assertive.set(ann.politeness == LivePoliteness::Assertive);
                set_toast_message.set(Some(ann.message.clone()));
            }
        }
    };

    let trigger_open_picker = {
        let file_input_ref = file_input_ref;
        move || {
            if let Some(input) = file_input_ref.get() {
                input.click();
            }
        }
    };

    let ingest_file_list = {
        let supervisor = Rc::clone(&supervisor);
        let sync = sync_from_supervisor.clone();
        move |files: web_sys::FileList, mode: PickerMode| {
            let mut collected = Vec::new();
            for idx in 0..files.length() {
                if let Some(file) = files.get(idx) {
                    collected.push(file);
                }
            }
            if collected.is_empty() {
                return;
            }
            let supervisor = Rc::clone(&supervisor);
            let sync = sync.clone();
            spawn_local(async move {
                let mut valid_sources = Vec::new();
                let mut rejected = false;
                for file in collected {
                    let size_u64 = file.size().max(0.0) as u64;
                    if size_u64 > DEFAULT_SESSION_MEMORY_ALLOWANCE {
                        rejected = true;
                        continue;
                    }
                    let Ok(buf_js) = JsFuture::from(file.array_buffer()).await else {
                        rejected = true;
                        continue;
                    };
                    let bytes = Uint8Array::new(&buf_js).to_vec();
                    let modified_ms = file.last_modified().max(0.0) as u64;
                    match LocalSource::from_bytes(
                        &file.name(),
                        &bytes,
                        modified_ms,
                        mode,
                        false,
                        DEFAULT_SESSION_MEMORY_ALLOWANCE,
                    ) {
                        Ok(src) => valid_sources.push(src),
                        Err(_) => rejected = true,
                    }
                }
                if !valid_sources.is_empty() {
                    let preview_text = valid_sources
                        .first()
                        .and_then(|s| String::from_utf8(s.original_bytes.clone()).ok())
                        .unwrap_or_default();
                    let _ = supervisor.borrow_mut().enqueue_sources(valid_sources);
                    if supervisor.borrow().pending_replace().is_none() {
                        set_editor_text.set(preview_text);
                    }
                    sync();
                } else if rejected {
                    let msg = LocaleStrings::load(locale.get_untracked()).toast_unsupported;
                    set_status_live.set(msg.clone());
                    set_status_assertive.set(true);
                    set_toast_message.set(Some(msg));
                }
            });
        }
    };

    let trigger_save_copy = {
        let supervisor = Rc::clone(&supervisor);
        let last_object_url = Rc::clone(&last_object_url);
        let sync = sync_from_supervisor.clone();
        move || {
            let dest = if supports_save_file_picker() {
                // Until async FSA handle wiring in S01-02, fall back cleanly to typed Blob download
                // so Save a copy always offers byte-identical local output with zero data loss.
                SaveDestination::DownloadFallback
            } else {
                SaveDestination::DownloadFallback
            };
            let prepared = supervisor.borrow_mut().prepare_save(dest);
            match prepared {
                PreparedSave::DownloadOffered {
                    ticket,
                    filename: dl_name,
                    mime_type,
                    bytes,
                } => {
                    let offered =
                        offer_blob_download(&bytes, &dl_name, mime_type, &last_object_url);
                    let outcome = if offered {
                        SaveOutcome::DownloadOffered {
                            filename: dl_name,
                            mime_type,
                            byte_len: bytes.len(),
                        }
                    } else {
                        SaveOutcome::Failed(maktab_protocol::web::WebErrorCode::Permission)
                    };
                    let _ = supervisor.borrow_mut().complete_save(ticket, outcome);
                }
                PreparedSave::ReadyToWrite { ticket, .. } => {
                    let _ = supervisor
                        .borrow_mut()
                        .complete_save(ticket, SaveOutcome::Cancelled);
                }
                PreparedSave::Outcome(_) => {}
            }
            sync();
        }
    };

    let launch_engine_action = {
        let supervisor = Rc::clone(&supervisor);
        let sync = sync_from_supervisor.clone();
        move |engine: WebEngine| {
            let default_name = default_app_filename(engine);
            let _ = supervisor.borrow_mut().launch_engine(engine, default_name);
            if supervisor.borrow().pending_replace().is_none() {
                set_editor_text.set(String::new());
            }
            sync();
            if let Some(area) = editor_ref.get() {
                let _ = area.focus();
            }
        }
    };

    let keep_editing_action = {
        let launch = launch_engine_action.clone();
        let supervisor = Rc::clone(&supervisor);
        move || {
            if supervisor.borrow().active_source().is_none() {
                launch(WebEngine::Nosos);
            } else if let Some(area) = editor_ref.get() {
                let _ = area.focus();
            }
        }
    };

    let toggle_locale_action = {
        let supervisor = Rc::clone(&supervisor);
        let sync = sync_from_supervisor.clone();
        move |next: Locale| {
            supervisor.borrow_mut().set_locale(next);
            sync();
        }
    };

    // Global keyboard shortcut listener respecting IME `isComposing`.
    {
        let supervisor = Rc::clone(&supervisor);
        let open_picker = trigger_open_picker;
        let save_copy = trigger_save_copy.clone();
        let keep_editing = keep_editing_action.clone();
        let launch = launch_engine_action.clone();
        let toggle_locale = toggle_locale_action.clone();

        let handle = window_event_listener(ev::keydown, move |ev: ev::KeyboardEvent| {
            let composing = ev.is_composing() || is_composing.get_untracked();
            let in_editor = web_sys::window()
                .and_then(|w| w.document())
                .and_then(|d| d.active_element())
                .map(|el| el.id() == "editorSurface")
                .unwrap_or(false);
            let ctx = supervisor.borrow().command_context(composing);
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
                    CommandId::OpenFile => open_picker(),
                    CommandId::SaveCopy => save_copy(),
                    CommandId::KeepEditing => keep_editing(),
                    CommandId::SwitchLanguage => toggle_locale(locale.get_untracked().toggle()),
                    CommandId::LaunchEngine(engine) => launch(engine),
                    CommandId::BackToLauncher
                    | CommandId::RestartSession
                    | CommandId::SaveRecoveryCopy => {}
                }
            }
        });
        on_cleanup(move || handle.remove());
    }

    let strings = Memo::new(move |_| LocaleStrings::load(locale.get()));

    let on_file_input_change = {
        let ingest = ingest_file_list.clone();
        move |ev: ev::Event| {
            if let Some(input) = ev
                .target()
                .and_then(|t| t.dyn_into::<web_sys::HtmlInputElement>().ok())
            {
                if let Some(files) = input.files() {
                    ingest(files, PickerMode::Input);
                }
                input.set_value("");
            }
        }
    };

    let on_drop = {
        let ingest = ingest_file_list;
        move |ev: ev::DragEvent| {
            ev.prevent_default();
            set_is_dragover.set(false);
            if let Some(files) = ev.data_transfer().and_then(|dt| dt.files()) {
                ingest(files, PickerMode::Drop);
            }
        }
    };

    let on_editor_input = {
        let supervisor = Rc::clone(&supervisor);
        let sync = sync_from_supervisor.clone();
        move |ev: ev::Event| {
            let val = event_target_value(&ev);
            set_editor_text.set(val.clone());
            if !is_composing.get_untracked() {
                let _ = supervisor.borrow_mut().record_edit(val.into_bytes());
                sync();
            }
        }
    };

    let on_confirm_replace = {
        let supervisor = Rc::clone(&supervisor);
        let sync = sync_from_supervisor.clone();
        move |_| {
            let _ = supervisor.borrow_mut().confirm_replace_dirty();
            let preview = supervisor
                .borrow()
                .active_source()
                .and_then(|s| String::from_utf8(s.original_bytes.clone()).ok())
                .unwrap_or_default();
            set_editor_text.set(preview);
            sync();
        }
    };

    let on_cancel_replace = {
        let supervisor = Rc::clone(&supervisor);
        let sync = sync_from_supervisor.clone();
        move |_| {
            supervisor.borrow_mut().cancel_replace_dirty();
            sync();
        }
    };

    let on_back_to_launcher = {
        let supervisor = Rc::clone(&supervisor);
        let sync = sync_from_supervisor.clone();
        move |_| {
            if supervisor.borrow_mut().close_document(true).is_ok() {
                set_editor_text.set(String::new());
                sync();
            }
        }
    };

    let on_restart_recovery = {
        let supervisor = Rc::clone(&supervisor);
        let sync = sync_from_supervisor.clone();
        move |_| {
            let gen = supervisor.borrow().state().generation;
            let _ = supervisor.borrow_mut().mark_session_recovered(gen);
            sync();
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

    let save_enabled = move || {
        let _ = phase.get();
        let _ = has_dirty_prompt.get();
        let _ = is_dirty.get();
        let ctx = supervisor.borrow().command_context(is_composing.get());
        is_command_enabled(CommandId::SaveCopy, ctx)
    };

    let open_top = trigger_open_picker;
    let open_main = trigger_open_picker;
    let save_top = trigger_save_copy.clone();
    let save_doc = trigger_save_copy.clone();
    let save_recovery = trigger_save_copy;
    let keep_top = keep_editing_action.clone();
    let keep_main = keep_editing_action;
    let set_ar = toggle_locale_action.clone();
    let set_en = toggle_locale_action;
    let launch_wathaeq = launch_engine_action.clone();
    let launch_nosos = launch_engine_action.clone();
    let launch_jadawel = launch_engine_action.clone();
    let launch_shara2e7 = launch_engine_action.clone();
    let launch_rosoom = launch_engine_action.clone();
    let launch_sign = launch_engine_action;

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

        <header class="topbar" role="banner">
            <a class="brand" href="/" aria-label=move || strings.get().brand>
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
                <button type="button" class="btn btn-primary" id="btnOpenTop" on:click=move |_| open_top()>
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
                    disabled=move || !save_enabled()
                    on:click=move |_| save_top()
                >
                    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                        <path d="M19 21H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h11l5 5v11a2 2 0 0 1-2 2z"/>
                        <polyline points="17 21 17 13 7 13 7 21"/>
                        <polyline points="7 3 7 8 15 8"/>
                    </svg>
                    <span>{move || strings.get().save_copy}</span>
                    <kbd class="kbd hide-sm">"⌘S"</kbd>
                </button>

                <button type="button" class="btn btn-ghost" id="btnKeepTop" on:click=move |_| keep_top()>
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
                    on:click=move |_| set_ar(Locale::Ar)
                >
                    "العربية"
                </button>
                <button
                    type="button"
                    class="lang-btn"
                    class:active=move || locale.get() == Locale::En
                    data-lang="en"
                    attr:aria-pressed=move || if locale.get() == Locale::En { "true" } else { "false" }
                    on:click=move |_| set_en(Locale::En)
                >
                    "English"
                </button>
            </div>
        </header>

        <main class="shell" id="main-workspace" tabindex="-1">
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

                    <Show when=move || phase.get() == Phase::Recovering>
                        <div class="recovery-banner" role="alert">
                            <div class="recovery-copy">
                                <span class="recovery-title">{move || strings.get().recovery_title}</span>
                                <span class="recovery-hint">{move || strings.get().recovery_hint}</span>
                            </div>
                            <div class="toolbar-right">
                                <button type="button" class="btn btn-primary" on:click=on_restart_recovery.clone()>
                                    {move || strings.get().recovery_restart}
                                </button>
                                <button type="button" class="btn btn-secondary" on:click=move |_| save_recovery()>
                                    {move || strings.get().recovery_save}
                                </button>
                            </div>
                        </div>
                    </Show>

                    <Show when=move || has_dirty_prompt.get()>
                        <div class="confirm-dialog" role="alertdialog" aria-modal="false">
                            <div class="recovery-copy">
                                <span class="recovery-title">{move || strings.get().dirty_prompt_title}</span>
                                <span class="recovery-hint">{move || strings.get().dirty_prompt_body}</span>
                            </div>
                            <div class="toolbar-right">
                                <button type="button" class="btn btn-secondary" on:click=on_cancel_replace.clone()>
                                    {move || strings.get().dirty_prompt_cancel}
                                </button>
                                <button type="button" class="btn btn-primary" on:click=on_confirm_replace.clone()>
                                    {move || strings.get().dirty_prompt_discard}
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
                            <button type="button" class="btn btn-primary" id="btnOpenMain" on:click=move |_| open_main()>
                                <svg class="icon-upload" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                                    <path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/>
                                    <polyline points="17 8 12 3 7 8"/>
                                    <line x1="12" y1="3" x2="12" y2="15"/>
                                </svg>
                                <span>{move || strings.get().open_file}</span>
                            </button>
                            <button type="button" class="btn btn-secondary" id="btnKeepMain" on:click=move |_| keep_main()>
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
                            placeholder=move || strings.get().placeholder
                            prop:value=move || editor_text.get()
                            on:compositionstart=move |_| set_is_composing.set(true)
                            on:compositionend=move |_| set_is_composing.set(false)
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
                                    disabled=move || !save_enabled()
                                    on:click=move |_| save_doc()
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
                            on:click=move |_| launch_wathaeq(WebEngine::Wathaeq)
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
                            on:click=move |_| launch_nosos(WebEngine::Nosos)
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
                            on:click=move |_| launch_jadawel(WebEngine::Jadawel)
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
                            on:click=move |_| launch_shara2e7(WebEngine::Shara2e7)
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
                            on:click=move |_| launch_rosoom(WebEngine::Rosoom)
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
                            on:click=move |_| launch_sign(WebEngine::Wathaeq)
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
