//! Bilingual Leptos 0.8 views for the Wathaeq PDF viewer and canvas overlay (`S01-04`).
//!
//! Mounts one `<section id="wathaeqViewer">` container and one `<div id="pdfOverlay">` container
//! and builds their controls, banners, dialogs, organizer list, reading sections, search
//! highlights, and interactive link boxes imperatively with `web_sys` + `Effect::new` (matching
//! `scene_views.rs` and `jadawel/views.rs`) so the anonymous launcher stays comfortably under
//! the 750 KiB cold transfer budget without hundreds of `tachys` monomorphizations.

use crate::commands::StepKey;
use crate::locale::{format_localized_count, Locale, LocaleStrings};
use crate::scene_views::{dress, with_tip};
use crate::step_keys::{dress_step, leave_what_is_off};
use crate::wathaeq::organizer::{
    delete_slot_count, handle_organizer_key_at, move_slot_earlier_at, move_slot_later_at,
    move_slot_to, redo_edit, rotate_slot_cw, undo_edit, OrganizerIntent,
};
use crate::wathaeq::search::WathaeqSearchState;
use crate::wathaeq::semantics::{format_partial_reason, PdfSemanticsStore};
use crate::wathaeq::viewer::{LinkActivation, PageNavOutcome, WathaeqViewerState};
use leptos::html::{Div, Section};
use leptos::prelude::*;
use maktab_protocol::web::frame::PdfEdit;
use maktab_protocol::web::pdf::{LinkKind, PageSlotId, PdfReadOnlyReason, UnlockInput};
use wasm_bindgen::prelude::Closure;
use wasm_bindgen::JsCast;
use web_sys::{
    Document, DragEvent, Element, Event, EventTarget, HtmlElement, HtmlInputElement, KeyboardEvent,
    SubmitEvent,
};
use zeroize::Zeroize;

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

/// Local callbacks bridging `WathaeqViewerView` and `PdfOverlayView` to `AppShell`.
#[derive(Clone, Copy)]
pub struct WathaeqViewActions {
    pub handle_page_nav: StoredValue<Box<dyn Fn(PageNavOutcome)>, LocalStorage>,
    pub render_pdf_tiles: StoredValue<Box<dyn Fn()>, LocalStorage>,
    pub run_pdf_search: StoredValue<Box<dyn Fn(String)>, LocalStorage>,
    pub apply_pdf_edit: StoredValue<Box<dyn Fn(PdfEdit)>, LocalStorage>,
    /// An edit is on its way.
    pub edit_pending: RwSignal<bool>,

    pub unlock_pdf: StoredValue<Box<dyn Fn(UnlockInput)>, LocalStorage>,
    pub scrub_pdf_unlock_value: StoredValue<Box<dyn Fn()>, LocalStorage>,
}

/// Keep buttons, focus and open menus stable while moving the bounded preview window.
pub fn mount_previews(viewer: &WathaeqViewerState) {
    let Some(d) = doc() else { return };
    let Some(list) = d.get_element_by_id("pdfOrganizerList") else {
        return;
    };
    let start = viewer.thumbnail_start;
    let previous = list
        .get_attribute("data-window")
        .and_then(|s| s.parse::<usize>().ok());
    if previous == Some(start) {
        return;
    }
    if let Some(old) = previous {
        for (index, page) in viewer.pages().iter().enumerate().skip(old).take(9) {
            if !(start..start + 9).contains(&index) {
                if let Some(canvas) =
                    d.get_element_by_id(&format!("pdf-thumb-{}", page.slot.to_hex()))
                {
                    canvas.remove();
                }
            }
        }
    }
    for page in viewer.pages().iter().skip(start).take(9) {
        let key = page.slot.to_hex();
        let id = format!("pdf-thumb-{key}");
        if d.get_element_by_id(&id).is_none() {
            if let Ok(Some(button)) =
                list.query_selector(&format!(r#"[data-slot-id="{key}"] .pdf-page-select"#))
            {
                let canvas = mk(&d, "canvas", "pdf-thumbnail", &id);
                attr(&canvas, "aria-hidden", "true");
                let _ = button.insert_before(&canvas, button.first_child().as_ref());
            }
        }
    }
    attr(&list, "data-window", &start.to_string());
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

fn set_input_value(el: &Element, val: &str) {
    if let Some(input) = el.dyn_ref::<HtmlInputElement>() {
        if input.value() != val {
            input.set_value(val);
        }
    }
}

fn input_value(ev: &Event) -> String {
    ev.target()
        .and_then(|t| t.dyn_into::<HtmlInputElement>().ok())
        .map_or_else(String::new, |i| i.value())
}

fn mk_btn(
    d: &Document,
    bag: &mut Listeners,
    class: &str,
    id: &str,
    mut on_click: impl FnMut() + 'static,
) -> Element {
    let b = mk(d, "button", class, id);
    attr(&b, "type", "button");
    bag.on(&b, "click", move |_| on_click());
    b
}

fn sync_attached(parent: &Element, child: &Element, before: Option<&Element>, show: bool) {
    let attached = child.parent_node().is_some();
    if show && !attached {
        let _ = parent.insert_before(child, before.map(|b| b.as_ref()));
    } else if !show && attached {
        child.remove();
    }
}

#[component]
pub fn WathaeqViewerView(
    pdf_viewer: RwSignal<WathaeqViewerState>,
    pdf_search: RwSignal<WathaeqSearchState>,
    pdf_semantics: RwSignal<PdfSemanticsStore>,
    pdf_page_input: RwSignal<String>,
    pdf_page_live: RwSignal<String>,
    pdf_unlock_value: RwSignal<String>,
    locale: ReadSignal<Locale>,
    strings: Memo<LocaleStrings>,
    actions: WathaeqViewActions,
) -> impl IntoView {
    let root = NodeRef::<Section>::new();
    let listeners = StoredValue::new_local(Listeners::default());
    let org_listeners = StoredValue::new_local(Listeners::default());
    let dragged_slot = StoredValue::new_local(None::<PageSlotId>);

    on_cleanup(move || {
        listeners.update_value(Listeners::clear);
        org_listeners.update_value(Listeners::clear);
    });

    let mounted = StoredValue::new_local(false);
    Effect::new(move |_| {
        let Some(sec) = root.get() else {
            return;
        };
        if mounted.get_value() {
            return;
        }
        let Some(d) = doc() else {
            return;
        };
        mounted.set_value(true);
        let root_el: Element = sec.into();
        let mut bag = Listeners::default();

        // 1. Toolbar
        let toolbar = mk(&d, "div", "pdf-toolbar", "pdfToolbar");
        attr(&toolbar, "role", "toolbar");

        // Group 1: page navigation
        let g1 = mk(&d, "div", "pdf-toolbar-group", "");
        let prev_btn = mk_btn(
            &d,
            &mut bag,
            "btn btn-secondary btn-xs",
            "pdfPrevPage",
            move || {
                let outcome = pdf_viewer
                    .try_update(WathaeqViewerState::prev_page)
                    .unwrap_or(PageNavOutcome::Unchanged);
                actions.handle_page_nav.with_value(|f| f(outcome));
            },
        );
        let jump_form = mk(&d, "form", "pdf-toolbar-group", "pdfPageJumpForm");
        bag.on(&jump_form, "submit", move |ev| {
            if let Ok(sev) = ev.dyn_into::<SubmitEvent>() {
                sev.prevent_default();
            }
            let raw = pdf_page_input.get_untracked();
            let outcome = pdf_viewer
                .try_update(|v| v.jump_to_input(&raw))
                .unwrap_or(PageNavOutcome::Unchanged);
            actions.handle_page_nav.with_value(|f| f(outcome));
        });
        let page_input = mk(&d, "input", "pdf-page-input", "pdfPageInput");
        attr(&page_input, "type", "text");
        attr(&page_input, "inputmode", "numeric");
        attr(&page_input, "autocomplete", "off");
        bag.on(&page_input, "input", move |ev| {
            pdf_page_input.set(input_value(&ev));
        });
        let _ = jump_form.append_child(&page_input);

        let page_count = mk(&d, "span", "pdf-meta-chip", "pdfPageCount");
        let next_btn = mk_btn(
            &d,
            &mut bag,
            "btn btn-secondary btn-xs",
            "pdfNextPage",
            move || {
                let outcome = pdf_viewer
                    .try_update(WathaeqViewerState::next_page)
                    .unwrap_or(PageNavOutcome::Unchanged);
                actions.handle_page_nav.with_value(|f| f(outcome));
            },
        );
        with_tip(&d, &g1, &prev_btn);
        let _ = g1.append_child(&jump_form);
        let _ = g1.append_child(&page_count);
        with_tip(&d, &g1, &next_btn);
        let _ = toolbar.append_child(&g1);

        // Group 2: zoom & view rotation
        let g2 = mk(&d, "div", "pdf-toolbar-group", "");
        let zoom_out = mk_btn(
            &d,
            &mut bag,
            "btn btn-secondary btn-xs",
            "pdfZoomOut",
            move || {
                pdf_viewer.update(WathaeqViewerState::zoom_out);
                actions.render_pdf_tiles.with_value(|f| f());
            },
        );
        let zoom_level = mk(&d, "span", "pdf-meta-chip", "pdfZoomLevel");
        let zoom_in = mk_btn(
            &d,
            &mut bag,
            "btn btn-secondary btn-xs",
            "pdfZoomIn",
            move || {
                pdf_viewer.update(WathaeqViewerState::zoom_in);
                actions.render_pdf_tiles.with_value(|f| f());
            },
        );
        let rotate_view = mk_btn(
            &d,
            &mut bag,
            "btn btn-secondary btn-xs",
            "pdfRotateView",
            move || {
                pdf_viewer.update(WathaeqViewerState::rotate_view_cw);
                actions.render_pdf_tiles.with_value(|f| f());
            },
        );
        with_tip(&d, &g2, &zoom_out);
        let _ = g2.append_child(&zoom_level);
        with_tip(&d, &g2, &zoom_in);
        with_tip(&d, &g2, &rotate_view);
        let _ = toolbar.append_child(&g2);

        // Group 3: search
        let g3 = mk(&d, "div", "pdf-toolbar-group", "");
        let search_input = mk(&d, "input", "pdf-search-input", "pdfSearchInput");
        attr(&search_input, "type", "search");
        attr(&search_input, "autocomplete", "off");
        attr(&search_input, "spellcheck", "false");
        let search_timer = StoredValue::new_local(None::<TimeoutHandle>);
        on_cleanup(move || {
            if let Some(t) = search_timer.write_value().take() {
                t.clear();
            }
        });
        bag.on(&search_input, "compositionstart", move |_| {
            pdf_search.update(|s| s.is_composing = true);
        });
        bag.on(&search_input, "compositionend", move |ev| {
            pdf_search.update(|s| s.is_composing = false);
            if let Some(t) = search_timer.write_value().take() {
                t.clear();
            }
            actions.run_pdf_search.with_value(|f| f(input_value(&ev)));
        });
        bag.on(&search_input, "input", move |ev| {
            let val = input_value(&ev);
            if let Some(t) = search_timer.write_value().take() {
                t.clear();
            }
            if pdf_search.with_untracked(|s| s.is_composing) {
                pdf_search.update(|s| s.query = val);
            } else if val.is_empty() {
                actions.run_pdf_search.with_value(|f| f(val));
            } else {
                pdf_search.update(|s| s.query = val.clone());
                if let Ok(handle) = set_timeout_with_handle(
                    move || {
                        search_timer.set_value(None);
                        actions.run_pdf_search.with_value(|f| f(val));
                    },
                    std::time::Duration::from_millis(150),
                ) {
                    search_timer.set_value(Some(handle));
                }
            }
        });
        let search_prev = mk_btn(
            &d,
            &mut bag,
            "btn btn-secondary btn-xs",
            "pdfSearchPrev",
            move || {
                let target = pdf_search
                    .try_update(|s| s.prev_match().map(|m| (m.slot, m.page_index as usize)))
                    .flatten();
                if let Some((slot, page_idx)) = target {
                    let outcome = pdf_viewer
                        .try_update(|v| {
                            if v.select_slot(slot) {
                                PageNavOutcome::Selected(v.active_page_index().unwrap_or(page_idx))
                            } else {
                                v.select_page_index(page_idx)
                            }
                        })
                        .unwrap_or(PageNavOutcome::Unchanged);
                    actions.handle_page_nav.with_value(|f| f(outcome));
                }
            },
        );
        let search_next = mk_btn(
            &d,
            &mut bag,
            "btn btn-secondary btn-xs",
            "pdfSearchNext",
            move || {
                let target = pdf_search
                    .try_update(|s| s.next_match().map(|m| (m.slot, m.page_index as usize)))
                    .flatten();
                if let Some((slot, page_idx)) = target {
                    let outcome = pdf_viewer
                        .try_update(|v| {
                            if v.select_slot(slot) {
                                PageNavOutcome::Selected(v.active_page_index().unwrap_or(page_idx))
                            } else {
                                v.select_page_index(page_idx)
                            }
                        })
                        .unwrap_or(PageNavOutcome::Unchanged);
                    actions.handle_page_nav.with_value(|f| f(outcome));
                }
            },
        );
        let search_status = mk(&d, "span", "pdf-meta-chip", "pdfSearchStatus");
        attr(&search_status, "role", "status");
        attr(&search_status, "aria-live", "polite");
        let _ = g3.append_child(&search_input);
        with_tip(&d, &g3, &search_prev);
        with_tip(&d, &g3, &search_next);
        let _ = g3.append_child(&search_status);
        let _ = toolbar.append_child(&g3);

        // Whether there is an Undo and a Redo.
        let steps = move |v: &WathaeqViewerState| {
            let sum = v.summary.as_ref().filter(|_| v.can_organize());
            [
                sum.is_some_and(|sum| sum.can_undo),
                sum.is_some_and(|sum| sum.can_redo),
            ]
        };
        // Do a step, or, if it was `asked` for by a button, remember it for after the edit
        // that is on its way.
        let step = move |key: StepKey, asked: bool| {
            let on = pdf_viewer.with_untracked(steps)[key as usize];
            let waits = actions.edit_pending.get_untracked();
            let now = !asked
                || pdf_viewer.try_update_untracked(|v| v.steps.asks(key, on, waits, false))
                    == Some(true);
            let edit = match key {
                StepKey::Undo => undo_edit(on),
                StepKey::Redo => redo_edit(on),
            };
            if let Some(edit) = edit.filter(|_| now) {
                actions.apply_pdf_edit.with_value(|f| f(edit));
            }
        };
        Effect::new(move |_| {
            let on = pdf_viewer.with(steps);
            if actions.edit_pending.get() {
                return;
            }
            let next = pdf_viewer.try_update_untracked(|v| {
                let key = v.steps.first()?;
                v.steps.next(on[key as usize])
            });
            if let Some(key) = next.flatten() {
                untrack(|| step(key, false));
                if !actions.edit_pending.get_untracked() {
                    pdf_viewer.update_untracked(|v| v.steps.clear());
                }
            }
        });
        // Group 4: undo, redo, save copy
        let g4 = mk(&d, "div", "pdf-toolbar-group", "");
        let undo_btn = mk_btn(
            &d,
            &mut bag,
            "btn btn-secondary btn-xs",
            "pdfUndo",
            move || step(StepKey::Undo, true),
        );
        let redo_btn = mk_btn(
            &d,
            &mut bag,
            "btn btn-secondary btn-xs",
            "pdfRedo",
            move || step(StepKey::Redo, true),
        );

        with_tip(&d, &g4, &undo_btn);
        with_tip(&d, &g4, &redo_btn);

        let reading = mk(&d, "button", "btn btn-secondary btn-xs", "pdfReadingToggle");
        attr(&reading, "type", "button");
        attr(&reading, "aria-controls", "pdfReadingSections");
        attr(&reading, "aria-pressed", "false");
        let toggle = reading.clone();
        bag.on(&reading, "click", move |_| {
            let open = toggle.get_attribute("aria-pressed").as_deref() == Some("true");
            attr(&toggle, "aria-pressed", if open { "false" } else { "true" });
        });
        let _ = g4.append_child(&reading);
        let _ = toolbar.append_child(&g4);
        let _ = root_el.append_child(&toolbar);

        // 2. Banners container (banners attached/detached dynamically)
        let banners = mk(&d, "div", "pdf-banners", "");
        let _ = root_el.append_child(&banners);

        // 3. Modal dialogs (built once so inputs keep focus, attached/detached on demand)
        let pwd_dialog = mk(&d, "div", "confirm-dialog", "pdfPasswordDialog");
        attr(&pwd_dialog, "role", "dialog");
        attr(&pwd_dialog, "aria-modal", "true");
        attr(&pwd_dialog, "aria-labelledby", "pdfPasswordTitle");
        let pwd_copy = mk(&d, "div", "recovery-copy", "");
        let pwd_title = mk(&d, "span", "recovery-title", "pdfPasswordTitle");
        let pwd_hint = mk(&d, "span", "recovery-hint", "");
        let pwd_error = mk(&d, "span", "recovery-hint", "pdfPasswordError");
        attr(&pwd_error, "role", "alert");
        let _ = pwd_copy.append_child(&pwd_title);
        let _ = pwd_copy.append_child(&pwd_hint);
        let pwd_form = mk(&d, "form", "pdf-dialog-row", "");
        bag.on(&pwd_form, "submit", move |ev| {
            if let Ok(sev) = ev.dyn_into::<SubmitEvent>() {
                sev.prevent_default();
            }
            let raw = pdf_unlock_value.get_untracked();
            actions.scrub_pdf_unlock_value.with_value(|f| f());
            if let Ok(input) = UnlockInput::new(raw) {
                actions.unlock_pdf.with_value(|f| f(input));
            }
        });
        let pwd_input = mk(&d, "input", "pdf-password-input", "pdfPasswordInput");
        attr(&pwd_input, "type", "password");
        attr(&pwd_input, "autocomplete", "off");
        bag.on(&pwd_input, "input", move |ev| {
            let next = input_value(&ev);
            pdf_unlock_value.update(|buf| {
                buf.zeroize();
                *buf = next;
            });
        });
        let pwd_submit = mk(&d, "button", "btn btn-primary btn-xs", "pdfPasswordSubmit");
        attr(&pwd_submit, "type", "submit");
        let pwd_cancel = mk_btn(
            &d,
            &mut bag,
            "btn btn-secondary btn-xs",
            "pdfPasswordCancel",
            move || {
                actions.scrub_pdf_unlock_value.with_value(|f| f());
                pdf_viewer.update(|v| v.password_cancelled = true);
            },
        );
        let _ = pwd_form.append_child(&pwd_input);
        let _ = pwd_form.append_child(&pwd_submit);
        let _ = pwd_form.append_child(&pwd_cancel);
        let _ = pwd_dialog.append_child(&pwd_copy);
        let _ = pwd_dialog.append_child(&pwd_form);

        let del_dialog = mk(&d, "div", "confirm-dialog", "pdfDeleteConfirmDialog");
        attr(&del_dialog, "role", "alertdialog");
        attr(&del_dialog, "aria-labelledby", "pdfDeleteConfirmTitle");
        let del_copy = mk(&d, "div", "recovery-copy", "");
        let del_title = mk(&d, "span", "recovery-title", "pdfDeleteConfirmTitle");
        let del_body = mk(&d, "span", "recovery-hint", "");
        let _ = del_copy.append_child(&del_title);
        let _ = del_copy.append_child(&del_body);
        let del_row = mk(&d, "div", "pdf-dialog-row", "");
        let del_cancel = mk_btn(
            &d,
            &mut bag,
            "btn btn-secondary btn-xs",
            "pdfDeleteCancelBtn",
            move || {
                pdf_viewer.update(|v| v.pending_delete_slot = None);
            },
        );
        let del_confirm = mk_btn(
            &d,
            &mut bag,
            "btn btn-primary btn-xs",
            "pdfDeleteConfirmBtn",
            move || {
                let edit = pdf_viewer.with_untracked(|v| {
                    v.pending_delete_slot
                        .and_then(|slot| delete_slot_count(slot, v.total_pages() as usize))
                });
                pdf_viewer.update(|v| v.pending_delete_slot = None);
                if let Some(edit) = edit {
                    actions.apply_pdf_edit.with_value(|f| f(edit));
                }
            },
        );
        let _ = del_row.append_child(&del_cancel);
        let _ = del_row.append_child(&del_confirm);
        let _ = del_dialog.append_child(&del_copy);
        let _ = del_dialog.append_child(&del_row);

        let link_dialog = mk(&d, "div", "confirm-dialog", "pdfLinkConfirmDialog");
        attr(&link_dialog, "role", "alertdialog");
        attr(&link_dialog, "aria-labelledby", "pdfLinkConfirmTitle");
        let link_copy = mk(&d, "div", "recovery-copy", "");
        let link_title = mk(&d, "span", "recovery-title", "pdfLinkConfirmTitle");
        let link_hint = mk(&d, "span", "recovery-hint", "");
        let link_body_span = mk(&d, "span", "", "");
        let link_target = mk(&d, "bdi", "", "pdfLinkConfirmTarget");
        let _ = link_hint.append_child(&link_body_span);
        let _ = link_hint.append_child(&d.create_text_node(" "));
        let _ = link_hint.append_child(&link_target);
        let _ = link_copy.append_child(&link_title);
        let _ = link_copy.append_child(&link_hint);
        let link_row = mk(&d, "div", "pdf-dialog-row", "");
        let link_cancel = mk_btn(
            &d,
            &mut bag,
            "btn btn-secondary btn-xs",
            "pdfLinkConfirmCancel",
            move || {
                pdf_viewer.update(WathaeqViewerState::cancel_external_link);
            },
        );
        let link_open = mk(&d, "a", "btn btn-primary btn-xs", "pdfLinkConfirmOpen");
        attr(&link_open, "target", "_blank");
        attr(&link_open, "rel", "noopener noreferrer");
        attr(&link_open, "referrerpolicy", "no-referrer");
        bag.on(&link_open, "click", move |_| {
            pdf_viewer.update(WathaeqViewerState::cancel_external_link);
        });
        let _ = link_row.append_child(&link_cancel);
        let _ = link_row.append_child(&link_open);
        let _ = link_dialog.append_child(&link_copy);
        let _ = link_dialog.append_child(&link_row);

        // 4. Workspace grid: organizer + reading sections
        let ws_grid = mk(&d, "div", "pdf-workspace-grid", "");
        let organizer = mk(&d, "aside", "pdf-organizer", "pdfOrganizer");
        attr(&organizer, "tabindex", "0");
        attr(&organizer, "role", "region");
        bag.on(&organizer, "keydown", move |ev| {
            let Ok(kev) = ev.dyn_into::<KeyboardEvent>() else {
                return;
            };
            if !pdf_viewer.with_untracked(WathaeqViewerState::can_organize) {
                return;
            }
            let intent = pdf_viewer.with_untracked(|v| {
                let active = v.active_slot?;
                let active_idx = v.active_page_index()?;
                handle_organizer_key_at(
                    &kev.key(),
                    kev.alt_key(),
                    kev.ctrl_key() || kev.meta_key(),
                    kev.is_composing(),
                    active,
                    active_idx,
                    v.total_pages() as usize,
                )
            });
            if let Some(intent) = intent {
                kev.prevent_default();
                match intent {
                    OrganizerIntent::Edit(edit) => actions.apply_pdf_edit.with_value(|f| f(edit)),
                    OrganizerIntent::RequestDelete(slot) => {
                        pdf_viewer.update(|v| v.pending_delete_slot = Some(slot));
                    }
                }
            }
        });
        let org_title = mk(&d, "div", "pdf-organizer-title", "");
        let org_list = mk(&d, "ul", "pdf-organizer-list", "pdfOrganizerList");
        attr(&org_list, "role", "list");
        // Keep only the visible rows and a small margin rasterized, even for very long PDFs.
        let rail = organizer.clone();
        let rows = org_list.clone();
        bag.on(&organizer, "scroll", move |_| {
            let Some(first) = rows.first_element_child() else {
                return;
            };
            let Some(second) = first.next_element_sibling() else {
                return;
            };
            let top = first.get_bounding_client_rect().top();
            let stride = second.get_bounding_client_rect().top() - top;
            if stride <= 0.0 {
                return;
            }
            let visible =
                ((rail.get_bounding_client_rect().top() - top) / stride).max(0.0) as usize;
            let start = pdf_viewer.with_untracked(|v| {
                visible
                    .saturating_sub(2)
                    .min(v.pages().len().saturating_sub(9))
            });
            if pdf_viewer.with_untracked(|v| v.thumbnail_start != start) {
                pdf_viewer.update(|v| v.thumbnail_start = start);
                actions.render_pdf_tiles.with_value(|f| f());
            }
        });
        let _ = organizer.append_child(&org_title);
        let _ = organizer.append_child(&org_list);

        let reading_col = mk(&d, "div", "pdf-reading-column", "");
        let page_live = mk(&d, "div", "pdf-meta-chip", "pdfPageLive");
        attr(&page_live, "role", "status");
        attr(&page_live, "aria-live", "polite");
        let reading_sections = mk(&d, "div", "pdf-reading-sections", "pdfReadingSections");
        attr(&reading_sections, "role", "region");
        let _ = reading_col.append_child(&page_live);
        let _ = reading_col.append_child(&reading_sections);

        let _ = ws_grid.append_child(&organizer);
        let _ = ws_grid.append_child(&reading_col);
        let _ = root_el.append_child(&ws_grid);

        listeners.set_value(bag);

        // Effect A: viewer state, data-pdf-* attributes, toolbar buttons, banners & dialogs.
        {
            let root_el = root_el.clone();
            let ws_grid = ws_grid.clone();
            let page_input = page_input.clone();
            let pwd_input = pwd_input.clone();
            let search_input = search_input.clone();
            let search_prev = search_prev.clone();
            let search_next = search_next.clone();
            let reading_sections = reading_sections.clone();
            Effect::new(move |_| {
                let s = strings.get();
                let loc = locale.get();
                attr(&root_el, "aria-label", &s.pdf_viewer_label);
                attr(&toolbar, "aria-label", &s.pdf_toolbar_label);
                dress(&prev_btn, crate::icons::ARROW_UP, &s.pdf_prev_page);
                attr(&page_input, "aria-label", &s.pdf_page_jump_label);
                dress(&next_btn, crate::icons::ARROW_DOWN, &s.pdf_next_page);
                dress(&zoom_out, crate::icons::ZOOM_OUT, &s.pdf_zoom_out);
                dress(&zoom_in, crate::icons::ZOOM_IN, &s.pdf_zoom_in);
                dress(&rotate_view, crate::icons::ROTATE, &s.pdf_rotate_view);
                attr(&search_input, "aria-label", &s.pdf_search_label);
                attr(&search_input, "placeholder", &s.pdf_search_placeholder);
                dress(&search_prev, crate::icons::ARROW_UP, &s.pdf_search_prev);
                dress(&search_next, crate::icons::ARROW_DOWN, &s.pdf_search_next);
                dress_step(&undo_btn, StepKey::Undo, &s);
                dress_step(&redo_btn, StepKey::Redo, &s);

                attr(&organizer, "aria-label", &s.pdf_organizer_label);
                set_text(&org_title, &s.pdf_organizer_label);
                attr(&reading_sections, "aria-label", &s.pdf_reading_label);
                set_text(&reading, &s.pdf_reading_label);

                set_text(&pwd_title, &s.pdf_password_title);
                set_text(&pwd_hint, &s.pdf_password_hint);
                set_text(&pwd_error, &s.pdf_password_wrong);
                attr(&pwd_input, "aria-label", &s.pdf_password_placeholder);
                attr(&pwd_input, "placeholder", &s.pdf_password_placeholder);
                set_text(&pwd_submit, &s.pdf_password_unlock);
                set_text(&pwd_cancel, &s.pdf_password_cancel);

                set_text(&del_title, &s.pdf_delete_confirm_title);
                set_text(&del_body, &s.pdf_delete_confirm_body);
                set_text(&del_cancel, &s.pdf_password_cancel);
                set_text(&del_confirm, &s.pdf_delete_page);

                set_text(&link_title, &s.pdf_link_confirm_title);
                set_text(&link_body_span, &s.pdf_link_confirm_body);
                set_text(&link_cancel, &s.pdf_password_cancel);
                set_text(&link_open, &s.pdf_link_confirm_open);

                pdf_viewer.with(|v| {
                    let total = v.total_pages();
                    let active_idx = v.active_page_index();
                    let has_sig = v
                        .summary
                        .as_ref()
                        .is_some_and(|sum| sum.security.has_signatures);
                    let encrypted = v.summary.as_ref().is_some_and(|sum| sum.security.encrypted);
                    let restricted = v
                        .summary
                        .as_ref()
                        .is_some_and(|sum| sum.security.restricted);
                    let image_only = v.active_page().is_some_and(|p| p.image_only);
                    let dirty = v.summary.as_ref().is_some_and(|sum| sum.dirty);
                    let rev = v.summary.as_ref().map_or(0, |sum| sum.rev);
                    let zoom_pct = (v.zoom * 100.0).round() as u32;

                    attr(&root_el, "data-pdf-pages", &total.to_string());
                    attr(
                        &root_el,
                        "data-pdf-page",
                        &active_idx.map_or(0, |i| i + 1).to_string(),
                    );
                    attr(
                        &root_el,
                        "data-pdf-slot",
                        &v.active_slot.map_or_else(String::new, PageSlotId::to_hex),
                    );
                    attr(
                        &root_el,
                        "data-pdf-label",
                        v.active_page().map_or("", |p| p.label.as_str()),
                    );
                    attr(
                        &root_el,
                        "data-pdf-rotation",
                        &v.active_effective_rotation().to_string(),
                    );
                    attr(&root_el, "data-pdf-zoom", &zoom_pct.to_string());
                    attr(&root_el, "data-pdf-tiles", &v.tiles_rendered.to_string());
                    attr(
                        &root_el,
                        "data-pdf-stale-discarded",
                        &v.stale_tiles_discarded.to_string(),
                    );
                    attr(
                        &root_el,
                        "data-pdf-cache-bytes",
                        &v.cache_live_bytes.to_string(),
                    );
                    attr(
                        &root_el,
                        "data-pdf-peak-cache-bytes",
                        &v.cache_peak_bytes.to_string(),
                    );
                    attr(&root_el, "data-pdf-cache-hits", &v.cache_hits.to_string());
                    attr(
                        &root_el,
                        "data-pdf-partial",
                        &v.has_partial_warning().to_string(),
                    );
                    attr(
                        &root_el,
                        "data-pdf-signature",
                        if has_sig { "unverified" } else { "none" },
                    );
                    attr(&root_el, "data-pdf-encrypted", &encrypted.to_string());
                    attr(&root_el, "data-pdf-locked", &v.is_locked().to_string());
                    attr(&root_el, "data-pdf-restricted", &restricted.to_string());
                    attr(&root_el, "data-pdf-image-only", &image_only.to_string());
                    attr(&root_el, "data-pdf-dirty", &dirty.to_string());
                    attr(
                        &root_el,
                        "data-pdf-can-export",
                        &v.can_export_copy().to_string(),
                    );
                    attr(&root_el, "data-pdf-rev", &rev.to_string());

                    set_flag(&prev_btn, "disabled", active_idx.unwrap_or(0) == 0);
                    set_text(&page_count, &format_localized_count(loc, total as usize));
                    set_flag(
                        &next_btn,
                        "disabled",
                        total == 0 || active_idx.unwrap_or(0) + 1 >= total as usize,
                    );
                    set_text(&zoom_level, &format!("{zoom_pct}%"));
                    let [can_undo, can_redo] = steps(v);
                    set_flag(&undo_btn, "disabled", !can_undo);
                    set_flag(&redo_btn, "disabled", !can_redo);

                    // Sync banners (strict attach/detach so tests see exact presence).
                    banners.set_inner_html("");
                    if let Some(d) = doc() {
                        if let Some(failed) = v.page_failed {
                            let b = mk(&d, "div", "pdf-banner", "pdfPageFailedBanner");
                            attr(&b, "role", "status");
                            let sp = mk(&d, "span", "", "");
                            let text = if failed.partly {
                                &s.pdf_page_partly_unreadable
                            } else {
                                &s.pdf_page_unreadable
                            };
                            set_text(&sp, text);
                            let _ = b.append_child(&sp);
                            let _ = banners.append_child(&b);
                        }
                        if v.has_partial_warning() {
                            let b = mk(&d, "div", "pdf-banner", "pdfPartialBanner");
                            attr(&b, "role", "status");
                            let sp = mk(&d, "span", "", "");
                            let st = mk(&d, "strong", "", "");
                            set_text(&st, &s.pdf_partial_badge);
                            let _ = sp.append_child(&st);
                            let reasons = v
                                .all_partial_reasons()
                                .into_iter()
                                .map(|r| format_partial_reason(loc, r))
                                .filter(|t| !t.is_empty())
                                .collect::<Vec<_>>()
                                .join(" · ");
                            let _ = sp.append_child(&d.create_text_node(&format!(" · {reasons}")));
                            let _ = b.append_child(&sp);
                            let _ = banners.append_child(&b);
                        }
                        if has_sig {
                            let b = mk(&d, "div", "pdf-banner", "pdfSignatureBanner");
                            attr(&b, "role", "status");
                            let sp = mk(&d, "span", "", "");
                            let st = mk(&d, "strong", "", "");
                            set_text(&st, &s.pdf_signature_unverified);
                            let _ = sp.append_child(&st);
                            let _ = sp.append_child(
                                &d.create_text_node(&format!(" · {}", s.pdf_signature_note)),
                            );
                            let _ = b.append_child(&sp);
                            let _ = banners.append_child(&b);
                        }
                        let ro = v.read_only_reason();
                        if matches!(
                            ro,
                            PdfReadOnlyReason::Encrypted | PdfReadOnlyReason::Restricted
                        ) {
                            let b = mk(
                                &d,
                                "div",
                                "pdf-banner pdf-banner-error",
                                "pdfSecurityBanner",
                            );
                            attr(&b, "role", "status");
                            let sp = mk(&d, "span", "", "");
                            set_text(
                                &sp,
                                if ro == PdfReadOnlyReason::Encrypted {
                                    &s.pdf_encrypted_read_only
                                } else {
                                    &s.pdf_restricted_read_only
                                },
                            );
                            let _ = b.append_child(&sp);
                            let _ = banners.append_child(&b);
                        }
                        if v.summary.as_ref().is_some_and(|sum| sum.has_deleted_pages) {
                            let b = mk(&d, "div", "pdf-banner", "pdfDeleteWarning");
                            attr(&b, "role", "status");
                            let sp = mk(&d, "span", "", "");
                            set_text(&sp, &s.pdf_delete_warning);
                            let _ = b.append_child(&sp);
                            let _ = banners.append_child(&b);
                        }
                        if image_only {
                            let b = mk(&d, "div", "pdf-banner", "pdfImageOnlyStatus");
                            attr(&b, "role", "status");
                            let sp = mk(&d, "span", "", "");
                            set_text(&sp, &s.pdf_image_only);
                            let _ = b.append_child(&sp);
                            let _ = banners.append_child(&b);
                        }
                        if v.is_locked() && v.password_cancelled {
                            let b = mk(&d, "div", "pdf-banner pdf-banner-error", "pdfLockedNotice");
                            attr(&b, "role", "status");
                            let sp = mk(&d, "span", "", "");
                            set_text(&sp, &s.pdf_locked_status);
                            let _ = b.append_child(&sp);
                            let _ = banners.append_child(&b);
                        }
                    }

                    // Sync modal dialogs (attached before workspace grid, detached when closed).
                    sync_attached(
                        &root_el,
                        &pwd_dialog,
                        Some(&ws_grid),
                        v.needs_password_prompt(),
                    );
                    sync_attached(&pwd_copy, &pwd_error, None, v.password_error);
                    sync_attached(
                        &root_el,
                        &del_dialog,
                        Some(&ws_grid),
                        v.pending_delete_slot.is_some(),
                    );
                    let link_url = v.pending_external_link.as_deref().unwrap_or("");
                    set_text(&link_target, link_url);
                    attr(&link_open, "href", link_url);
                    sync_attached(
                        &root_el,
                        &link_dialog,
                        Some(&ws_grid),
                        v.pending_external_link.is_some(),
                    );
                });
                if let Some(d) = doc() {
                    leave_what_is_off(&d);
                }
            });
        }

        // Effect B: input values & live status
        {
            Effect::new(move |_| {
                set_input_value(&page_input, &pdf_page_input.get());
            });
            Effect::new(move |_| {
                set_input_value(&pwd_input, &pdf_unlock_value.get());
            });
            Effect::new(move |_| {
                set_text(&page_live, &pdf_page_live.get());
            });
            Effect::new(move |_| {
                let s = strings.get();
                let loc = locale.get();
                pdf_search.with(|st| {
                    set_input_value(&search_input, &st.query);
                    let empty = st.results.matches.is_empty();
                    set_flag(&search_prev, "disabled", empty);
                    set_flag(&search_next, "disabled", empty);
                    let status_text = if st.query.trim().is_empty() {
                        String::new()
                    } else if empty {
                        s.pdf_search_no_matches.clone()
                    } else {
                        let cur = format_localized_count(loc, st.active_index + 1);
                        let tot = format_localized_count(loc, st.results.matches.len());
                        if st.results.capped {
                            format!("{cur}/{tot}+ · {}", s.pdf_search_capped)
                        } else {
                            format!("{cur}/{tot}")
                        }
                    };
                    set_text(&search_status, &status_text);
                });
            });
        }

        // Effect C: organizer list items
        {
            // Tile statistics change after each paint. Keep the focused page and its
            // menu mounted until the actual organizer state changes.
            let organizer_state = Memo::new(move |_| {
                pdf_viewer.with(|v| {
                    (
                        v.can_organize(),
                        v.active_slot,
                        v.pages().to_vec(),
                        v.total_pages() as usize,
                    )
                })
            });
            Effect::new(move |_| {
                let Some(d) = doc() else {
                    return;
                };
                let s = strings.get();
                let loc = locale.get();
                let (can_org, active_slot, pages, total) = organizer_state.get();
                let start = pdf_viewer.with_untracked(|v| v.thumbnail_start);
                attr(&org_list, "data-window", &start.to_string());
                let mut previews: Vec<_> = pages
                    .iter()
                    .skip(start)
                    .take(9)
                    .map(|p| {
                        let id = format!("pdf-thumb-{}", p.slot.to_hex());
                        let preview = d.get_element_by_id(&id);
                        (p.slot, id, preview)
                    })
                    .collect();
                org_listeners.update_value(Listeners::clear);
                org_list.set_inner_html("");
                let mut item_bag = Listeners::default();

                for (index, page) in pages.into_iter().enumerate() {
                    let slot = page.slot;
                    let is_active = active_slot == Some(slot);
                    let eff_rot = page.effective_rotation();
                    let pos_text = format_localized_count(loc, index + 1);
                    let li = mk(
                        &d,
                        "li",
                        if is_active {
                            "pdf-org-item active"
                        } else {
                            "pdf-org-item"
                        },
                        "",
                    );
                    attr(&li, "role", "listitem");
                    attr(&li, "data-slot-id", &slot.to_hex());
                    attr(&li, "data-page-index", &index.to_string());
                    attr(&li, "data-rotation", &eff_rot.to_string());
                    attr(&li, "data-label", &page.label);
                    attr(&li, "draggable", if can_org { "true" } else { "false" });
                    item_bag.on(&li, "dragstart", move |_| {
                        dragged_slot.set_value(Some(slot));
                    });
                    item_bag.on(&li, "dragover", move |ev| {
                        if can_org {
                            if let Ok(dev) = ev.dyn_into::<DragEvent>() {
                                dev.prevent_default();
                            }
                        }
                    });
                    item_bag.on(&li, "drop", move |ev| {
                        if let Ok(dev) = ev.dyn_into::<DragEvent>() {
                            dev.prevent_default();
                        }
                        if let Some(dragged) = dragged_slot.write_value().take() {
                            let edit = pdf_viewer.with_untracked(|v| {
                                let from = v.pages().iter().position(|p| p.slot == dragged)?;
                                move_slot_to(dragged, from, index, v.total_pages() as usize)
                            });
                            if let Some(edit) = edit {
                                actions.apply_pdf_edit.with_value(|f| f(edit));
                            }
                        }
                    });

                    let head = mk(&d, "div", "pdf-org-head", "");
                    let sel_btn = mk_btn(
                        &d,
                        &mut item_bag,
                        "btn btn-ghost btn-xs pdf-page-select",
                        "",
                        move || {
                            pdf_viewer.update(|v| {
                                let _ = v.select_slot(slot);
                            });
                            pdf_page_input
                                .set(format_localized_count(locale.get_untracked(), index + 1));
                            actions.render_pdf_tiles.with_value(|f| f());
                        },
                    );
                    let bdi = mk(&d, "bdi", "", "");
                    let label = if page.label.is_empty() || page.label == pos_text {
                        pos_text.clone()
                    } else {
                        format!("{pos_text} · {}", page.label)
                    };
                    set_text(&bdi, &label);
                    attr(&sel_btn, "aria-pressed", &is_active.to_string());
                    let shown = previews.iter().position(|(known, ..)| *known == slot);
                    if let Some((_, id, preview)) = shown.map(|at| previews.swap_remove(at)) {
                        let thumb =
                            preview.unwrap_or_else(|| mk(&d, "canvas", "pdf-thumbnail", &id));
                        attr(&thumb, "aria-hidden", "true");
                        let _ = sel_btn.append_child(&thumb);
                    }
                    let _ = sel_btn.append_child(&bdi);
                    let rot_chip = mk(&d, "span", "pdf-meta-chip", "");
                    set_text(&rot_chip, &format!("{eff_rot}°"));
                    let _ = head.append_child(&sel_btn);
                    if eff_rot != 0 {
                        let _ = head.append_child(&rot_chip);
                    }

                    let act_row = mk(&d, "div", "pdf-org-actions", "");
                    let up_btn = mk_btn(
                        &d,
                        &mut item_bag,
                        "btn btn-secondary btn-xs pdf-move-earlier",
                        "",
                        move || {
                            let edit = pdf_viewer.with_untracked(|v| {
                                move_slot_earlier_at(slot, index, v.total_pages() as usize)
                            });
                            if let Some(edit) = edit {
                                actions.apply_pdf_edit.with_value(|f| f(edit));
                            }
                        },
                    );
                    set_flag(&up_btn, "disabled", !can_org || index == 0);
                    set_text(&up_btn, &s.pdf_move_earlier);

                    let down_btn = mk_btn(
                        &d,
                        &mut item_bag,
                        "btn btn-secondary btn-xs pdf-move-later",
                        "",
                        move || {
                            let edit = pdf_viewer.with_untracked(|v| {
                                move_slot_later_at(slot, index, v.total_pages() as usize)
                            });
                            if let Some(edit) = edit {
                                actions.apply_pdf_edit.with_value(|f| f(edit));
                            }
                        },
                    );
                    set_flag(&down_btn, "disabled", !can_org || index + 1 >= total);
                    set_text(&down_btn, &s.pdf_move_later);

                    let rot_btn = mk_btn(
                        &d,
                        &mut item_bag,
                        "btn btn-secondary btn-xs pdf-rotate-cw",
                        "",
                        move || {
                            actions
                                .apply_pdf_edit
                                .with_value(|f| f(rotate_slot_cw(slot)));
                        },
                    );
                    set_flag(&rot_btn, "disabled", !can_org);
                    set_text(&rot_btn, &s.pdf_rotate_page);

                    let del_btn = mk_btn(
                        &d,
                        &mut item_bag,
                        "btn btn-secondary btn-xs pdf-delete-page",
                        "",
                        move || {
                            pdf_viewer.update(|v| v.pending_delete_slot = Some(slot));
                        },
                    );
                    set_flag(&del_btn, "disabled", !can_org || total <= 1);
                    set_text(&del_btn, &s.pdf_delete_page);

                    let _ = act_row.append_child(&up_btn);
                    let _ = act_row.append_child(&down_btn);
                    let _ = act_row.append_child(&rot_btn);
                    let _ = act_row.append_child(&del_btn);

                    let _ = li.append_child(&head);
                    let menu = mk(&d, "details", "item-menu", "");
                    let toggle = mk(&d, "summary", "", "");
                    attr(
                        &toggle,
                        "aria-label",
                        &format!("{} {pos_text}", s.pdf_organizer_label),
                    );
                    set_text(&toggle, "⋯");
                    let _ = menu.append_child(&toggle);
                    let _ = menu.append_child(&act_row);
                    let _ = li.append_child(&menu);
                    let _ = org_list.append_child(&li);
                }
                org_listeners.set_value(item_bag);
            });
        }

        // Effect D: accessible reading sections
        {
            Effect::new(move |_| {
                let Some(d) = doc() else {
                    return;
                };
                let s = strings.get();
                let sections = pdf_viewer.with(|v| {
                    v.summary
                        .as_ref()
                        .map(|sum| pdf_semantics.with(|store| store.sections(sum)))
                        .unwrap_or_default()
                });
                reading_sections.set_inner_html("");
                for sec in sections {
                    let el = mk(&d, "section", "pdf-page-section", "");
                    attr(&el, "data-slot-id", &sec.slot_hex);
                    attr(&el, "data-label", &sec.label);
                    attr(&el, "dir", if sec.rtl { "rtl" } else { "ltr" });
                    let lbl = mk(&d, "div", "pdf-page-section-label", "");
                    let bdi = mk(&d, "bdi", "", "");
                    set_text(&bdi, &sec.label);
                    let _ = lbl.append_child(&bdi);
                    let _ = el.append_child(&lbl);
                    if sec.image_only {
                        let p = mk(&d, "p", "pdf-image-only-note", "");
                        set_text(&p, &s.pdf_image_only);
                        let _ = el.append_child(&p);
                    } else {
                        let p = mk(&d, "p", "pdf-page-text", "");
                        set_text(&p, &sec.text);
                        let _ = el.append_child(&p);
                    }
                    let _ = reading_sections.append_child(&el);
                }
            });
        }
    });

    view! {
        <section class="pdf-viewer" id="wathaeqViewer" node_ref=root></section>
    }
}

fn set_box_style(el: &Element, left: &str, top: &str, width: &str, height: &str) {
    if let Some(html) = el.dyn_ref::<HtmlElement>() {
        let st = html.style();
        let _ = st.set_property("left", left);
        let _ = st.set_property("top", top);
        let _ = st.set_property("width", width);
        let _ = st.set_property("height", height);
    }
}

#[component]
pub fn PdfOverlayView(
    pdf_viewer: RwSignal<WathaeqViewerState>,
    pdf_search: RwSignal<WathaeqSearchState>,
    strings: Memo<LocaleStrings>,
    actions: WathaeqViewActions,
) -> impl IntoView {
    let root = NodeRef::<Div>::new();
    let listeners = StoredValue::new_local(Listeners::default());

    on_cleanup(move || {
        listeners.update_value(Listeners::clear);
    });

    Effect::new(move |_| {
        let Some(host) = root.get() else {
            return;
        };
        let Some(d) = doc() else {
            return;
        };
        let host_el: Element = host.into();
        let (pw, ph, x, y, cw, ch, dpr) = pdf_viewer.with(|v| {
            let (pw, ph) = v.active_page_device_size();
            (
                pw,
                ph,
                v.scroll_x,
                v.scroll_y,
                pw.min(v.viewport_w).max(1),
                ph.min(v.viewport_h).max(1),
                v.dpr.max(1.),
            )
        });
        if let Some(stage) = d
            .get_element_by_id("pdfViewport")
            .and_then(|el| el.dyn_into::<HtmlElement>().ok())
        {
            let _ = stage
                .style()
                .set_property("--pdf-width", &format!("{}px", f64::from(cw) / dpr));
        }
        // Overlay coordinates are full-page percentages. The canvas contains only a bounded slice.
        let project = |left: f64, top: f64, width: f64, height: f64| {
            let l = (left * f64::from(pw) - 100. * f64::from(x)) / f64::from(cw);
            let t = (top * f64::from(ph) - 100. * f64::from(y)) / f64::from(ch);
            let w = width * f64::from(pw) / f64::from(cw);
            let h = height * f64::from(ph) / f64::from(ch);
            (l < 100. && t < 100. && l + w > 0. && t + h > 0.).then(|| {
                (
                    format!("{l:.3}%"),
                    format!("{t:.3}%"),
                    format!("{w:.3}%"),
                    format!("{h:.3}%"),
                )
            })
        };
        let (slot, rot, links) = pdf_viewer.with(|v| {
            (
                v.active_slot,
                v.active_effective_rotation(),
                v.active_page_links(),
            )
        });
        let boxes = slot
            .map(|s| pdf_search.with(|st| st.highlights_for_slot(s, rot)))
            .unwrap_or_default();
        let blocked_txt = strings.with(|s| s.pdf_blocked_link.clone());

        listeners.update_value(Listeners::clear);
        host_el.set_inner_html("");
        let mut bag = Listeners::default();

        for b in boxes {
            let Some((left, top, width, height)) =
                project(b.left_pct, b.top_pct, b.width_pct, b.height_pct)
            else {
                continue;
            };
            let sp = mk(
                &d,
                "span",
                if b.active {
                    "pdf-highlight active"
                } else {
                    "pdf-highlight"
                },
                "",
            );
            attr(&sp, "data-box-left", &left);
            attr(&sp, "data-box-top", &top);
            set_box_style(&sp, &left, &top, &width, &height);
            let _ = host_el.append_child(&sp);
        }

        for link in links {
            let (x0, y0, x1, y1) = link.rect.rotated_unit(rot);
            let Some((left, top, width, height)) =
                project(x0 * 100., y0 * 100., (x1 - x0) * 100., (y1 - y0) * 100.)
            else {
                continue;
            };
            let link_id = link.id.to_string();

            match link.kind {
                LinkKind::BlockedAction => {
                    let sp = mk(&d, "span", "pdf-link pdf-link-blocked", "");
                    attr(&sp, "aria-disabled", "true");
                    attr(&sp, "data-link-id", &link_id);
                    set_box_style(&sp, &left, &top, &width, &height);
                    set_text(&sp, &blocked_txt);
                    let _ = host_el.append_child(&sp);
                }
                LinkKind::SafeExternal => {
                    let target_text = link.target.clone();
                    let link_clone = link;
                    let btn = mk_btn(&d, &mut bag, "pdf-link pdf-link-safe", "", move || {
                        pdf_viewer.update(|v| {
                            let _ = v.activate_link(&link_clone);
                        });
                    });
                    attr(&btn, "data-link-id", &link_id);
                    set_box_style(&btn, &left, &top, &width, &height);
                    let bdi = mk(&d, "bdi", "", "");
                    set_text(&bdi, &target_text);
                    let _ = btn.append_child(&bdi);
                    let _ = host_el.append_child(&btn);
                }
                LinkKind::InternalPage(_) => {
                    let link_clone = link;
                    let btn = mk_btn(&d, &mut bag, "pdf-link pdf-link-internal", "", move || {
                        let act = pdf_viewer
                            .try_update(|v| v.activate_link(&link_clone))
                            .unwrap_or(LinkActivation::Blocked);
                        match act {
                            LinkActivation::NavigatedPage(idx) => {
                                actions
                                    .handle_page_nav
                                    .with_value(|f| f(PageNavOutcome::Selected(idx)));
                            }
                            LinkActivation::NeedPageMeta(idx) => {
                                actions
                                    .handle_page_nav
                                    .with_value(|f| f(PageNavOutcome::NeedPageMeta(idx)));
                            }
                            LinkActivation::Blocked | LinkActivation::ConfirmExternal(_) => {}
                        }
                    });
                    attr(&btn, "data-link-id", &link_id);
                    set_box_style(&btn, &left, &top, &width, &height);
                    set_text(&btn, "#");
                    let _ = host_el.append_child(&btn);
                }
            }
        }

        listeners.set_value(bag);
    });

    view! {
        <div class="pdf-overlay" id="pdfOverlay" node_ref=root></div>
    }
}
