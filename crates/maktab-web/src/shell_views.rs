//! Imperative Leptos 0.8 views for the command palette and engine status bar.
//!
//! Keeps `AppShell` free of bulky `tachys` tuple/list monomorphizations so the cold
//! launcher WASM stays comfortably under the 750 KiB transfer budget.

use crate::commands::CommandId;
use crate::icons;
use crate::locale::{format_localized_count, Locale, LocaleStrings};
use crate::nosos::semantics::{self, Mode};
use crate::session::Route;
use crate::suite::SUITE_APPS;
use crate::supervisor::EngineStatus;
use crate::worker_host::EngineView;
use leptos::html::{Aside, Div, Footer, Nav};
use leptos::prelude::*;
use maktab_protocol::web::{WebEngine, WebErrorCode};
use wasm_bindgen::prelude::Closure;
use wasm_bindgen::JsCast;
use web_sys::{
    Document, Element, Event, EventTarget, HtmlInputElement, KeyboardEvent, MouseEvent,
    PointerEvent,
};

type ListenerEntry = (EventTarget, &'static str, Closure<dyn FnMut(Event)>);

#[derive(Default)]
struct Listeners {
    entries: Vec<ListenerEntry>,
}

impl Listeners {
    fn on(&mut self, el: &Element, ev: &'static str, f: impl FnMut(Event) + 'static) {
        self.add(el, ev, Closure::new(f));
    }

    /// The part that is the same for every listener, built once.
    fn add(&mut self, el: &Element, ev: &'static str, cb: Closure<dyn FnMut(Event)>) {
        let target: EventTarget = el.clone().into();
        let _ = target.add_event_listener_with_callback(ev, cb.as_ref().unchecked_ref());
        self.entries.push((target, ev, cb));
    }

    fn clear(&mut self) {
        for (target, ev, cb) in self.entries.drain(..) {
            let _ = target.remove_event_listener_with_callback(ev, cb.as_ref().unchecked_ref());
        }
    }
}

fn doc() -> Option<Document> {
    web_sys::window()?.document()
}

fn mk(d: &Document, tag: &str, class: &str, id: &str) -> Element {
    let el = d.create_element(tag).expect("create_element");
    if !class.is_empty() {
        el.set_class_name(class);
    }
    if !id.is_empty() {
        el.set_id(id);
    }
    el
}

fn attr(el: &Element, k: &str, v: &str) {
    if el.get_attribute(k).as_deref() != Some(v) {
        let _ = el.set_attribute(k, v);
    }
}

fn set_flag(el: &Element, name: &str, on: bool) {
    if on {
        let _ = el.set_attribute(name, "");
    } else {
        let _ = el.remove_attribute(name);
    }
}

fn set_text(el: &Element, text: &str) {
    if el.text_content().as_deref() != Some(text) {
        el.set_text_content(Some(text));
    }
}

/// What a command-palette entry runs. Every entry maps to an existing shell action.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PaletteAction {
    Command(CommandId),
    NextQueuedFile,
    RetryDownload,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PaletteItem {
    pub action: PaletteAction,
    pub label: String,
    pub shortcut: Option<&'static str>,
}

const SVG_SEARCH: &str = r#"<svg class="tb-search-icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="11" cy="11" r="7"/><line x1="21" y1="21" x2="16.65" y2="16.65"/></svg>"#;

#[component]
pub fn CommandPaletteView(
    palette_query: RwSignal<String>,
    palette_index: RwSignal<usize>,
    palette_items: Memo<Vec<PaletteItem>>,
    strings: Memo<LocaleStrings>,
    on_close: StoredValue<Box<dyn Fn()>, LocalStorage>,
    on_run: StoredValue<Box<dyn Fn(PaletteAction)>, LocalStorage>,
    on_keydown: StoredValue<Box<dyn Fn(KeyboardEvent)>, LocalStorage>,
) -> impl IntoView {
    let root = NodeRef::<Div>::new();
    let listeners = StoredValue::new_local(Listeners::default());
    let item_listeners = StoredValue::new_local(Listeners::default());

    on_cleanup(move || {
        listeners.update_value(Listeners::clear);
        item_listeners.update_value(Listeners::clear);
    });

    let mounted = StoredValue::new_local(false);
    Effect::new(move |_| {
        let Some(host) = root.get() else {
            return;
        };
        if mounted.get_value() {
            return;
        }
        let Some(d) = doc() else {
            return;
        };
        mounted.set_value(true);
        let overlay: Element = host.into();
        let mut bag = Listeners::default();

        bag.on(&overlay, "pointerdown", move |ev| {
            let Ok(pev) = ev.dyn_into::<PointerEvent>() else {
                return;
            };
            let on_backdrop = pev
                .target()
                .and_then(|t| t.dyn_into::<Element>().ok())
                .is_some_and(|el| el.class_list().contains("cmd-overlay"));
            if on_backdrop {
                pev.prevent_default();
                on_close.with_value(|f| f());
            }
        });

        let modal = mk(&d, "div", "cmd-modal", "");
        attr(&modal, "role", "dialog");
        attr(&modal, "aria-modal", "true");

        let input_row = mk(&d, "div", "cmd-input-row", "");
        input_row.set_inner_html(SVG_SEARCH);

        let input = mk(&d, "input", "cmd-input", "commandInput");
        attr(&input, "type", "text");
        attr(&input, "role", "combobox");
        attr(&input, "aria-expanded", "true");
        attr(&input, "aria-controls", "commandList");
        attr(&input, "aria-autocomplete", "list");
        attr(&input, "autocomplete", "off");
        attr(&input, "spellcheck", "false");
        bag.on(&input, "input", move |ev| {
            let val = ev
                .target()
                .and_then(|t| t.dyn_into::<HtmlInputElement>().ok())
                .map_or_else(String::new, |i| i.value());
            palette_query.set(val);
            palette_index.set(0);
        });
        bag.on(&input, "keydown", move |ev| {
            if let Ok(kev) = ev.dyn_into::<KeyboardEvent>() {
                on_keydown.with_value(|f| f(kev));
            }
        });

        let esc_kbd = mk(&d, "kbd", "kbd-chip", "");
        set_text(&esc_kbd, "Esc");
        let _ = input_row.append_child(&input);
        let _ = input_row.append_child(&esc_kbd);

        let list = mk(&d, "ul", "cmd-list", "commandList");
        attr(&list, "role", "listbox");

        let _ = modal.append_child(&input_row);
        let _ = modal.append_child(&list);
        let _ = overlay.append_child(&modal);

        listeners.set_value(bag);

        let input_for_val = input.clone();
        Effect::new(move |_| {
            let q = palette_query.get();
            if let Some(el) = input_for_val.dyn_ref::<HtmlInputElement>() {
                if el.value() != q {
                    el.set_value(&q);
                }
            }
        });

        Effect::new(move |_| {
            let Some(d) = doc() else {
                return;
            };
            let s = strings.get();
            attr(&modal, "aria-label", &s.command_palette_label);
            attr(&input, "aria-label", &s.command_palette_label);
            attr(&input, "placeholder", &s.command_placeholder);
            attr(&list, "aria-label", &s.command_palette_label);

            let items = palette_items.get();
            let count = items.len();
            if count > 0 {
                let active_id = format!("cmd-opt-{}", palette_index.get().min(count - 1));
                attr(&input, "aria-activedescendant", &active_id);
            } else {
                let _ = input.remove_attribute("aria-activedescendant");
            }

            item_listeners.update_value(Listeners::clear);
            list.set_inner_html("");
            if items.is_empty() {
                let li = mk(&d, "li", "cmd-empty", "");
                attr(&li, "role", "presentation");
                set_text(&li, &s.command_no_results);
                let _ = list.append_child(&li);
                return;
            }
            let current = palette_index.get().min(items.len() - 1);
            let mut ibag = Listeners::default();
            for (index, item) in items.into_iter().enumerate() {
                let action = item.action;
                let li = mk(
                    &d,
                    "li",
                    if index == current {
                        "cmd-item active"
                    } else {
                        "cmd-item"
                    },
                    &format!("cmd-opt-{index}"),
                );
                attr(&li, "role", "option");
                attr(
                    &li,
                    "aria-selected",
                    if index == current { "true" } else { "false" },
                );
                ibag.on(&li, "pointermove", move |_| {
                    if palette_index.get_untracked() != index {
                        palette_index.set(index);
                    }
                });
                ibag.on(&li, "pointerdown", move |ev| {
                    if let Ok(pev) = ev.dyn_into::<PointerEvent>() {
                        pev.prevent_default();
                    }
                });
                ibag.on(&li, "click", move |_| {
                    on_run.with_value(|f| f(action));
                });
                let label_span = mk(&d, "span", "cmd-label", "");
                let bdi = mk(&d, "bdi", "", "");
                set_text(&bdi, &item.label);
                let _ = label_span.append_child(&bdi);
                let _ = li.append_child(&label_span);
                if let Some(shortcut) = item.shortcut {
                    let kbd = mk(&d, "kbd", "kbd-chip", "");
                    set_text(&kbd, shortcut);
                    let _ = li.append_child(&kbd);
                }
                let _ = list.append_child(&li);
            }
            item_listeners.set_value(ibag);
        });
    });

    view! {
        <div class="cmd-overlay" node_ref=root></div>
    }
}

/// Local callbacks bridging `EngineBarView` to `AppShell`.
#[derive(Clone, Copy)]
pub struct EngineBarActions {
    pub retry: StoredValue<Box<dyn Fn()>, LocalStorage>,
    pub recover: StoredValue<Box<dyn Fn()>, LocalStorage>,
    pub discard: StoredValue<Box<dyn Fn()>, LocalStorage>,
    pub checkpoint: StoredValue<Box<dyn Fn()>, LocalStorage>,
}

#[component]
pub fn EngineBarView(
    engine_view: RwSignal<EngineView>,
    mode: Signal<Option<Mode>>,
    strings: Memo<LocaleStrings>,
    actions: EngineBarActions,
) -> impl IntoView {
    let root = NodeRef::<Div>::new();
    let listeners = StoredValue::new_local(Listeners::default());

    on_cleanup(move || {
        listeners.update_value(Listeners::clear);
    });

    let mounted = StoredValue::new_local(false);
    Effect::new(move |_| {
        let Some(host) = root.get() else {
            return;
        };
        if mounted.get_value() {
            return;
        }
        let Some(d) = doc() else {
            return;
        };
        mounted.set_value(true);
        let bar: Element = host.into();
        let mut bag = Listeners::default();

        let status = mk(&d, "span", "engine-status", "engineStatus");
        attr(&status, "role", "status");
        let mode_el = mk(&d, "span", "engine-status", "engineMode");
        let substituted = mk(&d, "span", "engine-status", "engineSubstituted");
        let partial = mk(&d, "span", "engine-status", "enginePartial");
        attr(&partial, "role", "status");

        let retry = mk(&d, "button", "btn", "engineRetry");
        attr(&retry, "type", "button");
        attr(&retry, "aria-describedby", "engineStatus");
        bag.on(&retry, "click", move |_| actions.retry.with_value(|f| f()));

        let recover = mk(&d, "button", "btn", "engineRecover");
        attr(&recover, "type", "button");
        attr(&recover, "aria-describedby", "engineStatus");
        bag.on(&recover, "click", move |_| {
            actions.recover.with_value(|f| f());
        });

        let unsynced = mk(&d, "span", "engine-status", "engineUnsynced");
        attr(&unsynced, "role", "status");

        let discard = mk(&d, "button", "btn", "engineDiscard");
        attr(&discard, "type", "button");
        bag.on(&discard, "click", move |_| {
            actions.discard.with_value(|f| f());
        });

        let cp_note = mk(&d, "span", "engine-status", "engineCheckpointNote");
        attr(&cp_note, "role", "status");

        let cp_btn = mk(&d, "button", "btn", "engineCheckpoint");
        attr(&cp_btn, "type", "button");
        attr(&cp_btn, "aria-describedby", "engineCheckpointNote");
        bag.on(&cp_btn, "click", move |_| {
            actions.checkpoint.with_value(|f| f());
        });

        // The buttons come first. The texts change by themselves, also while someone presses:
        // a button behind them would move away, and another one could take its place.
        let buttons = mk(&d, "div", "engine-actions", "");
        for child in [&recover, &discard, &retry, &cp_btn] {
            let _ = buttons.append_child(child);
        }
        let texts = mk(&d, "div", "engine-texts", "");
        attr(&texts, "role", "group");
        attr(&texts, "aria-labelledby", "engineStatus");
        for child in [
            &status,
            &mode_el,
            &substituted,
            &partial,
            &unsynced,
            &cp_note,
        ] {
            let _ = texts.append_child(child);
        }
        let _ = bar.append_child(&buttons);
        let _ = bar.append_child(&texts);
        listeners.set_value(bag);

        Effect::new(move |_| {
            let view = engine_view.get();
            let s = strings.get();
            let status_txt = if !view.active {
                ""
            } else {
                match view.status {
                    EngineStatus::Starting => &s.engine_starting,
                    EngineStatus::LoadingFonts => &s.engine_loading_fonts,
                    EngineStatus::Opening => &s.engine_opening,
                    EngineStatus::Recovering => &s.engine_recovering,
                    EngineStatus::Ready => &s.engine_ready,
                    EngineStatus::FontsUnavailable => &s.engine_fonts_unavailable,
                    EngineStatus::Stopped(WebErrorCode::Unsupported | WebErrorCode::Limit) => {
                        &s.engine_unreadable
                    }
                    EngineStatus::Stopped(_) => &s.engine_stopped,
                }
            };
            set_text(&status, status_txt);

            let m = mode.get();
            set_flag(&mode_el, "hidden", m.is_none());
            set_text(
                &mode_el,
                match m {
                    Some(Mode::Editing) => &s.rich_mode_editing,
                    Some(Mode::Reading) => semantics::reading_text(view.held, &s),
                    None => "",
                },
            );

            set_flag(&substituted, "hidden", !view.substituted);
            set_text(&substituted, &s.engine_substituted);

            set_flag(&partial, "hidden", !view.partial);
            set_text(&partial, &s.engine_partial);

            let terminal = view.status.is_terminal();
            set_flag(&retry, "hidden", !terminal);
            set_text(&retry, &s.engine_retry);

            set_flag(&recover, "hidden", !(view.drafts || terminal));
            set_text(&recover, &s.engine_recover_edits);

            set_flag(&unsynced, "hidden", !view.unsynced);
            set_text(&unsynced, &s.engine_unsynced);

            set_flag(
                &discard,
                "hidden",
                terminal || !(view.drafts || view.unsynced),
            );
            set_flag(&discard, "disabled", view.busy);
            // A hidden text would be read out all the same.
            attr(
                &discard,
                "aria-describedby",
                if view.unsynced {
                    "engineUnsynced"
                } else {
                    "engineStatus"
                },
            );
            set_text(&discard, &s.engine_discard_edits);

            set_flag(&cp_note, "hidden", !view.checkpoint);
            set_text(&cp_note, &s.engine_checkpoint_note);

            set_flag(&cp_btn, "hidden", !view.checkpoint);
            set_text(&cp_btn, &s.engine_checkpoint);
        });
    });

    view! {
        <div class="engine-bar" node_ref=root></div>
    }
}

#[component]
pub fn SideRailView(strings: Memo<LocaleStrings>) -> impl IntoView {
    let root = NodeRef::<Aside>::new();
    let mounted = StoredValue::new_local(false);

    Effect::new(move |_| {
        let Some(host) = root.get() else {
            return;
        };
        if mounted.get_value() {
            return;
        }
        let Some(d) = doc() else {
            return;
        };
        mounted.set_value(true);
        let aside: Element = host.into();

        // Shortcuts card
        let sc_card = mk(&d, "div", "shortcuts-card", "");
        let sc_title = mk(&d, "div", "shortcuts-title", "");
        let sc_list = mk(&d, "div", "shortcut-list", "");
        let mut sc_labels = Vec::with_capacity(4);
        for key in ["Ctrl+O", "Ctrl+S", "Ctrl+E", "Ctrl+L"] {
            let row = mk(&d, "div", "shortcut-row", "");
            let lbl = mk(&d, "span", "", "");
            let kbd = mk(&d, "kbd", "kbd", "");
            set_text(&kbd, key);
            let _ = row.append_child(&lbl);
            let _ = row.append_child(&kbd);
            let _ = sc_list.append_child(&row);
            sc_labels.push(lbl);
        }
        let _ = sc_card.append_child(&sc_title);
        let _ = sc_card.append_child(&sc_list);

        let _ = aside.append_child(&sc_card);

        Effect::new(move |_| {
            let s = strings.get();
            attr(&aside, "aria-label", &s.shortcuts_title);
            set_text(&sc_title, &s.shortcuts_title);
            set_text(&sc_labels[0], &s.open_file);
            set_text(&sc_labels[1], &s.save_copy);
            set_text(&sc_labels[2], &s.keep_editing);
            set_text(&sc_labels[3], &s.switch_lang);
        });
    });

    view! {
        <aside class="side-rail" node_ref=root></aside>
    }
}

struct AppCardSpec {
    data_app: &'static str,
    tip_id: &'static str,
    key: Option<&'static str>,
    svg: &'static str,
    active_engine: Option<WebEngine>,
    launch_engine: WebEngine,
}

const APP_CARDS: [AppCardSpec; 5] = [
    AppCardSpec {
        data_app: "wathaeq",
        tip_id: "tip-app-wathaeq",
        key: Some("1"),
        svg: crate::suite::SuiteApp::Wathaeq.icon_svg(),
        active_engine: Some(WebEngine::Wathaeq),
        launch_engine: WebEngine::Wathaeq,
    },
    AppCardSpec {
        data_app: "nosos",
        tip_id: "tip-app-nosos",
        key: Some("2"),
        svg: crate::suite::SuiteApp::Nosos.icon_svg(),
        active_engine: Some(WebEngine::Nosos),
        launch_engine: WebEngine::Nosos,
    },
    AppCardSpec {
        data_app: "jadawel",
        tip_id: "tip-app-jadawel",
        key: Some("3"),
        svg: crate::suite::SuiteApp::Jadawel.icon_svg(),
        active_engine: Some(WebEngine::Jadawel),
        launch_engine: WebEngine::Jadawel,
    },
    AppCardSpec {
        data_app: "shara2e7",
        tip_id: "tip-app-shara2e7",
        key: Some("4"),
        svg: crate::suite::SuiteApp::Shara2e7.icon_svg(),
        active_engine: Some(WebEngine::Shara2e7),
        launch_engine: WebEngine::Shara2e7,
    },
    AppCardSpec {
        data_app: "rosoom",
        tip_id: "tip-app-rosoom",
        key: Some("5"),
        svg: crate::suite::SuiteApp::Rosoom.icon_svg(),
        active_engine: Some(WebEngine::Rosoom),
        launch_engine: WebEngine::Rosoom,
    },
];

#[component]
pub fn AppGridView(
    route: ReadSignal<Route>,
    filename: ReadSignal<Option<String>>,
    strings: Memo<LocaleStrings>,
    on_launch: StoredValue<Box<dyn Fn(WebEngine)>, LocalStorage>,
) -> impl IntoView {
    let root = NodeRef::<Div>::new();
    let listeners = StoredValue::new_local(Listeners::default());
    on_cleanup(move || listeners.update_value(Listeners::clear));

    let mounted = StoredValue::new_local(false);
    Effect::new(move |_| {
        let Some(host) = root.get() else {
            return;
        };
        if mounted.get_value() {
            return;
        }
        mounted.set_value(true);
        let Some(d) = doc() else {
            return;
        };
        let host_el: Element = host.into();

        let note = mk(&d, "p", "preview-note", "previewNote");
        let _ = host_el.append_child(&note);

        let header = mk(&d, "div", "section-header", "");
        let heading = mk(&d, "span", "section-label", "");
        let _ = header.append_child(&heading);

        let grid = mk(&d, "div", "app-grid", "");
        attr(&grid, "role", "list");

        let mut cards = Vec::with_capacity(APP_CARDS.len());
        for spec in &APP_CARDS {
            let cell = mk(&d, "span", "app-cell", "");
            attr(&cell, "role", "listitem");

            let btn = mk(&d, "button", "app-card", "");
            attr(&btn, "type", "button");
            attr(&btn, "data-app", spec.data_app);
            attr(&btn, "aria-describedby", spec.tip_id);
            attr(&btn, "data-tip", spec.tip_id);

            let badge = mk(&d, "span", "app-badge", "");
            attr(&badge, "aria-hidden", "true");
            badge.set_inner_html(spec.svg);
            let _ = btn.append_child(&badge);

            if let Some(k) = spec.key {
                let key_el = mk(&d, "span", "app-key", "");
                attr(&key_el, "aria-hidden", "true");
                set_text(&key_el, k);
                let _ = btn.append_child(&key_el);
            }

            let target = spec.launch_engine;
            listeners.update_value(|l| {
                l.on(&btn, "click", move |_| {
                    on_launch.with_value(|f| f(target));
                });
            });

            let tip = mk(&d, "span", "tip", spec.tip_id);
            attr(&tip, "role", "tooltip");
            let tip_txt = mk(&d, "span", "tip-text", "");
            let _ = tip.append_child(&tip_txt);
            if let Some(k) = spec.key {
                let kbd = mk(&d, "kbd", "tip-kbd", "");
                set_text(&kbd, k);
                let _ = tip.append_child(&kbd);
            }

            let _ = cell.append_child(&btn);
            let _ = cell.append_child(&tip);
            let _ = grid.append_child(&cell);
            cards.push((btn, tip_txt, spec.active_engine, spec.key));
        }

        let _ = host_el.append_child(&header);
        let _ = host_el.append_child(&grid);

        Effect::new(move |_| {
            let s = strings.get();
            let doc_open = filename.get().is_some();
            let active = match route.get() {
                Route::Local(engine) => Some(engine),
                Route::Home | Route::RegionChoice => None,
            };
            set_text(&note, &s.preview_note);
            set_text(&heading, &s.apps_heading);
            let _ = grid.class_list().toggle_with_force("doc-open", doc_open);

            let labels = [
                format!("{} · {}", s.app_wathaeq, s.type_wathaeq),
                format!("{} · {}", s.app_nosos, s.type_nosos),
                format!("{} · {}", s.app_jadawel, s.type_jadawel),
                format!("{} · {}", s.app_shara2e7, s.type_shara2e7),
                format!("{} · {}", s.app_rosoom, s.type_rosoom),
            ];
            for (idx, (btn, tip_txt, active_engine, key)) in cards.iter().enumerate() {
                let is_active = active_engine.is_some() && active == *active_engine;
                let _ = btn.class_list().toggle_with_force("active-app", is_active);
                attr(btn, "aria-label", &labels[idx]);
                set_text(tip_txt, &labels[idx]);
                if let Some(k) = key {
                    if !doc_open {
                        attr(btn, "aria-keyshortcuts", k);
                    } else {
                        let _ = btn.remove_attribute("aria-keyshortcuts");
                    }
                }
            }
        });
    });

    view! {
        <div node_ref=root></div>
    }
}

#[component]
pub fn SuiteMenuView(switcher_open: RwSignal<bool>, strings: Memo<LocaleStrings>) -> impl IntoView {
    let root = NodeRef::<Nav>::new();
    let listeners = StoredValue::new_local(Listeners::default());
    on_cleanup(move || listeners.update_value(Listeners::clear));

    let mounted = StoredValue::new_local(false);
    Effect::new(move |_| {
        let Some(host) = root.get() else {
            return;
        };
        if mounted.get_value() {
            return;
        }
        mounted.set_value(true);
        let Some(d) = doc() else {
            return;
        };
        let host_el: Element = host.into();

        let label = mk(&d, "div", "tb-dropdown-label", "");
        let _ = host_el.append_child(&label);

        let mut items = Vec::with_capacity(SUITE_APPS.len());
        for app in SUITE_APPS {
            let start = mk(&d, "span", "tb-dropdown-start", "");
            let dd_icon = mk(&d, "span", "dd-icon", "");
            dd_icon.set_inner_html(app.icon_svg());
            let dd_name = mk(&d, "span", "dd-name", "");
            let _ = start.append_child(&dd_icon);
            let _ = start.append_child(&dd_name);

            let dd_tag = mk(&d, "span", "dd-tag", "");
            set_text(&dd_tag, app.tag());

            match app.page_url() {
                None => {
                    let row = mk(&d, "span", "tb-dropdown-item active", "");
                    attr(&row, "data-suite", app.slug());
                    attr(&row, "aria-current", "page");
                    let state = mk(&d, "span", "dd-state", "");
                    attr(&state, "role", "img");
                    state.set_inner_html(icons::CHECK);
                    let _ = row.append_child(&start);
                    let _ = row.append_child(&dd_tag);
                    let _ = row.append_child(&state);
                    let _ = host_el.append_child(&row);
                    items.push((app, dd_name, Some(state), None));
                }
                Some(url) => {
                    let tip_id = format!("tip-suite-{}", app.slug());
                    let wrap = mk(&d, "span", "tipw", "");
                    let link = mk(&d, "a", "tb-dropdown-item", "");
                    attr(&link, "data-suite", app.slug());
                    attr(&link, "href", url);
                    attr(&link, "target", "_blank");
                    attr(&link, "rel", "noopener noreferrer");
                    attr(&link, "referrerpolicy", "no-referrer");
                    attr(&link, "aria-describedby", &tip_id);
                    attr(&link, "data-tip", &tip_id);
                    let _ = link.append_child(&start);
                    let _ = link.append_child(&dd_tag);
                    listeners.update_value(|l| {
                        l.on(&link, "click", move |_| switcher_open.set(false));
                    });
                    let tip = mk(&d, "span", "tip", &tip_id);
                    attr(&tip, "role", "tooltip");
                    let tip_txt = mk(&d, "span", "tip-text", "");
                    let _ = tip.append_child(&tip_txt);
                    let _ = wrap.append_child(&link);
                    let _ = wrap.append_child(&tip);
                    let _ = host_el.append_child(&wrap);
                    items.push((app, dd_name, None, Some(tip_txt)));
                }
            }
        }

        Effect::new(move |_| {
            let s = strings.get();
            attr(&host_el, "aria-label", &s.suite_heading);
            set_text(&label, &s.suite_heading);
            for (app, dd_name, state, tip_txt) in &items {
                let name = app.name(&s);
                set_text(dd_name, &name);
                if let Some(st) = state {
                    attr(st, "aria-label", &s.suite_current);
                }
                if let Some(tt) = tip_txt {
                    set_text(tt, &format!("{name} · {}", s.new_tab_hint));
                }
            }
        });
    });

    view! {
        <nav class="tb-dropdown" id="suiteMenu" node_ref=root></nav>
    }
}

type ActivateQueuedFn = Box<dyn Fn(MouseEvent, usize)>;

#[component]
pub fn QueuedFilesView(
    queued: RwSignal<Vec<String>>,
    locale: ReadSignal<Locale>,
    strings: Memo<LocaleStrings>,
    on_activate: StoredValue<ActivateQueuedFn, LocalStorage>,
) -> impl IntoView {
    let root = NodeRef::<Div>::new();
    let listeners = StoredValue::new_local(Listeners::default());
    on_cleanup(move || listeners.update_value(Listeners::clear));

    let mounted = StoredValue::new_local(false);
    Effect::new(move |_| {
        let Some(host) = root.get() else {
            return;
        };
        if mounted.get_value() {
            return;
        }
        mounted.set_value(true);
        let Some(d) = doc() else {
            return;
        };
        let host_el: Element = host.into();

        let state = mk(&d, "span", "state-icon state-count", "queueState");
        attr(&state, "role", "img");
        attr(&state, "aria-describedby", "tip-queue");
        attr(&state, "data-tip", "tip-queue");
        let glyph = mk(&d, "span", "state-glyph", "");
        glyph.set_inner_html(icons::QUEUE);
        let num = mk(&d, "span", "state-num", "");
        attr(&num, "aria-hidden", "true");
        let _ = state.append_child(&glyph);
        let _ = state.append_child(&num);

        let tip_q = mk(&d, "span", "tip", "tip-queue");
        attr(&tip_q, "role", "tooltip");
        let tip_q_txt = mk(&d, "span", "tip-text", "");
        let _ = tip_q.append_child(&tip_q_txt);

        let next_btn = mk(&d, "button", "icon-btn", "nextFile");
        attr(&next_btn, "type", "button");
        attr(&next_btn, "aria-describedby", "tip-next");
        attr(&next_btn, "data-tip", "tip-next");
        next_btn.set_inner_html(icons::NEXT);

        let tip_n = mk(&d, "span", "tip", "tip-next");
        attr(&tip_n, "role", "tooltip");
        let tip_n_txt = mk(&d, "span", "tip-text", "");
        let _ = tip_n.append_child(&tip_n_txt);

        let _ = host_el.append_child(&state);
        let _ = host_el.append_child(&tip_q);
        let _ = host_el.append_child(&next_btn);
        let _ = host_el.append_child(&tip_n);

        listeners.update_value(|l| {
            l.on(&next_btn, "click", move |ev| {
                if let Ok(mev) = ev.dyn_into::<MouseEvent>() {
                    on_activate.with_value(|f| f(mev, 0));
                }
            });
            l.on(&host_el, "click", move |ev| {
                let Ok(mev) = ev.dyn_into::<MouseEvent>() else {
                    return;
                };
                let idx = mev
                    .target()
                    .and_then(|t| t.dyn_into::<Element>().ok())
                    .and_then(|el| el.closest("[data-queued-idx]").ok().flatten())
                    .and_then(|el| el.get_attribute("data-queued-idx"))
                    .and_then(|v| v.parse::<usize>().ok());
                if let Some(index) = idx {
                    on_activate.with_value(|f| f(mev, index));
                }
            });
        });

        let dynamic_btns = StoredValue::new_local(Vec::<Element>::new());
        Effect::new(move |_| {
            let s = strings.get();
            let loc = locale.get();
            let items = queued.get();
            let count = format_localized_count(loc, items.len());
            let q_label = format!("{} ({count})", s.queued_files);
            attr(&state, "aria-label", &q_label);
            set_text(&num, &count);
            set_text(&tip_q_txt, &q_label);
            attr(&next_btn, "aria-label", &s.next_file);
            set_text(&tip_n_txt, &s.next_file);

            dynamic_btns.update_value(|prev| {
                for el in prev.drain(..) {
                    el.remove();
                }
                if let Some(d) = doc() {
                    for (index, name) in items.iter().enumerate() {
                        let btn = mk(&d, "button", "btn btn-ghost", "");
                        attr(&btn, "type", "button");
                        attr(&btn, "data-queued-idx", &index.to_string());
                        let bdi = mk(&d, "bdi", "", "");
                        set_text(&bdi, name);
                        let _ = btn.append_child(&bdi);
                        let _ = host_el.append_child(&btn);
                        prev.push(btn);
                    }
                }
            });
        });
    });

    view! {
        <div class="toolbar-right" id="queuedFiles" node_ref=root></div>
    }
}

#[component]
pub fn StatusBarView(
    filename: ReadSignal<Option<String>>,
    status_live: ReadSignal<String>,
    status_assertive: ReadSignal<bool>,
    strings: Memo<LocaleStrings>,
) -> impl IntoView {
    let root = NodeRef::<Footer>::new();
    let mounted = StoredValue::new_local(false);
    Effect::new(move |_| {
        let Some(host) = root.get() else {
            return;
        };
        if mounted.get_value() {
            return;
        }
        mounted.set_value(true);
        let Some(d) = doc() else {
            return;
        };
        let host_el: Element = host.into();

        let g1 = mk(&d, "div", "status-group", "");
        let no_sign = mk(&d, "span", "state-icon state-ok", "stateNoSignIn");
        attr(&no_sign, "role", "img");
        attr(&no_sign, "aria-describedby", "tip-no-sign-in");
        attr(&no_sign, "data-tip", "tip-no-sign-in");
        no_sign.set_inner_html(icons::UNLOCKED);
        let tip1 = mk(&d, "span", "tip", "tip-no-sign-in");
        attr(&tip1, "role", "tooltip");
        let tip1_txt = mk(&d, "span", "tip-text", "");
        let _ = tip1.append_child(&tip1_txt);
        let div1 = mk(&d, "span", "status-divider hide-sm", "");
        set_text(&div1, "|");
        let status_file = mk(&d, "span", "status-file hide-sm", "statusFile");
        let status_bdi = mk(&d, "bdi", "", "");
        let _ = status_file.append_child(&status_bdi);
        let _ = g1.append_child(&no_sign);
        let _ = g1.append_child(&tip1);
        let _ = g1.append_child(&div1);
        let _ = g1.append_child(&status_file);

        let g2 = mk(&d, "div", "status-group", "");
        let not_up = mk(&d, "span", "state-icon", "stateNotUploaded");
        attr(&not_up, "role", "img");
        attr(&not_up, "aria-describedby", "tip-not-uploaded");
        attr(&not_up, "data-tip", "tip-not-uploaded");
        not_up.set_inner_html(icons::CLOUD_OFF);
        let tip2 = mk(&d, "span", "tip", "tip-not-uploaded");
        attr(&tip2, "role", "tooltip");
        let tip2_txt = mk(&d, "span", "tip-text", "");
        let _ = tip2.append_child(&tip2_txt);
        let div2 = mk(&d, "span", "status-divider", "");
        set_text(&div2, "·");
        let brand = mk(&d, "span", "", "");
        set_text(&brand, "Hamza Labs");
        let _ = g2.append_child(&not_up);
        let _ = g2.append_child(&tip2);
        let _ = g2.append_child(&div2);
        let _ = g2.append_child(&brand);

        let _ = host_el.append_child(&g1);
        let _ = host_el.append_child(&g2);

        Effect::new(move |_| {
            let s = strings.get();
            let live = status_live.get();
            let assertive = status_assertive.get();
            let text = if !live.is_empty() {
                live
            } else {
                filename.get().unwrap_or_else(|| s.status_ready.clone())
            };
            attr(&host_el, "aria-label", &s.status_local);
            attr(
                &host_el,
                "aria-live",
                if assertive { "assertive" } else { "polite" },
            );
            attr(&no_sign, "aria-label", &s.status_local);
            set_text(&tip1_txt, &s.status_local);
            set_text(&status_bdi, &text);
            attr(&not_up, "aria-label", &s.status_offline);
            set_text(&tip2_txt, &s.status_offline);
        });
    });

    view! {
        <footer class="statusbar" role="status" node_ref=root></footer>
    }
}
