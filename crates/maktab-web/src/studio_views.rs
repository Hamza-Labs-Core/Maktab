//! Draws the side panel from the list of [`Row`]s that [`crate::studio`] makes.
//!
//! Only rows that changed are drawn again, and a field that only has another value keeps its
//! place, so the keyboard stays where it is. One listener on the panel hears every control.

use crate::icons;
use crate::locale::LocaleStrings;
use crate::scene_views::{attr, dress, mk, set_flag, set_text, with_tip};
use crate::studio::{hex_of, title, unturned, Act, Button, Field, Icon, Place, Row, StudioState};
use crate::wathaeq::viewer::WathaeqViewerState;
use leptos::ev;
use leptos::html::Div;
use leptos::prelude::*;
use maktab_protocol::web::WebEngine;
use wasm_bindgen::{JsCast, JsValue};
use web_sys::{
    Document, Element, HtmlElement, HtmlInputElement, HtmlSelectElement, HtmlTextAreaElement,
};

/// What the panel tells the shell: a control and the value it has.
pub type OnAct = StoredValue<Box<dyn Fn(Act, String)>, LocalStorage>;

const CONTROLS: &str = "button, input, select, textarea";

const fn drawing_of(icon: Icon) -> &'static str {
    match icon {
        Icon::Add => icons::ADD,
        Icon::Remove => icons::DELETE,
        Icon::Rename => icons::EDIT,
        Icon::Shown => icons::EYE,
        Icon::Hidden => icons::EYE_OFF,
        Icon::Locked => icons::LOCKED,
        Icon::Unlocked => icons::UNLOCKED,
        // The one before is the same arrow, turned around by its class.
        Icon::Previous | Icon::Next => icons::NEXT,
        Icon::Rows => icons::ROWS,
        Icon::Columns => icons::COLUMNS,
        Icon::Filter => icons::FILTER,
        Icon::Sum => icons::SUM,
    }
}

/// The picture on the button that opens the panel.
pub const fn icon_of(engine: WebEngine) -> &'static str {
    match engine {
        WebEngine::Nosos => icons::LETTERS,
        WebEngine::Jadawel => icons::PIVOT,
        WebEngine::Shara2e7 => icons::LAYOUT,
        WebEngine::Rosoom => icons::QUEUE,
        WebEngine::Wathaeq => icons::FORM,
    }
}

/// A row that is on the page, and what its controls are for.
struct Shown {
    row: Row,
    el: Element,
    acts: Vec<Act>,
}

/// A new part at the end of another one.
#[inline(never)]
fn part(d: &Document, parent: &Element, tag: &str, class: &str, text: &str) -> Element {
    let el = mk(d, tag, class, "");
    if !text.is_empty() {
        // What people write runs in its own direction.
        attr(&el, "dir", "auto");
        set_text(&el, text);
    }
    add(parent, &el);
    el
}

#[inline(never)]
fn add(parent: &Element, child: &Element) {
    let _ = parent.append_child(child);
}

fn yes(on: bool) -> &'static str {
    if on {
        "true"
    } else {
        "false"
    }
}

/// Builds one row. Each control gets its number in the row as `data-act`.
struct Maker<'a> {
    d: &'a Document,
    at: usize,
    acts: Vec<Act>,
}

impl Maker<'_> {
    fn note_act(&mut self, el: &Element, act: Act) {
        el.set_id(&format!("studio-{}-{}", self.at, self.acts.len()));
        attr(el, "data-act", &self.acts.len().to_string());
        self.acts.push(act);
    }

    fn button(&mut self, parent: &Element, button: &Button) {
        let class = match (button.icon, button.main) {
            (Some(Icon::Previous), _) => "icon-btn studio-tool icon-flip",
            (Some(_), _) => "icon-btn studio-tool",
            (None, true) => "studio-btn main",
            (None, false) => "studio-btn",
        };
        let el = mk(self.d, "button", class, "");
        attr(&el, "type", "button");
        self.note_act(&el, button.act);
        set_flag(&el, "disabled", button.off);
        if let Some(on) = button.on {
            attr(&el, "aria-pressed", yes(on));
        }
        if let Some(icon) = button.icon {
            with_tip(self.d, parent, &el);
            dress(&el, drawing_of(icon), &button.label);
        } else {
            set_text(&el, &button.label);
            add(parent, &el);
        }
    }

    /// A control below its name. The name belongs to it, so a press there goes to it too.
    fn labelled(&self, parent: &Element, label: &str, must: bool, control: &Element) {
        let wrap = part(self.d, parent, "label", "studio-field", "");
        let class = if must {
            attr(control, "aria-required", "true");
            "studio-label must"
        } else {
            "studio-label"
        };
        part(self.d, &wrap, "span", class, label);
        add(&wrap, control);
    }

    fn field(&mut self, parent: &Element, field: &Field) {
        let tag = if field.lines { "textarea" } else { "input" };
        let el = mk(self.d, tag, "studio-input", "");
        self.note_act(&el, field.act);
        attr(&el, "autocomplete", "off");
        attr(&el, "spellcheck", "false");
        if field.number {
            attr(&el, "inputmode", "numeric");
        } else {
            // What people type runs in its own direction.
            attr(&el, "dir", "auto");
        }
        set_flag(&el, "disabled", field.off);
        self.labelled(parent, &field.label, field.must, &el);
        let problem = mk(self.d, "span", "studio-problem", "");
        problem.set_id(&format!("{}-problem", el.id()));
        attr(&el, "aria-describedby", &problem.id());
        if let Some(wrap) = el.parent_element() {
            add(&wrap, &problem);
        }
        fill(&el, field);
    }

    fn check(&mut self, parent: &Element, act: Act, label: &str, on: bool, off: bool) {
        let wrap = part(self.d, parent, "label", "studio-check", "");
        let el = part(self.d, &wrap, "input", "", "");
        attr(&el, "type", "checkbox");
        self.note_act(&el, act);
        set_flag(&el, "disabled", off);
        if let Some(input) = el.dyn_ref::<HtmlInputElement>() {
            input.set_checked(on);
        }
        part(self.d, &wrap, "span", "", label);
    }

    fn build(&mut self, row: &Row) -> Element {
        let d = self.d;
        let class = match row {
            Row::Tabs(_) => "studio-row studio-tabs",
            Row::Head(_) => "studio-row studio-role",
            Row::Note { bad: false, .. } => "studio-row studio-note",
            Row::Note { bad: true, .. } => "studio-row studio-note bad",
            Row::Items(_) => "studio-row studio-items",
            Row::Fields(_) => "studio-row studio-pair",
            Row::Swatches(_) => "studio-row studio-swatches",
            Row::Pairs(_) => "studio-row studio-preview",
            Row::Actions(_) => "studio-row studio-actions",
            Row::Field(_) | Row::Pick { .. } | Row::Check { .. } | Row::Color { .. } => {
                "studio-row"
            }
        };
        let tag = match row {
            Row::Head(_) => "h3",
            Row::Items(_) => "ul",
            Row::Pairs(_) => "dl",
            Row::Note { .. } => "p",
            _ => "div",
        };
        let el = mk(d, tag, class, "");
        match row {
            Row::Tabs(buttons) | Row::Actions(buttons) => {
                for button in buttons {
                    self.button(&el, button);
                }
            }
            Row::Head(text) => set_text(&el, text),
            Row::Note { text, .. } => {
                attr(&el, "dir", "auto");
                set_text(&el, text);
            }
            Row::Items(items) => {
                for item in items {
                    let line = part(d, &el, "li", "studio-item", "");
                    let tag = if item.pick.is_some() {
                        "button"
                    } else {
                        "span"
                    };
                    let name = part(d, &line, tag, "studio-pick", &item.label);
                    if let Some(act) = item.pick {
                        attr(&name, "type", "button");
                        attr(&name, "aria-pressed", yes(item.on));
                        self.note_act(&name, act);
                    }
                    if !item.meta.is_empty() {
                        part(d, &line, "span", "studio-meta", &item.meta);
                    }
                    for button in &item.tools {
                        self.button(&line, button);
                    }
                }
            }
            Row::Field(field) => self.field(&el, field),
            Row::Fields(fields) => {
                for field in fields {
                    self.field(&el, field);
                }
            }
            Row::Pick {
                act,
                label,
                options,
                at,
                must,
                off,
            } => {
                let list = mk(d, "select", "studio-input", "");
                self.note_act(&list, *act);
                for (index, name) in options.iter().enumerate() {
                    let name = if name.is_empty() { "\u{2014}" } else { name };
                    let option = part(d, &list, "option", "", name);
                    attr(&option, "value", &index.to_string());
                }
                if let Some(list) = list.dyn_ref::<HtmlSelectElement>() {
                    list.set_selected_index(*at as i32);
                }
                set_flag(&list, "disabled", *off);
                self.labelled(&el, label, *must, &list);
            }
            Row::Check {
                act,
                label,
                on,
                off,
            } => self.check(&el, *act, label, *on, *off),
            Row::Color { act, label, value } => {
                let input = mk(d, "input", "studio-color", "");
                attr(&input, "type", "color");
                attr(&input, "value", &hex_of(*value));
                self.note_act(&input, *act);
                self.labelled(&el, label, false, &input);
            }
            Row::Swatches(swatches) => {
                for (act, name, color, on) in swatches {
                    let button = Button {
                        act: *act,
                        label: name.clone(),
                        icon: Some(Icon::Add),
                        main: false,
                        on: Some(*on),
                        off: false,
                    };
                    self.button(&el, &button);
                    // The colour is its picture.
                    let made = el
                        .last_element_child()
                        .and_then(|w| w.first_element_child());
                    if let Some(made) = made.and_then(|m| m.dyn_into::<HtmlElement>().ok()) {
                        made.set_class_name("studio-swatch");
                        made.set_inner_html("");
                        let _ = made
                            .style()
                            .set_property("background-color", &hex_of(*color));
                    }
                }
            }
            Row::Pairs(pairs) => {
                for (name, value) in pairs {
                    part(d, &el, "dt", "", name);
                    part(d, &el, "dd", "", value);
                }
            }
        }
        el
    }
}

/// Give a field its value and what is wrong with it.
fn fill(el: &Element, field: &Field) {
    if let Some(input) = el.dyn_ref::<HtmlInputElement>() {
        if input.value() != field.value {
            input.set_value(&field.value);
        }
    } else if let Some(area) = el.dyn_ref::<HtmlTextAreaElement>() {
        if area.value() != field.value {
            area.set_value(&field.value);
        }
    }
    attr(el, "aria-invalid", yes(field.problem.is_some()));
    if let Some(problem) = el
        .parent_element()
        .and_then(|wrap| wrap.last_element_child())
    {
        set_text(&problem, field.problem.as_deref().unwrap_or_default());
    }
}

/// Whether the fields of a row differ in no more than their values.
fn same_fields(old: &[Field], new: &[Field]) -> bool {
    old.len() == new.len()
        && old.iter().zip(new).all(|(old, new)| {
            Field {
                value: String::new(),
                problem: None,
                ..old.clone()
            } == Field {
                value: String::new(),
                problem: None,
                ..new.clone()
            }
        })
}

fn fields_of(row: &Row) -> &[Field] {
    match row {
        Row::Field(field) => std::slice::from_ref(field),
        Row::Fields(fields) => fields,
        _ => &[],
    }
}

/// What is typed into a field of the panel counts once the field is left. A save does not
/// leave it, so the field is left and entered again for that.
pub fn finish_typing() {
    let d = web_sys::window().and_then(|w| w.document());
    let active = d.and_then(|d| d.active_element());
    let field = active.filter(|el| el.class_name() == "studio-input");
    if let Some(field) = field.and_then(|el| el.dyn_into::<HtmlElement>().ok()) {
        let _ = field.blur();
        let _ = field.focus();
    }
}

/// The controls of a row, in order.
fn controls(el: &Element) -> Vec<Element> {
    let found = el.query_selector_all(CONTROLS);
    let found = found.map_or_else(
        |_| Vec::new(),
        |list| (0..list.length()).filter_map(|at| list.get(at)).collect(),
    );
    found
        .into_iter()
        .filter_map(|node: web_sys::Node| node.dyn_into::<Element>().ok())
        .collect()
}

fn draw(d: &Document, host: &Element, shown: &mut Vec<Shown>, rows: Vec<Row>) {
    while shown.len() > rows.len() {
        if let Some(old) = shown.pop() {
            old.el.remove();
        }
    }
    for (at, row) in rows.into_iter().enumerate() {
        let old = shown.get_mut(at);
        if let Some(old) = old {
            if old.row == row {
                continue;
            }
            let fields = fields_of(&row);
            if !fields.is_empty() && same_fields(fields_of(&old.row), fields) {
                for (control, field) in controls(&old.el).iter().zip(fields) {
                    fill(control, field);
                }
                old.row = row;
                continue;
            }
        }
        let mut maker = Maker {
            d,
            at,
            acts: Vec::new(),
        };
        let el = maker.build(&row);
        let acts = maker.acts;
        let Some(old) = shown.get_mut(at) else {
            add(host, &el);
            shown.push(Shown { row, el, acts });
            continue;
        };
        // Whoever pressed a button here goes on from the same place.
        let active = d.active_element();
        let place = active.and_then(|active| {
            controls(&old.el)
                .iter()
                .position(|control| control == &active)
        });
        let scroll = old.el.scroll_top();
        let _ = old.el.replace_with_with_node_1(&el);
        el.set_scroll_top(scroll);
        let next = place.and_then(|place| controls(&el).into_iter().nth(place));
        if let Some(next) = next.and_then(|next| next.dyn_into::<HtmlElement>().ok()) {
            let _ = next.focus();
        }
        *old = Shown { row, el, acts };
    }
}

/// The panel beside the open document.
#[component]
pub fn StudioPanel(
    engine: Signal<Option<WebEngine>>,
    studio: RwSignal<StudioState>,
    place: StoredValue<Box<dyn Fn() -> Place>, LocalStorage>,
    strings: Memo<LocaleStrings>,
    on_act: OnAct,
    on_close: StoredValue<Box<dyn Fn()>, LocalStorage>,
) -> impl IntoView {
    let body = NodeRef::<Div>::new();
    let shown = StoredValue::new_local(Vec::<Shown>::new());
    Effect::new(move |_| {
        let Some(host) = body.get() else {
            return;
        };
        let Some(d) = web_sys::window().and_then(|w| w.document()) else {
            return;
        };
        let now = place.with_value(|place| place());
        let rows = strings.with(|t| studio.with(|state| state.rows(&now, t)));
        let host: Element = host.into();
        let busy = studio.with(StudioState::is_busy);
        attr(&host, "aria-busy", yes(busy));
        shown.update_value(|shown| draw(&d, &host, shown, rows));
    });
    // The row an event comes from is known by its place among the rows.
    let act_of = move |target: Option<web_sys::EventTarget>, tags: &str| {
        let control = target?
            .dyn_into::<Element>()
            .ok()?
            .closest(tags)
            .ok()
            .flatten()?;
        let number: usize = control.get_attribute("data-act")?.parse().ok()?;
        let row = control.closest(".studio-row").ok().flatten()?;
        let act = shown.with_value(|shown| {
            let shown = shown.iter().find(|shown| shown.el == row)?;
            shown.acts.get(number).copied()
        })?;
        Some((act, control))
    };
    let on_click = move |ev: ev::MouseEvent| {
        if let Some((act, _)) = act_of(ev.target(), "button[data-act]") {
            on_act.with_value(|f| f(act, String::new()));
        }
    };
    let on_change = move |ev: ev::Event| {
        let tags = "input[data-act], select[data-act], textarea[data-act]";
        let Some((act, control)) = act_of(ev.target(), tags) else {
            return;
        };
        let control: &JsValue = control.as_ref();
        let value = if let Some(input) = control.dyn_ref::<HtmlInputElement>() {
            input.value()
        } else if let Some(list) = control.dyn_ref::<HtmlSelectElement>() {
            list.value()
        } else if let Some(area) = control.dyn_ref::<HtmlTextAreaElement>() {
            area.value()
        } else {
            return;
        };
        on_act.with_value(|f| f(act, value));
    };
    let name = move || {
        strings.with(|t| {
            let engine = engine.get();
            engine.map_or_else(String::new, |engine| title(engine, t).clone())
        })
    };
    view! {
        <aside
            class="studio"
            id="studioPanel"
            aria-labelledby="studioTitle"
            on:keydown=move |ev: ev::KeyboardEvent| {
                if ev.key() == "Escape" && !ev.is_composing() {
                    ev.stop_propagation();
                    on_close.with_value(|f| f());
                }
            }
        >
            <header class="studio-head">
                <h2 id="studioTitle">{name}</h2>
                <button
                    type="button"
                    class="icon-btn"
                    id="btnStudioClose"
                    aria-label=move || strings.with(|t| t.studio_close.clone())
                    aria-describedby="tip-studio-close"
                    data-tip="tip-studio-close"
                    inner_html=icons::CANCEL
                    on:click=move |_| on_close.with_value(|f| f())
                ></button>
                {crate::tooltip::tip("tip-studio-close", move || strings.with(|t| t.studio_close.clone()), None)}
            </header>
            <div class="studio-body" node_ref=body on:click=on_click on:change=on_change></div>
        </aside>
    }
}

/// The part of the page that is on the screen: size of the page, where the part starts, and
/// its size, all in the pixels it is drawn with.
fn window_of(viewer: &WathaeqViewerState) -> [f64; 6] {
    let (width, height) = viewer.active_page_device_size();
    [
        width,
        height,
        viewer.scroll_x,
        viewer.scroll_y,
        width.min(viewer.viewport_w).max(1),
        height.min(viewer.viewport_h).max(1),
    ]
    .map(f64::from)
}

/// The marked areas of the PDF page, and the hand that marks them.
#[component]
pub fn MarkLayer(
    studio: RwSignal<StudioState>,
    viewer: RwSignal<WathaeqViewerState>,
    strings: Memo<LocaleStrings>,
) -> impl IntoView {
    let root = NodeRef::<Div>::new();
    // Where the hand went down and where it is, as parts of the whole page.
    let drag = RwSignal::new(None::<[f64; 4]>);
    let point = move |ev: &ev::PointerEvent| -> Option<[f64; 2]> {
        let room = root.get_untracked()?.get_bounding_client_rect();
        if room.width() <= 0.0 || room.height() <= 0.0 {
            return None;
        }
        let [pw, ph, x, y, w, h] = viewer.with_untracked(window_of);
        let across = (f64::from(ev.client_x()) - room.left()) / room.width();
        let down = (f64::from(ev.client_y()) - room.top()) / room.height();
        Some([
            ((across * w + x) / pw).clamp(0.0, 1.0),
            ((down * h + y) / ph).clamp(0.0, 1.0),
        ])
    };
    Effect::new(move |_| {
        let Some(host) = root.get() else {
            return;
        };
        let Some(d) = web_sys::window().and_then(|w| w.document()) else {
            return;
        };
        let host: Element = host.into();
        host.set_inner_html("");
        let (slot, turned, [pw, ph, x, y, w, h]) =
            viewer.with(|v| (v.active_slot, v.active_effective_rotation(), window_of(v)));
        let mut boxes: Vec<(bool, (f64, f64, f64, f64))> = studio.with(|state| {
            let chosen = state.chosen_mark();
            let marks = state.marks().iter().enumerate();
            let here = marks.filter(|(_, (page, _))| Some(*page) == slot);
            here.map(|(at, (_, area))| (chosen == Some(at), area.rotated_unit(turned)))
                .collect()
        });
        if let Some([x0, y0, x1, y1]) = drag.get() {
            boxes.push((false, (x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1))));
        }
        for (is_chosen, (x0, y0, x1, y1)) in boxes {
            let class = if is_chosen {
                "studio-mark chosen"
            } else {
                "studio-mark"
            };
            let mark = part(&d, &host, "span", class, "");
            if let Some(mark) = mark.dyn_ref::<HtmlElement>() {
                let style = mark.style();
                for (name, part) in [
                    ("left", (x0 * pw - x) / w),
                    ("top", (y0 * ph - y) / h),
                    ("width", (x1 - x0) * pw / w),
                    ("height", (y1 - y0) * ph / h),
                ] {
                    let _ = style.set_property(name, &format!("{:.3}%", part * 100.0));
                }
            }
        }
    });
    let is_drawing = move || studio.with(StudioState::is_drawing);
    view! {
        <div
            class="studio-marks"
            class:drawing=is_drawing
            role=move || is_drawing().then_some("img")
            aria-label=move || is_drawing().then(|| strings.with(|t| t.studio_mark_area.clone()))
            node_ref=root
            on:pointerdown=move |ev: ev::PointerEvent| {
                if ev.button() != 0 || !studio.with_untracked(StudioState::is_drawing) {
                    return;
                }
                ev.prevent_default();
                ev.stop_propagation();
                if let Some(layer) = root.get_untracked() {
                    let _ = layer.set_pointer_capture(ev.pointer_id());
                }
                drag.set(point(&ev).map(|[x, y]| [x, y, x, y]));
            }
            on:pointermove=move |ev: ev::PointerEvent| {
                if let (Some([x0, y0, ..]), Some([x, y])) = (drag.get_untracked(), point(&ev)) {
                    drag.set(Some([x0, y0, x, y]));
                }
            }
            on:pointercancel=move |_| drag.set(None)
            on:pointerup=move |ev: ev::PointerEvent| {
                let Some([x0, y0, x1, y1]) = drag.get_untracked() else {
                    return;
                };
                ev.stop_propagation();
                drag.set(None);
                // A press without a move marks nothing.
                if (x1 - x0).abs() < 0.002 || (y1 - y0).abs() < 0.002 {
                    return;
                }
                let (slot, turned) = viewer
                    .with_untracked(|v| (v.active_slot, v.active_effective_rotation()));
                if let Some(slot) = slot {
                    studio.update(|state| state.mark(slot, unturned([x0, y0, x1, y1], turned)));
                }
            }
        ></div>
    }
}
