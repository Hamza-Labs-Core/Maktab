//! Imperative Leptos 0.8 views for the command palette and engine status bar.
//!
//! Keeps `AppShell` free of bulky `tachys` tuple/list monomorphizations so the cold
//! launcher WASM stays comfortably under the 750 KiB transfer budget.

use crate::commands::CommandId;
use crate::icons;
use crate::locale::LocaleStrings;
use crate::nosos::semantics::Mode;
use crate::regions::REGIONAL_TARGETS;
use crate::supervisor::EngineStatus;
use crate::worker_host::EngineView;
use leptos::html::{Aside, Div};
use leptos::prelude::*;
use maktab_protocol::web::{RegionalCloudStatus, WebErrorCode};
use maktab_protocol::HomeRegion;
use wasm_bindgen::prelude::Closure;
use wasm_bindgen::JsCast;
use web_sys::{
    Document, Element, Event, EventTarget, HtmlInputElement, KeyboardEvent, PointerEvent,
};

type ListenerEntry = (EventTarget, &'static str, Closure<dyn FnMut(Event)>);

#[derive(Default)]
struct Listeners {
    entries: Vec<ListenerEntry>,
}

impl Listeners {
    fn on(&mut self, el: &Element, ev: &'static str, f: impl FnMut(Event) + 'static) {
        let cb = Closure::<dyn FnMut(Event)>::new(f);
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
    LaunchSign,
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
        bag.on(&retry, "click", move |_| actions.retry.with_value(|f| f()));

        let recover = mk(&d, "button", "btn", "engineRecover");
        attr(&recover, "type", "button");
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
        bag.on(&cp_btn, "click", move |_| {
            actions.checkpoint.with_value(|f| f());
        });

        for child in [
            &status,
            &mode_el,
            &substituted,
            &partial,
            &retry,
            &recover,
            &unsynced,
            &discard,
            &cp_note,
            &cp_btn,
        ] {
            let _ = bar.append_child(child);
        }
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
                    Some(Mode::Reading) => &s.rich_mode_reading,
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

const SVG_REGION_ARROW: &str = r#"<svg class="region-arrow" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><line x1="5" y1="12" x2="19" y2="12"/><polyline points="12 5 19 12 12 19"/></svg>"#;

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

        // Regional cloud card
        let rail_card = mk(&d, "div", "rail-card", "");
        let rail_title = mk(&d, "h2", "rail-title", "");
        let rail_sub = mk(&d, "p", "rail-sub", "");
        let region_list = mk(&d, "div", "region-list", "");

        let mut region_names: Vec<(HomeRegion, Element)> = Vec::new();
        let mut soon_pills: Vec<(Element, Element)> = Vec::new();

        for entry in REGIONAL_TARGETS {
            let meta = mk(&d, "span", "region-meta", "");
            let name_el = mk(&d, "span", "region-name", "");
            let host_el = mk(&d, "span", "region-host", "");
            set_text(&host_el, entry.host);
            let _ = meta.append_child(&name_el);
            let _ = meta.append_child(&host_el);
            region_names.push((entry.region, name_el));

            if entry.status == RegionalCloudStatus::Active {
                let a = mk(&d, "a", "region-item", "");
                attr(&a, "href", entry.origin_url);
                attr(&a, "target", "_blank");
                attr(&a, "rel", "noopener noreferrer");
                attr(&a, "referrerpolicy", "no-referrer");
                let arrow = mk(&d, "span", "svg-slot", "");
                attr(&arrow, "aria-hidden", "true");
                arrow.set_inner_html(SVG_REGION_ARROW);
                let _ = a.append_child(&meta);
                let _ = a.append_child(&arrow);
                let _ = region_list.append_child(&a);
            } else {
                let item = mk(&d, "div", "region-item coming-soon", "");
                attr(&item, "aria-disabled", "true");
                let tip_id = format!("tip-soon-{}", entry.host);
                let pill = mk(&d, "span", "state-icon soon-pill", "");
                attr(&pill, "role", "img");
                attr(&pill, "aria-describedby", &tip_id);
                attr(&pill, "data-tip", &tip_id);
                pill.set_inner_html(icons::CLOCK);
                let tip = mk(&d, "span", "tip", &tip_id);
                attr(&tip, "role", "tooltip");
                let tip_txt = mk(&d, "span", "tip-text", "");
                let _ = tip.append_child(&tip_txt);
                let _ = item.append_child(&meta);
                let _ = item.append_child(&pill);
                let _ = item.append_child(&tip);
                let _ = region_list.append_child(&item);
                soon_pills.push((pill, tip_txt));
            }
        }
        let _ = rail_card.append_child(&rail_title);
        let _ = rail_card.append_child(&rail_sub);
        let _ = rail_card.append_child(&region_list);

        // Shortcuts card
        let sc_card = mk(&d, "div", "shortcuts-card", "");
        let sc_title = mk(&d, "div", "shortcuts-title", "");
        let sc_list = mk(&d, "div", "shortcut-list", "");
        let mut sc_labels = Vec::with_capacity(4);
        for key in ["⌘O", "⌘S", "⌘E", "⌘L"] {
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

        let _ = aside.append_child(&rail_card);
        let _ = aside.append_child(&sc_card);

        Effect::new(move |_| {
            let s = strings.get();
            attr(&aside, "aria-label", &s.side_rail_label);
            set_text(&rail_title, &s.cloud_title);
            set_text(&rail_sub, &s.cloud_sub);
            for (region, el) in &region_names {
                let text = match region {
                    HomeRegion::MeKsa => &s.region_sa,
                    HomeRegion::Eu => &s.region_eu,
                    HomeRegion::Us => &s.region_us,
                    HomeRegion::Ae => &s.region_ae,
                };
                set_text(el, text);
            }
            for (pill, tip_txt) in &soon_pills {
                attr(pill, "aria-label", &s.coming_soon);
                set_text(tip_txt, &s.coming_soon);
            }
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
