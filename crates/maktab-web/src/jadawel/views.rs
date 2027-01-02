//! Bilingual Leptos 0.8 workspace view for Jadawel (`S01-05`).
//!
//! Mounts one `<section id="jadawelWorkspace">` container and builds its controls, banners,
//! accessible `role="grid"`, inline cell editor, and sheet tabs imperatively with `web_sys` +
//! `Effect::new` (matching `scene_views.rs`) so the anonymous launcher stays comfortably under
//! the 750 KiB cold transfer budget without hundreds of `tachys` monomorphizations.

use crate::jadawel::formula_bar::FormulaBarState;
use crate::jadawel::grid::JadawelGridState;
use crate::jadawel::queue::{is_cell_block, RefusedWhy, SheetEffect, SheetInput, SheetKey};
use crate::jadawel::semantics::{
    cell_dom_id, cell_state_label, project_accessible_rows_with_selection, sheet_leave_out,
    sheet_not_saved, sheet_stale_save, stale_reason_text,
};
use crate::jadawel::{a1_address, local_civil_date, parse_a1_jump};
use crate::locale::{format_localized_count, Locale, LocaleStrings};
use leptos::html::Section;
use leptos::prelude::*;
use maktab_protocol::web::sheet::{CellValueState, SheetId};
use maktab_protocol::web::LocalFormat;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use wasm_bindgen::prelude::Closure;
use wasm_bindgen::JsCast;
use web_sys::{
    ClipboardEvent, Document, Element, Event, EventTarget, HtmlElement, HtmlInputElement,
    KeyboardEvent, MouseEvent,
};

type ListenerEntry = (EventTarget, &'static str, Closure<dyn FnMut(Event)>, bool);

#[derive(Default)]
struct Listeners {
    entries: Vec<ListenerEntry>,
}

impl Listeners {
    fn on(&mut self, el: &Element, ev: &'static str, f: impl FnMut(Event) + 'static) {
        self.add(el, ev, Closure::new(f), false);
    }

    /// Before any listener of what is inside `el`.
    fn on_capture(&mut self, el: &Element, ev: &'static str, f: impl FnMut(Event) + 'static) {
        self.add(el, ev, Closure::new(f), true);
    }

    /// The part that is the same for every listener, built once.
    fn add(
        &mut self,
        el: &Element,
        ev: &'static str,
        cb: Closure<dyn FnMut(Event)>,
        capture: bool,
    ) {
        let target: EventTarget = el.clone().into();
        let _ = target.add_event_listener_with_callback_and_bool(
            ev,
            cb.as_ref().unchecked_ref(),
            capture,
        );
        self.entries.push((target, ev, cb, capture));
    }

    fn clear(&mut self) {
        for (target, ev, cb, capture) in self.entries.drain(..) {
            let _ = target.remove_event_listener_with_callback_and_bool(
                ev,
                cb.as_ref().unchecked_ref(),
                capture,
            );
        }
    }
}

type EffectsFn = Box<dyn Fn(Vec<SheetEffect>)>;

/// Local callbacks bridging `JadawelWorkspaceView` to `AppShell`'s queue and worker host.
#[derive(Clone, Copy)]
pub struct SheetViewActions {
    pub(crate) clipboard: &'static super::clipboard::GridClipboard,
    pub input: StoredValue<Box<dyn Fn(SheetInput) -> bool>, LocalStorage>,
    pub sync_viewport: StoredValue<Box<dyn Fn()>, LocalStorage>,
    pub settle: StoredValue<Box<dyn Fn()>, LocalStorage>,
    pub run_effects: StoredValue<EffectsFn, LocalStorage>,
    pub show_draft: StoredValue<Box<dyn Fn(bool)>, LocalStorage>,
    pub editor_key: StoredValue<Box<dyn Fn(KeyboardEvent)>, LocalStorage>,
    pub field_paste: StoredValue<Box<dyn Fn(ClipboardEvent)>, LocalStorage>,
}

/// Look up an HTML input element by DOM id.
pub fn input_by_id(id: &str) -> Option<HtmlInputElement> {
    web_sys::window()?
        .document()?
        .get_element_by_id(id)?
        .dyn_into::<HtmlInputElement>()
        .ok()
}

/// Focus an HTML element by DOM id if mounted.
pub fn focus_by_id(id: &str) {
    if let Some(el) = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.get_element_by_id(id))
        .and_then(|e| e.dyn_into::<HtmlElement>().ok())
    {
        let _ = el.focus();
    }
}

/// Focus the active worksheet tab (falling back to any mounted tab).
fn focus_active_sheet_tab() -> bool {
    let Some(d) = doc() else {
        return false;
    };
    let target = d
        .query_selector("#sheetTabs .sheet-tab.active")
        .ok()
        .flatten()
        .or_else(|| d.query_selector("#sheetTabs .sheet-tab").ok().flatten())
        .and_then(|el| el.dyn_into::<HtmlElement>().ok());
    if let Some(el) = target {
        let _ = el.focus();
        return true;
    }
    false
}

/// A key press, as the sheet reads it. AltGr types a character: it is no shortcut.
pub fn sheet_key(ev: &KeyboardEvent) -> SheetKey {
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

/// A Mac, where Option types characters. Asked anew each time: an answer that is kept would
/// depend on who asked first.
pub(crate) fn is_mac() -> bool {
    web_sys::window()
        .and_then(|w| w.navigator().platform().ok())
        .is_some_and(|p| p.starts_with("Mac") || p.starts_with("iP"))
}

fn doc() -> Option<Document> {
    web_sys::window()?.document()
}

/// Whether the focus is on `el` or on something in it.
fn has_focus(el: &Element) -> bool {
    doc()
        .and_then(|d| d.active_element())
        .is_some_and(|active| el.contains(Some(&active)))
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

fn set_or_remove(el: &Element, k: &str, v: Option<&str>) {
    match v {
        Some(v) => attr(el, k, v),
        None => {
            let _ = el.remove_attribute(k);
        }
    }
}

fn set_text(el: &Element, text: &str) {
    if el.text_content().as_deref() != Some(text) {
        el.set_text_content(Some(text));
    }
}

fn set_input_value(el: &Element, val: &str) {
    if let Some(inp) = el.dyn_ref::<HtmlInputElement>() {
        if inp.value() != val {
            inp.set_value(val);
        }
    }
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

fn sync_attached(parent: &Element, child: &Element, show: bool) {
    let mounted = child.parent_element().is_some();
    if show && !mounted {
        let _ = parent.append_child(child);
    } else if !show && mounted {
        let _ = parent.remove_child(child);
    }
}

fn sync_before(parent: &Element, child: &Element, anchor: &Element, show: bool) {
    let mounted = child.parent_element().is_some();
    if show && !mounted {
        let _ = parent.insert_before(child, Some(anchor));
    } else if !show && mounted {
        let _ = parent.remove_child(child);
    }
}

pub(super) fn sheet_step<T>(
    grid: RwSignal<JadawelGridState>,
    formula: RwSignal<FormulaBarState>,
    f: impl FnOnce(&mut JadawelGridState, &mut FormulaBarState) -> T,
) -> T {
    let mut result = None;
    grid.update(|g| {
        formula.update(|bar| {
            result = Some(f(g, bar));
        });
    });
    result.expect("sheet signals stay alive while a sheet is open")
}

/// The selection asked for by a press or click on a cell of the accessible grid.
fn cell_select(ev: &MouseEvent) -> Option<SheetInput> {
    let cell = ev
        .target()?
        .dyn_into::<Element>()
        .ok()?
        .closest(".sheet-a11y-cell")
        .ok()??;
    Some(SheetInput::Select {
        sheet: None,
        row: cell.get_attribute("data-row")?.parse().ok()?,
        col: cell.get_attribute("data-col")?.parse().ok()?,
        extend: ev.shift_key(),
    })
}

/// Keep the question attached to the confirmed worker selection. Changing
/// the selection dismisses it, and confirmation checks it again synchronously.
fn table_dialog(
    d: &Document,
    bag: &mut Listeners,
    button: &Element,
    grid: RwSignal<JadawelGridState>,
    formula: RwSignal<FormulaBarState>,
    strings: Memo<LocaleStrings>,
    actions: SheetViewActions,
) {
    let dialog = mk(d, "div", "confirm-dialog", "sheetTableDialog");
    attr(&dialog, "role", "dialog");
    attr(
        &dialog,
        "aria-labelledby",
        "sheetTableTitle sheetTableRange",
    );
    attr(&dialog, "aria-describedby", "sheetTableHint");
    attr(button, "aria-haspopup", "dialog");
    let copy = mk(d, "div", "recovery-copy", "");
    let title = mk(d, "span", "recovery-title", "sheetTableTitle");
    let range = mk(d, "bdi", "", "sheetTableRange");
    attr(&range, "dir", "ltr");
    let label = mk(d, "label", "", "");
    let check = mk(d, "input", "", "sheetTableHeaders");
    attr(&check, "type", "checkbox");
    let caption = mk(d, "span", "", "");
    let _ = label.append_child(&check);
    let _ = label.append_child(&caption);
    let hint = mk(d, "span", "recovery-hint", "sheetTableHint");
    for el in [&title, &range, &label, &hint] {
        let _ = copy.append_child(el);
    }
    let row = mk(d, "div", "pdf-dialog-row", "");
    let _ = dialog.append_child(&copy);
    let _ = dialog.append_child(&row);
    let pending = RwSignal::new(None);
    let close = move || {
        pending.set(None);
        if let Some(el) = doc().and_then(|d| d.get_element_by_id("sheetTableDialog")) {
            el.remove();
        }
    };
    let cancel = move || {
        close();
        focus_by_id("sheetTableBtn");
    };
    bag.on(&dialog, "keydown", move |ev| {
        if ev
            .dyn_ref::<KeyboardEvent>()
            .is_some_and(|k| k.key() == "Escape")
        {
            ev.prevent_default();
            ev.stop_propagation();
            cancel();
        }
    });
    let back = mk_btn(
        d,
        bag,
        "btn btn-secondary btn-xs",
        "sheetTableCancel",
        cancel,
    );
    let confirm = mk_btn(
        d,
        bag,
        "btn btn-primary btn-xs",
        "sheetTableCreate",
        move || {
            let (Some(selected), Some(input)) =
                (pending.get_untracked(), input_by_id("sheetTableHeaders"))
            else {
                return;
            };
            close();
            let fx = sheet_step(grid, formula, |g, f| {
                g.create_table(f, selected, input.checked(), local_civil_date())
            });
            actions.run_effects.with_value(|run| run(fx));
            focus_by_id("jadawelGrid");
        },
    );
    let _ = row.append_child(&back);
    let _ = row.append_child(&confirm);
    let selection =
        move || grid.with_untracked(|g| formula.with_untracked(|f| g.table_selection(f)));
    let toggle = check.unchecked_into::<HtmlInputElement>();
    bag.on(button, "click", move |_| {
        let Some(selected) = selection() else {
            let why = if formula.with_untracked(|f| f.editing || f.composing) {
                SheetEffect::FinishFirst
            } else if grid.with_untracked(|g| g.is_settled() && g.clipboard_source().is_none()) {
                SheetEffect::TableLimit
            } else {
                SheetEffect::Busy
            };
            actions.run_effects.with_value(|run| run(vec![why]));
            return;
        };
        let r = selected.source.range;
        set_text(
            &range,
            &format!(
                "{}:{}",
                a1_address(r.start_row, r.start_col),
                a1_address(r.end_row, r.end_col)
            ),
        );
        let one = r.start_row == r.end_row;
        toggle.set_disabled(one);
        toggle.set_checked(!one);
        pending.set(Some(selected));
        if let Some(anchor) = doc().and_then(|d| d.get_element_by_id("jadawelGrid")) {
            if let Some(parent) = anchor.parent_element() {
                let _ = parent.insert_before(&dialog, Some(&anchor));
                focus_by_id(if one {
                    "sheetTableCancel"
                } else {
                    "sheetTableHeaders"
                });
            }
        }
    });
    Effect::new(move |_| {
        if let Some(selected) = pending.get() {
            if grid.with(|g| formula.with(|f| g.table_selection(f))) != Some(selected) {
                close();
            }
        }
    });
    let button = button.clone();
    Effect::new(move |_| {
        let one_row = pending.get().is_some_and(|selected| {
            let r = selected.source.range;
            r.start_row == r.end_row
        });
        strings.with(|s| {
            crate::scene_views::dress(&button, crate::icons::PIVOT, &s.sheet_create_table);
            set_text(&title, &s.sheet_create_table);
            set_text(&back, &s.pdf_password_cancel);
            set_text(&confirm, &s.sheet_create_table);
            set_text(&caption, &s.sheet_table_headers);
            set_text(
                &hint,
                if one_row {
                    &s.sheet_table_one_row
                } else {
                    &s.sheet_table_hint
                },
            );
        });
    });
}

/// Jadawel spreadsheet workspace: toolbar, formula bar, banners, CSV confirm dialog,
/// bounded accessible `role="grid"`, inline cell editor, and worksheet tabs.
#[component]
pub fn JadawelWorkspaceView(
    sheet_grid: RwSignal<JadawelGridState>,
    sheet_formula: RwSignal<FormulaBarState>,
    sheet_name_input: RwSignal<String>,
    sheet_zoom_input: RwSignal<String>,
    sheet_live: RwSignal<String>,
    locale: ReadSignal<Locale>,
    strings: Memo<LocaleStrings>,
    actions: SheetViewActions,
) -> impl IntoView {
    let host_ref = NodeRef::<Section>::new();
    let listeners = StoredValue::new_local(Listeners::default());
    let mounted = StoredValue::new_local(false);

    on_cleanup(move || {
        listeners.update_value(Listeners::clear);
    });

    let emit_input = move |inp: SheetInput| actions.input.with_value(|f| f(inp));
    let sync_vp = move || actions.sync_viewport.with_value(|f| f());
    let settle = move || actions.settle.with_value(|f| f());
    let run_fx = move |fx: Vec<SheetEffect>| actions.run_effects.with_value(|f| f(fx));
    let show_draft = move |caret_end: bool| actions.show_draft.with_value(|f| f(caret_end));

    // Build static DOM structure once on mount, then wire reactive Effects to keep it in sync.
    Effect::new(move |_| {
        let Some(ws_node) = host_ref.get() else {
            return;
        };
        if mounted.get_value() {
            return;
        }
        let Some(d) = doc() else {
            return;
        };
        mounted.set_value(true);
        let ws: Element = ws_node.into();
        ws.set_inner_html("");

        // --- Toolbar ---
        let toolbar = mk(&d, "div", "sheet-toolbar", "sheetToolbar");
        attr(&toolbar, "role", "toolbar");

        let g1 = mk(&d, "div", "sheet-toolbar-group", "");
        let name_form = mk(&d, "form", "sheet-toolbar-group", "sheetNameBoxForm");
        let name_input = mk(&d, "input", "sheet-name-box", "sheetNameBox");
        attr(&name_input, "type", "text");
        attr(&name_input, "dir", "ltr");
        attr(&name_input, "autocomplete", "off");
        attr(&name_input, "spellcheck", "false");
        let _ = name_form.append_child(&name_input);
        let _ = g1.append_child(&name_form);

        let zoom_out = mk(&d, "button", "btn btn-secondary btn-xs", "sheetZoomOut");
        attr(&zoom_out, "type", "button");
        crate::scene_views::with_tip(&d, &g1, &zoom_out);

        let zoom_form = mk(&d, "form", "sheet-toolbar-group", "sheetZoomForm");
        let zoom_input = mk(&d, "input", "sheet-zoom-input", "sheetZoomInput");
        attr(&zoom_input, "type", "text");
        attr(&zoom_input, "inputmode", "numeric");
        attr(&zoom_input, "autocomplete", "off");
        let _ = zoom_form.append_child(&zoom_input);
        let _ = g1.append_child(&zoom_form);

        let zoom_in = mk(&d, "button", "btn btn-secondary btn-xs", "sheetZoomIn");
        attr(&zoom_in, "type", "button");
        crate::scene_views::with_tip(&d, &g1, &zoom_in);
        let _ = toolbar.append_child(&g1);

        let g2 = mk(&d, "div", "sheet-toolbar-group", "");
        let recalc_btn = mk(&d, "button", "btn btn-secondary btn-xs", "sheetRecalcBtn");
        let undo_btn = mk(&d, "button", "btn btn-secondary btn-xs", "sheetUndoBtn");
        let redo_btn = mk(&d, "button", "btn btn-secondary btn-xs", "sheetRedoBtn");
        let fill_btn = mk(&d, "button", "btn btn-secondary btn-xs", "sheetFillDownBtn");
        let table_btn = mk(&d, "button", "btn btn-secondary btn-xs", "sheetTableBtn");
        let xlsx_btn = mk(&d, "button", "btn btn-primary btn-xs", "sheetExportXlsx");
        let csv_btn = mk(&d, "button", "btn btn-secondary btn-xs", "sheetExportCsv");
        for b in [
            &recalc_btn,
            &undo_btn,
            &redo_btn,
            &fill_btn,
            &table_btn,
            &xlsx_btn,
            &csv_btn,
        ] {
            attr(b, "type", "button");
            crate::scene_views::with_tip(&d, &g2, b);
        }
        let grid_mode = mk(&d, "button", "btn btn-secondary btn-xs", "sheetGridMode");
        attr(&grid_mode, "type", "button");
        attr(&grid_mode, "aria-controls", "jadawelGrid");
        attr(&grid_mode, "aria-pressed", "false");
        let _ = g2.append_child(&grid_mode);
        let _ = toolbar.append_child(&g2);
        let _ = ws.append_child(&toolbar);

        // --- Formula bar ---
        let formula_wrap = mk(&d, "div", "sheet-formula-row", "sheetFormulaBarWrap");
        let fx_badge = mk(&d, "span", "sheet-fx-badge", "");
        attr(&fx_badge, "aria-hidden", "true");
        set_text(&fx_badge, "fx");
        let formula_input = mk(&d, "input", "sheet-formula-input", "sheetFormulaInput");
        attr(&formula_input, "type", "text");
        attr(&formula_input, "autocomplete", "off");
        attr(&formula_input, "spellcheck", "false");
        let state_badge = mk(&d, "span", "sheet-state-pill", "sheetValueStateBadge");
        let _ = formula_wrap.append_child(&fx_badge);
        // The cell editor lies on the formula bar: both hold the same text, and the sheet
        // stays where it is when one opens.
        let formula_field = mk(&d, "div", "sheet-formula-field", "");
        let _ = formula_field.append_child(&formula_input);
        let _ = formula_wrap.append_child(&formula_field);
        let _ = formula_wrap.append_child(&state_badge);
        let _ = ws.append_child(&formula_wrap);

        // --- Banners container + reusable detached banner nodes ---
        let banners = mk(&d, "div", "sheet-banners", "");
        let mk_simple_banner = |class: &str, id: &str, role: &str| {
            let b = mk(&d, "div", class, id);
            attr(&b, "role", role);
            let span = mk(&d, "span", "", "");
            let _ = b.append_child(&span);
            (b, span)
        };
        let (b_cache, s_cache) = mk_simple_banner("pdf-banner", "sheetCacheOnlyBanner", "status");
        let dismiss = mk(&d, "button", "btn btn-ghost btn-xs", "sheetDismissCache");
        set_text(&dismiss, "×");
        let _ = b_cache.append_child(&dismiss);
        let (b_incomp, s_incomp) = mk_simple_banner(
            "pdf-banner pdf-banner-error",
            "sheetIncompleteBanner",
            "status",
        );
        // Also there when nothing is incomplete: a saved file can say it about its results.
        let (b_stale, s_stale) =
            mk_simple_banner("pdf-banner pdf-banner-warn", "sheetStaleBanner", "note");
        // The first edit exchanges the one for the other. They lie on one place, which is as
        // high as the highest of them from the start, so the sheet below does not move.
        let values_notice = mk(&d, "div", "sheet-values-notice", "");
        let _ = values_notice.append_child(&b_cache);
        let _ = values_notice.append_child(&b_incomp);
        let _ = values_notice.append_child(&b_stale);
        // Reads the notice out once, on opening or after the edit that brings it up. What is
        // in the notice itself is there before it is seen, so nobody would hear it.
        let stale_live = mk(&d, "div", "visually-hidden", "sheetStaleLive");
        attr(&stale_live, "aria-live", "polite");
        let _ = ws.append_child(&stale_live);
        let (b_prot, s_prot) = mk_simple_banner("pdf-banner", "sheetProtectedBanner", "status");
        let (b_trunc, s_trunc) = mk_simple_banner(
            "pdf-banner pdf-banner-error",
            "sheetTruncatedBanner",
            "status",
        );
        let (b_ext, s_ext) = mk_simple_banner("pdf-banner", "sheetExternalRefsBanner", "status");
        let (b_conf, s_conf) = mk_simple_banner(
            "pdf-banner pdf-banner-error",
            "sheetConflictBanner",
            "alert",
        );

        let (b_draft, s_draft) =
            mk_simple_banner("pdf-banner", "sheetDraftCandidateBanner", "status");
        let b_refused = mk(
            &d,
            "div",
            "pdf-banner pdf-banner-error",
            "sheetRefusedBanner",
        );
        attr(&b_refused, "role", "alert");
        let refused_span = mk(&d, "span", "", "");
        let refused_prefix = d.create_text_node("");
        let refused_addr = mk(&d, "bdi", "", "");
        attr(&refused_addr, "dir", "ltr");
        let refused_on = d.create_text_node(" · ");
        let refused_sheet = mk(&d, "bdi", "", "sheetRefusedSheet");
        let refused_sep = d.create_text_node(" · ");
        let refused_text = mk(&d, "bdi", "", "sheetRefusedText");
        let _ = refused_span.append_child(&refused_prefix);
        let _ = refused_span.append_child(&refused_addr);
        let _ = refused_span.append_child(&refused_on);
        let _ = refused_span.append_child(&refused_sheet);
        let _ = refused_span.append_child(&refused_sep);
        let _ = refused_span.append_child(&refused_text);
        let refused_count = mk(&d, "div", "", "sheetRefusedCount");
        let _ = refused_span.append_child(&refused_count);
        let _ = b_refused.append_child(&refused_span);

        let (b_not_saved, s_not_saved) = mk_simple_banner(
            "pdf-banner pdf-banner-error",
            "sheetNotSavedBanner",
            "alert",
        );
        let seen_btn = mk(&d, "button", "btn btn-ghost btn-xs", "sheetDismissNotSaved");
        set_text(&seen_btn, "×");
        let _ = b_not_saved.append_child(&seen_btn);

        let _ = ws.append_child(&banners);

        // --- The question before a save that leaves something out (detached until needed) ---
        let leave_dialog = mk(&d, "div", "confirm-dialog", "sheetLeaveOutDialog");
        attr(&leave_dialog, "role", "alertdialog");
        attr(&leave_dialog, "aria-labelledby", "sheetLeaveOutTitle");
        attr(&leave_dialog, "aria-describedby", "sheetLeaveOutBody");
        let leave_copy = mk(&d, "div", "recovery-copy", "");
        let leave_title = mk(&d, "span", "recovery-title", "sheetLeaveOutTitle");
        let leave_body = mk(&d, "span", "recovery-hint", "sheetLeaveOutBody");
        let _ = leave_copy.append_child(&leave_title);
        let _ = leave_copy.append_child(&leave_body);
        let leave_row = mk(&d, "div", "pdf-dialog-row", "");
        let _ = leave_dialog.append_child(&leave_copy);
        let _ = leave_dialog.append_child(&leave_row);
        // Reads the question out when the focus does not move to it.
        let leave_live = mk(&d, "div", "visually-hidden", "sheetLeaveOutLive");
        attr(&leave_live, "aria-live", "assertive");
        attr(&leave_live, "aria-atomic", "true");
        let _ = ws.append_child(&leave_live);

        // --- CSV confirm dialog (detached until needed) ---
        let csv_dialog = mk(&d, "div", "confirm-dialog", "sheetCsvConfirmDialog");
        attr(&csv_dialog, "role", "alertdialog");
        attr(&csv_dialog, "aria-labelledby", "sheetCsvConfirmTitle");
        let csv_copy = mk(&d, "div", "recovery-copy", "");
        let csv_title = mk(&d, "span", "recovery-title", "sheetCsvConfirmTitle");
        let csv_body = mk(&d, "span", "recovery-hint", "");
        let _ = csv_copy.append_child(&csv_title);
        let _ = csv_copy.append_child(&csv_body);
        let csv_row = mk(&d, "div", "pdf-dialog-row", "");
        let _ = csv_dialog.append_child(&csv_copy);
        let _ = csv_dialog.append_child(&csv_row);

        // --- Accessible grid ---
        let grid_el = mk(&d, "div", "sheet-a11y-grid", "jadawelGrid");
        attr(&grid_el, "role", "grid");
        attr(&grid_el, "tabindex", "0");
        let _ = ws.append_child(&grid_el);

        // --- Inline editor (always in DOM for synchronous focus on first keystroke) ---
        let inline_wrap = mk(
            &d,
            "div",
            "sheet-inline-editor-wrap",
            "sheetInlineEditorWrap",
        );
        let inline_input = mk(&d, "input", "sheet-formula-input", "sheetInlineEditor");
        attr(&inline_input, "type", "text");
        attr(&inline_input, "autocomplete", "off");
        attr(&inline_input, "spellcheck", "false");
        let _ = inline_wrap.append_child(&inline_input);
        let _ = formula_field.append_child(&inline_wrap);

        // --- Tabs row ---
        let tabs_row = mk(&d, "div", "sheet-tabs-row", "sheetTabs");
        attr(&tabs_row, "role", "tablist");
        let live_chip = mk(&d, "span", "pdf-meta-chip", "sheetLiveStatus");
        attr(&live_chip, "role", "status");
        attr(&live_chip, "aria-live", "polite");
        let _ = tabs_row.append_child(&live_chip);
        let _ = ws.append_child(&tabs_row);

        // --- Attach all listeners ---
        let mut reapply_btn_slot = None;
        let mut edit_ref_btn_slot = None;
        let mut dismiss_ref_btn_slot = None;
        let mut leave_buttons = None;
        // Whether the user did something else since they last asked for a save.
        let moved_on = Rc::new(Cell::new(false));
        let mut csv_cancel_slot = None;
        let mut csv_confirm_slot = None;

        listeners.update_value(|bag| {
            table_dialog(
                &d,
                bag,
                &table_btn,
                sheet_grid,
                sheet_formula,
                strings,
                actions,
            );
            let toggle = grid_mode.clone();
            bag.on(&grid_mode, "click", move |_| {
                let show = toggle.get_attribute("aria-pressed").as_deref() != Some("true");
                attr(&toggle, "aria-pressed", if show { "true" } else { "false" });
                focus_by_id("jadawelGrid");
            });
            bag.on(&name_form, "submit", move |ev| {
                ev.prevent_default();
                let raw = sheet_name_input.get_untracked();
                if let Some((row, col)) = parse_a1_jump(&raw) {
                    emit_input(SheetInput::Select {
                        sheet: None,
                        row,
                        col,
                        extend: false,
                    });
                    focus_by_id("jadawelGrid");
                }
            });
            bag.on(&name_input, "input", move |ev| {
                if let Some(el) = ev
                    .target()
                    .and_then(|t| t.dyn_into::<HtmlInputElement>().ok())
                {
                    sheet_name_input.set(el.value());
                }
            });
            bag.on(&name_input, "blur", move |_| {
                let addr = sheet_grid.with_untracked(|g| a1_address(g.active_row, g.active_col));
                sheet_name_input.set(addr);
            });
            bag.on(&zoom_out, "click", move |_| {
                if sheet_grid
                    .try_update(JadawelGridState::zoom_out)
                    .unwrap_or(false)
                {
                    sync_vp();
                }
            });
            bag.on(&zoom_form, "submit", move |ev| {
                ev.prevent_default();
                let raw = sheet_zoom_input.get_untracked();
                if sheet_grid
                    .try_update(|g| g.set_zoom_percent_input(&raw))
                    .unwrap_or(false)
                {
                    focus_by_id("jadawelGrid");
                    sync_vp();
                }
            });
            bag.on(&zoom_input, "input", move |ev| {
                if let Some(el) = ev
                    .target()
                    .and_then(|t| t.dyn_into::<HtmlInputElement>().ok())
                {
                    sheet_zoom_input.set(el.value());
                }
            });
            bag.on(&zoom_in, "click", move |_| {
                if sheet_grid
                    .try_update(JadawelGridState::zoom_in)
                    .unwrap_or(false)
                {
                    sync_vp();
                }
            });
            bag.on(&recalc_btn, "click", move |_| {
                emit_input(SheetInput::Command(SheetKey::new("F9")));
            });
            bag.on(&undo_btn, "click", move |_| {
                emit_input(SheetInput::Command(SheetKey::ctrl("z")));
            });
            bag.on(&redo_btn, "click", move |_| {
                emit_input(SheetInput::Command(SheetKey::ctrl("y")));
            });
            bag.on(&fill_btn, "click", move |_| {
                emit_input(SheetInput::Command(SheetKey::ctrl("d")));
            });
            bag.on(&dismiss, "click", move |_| {
                sheet_grid.update(|grid| grid.cache_banner_dismissed = true);
                focus_by_id("jadawelGrid");
            });
            bag.on(&seen_btn, "click", move |_| {
                sheet_grid.update(JadawelGridState::dismiss_not_saved);
                focus_by_id("jadawelGrid");
            });
            // Before the key or the click does anything: it can be the one that saves.
            if let Some(page) = d.document_element() {
                let moved = moved_on.clone();
                bag.on_capture(&page, "keydown", move |ev| {
                    let counts = ev.dyn_ref::<KeyboardEvent>().is_some_and(|key| {
                        // A key held down since the save is not something new.
                        !key.repeat()
                            && !matches!(
                                key.key().as_str(),
                                "Control" | "Meta" | "Shift" | "Alt" | "AltGraph"
                            )
                    });
                    if counts {
                        moved.set(true);
                    }
                });
                let moved = moved_on.clone();
                bag.on_capture(&page, "pointerdown", move |_| moved.set(true));
            }
            bag.on(&leave_dialog, "keydown", move |ev| {
                if ev
                    .dyn_ref::<KeyboardEvent>()
                    .is_some_and(|key| key.key() == "Escape")
                {
                    ev.prevent_default();
                    sheet_grid.update(JadawelGridState::do_not_save);
                    focus_by_id("jadawelGrid");
                }
            });
            bag.on(&xlsx_btn, "click", move |_| {
                emit_input(SheetInput::Save(LocalFormat::Xlsx));
            });
            bag.on(&csv_btn, "click", move |_| {
                let active = sheet_grid.with_untracked(|g| g.active_sheet);
                sheet_grid.update(|g| g.pending_csv_confirm = Some(active));
            });

            // Formula bar + inline editor shared handlers
            bag.on(&formula_input, "focus", move |_| {
                let effects = sheet_step(sheet_grid, sheet_formula, |g, f| g.focus_formula_bar(f));
                if !effects.is_empty() {
                    show_draft(false);
                }
                run_fx(effects);
            });
            for field in [&formula_input, &inline_input] {
                bag.on(field, "compositionstart", move |_| {
                    sheet_formula.update(FormulaBarState::on_composition_start);
                });
                bag.on(field, "compositionend", move |ev| {
                    let val = ev
                        .target()
                        .and_then(|t| t.dyn_into::<HtmlInputElement>().ok())
                        .map(|el| el.value())
                        .unwrap_or_default();
                    sheet_formula.update(|f| f.on_composition_end(val));
                    settle();
                });
                bag.on(field, "input", move |ev| {
                    let val = ev
                        .target()
                        .and_then(|t| t.dyn_into::<HtmlInputElement>().ok())
                        .map(|el| el.value())
                        .unwrap_or_default();
                    sheet_formula.update(|f| f.on_input(val));
                });
                bag.on(field, "paste", move |ev| {
                    if let Ok(cev) = ev.dyn_into::<ClipboardEvent>() {
                        actions.field_paste.with_value(|f| f(cev));
                    }
                });
                bag.on(field, "keydown", move |ev| {
                    if let Ok(kev) = ev.dyn_into::<KeyboardEvent>() {
                        actions.editor_key.with_value(|f| f(kev));
                    }
                });
            }

            // Banner & dialog buttons
            let reapply_btn = mk_btn(
                &d,
                bag,
                "btn btn-secondary btn-xs",
                "sheetReapplyDraft",
                move || {
                    sheet_formula.update(|f| {
                        let _ = f.restore_conflict_candidate();
                    });
                },
            );
            let _ = b_draft.append_child(&reapply_btn);
            reapply_btn_slot = Some(reapply_btn);

            let edit_ref_btn = mk_btn(
                &d,
                bag,
                "btn btn-secondary btn-xs",
                "sheetEditRefused",
                move || {
                    let effects = sheet_step(sheet_grid, sheet_formula, |g, f| {
                        g.edit_refused(f, local_civil_date())
                    });
                    run_fx(effects);
                },
            );
            let dismiss_ref_btn = mk_btn(
                &d,
                bag,
                "btn btn-secondary btn-xs",
                "sheetDismissRefused",
                move || sheet_grid.update(JadawelGridState::dismiss_refused),
            );
            let _ = b_refused.append_child(&edit_ref_btn);
            let _ = b_refused.append_child(&dismiss_ref_btn);
            edit_ref_btn_slot = Some(edit_ref_btn);
            dismiss_ref_btn_slot = Some(dismiss_ref_btn);

            let leave_cancel = mk_btn(
                &d,
                bag,
                "btn btn-secondary btn-xs",
                "sheetLeaveOutCancel",
                move || {
                    sheet_grid.update(JadawelGridState::do_not_save);
                    focus_by_id("jadawelGrid");
                },
            );
            let leave_confirm = mk_btn(
                &d,
                bag,
                "btn btn-primary btn-xs",
                "sheetLeaveOutConfirm",
                move || {
                    focus_by_id("jadawelGrid");
                    let effects = sheet_step(sheet_grid, sheet_formula, |g, f| {
                        g.agree_to_leave_out(f, local_civil_date())
                    });
                    run_fx(effects);
                    // If the worker has stopped by now, the save is taken back and that is said.
                    settle();
                },
            );
            let _ = leave_row.append_child(&leave_cancel);
            let _ = leave_row.append_child(&leave_confirm);
            leave_buttons = Some((leave_cancel, leave_confirm));

            let csv_cancel = mk_btn(
                &d,
                bag,
                "btn btn-secondary btn-xs",
                "sheetCsvCancelBtn",
                move || sheet_grid.update(|g| g.pending_csv_confirm = None),
            );
            let csv_confirm = mk_btn(
                &d,
                bag,
                "btn btn-primary btn-xs",
                "sheetCsvConfirmBtn",
                move || {
                    let target = sheet_grid.with_untracked(|g| g.pending_csv_confirm);
                    sheet_grid.update(|g| g.pending_csv_confirm = None);
                    if let Some(sheet) = target {
                        emit_input(SheetInput::ExportCsv(sheet));
                    }
                },
            );
            let _ = csv_row.append_child(&csv_cancel);
            let _ = csv_row.append_child(&csv_confirm);
            csv_cancel_slot = Some(csv_cancel);
            csv_confirm_slot = Some(csv_confirm);

            // The browser may also dispatch copy/cut for a handled shortcut.
            // Only one gesture can own the outstanding clipboard write.
            let copy = move |cut| {
                if let Some(input) = actions.clipboard.begin(cut) {
                    emit_input(input);
                }
            };
            for (name, cut) in [("copy", false), ("cut", true)] {
                bag.on(&grid_el, name, move |ev| {
                    if !sheet_formula.with_untracked(|f| f.editing || f.composing) {
                        ev.prevent_default();
                        copy(cut);
                    }
                });
            }
            // Grid keyboard, paste, and delegated cell click/dblclick
            bag.on(&grid_el, "keydown", move |ev| {
                let Ok(kev) = ev.dyn_into::<KeyboardEvent>() else {
                    return;
                };
                let mut key = sheet_key(&kev);
                // Only grid commands use the physical key on non-Latin layouts.
                // The native editor, IME and AltGr keep the key the browser gave them.
                if key.ctrl && key.composing {
                    return;
                }
                if key.ctrl && !key.alt {
                    let code = kev.code();
                    let shortcut = crate::commands::shortcut_key(&key.key, &code);
                    if !key.shift
                        && matches!(shortcut, "c" | "C" | "x" | "X")
                        && !sheet_formula.with_untracked(|f| f.editing || f.composing)
                    {
                        kev.prevent_default();
                        if !kev.repeat() {
                            copy(shortcut.eq_ignore_ascii_case("x"));
                        }
                        return;
                    }
                    if matches!(shortcut, "Z" | "Y" | "D" | "R") {
                        key.key = shortcut.to_owned();
                    }
                }
                // Accessible keyboard exit from the grid when not editing a cell:
                // Escape and F6 move focus forward to the active worksheet tab (or toolbar);
                // Shift+F6 moves focus backward to the toolbar Name Box.
                let editing = sheet_formula.with_untracked(|f| f.editing);
                if !editing
                    && !key.composing
                    && !key.ctrl
                    && !key.alt
                    && matches!(key.key.as_str(), "Escape" | "F6")
                {
                    kev.prevent_default();
                    sheet_grid.update(|g| g.end_mode = false);
                    if (key.key == "F6" && key.shift) || !focus_active_sheet_tab() {
                        focus_by_id("sheetNameBox");
                    }
                    return;
                }
                let typing = key.types_text();
                if emit_input(SheetInput::Key(key)) && !typing {
                    kev.prevent_default();
                }
            });
            bag.on(&grid_el, "paste", move |ev| {
                let Ok(cev) = ev.dyn_into::<ClipboardEvent>() else {
                    return;
                };
                let pasted = cev
                    .clipboard_data()
                    .and_then(|dt| dt.get_data("text/plain").ok())
                    .unwrap_or_default();
                if pasted.is_empty() {
                    return;
                }
                cev.prevent_default();
                if let Some(effects) = actions.clipboard.paste(&pasted) {
                    run_fx(effects);
                    return;
                }
                if is_cell_block(&pasted) {
                    emit_input(SheetInput::Paste(pasted));
                    return;
                }
                let effects = sheet_step(sheet_grid, sheet_formula, |g, f| {
                    let out = g.start_typing(f);
                    if !out.is_empty() {
                        let _ = f.apply_paste(&pasted, None, None);
                    }
                    out
                });
                run_fx(effects);
            });
            // A cell is selected when the button goes down, as in Excel. A view from the
            // worker can replace the cell elements while the button is held, and then the
            // browser sends no click to any cell: waiting for the click would leave the
            // old cell active and put the next typed text there.
            let pressed = Rc::new(Cell::new(false));
            let press = pressed.clone();
            bag.on(&grid_el, "mousedown", move |ev| {
                press.set(false);
                let Ok(mev) = ev.dyn_into::<MouseEvent>() else {
                    return;
                };
                // An open input method ends its text when the press moves the focus. That
                // has to come first, so the click does the selecting then.
                if mev.button() != 0
                    || sheet_formula.with_untracked(FormulaBarState::is_unfinishable)
                {
                    return;
                }
                if let Some(input) = cell_select(&mev) {
                    press.set(true);
                    emit_input(input);
                }
            });
            bag.on(&grid_el, "click", move |ev| {
                let Ok(mev) = ev.dyn_into::<MouseEvent>() else {
                    return;
                };
                // The press selected already. Assistive technology clicks without a press,
                // and such a click has no click count.
                if pressed.take() && mev.detail() > 0 {
                    return;
                }
                if let Some(input) = cell_select(&mev) {
                    emit_input(input);
                }
            });
            bag.on(&grid_el, "dblclick", move |ev| {
                let cell = ev
                    .target()
                    .and_then(|t| t.dyn_into::<Element>().ok())
                    .and_then(|el| el.closest(".sheet-a11y-cell").ok().flatten());
                if cell.is_some() {
                    let effects =
                        sheet_step(sheet_grid, sheet_formula, |g, f| g.edit_contents(f, true));
                    run_fx(effects);
                }
            });

            // Delegated sheet tab clicks and WAI-ARIA tablist keyboard navigation
            bag.on(&tabs_row, "click", move |ev| {
                let tab = ev
                    .target()
                    .and_then(|t| t.dyn_into::<Element>().ok())
                    .and_then(|el| el.closest(".sheet-tab").ok().flatten());
                if let Some(id) = tab
                    .and_then(|el| el.get_attribute("data-sheet-tab"))
                    .and_then(|v| v.parse::<u32>().ok())
                {
                    emit_input(SheetInput::Sheet(SheetId(id)));
                }
            });
            let tabs_for_keys = tabs_row.clone();
            bag.on(&tabs_row, "keydown", move |ev| {
                let Ok(kev) = ev.dyn_into::<KeyboardEvent>() else {
                    return;
                };
                if kev.ctrl_key() || kev.meta_key() || kev.alt_key() || kev.is_composing() {
                    return;
                }
                let Some(current) = kev
                    .target()
                    .and_then(|t| t.dyn_into::<Element>().ok())
                    .and_then(|el| el.closest(".sheet-tab").ok().flatten())
                else {
                    return;
                };
                let Ok(list) = tabs_for_keys.query_selector_all(".sheet-tab") else {
                    return;
                };
                let len = list.length();
                if len == 0 {
                    return;
                }
                let mut tabs = Vec::with_capacity(len as usize);
                let mut cur_idx = None;
                for i in 0..len {
                    if let Some(el) = list.get(i).and_then(|n| n.dyn_into::<Element>().ok()) {
                        if el == current {
                            cur_idx = Some(tabs.len());
                        }
                        tabs.push(el);
                    }
                }
                let Some(idx) = cur_idx else {
                    return;
                };
                let rtl = locale.get_untracked() == Locale::Ar;
                let target_idx = match kev.key().as_str() {
                    "ArrowRight" => Some(if rtl {
                        (idx + tabs.len() - 1) % tabs.len()
                    } else {
                        (idx + 1) % tabs.len()
                    }),
                    "ArrowLeft" => Some(if rtl {
                        (idx + 1) % tabs.len()
                    } else {
                        (idx + tabs.len() - 1) % tabs.len()
                    }),
                    "Home" => Some(0),
                    "End" => Some(tabs.len() - 1),
                    "Enter" | " " => {
                        kev.prevent_default();
                        if let Some(id) = current
                            .get_attribute("data-sheet-tab")
                            .and_then(|v| v.parse::<u32>().ok())
                        {
                            emit_input(SheetInput::Sheet(SheetId(id)));
                        }
                        focus_by_id("jadawelGrid");
                        return;
                    }
                    "Escape" => {
                        kev.prevent_default();
                        focus_by_id("jadawelGrid");
                        return;
                    }
                    _ => None,
                };
                if let Some(next_idx) = target_idx {
                    kev.prevent_default();
                    let next = &tabs[next_idx];
                    for (i, tab) in tabs.iter().enumerate() {
                        attr(tab, "tabindex", if i == next_idx { "0" } else { "-1" });
                    }
                    if let Some(html) = next.dyn_ref::<HtmlElement>() {
                        let _ = html.focus();
                    }
                    if let Some(id) = next
                        .get_attribute("data-sheet-tab")
                        .and_then(|v| v.parse::<u32>().ok())
                    {
                        emit_input(SheetInput::Sheet(SheetId(id)));
                    }
                }
            });
        });

        let reapply_btn = reapply_btn_slot.expect("reapply button");
        let edit_ref_btn = edit_ref_btn_slot.expect("edit refused button");
        let dismiss_ref_btn = dismiss_ref_btn_slot.expect("dismiss refused button");
        let (leave_cancel, leave_confirm) = leave_buttons.expect("leave out buttons");
        let csv_cancel = csv_cancel_slot.expect("csv cancel button");
        let csv_confirm = csv_confirm_slot.expect("csv confirm button");

        // --- Reactive Effect 1: localized copy ---
        {
            let ws = ws.clone();
            let toolbar = toolbar.clone();
            let name_input = name_input.clone();
            let zoom_out = zoom_out.clone();
            let zoom_input = zoom_input.clone();
            let zoom_in = zoom_in.clone();
            let recalc_btn = recalc_btn.clone();
            let undo_btn = undo_btn.clone();
            let redo_btn = redo_btn.clone();
            let fill_btn = fill_btn.clone();
            let xlsx_btn = xlsx_btn.clone();
            let csv_btn = csv_btn.clone();
            let formula_input = formula_input.clone();
            let grid_el = grid_el.clone();
            let inline_input = inline_input.clone();
            let tabs_row = tabs_row.clone();
            Effect::new(move |_| {
                strings.with(|s| {
                    attr(&ws, "aria-label", &s.sheet_workspace_label);
                    attr(&toolbar, "aria-label", &s.sheet_toolbar_label);
                    set_text(
                        &grid_mode,
                        if locale.get() == Locale::Ar {
                            "عرض الجدول"
                        } else {
                            "Table view"
                        },
                    );
                    attr(&name_input, "aria-label", &s.sheet_name_box_label);
                    crate::scene_views::dress(&zoom_out, crate::icons::ZOOM_OUT, &s.pdf_zoom_out);
                    attr(&zoom_input, "aria-label", &s.sheet_zoom_label);
                    crate::scene_views::dress(&zoom_in, crate::icons::ZOOM_IN, &s.pdf_zoom_in);
                    crate::scene_views::dress(&recalc_btn, crate::icons::ROTATE, &s.sheet_recalc);
                    crate::scene_views::dress(&undo_btn, crate::icons::UNDO, &s.pdf_undo);
                    crate::scene_views::dress(&redo_btn, crate::icons::REDO, &s.pdf_redo);
                    crate::scene_views::dress(
                        &fill_btn,
                        crate::icons::ARROW_DOWN,
                        &s.sheet_fill_down,
                    );
                    crate::scene_views::dress(&xlsx_btn, crate::icons::SAVE, &s.sheet_export_xlsx);
                    crate::scene_views::dress(
                        &csv_btn,
                        crate::icons::DOWNLOAD,
                        &s.sheet_export_csv,
                    );
                    attr(&formula_input, "aria-label", &s.sheet_formula_bar_label);
                    attr(&formula_input, "placeholder", &s.sheet_formula_placeholder);
                    let dismiss_label = if locale.get() == Locale::Ar {
                        "إخفاء التنبيه"
                    } else {
                        "Dismiss notice"
                    };
                    attr(&dismiss, "aria-label", dismiss_label);
                    set_text(&s_cache, &s.sheet_cache_only_banner);
                    set_text(&s_incomp, &s.sheet_incomplete_banner);
                    set_text(&s_stale, &s.sheet_stale_banner);
                    set_text(&s_prot, &s.sheet_protected_banner);
                    set_text(&s_trunc, &s.sheet_truncated_banner);
                    set_text(&s_ext, &s.sheet_external_refs_banner);
                    set_text(&s_conf, &s.sheet_conflict_banner);
                    set_text(&s_draft, &s.sheet_draft_candidate);
                    set_text(&reapply_btn, &s.sheet_reapply_draft);
                    set_text(&edit_ref_btn, &s.sheet_edit_refused);
                    set_text(&dismiss_ref_btn, &s.sheet_dismiss_refused);
                    attr(&seen_btn, "aria-label", dismiss_label);
                    set_text(&leave_cancel, &s.pdf_password_cancel);
                    set_text(&leave_confirm, &s.sheet_leave_out_btn);
                    set_text(&csv_title, &s.sheet_csv_confirm_title);
                    set_text(&csv_body, &s.sheet_csv_confirm_body);
                    set_text(&csv_cancel, &s.pdf_password_cancel);
                    set_text(&csv_confirm, &s.sheet_csv_confirm_btn);
                    attr(&grid_el, "aria-label", &s.sheet_grid_label);
                    attr(&inline_input, "aria-label", &s.sheet_inline_editor_label);
                    attr(&tabs_row, "aria-label", &s.sheet_tabs_label);
                });
            });
        }

        // --- Reactive Effect 2: Name Box, Zoom Box & live status text ---
        {
            let name_input = name_input.clone();
            Effect::new(move |_| {
                let v = sheet_name_input.get();
                set_input_value(&name_input, &v);
            });
        }
        {
            let zoom_input = zoom_input.clone();
            Effect::new(move |_| {
                let v = sheet_zoom_input.get();
                set_input_value(&zoom_input, &v);
            });
        }
        {
            let live_chip = live_chip.clone();
            Effect::new(move |_| {
                let v = sheet_live.get();
                set_text(&live_chip, &v);
            });
        }

        // --- Reactive Effect 3: Formula bar & inline editor state ---
        {
            let formula_input = formula_input.clone();
            let inline_wrap = inline_wrap.clone();
            let inline_input = inline_input.clone();
            let banners = banners.clone();
            let b_draft = b_draft.clone();
            Effect::new(move |_| {
                let rtl = sheet_grid.with(JadawelGridState::is_rtl);
                let (dir, is_formula, draft, inline_open, composing, has_candidate) = sheet_formula
                    .with(|f| {
                        (
                            f.input_dir(rtl),
                            f.is_formula(),
                            f.draft.clone(),
                            f.inline_open,
                            f.composing,
                            f.conflict_candidate.is_some(),
                        )
                    });
                attr(&formula_input, "dir", dir);
                attr(
                    &formula_input,
                    "data-formula-mode",
                    if is_formula { "true" } else { "false" },
                );
                let _ = inline_wrap
                    .class_list()
                    .toggle_with_force("open", inline_open);
                attr(&inline_input, "dir", dir);
                if !composing {
                    set_input_value(&formula_input, &draft);
                    set_input_value(&inline_input, &draft);
                }
                sync_attached(&banners, &b_draft, has_candidate);
            });
        }

        // --- Reactive Effect 4: Grid state attributes, buttons, banners, CSV dialog, a11y grid, tabs ---
        {
            type CellKey = (u32, u32, Option<u32>, Option<u32>);
            type RowSig = (u32, Vec<CellKey>);
            let mounted_grid =
                StoredValue::new_local((Vec::<RowSig>::new(), Vec::<Element>::new()));
            let mounted_tabs = StoredValue::new_local(Vec::<(SheetId, String, Element)>::new());
            let ws = ws.clone();
            let grid_el = grid_el.clone();
            let tabs_row = tabs_row.clone();
            let live_chip = live_chip.clone();
            // The saves and questions seen so far, and the question as it was read out.
            let (saves, questions) = (Cell::new(0), Cell::new(0));
            let told = RefCell::new(String::new());
            Effect::new(move |_| {
                let loc = locale.get();
                let Some(d) = doc() else {
                    return;
                };
                sheet_grid.with(|g| {
                    let rtl = g.is_rtl();
                    let editable = g.is_editable();
                    let protected = g.is_protected();
                    let truncated = g.is_truncated();
                    let (ar, ac) = g.confirmed_active_coords();
                    let zoom = g.zoom_percent();
                    let cache_only = g.patch.as_ref().is_some_and(|p| p.recalc.cache_only);
                    let incomplete = g.patch.as_ref().is_some_and(|p| p.recalc.incomplete);
                    let stale = g.patch.as_ref().is_some_and(|p| p.recalc.stale);
                    let active_state = g
                        .patch
                        .as_ref()
                        .map_or(CellValueState::Literal, |p| p.active_state);
                    let cells_projected = g.patch.as_ref().map_or(0, |p| p.cells.len());
                    let can_undo = g.patch.as_ref().is_some_and(|p| p.can_undo);
                    let can_redo = g.patch.as_ref().is_some_and(|p| p.can_redo);
                    let (r0, _, r1, _) = g.selection_bounds();
                    let has_ext = g.summary.as_ref().is_some_and(|s| s.has_external_refs);

                    attr(&ws, "data-sheet-rtl", if rtl { "true" } else { "false" });
                    attr(
                        &ws,
                        "data-sheet-editable",
                        if editable { "true" } else { "false" },
                    );
                    attr(
                        &ws,
                        "data-sheet-protected",
                        if protected { "true" } else { "false" },
                    );
                    attr(
                        &ws,
                        "data-sheet-truncated",
                        if truncated { "true" } else { "false" },
                    );
                    attr(&ws, "data-sheet-active", &a1_address(ar, ac));
                    attr(&ws, "data-sheet-zoom", &zoom.to_string());
                    attr(
                        &ws,
                        "data-sheet-cache-only",
                        if cache_only { "true" } else { "false" },
                    );
                    attr(
                        &ws,
                        "data-sheet-incomplete",
                        if incomplete { "true" } else { "false" },
                    );
                    attr(
                        &ws,
                        "data-sheet-stale",
                        if stale { "true" } else { "false" },
                    );
                    attr(&ws, "data-sheet-active-state", active_state.as_str());
                    attr(
                        &ws,
                        "data-sheet-conflict",
                        if g.recovery_conflict { "true" } else { "false" },
                    );
                    attr(
                        &ws,
                        "data-sheet-settled",
                        if g.is_settled() { "true" } else { "false" },
                    );
                    attr(
                        &ws,
                        "data-sheet-cells-projected",
                        &cells_projected.to_string(),
                    );

                    let csv = g
                        .summary
                        .as_ref()
                        .is_some_and(|s| s.source_format == LocalFormat::Csv);
                    set_flag(&xlsx_btn, "hidden", !csv);
                    set_flag(&csv_btn, "hidden", csv);
                    set_flag(&recalc_btn, "disabled", !editable);
                    set_flag(&undo_btn, "disabled", !editable || !can_undo);
                    set_flag(&redo_btn, "disabled", !editable || !can_redo);
                    set_flag(&fill_btn, "disabled", !editable || (r1 <= r0 && r0 == 0));
                    set_flag(
                        &table_btn,
                        "disabled",
                        !editable || truncated || g.recovery_conflict,
                    );
                    set_flag(&formula_input, "readonly", !editable);
                    set_text(&state_badge, cell_state_label(loc, active_state));
                    attr(&state_badge, "data-cell-state", active_state.as_str());
                    let active_reason = g.patch.as_ref().and_then(|p| {
                        let sheets = g.summary.as_ref().map_or(&[][..], |s| s.sheets.as_slice());
                        let why = p.active_stale.as_ref()?;
                        Some(stale_reason_text(loc, why, p.sheet, sheets))
                    });
                    set_or_remove(&state_badge, "title", active_reason.as_deref());
                    // What is read out with a cell whose value may be out of date.
                    let describe = |el: &Element, state: CellValueState, active: bool| {
                        let label = cell_state_label(loc, state);
                        let text = match &active_reason {
                            _ if state != CellValueState::Stale => None,
                            Some(reason) if active => Some(format!("{label}. {reason}")),
                            _ => Some(label.to_owned()),
                        };
                        set_or_remove(el, "aria-description", text.as_deref());
                    };

                    // The first edit ends this notice. Its room stays for a while.
                    let has_room = cache_only && !g.cache_banner_dismissed || g.keeps_notice_room();
                    set_flag(&b_cache, "hidden", !has_room);
                    let _ = b_cache
                        .class_list()
                        .toggle_with_force("past", !cache_only || incomplete || stale);
                    let _ = b_incomp
                        .class_list()
                        .toggle_with_force("past", !incomplete || stale);
                    let _ = b_stale.class_list().toggle_with_force("past", !stale);
                    if stale {
                        strings.with(|s| set_text(&stale_live, &s.sheet_stale_banner));
                    } else {
                        set_text(&stale_live, "");
                    }
                    // Always the first of the notices.
                    if !(has_room || incomplete || stale) {
                        values_notice.remove();
                    } else if values_notice.parent_element().is_none() {
                        let _ =
                            banners.insert_before(&values_notice, banners.first_child().as_ref());
                    }
                    sync_attached(&banners, &b_prot, protected);
                    sync_attached(&banners, &b_trunc, truncated);
                    sync_attached(&banners, &b_ext, has_ext);
                    sync_attached(&banners, &b_conf, g.recovery_conflict);

                    if let Some((at, raw)) = g.refused_entry() {
                        set_text(&refused_addr, &a1_address(at.row.0, at.col.0));
                        set_text(&refused_text, raw);
                        let sheet = g
                            .summary
                            .as_ref()
                            .and_then(|s| s.sheets.iter().find(|tab| tab.id == at.sheet))
                            .map_or("", |tab| tab.name.as_str());
                        set_text(&refused_sheet, sheet);
                        let count = g.refused_count();
                        strings.with(|s| {
                            let why = match g.refused_why() {
                                Some(RefusedWhy::CellHoldsSomething) => &s.sheet_refused_cell_holds,
                                _ => &s.sheet_refused_entry,
                            };
                            let prefix = format!("{why} ");
                            if refused_prefix.text_content().as_deref() != Some(prefix.as_str()) {
                                refused_prefix.set_text_content(Some(&prefix));
                            }
                            let several = if count > 1 {
                                s.sheet_refused_count
                                    .replace("{n}", &format_localized_count(loc, count))
                            } else {
                                String::new()
                            };
                            set_text(&refused_count, &several);
                        });
                        sync_attached(&banners, &b_refused, true);
                    } else {
                        sync_attached(&banners, &b_refused, false);
                    }

                    let sheets = g.summary.as_ref().map_or(&[][..], |s| s.sheets.as_slice());
                    let not_saved = g.not_saved();
                    if let Some(missed) = not_saved {
                        strings.with(|s| {
                            let text = sheet_not_saved(s, missed.entry, missed.discarded, sheets);
                            set_text(&s_not_saved, &text);
                        });
                    }
                    sync_attached(&banners, &b_not_saved, not_saved.is_some());

                    let left_out = g.asks_to_leave_out();
                    let stale_file = g.asks_about_stale();
                    let asks = !left_out.is_empty() || stale_file.is_some();
                    if g.saves_asked() != saves.replace(g.saves_asked()) {
                        moved_on.set(false);
                    }
                    let asked = g.questions_asked() != questions.replace(g.questions_asked());
                    sync_before(&ws, &leave_dialog, &grid_el, asks);
                    // The question, and how to get to it for whoever is somewhere else.
                    let (question, from_afar) = if asks {
                        strings.with(|s| {
                            let mut body = Vec::new();
                            let mut title = &s.sheet_stale_title;
                            if !left_out.is_empty() {
                                title = &s.sheet_leave_out_title;
                                body.push(sheet_leave_out(s, loc, &left_out, sheets));
                            }
                            if let Some(format) = stale_file {
                                body.push(sheet_stale_save(s, format));
                            }
                            // One under the other: the first is a list of cells.
                            let body = body.join("\n");
                            set_text(&leave_title, title);
                            set_text(&leave_body, &body);
                            let question = format!("{title} {body}");
                            let keys = if is_mac() { "Cmd+S" } else { "Ctrl+S" };
                            let how = s.sheet_leave_out_how.replace("{keys}", keys);
                            let from_afar = format!("{question}. {how}");
                            (question, from_afar)
                        })
                    } else {
                        (String::new(), String::new())
                    };
                    let is_news = question != *told.borrow();
                    told.replace(question.clone());
                    if asks && asked {
                        // Empty first: the same text again would not be read out.
                        set_text(&leave_live, "");
                        let (dialog, live) = (leave_dialog.clone(), leave_live.clone());
                        let moved_on = moved_on.clone();
                        // Not from in here, where the sheet's state is being read.
                        set_timeout(
                            move || {
                                if dialog.parent_element().is_none() {
                                    return;
                                }
                                // Whoever went on with something else stays there. Saving
                                // again brings them to the question.
                                if has_focus(&dialog) {
                                    set_text(&live, &question);
                                } else if moved_on.get()
                                    || sheet_formula.with_untracked(|f| f.editing)
                                {
                                    set_text(&live, &from_afar);
                                } else {
                                    focus_by_id("sheetLeaveOutCancel");
                                }
                            },
                            std::time::Duration::ZERO,
                        );
                    } else if is_news {
                        // Another entry was not made while the question is open, or it ended.
                        let is_there = has_focus(&leave_dialog);
                        set_text(&leave_live, if is_there { &question } else { &from_afar });
                    }
                    sync_before(&ws, &csv_dialog, &grid_el, g.pending_csv_confirm.is_some());

                    attr(&grid_el, "dir", if rtl { "rtl" } else { "ltr" });
                    attr(&grid_el, "aria-rowcount", &g.max_rows().to_string());
                    attr(&grid_el, "aria-colcount", &g.max_cols().to_string());
                    attr(
                        &grid_el,
                        "aria-activedescendant",
                        &cell_dom_id(g.active_row, g.active_col),
                    );

                    // Update bounded accessible grid rows/cells in place when the
                    // row/col geometry is unchanged so in-flight clicks are never dropped.
                    if let Some(patch) = g.patch.as_ref() {
                        let rows =
                            project_accessible_rows_with_selection(patch, g.selection_bounds());
                        let sig: Vec<RowSig> = rows
                            .iter()
                            .map(|row| {
                                (
                                    row.aria_rowindex,
                                    row.cells
                                        .iter()
                                        .map(|c| {
                                            (
                                                c.row_index,
                                                c.col_index,
                                                c.aria_rowspan,
                                                c.aria_colspan,
                                            )
                                        })
                                        .collect(),
                                )
                            })
                            .collect();
                        let same_layout = mounted_grid.with_value(|(prev, _)| *prev == sig);
                        if same_layout {
                            mounted_grid.with_value(|(_, els)| {
                                let mut idx = 0usize;
                                for row in &rows {
                                    for cell in &row.cells {
                                        if let Some(cell_el) = els.get(idx) {
                                            let cls = match (cell.active, cell.selected) {
                                                (true, true) => "sheet-a11y-cell active selected",
                                                (true, false) => "sheet-a11y-cell active",
                                                (false, true) => "sheet-a11y-cell selected",
                                                (false, false) => "sheet-a11y-cell",
                                            };
                                            if cell_el.class_name() != cls {
                                                cell_el.set_class_name(cls);
                                            }
                                            attr(
                                                cell_el,
                                                "dir",
                                                if cell.rtl { "rtl" } else { "ltr" },
                                            );
                                            attr(
                                                cell_el,
                                                "aria-selected",
                                                if cell.selected { "true" } else { "false" },
                                            );
                                            attr(cell_el, "data-cell-state", cell.state.as_str());
                                            describe(cell_el, cell.state, cell.active);
                                            set_text(cell_el, &cell.display);
                                        }
                                        idx += 1;
                                    }
                                }
                            });
                        } else {
                            grid_el.set_inner_html("");
                            let mut els = Vec::new();
                            for row in rows {
                                let row_el = mk(&d, "div", "sheet-a11y-row", "");
                                attr(&row_el, "role", "row");
                                attr(&row_el, "aria-rowindex", &row.aria_rowindex.to_string());
                                for cell in row.cells {
                                    let cls = match (cell.active, cell.selected) {
                                        (true, true) => "sheet-a11y-cell active selected",
                                        (true, false) => "sheet-a11y-cell active",
                                        (false, true) => "sheet-a11y-cell selected",
                                        (false, false) => "sheet-a11y-cell",
                                    };
                                    let cell_el = mk(&d, "div", cls, &cell.dom_id);
                                    attr(&cell_el, "role", "gridcell");
                                    attr(&cell_el, "dir", if cell.rtl { "rtl" } else { "ltr" });
                                    attr(
                                        &cell_el,
                                        "aria-colindex",
                                        &cell.aria_colindex.to_string(),
                                    );
                                    if let Some(rs) = cell.aria_rowspan {
                                        attr(&cell_el, "aria-rowspan", &rs.to_string());
                                    }
                                    if let Some(cs) = cell.aria_colspan {
                                        attr(&cell_el, "aria-colspan", &cs.to_string());
                                    }
                                    attr(
                                        &cell_el,
                                        "aria-selected",
                                        if cell.selected { "true" } else { "false" },
                                    );
                                    attr(&cell_el, "data-cell-addr", &cell.address);
                                    attr(&cell_el, "data-cell-state", cell.state.as_str());
                                    describe(&cell_el, cell.state, cell.active);
                                    attr(&cell_el, "data-row", &cell.row_index.to_string());
                                    attr(&cell_el, "data-col", &cell.col_index.to_string());
                                    cell_el.set_text_content(Some(&cell.display));
                                    let _ = row_el.append_child(&cell_el);
                                    els.push(cell_el);
                                }
                                let _ = grid_el.append_child(&row_el);
                            }
                            mounted_grid.set_value((sig, els));
                        }
                    } else if mounted_grid.with_value(|(prev, _)| !prev.is_empty()) {
                        grid_el.set_inner_html("");
                        mounted_grid.set_value((Vec::new(), Vec::new()));
                    }

                    // Update sheet tabs in place when the tab list is unchanged so clicks
                    // on a tab are never dropped mid-click.
                    let sheets = g.summary.as_ref().map_or(&[][..], |s| s.sheets.as_slice());
                    let same_tabs = mounted_tabs.with_value(|prev| {
                        prev.len() == sheets.len()
                            && prev
                                .iter()
                                .zip(sheets)
                                .all(|((id, name, _), tab)| *id == tab.id && *name == tab.name)
                    });
                    if same_tabs {
                        mounted_tabs.with_value(|prev| {
                            for (id, _, btn) in prev {
                                let is_active = *id == g.active_sheet;
                                let cls = if is_active {
                                    "btn btn-secondary btn-xs sheet-tab active"
                                } else {
                                    "btn btn-secondary btn-xs sheet-tab"
                                };
                                if btn.class_name() != cls {
                                    btn.set_class_name(cls);
                                }
                                attr(
                                    btn,
                                    "aria-selected",
                                    if is_active { "true" } else { "false" },
                                );
                                attr(btn, "tabindex", if is_active { "0" } else { "-1" });
                            }
                        });
                    } else {
                        while let Some(first) = tabs_row.first_element_child() {
                            if first.id() == "sheetLiveStatus" {
                                break;
                            }
                            let _ = tabs_row.remove_child(&first);
                        }
                        let mut next_tabs = Vec::with_capacity(sheets.len());
                        for tab in sheets {
                            let is_active = tab.id == g.active_sheet;
                            let cls = if is_active {
                                "btn btn-secondary btn-xs sheet-tab active"
                            } else {
                                "btn btn-secondary btn-xs sheet-tab"
                            };
                            let btn = mk(&d, "button", cls, "");
                            attr(&btn, "type", "button");
                            attr(&btn, "role", "tab");
                            attr(
                                &btn,
                                "aria-selected",
                                if is_active { "true" } else { "false" },
                            );
                            attr(&btn, "tabindex", if is_active { "0" } else { "-1" });
                            attr(&btn, "data-sheet-tab", &tab.id.0.to_string());
                            let bdi = mk(&d, "bdi", "", "");
                            bdi.set_text_content(Some(&tab.name));
                            let _ = btn.append_child(&bdi);
                            let _ = tabs_row.insert_before(&btn, Some(&live_chip));
                            next_tabs.push((tab.id, tab.name.clone(), btn));
                        }
                        mounted_tabs.set_value(next_tabs);
                    }
                });
            });
        }
    });

    view! {
        <section class="sheet-workspace" id="jadawelWorkspace" node_ref=host_ref></section>
    }
}
