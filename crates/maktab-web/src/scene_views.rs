//! Bilingual Leptos 0.8 views for Rosoom diagram editor, Shara2e7 presentation editor,
//! Presenter Console, and Inline Audience-Only fallback (`S01-06`).
//!
//! Each view mounts one Leptos container and constructs its controls imperatively with
//! `web_sys` + `Effect::new` so the anonymous launcher WASM stays well under the 750 KiB
//! budget without duplicating dozens of `tachys` button/banner monomorphizations.

mod line;

pub use line::focus_line_handle;

use crate::commands::StepKey;
use crate::icons;
use crate::locale::{format_localized_count, Locale, LocaleStrings};
use crate::rosoom::keys::HeldKey;
use crate::rosoom::outline::{
    build_outline, nudge_node, resize_node_by, rotate_node_by, KEYBOARD_NUDGE_PX,
    KEYBOARD_RESIZE_PX, KEYBOARD_ROTATE_DEG,
};
use crate::rosoom::tools::{build_connect_op, can_export_single_page_svg, create_node_op};
use crate::rosoom::RosoomEditorState;
use crate::scene::{
    field_box, follow_in_field, in_field, DragInput, Gesture, ResizeHandle, SnapGuide, Steps,
    TextDraft, DRAG_THRESHOLD_PX,
};
use crate::scene_format::{self, Format, Objects};
use crate::shara2e7::names::{list_names, size_and_place, PlaceWords};
use crate::shara2e7::presenter::{format_elapsed_timer, BlankMode, PresentKeyAction};
use crate::shara2e7::slides::{
    add_shape_on_slide, add_slide_after, delete_slide_if_allowed, move_slide_earlier,
    move_slide_later, nudge_shape, resize_shape_by, rotate_shape_by, toggle_slide_hidden,
};
use crate::shara2e7::Shara2e7EditorState;
use crate::step_keys;
use crate::worker_host::CANVAS_ID;
use leptos::html::Div;
use leptos::prelude::*;
use maktab_protocol::web::scene::{
    DiagramNodeKind, ObjectName, PortRef, PresentState, SceneFallbackReason, SceneOp, ScenePoint,
    ScenePort, SceneRect, SceneTarget, SlideLayout, SlideShapeKind, TextSide, TextStand, TextStyle,
};
use maktab_protocol::web::{LocalFormat, WebErrorCode};
use std::cell::RefCell;
use std::rc::Rc;
use wasm_bindgen::prelude::Closure;
use wasm_bindgen::JsCast;
use web_sys::{
    Document, Element, Event, EventTarget, HtmlCanvasElement, HtmlElement, HtmlTextAreaElement,
    KeyboardEvent, MouseEvent, PointerEvent,
};

/// Local UI callback wrapper safe inside Leptos `<Show>` closures.
pub type LocalCb<T> = StoredValue<Box<dyn Fn(T)>, LocalStorage>;
pub type LocalRetCb<T, R> = StoredValue<Box<dyn Fn(T) -> R>, LocalStorage>;
pub type LocalVoidCb = StoredValue<Box<dyn Fn()>, LocalStorage>;

pub(crate) const BTN_SEC: &str = "icon-btn";
const BTN_PRI: &str = "icon-btn icon-btn-primary";
const BTN_PREV: &str = "icon-btn icon-flip";

type ListenerEntry = (EventTarget, &'static str, Closure<dyn FnMut(Event)>, bool);
type OutlineSig = Vec<(u64, bool, bool, bool, String)>;
type SlideEntrySig = (u64, bool, bool, String);
type SlidesSig = (Locale, bool, Option<u64>, Vec<SlideEntrySig>);
type ShapesSig = (
    Locale,
    Option<u64>,
    Vec<(u64, bool, String, Option<ObjectName>, SceneRect)>,
);

#[derive(Default)]
pub(crate) struct Listeners {
    entries: Vec<ListenerEntry>,
}

impl Listeners {
    pub(crate) fn on(&mut self, el: &Element, ev: &'static str, f: impl FnMut(Event) + 'static) {
        self.add(el.clone().into(), ev, Closure::new(f), false);
    }

    /// On the window. `first`: before any listener of what is in it.
    fn on_window(&mut self, ev: &'static str, first: bool, f: impl FnMut(Event) + 'static) {
        if let Some(window) = web_sys::window() {
            self.add(window.into(), ev, Closure::new(f), first);
        }
    }

    /// The part that is the same for every listener, built once.
    fn add(
        &mut self,
        target: EventTarget,
        ev: &'static str,
        cb: Closure<dyn FnMut(Event)>,
        capture: bool,
    ) {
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

fn doc() -> Option<Document> {
    web_sys::window()?.document()
}

pub(crate) fn mk(d: &Document, tag: &str, class: &str, id: &str) -> Element {
    let el = d.create_element(tag).expect("create_element");
    if !class.is_empty() {
        el.set_class_name(class);
    }
    if !id.is_empty() {
        el.set_id(id);
    }
    el
}

pub(crate) fn attr(el: &Element, k: &str, v: &str) {
    let _ = el.set_attribute(k, v);
}

pub(crate) fn set_flag(el: &Element, name: &str, on: bool) {
    if on {
        let _ = el.set_attribute(name, "");
    } else {
        let _ = el.remove_attribute(name);
    }
}

pub(crate) fn set_text(el: &Element, text: &str) {
    if el.text_content().as_deref() != Some(text) {
        el.set_text_content(Some(text));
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

/// Put `anchor` and its tooltip into `parent`, following the pattern of `tooltip.rs`.
pub(crate) fn with_tip(d: &Document, parent: &Element, anchor: &Element) {
    let tip_id = format!("tip-{}", anchor.id());
    attr(anchor, "aria-describedby", &tip_id);
    attr(anchor, "data-tip", &tip_id);
    let tip = mk(d, "span", "tip", &tip_id);
    attr(&tip, "role", "tooltip");
    let _ = tip.append_child(&mk(d, "span", "tip-text", ""));
    let wrap = mk(d, "span", "tipw", "");
    let _ = wrap.append_child(anchor);
    let _ = wrap.append_child(&tip);
    let _ = parent.append_child(&wrap);
}

/// Add an icon button with its tooltip to `parent`. [`dress`] gives it icon and name.
pub(crate) fn icon_btn(
    d: &Document,
    bag: &mut Listeners,
    parent: &Element,
    class: &str,
    id: &str,
    on_click: impl FnMut() + 'static,
) -> Element {
    let b = mk_btn(d, bag, class, id, on_click);
    with_tip(d, parent, &b);
    b
}

/// Give a control its icon, its accessible name and the same words in its tooltip.
pub(crate) fn dress(anchor: &Element, icon: &str, name: &str) {
    if anchor.get_attribute("aria-label").as_deref() == Some(name) {
        return;
    }
    attr(anchor, "aria-label", name);
    if !icon.is_empty() {
        anchor.set_inner_html(icon);
    }
    if let Some(text) = anchor
        .next_element_sibling()
        .and_then(|tip| tip.first_element_child())
    {
        set_text(&text, name);
    }
}

/// Report what is typed into `area`. A word still being composed is part of the text,
/// but it is not sent before it is finished.
fn on_typing(
    bag: &mut Listeners,
    area: &Element,
    change: impl Fn(&dyn Fn(&mut TextDraft)) + Copy + 'static,
    commit: LocalCb<bool>,
) {
    for name in ["compositionstart", "compositionend", "input"] {
        bag.on(area, name, move |ev| {
            let Some(area) = ev
                .target()
                .and_then(|t| t.dyn_into::<HtmlTextAreaElement>().ok())
            else {
                return;
            };
            let text = area.value();
            change(&|draft| {
                if name != "input" {
                    draft.composing = name == "compositionstart";
                }
                draft.typed(text.clone());
            });
            commit.with_value(|f| f(false));
        });
    }
}

/// The entry of `list` that has the focus, as a selector by `keys`, its attributes.
fn focused_entry(list: &Element, keys: &[&str]) -> Option<String> {
    let entry = doc()?.active_element()?.closest("li").ok()??;
    let named = |key: &&str| Some(format!("[{key}=\"{}\"]", entry.get_attribute(key)?));
    let entry_name: Option<String> = keys.iter().map(named).collect();
    entry_name.filter(|_| list.contains(Some(&entry)))
}

/// Give the entry of a list the focus. False when it cannot have it.
fn focus_entry(list: &Element, entry: &str) -> bool {
    let button = list
        .query_selector(&format!("{entry} button"))
        .ok()
        .flatten();
    if let Some(button) = button.as_ref().and_then(|b| b.dyn_ref::<HtmlElement>()) {
        let _ = button.focus();
    }
    button.is_some() && button == doc().and_then(|d| d.active_element())
}

/// F2 on an entry of a list of shapes: select the shape, then type in it.
fn on_f2(bag: &mut Listeners, entry: &Element, edit: impl Fn() + 'static) {
    attr(entry, "aria-keyshortcuts", "F2");
    bag.on(entry, "keydown", move |ev| {
        if ev
            .dyn_ref::<KeyboardEvent>()
            .is_some_and(|k| k.key() == "F2")
        {
            ev.prevent_default();
            edit();
        }
    });
}

fn dress_all(d: &Document, items: &[(&str, &str, &str)]) {
    for (id, icon, name) in items {
        if let Some(el) = d.get_element_by_id(id) {
            dress(&el, icon, name);
        }
    }
}

/// Say why a document is open for viewing only, or hide the message.
/// Zoom levels offered in the list, in percent.
const ZOOM_STEPS: [u32; 8] = [25, 50, 75, 100, 150, 200, 300, 400];

/// The laid out size of the drawing canvas, in CSS pixels.
fn canvas_size() -> (f32, f32) {
    doc()
        .and_then(|d| d.get_element_by_id(CANVAS_ID))
        .map_or((800.0, 600.0), |c| {
            (
                c.client_width().max(1) as f32,
                c.client_height().max(1) as f32,
            )
        })
}

/// The name of an item in a list. It runs in the direction of its own letters, so a name
/// too long for the row is cut at its end. All of it is there on hover, and for a screen
/// reader.
fn append_name(d: &Document, row: &Element, name: &str) {
    let bdi = mk(d, "bdi", "", "");
    attr(&bdi, "dir", "auto");
    attr(&bdi, "title", name);
    set_text(&bdi, name);
    let _ = row.append_child(&bdi);
}

/// One tab per page, the shown one selected, and the zoom level shown.
fn sync_pages(d: &Document, st: &RosoomEditorState, sig: &Rc<RefCell<Vec<(u32, String)>>>) {
    let pages: Vec<(u32, String)> = st
        .summary
        .as_ref()
        .map(|s| s.pages.iter().map(|p| (p.index, p.name.clone())).collect())
        .unwrap_or_default();
    if let Some(tabs) = d.get_element_by_id("rosoomPageTabs") {
        if *sig.borrow() != pages {
            tabs.set_inner_html("");
            for (index, name) in &pages {
                let b = mk(d, "button", "scene-page-tab", "");
                attr(&b, "type", "button");
                attr(&b, "role", "tab");
                attr(&b, "data-page", &index.to_string());
                let bdi = mk(d, "bdi", "", "");
                attr(&bdi, "dir", "auto");
                let label = if name.trim().is_empty() {
                    (index + 1).to_string()
                } else {
                    name.clone()
                };
                set_text(&bdi, &label);
                let _ = b.append_child(&bdi);
                let _ = tabs.append_child(&b);
            }
            *sig.borrow_mut() = pages;
        }
        let shown = st.active_page_summary().map(|p| p.index);
        let tabs_list = tabs.children();
        for i in 0..tabs_list.length() {
            if let Some(tab) = tabs_list.item(i) {
                let on = tab.get_attribute("data-page").and_then(|v| v.parse().ok()) == shown;
                attr(&tab, "aria-selected", &on.to_string());
                attr(&tab, "tabindex", if on { "0" } else { "-1" });
            }
        }
    }
    let pct = (st.transform.zoom * 100.0).round() as u32;
    if let Some(sec) = d.get_element_by_id("rosoomEditor") {
        attr(&sec, "data-rosoom-page", &st.active_page.to_string());
        attr(&sec, "data-rosoom-zoom", &pct.to_string());
    }
    if let Some(sel) = d
        .get_element_by_id("rosoomZoomLevel")
        .and_then(|el| el.dyn_into::<web_sys::HtmlSelectElement>().ok())
    {
        if let Some(custom) = d.get_element_by_id("rosoomZoomCustom") {
            attr(&custom, "value", &pct.to_string());
            set_text(&custom, &format!("{pct}%"));
        }
        let value = pct.to_string();
        if sel.value() != value {
            sel.set_value(&value);
            if sel.value() != value {
                if let Some(custom) = d.get_element_by_id("rosoomZoomCustom") {
                    let _ = custom.set_attribute("selected", "");
                }
                sel.set_selected_index(0);
            }
        }
    }
}

fn sync_view_only(
    d: &Document,
    id: &str,
    failed: Option<WebErrorCode>,
    strings: Memo<LocaleStrings>,
) {
    let Some(banner) = d.get_element_by_id(id) else {
        return;
    };
    set_flag(&banner, "hidden", failed.is_none());
    if let (Some(code), Some(span)) = (failed, banner.first_element_child()) {
        strings.with(|s| {
            let text = if code == WebErrorCode::Limit {
                &s.scene_too_large
            } else {
                &s.scene_tools_failed
            };
            set_text(&span, text);
        });
    }
}

fn mk_banner(d: &Document, class: &str, id: &str, role: &str) -> (Element, Element) {
    let wrap = mk(d, "div", class, id);
    attr(&wrap, "role", role);
    set_flag(&wrap, "hidden", true);
    let span = mk(d, "span", "", "");
    let _ = wrap.append_child(&span);
    (wrap, span)
}

/// Rosoom diagram editor toolbar, warnings, and focusable outline.
#[component]
pub fn RosoomEditorView(
    rosoom: RwSignal<RosoomEditorState>,
    locale: ReadSignal<Locale>,
    strings: Memo<LocaleStrings>,
    on_op: LocalCb<SceneOp>,
    /// Nobody chose what is selected, or its text was refused: then this says so.
    selection_waits: StoredValue<Box<dyn Fn() -> bool>, LocalStorage>,
    on_select: LocalCb<Option<SceneTarget>>,
    /// Take an object to what is selected, or out of it.
    on_toggle: LocalCb<SceneTarget>,
    on_select_page: LocalRetCb<u32, bool>,
    on_edit_text: LocalVoidCb,
    on_export: LocalCb<LocalFormat>,
    on_error: LocalCb<String>,
) -> impl IntoView {
    let host_ref = NodeRef::<Div>::new();
    let format = Format {
        objects: Objects::Diagram(rosoom),
        strings,
        on_op,
        on_error,
    };
    let static_listeners = StoredValue::new_local(Listeners::default());
    let list_listeners = StoredValue::new_local(Listeners::default());

    on_cleanup(move || {
        static_listeners.update_value(Listeners::clear);
        list_listeners.update_value(Listeners::clear);
    });

    let emit_op = move |op: SceneOp| on_op.with_value(|f| f(op));
    let emit_export = move |fmt: LocalFormat| on_export.with_value(|f| f(fmt));

    let add_node = move |kind: DiagramNodeKind| {
        let loc = locale.get_untracked();
        let default_label = match loc {
            Locale::Ar => "عنصر جديد".to_owned(),
            Locale::En => "New node".to_owned(),
        };
        let op = rosoom.with_untracked(|st| {
            let page = st.active_page_summary()?;
            create_node_op(page, kind, default_label, Some(loc == Locale::Ar)).ok()
        });
        if let Some(op) = op {
            emit_op(op);
        }
    };
    let nudge = move |dx: f32, dy: f32| {
        let op = rosoom.with_untracked(|st| {
            let page = st.active_page_summary()?;
            match st.selected? {
                SceneTarget::Node { node, .. } => nudge_node(page, node, dx, dy).ok(),
                _ => None,
            }
        });
        if let Some(op) = op {
            emit_op(op);
        }
    };
    let resize = move |dw: f32, dh: f32| {
        let op = rosoom.with_untracked(|st| {
            let page = st.active_page_summary()?;
            match st.selected? {
                SceneTarget::Node { node, .. } => resize_node_by(page, node, dw, dh).ok(),
                _ => None,
            }
        });
        if let Some(op) = op {
            emit_op(op);
        }
    };

    // Zoom around the middle of the canvas, as the zoom buttons and the zoom list do.
    let zoom_to = move |zoom: f32| {
        let (w, h) = canvas_size();
        rosoom.update(|st| {
            let factor = zoom / st.transform.zoom;
            if let Ok(mid) = ScenePoint::new(w * 0.5, h * 0.5) {
                let _ = st.transform.zoom_at(factor, mid);
            }
        });
    };
    let zoom_by =
        move |factor: f32| zoom_to(rosoom.with_untracked(|st| st.transform.zoom) * factor);
    let pages_sig: Rc<RefCell<Vec<(u32, String)>>> = Rc::new(RefCell::new(Vec::new()));

    let mounted = Rc::new(RefCell::new(false));
    let outline_sig: Rc<RefCell<OutlineSig>> = Rc::new(RefCell::new(Vec::new()));

    Effect::new(move |_| {
        let Some(host) = host_ref.get() else {
            return;
        };
        let Some(d) = doc() else {
            return;
        };
        if !*mounted.borrow() {
            *mounted.borrow_mut() = true;
            static_listeners.update_value(|bag| {
                let sec = mk(&d, "section", "scene-editor", "rosoomEditor");
                let banners = mk(&d, "div", "pdf-banners", "");
                let (b_part, _) = mk_banner(&d, "pdf-banner", "rosoomPartialBanner", "status");
                let (b_simp, _) = mk_banner(&d, "pdf-banner", "rosoomSimplifiedBanner", "status");
                let (b_svg, _) = mk_banner(&d, "pdf-banner", "rosoomReadOnlySvgBanner", "status");
                let (b_view, _) = mk_banner(&d, "pdf-banner", "rosoomViewOnlyBanner", "status");
                let (b_label, _) = mk_banner(&d, "pdf-banner", "rosoomHiddenLabelBanner", "status");
                let _ = banners.append_child(&b_view);
                let _ = banners.append_child(&b_part);
                let _ = banners.append_child(&b_label);
                let _ = banners.append_child(&b_simp);
                let _ = banners.append_child(&b_svg);
                let _ = sec.append_child(&banners);
                // How many are selected is told without a look at the screen.
                let count = mk(&d, "div", "visually-hidden", "rosoomSelectedCount");
                attr(&count, "role", "status");
                let _ = sec.append_child(&count);

                let tb = mk(&d, "div", "pdf-toolbar", "rosoomToolbar");
                attr(&tb, "role", "toolbar");

                let g1 = mk(&d, "div", "pdf-toolbar-group", "");
                for (id, kind) in [
                    ("rosoomAddRect", DiagramNodeKind::Rectangle),
                    ("rosoomAddRounded", DiagramNodeKind::RoundedRect),
                    ("rosoomAddEllipse", DiagramNodeKind::Ellipse),
                    ("rosoomAddDiamond", DiagramNodeKind::Diamond),
                    ("rosoomAddText", DiagramNodeKind::TextBox),
                ] {
                    icon_btn(&d, bag, &g1, BTN_SEC, id, move || add_node(kind));
                }
                attr(&g1, "id", "shapeTiles");

                let g2 = mk(&d, "div", "pdf-toolbar-group", "");
                icon_btn(&d, bag, &g2, BTN_SEC, "rosoomSelectSeveral", move || {
                    rosoom.update(|st| st.several = !st.several);
                });
                icon_btn(&d, bag, &g2, BTN_SEC, "rosoomConnectBtn", move || {
                    // Neither from nor to an item that a text selected by itself.
                    if selection_waits.with_value(|waits| waits()) {
                        return;
                    }
                    let mut pending_op = None;
                    rosoom.update(|st| {
                        let Some(SceneTarget::Node { page, node }) = st.selected else {
                            return;
                        };
                        if let Some(from) = st.connect_from.take() {
                            let to = PortRef {
                                page,
                                node,
                                port: ScenePort::Floating,
                            };
                            if let Some(p) = st.active_page_summary() {
                                pending_op = build_connect_op(p, from, to, String::new()).ok();
                            }
                        } else {
                            st.connect_from = Some(PortRef {
                                page,
                                node,
                                port: ScenePort::Floating,
                            });
                        }
                    });
                    if let Some(op) = pending_op {
                        emit_op(op);
                    }
                });
                for (id, dx, dy) in [
                    ("rosoomNudgeUp", 0.0, -KEYBOARD_NUDGE_PX),
                    ("rosoomNudgeDown", 0.0, KEYBOARD_NUDGE_PX),
                    ("rosoomNudgeLeft", -KEYBOARD_NUDGE_PX, 0.0),
                    ("rosoomNudgeRight", KEYBOARD_NUDGE_PX, 0.0),
                ] {
                    icon_btn(&d, bag, &g2, BTN_SEC, id, move || nudge(dx, dy));
                }
                for (id, delta) in [
                    ("rosoomResizeLarger", KEYBOARD_RESIZE_PX),
                    ("rosoomResizeSmaller", -KEYBOARD_RESIZE_PX),
                ] {
                    icon_btn(&d, bag, &g2, BTN_SEC, id, move || resize(delta, delta));
                }
                icon_btn(&d, bag, &g2, BTN_SEC, "rosoomRotate15", move || {
                    let op = rosoom.with_untracked(|st| {
                        let page = st.active_page_summary()?;
                        match st.selected? {
                            SceneTarget::Node { node, .. } => {
                                rotate_node_by(page, node, KEYBOARD_ROTATE_DEG).ok()
                            }
                            _ => None,
                        }
                    });
                    if let Some(op) = op {
                        emit_op(op);
                    }
                });
                icon_btn(&d, bag, &g2, BTN_SEC, "rosoomBringFront", move || {
                    if let Some(target) = rosoom.with_untracked(|s| s.selected) {
                        emit_op(SceneOp::BringToFront { target });
                    }
                });
                icon_btn(&d, bag, &g2, BTN_SEC, "rosoomSendBack", move || {
                    if let Some(target) = rosoom.with_untracked(|s| s.selected) {
                        emit_op(SceneOp::SendToBack { target });
                    }
                });
                icon_btn(&d, bag, &g2, BTN_SEC, "rosoomDelete", move || {
                    if let Some(target) = rosoom.with_untracked(|s| s.selected) {
                        emit_op(SceneOp::DeleteTarget { target });
                    }
                });
                let _ = tb.append_child(&g2);

                let g3 = mk(&d, "div", "pdf-toolbar-group", "");
                icon_btn(&d, bag, &g3, BTN_SEC, "rosoomUndo", move || {
                    step_keys::step(rosoom, StepKey::Undo, emit_op)
                });
                icon_btn(&d, bag, &g3, BTN_SEC, "rosoomRedo", move || {
                    step_keys::step(rosoom, StepKey::Redo, emit_op)
                });
                icon_btn(&d, bag, &g3, BTN_SEC, "rosoomExportSvg", move || {
                    emit_export(LocalFormat::Svg)
                });
                let _ = tb.append_child(&g3);
                let _ = sec.append_child(&tb);

                let body = mk(&d, "div", "scene-editor-body", "");
                let aside = mk(&d, "aside", "scene-outline", "rosoomOutline");
                attr(&aside, "role", "region");
                let otitle = mk(&d, "div", "pdf-organizer-title", "rosoomOutlineTitle");
                let olist = mk(&d, "ul", "pdf-organizer-list", "rosoomOutlineList");
                attr(&olist, "role", "list");
                let _ = aside.append_child(&mk(&d, "h3", "panel-title", "shapeTitle"));
                let _ = aside.append_child(&g1);
                let _ = aside.append_child(&mk(&d, "h3", "panel-title", "layerTitle"));
                let layers = mk(&d, "div", "layer-actions", "layerActions");
                let _ = aside.append_child(&layers);
                let _ = aside.append_child(&otitle);
                let _ = aside.append_child(&olist);
                let _ = body.append_child(&aside);

                let form = mk(&d, "div", "scene-label-form", "rosoomLabelForm");
                icon_btn(&d, bag, &form, BTN_PRI, "rosoomEditText", move || {
                    on_edit_text.with_value(|f| f())
                });
                let panel = mk(&d, "aside", "inspector", "diagramProperties");
                attr(&panel, "aria-labelledby", "propTitle");
                let _ = panel.append_child(&mk(&d, "h3", "panel-title", "propTitle"));
                let _ = panel.append_child(&mk(&d, "div", "selection-info", "diagramBounds"));
                let _ = panel.append_child(&form);
                format.build_diagram(&d, bag, &tb, &panel);
                let _ = body.append_child(&panel);
                for id in ["rosoomBringFront", "rosoomSendBack"] {
                    if let Some(wrap) = g2
                        .query_selector(&format!("#{id}"))
                        .ok()
                        .flatten()
                        .and_then(|e| e.parent_element())
                    {
                        let _ = layers.append_child(&wrap);
                    }
                }
                let _ = sec.append_child(&body);

                // Pages as tabs along the bottom, as in Visio, beside the zoom controls.
                let bar = mk(&d, "div", "scene-page-bar", "rosoomPageBar");
                let tabs = mk(&d, "div", "scene-page-tabs", "rosoomPageTabs");
                attr(&tabs, "role", "tablist");
                bag.on(&tabs, "click", move |ev| {
                    let page = ev
                        .target()
                        .and_then(|t| t.dyn_into::<Element>().ok())
                        .and_then(|el| el.closest("[data-page]").ok().flatten())
                        .and_then(|el| el.get_attribute("data-page"))
                        .and_then(|v| v.parse::<u32>().ok());
                    if let Some(page) = page {
                        on_select_page.with_value(|f| f(page));
                    }
                });
                bag.on(&tabs, "keydown", move |ev| {
                    let Some(ev) = ev.dyn_ref::<web_sys::KeyboardEvent>() else {
                        return;
                    };
                    let step: i32 = match ev.key().as_str() {
                        "ArrowRight" => 1,
                        "ArrowLeft" => -1,
                        _ => return,
                    };
                    ev.prevent_default();
                    // Arrows follow the reading direction of the page.
                    let rtl = doc()
                        .and_then(|d| d.document_element())
                        .and_then(|el| el.get_attribute("dir"))
                        .is_some_and(|dir| dir == "rtl");
                    let step = if rtl { -step } else { step };
                    let next = rosoom.with_untracked(|st| {
                        let pages: Vec<u32> =
                            st.summary.as_ref()?.pages.iter().map(|p| p.index).collect();
                        let at = pages.iter().position(|p| *p == st.active_page)? as i32;
                        pages
                            .get((at + step).clamp(0, pages.len() as i32 - 1) as usize)
                            .copied()
                    });
                    if let Some(page) = next {
                        if on_select_page.with_value(|f| f(page)) {
                            if let Some(tab) = doc().and_then(|d| {
                                d.query_selector(&format!("#rosoomPageTabs [data-page=\"{page}\"]"))
                                    .ok()
                                    .flatten()
                            }) {
                                if let Ok(tab) = tab.dyn_into::<web_sys::HtmlElement>() {
                                    let _ = tab.focus();
                                }
                            }
                        }
                    }
                });
                let _ = bar.append_child(&tabs);
                let zg = mk(&d, "div", "pdf-toolbar-group scene-zoom", "rosoomZoomBar");
                attr(&zg, "role", "toolbar");
                icon_btn(&d, bag, &zg, BTN_SEC, "rosoomZoomOut", move || {
                    zoom_by(1.0 / 1.25)
                });
                let sel = mk(&d, "select", "scene-zoom-level", "rosoomZoomLevel");
                let custom = mk(&d, "option", "", "rosoomZoomCustom");
                attr(&custom, "hidden", "");
                let _ = sel.append_child(&custom);
                for pct in ZOOM_STEPS {
                    let opt = mk(&d, "option", "", "");
                    attr(&opt, "value", &pct.to_string());
                    set_text(&opt, &format!("{pct}%"));
                    let _ = sel.append_child(&opt);
                }
                bag.on(&sel, "change", move |ev| {
                    let pct = ev
                        .target()
                        .and_then(|t| t.dyn_into::<web_sys::HtmlSelectElement>().ok())
                        .and_then(|el| el.value().parse::<u16>().ok());
                    if let Some(pct) = pct {
                        zoom_to(f32::from(pct) / 100.0);
                    }
                });
                with_tip(&d, &zg, &sel);
                icon_btn(&d, bag, &zg, BTN_SEC, "rosoomZoomIn", move || zoom_by(1.25));
                icon_btn(&d, bag, &zg, BTN_SEC, "rosoomFitPage", move || {
                    rosoom.update(|st| st.fit_pending = true)
                });
                let _ = bar.append_child(&zg);
                let _ = sec.append_child(&bar);
                let _ = host.append_child(&sec);
            });
        }

        // Reactive sync on every rosoom_state or locale update.
        let by_id = |id: &str| d.get_element_by_id(id);
        strings.with(|s| {
            if let Some(el) = by_id("rosoomEditor") {
                attr(&el, "aria-label", &s.rosoom_editor_label);
            }
            if let Some(el) = by_id("rosoomToolbar") {
                attr(&el, "aria-label", &s.rosoom_editor_label);
            }
            if let Some(el) = by_id("rosoomOutline") {
                attr(&el, "aria-label", &s.rosoom_outline_label);
            }
            if let Some(el) = by_id("rosoomOutlineTitle") {
                set_text(&el, &s.rosoom_outline_label);
            }
            dress_all(
                &d,
                &[
                    ("rosoomAddRect", icons::RECT, &s.rosoom_add_rect),
                    ("rosoomAddRounded", icons::ROUNDED, &s.rosoom_add_rounded),
                    ("rosoomAddEllipse", icons::ELLIPSE, &s.rosoom_add_ellipse),
                    ("rosoomAddDiamond", icons::DIAMOND, &s.rosoom_add_diamond),
                    ("rosoomAddText", icons::TEXT, &s.rosoom_add_text),
                    ("rosoomNudgeUp", icons::ARROW_UP, &s.rosoom_nudge_up),
                    ("rosoomNudgeDown", icons::ARROW_DOWN, &s.rosoom_nudge_down),
                    ("rosoomNudgeLeft", icons::ARROW_LEFT, &s.rosoom_nudge_left),
                    (
                        "rosoomNudgeRight",
                        icons::ARROW_RIGHT,
                        &s.rosoom_nudge_right,
                    ),
                    ("rosoomResizeLarger", icons::LARGER, &s.rosoom_resize_larger),
                    (
                        "rosoomResizeSmaller",
                        icons::SMALLER,
                        &s.rosoom_resize_smaller,
                    ),
                    ("rosoomRotate15", icons::ROTATE, &s.rosoom_rotate15),
                    ("rosoomBringFront", icons::TO_FRONT, &s.rosoom_bring_front),
                    ("rosoomSendBack", icons::TO_BACK, &s.rosoom_send_back),
                    ("rosoomDelete", icons::DELETE, &s.rosoom_delete),
                    ("rosoomExportSvg", icons::PICTURE, &s.rosoom_export_svg),
                    ("rosoomEditText", icons::EDIT, &s.scene_edit_text),
                    (
                        "rosoomSelectSeveral",
                        icons::SELECT_SEVERAL,
                        &s.rosoom_select_several,
                    ),
                    ("rosoomZoomIn", icons::ZOOM_IN, &s.rosoom_zoom_in),
                    ("rosoomZoomOut", icons::ZOOM_OUT, &s.rosoom_zoom_out),
                    ("rosoomFitPage", icons::FIT_PAGE, &s.rosoom_fit_page),
                    ("rosoomZoomLevel", "", &s.rosoom_zoom_level),
                ],
            );
            step_keys::dress_steps(&d, step_keys::DIAGRAM, s);
            if let Some(el) = by_id("rosoomPageTabs") {
                attr(&el, "aria-label", &s.rosoom_pages);
            }
            if let Some(el) = by_id("rosoomZoomBar") {
                attr(&el, "aria-label", &s.rosoom_zoom_level);
            }
            for (bid, txt) in [
                ("rosoomPartialBanner", s.rosoom_partial_warning.as_str()),
                (
                    "rosoomSimplifiedBanner",
                    s.rosoom_simplified_warning.as_str(),
                ),
                ("rosoomReadOnlySvgBanner", s.rosoom_read_only_svg.as_str()),
                ("rosoomHiddenLabelBanner", s.rosoom_hidden_label.as_str()),
            ] {
                if let Some(span) = by_id(bid).and_then(|b| b.first_element_child()) {
                    set_text(&span, txt);
                }
            }
        });

        let steps = rosoom.with(|st| {
            let can_edit = st.can_edit();
            let has_node = st.can_move_selected();
            let has_sel = can_edit && st.selected.is_some() && !st.has_several();
            // An edit can make a diagram outgrow the editor. Undo leads back out.
            let outgrown = st.inspect_failed.is_some() && st.summary.is_some();
            let can_undo = outgrown || st.summary.as_ref().is_some_and(|x| x.can_undo);
            let can_redo = !outgrown && st.summary.as_ref().is_some_and(|x| x.can_redo);
            let can_svg = st.summary.as_ref().is_some_and(can_export_single_page_svg);
            if let Some(sec) = by_id("rosoomEditor") {
                attr(
                    &sec,
                    "data-rosoom-rev",
                    &st.summary.as_ref().map_or(0, |x| x.rev).to_string(),
                );
                attr(
                    &sec,
                    "data-rosoom-nodes",
                    &st.active_page_summary()
                        .map_or(0, |p| p.nodes.len())
                        .to_string(),
                );
                attr(
                    &sec,
                    "data-rosoom-edges",
                    &st.active_page_summary()
                        .map_or(0, |p| p.edges.len())
                        .to_string(),
                );
                attr(&sec, "data-rosoom-editable", &can_edit.to_string());
                attr(&sec, "data-rosoom-partial", &st.is_partial().to_string());
                attr(
                    &sec,
                    "data-rosoom-simplified",
                    &st.is_simplified().to_string(),
                );
                attr(&sec, "data-rosoom-can-undo", &can_undo.to_string());
                attr(&sec, "data-rosoom-can-redo", &can_redo.to_string());
                attr(
                    &sec,
                    "data-rosoom-dragging",
                    &st.gesture.is_some().to_string(),
                );
                let sel_s = match st.selected {
                    Some(SceneTarget::Node { node, .. }) => format!("node:{node}"),
                    Some(SceneTarget::Edge { edge, .. }) => format!("edge:{edge}"),
                    _ => String::new(),
                };
                attr(&sec, "data-rosoom-selected", &sel_s);
            }
            if let Some(el) = by_id("rosoomSelectSeveral") {
                attr(&el, "aria-pressed", &st.several.to_string());
                set_flag(&el, "disabled", !can_edit);
            }
            if let Some(el) = by_id("rosoomPartialBanner") {
                set_flag(&el, "hidden", !st.is_partial());
            }
            if let Some(el) = by_id("rosoomSimplifiedBanner") {
                set_flag(&el, "hidden", !st.is_simplified());
            }
            if let Some(el) = by_id("rosoomReadOnlySvgBanner") {
                set_flag(
                    &el,
                    "hidden",
                    !st.summary
                        .as_ref()
                        .is_some_and(|x| !x.editable && x.format == LocalFormat::Svg),
                );
            }
            if let Some(el) = by_id("rosoomHiddenLabelBanner") {
                set_flag(&el, "hidden", !st.hides_a_label());
            }
            if let Some(el) = by_id("rosoomConnectBtn") {
                strings.with(|s| {
                    if st.connect_from.is_some() {
                        dress(&el, icons::CANCEL, &s.rosoom_connect_cancel);
                    } else {
                        dress(&el, icons::CONNECT, &s.rosoom_connect);
                    }
                });
            }
            // Too large to edit, it is open for viewing with what could be shown.
            let too_large = st
                .summary
                .as_ref()
                .is_some_and(|x| x.too_large)
                .then_some(WebErrorCode::Limit);
            let failed = st.inspect_failed.or(too_large);
            sync_view_only(&d, "rosoomViewOnlyBanner", failed, strings);
            let why = st.why_view_only(locale.get() == Locale::Ar);
            if let (None, Some(why), Some(banner)) = (failed, why, by_id("rosoomViewOnlyBanner")) {
                set_flag(&banner, "hidden", false);
                if let Some(span) = banner.first_element_child() {
                    strings.with(|s| set_text(&span, &s.rosoom_view_only.replace("{why}", why)));
                }
            }
            sync_pages(&d, st, &pages_sig);
            for id in [
                "rosoomAddRect",
                "rosoomAddRounded",
                "rosoomAddEllipse",
                "rosoomAddDiamond",
                "rosoomAddText",
            ] {
                if let Some(el) = by_id(id) {
                    set_flag(&el, "disabled", !can_edit);
                }
            }
            for id in [
                "rosoomConnectBtn",
                "rosoomNudgeUp",
                "rosoomNudgeDown",
                "rosoomNudgeLeft",
                "rosoomNudgeRight",
                "rosoomResizeLarger",
                "rosoomResizeSmaller",
                "rosoomRotate15",
            ] {
                if let Some(el) = by_id(id) {
                    set_flag(&el, "disabled", !has_node);
                }
            }
            if let Some(el) = by_id("rosoomEditText") {
                set_flag(&el, "disabled", st.text_target().is_none());
            }
            for id in ["rosoomBringFront", "rosoomSendBack"] {
                if let Some(el) = by_id(id) {
                    set_flag(&el, "disabled", !has_sel);
                }
            }
            strings.with(|s| scene_format::sync_diagram(&d, st, s));
            if let Some(el) = by_id("rosoomDelete") {
                let locked = st.selected_node().is_some_and(|n| n.locked);
                set_flag(&el, "disabled", !has_sel || locked);
            }
            if let Some(el) = by_id("rosoomUndo") {
                set_flag(&el, "disabled", !can_undo && !st.has_rejected_text());
            }
            if let Some(el) = by_id("rosoomRedo") {
                set_flag(&el, "disabled", !can_redo);
            }
            if let Some(el) = by_id("rosoomExportSvg") {
                set_flag(&el, "disabled", !can_svg);
            }
            let mut items = st
                .active_page_summary()
                .map(build_outline)
                .unwrap_or_default();
            let arabic = locale.get() == Locale::Ar;
            for (id, en, ar) in [
                ("shapeTitle", "Shapes", "الأشكال"),
                ("layerTitle", "Layer order", "ترتيب الطبقات"),
                ("propTitle", "Properties", "الخصائص"),
            ] {
                if let Some(el) = by_id(id) {
                    set_text(&el, if arabic { ar } else { en });
                }
            }
            if let Some(el) = by_id("diagramBounds") {
                let several = st.has_several().then(|| {
                    let count = st.all_selected().len().to_string();
                    strings.with(|s| s.rosoom_several.replace("{count}", &count))
                });
                if let Some(status) = by_id("rosoomSelectedCount") {
                    set_text(&status, several.as_deref().unwrap_or_default());
                }
                let text = if let Some(several) = several {
                    several
                } else if let Some(node) = st.selected_node() {
                    let r = node.bounds;
                    format!(
                        "X  {:.0}    Y  {:.0}\nW  {:.0}    H  {:.0}",
                        r.x(),
                        r.y(),
                        r.w(),
                        r.h()
                    )
                } else if st.selected.is_some() {
                    if arabic { "موصل" } else { "Connector" }.into()
                } else {
                    if arabic {
                        "اختر عنصرا لتعديل خصائصه"
                    } else {
                        "Select an object to edit its properties"
                    }
                    .into()
                };
                set_text(&el, &text);
            }
            let mut counts = [0, 0];
            for item in &mut items {
                let count = &mut counts[usize::from(item.is_edge)];
                *count += 1;
                if item.label.is_empty() {
                    let label = match (arabic, item.is_edge) {
                        (true, true) => "موصل",
                        (true, false) => "شكل",
                        (false, true) => "Connector",
                        (false, false) => "Shape",
                    };
                    item.label = format!("{label} {count}");
                    item.rtl = arabic;
                    if item.is_edge {
                        if let Some(page) = st.active_page_summary() {
                            let name = |terminal: Option<(u64, ScenePort)>| {
                                let (id, _) = terminal?;
                                page.nodes.iter().find(|n| n.id == id)?.label.lines().next()
                            };
                            if let Some((a, b)) = page
                                .edges
                                .iter()
                                .find(|e| e.id == item.id)
                                .and_then(|e| name(e.from).zip(name(e.to)))
                            {
                                let arrow = if arabic { "←" } else { "→" };
                                item.label = format!("{a} {arrow} {b}");
                            }
                        }
                    }
                }
            }
            let sig: OutlineSig = items
                .iter()
                .map(|it| {
                    (
                        it.id,
                        it.is_edge,
                        it.rtl,
                        st.is_selected(it.target),
                        it.label.clone(),
                    )
                })
                .collect();
            if *outline_sig.borrow() != sig {
                *outline_sig.borrow_mut() = sig;
                if let Some(ul) = by_id("rosoomOutlineList") {
                    let focused = focused_entry(&ul, &["data-target-kind", "data-target-id"]);
                    list_listeners.update_value(|bag| {
                        bag.clear();
                        ul.set_text_content(None);
                        for item in items {
                            let is_sel = st.is_selected(item.target);
                            let dir = if item.rtl { "rtl" } else { "ltr" };
                            let kind = if item.is_edge { "edge" } else { "node" };
                            let text = item.label;
                            let li_cls = if is_sel {
                                "pdf-org-item scene-outline-item active"
                            } else {
                                "pdf-org-item scene-outline-item"
                            };
                            let li = mk(&d, "li", li_cls, "");
                            attr(&li, "role", "listitem");
                            attr(&li, "data-target-kind", kind);
                            attr(&li, "data-target-id", &item.id.to_string());
                            attr(&li, "data-target-dir", dir);
                            let target = item.target;
                            let b = mk(&d, "button", "btn btn-ghost btn-xs scene-outline-btn", "");
                            attr(&b, "type", "button");
                            bag.on(&b, "click", move |ev| {
                                if ev
                                    .dyn_ref::<MouseEvent>()
                                    .is_some_and(|ev| adds(rosoom, ev))
                                {
                                    on_toggle.with_value(|f| f(target));
                                } else {
                                    on_select.with_value(|f| f(Some(target)));
                                }
                            });
                            on_f2(bag, &b, move || {
                                on_select.with_value(|f| f(Some(target)));
                                on_edit_text.with_value(|f| f());
                            });
                            attr(&b, "aria-pressed", &is_sel.to_string());
                            append_name(&d, &b, &text);
                            let _ = li.append_child(&b);
                            let _ = ul.append_child(&li);
                        }
                    });
                    if let Some(entry) = focused {
                        focus_entry(&ul, &entry);
                    }
                }
            }
            [can_undo || st.has_rejected_text(), can_redo]
        });
        step_keys::leave_what_is_off(&d);
        step_keys::go_on(rosoom, steps, emit_op);
    });

    view! { <div node_ref=host_ref></div> }
}

/// Shara2e7 presentation editor: view/edit mode toggle, slide sorter with thumbnails,
/// shape controls, private speaker notes, and Present button.
#[component]
pub fn Shara2e7EditorView(
    deck: RwSignal<Shara2e7EditorState>,
    locale: ReadSignal<Locale>,
    strings: Memo<LocaleStrings>,
    on_op: LocalCb<SceneOp>,
    on_previews: LocalCb<Vec<u64>>,
    on_select_slide: LocalCb<u64>,
    on_select_shape: LocalCb<u64>,
    on_edit_text: LocalVoidCb,
    on_commit_text: LocalCb<bool>,
    on_save: LocalVoidCb,
    can_save: Signal<bool>,
    on_start_present: LocalVoidCb,
    on_error: LocalCb<String>,
) -> impl IntoView {
    let host_ref = NodeRef::<Div>::new();
    let format = Format {
        objects: Objects::Deck(deck),
        strings,
        on_op,
        on_error,
    };
    let static_listeners = StoredValue::new_local(Listeners::default());
    let dragging = StoredValue::new_local(None::<u64>);
    let slide_listeners = StoredValue::new_local(Listeners::default());
    let shape_listeners = StoredValue::new_local(Listeners::default());

    on_cleanup(move || {
        static_listeners.update_value(Listeners::clear);
        slide_listeners.update_value(Listeners::clear);
        shape_listeners.update_value(Listeners::clear);
    });

    let emit_op = move |op: SceneOp| on_op.with_value(|f| f(op));
    let last_window = StoredValue::new_local(None);
    let refresh_previews = move || {
        let by_id = |id: &str| doc()?.get_element_by_id(id);
        let Some(rail) = by_id("shara2e7SlideRail") else {
            return;
        };
        let Some(first) = by_id("shara2e7SlideList").and_then(|el| el.first_element_child()) else {
            return;
        };
        let height = first
            .next_element_sibling()
            .map_or(1., |second| {
                second.get_bounding_client_rect().top() - first.get_bounding_client_rect().top()
            })
            .max(1.);
        let start = (((rail.get_bounding_client_rect().top()
            - first.get_bounding_client_rect().top())
            / height) as usize)
            .saturating_sub(2);
        deck.with_untracked(|state| {
            let Some(summary) = &state.summary else {
                return;
            };
            let key = (start, summary.rev, state.active_slide);
            if last_window.get_value() == Some(key) {
                return;
            }
            last_window.set_value(Some(key));
            let mut ids: Vec<_> = summary
                .slides
                .iter()
                .skip(start)
                .take(12)
                .map(|s| s.id)
                .collect();
            if let Some(active) = state.active_slide.filter(|id| !ids.contains(id)) {
                ids.push(active);
            }
            on_previews.with_value(|f| f(ids));
        });
    };
    let emit_select = move |sid: u64| on_select_slide.with_value(|f| f(sid));

    let mounted = Rc::new(RefCell::new(false));
    let slides_sig: Rc<RefCell<SlidesSig>> =
        Rc::new(RefCell::new((Locale::En, false, None, Vec::new())));
    let shapes_sig: Rc<RefCell<ShapesSig>> = Rc::new(RefCell::new((Locale::En, None, Vec::new())));

    Effect::new(move |_| {
        let Some(host) = host_ref.get() else {
            return;
        };
        let Some(d) = doc() else {
            return;
        };
        if !*mounted.borrow() {
            *mounted.borrow_mut() = true;
            static_listeners.update_value(|bag| {
                let sec = mk(&d, "section", "scene-editor", "shara2e7Editor");
                let banners = mk(&d, "div", "pdf-banners", "");
                let (b_view, _) = mk_banner(&d, "pdf-banner", "shara2e7ViewBanner", "status");
                icon_btn(&d, bag, &b_view, BTN_PRI, "shara2e7BeginEdit", move || {
                    emit_op(SceneOp::BeginDeckEdit)
                });
                let (b_flat, _) = mk_banner(&d, "pdf-banner", "shara2e7FlattenedBanner", "status");
                icon_btn(
                    &d,
                    bag,
                    &b_flat,
                    BTN_SEC,
                    "shara2e7SaveSeparateCopy",
                    move || on_save.with_value(|f| f()),
                );
                let (b_only, _) = mk_banner(&d, "pdf-banner", "shara2e7ViewOnlyBanner", "status");
                let (b_large, _) = mk_banner(&d, "pdf-banner", "shara2e7SlideTooLarge", "status");
                let (b_more, _) = mk_banner(&d, "pdf-banner", "shara2e7ShapesUnlisted", "status");
                for b in [&b_only, &b_large, &b_more] {
                    let _ = banners.append_child(b);
                }
                let _ = banners.append_child(&b_view);
                let _ = banners.append_child(&b_flat);
                let _ = sec.append_child(&banners);

                let tb = mk(&d, "div", "pdf-toolbar", "shara2e7Toolbar");
                attr(&tb, "role", "toolbar");

                let g1 = mk(&d, "div", "pdf-toolbar-group", "");
                icon_btn(&d, bag, &g1, BTN_PRI, "shara2e7PresentBtn", move || {
                    on_start_present.with_value(|f| f())
                });
                icon_btn(&d, bag, &g1, BTN_SEC, "shara2e7AddSlide", move || {
                    let after = deck.with_untracked(|st| st.active_slide);
                    let rtl = locale.get_untracked() == Locale::Ar;
                    emit_op(add_slide_after(after, SlideLayout::TitleAndContent, rtl));
                });
                icon_btn(&d, bag, &g1, BTN_SEC, "shara2e7DuplicateSlide", move || {
                    if let Some(slide) = deck.with_untracked(|st| st.active_slide) {
                        emit_op(SceneOp::DuplicateSlide { slide });
                    }
                });
                icon_btn(
                    &d,
                    bag,
                    &g1,
                    BTN_SEC,
                    "shara2e7ToggleHideSlide",
                    move || {
                        let op = deck.with_untracked(|st| {
                            toggle_slide_hidden(st.summary.as_ref()?, st.active_slide?)
                        });
                        if let Some(op) = op {
                            emit_op(op);
                        }
                    },
                );
                icon_btn(&d, bag, &g1, BTN_SEC, "shara2e7DeleteSlide", move || {
                    let op = deck.with_untracked(|st| {
                        delete_slide_if_allowed(st.summary.as_ref()?, st.active_slide?)
                    });
                    if let Some(op) = op {
                        emit_op(op);
                    }
                });
                let _ = tb.append_child(&g1);

                let g2 = mk(&d, "div", "pdf-toolbar-group", "");
                icon_btn(&d, bag, &g2, BTN_SEC, "shara2e7AddShape", move || {
                    let rtl = locale.get_untracked() == Locale::Ar;
                    let text = if rtl {
                        "نص جديد".to_owned()
                    } else {
                        "New text".to_owned()
                    };
                    let op = deck.with_untracked(|st| {
                        let slide_id = st.active_slide?;
                        let count = st
                            .active_slide_summary()
                            .map_or(0, |s| s.shape_count as usize);
                        add_shape_on_slide(slide_id, count, SlideShapeKind::TextBox, text, rtl).ok()
                    });
                    if let Some(op) = op {
                        emit_op(op);
                    }
                });
                icon_btn(&d, bag, &g2, BTN_SEC, "shara2e7NudgeRight", move || {
                    let op = deck.with_untracked(|st| {
                        nudge_shape(
                            st.active_slide_detail()?,
                            st.selected_shape?,
                            KEYBOARD_NUDGE_PX,
                            0.0,
                        )
                        .ok()
                    });
                    if let Some(op) = op {
                        emit_op(op);
                    }
                });
                icon_btn(&d, bag, &g2, BTN_SEC, "shara2e7ResizeLarger", move || {
                    let op = deck.with_untracked(|st| {
                        resize_shape_by(
                            st.active_slide_detail()?,
                            st.selected_shape?,
                            KEYBOARD_RESIZE_PX,
                            KEYBOARD_RESIZE_PX,
                        )
                        .ok()
                    });
                    if let Some(op) = op {
                        emit_op(op);
                    }
                });
                icon_btn(&d, bag, &g2, BTN_SEC, "shara2e7Rotate15", move || {
                    let op = deck.with_untracked(|st| {
                        rotate_shape_by(
                            st.active_slide_detail()?,
                            st.selected_shape?,
                            KEYBOARD_ROTATE_DEG,
                        )
                        .ok()
                    });
                    if let Some(op) = op {
                        emit_op(op);
                    }
                });
                icon_btn(&d, bag, &g2, BTN_SEC, "shara2e7DeleteShape", move || {
                    if let Some((slide, shape)) =
                        deck.with_untracked(|st| Some((st.active_slide?, st.selected_shape?)))
                    {
                        emit_op(SceneOp::DeleteTarget {
                            target: SceneTarget::Shape { slide, shape },
                        });
                    }
                });
                let _ = tb.append_child(&g2);

                let g3 = mk(&d, "div", "pdf-toolbar-group", "");
                icon_btn(&d, bag, &g3, BTN_SEC, "shara2e7Undo", move || {
                    step_keys::step(deck, StepKey::Undo, emit_op)
                });
                icon_btn(&d, bag, &g3, BTN_SEC, "shara2e7Redo", move || {
                    step_keys::step(deck, StepKey::Redo, emit_op)
                });

                let _ = tb.append_child(&g3);
                let _ = sec.append_child(&tb);

                let grid = mk(&d, "div", "scene-deck-grid", "");
                let rail = mk(&d, "aside", "scene-slide-rail", "shara2e7SlideRail");
                bag.on(&rail, "scroll", move |_| refresh_previews());
                attr(&rail, "role", "region");
                let rtitle = mk(&d, "div", "pdf-organizer-title", "shara2e7SlideRailTitle");
                let slist = mk(&d, "ul", "pdf-organizer-list", "shara2e7SlideList");
                attr(&slist, "role", "list");
                let _ = rail.append_child(&rtitle);
                let _ = rail.append_child(&slist);
                let _ = grid.append_child(&rail);

                let col = mk(&d, "div", "scene-inspector-col", "");
                let shp = mk(&d, "div", "scene-subpanel", "shara2e7ShapesPanel");
                let sh_title = mk(&d, "div", "pdf-organizer-title", "shara2e7ShapesTitle");
                let sh_list = mk(&d, "ul", "pdf-organizer-list", "shara2e7ShapeList");
                attr(&sh_list, "role", "list");
                let sh_form = mk(&d, "div", "scene-label-form", "");
                icon_btn(&d, bag, &sh_form, BTN_PRI, "shara2e7EditText", move || {
                    on_edit_text.with_value(|f| f())
                });
                let _ = shp.append_child(&sh_title);
                let _ = shp.append_child(&mk(&d, "div", "selection-info", "slideSelection"));
                let _ = shp.append_child(&sh_form);
                // Before the list: a slide can have more objects than the panel is high.
                format.build(&d, bag, &tb, &shp);
                let objects = mk(&d, "details", "", "slideObjects");
                let _ = objects.append_child(&mk(
                    &d,
                    "summary",
                    "pdf-organizer-title",
                    "slideObjectsTitle",
                ));
                let _ = objects.append_child(&sh_list);
                let _ = shp.append_child(&objects);
                let _ = col.append_child(&shp);

                let nsec = mk(&d, "div", "scene-subpanel", "shara2e7NotesSection");
                let nlbl = mk(&d, "label", "pdf-organizer-title", "shara2e7NotesLabel");
                attr(&nlbl, "for", "shara2e7NotesInput");
                let nta = mk(&d, "textarea", "scene-notes-textarea", "shara2e7NotesInput");
                attr(&nta, "dir", "auto");
                attr(&nta, "rows", "3");
                on_typing(
                    bag,
                    &nta,
                    move |change| {
                        deck.update(|st| {
                            st.sent_edits().forget_steps();
                            change(&mut st.notes);
                        })
                    },
                    on_commit_text,
                );
                bag.on(&nta, "focus", move |_| {
                    deck.update(|st| {
                        st.in_notes = true;
                        st.chosen();
                    });
                });
                bag.on(&nta, "blur", move |_| {
                    on_commit_text.with_value(|f| f(true));
                    // When only the window lost the focus, the caret comes back.
                    let left = doc().is_some_and(|d| d.has_focus().unwrap_or(true));
                    deck.update(|st| {
                        st.notes.close();
                        st.in_notes &= !left;
                    });
                });
                let _ = nsec.append_child(&nlbl);
                let _ = nsec.append_child(&nta);
                let _ = col.append_child(&nsec);
                let _ = grid.append_child(&col);
                let _ = sec.append_child(&grid);
                let _ = host.append_child(&sec);
            });
        }

        let by_id = |id: &str| d.get_element_by_id(id);
        let loc = locale.get();
        strings.with(|s| {
            if let Some(el) = by_id("shara2e7Editor") {
                attr(&el, "aria-label", &s.shara2e7_editor_label);
            }
            if let Some(el) = by_id("shara2e7Toolbar") {
                attr(&el, "aria-label", &s.shara2e7_editor_label);
            }
            if let Some(el) = by_id("shara2e7SlideRail") {
                attr(&el, "aria-label", &s.shara2e7_slide_rail_label);
            }
            if let Some(el) = by_id("shara2e7SlideRailTitle") {
                set_text(&el, &s.shara2e7_slide_rail_label);
            }
            if let Some(el) = by_id("shara2e7ShapesTitle") {
                set_text(
                    &el,
                    if loc == Locale::Ar {
                        "الخصائص"
                    } else {
                        "Properties"
                    },
                );
            }
            if let Some(el) = by_id("slideObjectsTitle") {
                set_text(&el, &s.shara2e7_shapes_label);
            }
            if let Some(el) = by_id("shara2e7NotesLabel") {
                set_text(&el, &s.presenter_notes);
            }
            if let Some(el) = by_id("shara2e7NotesInput") {
                attr(&el, "placeholder", &s.presenter_notes_placeholder);
            }
            if let Some(span) = by_id("shara2e7ViewBanner").and_then(|b| b.first_element_child()) {
                set_text(&span, &s.shara2e7_view_mode_banner);
            }
            if let Some(span) =
                by_id("shara2e7FlattenedBanner").and_then(|b| b.first_element_child())
            {
                set_text(&span, &s.shara2e7_flattened_warning);
            }
            for (id, txt) in [
                ("shara2e7SlideTooLarge", &s.shara2e7_slide_too_large),
                ("shara2e7ShapesUnlisted", &s.shara2e7_shapes_unlisted),
            ] {
                if let Some(span) = by_id(id).and_then(|b| b.first_element_child()) {
                    set_text(&span, txt);
                }
            }
            dress_all(
                &d,
                &[
                    ("shara2e7BeginEdit", icons::EDIT, &s.shara2e7_begin_edit),
                    (
                        "shara2e7SaveSeparateCopy",
                        icons::SAVE,
                        &s.shara2e7_save_separate_copy,
                    ),
                    ("shara2e7PresentBtn", icons::PLAY, &s.present_start),
                    ("shara2e7AddSlide", icons::ADD_SLIDE, &s.shara2e7_add_slide),
                    (
                        "shara2e7DuplicateSlide",
                        icons::DUPLICATE,
                        &s.shara2e7_duplicate_slide,
                    ),
                    (
                        "shara2e7DeleteSlide",
                        icons::DELETE,
                        &s.shara2e7_delete_slide,
                    ),
                    ("shara2e7AddShape", icons::TEXT, &s.shara2e7_add_shape),
                    (
                        "shara2e7NudgeRight",
                        icons::ARROW_RIGHT,
                        &s.rosoom_nudge_right,
                    ),
                    (
                        "shara2e7ResizeLarger",
                        icons::LARGER,
                        &s.rosoom_resize_larger,
                    ),
                    ("shara2e7Rotate15", icons::ROTATE, &s.rosoom_rotate15),
                    ("shara2e7DeleteShape", icons::DELETE, &s.rosoom_delete),
                    ("shara2e7EditText", icons::EDIT, &s.scene_edit_text),
                ],
            );
            step_keys::dress_steps(&d, step_keys::DECK, s);
        });

        let steps = deck.with(|st| {
            let editing = st.is_editing_mode();
            if let Some(el) = by_id("slideSelection") {
                let info = st.selected_shape_summary().map(|sh| {
                    strings.with(|s| {
                        let words = PlaceWords {
                            width: &s.shape_width,
                            height: &s.shape_height,
                            angle: &s.shape_angle,
                        };
                        size_and_place(sh, words)
                    })
                });
                set_text(
                    &el,
                    info.as_deref().unwrap_or(if loc == Locale::Ar {
                        "حدّد عنصرًا لتعديل خصائصه"
                    } else {
                        "Select an object to edit its properties"
                    }),
                );
            }
            let has_slide = editing && st.active_slide.is_some();
            let can_del_slide = editing && st.summary.as_ref().is_some_and(|s| s.slides.len() > 1);
            let has_shape = editing && st.selected_shape.is_some();
            let can_text = st.can_edit_shape_text();
            let can_notes = st.can_edit_slide_text();
            // An edit can make a deck outgrow the editor. Undo leads back out.
            let outgrown =
                st.inspect_failed.is_some() && st.summary.as_ref().is_some_and(|s| s.editing);
            let can_undo = outgrown || st.summary.as_ref().is_some_and(|s| s.can_undo);
            let can_redo = !outgrown && st.summary.as_ref().is_some_and(|s| s.can_redo);
            let no_slides = st.summary.as_ref().is_none_or(|s| s.slides.is_empty());

            if let Some(sec) = by_id("shara2e7Editor") {
                attr(
                    &sec,
                    "data-deck-rev",
                    &st.summary.as_ref().map_or(0, |s| s.rev).to_string(),
                );
                attr(
                    &sec,
                    "data-deck-slides",
                    &st.summary
                        .as_ref()
                        .map_or(0, |s| s.slides.len())
                        .to_string(),
                );
                attr(&sec, "data-deck-editing", &editing.to_string());
                attr(&sec, "data-deck-flattened", &st.is_flattened().to_string());
                attr(&sec, "data-deck-truncated", &st.is_truncated().to_string());
                attr(
                    &sec,
                    "data-deck-active-slide",
                    &st.active_slide
                        .map_or_else(String::new, |id| id.to_string()),
                );
                attr(&sec, "data-deck-can-undo", &can_undo.to_string());
                attr(&sec, "data-deck-can-redo", &can_redo.to_string());
                attr(&sec, "data-present-state", st.presenter.state().as_str());
            }
            if let Some(el) = by_id("shara2e7ViewBanner") {
                set_flag(
                    &el,
                    "hidden",
                    !st.summary.as_ref().is_some_and(|s| !s.editing),
                );
            }
            if let Some(el) = by_id("shara2e7FlattenedBanner") {
                set_flag(&el, "hidden", !st.needs_separate_copy_warning());
            }
            if let Some(el) = by_id("shara2e7SaveSeparateCopy") {
                set_flag(&el, "disabled", !can_save.get());
                attr(&el, "aria-describedby", "shara2e7FlattenedBanner");
            }
            sync_view_only(&d, "shara2e7ViewOnlyBanner", st.inspect_failed, strings);
            if let Some(el) = by_id("shara2e7SlideTooLarge") {
                set_flag(&el, "hidden", !st.detail_limit_exceeded);
            }
            if let Some(el) = by_id("shara2e7ShapesUnlisted") {
                set_flag(&el, "hidden", !st.has_unlisted_shapes());
            }
            if let Some(el) = by_id("shara2e7ToggleHideSlide") {
                strings.with(|s| {
                    if st.active_slide_summary().is_some_and(|sl| sl.hidden) {
                        dress(&el, icons::EYE, &s.shara2e7_unhide_slide);
                    } else {
                        dress(&el, icons::EYE_OFF, &s.shara2e7_hide_slide);
                    }
                });
            }
            if let Some(el) = by_id("shara2e7PresentBtn") {
                set_flag(&el, "disabled", no_slides);
            }
            if let Some(el) = by_id("shara2e7AddSlide") {
                set_flag(&el, "disabled", !editing);
            }
            for id in [
                "shara2e7DuplicateSlide",
                "shara2e7ToggleHideSlide",
                "shara2e7AddShape",
            ] {
                if let Some(el) = by_id(id) {
                    set_flag(&el, "disabled", !has_slide);
                }
            }
            if let Some(el) = by_id("shara2e7DeleteSlide") {
                set_flag(&el, "disabled", !can_del_slide);
            }
            for id in [
                "shara2e7NudgeRight",
                "shara2e7ResizeLarger",
                "shara2e7Rotate15",
                "shara2e7DeleteShape",
            ] {
                if let Some(el) = by_id(id) {
                    set_flag(&el, "disabled", !has_shape);
                }
            }
            if let Some(el) = by_id("shara2e7EditText") {
                set_flag(&el, "disabled", !can_text);
            }
            if let Some(el) = by_id("shara2e7NotesInput") {
                set_flag(&el, "disabled", !can_notes);
            }
            strings.with(|s| scene_format::sync(&d, st, s));
            if let Some(el) = by_id("shara2e7Undo") {
                set_flag(&el, "disabled", !can_undo && !st.has_rejected_text());
            }
            if let Some(el) = by_id("shara2e7Redo") {
                set_flag(&el, "disabled", !can_redo);
            }

            if let Some(ta) =
                by_id("shara2e7NotesInput").and_then(|e| e.dyn_into::<HtmlTextAreaElement>().ok())
            {
                if ta.value() != in_field(&st.notes.text) {
                    ta.set_value(&st.notes.text);
                }
            }

            let slides = st
                .summary
                .as_ref()
                .map(|x| x.slides.clone())
                .unwrap_or_default();
            let s_sig = (
                loc,
                editing,
                st.active_slide,
                slides
                    .iter()
                    .map(|sl| (sl.id, sl.hidden, sl.rtl, sl.title.clone()))
                    .collect::<Vec<_>>(),
            );
            if *slides_sig.borrow() != s_sig {
                *slides_sig.borrow_mut() = s_sig;
                if let Some(ul) = by_id("shara2e7SlideList") {
                    let (up_lbl, down_lbl, hidden_badge) = strings.with(|s| {
                        (
                            s.pdf_move_earlier.clone(),
                            s.pdf_move_later.clone(),
                            s.shara2e7_slide_hidden_badge.clone(),
                        )
                    });
                    // Changing selection, locale or editing mode rebuilds the controls.
                    // Move the existing bitmap with its slide instead of blanking it.
                    let previews: Vec<_> = slides
                        .iter()
                        .map(|slide| by_id(&format!("slide-thumb-{}", slide.id)))
                        .collect();
                    let total = slides.len();
                    let focused = d
                        .active_element()
                        .and_then(|el| {
                            el.closest("#shara2e7SlideList [data-slide-id]")
                                .ok()
                                .flatten()
                        })
                        .and_then(|el| el.get_attribute("data-slide-id"));
                    slide_listeners.update_value(|bag| {
                        bag.clear();
                        ul.set_text_content(None);
                        for (idx, (slide, preview)) in slides.into_iter().zip(previews).enumerate()
                        {
                            let sid = slide.id;
                            let is_active = st.active_slide == Some(sid);
                            let num = format_localized_count(loc, idx + 1);
                            let title = if slide.title.is_empty() {
                                format!("#{num}")
                            } else {
                                slide.title
                            };

                            let li_cls = if is_active {
                                "pdf-org-item slide-sorter-item active"
                            } else {
                                "pdf-org-item slide-sorter-item"
                            };
                            let li = mk(&d, "li", li_cls, "");
                            attr(&li, "role", "listitem");
                            attr(&li, "data-slide-id", &sid.to_string());
                            attr(&li, "data-slide-index", &idx.to_string());
                            attr(&li, "data-slide-hidden", &slide.hidden.to_string());

                            let twrap = mk(&d, "div", "slide-thumb-wrap", "");
                            attr(&twrap, "dir", "ltr");
                            let tcv = preview.unwrap_or_else(|| {
                                let canvas = mk(
                                    &d,
                                    "canvas",
                                    "slide-thumb-canvas",
                                    &format!("slide-thumb-{sid}"),
                                );
                                attr(&canvas, "width", "160");
                                attr(&canvas, "height", "90");
                                canvas
                            });
                            let _ = twrap.append_child(&tcv);

                            let head = mk(&d, "div", "pdf-org-head", "");
                            let sel_btn = mk_btn(
                                &d,
                                bag,
                                "btn btn-ghost btn-xs slide-select-btn",
                                "",
                                move || emit_select(sid),
                            );
                            attr(&sel_btn, "aria-pressed", &is_active.to_string());
                            let bdi_num = mk(&d, "bdi", "slide-counter", "");
                            set_text(&bdi_num, &num);
                            attr(&sel_btn, "aria-label", &format!("{num} · {title}"));
                            let _ = sel_btn.append_child(&bdi_num);
                            let _ = sel_btn.append_child(&twrap);
                            if editing {
                                attr(&sel_btn, "draggable", "true");
                                attr(&sel_btn, "aria-keyshortcuts", "Alt+ArrowUp Alt+ArrowDown");
                                bag.on(&sel_btn, "dragstart", move |_| {
                                    dragging.set_value(Some(sid))
                                });
                                bag.on(&sel_btn, "dragend", move |_| dragging.set_value(None));
                                bag.on(&li, "dragover", move |ev| {
                                    if dragging.get_value().is_some() {
                                        ev.prevent_default();
                                    }
                                });
                                bag.on(&li, "drop", move |ev| {
                                    if let Some(slide) = dragging.get_value() {
                                        ev.prevent_default();
                                        dragging.set_value(None);
                                        if slide != sid {
                                            emit_op(SceneOp::MoveSlide {
                                                slide,
                                                to_index: idx as u32,
                                            });
                                        }
                                    }
                                });
                                bag.on(&sel_btn, "keydown", move |ev| {
                                    let Some(k) = ev.dyn_ref::<web_sys::KeyboardEvent>() else {
                                        return;
                                    };
                                    if !k.alt_key() {
                                        return;
                                    }
                                    let op = deck.with_untracked(|x| match k.key().as_str() {
                                        "ArrowUp" => move_slide_earlier(x.summary.as_ref()?, sid),
                                        "ArrowDown" => move_slide_later(x.summary.as_ref()?, sid),
                                        _ => None,
                                    });
                                    if let Some(op) = op {
                                        k.prevent_default();
                                        emit_op(op);
                                    }
                                });
                            }
                            let _ = head.append_child(&sel_btn);
                            if slide.hidden {
                                let badge = mk(
                                    &d,
                                    "span",
                                    "state-icon slide-hidden-badge",
                                    &format!("slide-hidden-{sid}"),
                                );
                                attr(&badge, "role", "img");
                                attr(&badge, "tabindex", "0");
                                with_tip(&d, &head, &badge);
                                dress(&badge, icons::EYE_OFF, &hidden_badge);
                            }
                            let _ = li.append_child(&head);

                            let acts = mk(&d, "div", "pdf-org-actions", "");
                            let up_id = format!("slide-earlier-{sid}");
                            let b_up = icon_btn(&d, bag, &acts, BTN_SEC, &up_id, move || {
                                let op = deck.with_untracked(|x| {
                                    move_slide_earlier(x.summary.as_ref()?, sid)
                                });
                                if let Some(op) = op {
                                    emit_op(op);
                                }
                            });
                            attr(&b_up, "data-slide-move-earlier", &sid.to_string());
                            set_flag(&b_up, "disabled", !editing || idx == 0);
                            dress(&b_up, icons::ARROW_UP, &up_lbl);
                            let down_id = format!("slide-later-{sid}");
                            let b_dn = icon_btn(&d, bag, &acts, BTN_SEC, &down_id, move || {
                                let op = deck
                                    .with_untracked(|x| move_slide_later(x.summary.as_ref()?, sid));
                                if let Some(op) = op {
                                    emit_op(op);
                                }
                            });
                            attr(&b_dn, "data-slide-move-later", &sid.to_string());
                            set_flag(&b_dn, "disabled", !editing || idx + 1 >= total);

                            dress(&b_dn, icons::ARROW_DOWN, &down_lbl);
                            if editing && total > 1 {
                                let menu = mk(&d, "details", "item-menu", "");
                                let toggle = mk(&d, "summary", "", "");
                                attr(&toggle, "aria-label", &format!("{up_lbl} / {down_lbl}"));
                                set_text(&toggle, "⋯");
                                let _ = menu.append_child(&toggle);
                                let _ = menu.append_child(&acts);
                                let _ = li.append_child(&menu);
                            }
                            let _ = ul.append_child(&li);
                        }
                    });
                    if let Some(id) = focused {
                        if let Ok(Some(btn)) = ul
                            .query_selector(&format!(r#"[data-slide-id="{id}"] .slide-select-btn"#))
                        {
                            if let Some(btn) = btn.dyn_ref::<HtmlElement>() {
                                let _ = btn.focus();
                            }
                        }
                    }
                    last_window.set_value(None);
                }
            }
            refresh_previews();

            let shapes = st
                .active_slide_detail()
                .map(|x| x.shapes.clone())
                .unwrap_or_default();
            let sh_sig = (
                loc,
                st.selected_shape,
                shapes
                    .iter()
                    .map(|sh| (sh.id, sh.rtl, sh.text.clone(), sh.name.clone(), sh.bounds))
                    .collect::<Vec<_>>(),
            );
            if *shapes_sig.borrow() != sh_sig {
                *shapes_sig.borrow_mut() = sh_sig;
                if let Some(ul) = by_id("shara2e7ShapeList") {
                    let focused = focused_entry(&ul, &["data-shape-id"]);
                    shape_listeners.update_value(|bag| {
                        bag.clear();
                        ul.set_text_content(None);
                        let names = list_names(&shapes, loc == Locale::Ar);
                        for (sh, label) in shapes.iter().zip(names) {
                            let is_sel = st.selected_shape == Some(sh.id);
                            let li = mk(
                                &d,
                                "li",
                                if is_sel {
                                    "pdf-org-item active"
                                } else {
                                    "pdf-org-item"
                                },
                                "",
                            );
                            attr(&li, "data-shape-id", &sh.id.to_string());
                            set_flag(&li, "data-no-text", sh.name.is_some());
                            let sid = sh.id;
                            let b = mk_btn(
                                &d,
                                bag,
                                "btn btn-ghost btn-xs scene-outline-btn",
                                "",
                                move || {
                                    on_select_shape.with_value(|f| f(sid));
                                },
                            );
                            on_f2(bag, &b, move || {
                                on_select_shape.with_value(|f| f(sid));
                                on_edit_text.with_value(|f| f());
                            });
                            attr(&b, "aria-pressed", &is_sel.to_string());
                            append_name(&d, &b, &label);
                            let _ = li.append_child(&b);
                            let _ = ul.append_child(&li);
                        }
                    });
                    if let Some(entry) = focused {
                        focus_entry(&ul, &entry);
                    }
                }
            }
            [
                outgrown || editing && (can_undo || st.has_rejected_text()),
                editing && can_redo,
            ]
        });
        if !deck.with_untracked(|st| st.presenter.is_presenting()) {
            step_keys::leave_what_is_off(&d);
        }
        step_keys::go_on(deck, steps, emit_op);
    });

    view! { <div node_ref=host_ref></div> }
}

/// Icons and names of the show controls the console and the inline view share.
fn dress_show_controls(d: &Document, view: &str, blank: BlankMode, s: &LocaleStrings) {
    let black = if blank == BlankMode::Black {
        (icons::EYE, &s.present_unblank)
    } else {
        (icons::SCREEN_BLACK, &s.present_blank)
    };
    let white = if blank == BlankMode::White {
        (icons::EYE, &s.present_unblank)
    } else {
        (icons::SCREEN_WHITE, &s.present_white)
    };
    for (name, (icon, text)) in [
        ("PrevBtn", (icons::NEXT, &s.present_prev)),
        ("NextBtn", (icons::NEXT, &s.present_next)),
        ("BlankBtn", black),
        ("WhiteBtn", white),
        ("FullscreenBtn", (icons::FULLSCREEN, &s.present_fullscreen)),
        ("EndBtn", (icons::STOP, &s.present_end)),
    ] {
        if let Some(el) = d.get_element_by_id(&format!("{view}{name}")) {
            dress(&el, icon, text);
        }
    }
}

/// After a fault the show waits for Resume, so the other show controls are off.
fn hold_show_controls(d: &Document, view: &str, hold: bool) {
    for name in ["PrevBtn", "NextBtn", "PauseBtn", "BlankBtn", "WhiteBtn"] {
        if let Some(el) = d.get_element_by_id(&format!("{view}{name}")) {
            set_flag(&el, "disabled", hold);
        }
    }
}

/// Show the picture in the box of the next slide when it is the one of `next`, and until
/// then that it is loading. Called when the slide changes and when a picture was drawn.
pub fn mark_next_slide(next: Option<u64>) {
    let by_id = |id: &str| doc()?.get_element_by_id(id);
    let (Some(canvas), Some(loading)) =
        (by_id("presenterNextCanvas"), by_id("presenterNextLoading"))
    else {
        return;
    };
    let next = next.map(|slide| slide.to_string());
    let drawn = next.is_some() && canvas.get_attribute("data-slide") == next;
    set_flag(&canvas, "hidden", !drawn);
    set_flag(&loading, "hidden", drawn || next.is_none());
}

/// Presenter console shown strictly in the presenter window (never in `/#audience` or inline fallback).
#[component]
pub fn PresenterConsoleView(
    deck: RwSignal<Shara2e7EditorState>,
    locale: ReadSignal<Locale>,
    strings: Memo<LocaleStrings>,
    elapsed_ms: ReadSignal<u64>,
    on_action: LocalCb<PresentKeyAction>,
    on_resume_recovery: LocalVoidCb,
    on_request_fullscreen: LocalVoidCb,
) -> impl IntoView {
    let host_ref = NodeRef::<Div>::new();
    let listeners = StoredValue::new_local(Listeners::default());
    on_cleanup(move || listeners.update_value(Listeners::clear));
    let emit_action = move |act: PresentKeyAction| on_action.with_value(|f| f(act));
    let mounted = Rc::new(RefCell::new(false));

    Effect::new(move |_| {
        let Some(host) = host_ref.get() else {
            return;
        };
        let Some(d) = doc() else {
            return;
        };
        if !*mounted.borrow() {
            *mounted.borrow_mut() = true;
            listeners.update_value(|bag| {
                let sec = mk(&d, "section", "presenter-console", "presenterConsole");
                attr(&sec, "role", "region");
                attr(&sec, "tabindex", "0");

                let (rec, _) = mk_banner(
                    &d,
                    "pdf-banner pdf-banner-error",
                    "presenterRecoveringBanner",
                    "alert",
                );
                icon_btn(&d, bag, &rec, BTN_PRI, "presenterResumeBtn", move || {
                    on_resume_recovery.with_value(|f| f())
                });
                let _ = sec.append_child(&rec);

                let grid = mk(&d, "div", "presenter-grid", "");
                let scol = mk(&d, "div", "presenter-stage-col", "");
                let cframe = mk(&d, "div", "presenter-canvas-frame", "");
                attr(&cframe, "dir", "ltr");
                let ccv = mk(
                    &d,
                    "canvas",
                    "presenter-current-canvas",
                    "presenterCurrentCanvas",
                );
                let _ = cframe.append_child(&ccv);
                let _ = scol.append_child(&cframe);

                let ctrls = mk(&d, "div", "presenter-controls", "presenterControls");
                attr(&ctrls, "role", "toolbar");
                for (id, cls, act) in [
                    ("presenterPrevBtn", BTN_PREV, PresentKeyAction::Prev),
                    ("presenterNextBtn", BTN_PRI, PresentKeyAction::Next),
                    ("presenterPauseBtn", BTN_SEC, PresentKeyAction::TogglePause),
                    ("presenterBlankBtn", BTN_SEC, PresentKeyAction::ToggleBlank),
                    ("presenterWhiteBtn", BTN_SEC, PresentKeyAction::ToggleWhite),
                ] {
                    icon_btn(&d, bag, &ctrls, cls, id, move || emit_action(act));
                }
                icon_btn(
                    &d,
                    bag,
                    &ctrls,
                    BTN_SEC,
                    "presenterFullscreenBtn",
                    move || {
                        if let Some(note) =
                            doc().and_then(|d| d.get_element_by_id("presenterFullscreenNote"))
                        {
                            set_flag(&note, "hidden", false);
                        }
                        on_request_fullscreen.with_value(|f| f())
                    },
                );
                icon_btn(&d, bag, &ctrls, BTN_SEC, "presenterEndBtn", move || {
                    emit_action(PresentKeyAction::End)
                });
                let timer = mk(&d, "span", "presenter-timer", "presenterTimer");
                attr(&timer, "dir", "ltr");
                let _ = ctrls.append_child(&timer);
                let _ = scol.append_child(&ctrls);
                let (note, _) = mk_banner(&d, "pdf-banner", "presenterFullscreenNote", "status");
                let _ = scol.append_child(&note);
                let _ = grid.append_child(&scol);

                let side = mk(&d, "aside", "presenter-side-col", "");
                let ncard = mk(&d, "div", "presenter-next-card", "");
                let ntitle = mk(&d, "div", "pdf-organizer-title", "presenterNextTitle");
                let nframe = mk(&d, "div", "presenter-next-frame", "");
                attr(&nframe, "dir", "ltr");
                let ncv = mk(&d, "canvas", "presenter-next-canvas", "presenterNextCanvas");
                let loading = mk(&d, "div", "presenter-next-loading", "presenterNextLoading");
                let end_card = mk(&d, "div", "presenter-end-card", "presenterEndOfShow");
                set_flag(&end_card, "hidden", true);
                let _ = nframe.append_child(&ncv);
                let _ = nframe.append_child(&loading);
                let _ = nframe.append_child(&end_card);
                let _ = ncard.append_child(&ntitle);
                let _ = ncard.append_child(&nframe);
                let _ = side.append_child(&ncard);

                let notes_card = mk(&d, "div", "presenter-notes-card", "presenterNotesSection");
                let nh = mk(&d, "h3", "pdf-organizer-title", "presenterNotesHeading");
                let nbody = mk(&d, "div", "presenter-notes-body", "presenterNotes");
                attr(&nbody, "dir", "auto");
                let _ = notes_card.append_child(&nh);
                let _ = notes_card.append_child(&nbody);
                let _ = side.append_child(&notes_card);
                let _ = grid.append_child(&side);
                let _ = sec.append_child(&grid);
                let _ = host.append_child(&sec);
            });
        }

        let by_id = |id: &str| d.get_element_by_id(id);
        let loc = locale.get();
        let ms = elapsed_ms.get();
        if let Some(el) = by_id("presenterTimer") {
            set_text(&el, &format_elapsed_timer(loc, ms));
        }

        deck.with(|st| {
            let p = &st.presenter;
            if let Some(sec) = by_id("presenterConsole") {
                attr(&sec, "data-present-state", p.state().as_str());
                attr(
                    &sec,
                    "data-present-slide",
                    &p.current_slide_id()
                        .map_or_else(String::new, |id| id.to_string()),
                );
                attr(&sec, "data-present-blanked", &p.is_blanked().to_string());
                attr(&sec, "data-present-blank-mode", p.blank_mode().as_str());
                attr(
                    &sec,
                    "data-present-end-card",
                    &p.is_at_end_card().to_string(),
                );
                attr(&sec, "data-fallback-reason", p.fallback_reason().as_str());
            }
            if let Some(rec) = by_id("presenterRecoveringBanner") {
                set_flag(&rec, "hidden", p.state() != PresentState::Recovering);
            }
            let has_next = p.next_slide_id().is_some();
            // The picture of another slide is not shown as the next one.
            mark_next_slide(p.next_slide_id());
            if let Some(ec) = by_id("presenterEndOfShow") {
                set_flag(&ec, "hidden", has_next);
            }
            if let Some(nb) = by_id("presenterNotes") {
                let txt = st
                    .active_slide_detail()
                    .map_or("", |det| det.notes.as_str());
                set_text(&nb, txt);
            }
            strings.with(|s| {
                if let Some(el) = by_id("presenterConsole") {
                    attr(&el, "aria-label", &s.present_console_label);
                }
                if let Some(span) =
                    by_id("presenterRecoveringBanner").and_then(|b| b.first_element_child())
                {
                    let msg = if p.fallback_reason() == SceneFallbackReason::PopupClosed {
                        s.present_popup_closed_notice.as_str()
                    } else {
                        s.present_recovering_notice.as_str()
                    };
                    set_text(&span, msg);
                }
                if let Some(span) =
                    by_id("presenterFullscreenNote").and_then(|b| b.first_element_child())
                {
                    set_text(&span, &s.present_fullscreen_hint);
                }
                let pause = if p.state() == PresentState::Paused {
                    ("presenterPauseBtn", icons::PLAY, s.present_resume.as_str())
                } else {
                    ("presenterPauseBtn", icons::PAUSE, s.present_pause.as_str())
                };
                dress_all(
                    &d,
                    &[
                        ("presenterResumeBtn", icons::PLAY, &s.present_resume),
                        pause,
                    ],
                );
                dress_show_controls(&d, "presenter", p.blank_mode(), s);
                for (id, txt) in [
                    ("presenterNextTitle", s.present_next_preview.as_str()),
                    ("presenterNextLoading", s.present_next_loading.as_str()),
                    ("presenterEndOfShow", s.present_end_of_show.as_str()),
                    ("presenterNotesHeading", s.presenter_notes.as_str()),
                ] {
                    if let Some(el) = by_id(id) {
                        set_text(&el, txt);
                    }
                }
            });
            hold_show_controls(&d, "presenter", !p.can_navigate());
        });
    });

    view! { <div node_ref=host_ref></div> }
}

/// Inline audience-only fallback mounted when popup or fullscreen is denied.
/// Private presenter DOM and speaker notes are completely unmounted while this view is active.
#[component]
pub fn InlineAudienceView(
    deck: RwSignal<Shara2e7EditorState>,
    strings: Memo<LocaleStrings>,
    on_action: LocalCb<PresentKeyAction>,
    on_resume_recovery: LocalVoidCb,
    on_request_fullscreen: LocalVoidCb,
) -> impl IntoView {
    let host_ref = NodeRef::<Div>::new();
    let listeners = StoredValue::new_local(Listeners::default());
    on_cleanup(move || listeners.update_value(Listeners::clear));
    let emit_action = move |act: PresentKeyAction| on_action.with_value(|f| f(act));
    let mounted = Rc::new(RefCell::new(false));

    Effect::new(move |_| {
        let Some(host) = host_ref.get() else {
            return;
        };
        let Some(d) = doc() else {
            return;
        };
        if !*mounted.borrow() {
            *mounted.borrow_mut() = true;
            listeners.update_value(|bag| {
                let sec = mk(&d, "section", "inline-audience-view", "inlineAudienceView");
                attr(&sec, "role", "region");
                attr(&sec, "tabindex", "0");

                let (notice, _) = mk_banner(&d, "pdf-banner", "inlineAudienceNotice", "status");
                set_flag(&notice, "hidden", false);
                let _ = sec.append_child(&notice);

                let (rec, _) = mk_banner(
                    &d,
                    "pdf-banner pdf-banner-error",
                    "inlineAudienceRecoveringBanner",
                    "alert",
                );
                icon_btn(
                    &d,
                    bag,
                    &rec,
                    BTN_PRI,
                    "inlineAudienceResumeBtn",
                    move || on_resume_recovery.with_value(|f| f()),
                );
                let _ = sec.append_child(&rec);

                let stage = mk(
                    &d,
                    "div",
                    "audience-stage inline-audience-stage",
                    "inlineAudienceStage",
                );
                attr(&stage, "dir", "ltr");
                let cv = mk(&d, "canvas", "audience-canvas", "inlineAudienceCanvas");
                let ov = mk(&d, "div", "audience-overlay", "inlineAudienceBlankOverlay");
                attr(&ov, "role", "status");
                set_flag(&ov, "hidden", true);
                let _ = stage.append_child(&cv);
                let _ = stage.append_child(&ov);
                let _ = sec.append_child(&stage);

                let ctrls = mk(&d, "div", "presenter-controls", "inlineAudienceControls");
                attr(&ctrls, "role", "toolbar");
                for (id, cls, act) in [
                    ("inlineAudiencePrevBtn", BTN_PREV, PresentKeyAction::Prev),
                    ("inlineAudienceNextBtn", BTN_PRI, PresentKeyAction::Next),
                    (
                        "inlineAudienceBlankBtn",
                        BTN_SEC,
                        PresentKeyAction::ToggleBlank,
                    ),
                    (
                        "inlineAudienceWhiteBtn",
                        BTN_SEC,
                        PresentKeyAction::ToggleWhite,
                    ),
                ] {
                    icon_btn(&d, bag, &ctrls, cls, id, move || emit_action(act));
                }
                icon_btn(
                    &d,
                    bag,
                    &ctrls,
                    BTN_SEC,
                    "inlineAudienceFullscreenBtn",
                    move || on_request_fullscreen.with_value(|f| f()),
                );
                icon_btn(
                    &d,
                    bag,
                    &ctrls,
                    BTN_SEC,
                    "inlineAudienceEndBtn",
                    move || emit_action(PresentKeyAction::End),
                );
                let _ = sec.append_child(&ctrls);
                let _ = host.append_child(&sec);
            });
        }

        let by_id = |id: &str| d.get_element_by_id(id);
        deck.with(|st| {
            let p = &st.presenter;
            let is_white = p.blank_mode() == BlankMode::White;
            let hide_cv = p.is_blanked() || p.is_at_end_card();
            if let Some(sec) = by_id("inlineAudienceView") {
                attr(&sec, "data-present-state", p.state().as_str());
                attr(
                    &sec,
                    "data-present-slide",
                    &p.current_slide_id()
                        .map_or_else(String::new, |id| id.to_string()),
                );
                attr(&sec, "data-present-blanked", &p.is_blanked().to_string());
                attr(&sec, "data-present-blank-mode", p.blank_mode().as_str());
                attr(&sec, "data-fallback-reason", p.fallback_reason().as_str());
            }
            if let Some(rec) = by_id("inlineAudienceRecoveringBanner") {
                set_flag(&rec, "hidden", p.state() != PresentState::Recovering);
            }
            if let Some(stage) = by_id("inlineAudienceStage") {
                stage.set_class_name(if is_white {
                    "audience-stage inline-audience-stage audience-white"
                } else {
                    "audience-stage inline-audience-stage"
                });
            }
            if let Some(cv) = by_id("inlineAudienceCanvas") {
                set_flag(&cv, "hidden", hide_cv);
            }
            if let Some(ov) = by_id("inlineAudienceBlankOverlay") {
                set_flag(&ov, "hidden", !hide_cv);
                ov.set_class_name(if is_white {
                    "audience-overlay audience-overlay-white"
                } else {
                    "audience-overlay"
                });
            }
            strings.with(|s| {
                if let Some(el) = by_id("inlineAudienceView") {
                    attr(&el, "aria-label", &s.audience_view_label);
                }
                if let Some(span) =
                    by_id("inlineAudienceNotice").and_then(|b| b.first_element_child())
                {
                    set_text(&span, &s.present_inline_fallback_notice);
                }
                if let Some(span) =
                    by_id("inlineAudienceRecoveringBanner").and_then(|b| b.first_element_child())
                {
                    set_text(&span, &s.present_recovering_notice);
                }
                if let Some(ov) = by_id("inlineAudienceBlankOverlay") {
                    let msg = if p.is_at_end_card() {
                        s.present_end_of_show.as_str()
                    } else if is_white {
                        ""
                    } else {
                        s.audience_blanked.as_str()
                    };
                    set_text(&ov, msg);
                }
                dress_all(
                    &d,
                    &[("inlineAudienceResumeBtn", icons::PLAY, &s.present_resume)],
                );
                dress_show_controls(&d, "inlineAudience", p.blank_mode(), s);
            });
            hold_show_controls(&d, "inlineAudience", !p.can_navigate());
        });
    });

    view! { <div node_ref=host_ref></div> }
}

fn sync_attached(parent: &Element, child: &Element, show: bool) {
    let attached = child.parent_element().as_ref() == Some(parent);
    if show && !attached {
        let _ = parent.append_child(child);
    } else if !show && attached {
        let _ = parent.remove_child(child);
    }
}

fn set_css(el: &Element, prop: &str, val: &str) {
    if let Some(html) = el.dyn_ref::<HtmlElement>() {
        let _ = html.style().set_property(prop, val);
    }
}

/// The canvas the diagram or slide is drawn on.
fn scene_canvas() -> Option<HtmlCanvasElement> {
    doc()?
        .get_element_by_id(CANVAS_ID)?
        .dyn_into::<HtmlCanvasElement>()
        .ok()
}

/// Size of the deck's slides in page units.
pub fn slide_size(deck: &Shara2e7EditorState) -> (f32, f32) {
    let size = |bits: Option<u32>, fallback: f32| {
        bits.map(f32::from_bits)
            .filter(|v| *v > 0.0)
            .unwrap_or(fallback)
    };
    let sum = deck.summary.as_ref();
    (
        size(sum.map(|s| s.width_bits), 960.0),
        size(sum.map(|s| s.height_bits), 540.0),
    )
}

/// The diagram or deck a pointer works on.
#[derive(Clone, Copy)]
pub struct SceneSurface {
    pub is_rosoom: RwSignal<bool>,
    pub is_shara2e7: RwSignal<bool>,
    pub rosoom: RwSignal<RosoomEditorState>,
    pub deck: RwSignal<Shara2e7EditorState>,
    /// Send what was typed: `true` now, `false` when it is its turn.
    pub commit: LocalCb<bool>,
    /// The finger that is down is on the shape that was already selected.
    pub tapped: StoredValue<bool>,
    /// The item whose text is in the field. An input method can finish a word after
    /// another item was selected: that word is not for the other one.
    pub holds: StoredValue<Option<SceneTarget>>,
    /// The caret came from the entry in the list of shapes, and goes back there.
    pub from_list: StoredValue<bool>,
    /// The fingers on a diagram and where they are. Two of them pinch: they zoom the page
    /// and move it.
    pub fingers: StoredValue<Vec<(i32, f32, f32)>>,
    /// The arrow key that is held down on a diagram.
    pub held: StoredValue<HeldKey>,
}

/// Where a finger is on the canvas.
pub fn finger_place(ev: &PointerEvent) -> Option<(f32, f32)> {
    let rect = scene_canvas()?.get_bounding_client_rect();
    Some((
        ev.client_x() as f32 - rect.left() as f32,
        ev.client_y() as f32 - rect.top() as f32,
    ))
}

/// The field over a shape or connector in which its text is typed.
const TEXT_ID: &str = "sceneText";
/// How far from the line of a connector a press still means it, in CSS pixels.
const EDGE_REACH_PX: f32 = 12.0;

fn text_area() -> Option<HtmlTextAreaElement> {
    doc()?.get_element_by_id(TEXT_ID)?.dyn_into().ok()
}

/// The event happened in the text being typed, which looks after itself.
pub fn is_in_scene_text(ev: &Event) -> bool {
    ev.target()
        .and_then(|t| t.dyn_into::<Element>().ok())
        .and_then(|el| el.closest(".scene-text").ok().flatten())
        .is_some()
}

/// A press on an object takes it to what is selected in the diagram, or out of it.
fn adds(rosoom: RwSignal<RosoomEditorState>, ev: &MouseEvent) -> bool {
    ev.shift_key() || ev.ctrl_key() || ev.meta_key() || rosoom.with_untracked(|st| st.several)
}

/// The event happened on the frame around the selection.
fn is_on_frame(ev: &Event) -> bool {
    ev.target()
        .and_then(|t| t.dyn_into::<Element>().ok())
        .is_some_and(|el| el.has_attribute("data-edge"))
}

impl SceneSurface {
    /// The edit `moves` of the arrow key in `ev`, as a part of what it did before if it is
    /// still held.
    pub fn arrow(&self, ev: &KeyboardEvent, moves: SceneOp) -> SceneOp {
        let mut held = self.held.get_value();
        let op = held.press(&ev.key(), ev.repeat(), ev.time_stamp(), moves);
        self.held.set_value(held);
        op
    }

    /// Hear of all that ends what a held arrow key does. Handles keep their events to
    /// themselves, so the window hears of them first.
    fn watch_held_key(self, bag: &mut Listeners) {
        let let_go = move |_: Event| self.held.update_value(HeldKey::let_go);
        bag.on_window("pointerdown", true, let_go);
        // Here only the window itself: what is in it tells nobody that it has lost the focus.
        bag.on_window("blur", false, let_go);
        bag.on_window("visibilitychange", false, let_go);
        bag.on_window("keydown", true, move |ev| {
            // A browser that fills in a field sends one without a key.
            if let Some(ev) = ev.dyn_ref::<KeyboardEvent>() {
                self.held.update_value(|held| held.hear(&ev.key()));
            }
        });
    }

    fn change_text(&self, change: &dyn Fn(&mut TextDraft)) {
        if self.is_rosoom.get_untracked() {
            self.rosoom.update(|st| change(&mut st.label));
        } else {
            self.deck.update(|st| change(&mut st.shape_text));
        }
    }

    /// The user went to the text that is selected, so the keys are for it now.
    fn chosen(&self) {
        if self.rosoom.with_untracked(RosoomEditorState::came_back) {
            self.rosoom.update(RosoomEditorState::chosen);
        }
        if self.deck.with_untracked(Shara2e7EditorState::came_back) {
            self.deck.update(Shara2e7EditorState::chosen);
        }
    }

    fn selected(&self) -> Option<SceneTarget> {
        if self.is_rosoom.get_untracked() {
            self.rosoom.with_untracked(|st| st.selected)
        } else {
            self.deck.with_untracked(Shara2e7EditorState::selected)
        }
    }

    /// The item whose text is in the field, and where on the screen it is: its box and its
    /// turn. The text itself may be elsewhere, which only the engine knows.
    fn text_place(&self) -> Option<(SceneTarget, SceneRect, f32)> {
        let target = self.holds.get_value()?;
        let (rect, deg) = match target {
            SceneTarget::Node { node, .. } => self.rosoom.with_untracked(|st| {
                let mut nodes = st.active_page_summary()?.nodes.iter();
                let node = nodes.find(|n| n.id == node)?;
                let rect = st.transform.rect_to_screen(node.bounds).ok()?;
                Some((rect, node.angle.degrees()))
            }),
            SceneTarget::Edge { edge, .. } => self.rosoom.with_untracked(|st| {
                let mut edges = st.active_page_summary()?.edges.iter();
                let points = &edges.find(|e| e.id == edge)?.points;
                let (a, b) = (
                    points.get(points.len().saturating_sub(1) / 2)?,
                    points.get(points.len() / 2)?,
                );
                let middle = [(a.x() + b.x()) / 2.0, (a.y() + b.y()) / 2.0];
                let dot = SceneRect::new(middle[0], middle[1], 1.0, 1.0).ok()?;
                let at = st.transform.rect_to_screen(dot).ok()?;
                let (w, h) = (10.0 * PLAIN_PX, 2.0 * PLAIN_PX);
                let rect = SceneRect::new(at.x() - w / 2.0, at.y() - h / 2.0, w, h);
                Some((rect.ok()?, 0.0))
            }),
            SceneTarget::Shape { shape, .. } => self.deck.with_untracked(|st| {
                let mut shapes = st.active_slide_detail()?.shapes.iter();
                let shape = shapes.find(|s| s.id == shape)?;
                let (k, b) = (canvas_size().0 / slide_size(st).0, shape.bounds);
                let rect = SceneRect::new(b.x() * k, b.y() * k, b.w() * k, b.h() * k);
                Some((rect.ok()?, shape.angle.degrees()))
            }),
        }?;
        Some((target, rect, deg))
    }

    /// The field has the text of the selected item, not of one selected before.
    fn holds_selected(&self) -> bool {
        let holds = self.holds.get_value();
        holds.is_some() && holds == self.selected()
    }

    /// Put the caret in the text of the selected shape or connector, on the page. With
    /// `replace` the next key takes the place of the old text. The focus moves before
    /// this returns, so the key that asked for it is typed here too.
    pub fn edit_text(&self, replace: bool) -> bool {
        let can = if self.is_rosoom.get_untracked() {
            self.rosoom.with_untracked(|st| st.text_target().is_some())
        } else {
            self.is_shara2e7.get_untracked()
                && self.deck.with_untracked(|st| {
                    !st.presenter.is_presenting() && st.text_target().is_some()
                })
        };
        let Some(area) = text_area().filter(|_| can) else {
            return false;
        };
        self.chosen();
        self.change_text(&|draft| {
            if !draft.open {
                draft.open(replace);
            }
        });
        let text = if self.is_rosoom.get_untracked() {
            self.rosoom.with_untracked(|st| st.label.text.clone())
        } else {
            self.deck.with_untracked(|st| st.shape_text.text.clone())
        };
        if let Some(frame) = area.parent_element() {
            set_flag(&frame, "hidden", false);
        }
        let text = in_field(&text);
        if area.value() != text {
            area.set_value(&text);
        }
        self.holds.set_value(self.selected());
        let before = doc().and_then(|d| d.active_element());
        if before.as_ref() != Some(area.as_ref()) {
            let entry = before.and_then(|el| el.closest(".scene-outline-btn").ok().flatten());
            self.from_list.set_value(entry.is_some());
        }
        focus_in_place(&area);
        let end = text.encode_utf16().count() as u32;
        let _ = area.set_selection_range(if replace { 0 } else { end }, end);
        true
    }

    /// The caret left the text: what was typed is kept. When only the window lost the
    /// focus, the caret comes back with it.
    fn leave_text(&self) {
        let Some(area) = text_area().filter(|_| self.holds_selected()) else {
            return;
        };
        // A word still being composed ends here, whether or not the browser has said so.
        let text = area.value();
        self.change_text(&|draft| {
            draft.composing = false;
            draft.typed(text.clone());
        });
        self.commit.with_value(|f| f(true));
        if doc().is_some_and(|d| d.has_focus().unwrap_or(true)) {
            self.change_text(&TextDraft::close);
        }
    }

    /// Escape or Enter: the focus goes back to where the caret came from.
    fn finish_text(&self) {
        let entry = match self.selected().filter(|_| self.from_list.get_value()) {
            Some(SceneTarget::Node { node, .. }) => {
                format!("[data-target-kind=\"node\"][data-target-id=\"{node}\"]")
            }
            Some(SceneTarget::Edge { edge, .. }) => {
                format!("[data-target-kind=\"edge\"][data-target-id=\"{edge}\"]")
            }
            Some(SceneTarget::Shape { shape, .. }) => format!("[data-shape-id=\"{shape}\"]"),
            None => return focus_stage(),
        };
        let list = if self.is_rosoom.get_untracked() {
            "rosoomOutlineList"
        } else {
            "shara2e7ShapeList"
        };
        let list = doc().and_then(|d| d.get_element_by_id(list));
        if !list.is_some_and(|list| focus_entry(&list, &entry)) {
            focus_stage();
        }
    }

    /// Double-click: type in the shape or connector under the pointer.
    pub fn edit_at(&self, ev: &MouseEvent, save_text: impl Fn() -> bool) {
        let Some((point, scale)) = self.locate(ev) else {
            return;
        };
        let reach = EDGE_REACH_PX * scale;
        if self.is_rosoom.get_untracked() {
            if adds(self.rosoom, ev) {
                return;
            }
            let hit = self
                .rosoom
                .with_untracked(|st| st.target_at(point, reach, is_on_frame(ev)));
            if hit.is_none() || !leave_for_another(&save_text) {
                return;
            }
            self.rosoom.update(|st| st.select(hit));
        } else if self.is_shara2e7.get_untracked() {
            let hit = self
                .deck
                .with_untracked(|st| st.target_at(point, reach, is_on_frame(ev)));
            let hit = hit.map(|(_, shape)| shape);
            if hit.is_none() || !leave_for_another(&save_text) {
                return;
            }
            self.deck.update(|st| st.select_shape(hit));
        } else {
            return;
        }
        ev.prevent_default();
        self.edit_text(false);
    }

    /// Where `ev` is on the page, and how many page units one CSS pixel covers.
    fn locate(&self, ev: &MouseEvent) -> Option<(ScenePoint, f32)> {
        let rect = scene_canvas()?.get_bounding_client_rect();
        if rect.width() <= 0.0 || rect.height() <= 0.0 {
            return None;
        }
        let x = (f64::from(ev.client_x()) - rect.left()) as f32;
        let y = (f64::from(ev.client_y()) - rect.top()) as f32;
        if self.is_rosoom.get_untracked() {
            let screen = ScenePoint::new(x, y).ok()?;
            return self.rosoom.with_untracked(|st| {
                let point = st.transform.screen_to_page(screen).ok()?;
                Some((point, 1.0 / st.transform.zoom))
            });
        }
        let (w, h) = self.deck.with_untracked(slide_size);
        let (kx, ky) = (w / rect.width() as f32, h / rect.height() as f32);
        Some((ScenePoint::new(x * kx, y * ky).ok()?, kx))
    }

    fn gesture(&self) -> Option<Gesture> {
        self.rosoom
            .with_untracked(|st| st.gesture)
            .or_else(|| self.deck.with_untracked(|st| st.gesture))
    }

    /// A finger comes down, also on a handle. True for the second one, which turns a drag
    /// into a pinch: nothing comes of the drag.
    pub fn finger(&self, ev: &PointerEvent) -> bool {
        if ev.pointer_type() != "touch" || !self.is_rosoom.get_untracked() {
            return false;
        }
        let Some((x, y)) = finger_place(ev) else {
            return false;
        };
        let count = self.fingers.try_update_value(|fingers| {
            fingers.retain(|(id, _, _)| *id != ev.pointer_id());
            fingers.push((ev.pointer_id(), x, y));
            fingers.len()
        });
        let pinches = count.is_some_and(|count| count >= 2);
        if pinches {
            self.cancel(None);
        }
        pinches
    }

    /// A press that may start a drag: the main button of the first pointer, while no
    /// other pointer is dragging. A new press of the same pointer replaces a drag whose
    /// release never arrived.
    fn may_start(&self, ev: &PointerEvent) -> bool {
        ev.button() == 0
            && ev.is_primary()
            && self.gesture().is_none_or(|g| g.follows(ev.pointer_id()))
    }

    /// A press on the empty page after a text came back by itself: that item was not
    /// chosen, so it does not stay selected for the next key. A text the document
    /// refused does, and `save_text` says so.
    fn let_go(&self, save_text: impl Fn() -> bool) {
        let moved = self.rosoom.with_untracked(RosoomEditorState::came_back)
            || self.deck.with_untracked(Shara2e7EditorState::came_back);
        if !moved {
            return;
        }
        self.chosen();
        if save_text() {
            if self.is_rosoom.get_untracked() {
                self.rosoom.update(|st| st.select(None));
            } else {
                self.deck.update(|st| st.select_shape(None));
            }
        }
    }

    /// Press on the page: select the shape under the pointer and get ready to move it, or
    /// select the connector there. The frame of the selection reaches out of its shape, and
    /// takes hold of it where nothing else is: see [`RosoomEditorState::target_at`]. While
    /// its text is open the caret leaves the text, and the shape stays selected.
    /// `save_text` runs before the selection changes and can keep it from changing.
    pub fn press(&self, ev: &PointerEvent, save_text: impl Fn() -> bool) {
        if !self.may_start(ev) {
            return;
        }
        let Some((point, scale)) = self.locate(ev) else {
            return;
        };
        let id = Some(ev.pointer_id());
        let on_frame = is_on_frame(ev);
        // What was typed is sent before the drag begins, so it is the step before it.
        let leave = |same: bool| {
            self.tapped.set_value(same && ev.pointer_type() == "touch");
            if same {
                focus_stage();
            }
            same || leave_for_another(&save_text)
        };
        let reach = EDGE_REACH_PX * scale;
        if self.is_rosoom.get_untracked() {
            let hit = self
                .rosoom
                .with_untracked(|st| st.target_at(point, reach, on_frame));
            let Some(target) = hit else {
                return self.let_go(&save_text);
            };
            ev.prevent_default();
            if adds(self.rosoom, ev) {
                if leave(false) {
                    self.rosoom.update(|st| st.begin_toggle(target, point, id));
                }
                return;
            }
            let same = |st: &RosoomEditorState| st.selected == Some(target) && !st.has_several();
            if leave(self.rosoom.with_untracked(same)) {
                self.rosoom.update(|st| {
                    let _ = st.begin_drag(target, point, id);
                });
            }
        } else if self.is_shara2e7.get_untracked() {
            let hit = self
                .deck
                .with_untracked(|st| st.target_at(point, reach, on_frame));
            let Some((slide, shape)) = hit else {
                return self.let_go(&save_text);
            };
            ev.prevent_default();
            let same = self
                .deck
                .with_untracked(|st| st.selected_shape == Some(shape));
            if leave(same) {
                self.deck.update(|st| {
                    let _ = st.begin_drag(slide, shape, point, id);
                });
            }
        }
    }

    /// Press on one of the handles around the selection.
    fn press_handle(&self, ev: &PointerEvent, handle: Handle) {
        ev.prevent_default();
        ev.stop_propagation();
        if self.finger(ev) || !self.may_start(ev) {
            return;
        }
        let Some((point, _)) = self.locate(ev) else {
            return;
        };
        let id = Some(ev.pointer_id());
        // The caret leaves the text first: what was typed is the step before the drag.
        focus_stage();
        if self.is_rosoom.get_untracked() {
            self.rosoom.update(|st| {
                let Some(target @ SceneTarget::Node { page, node }) = st.selected else {
                    return;
                };
                let _ = match handle {
                    Handle::Resize(side) => st.begin_resize(target, side, point, id),
                    Handle::Rotate => st.begin_rotate(target, point, id),
                    Handle::Port(port) => {
                        st.begin_connect_drag(PortRef { page, node, port }, point, id)
                    }
                };
            });
        } else {
            self.deck.update(|st| {
                let (Some(slide), Some(shape)) = (st.active_slide, st.selected_shape) else {
                    return;
                };
                let _ = match handle {
                    Handle::Resize(side) => st.begin_resize(slide, shape, side, point, id),
                    Handle::Rotate => st.begin_rotate(slide, shape, point, id),
                    Handle::Port(_) => Ok(()),
                };
            });
        }
    }

    /// The pointer moved: only the one that started the drag counts.
    pub fn drag(&self, ev: &PointerEvent) {
        if !self.gesture().is_some_and(|g| g.follows(ev.pointer_id())) {
            return;
        }
        let Some((point, scale)) = self.locate(ev) else {
            return;
        };
        let input = |grid| DragInput {
            shift: ev.shift_key(),
            alt: ev.alt_key(),
            ctrl: ev.ctrl_key() || ev.meta_key(),
            grid,
            threshold: DRAG_THRESHOLD_PX * scale,
        };
        if self.is_rosoom.get_untracked() {
            self.rosoom.update(|st| {
                let _ = st.update_drag(point, input(st.snap_grid));
            });
        } else {
            self.deck.update(|st| {
                let _ = st.update_drag(point, input(st.snap_grid));
            });
        }
    }

    /// The pointer that started the drag was released: the edit to send, if any. A tap
    /// on the selected shape opens its text, as there is no F2 on a phone.
    pub fn release(&self, ev: &PointerEvent) -> Option<SceneOp> {
        let gesture = self.gesture().filter(|g| g.follows(ev.pointer_id()))?;
        let tapped = self.tapped.get_value() && !gesture.started;
        self.tapped.set_value(false);
        let op = if self.is_rosoom.get_untracked() {
            self.rosoom.try_update(RosoomEditorState::finish_drag)
        } else {
            self.deck.try_update(Shara2e7EditorState::finish_drag)
        };
        if tapped {
            self.edit_text(false);
        }
        let op = op.and_then(Result::ok).flatten();
        // A word finished during the drag is the step before it too.
        let typed = self.rosoom.with_untracked(|st| st.label.is_waiting())
            || self.deck.with_untracked(|st| st.shape_text.is_waiting());
        if op.is_some() && typed {
            self.commit.with_value(|send| send(true));
        }
        op
    }

    /// Put everything back: Escape, or a pointer the browser took away. Returns true
    /// when there was a drag to cancel.
    pub fn cancel(&self, pointer: Option<i32>) -> bool {
        let Some(gesture) = self.gesture() else {
            return false;
        };
        if pointer.is_some_and(|id| !gesture.follows(id)) {
            return false;
        }
        self.tapped.set_value(false);
        self.rosoom.update(RosoomEditorState::cancel_drag);
        self.deck.update(Shara2e7EditorState::cancel_drag);
        true
    }
}

/// Before another item is selected the caret leaves the text, while that text is still the
/// one its last word belongs to. False when the text has to stay.
fn leave_for_another(save_text: impl Fn() -> bool) -> bool {
    focus_stage();
    save_text()
}

/// Arrow keys move the selected shape once its page has the focus. The page must not
/// scroll away under the pointer.
fn focus_stage() {
    if let Some(stage) = doc().and_then(|d| d.get_element_by_id("pdfViewport")) {
        focus_in_place(&stage);
    }
}

/// Give `el` the focus without scrolling the page to it.
fn focus_in_place(el: &Element) {
    let options = js_sys::Object::new();
    let _ = js_sys::Reflect::set(&options, &"preventScroll".into(), &true.into());
    if let Some(focus) = js_sys::Reflect::get(el, &"focus".into())
        .ok()
        .and_then(|f| f.dyn_into::<js_sys::Function>().ok())
    {
        let _ = focus.call1(el, &options);
    }
}

/// The wheel over the frame of the selection does what it does over the canvas below.
fn wheel_over_canvas(ev: &Event) {
    let copy = js_sys::Reflect::get(ev, &"constructor".into())
        .ok()
        .and_then(|class| class.dyn_into::<js_sys::Function>().ok())
        .and_then(|class| {
            let args = js_sys::Array::of2(&ev.type_().into(), ev);
            js_sys::Reflect::construct(&class, &args).ok()
        })
        .and_then(|copy| copy.dyn_into::<Event>().ok());
    if let (Some(canvas), Some(copy)) = (scene_canvas(), copy) {
        if canvas.dispatch_event(&copy) == Ok(false) {
            ev.prevent_default();
        }
    }
}

/// What a handle around the selection does.
#[derive(Clone, Copy)]
enum Handle {
    Rotate,
    Resize(ResizeHandle),
    Port(ScenePort),
}

impl Handle {
    fn name(self, s: &LocaleStrings) -> String {
        let side = |x: i8, y: i8| {
            let vertical = match y {
                -1 => s.scene_top.as_str(),
                1 => s.scene_bottom.as_str(),
                _ => "",
            };
            let horizontal = match x {
                -1 => s.scene_left.as_str(),
                1 => s.scene_right.as_str(),
                _ => "",
            };
            let gap = if vertical.is_empty() || horizontal.is_empty() {
                ""
            } else {
                " "
            };
            format!("{vertical}{gap}{horizontal}")
        };
        match self {
            Self::Rotate => s.scene_rotate.clone(),
            Self::Resize(handle) => {
                let (x, y) = handle.axes();
                format!("{}: {}", s.scene_resize, side(x, y))
            }
            Self::Port(port) => {
                let (x, y) = match port {
                    ScenePort::North => (0, -1),
                    ScenePort::South => (0, 1),
                    ScenePort::East => (1, 0),
                    ScenePort::West => (-1, 0),
                    _ => (0, 0),
                };
                format!("{}: {}", s.scene_connect_from, side(x, y))
            }
        }
    }
}

const PORTS: [(ScenePort, &str); 4] = [
    (ScenePort::North, "North"),
    (ScenePort::South, "South"),
    (ScenePort::East, "East"),
    (ScenePort::West, "West"),
];

/// Interactive Rosoom/Shara2e7 selection handles, snap guides, and drag ghost overlays
/// rendered inside `#pdfViewport` via a single lightweight `web_sys` host.
#[component]
pub fn SceneCanvasOverlays(
    surface: SceneSurface,
    strings: Memo<LocaleStrings>,
    on_op: LocalCb<SceneOp>,
) -> impl IntoView {
    #[derive(Clone)]
    struct OverlayDom {
        /// One selection box with handles per editor: diagram, then slides.
        boxes: [Element; 2],
        tips: Element,
        guides_ov: Element,
        ghost_ov: Element,
        /// The frames of the other objects that are selected.
        also_ov: Element,
        handles: Vec<(Element, Element, Handle)>,
    }
    let host_ref = NodeRef::<Div>::new();
    let listeners = StoredValue::new_local(Listeners::default());
    let els: Rc<RefCell<Option<OverlayDom>>> = Rc::new(RefCell::new(None));

    on_cleanup(move || listeners.update_value(Listeners::clear));

    Effect::new(move |_| {
        let Some(host) = host_ref.get() else {
            return;
        };
        let host_el: Element = host.into();
        let Some(d) = doc() else { return };
        if els.borrow().is_none() {
            listeners.update_value(|bag| {
                // Tooltips stay outside the boxes: a turned box would turn them too.
                let tips = mk(&d, "div", "tipw", "");
                let _ = host_el.append_child(&tips);
                let mut handles = Vec::new();
                let mut add = |parent: &Element, app: &str, class: &str, name: &str, what| {
                    let btn = mk(&d, "button", class, &format!("{app}{name}"));
                    attr(&btn, "type", "button");
                    // The toolbar and the arrow keys do the same work from the keyboard.
                    attr(&btn, "tabindex", "-1");
                    let tip_id = format!("tip-{}", btn.id());
                    attr(&btn, "aria-describedby", &tip_id);
                    attr(&btn, "data-tip", &tip_id);
                    let tip = mk(&d, "span", "tip", &tip_id);
                    attr(&tip, "role", "tooltip");
                    let text = mk(&d, "span", "tip-text", "");
                    let _ = tip.append_child(&text);
                    let _ = tips.append_child(&tip);
                    bag.on(&btn, "pointerdown", move |raw| {
                        if let Ok(ev) = raw.dyn_into::<PointerEvent>() {
                            surface.press_handle(&ev, what);
                        }
                    });
                    let _ = parent.append_child(&btn);
                    handles.push((btn.clone(), text, what));
                    btn
                };
                let boxes = [
                    ("rosoom", ""),
                    ("shara2e7", "scene-selection-overlay-shara2e7"),
                ]
                .map(|(app, extra)| {
                    let class = format!("scene-selection-overlay {extra}");
                    let id = format!("{app}SelectionOverlay");
                    let parent = mk(&d, "div", class.trim_end(), &id);
                    // The edges of the shape, wide enough to take hold of. The press goes
                    // on to the page. See [`SceneSurface::press`].
                    for edge in ["n", "s", "w", "e"] {
                        let strip = mk(&d, "div", "scene-edge", "");
                        attr(&strip, "data-edge", edge);
                        let _ = parent.append_child(&strip);
                    }
                    let rotate = add(
                        &parent,
                        app,
                        "scene-rotate-handle",
                        "RotateHandle",
                        Handle::Rotate,
                    );
                    attr(&rotate, "data-handle", "rotate");
                    for side in ResizeHandle::ALL {
                        let name = if side == ResizeHandle::Se {
                            "ResizeHandle".to_owned()
                        } else {
                            format!("ResizeHandle-{}", side.as_str())
                        };
                        let btn = add(
                            &parent,
                            app,
                            "scene-resize-handle",
                            &name,
                            Handle::Resize(side),
                        );
                        attr(&btn, "data-handle", side.as_str());
                    }
                    if app == "rosoom" {
                        for (port, name) in PORTS {
                            let side = name.to_ascii_lowercase();
                            let btn = add(
                                &parent,
                                app,
                                &format!("scene-port-handle scene-port-{side}"),
                                &format!("Port{name}"),
                                Handle::Port(port),
                            );
                            attr(&btn, "data-port", &side);
                        }
                    }
                    parent
                });
                for frame in &boxes {
                    // Another button than the main one leaves the caret where it is.
                    bag.on(frame, "mousedown", |ev| {
                        if ev.dyn_ref::<MouseEvent>().is_some_and(|m| m.button() != 0) {
                            ev.prevent_default();
                        }
                    });
                    bag.on(frame, "wheel", |ev| wheel_over_canvas(&ev));
                }

                let guides_ov = mk(&d, "div", "scene-snap-guides", "sceneSnapGuides");
                attr(&guides_ov, "aria-hidden", "true");
                let ghost_ov = mk(&d, "div", "scene-drag-ghost", "rosoomDragGhost");
                attr(&ghost_ov, "aria-hidden", "true");
                let also_ov = mk(&d, "div", "", "rosoomAlsoSelected");
                attr(&also_ov, "aria-hidden", "true");

                *els.borrow_mut() = Some(OverlayDom {
                    boxes,
                    tips,
                    guides_ov,
                    ghost_ov,
                    also_ov,
                    handles,
                });
            });
        }

        let Some(OverlayDom {
            boxes: [rosoom_ov, shara_ov],
            tips,
            guides_ov,
            ghost_ov,
            also_ov,
            handles,
        }) = els.borrow().clone()
        else {
            return;
        };
        sync_attached(&host_el, &tips, true);
        strings.with(|s| {
            for (btn, tip_text, what) in &handles {
                let name = what.name(s);
                attr(btn, "aria-label", &name);
                set_text(tip_text, &name);
            }
        });

        let is_rosoom = surface.is_rosoom.get();
        let is_shara = surface.is_shara2e7.get();

        // 1. Rosoom selection box
        let shown = is_rosoom
            && surface.rosoom.with(|s| {
                let Some(node) = s.selected_node().filter(|_| s.can_edit()) else {
                    return false;
                };
                // A press on another object is not a drag of this one.
                let gesture = s.gesture.filter(|g| Some(g.target) == s.selected);
                let rect = ghost_rect(gesture).unwrap_or(node.bounds);
                let angle = ghost_angle(gesture).unwrap_or_else(|| node.angle.degrees());
                if !place_on_screen(&rosoom_ov, s, rect) {
                    return false;
                }
                place_box(&rosoom_ov, "node", node.id, rect, angle);
                attr(&rosoom_ov, "data-locked", &node.locked.to_string());
                set_flag(&rosoom_ov, "data-typing", s.label.open);
                set_flag(&rosoom_ov, "data-several", s.has_several());
                true
            });
        sync_attached(&host_el, &rosoom_ov, shown);
        also_ov.set_text_content(None);
        if is_rosoom {
            surface.rosoom.with(|s| {
                let page = s.active_page_summary().filter(|_| s.has_several());
                // A connector has no frame of its own, so all of them get one here.
                for edge in page.into_iter().flat_map(|page| &page.edges) {
                    let target = SceneTarget::Edge {
                        page: page.map_or(0, |page| page.index),
                        edge: edge.id,
                    };
                    let Some(around) = s
                        .is_selected(target)
                        .then(|| bounds_of(&edge.points, 6.0 / s.transform.zoom))
                        .flatten()
                    else {
                        continue;
                    };
                    let frame = mk(&d, "div", "scene-also-frame", "");
                    if place_on_screen(&frame, s, around) {
                        attr(&frame, "data-edge-id", &edge.id.to_string());
                        let _ = also_ov.append_child(&frame);
                    }
                }
                for node in page.into_iter().flat_map(|page| &page.nodes) {
                    let Some(SceneTarget::Node { page, .. } | SceneTarget::Edge { page, .. }) =
                        s.selected
                    else {
                        return;
                    };
                    let target = SceneTarget::Node {
                        page,
                        node: node.id,
                    };
                    if s.selected == Some(target) || !s.is_selected(target) {
                        continue;
                    }
                    let frame = mk(&d, "div", "scene-also-frame", "");
                    if place_on_screen(&frame, s, node.bounds) {
                        place_box(&frame, "node", node.id, node.bounds, node.angle.degrees());
                        let _ = also_ov.append_child(&frame);
                    }
                }
            });
        }
        sync_attached(&host_el, &also_ov, also_ov.child_element_count() > 0);

        // 2. Shara2e7 selection box
        let shown = is_shara
            && surface.deck.with(|st| {
                let (w, h) = slide_size(st);
                if let Some(canvas) = scene_canvas() {
                    set_css(&canvas, "--slide-ratio", &format!("{w} / {h}"));
                    if let Some(stage) = canvas.parent_element() {
                        set_css(&stage, "--slide-ratio", &format!("{w} / {h}"));
                    }
                }
                let Some(shape) = st
                    .selected_shape_summary()
                    .filter(|_| st.can_edit_slide_text())
                else {
                    return false;
                };
                let rect = ghost_rect(st.gesture).unwrap_or(shape.bounds);
                let angle = ghost_angle(st.gesture).unwrap_or_else(|| shape.angle.degrees());
                place_box(&shara_ov, "shape", shape.id, rect, angle);
                // The handles then stand beside the box, and not on its letters.
                set_flag(&shara_ov, "data-typing", st.shape_text.open);
                for (prop, v) in [
                    ("left", rect.x() / w),
                    ("top", rect.y() / h),
                    ("width", rect.w() / w),
                    ("height", rect.h() / h),
                ] {
                    set_css(&shara_ov, prop, &format!("{:.3}%", v * 100.0));
                }
                true
            });
        sync_attached(&host_el, &shara_ov, shown);

        // 3. Snap guides, in the same place on the page as the shapes they line up
        guides_ov.set_text_content(None);
        let line = |axis: &str, side: &str, at: f32, css: String| {
            let el = mk(&d, "div", &format!("scene-snap-guide-{axis}"), "");
            attr(&el, "data-guide-axis", axis);
            attr(&el, "data-guide-pos", &at.round().to_string());
            set_css(&el, side, &css);
            let _ = guides_ov.append_child(&el);
        };
        if is_rosoom {
            surface.rosoom.with(|s| {
                let t = s.transform;
                for guide in &s.active_guides {
                    match *guide {
                        SnapGuide::Vertical(x) => {
                            let left = t.origin_x + (x - t.pan_x) * t.zoom;
                            line("x", "left", x, format!("{left:.1}px"));
                        }
                        SnapGuide::Horizontal(y) => {
                            let top = t.origin_y + (y - t.pan_y) * t.zoom;
                            line("y", "top", y, format!("{top:.1}px"));
                        }
                    }
                }
            });
        } else {
            surface.deck.with(|st| {
                let (w, h) = slide_size(st);
                for guide in &st.active_guides {
                    match *guide {
                        SnapGuide::Vertical(x) => {
                            line("x", "left", x, format!("{:.3}%", x / w * 100.0));
                        }
                        SnapGuide::Horizontal(y) => {
                            line("y", "top", y, format!("{:.3}%", y / h * 100.0));
                        }
                    }
                }
            });
        }
        sync_attached(&host_el, &guides_ov, guides_ov.child_element_count() > 0);

        // 4. Drag ghost, only once the pointer has really started to drag
        let started = |g: &Gesture| g.started.then(|| g.ghost_delta());
        let delta = surface
            .rosoom
            .with(|s| s.gesture.as_ref().and_then(started))
            .or_else(|| {
                surface
                    .deck
                    .with(|st| st.gesture.as_ref().and_then(started))
            });
        if let Some((dx, dy)) = delta {
            attr(&ghost_ov, "data-ghost-dx", &dx.round().to_string());
            attr(&ghost_ov, "data-ghost-dy", &dy.round().to_string());
        }
        sync_attached(&host_el, &ghost_ov, delta.is_some());
    });

    listeners.update_value(|bag| surface.watch_held_key(bag));
    line::show_line(surface, strings, host_ref, on_op);

    // The text being typed, over the shape or connector it belongs to.
    let resized = RwSignal::new(());
    let resize = window_event_listener(leptos::ev::resize, move |_| resized.set(()));
    on_cleanup(move || resize.remove());
    Effect::new(move |_| {
        let Some(host) = host_ref.get() else { return };
        let area = text_area().unwrap_or_else(|| {
            let d = doc().expect("document");
            let frame = mk(&d, "div", "scene-text", "");
            set_flag(&frame, "hidden", true);
            let area = mk(&d, "textarea", "", TEXT_ID);
            for (name, value) in [
                ("rows", "1"),
                ("autocomplete", "off"),
                ("spellcheck", "false"),
            ] {
                attr(&area, name, value);
            }
            let _ = frame.append_child(&area);
            listeners.update_value(|bag| surface.listen(bag, &frame, &area));
            let _ = host.append_child(&frame);
            area.unchecked_into()
        });
        resized.track();
        let is_rosoom = surface.is_rosoom.get();
        strings.with(|s| {
            attr(
                &area,
                "aria-label",
                if is_rosoom {
                    &s.rosoom_label_placeholder
                } else {
                    &s.shara2e7_shape_text_label
                },
            );
        });
        // Read first, change the page after: hiding a field makes it lose the focus,
        // and that changes the text state again.
        let shown = if is_rosoom {
            surface.rosoom.with(|st| {
                TextShown::new(&st.label, |rect| {
                    Some((st.transform.rect_to_screen(rect).ok()?, st.transform.zoom))
                })
            })
        } else {
            surface.deck.with(|st| {
                TextShown::new(&st.shape_text, |rect| {
                    let k = canvas_size().0 / slide_size(st).0;
                    let rect =
                        SceneRect::new(rect.x() * k, rect.y() * k, rect.w() * k, rect.h() * k);
                    Some((rect.ok()?, k))
                })
            })
        };
        let Some(frame) = area.parent_element() else {
            return;
        };
        if let Some(shown) = shown {
            set_flag(&frame, "hidden", false);
            if shown.text.is_some() {
                surface.holds.set_value(surface.selected());
            }
            shown.show(&frame, &area);
        } else if !frame.has_attribute("hidden") {
            leave_copy(&surface, &frame, &area);
            for mark in ["data-typed", "data-bare"] {
                set_flag(&frame, mark, false);
            }
            set_flag(&frame, "hidden", true);
        }
        if !is_rosoom && !surface.is_shara2e7.get() {
            drop_left_text("");
        }
    });

    view! { <div class="scene-canvas-overlays" node_ref=host_ref></div> }
}

impl SceneSurface {
    /// Keys, clicks and typing in the text on the page.
    fn listen(self, bag: &mut Listeners, frame: &Element, area: &Element) {
        on_typing(
            bag,
            area,
            move |change| {
                if self.holds_selected() {
                    if let Some(field) = open_text_field() {
                        set_flag(&field, "data-typed", true);
                    }
                    self.rosoom
                        .update_untracked(|st| st.sent_edits().forget_steps());
                    self.deck
                        .update_untracked(|st| st.sent_edits().forget_steps());
                    self.change_text(change);
                }
            },
            self.commit,
        );
        bag.on(area, "focus", move |_| self.chosen());
        bag.on(area, "blur", move |_| self.leave_text());
        bag.on(area, "keydown", move |ev| {
            let Some(k) = ev.dyn_ref::<KeyboardEvent>() else {
                return;
            };
            // Keys of an input method belong to the word being composed.
            if k.is_composing() || k.key_code() == 229 {
                return;
            }
            // A label is finished with Enter, and Shift+Enter starts a line in it. On a
            // slide Enter starts a paragraph.
            let done = match k.key().as_str() {
                "Escape" => true,
                "Enter" => self.is_rosoom.get_untracked() && !k.shift_key(),
                _ => false,
            };
            if done {
                ev.prevent_default();
                self.finish_text();
            }
        });
        // A press beside the letters, but on the shape, keeps the caret in the text.
        bag.on(frame, "mousedown", |ev| {
            let on_text = ev
                .target()
                .is_some_and(|t| t.dyn_ref::<HtmlTextAreaElement>().is_some());
            if !on_text {
                ev.prevent_default();
            }
        });
    }
}

/// The caret left the text, and the page is still drawn without it. A picture of the
/// field stands there until the page has the text.
///
/// Who types and leaves before the engine has said how the text looks, or before the page is
/// drawn without the old one, gets a plain field that hides what is below it: the old text
/// must not be seen again, and the new one has to be.
fn leave_copy(surface: &SceneSurface, frame: &Element, area: &HtmlTextAreaElement) -> Option<()> {
    let typed = frame.has_attribute("data-typed");
    let plain = if frame.get_attribute("style")?.contains("opacity: 0") {
        Some(surface.text_place().filter(|_| typed)?)
    } else {
        None
    };
    let copy: Element = frame.clone_node_with_deep(true).ok()?.unchecked_into();
    let is_plain = plain.is_some();
    copy.set_class_name(if is_plain {
        "scene-text-left covers plain"
    } else if typed && !frame.has_attribute("data-bare") {
        "scene-text-left covers"
    } else {
        "scene-text-left"
    });
    set_flag(&copy, "inert", true);
    let text: HtmlTextAreaElement = copy.first_element_child()?.unchecked_into();
    let _ = text.remove_attribute("id");
    text.set_value(&area.value());
    if let Some((target, rect, deg)) = plain {
        attr(&copy, "data-text", &text_key(target));
        // The field still has the place and the look of the text before.
        for el in [&copy, text.as_ref()] {
            set_flag(el, "style", false);
        }
        let (left, top, width) = field_box(rect, deg, PLAIN_PX / 4.0, PLAIN_PX, canvas_size());
        for (prop, value) in [
            ("left", format!("{left:.1}px")),
            ("top", format!("{top:.1}px")),
            ("width", format!("{width:.1}px")),
            ("min-height", format!("{:.1}px", rect.h())),
            ("transform", format!("rotate({deg:.2}deg)")),
            ("font-size", format!("{PLAIN_PX}px")),
        ] {
            set_css(&copy, prop, &value);
        }
    }
    frame.parent_element()?.append_child(&copy).ok()?;
    if is_plain {
        // As tall as its lines, which only show once it is on the page.
        set_css(&text, "height", &format!("{}px", text.scroll_height()));
    }
    Some(())
}

/// Letters of a text whose size is not known yet, in CSS pixels.
const PLAIN_PX: f32 = 14.0;

/// The text of `target` in `data-text`: its page or slide, then its own number.
fn text_key(target: SceneTarget) -> String {
    let (page, item) = match target {
        SceneTarget::Node { page, node: item } | SceneTarget::Edge { page, edge: item } => {
            (u64::from(page), item)
        }
        SceneTarget::Shape { slide, shape } => (slide, shape),
    };
    format!("{page}.{item}")
}

/// The field on the page while the caret is in a text.
fn open_text_field() -> Option<Element> {
    doc()?
        .query_selector(".scene-text:not([hidden])")
        .ok()
        .flatten()
}

/// The page is drawn as the text in the field needs it: without it while it is open, and
/// with it once it was left.
pub fn text_is_drawn() {
    drop_left_text("");
    if let Some(field) = open_text_field() {
        set_flag(&field, "data-bare", true);
    }
}

/// Take away the pictures of fields that `which` selects: the page has their text.
pub fn drop_left_text(which: &str) {
    let which = format!(".scene-text-left{which}");
    while let Some(copy) = doc().and_then(|d| d.query_selector(&which).ok().flatten()) {
        copy.remove();
    }
}

/// Give the field the text of the document. The caret and what is selected stay with the
/// letters they are at.
fn show_text(area: &HtmlTextAreaElement, text: &str) {
    let old = area.value();
    if old == text {
        return;
    }
    let focus = doc().and_then(|d| d.active_element());
    let picked = (focus.as_ref() == Some(area.as_ref()))
        .then(|| Some((area.selection_start().ok()??, area.selection_end().ok()??)))
        .flatten();
    let way = area.selection_direction().ok().flatten();
    area.set_value(text);
    if let Some((start, end)) = picked {
        let start = follow_in_field(&old, text, start);
        let end = follow_in_field(&old, text, end).max(start);
        let way = way.as_deref().unwrap_or("none");
        let _ = area.set_selection_range_with_direction(start, end, way);
    }
}

/// The text being typed as the page shows it.
struct TextShown {
    /// `None` while a word is composed: the input method owns the field then.
    text: Option<String>,
    rtl: bool,
    /// Style, box on the screen, and screen pixels per page unit, once they are known.
    placed: Option<(TextStyle, SceneRect, f32)>,
}

impl TextShown {
    fn new(
        draft: &TextDraft,
        to_screen: impl Fn(SceneRect) -> Option<(SceneRect, f32)>,
    ) -> Option<Self> {
        draft.open.then(|| Self {
            text: (!draft.composing).then(|| draft.text.clone()),
            rtl: draft.is_rtl(),
            placed: draft.style.and_then(|style| {
                let (rect, k) = to_screen(style.bounds)?;
                Some((style, rect, k))
            }),
        })
    }

    fn show(self, frame: &Element, area: &HtmlTextAreaElement) {
        if let Some(text) = &self.text {
            show_text(area, &in_field(text));
        }
        attr(area, "dir", if self.rtl { "rtl" } else { "ltr" });
        // Until the engine says how the text looks, the page still shows it.
        set_css(
            frame,
            "opacity",
            if self.placed.is_some() { "1" } else { "0" },
        );
        let Some((style, rect, k)) = self.placed else {
            return;
        };
        let of = text_key(style.target);
        if frame.get_attribute("data-text").as_ref() != Some(&of) {
            // The page is still to be drawn without this one.
            set_flag(frame, "data-bare", false);
        }
        attr(frame, "data-text", &of);
        // Back in a text that was just left: the field takes over from its picture.
        drop_left_text(&format!("[data-text=\"{of}\"]"));
        let [r, g, b, a] = style.color;
        // Text written in the other direction starts at the other side.
        let side = match (style.side, self.rtl != style.rtl) {
            (TextSide::Left, false) | (TextSide::Right, true) => "left",
            (TextSide::Right, false) | (TextSide::Left, true) => "right",
            (TextSide::Center, _) => "center",
            (TextSide::Justify, _) => "justify",
        };
        let pick = |on: bool, value: &'static str| if on { value } else { "" };
        let stand = match style.stand {
            TextStand::Top => "",
            TextStand::Middle => "center",
            TextStand::Bottom => "flex-end",
        };
        // The lines of a diagram are further apart than those of a slide.
        let apart = !matches!(style.target, SceneTarget::Shape { .. });
        let (left, top, width) = field_box(
            rect,
            style.angle.degrees(),
            style.inset.x() * k,
            style.size() * k,
            canvas_size(),
        );
        for (prop, value) in [
            ("left", format!("{left:.1}px")),
            ("top", format!("{top:.1}px")),
            ("width", format!("{width:.1}px")),
            ("height", format!("{:.1}px", rect.h())),
            (
                "transform",
                format!("rotate({:.2}deg)", style.angle.degrees()),
            ),
            (
                "padding",
                format!("{:.1}px {:.1}px", style.inset.y() * k, style.inset.x() * k),
            ),
            ("font-size", format!("{:.2}px", style.size() * k)),
            (
                "color",
                format!("rgba({r},{g},{b},{:.2})", f32::from(a) / 255.0),
            ),
            ("align-items", stand.to_owned()),
            ("line-height", pick(apart, "1.3").to_owned()),
            ("font-weight", pick(style.bold, "700").to_owned()),
            ("font-style", pick(style.italic, "italic").to_owned()),
        ] {
            set_css(frame, prop, &value);
        }
        set_css(area, "text-align", side);
        set_css(area, "text-decoration", pick(style.underline, "underline"));
        // As tall as its lines.
        set_css(area, "height", "0");
        set_css(area, "height", &format!("{}px", area.scroll_height()));
    }
}

fn ghost_rect(gesture: Option<Gesture>) -> Option<SceneRect> {
    gesture?.ghost_rect()
}

fn ghost_angle(gesture: Option<Gesture>) -> Option<f32> {
    gesture?.ghost_angle_deg()
}

/// The box around `points`, with `room` on each side.
fn bounds_of(points: &[ScenePoint], room: f32) -> Option<SceneRect> {
    let first = points.first()?;
    let (mut left, mut top, mut right, mut bottom) = (first.x(), first.y(), first.x(), first.y());
    for point in points {
        (left, right) = (left.min(point.x()), right.max(point.x()));
        (top, bottom) = (top.min(point.y()), bottom.max(point.y()));
    }
    let (w, h) = (right - left + 2.0 * room, bottom - top + 2.0 * room);
    SceneRect::new(left - room, top - room, w, h).ok()
}

/// Put `frame` where `rect` of the diagram is on the screen. False when it is nowhere.
fn place_on_screen(frame: &Element, st: &RosoomEditorState, rect: SceneRect) -> bool {
    let Ok(on_screen) = st.transform.rect_to_screen(rect) else {
        return false;
    };
    for (prop, v) in [
        ("left", on_screen.x()),
        ("top", on_screen.y()),
        ("width", on_screen.w()),
        ("height", on_screen.h()),
    ] {
        set_css(frame, prop, &format!("{v:.1}px"));
    }
    true
}

/// Geometry of the selection in page units, and its turn. The box turns with the shape,
/// so every handle stays on the edge it moves.
fn place_box(ov: &Element, kind: &str, id: u64, rect: SceneRect, angle: f32) {
    attr(ov, &format!("data-{kind}-id"), &id.to_string());
    for (name, v) in [
        ("x", rect.x()),
        ("y", rect.y()),
        ("w", rect.w()),
        ("h", rect.h()),
        ("angle", angle),
    ] {
        attr(ov, &format!("data-{kind}-{name}"), &v.round().to_string());
    }
    set_css(ov, "transform", &format!("rotate({angle:.2}deg)"));
}
