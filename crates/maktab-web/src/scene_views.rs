//! Bilingual Leptos 0.8 views for Rosoom diagram editor, Shara2e7 presentation editor,
//! Presenter Console, and Inline Audience-Only fallback (`S01-06`).
//!
//! Each view mounts one Leptos container and constructs its controls imperatively with
//! `web_sys` + `Effect::new` so the anonymous launcher WASM stays well under the 750 KiB
//! budget without duplicating dozens of `tachys` button/banner monomorphizations.

use crate::locale::{format_localized_count, Locale, LocaleStrings};
use crate::overlay::is_rtl_text;
use crate::rosoom::outline::{
    build_outline, nudge_node, resize_node_by, rotate_node_by, KEYBOARD_NUDGE_PX,
    KEYBOARD_RESIZE_PX, KEYBOARD_ROTATE_DEG,
};
use crate::rosoom::tools::{build_connect_op, can_export_single_page_svg, create_node_op};
use crate::rosoom::RosoomEditorState;
use crate::scene::{ResizeHandle, SnapGuide};
use crate::shara2e7::presenter::{format_elapsed_timer, BlankMode, PresentKeyAction};
use crate::shara2e7::slides::{
    add_shape_on_slide, add_slide_after, delete_slide_if_allowed, move_slide_earlier,
    move_slide_later, nudge_shape, resize_shape_by, rotate_shape_by, toggle_slide_hidden,
};
use crate::shara2e7::Shara2e7EditorState;
use crate::worker_host::CANVAS_ID;
use leptos::html::Div;
use leptos::prelude::*;
use maktab_protocol::web::scene::{
    DiagramNodeKind, PortRef, PresentState, SceneFallbackReason, SceneOp, ScenePoint, ScenePort,
    SceneTarget, SlideLayout, SlideShapeKind,
};
use maktab_protocol::web::LocalFormat;
use std::cell::RefCell;
use std::rc::Rc;
use wasm_bindgen::prelude::Closure;
use wasm_bindgen::JsCast;
use web_sys::{
    Document, Element, Event, EventTarget, HtmlCanvasElement, HtmlElement, HtmlInputElement,
    HtmlTextAreaElement, PointerEvent,
};

/// Local UI callback wrapper safe inside Leptos `<Show>` closures.
pub type LocalCb<T> = StoredValue<Box<dyn Fn(T)>, LocalStorage>;
pub type LocalVoidCb = StoredValue<Box<dyn Fn()>, LocalStorage>;

const BTN_SEC: &str = "btn btn-secondary btn-xs";
const BTN_PRI: &str = "btn btn-primary btn-xs";
const BTN_GHOST: &str = "btn btn-ghost btn-xs";

type ListenerEntry = (EventTarget, &'static str, Closure<dyn FnMut(Event)>);
type OutlineSig = Vec<(u64, bool, bool, bool, String)>;
type SlideEntrySig = (u64, bool, bool, String);
type SlidesSig = (Locale, bool, Option<u64>, Vec<SlideEntrySig>);
type ShapesSig = (Option<u64>, Vec<(u64, bool, String)>);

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
    let _ = el.set_attribute(k, v);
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

fn mk_banner(d: &Document, class: &str, id: &str, role: &str) -> (Element, Element) {
    let wrap = mk(d, "div", class, id);
    attr(&wrap, "role", role);
    set_flag(&wrap, "hidden", true);
    let span = mk(d, "span", "", "");
    let _ = wrap.append_child(&span);
    (wrap, span)
}

/// Rosoom diagram editor toolbar, warnings, Arabic IME label editor, and focusable outline.
#[component]
pub fn RosoomEditorView(
    rosoom: RwSignal<RosoomEditorState>,
    locale: ReadSignal<Locale>,
    strings: Memo<LocaleStrings>,
    on_op: LocalCb<SceneOp>,
    on_export: LocalCb<LocalFormat>,
) -> impl IntoView {
    let host_ref = NodeRef::<Div>::new();
    let static_listeners = StoredValue::new_local(Listeners::default());
    let list_listeners = StoredValue::new_local(Listeners::default());
    let label_composing = RwSignal::new(false);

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
    let apply_label = move || {
        let op = rosoom.with_untracked(|st| {
            let target = st.selected?;
            let text = st.label_draft.clone();
            let rtl = Some(is_rtl_text(&text));
            Some(SceneOp::Label { target, text, rtl })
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
                let _ = banners.append_child(&b_part);
                let _ = banners.append_child(&b_simp);
                let _ = banners.append_child(&b_svg);
                let _ = sec.append_child(&banners);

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
                    let b = mk_btn(&d, bag, BTN_SEC, id, move || add_node(kind));
                    let _ = g1.append_child(&b);
                }
                let _ = tb.append_child(&g1);

                let g2 = mk(&d, "div", "pdf-toolbar-group", "");
                let b_conn = mk_btn(&d, bag, BTN_SEC, "rosoomConnectBtn", move || {
                    let mut pending_op = None;
                    rosoom.update(|st| {
                        let Some(SceneTarget::Node { page, node }) = st.selected else {
                            return;
                        };
                        if let Some(from) = st.connect_from.take() {
                            let to = PortRef {
                                page,
                                node,
                                port: ScenePort::West,
                            };
                            if let Some(p) = st.active_page_summary() {
                                pending_op =
                                    build_connect_op(p, from, to, true, String::new()).ok();
                            }
                        } else {
                            st.connect_from = Some(PortRef {
                                page,
                                node,
                                port: ScenePort::East,
                            });
                        }
                    });
                    if let Some(op) = pending_op {
                        emit_op(op);
                    }
                });
                let _ = g2.append_child(&b_conn);
                for (id, dx, dy) in [
                    ("rosoomNudgeUp", 0.0, -KEYBOARD_NUDGE_PX),
                    ("rosoomNudgeDown", 0.0, KEYBOARD_NUDGE_PX),
                    ("rosoomNudgeLeft", -KEYBOARD_NUDGE_PX, 0.0),
                    ("rosoomNudgeRight", KEYBOARD_NUDGE_PX, 0.0),
                ] {
                    let b = mk_btn(&d, bag, BTN_SEC, id, move || nudge(dx, dy));
                    let _ = g2.append_child(&b);
                }
                for (id, delta) in [
                    ("rosoomResizeLarger", KEYBOARD_RESIZE_PX),
                    ("rosoomResizeSmaller", -KEYBOARD_RESIZE_PX),
                ] {
                    let b = mk_btn(&d, bag, BTN_SEC, id, move || resize(delta, delta));
                    let _ = g2.append_child(&b);
                }
                let b_rot = mk_btn(&d, bag, BTN_SEC, "rosoomRotate15", move || {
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
                let b_front = mk_btn(&d, bag, BTN_SEC, "rosoomBringFront", move || {
                    if let Some(target) = rosoom.with_untracked(|s| s.selected) {
                        emit_op(SceneOp::BringToFront { target });
                    }
                });
                let b_back = mk_btn(&d, bag, BTN_SEC, "rosoomSendBack", move || {
                    if let Some(target) = rosoom.with_untracked(|s| s.selected) {
                        emit_op(SceneOp::SendToBack { target });
                    }
                });
                let b_del = mk_btn(&d, bag, BTN_SEC, "rosoomDelete", move || {
                    if let Some(target) = rosoom.with_untracked(|s| s.selected) {
                        emit_op(SceneOp::DeleteTarget { target });
                    }
                });
                for b in [&b_rot, &b_front, &b_back, &b_del] {
                    let _ = g2.append_child(b);
                }
                let _ = tb.append_child(&g2);

                let g3 = mk(&d, "div", "pdf-toolbar-group", "");
                let b_undo = mk_btn(&d, bag, BTN_SEC, "rosoomUndo", move || {
                    emit_op(SceneOp::Undo)
                });
                let b_redo = mk_btn(&d, bag, BTN_SEC, "rosoomRedo", move || {
                    emit_op(SceneOp::Redo)
                });
                let b_save = mk_btn(&d, bag, BTN_PRI, "rosoomSaveDrawio", move || {
                    emit_export(LocalFormat::Drawio)
                });
                let b_svg = mk_btn(&d, bag, BTN_SEC, "rosoomExportSvg", move || {
                    emit_export(LocalFormat::Svg)
                });
                for b in [&b_undo, &b_redo, &b_save, &b_svg] {
                    let _ = g3.append_child(b);
                }
                let _ = tb.append_child(&g3);
                let _ = sec.append_child(&tb);

                let body = mk(&d, "div", "scene-editor-body", "");
                let aside = mk(&d, "aside", "scene-outline", "rosoomOutline");
                attr(&aside, "role", "region");
                let otitle = mk(&d, "div", "pdf-organizer-title", "rosoomOutlineTitle");
                let olist = mk(&d, "ul", "pdf-organizer-list", "rosoomOutlineList");
                attr(&olist, "role", "list");
                let _ = aside.append_child(&otitle);
                let _ = aside.append_child(&olist);
                let _ = body.append_child(&aside);

                let form = mk(&d, "form", "scene-label-form", "rosoomLabelForm");
                bag.on(&form, "submit", move |ev| {
                    ev.prevent_default();
                    if !label_composing.get_untracked() {
                        apply_label();
                    }
                });
                let inp = mk(&d, "input", "scene-text-input", "rosoomLabelInput");
                attr(&inp, "type", "text");
                attr(&inp, "dir", "auto");
                attr(&inp, "autocomplete", "off");
                attr(&inp, "spellcheck", "false");
                bag.on(&inp, "compositionstart", move |_| label_composing.set(true));
                bag.on(&inp, "compositionend", move |ev| {
                    label_composing.set(false);
                    if let Some(el) = ev
                        .target()
                        .and_then(|t| t.dyn_into::<HtmlInputElement>().ok())
                    {
                        let val = el.value();
                        rosoom.update(|st| {
                            st.label_draft = val.clone();
                            st.label_rtl = Some(is_rtl_text(&val));
                        });
                    }
                });
                bag.on(&inp, "input", move |ev| {
                    if let Some(el) = ev
                        .target()
                        .and_then(|t| t.dyn_into::<HtmlInputElement>().ok())
                    {
                        let val = el.value();
                        rosoom.update(|st| {
                            st.label_draft = val.clone();
                            st.label_rtl = Some(is_rtl_text(&val));
                        });
                    }
                });
                let b_apply = mk_btn(&d, bag, BTN_PRI, "rosoomLabelApply", apply_label);
                let _ = form.append_child(&inp);
                let _ = form.append_child(&b_apply);
                let _ = body.append_child(&form);
                let _ = sec.append_child(&body);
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
            if let Some(el) = by_id("rosoomLabelInput") {
                attr(&el, "placeholder", &s.rosoom_label_placeholder);
                attr(&el, "aria-label", &s.rosoom_label_placeholder);
            }
            for (id, txt) in [
                ("rosoomAddRect", s.rosoom_add_rect.as_str()),
                ("rosoomAddRounded", s.rosoom_add_rounded.as_str()),
                ("rosoomAddEllipse", s.rosoom_add_ellipse.as_str()),
                ("rosoomAddDiamond", s.rosoom_add_diamond.as_str()),
                ("rosoomAddText", s.rosoom_add_text.as_str()),
                ("rosoomNudgeUp", s.rosoom_nudge_up.as_str()),
                ("rosoomNudgeDown", s.rosoom_nudge_down.as_str()),
                ("rosoomNudgeLeft", s.rosoom_nudge_left.as_str()),
                ("rosoomNudgeRight", s.rosoom_nudge_right.as_str()),
                ("rosoomResizeLarger", s.rosoom_resize_larger.as_str()),
                ("rosoomResizeSmaller", s.rosoom_resize_smaller.as_str()),
                ("rosoomRotate15", s.rosoom_rotate15.as_str()),
                ("rosoomBringFront", s.rosoom_bring_front.as_str()),
                ("rosoomSendBack", s.rosoom_send_back.as_str()),
                ("rosoomDelete", s.rosoom_delete.as_str()),
                ("rosoomUndo", s.pdf_undo.as_str()),
                ("rosoomRedo", s.pdf_redo.as_str()),
                ("rosoomSaveDrawio", s.save_copy.as_str()),
                ("rosoomExportSvg", s.rosoom_export_svg.as_str()),
                ("rosoomLabelApply", s.rosoom_label_apply.as_str()),
            ] {
                if let Some(el) = by_id(id) {
                    set_text(&el, txt);
                }
            }
            for (bid, txt) in [
                ("rosoomPartialBanner", s.rosoom_partial_warning.as_str()),
                (
                    "rosoomSimplifiedBanner",
                    s.rosoom_simplified_warning.as_str(),
                ),
                ("rosoomReadOnlySvgBanner", s.rosoom_read_only_svg.as_str()),
            ] {
                if let Some(span) = by_id(bid).and_then(|b| b.first_element_child()) {
                    set_text(&span, txt);
                }
            }
        });

        rosoom.with(|st| {
            let can_edit = st.can_edit();
            let has_node = can_edit && matches!(st.selected, Some(SceneTarget::Node { .. }));
            let has_sel = can_edit && st.selected.is_some();
            let can_undo = st.summary.as_ref().is_some_and(|x| x.can_undo);
            let can_redo = st.summary.as_ref().is_some_and(|x| x.can_redo);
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
                    !st.summary.as_ref().is_some_and(|x| !x.editable),
                );
            }
            if let Some(el) = by_id("rosoomConnectBtn") {
                let txt = strings.with(|s| {
                    if st.connect_from.is_some() {
                        s.rosoom_connect_cancel.clone()
                    } else {
                        s.rosoom_connect.clone()
                    }
                });
                set_text(&el, &txt);
            }
            for id in [
                "rosoomAddRect",
                "rosoomAddRounded",
                "rosoomAddEllipse",
                "rosoomAddDiamond",
                "rosoomAddText",
                "rosoomSaveDrawio",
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
            for id in [
                "rosoomBringFront",
                "rosoomSendBack",
                "rosoomDelete",
                "rosoomLabelInput",
                "rosoomLabelApply",
            ] {
                if let Some(el) = by_id(id) {
                    set_flag(&el, "disabled", !has_sel);
                }
            }
            if let Some(el) = by_id("rosoomUndo") {
                set_flag(&el, "disabled", !can_undo);
            }
            if let Some(el) = by_id("rosoomRedo") {
                set_flag(&el, "disabled", !can_redo);
            }
            if let Some(el) = by_id("rosoomExportSvg") {
                set_flag(&el, "disabled", !can_svg);
            }
            if let Some(inp) =
                by_id("rosoomLabelInput").and_then(|e| e.dyn_into::<HtmlInputElement>().ok())
            {
                if inp.value() != st.label_draft {
                    inp.set_value(&st.label_draft);
                }
            }

            let items = st
                .active_page_summary()
                .map(build_outline)
                .unwrap_or_default();
            let sig: Vec<(u64, bool, bool, bool, String)> = items
                .iter()
                .map(|it| {
                    (
                        it.id,
                        it.is_edge,
                        it.rtl,
                        st.selected == Some(it.target),
                        it.label.clone(),
                    )
                })
                .collect();
            if *outline_sig.borrow() != sig {
                *outline_sig.borrow_mut() = sig;
                if let Some(ul) = by_id("rosoomOutlineList") {
                    list_listeners.update_value(|bag| {
                        bag.clear();
                        ul.set_text_content(None);
                        for item in items {
                            let is_sel = st.selected == Some(item.target);
                            let dir = if item.rtl { "rtl" } else { "ltr" };
                            let kind = if item.is_edge { "edge" } else { "node" };
                            let text = if item.label.is_empty() {
                                format!("#{kind}-{}", item.id)
                            } else {
                                item.label
                            };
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
                            let b = mk_btn(
                                &d,
                                bag,
                                "btn btn-ghost btn-xs scene-outline-btn",
                                "",
                                move || {
                                    rosoom.update(|s| s.select(Some(target)));
                                },
                            );
                            attr(&b, "aria-pressed", &is_sel.to_string());
                            let bdi = mk(&d, "bdi", "", "");
                            attr(&bdi, "dir", dir);
                            set_text(&bdi, &text);
                            let _ = b.append_child(&bdi);
                            let _ = li.append_child(&b);
                            let _ = ul.append_child(&li);
                        }
                    });
                }
            }
        });
    });

    view! { <div node_ref=host_ref></div> }
}

/// Shara2e7 presentation editor: view/edit mode toggle, slide sorter with thumbnails,
/// shape controls, Arabic IME shape text, private speaker notes, and Present button.
#[component]
pub fn Shara2e7EditorView(
    deck: RwSignal<Shara2e7EditorState>,
    locale: ReadSignal<Locale>,
    strings: Memo<LocaleStrings>,
    on_op: LocalCb<SceneOp>,
    on_select_slide: LocalCb<u64>,
    on_export: LocalCb<LocalFormat>,
    on_start_present: LocalVoidCb,
) -> impl IntoView {
    let host_ref = NodeRef::<Div>::new();
    let static_listeners = StoredValue::new_local(Listeners::default());
    let slide_listeners = StoredValue::new_local(Listeners::default());
    let shape_listeners = StoredValue::new_local(Listeners::default());
    let shape_composing = RwSignal::new(false);
    let notes_composing = RwSignal::new(false);

    on_cleanup(move || {
        static_listeners.update_value(Listeners::clear);
        slide_listeners.update_value(Listeners::clear);
        shape_listeners.update_value(Listeners::clear);
    });

    let emit_op = move |op: SceneOp| on_op.with_value(|f| f(op));
    let emit_export = move |fmt: LocalFormat| on_export.with_value(|f| f(fmt));
    let emit_select = move |sid: u64| on_select_slide.with_value(|f| f(sid));

    let mounted = Rc::new(RefCell::new(false));
    let slides_sig: Rc<RefCell<SlidesSig>> =
        Rc::new(RefCell::new((Locale::En, false, None, Vec::new())));
    let shapes_sig: Rc<RefCell<ShapesSig>> = Rc::new(RefCell::new((None, Vec::new())));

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
                let btn_begin = mk_btn(&d, bag, BTN_PRI, "shara2e7BeginEdit", move || {
                    emit_op(SceneOp::BeginDeckEdit)
                });
                let _ = b_view.append_child(&btn_begin);
                let (b_flat, _) = mk_banner(&d, "pdf-banner", "shara2e7FlattenedBanner", "status");
                let btn_flat = mk_btn(&d, bag, BTN_SEC, "shara2e7SaveSeparateCopy", move || {
                    deck.update(|st| st.simplified_copy_acknowledged = true);
                    emit_export(LocalFormat::Pptx);
                });
                let _ = b_flat.append_child(&btn_flat);
                let _ = banners.append_child(&b_view);
                let _ = banners.append_child(&b_flat);
                let _ = sec.append_child(&banners);

                let tb = mk(&d, "div", "pdf-toolbar", "shara2e7Toolbar");
                attr(&tb, "role", "toolbar");

                let g1 = mk(&d, "div", "pdf-toolbar-group", "");
                let b_pres = mk_btn(&d, bag, BTN_PRI, "shara2e7PresentBtn", move || {
                    on_start_present.with_value(|f| f())
                });
                let b_add_sl = mk_btn(&d, bag, BTN_SEC, "shara2e7AddSlide", move || {
                    let after = deck.with_untracked(|st| st.active_slide);
                    let rtl = locale.get_untracked() == Locale::Ar;
                    emit_op(add_slide_after(after, SlideLayout::TitleAndContent, rtl));
                });
                let b_dup_sl = mk_btn(&d, bag, BTN_SEC, "shara2e7DuplicateSlide", move || {
                    if let Some(slide) = deck.with_untracked(|st| st.active_slide) {
                        emit_op(SceneOp::DuplicateSlide { slide });
                    }
                });
                let b_hide_sl = mk_btn(&d, bag, BTN_SEC, "shara2e7ToggleHideSlide", move || {
                    let op = deck.with_untracked(|st| {
                        toggle_slide_hidden(st.summary.as_ref()?, st.active_slide?)
                    });
                    if let Some(op) = op {
                        emit_op(op);
                    }
                });
                let b_del_sl = mk_btn(&d, bag, BTN_SEC, "shara2e7DeleteSlide", move || {
                    let op = deck.with_untracked(|st| {
                        delete_slide_if_allowed(st.summary.as_ref()?, st.active_slide?)
                    });
                    if let Some(op) = op {
                        emit_op(op);
                    }
                });
                for b in [&b_pres, &b_add_sl, &b_dup_sl, &b_hide_sl, &b_del_sl] {
                    let _ = g1.append_child(b);
                }
                let _ = tb.append_child(&g1);

                let g2 = mk(&d, "div", "pdf-toolbar-group", "");
                let b_add_sh = mk_btn(&d, bag, BTN_SEC, "shara2e7AddShape", move || {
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
                let b_nudge = mk_btn(&d, bag, BTN_SEC, "shara2e7NudgeRight", move || {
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
                let b_resize = mk_btn(&d, bag, BTN_SEC, "shara2e7ResizeLarger", move || {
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
                let b_rot = mk_btn(&d, bag, BTN_SEC, "shara2e7Rotate15", move || {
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
                let b_del_sh = mk_btn(&d, bag, BTN_SEC, "shara2e7DeleteShape", move || {
                    if let Some((slide, shape)) =
                        deck.with_untracked(|st| Some((st.active_slide?, st.selected_shape?)))
                    {
                        emit_op(SceneOp::DeleteTarget {
                            target: SceneTarget::Shape { slide, shape },
                        });
                    }
                });
                for b in [&b_add_sh, &b_nudge, &b_resize, &b_rot, &b_del_sh] {
                    let _ = g2.append_child(b);
                }
                let _ = tb.append_child(&g2);

                let g3 = mk(&d, "div", "pdf-toolbar-group", "");
                let b_undo = mk_btn(&d, bag, BTN_SEC, "shara2e7Undo", move || {
                    emit_op(SceneOp::Undo)
                });
                let b_redo = mk_btn(&d, bag, BTN_SEC, "shara2e7Redo", move || {
                    emit_op(SceneOp::Redo)
                });
                let b_save = mk_btn(&d, bag, BTN_PRI, "shara2e7SavePptx", move || {
                    emit_export(LocalFormat::Pptx)
                });
                for b in [&b_undo, &b_redo, &b_save] {
                    let _ = g3.append_child(b);
                }
                let _ = tb.append_child(&g3);
                let _ = sec.append_child(&tb);

                let grid = mk(&d, "div", "scene-deck-grid", "");
                let rail = mk(&d, "aside", "scene-slide-rail", "shara2e7SlideRail");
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
                let sh_inp = mk(&d, "input", "scene-text-input", "shara2e7ShapeText");
                attr(&sh_inp, "type", "text");
                attr(&sh_inp, "dir", "auto");
                attr(&sh_inp, "autocomplete", "off");
                attr(&sh_inp, "spellcheck", "false");
                bag.on(&sh_inp, "compositionstart", move |_| {
                    shape_composing.set(true)
                });
                bag.on(&sh_inp, "compositionend", move |ev| {
                    shape_composing.set(false);
                    if let Some(el) = ev
                        .target()
                        .and_then(|t| t.dyn_into::<HtmlInputElement>().ok())
                    {
                        let val = el.value();
                        deck.update(|st| {
                            st.shape_text_draft = val.clone();
                            st.shape_text_rtl = Some(is_rtl_text(&val));
                        });
                    }
                });
                bag.on(&sh_inp, "input", move |ev| {
                    if let Some(el) = ev
                        .target()
                        .and_then(|t| t.dyn_into::<HtmlInputElement>().ok())
                    {
                        let val = el.value();
                        deck.update(|st| {
                            st.shape_text_draft = val.clone();
                            st.shape_text_rtl = Some(is_rtl_text(&val));
                        });
                    }
                });
                let sh_apply = mk_btn(&d, bag, BTN_PRI, "shara2e7ShapeApply", move || {
                    if shape_composing.get_untracked() {
                        return;
                    }
                    let op = deck.with_untracked(|st| {
                        if !st.can_edit_slide_text() {
                            return None;
                        }
                        let slide = st.active_slide?;
                        let shape = st.selected_shape?;
                        let text = st.shape_text_draft.clone();
                        Some(SceneOp::Label {
                            target: SceneTarget::Shape { slide, shape },
                            rtl: Some(is_rtl_text(&text)),
                            text,
                        })
                    });
                    if let Some(op) = op {
                        emit_op(op);
                    }
                });
                let _ = sh_form.append_child(&sh_inp);
                let _ = sh_form.append_child(&sh_apply);
                let _ = shp.append_child(&sh_title);
                let _ = shp.append_child(&sh_list);
                let _ = shp.append_child(&sh_form);
                let _ = col.append_child(&shp);

                let nsec = mk(&d, "div", "scene-subpanel", "shara2e7NotesSection");
                let nlbl = mk(&d, "label", "pdf-organizer-title", "shara2e7NotesLabel");
                attr(&nlbl, "for", "shara2e7NotesInput");
                let nta = mk(&d, "textarea", "scene-notes-textarea", "shara2e7NotesInput");
                attr(&nta, "dir", "auto");
                attr(&nta, "rows", "3");
                bag.on(&nta, "compositionstart", move |_| notes_composing.set(true));
                bag.on(&nta, "compositionend", move |ev| {
                    notes_composing.set(false);
                    if let Some(el) = ev
                        .target()
                        .and_then(|t| t.dyn_into::<HtmlTextAreaElement>().ok())
                    {
                        let val = el.value();
                        deck.update(|st| st.notes_draft = val);
                    }
                });
                bag.on(&nta, "input", move |ev| {
                    if let Some(el) = ev
                        .target()
                        .and_then(|t| t.dyn_into::<HtmlTextAreaElement>().ok())
                    {
                        let val = el.value();
                        deck.update(|st| st.notes_draft = val);
                    }
                });
                let napply = mk_btn(&d, bag, BTN_SEC, "shara2e7NotesApply", move || {
                    if notes_composing.get_untracked() {
                        return;
                    }
                    let op = deck.with_untracked(|st| {
                        if !st.can_edit_slide_text() {
                            return None;
                        }
                        Some(SceneOp::Notes {
                            slide: st.active_slide?,
                            text: st.notes_draft.clone(),
                        })
                    });
                    if let Some(op) = op {
                        emit_op(op);
                    }
                });
                let _ = nsec.append_child(&nlbl);
                let _ = nsec.append_child(&nta);
                let _ = nsec.append_child(&napply);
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
                set_text(&el, &s.shara2e7_shapes_label);
            }
            if let Some(el) = by_id("shara2e7ShapeText") {
                attr(&el, "aria-label", &s.shara2e7_shape_text_label);
                attr(&el, "placeholder", &s.shara2e7_shape_text_placeholder);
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
                ("shara2e7BeginEdit", s.shara2e7_begin_edit.as_str()),
                (
                    "shara2e7SaveSeparateCopy",
                    s.shara2e7_save_separate_copy.as_str(),
                ),
                ("shara2e7PresentBtn", s.present_start.as_str()),
                ("shara2e7AddSlide", s.shara2e7_add_slide.as_str()),
                (
                    "shara2e7DuplicateSlide",
                    s.shara2e7_duplicate_slide.as_str(),
                ),
                ("shara2e7DeleteSlide", s.shara2e7_delete_slide.as_str()),
                ("shara2e7AddShape", s.shara2e7_add_shape.as_str()),
                ("shara2e7NudgeRight", s.rosoom_nudge_right.as_str()),
                ("shara2e7ResizeLarger", s.rosoom_resize_larger.as_str()),
                ("shara2e7Rotate15", s.rosoom_rotate15.as_str()),
                ("shara2e7DeleteShape", s.rosoom_delete.as_str()),
                ("shara2e7Undo", s.pdf_undo.as_str()),
                ("shara2e7Redo", s.pdf_redo.as_str()),
                ("shara2e7SavePptx", s.save_copy.as_str()),
                ("shara2e7ShapeApply", s.shara2e7_shape_apply.as_str()),
                ("shara2e7NotesApply", s.rosoom_label_apply.as_str()),
            ] {
                if let Some(el) = by_id(id) {
                    set_text(&el, txt);
                }
            }
        });

        deck.with(|st| {
            let editing = st.is_editing_mode();
            let has_slide = editing && st.active_slide.is_some();
            let can_del_slide = editing && st.summary.as_ref().is_some_and(|s| s.slides.len() > 1);
            let has_shape = editing && st.selected_shape.is_some();
            let can_text = st.can_edit_slide_text() && st.selected_shape.is_some();
            let can_notes = st.can_edit_slide_text();
            let can_undo = st.summary.as_ref().is_some_and(|s| s.can_undo);
            let can_redo = st.summary.as_ref().is_some_and(|s| s.can_redo);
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
            if let Some(el) = by_id("shara2e7ToggleHideSlide") {
                let txt = strings.with(|s| {
                    if st.active_slide_summary().is_some_and(|sl| sl.hidden) {
                        s.shara2e7_unhide_slide.clone()
                    } else {
                        s.shara2e7_hide_slide.clone()
                    }
                });
                set_text(&el, &txt);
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
            for id in ["shara2e7ShapeText", "shara2e7ShapeApply"] {
                if let Some(el) = by_id(id) {
                    set_flag(&el, "disabled", !can_text);
                }
            }
            for id in ["shara2e7NotesInput", "shara2e7NotesApply"] {
                if let Some(el) = by_id(id) {
                    set_flag(&el, "disabled", !can_notes);
                }
            }
            if let Some(el) = by_id("shara2e7Undo") {
                set_flag(&el, "disabled", !can_undo);
            }
            if let Some(el) = by_id("shara2e7Redo") {
                set_flag(&el, "disabled", !can_redo);
            }
            if let Some(el) = by_id("shara2e7SavePptx") {
                set_flag(&el, "disabled", st.is_truncated());
            }
            if let Some(inp) =
                by_id("shara2e7ShapeText").and_then(|e| e.dyn_into::<HtmlInputElement>().ok())
            {
                if inp.value() != st.shape_text_draft {
                    inp.set_value(&st.shape_text_draft);
                }
            }
            if let Some(ta) =
                by_id("shara2e7NotesInput").and_then(|e| e.dyn_into::<HtmlTextAreaElement>().ok())
            {
                if ta.value() != st.notes_draft {
                    ta.set_value(&st.notes_draft);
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
                    let total = slides.len();
                    slide_listeners.update_value(|bag| {
                        bag.clear();
                        ul.set_text_content(None);
                        for (idx, slide) in slides.into_iter().enumerate() {
                            let sid = slide.id;
                            let is_active = st.active_slide == Some(sid);
                            let num = format_localized_count(loc, idx + 1);
                            let title = if slide.title.is_empty() {
                                format!("#{num}")
                            } else {
                                slide.title
                            };
                            let dir = if slide.rtl { "rtl" } else { "ltr" };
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
                            let tcv = mk(
                                &d,
                                "canvas",
                                "slide-thumb-canvas",
                                &format!("slide-thumb-{sid}"),
                            );
                            attr(&tcv, "width", "160");
                            attr(&tcv, "height", "90");
                            let _ = twrap.append_child(&tcv);
                            let _ = li.append_child(&twrap);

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
                            let bdi_title = mk(&d, "bdi", "", "");
                            attr(&bdi_title, "dir", dir);
                            set_text(&bdi_title, &title);
                            let _ = sel_btn.append_child(&bdi_num);
                            let _ = sel_btn.append_child(&d.create_text_node(" · "));
                            let _ = sel_btn.append_child(&bdi_title);
                            let _ = head.append_child(&sel_btn);
                            if slide.hidden {
                                let badge = mk(&d, "span", "pdf-meta-chip slide-hidden-badge", "");
                                set_text(&badge, &hidden_badge);
                                let _ = head.append_child(&badge);
                            }
                            let _ = li.append_child(&head);

                            let acts = mk(&d, "div", "pdf-org-actions", "");
                            let b_up = mk_btn(&d, bag, BTN_GHOST, "", move || {
                                let op = deck.with_untracked(|x| {
                                    move_slide_earlier(x.summary.as_ref()?, sid)
                                });
                                if let Some(op) = op {
                                    emit_op(op);
                                }
                            });
                            attr(&b_up, "data-slide-move-earlier", &sid.to_string());
                            set_flag(&b_up, "disabled", !editing || idx == 0);
                            set_text(&b_up, &up_lbl);
                            let b_dn = mk_btn(&d, bag, BTN_GHOST, "", move || {
                                let op = deck
                                    .with_untracked(|x| move_slide_later(x.summary.as_ref()?, sid));
                                if let Some(op) = op {
                                    emit_op(op);
                                }
                            });
                            attr(&b_dn, "data-slide-move-later", &sid.to_string());
                            set_flag(&b_dn, "disabled", !editing || idx + 1 >= total);
                            set_text(&b_dn, &down_lbl);
                            let _ = acts.append_child(&b_up);
                            let _ = acts.append_child(&b_dn);
                            let _ = li.append_child(&acts);
                            let _ = ul.append_child(&li);
                        }
                    });
                }
            }

            let shapes = st
                .active_slide_detail()
                .map(|x| x.shapes.clone())
                .unwrap_or_default();
            let sh_sig = (
                st.selected_shape,
                shapes
                    .iter()
                    .map(|sh| (sh.id, sh.rtl, sh.text.clone()))
                    .collect::<Vec<_>>(),
            );
            if *shapes_sig.borrow() != sh_sig {
                *shapes_sig.borrow_mut() = sh_sig;
                if let Some(ul) = by_id("shara2e7ShapeList") {
                    shape_listeners.update_value(|bag| {
                        bag.clear();
                        ul.set_text_content(None);
                        for sh in shapes {
                            let is_sel = st.selected_shape == Some(sh.id);
                            let dir = if sh.rtl { "rtl" } else { "ltr" };
                            let label = if sh.text.is_empty() {
                                format!("#{}", sh.id)
                            } else {
                                sh.text
                            };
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
                            let sid = sh.id;
                            let b = mk_btn(
                                &d,
                                bag,
                                "btn btn-ghost btn-xs scene-outline-btn",
                                "",
                                move || {
                                    deck.update(|x| x.select_shape(Some(sid)));
                                },
                            );
                            attr(&b, "aria-pressed", &is_sel.to_string());
                            let bdi = mk(&d, "bdi", "", "");
                            attr(&bdi, "dir", dir);
                            set_text(&bdi, &label);
                            let _ = b.append_child(&bdi);
                            let _ = li.append_child(&b);
                            let _ = ul.append_child(&li);
                        }
                    });
                }
            }
        });
    });

    view! { <div node_ref=host_ref></div> }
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
                let b_res = mk_btn(&d, bag, BTN_PRI, "presenterResumeBtn", move || {
                    on_resume_recovery.with_value(|f| f())
                });
                let _ = rec.append_child(&b_res);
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
                    ("presenterPrevBtn", BTN_SEC, PresentKeyAction::Prev),
                    ("presenterNextBtn", BTN_PRI, PresentKeyAction::Next),
                    ("presenterPauseBtn", BTN_SEC, PresentKeyAction::TogglePause),
                    ("presenterBlankBtn", BTN_SEC, PresentKeyAction::ToggleBlank),
                    ("presenterWhiteBtn", BTN_SEC, PresentKeyAction::ToggleWhite),
                ] {
                    let b = mk_btn(&d, bag, cls, id, move || emit_action(act));
                    let _ = ctrls.append_child(&b);
                }
                let b_fs = mk_btn(&d, bag, BTN_SEC, "presenterFullscreenBtn", move || {
                    on_request_fullscreen.with_value(|f| f())
                });
                let b_end = mk_btn(&d, bag, BTN_SEC, "presenterEndBtn", move || {
                    emit_action(PresentKeyAction::End)
                });
                let timer = mk(&d, "span", "presenter-timer", "presenterTimer");
                attr(&timer, "dir", "ltr");
                let _ = ctrls.append_child(&b_fs);
                let _ = ctrls.append_child(&b_end);
                let _ = ctrls.append_child(&timer);
                let _ = scol.append_child(&ctrls);
                let _ = grid.append_child(&scol);

                let side = mk(&d, "aside", "presenter-side-col", "");
                let ncard = mk(&d, "div", "presenter-next-card", "");
                let ntitle = mk(&d, "div", "pdf-organizer-title", "presenterNextTitle");
                let nframe = mk(&d, "div", "presenter-next-frame", "");
                attr(&nframe, "dir", "ltr");
                let ncv = mk(&d, "canvas", "presenter-next-canvas", "presenterNextCanvas");
                let end_card = mk(&d, "div", "presenter-end-card", "presenterEndOfShow");
                set_flag(&end_card, "hidden", true);
                let _ = nframe.append_child(&ncv);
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
            if let Some(cv) = by_id("presenterNextCanvas") {
                set_flag(&cv, "hidden", !has_next);
            }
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
                let pause_txt = if p.state() == PresentState::Paused {
                    s.present_resume.as_str()
                } else {
                    s.present_pause.as_str()
                };
                let black_txt = if p.blank_mode() == BlankMode::Black {
                    s.present_unblank.as_str()
                } else {
                    s.present_blank.as_str()
                };
                let white_txt = if p.blank_mode() == BlankMode::White {
                    s.present_unblank.as_str()
                } else {
                    s.present_white.as_str()
                };
                for (id, txt) in [
                    ("presenterResumeBtn", s.present_resume.as_str()),
                    ("presenterPrevBtn", s.present_prev.as_str()),
                    ("presenterNextBtn", s.present_next.as_str()),
                    ("presenterPauseBtn", pause_txt),
                    ("presenterBlankBtn", black_txt),
                    ("presenterWhiteBtn", white_txt),
                    ("presenterFullscreenBtn", s.present_fullscreen.as_str()),
                    ("presenterEndBtn", s.present_end.as_str()),
                    ("presenterNextTitle", s.present_next_preview.as_str()),
                    ("presenterEndOfShow", s.present_end_of_show.as_str()),
                    ("presenterNotesHeading", s.presenter_notes.as_str()),
                ] {
                    if let Some(el) = by_id(id) {
                        set_text(&el, txt);
                    }
                }
            });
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
                let b_res = mk_btn(&d, bag, BTN_PRI, "inlineAudienceResumeBtn", move || {
                    on_resume_recovery.with_value(|f| f())
                });
                let _ = rec.append_child(&b_res);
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
                    ("inlineAudiencePrevBtn", BTN_SEC, PresentKeyAction::Prev),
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
                    let b = mk_btn(&d, bag, cls, id, move || emit_action(act));
                    let _ = ctrls.append_child(&b);
                }
                let b_fs = mk_btn(&d, bag, BTN_SEC, "inlineAudienceFullscreenBtn", move || {
                    on_request_fullscreen.with_value(|f| f())
                });
                let b_end = mk_btn(&d, bag, BTN_SEC, "inlineAudienceEndBtn", move || {
                    emit_action(PresentKeyAction::End)
                });
                let _ = ctrls.append_child(&b_fs);
                let _ = ctrls.append_child(&b_end);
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
                let black_txt = if p.blank_mode() == BlankMode::Black {
                    s.present_unblank.as_str()
                } else {
                    s.present_blank.as_str()
                };
                let white_txt = if is_white {
                    s.present_unblank.as_str()
                } else {
                    s.present_white.as_str()
                };
                for (id, txt) in [
                    ("inlineAudienceResumeBtn", s.present_resume.as_str()),
                    ("inlineAudiencePrevBtn", s.present_prev.as_str()),
                    ("inlineAudienceNextBtn", s.present_next.as_str()),
                    ("inlineAudienceBlankBtn", black_txt),
                    ("inlineAudienceWhiteBtn", white_txt),
                    ("inlineAudienceFullscreenBtn", s.present_fullscreen.as_str()),
                    ("inlineAudienceEndBtn", s.present_end.as_str()),
                ] {
                    if let Some(el) = by_id(id) {
                        set_text(&el, txt);
                    }
                }
            });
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

/// Interactive Rosoom/Shara2e7 selection handles, snap guides, and drag ghost overlays
/// rendered inside `#pdfViewport` via a single lightweight `web_sys` host.
#[component]
pub fn SceneCanvasOverlays(
    is_rosoom_document: RwSignal<bool>,
    is_shara2e7_document: RwSignal<bool>,
    rosoom_state: RwSignal<RosoomEditorState>,
    shara2e7_state: RwSignal<Shara2e7EditorState>,
) -> impl IntoView {
    #[derive(Clone)]
    struct OverlayDom {
        rosoom_ov: Element,
        shara_ov: Element,
        guides_ov: Element,
        ghost_ov: Element,
    }
    struct HandleSpec {
        cls: &'static str,
        id: &'static str,
        handle: Option<&'static str>,
        port: Option<&'static str>,
        aria: &'static str,
        kind: u8,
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
        if els.borrow().is_none() {
            let Some(d) = doc() else { return };
            listeners.update_value(|bag| {
                let rosoom_ov = mk(
                    &d,
                    "div",
                    "scene-selection-overlay",
                    "rosoomSelectionOverlay",
                );
                const ROSOOM_HANDLES: [HandleSpec; 6] = [
                    HandleSpec {
                        cls: "scene-rotate-handle",
                        id: "rosoomRotateHandle",
                        handle: Some("rotate"),
                        port: None,
                        aria: "Rotate",
                        kind: 1,
                    },
                    HandleSpec {
                        cls: "scene-resize-handle",
                        id: "rosoomResizeHandle",
                        handle: Some("se"),
                        port: None,
                        aria: "Resize",
                        kind: 0,
                    },
                    HandleSpec {
                        cls: "scene-port-handle scene-port-north",
                        id: "rosoomPortNorth",
                        handle: None,
                        port: Some("north"),
                        aria: "North port",
                        kind: 2,
                    },
                    HandleSpec {
                        cls: "scene-port-handle scene-port-south",
                        id: "rosoomPortSouth",
                        handle: None,
                        port: Some("south"),
                        aria: "South port",
                        kind: 3,
                    },
                    HandleSpec {
                        cls: "scene-port-handle scene-port-east",
                        id: "rosoomPortEast",
                        handle: None,
                        port: Some("east"),
                        aria: "East port",
                        kind: 4,
                    },
                    HandleSpec {
                        cls: "scene-port-handle scene-port-west",
                        id: "rosoomPortWest",
                        handle: None,
                        port: Some("west"),
                        aria: "West port",
                        kind: 5,
                    },
                ];
                for spec in ROSOOM_HANDLES {
                    let btn = mk(&d, "button", spec.cls, spec.id);
                    attr(&btn, "type", "button");
                    if let Some(h) = spec.handle {
                        attr(&btn, "data-handle", h);
                    }
                    if let Some(p) = spec.port {
                        attr(&btn, "data-port", p);
                    }
                    attr(&btn, "aria-label", spec.aria);
                    let kind = spec.kind;
                    bag.on(&btn, "pointerdown", move |raw| {
                        let Ok(ev) = raw.dyn_into::<PointerEvent>() else {
                            return;
                        };
                        ev.prevent_default();
                        ev.stop_propagation();
                        let Some(canvas) = doc()
                            .and_then(|d| d.get_element_by_id(CANVAS_ID))
                            .and_then(|el| el.dyn_into::<HtmlCanvasElement>().ok())
                        else {
                            return;
                        };
                        let crect = canvas.get_bounding_client_rect();
                        let sx = (ev.client_x() as f64 - crect.left()) as f32;
                        let sy = (ev.client_y() as f64 - crect.top()) as f32;
                        let Ok(screen_pt) = ScenePoint::new(sx, sy) else {
                            return;
                        };
                        rosoom_state.update(|st| {
                            let Some(page_idx) = st.active_page_summary().map(|p| p.index) else {
                                return;
                            };
                            let Some(node_id) = st.selected_node().map(|n| n.id) else {
                                return;
                            };
                            let target = SceneTarget::Node {
                                page: page_idx,
                                node: node_id,
                            };
                            if let Ok(pt) = st.transform.screen_to_page(screen_pt) {
                                match kind {
                                    0 => {
                                        let _ = st.begin_resize(
                                            target,
                                            ResizeHandle::Se,
                                            pt,
                                            Some(ev.pointer_id()),
                                        );
                                    }
                                    1 => {
                                        let _ = st.begin_rotate(target, pt, Some(ev.pointer_id()));
                                    }
                                    2 => {
                                        let _ = st.begin_connect_drag(
                                            PortRef {
                                                page: page_idx,
                                                node: node_id,
                                                port: ScenePort::North,
                                            },
                                            pt,
                                            Some(ev.pointer_id()),
                                        );
                                    }
                                    3 => {
                                        let _ = st.begin_connect_drag(
                                            PortRef {
                                                page: page_idx,
                                                node: node_id,
                                                port: ScenePort::South,
                                            },
                                            pt,
                                            Some(ev.pointer_id()),
                                        );
                                    }
                                    4 => {
                                        let _ = st.begin_connect_drag(
                                            PortRef {
                                                page: page_idx,
                                                node: node_id,
                                                port: ScenePort::East,
                                            },
                                            pt,
                                            Some(ev.pointer_id()),
                                        );
                                    }
                                    _ => {
                                        let _ = st.begin_connect_drag(
                                            PortRef {
                                                page: page_idx,
                                                node: node_id,
                                                port: ScenePort::West,
                                            },
                                            pt,
                                            Some(ev.pointer_id()),
                                        );
                                    }
                                }
                            }
                        });
                    });
                    let _ = rosoom_ov.append_child(&btn);
                }

                let shara_ov = mk(
                    &d,
                    "div",
                    "scene-selection-overlay scene-selection-overlay-shara2e7",
                    "shara2e7SelectionOverlay",
                );
                for (cls, id, handle, aria, is_rotate) in [
                    (
                        "scene-rotate-handle",
                        "shara2e7RotateHandle",
                        "rotate",
                        "Rotate",
                        true,
                    ),
                    (
                        "scene-resize-handle",
                        "shara2e7ResizeHandle",
                        "se",
                        "Resize",
                        false,
                    ),
                ] {
                    let btn = mk(&d, "button", cls, id);
                    attr(&btn, "type", "button");
                    attr(&btn, "data-handle", handle);
                    attr(&btn, "aria-label", aria);
                    bag.on(&btn, "pointerdown", move |raw| {
                        let Ok(ev) = raw.dyn_into::<PointerEvent>() else {
                            return;
                        };
                        ev.prevent_default();
                        ev.stop_propagation();
                        let Some(canvas) = doc()
                            .and_then(|d| d.get_element_by_id(CANVAS_ID))
                            .and_then(|el| el.dyn_into::<HtmlCanvasElement>().ok())
                        else {
                            return;
                        };
                        let crect = canvas.get_bounding_client_rect();
                        if crect.width() <= 0.0 || crect.height() <= 0.0 {
                            return;
                        }
                        let Some((slide_id, shape_id, slide_w, slide_h)) = shara2e7_state
                            .with_untracked(|d| {
                                let detail = d.active_slide_detail()?;
                                let shape = d.selected_shape_summary()?;
                                let sum = d.summary.as_ref()?;
                                let sw = f32::from_bits(sum.width_bits);
                                let sh = f32::from_bits(sum.height_bits);
                                Some((
                                    detail.id,
                                    shape.id,
                                    if sw > 0.0 { sw } else { 960.0 },
                                    if sh > 0.0 { sh } else { 540.0 },
                                ))
                            })
                        else {
                            return;
                        };
                        let px = ((ev.client_x() as f64 - crect.left()) / crect.width()
                            * slide_w as f64) as f32;
                        let py = ((ev.client_y() as f64 - crect.top()) / crect.height()
                            * slide_h as f64) as f32;
                        let Ok(pt) = ScenePoint::new(px, py) else {
                            return;
                        };
                        shara2e7_state.update(|d| {
                            if is_rotate {
                                let _ =
                                    d.begin_rotate(slide_id, shape_id, pt, Some(ev.pointer_id()));
                            } else {
                                let _ = d.begin_resize(
                                    slide_id,
                                    shape_id,
                                    ResizeHandle::Se,
                                    pt,
                                    Some(ev.pointer_id()),
                                );
                            }
                        });
                    });
                    let _ = shara_ov.append_child(&btn);
                }

                let guides_ov = mk(&d, "div", "scene-snap-guides", "sceneSnapGuides");
                attr(&guides_ov, "aria-hidden", "true");

                let ghost_ov = mk(&d, "div", "scene-drag-ghost", "rosoomDragGhost");
                attr(&ghost_ov, "aria-hidden", "true");

                *els.borrow_mut() = Some(OverlayDom {
                    rosoom_ov,
                    shara_ov,
                    guides_ov,
                    ghost_ov,
                });
            });
        }

        let Some(OverlayDom {
            rosoom_ov,
            shara_ov,
            guides_ov,
            ghost_ov,
        }) = els.borrow().clone()
        else {
            return;
        };

        let is_rosoom = is_rosoom_document.get();
        let is_shara = is_shara2e7_document.get();

        // 1. Rosoom selection overlay
        let rosoom_metrics = if is_rosoom {
            rosoom_state.with(|s| {
                if !s.can_edit() {
                    return None;
                }
                let node = s.selected_node()?;
                let rect = s
                    .gesture
                    .and_then(|g| g.ghost_rect())
                    .unwrap_or(node.bounds);
                let angle = s
                    .gesture
                    .and_then(|g| g.ghost_angle_deg())
                    .unwrap_or_else(|| node.angle.degrees());
                let tl = s
                    .transform
                    .page_to_screen(ScenePoint::new(rect.x(), rect.y()).ok()?)
                    .ok()?;
                let sw = (rect.w() * s.transform.zoom).max(16.0);
                let sh = (rect.h() * s.transform.zoom).max(16.0);
                Some((
                    node.id,
                    tl.x(),
                    tl.y(),
                    sw,
                    sh,
                    rect.x(),
                    rect.y(),
                    rect.w(),
                    rect.h(),
                    angle,
                ))
            })
        } else {
            None
        };
        if let Some((id, lx, ty, sw, sh, rx, ry, rw, rh, ang)) = rosoom_metrics {
            attr(&rosoom_ov, "data-node-id", &id.to_string());
            attr(&rosoom_ov, "data-node-x", &rx.round().to_string());
            attr(&rosoom_ov, "data-node-y", &ry.round().to_string());
            attr(&rosoom_ov, "data-node-w", &rw.round().to_string());
            attr(&rosoom_ov, "data-node-h", &rh.round().to_string());
            attr(&rosoom_ov, "data-node-angle", &ang.round().to_string());
            set_css(&rosoom_ov, "left", &format!("{lx:.1}px"));
            set_css(&rosoom_ov, "top", &format!("{ty:.1}px"));
            set_css(&rosoom_ov, "width", &format!("{sw:.1}px"));
            set_css(&rosoom_ov, "height", &format!("{sh:.1}px"));
            sync_attached(&host_el, &rosoom_ov, true);
        } else {
            sync_attached(&host_el, &rosoom_ov, false);
        }

        // 2. Shara2e7 selection overlay
        let shara_metrics = if is_shara {
            shara2e7_state.with(|d| {
                if d.presenter.is_presenting() || !d.can_edit_slide_text() {
                    return None;
                }
                let shape = d.selected_shape_summary()?;
                let sum = d.summary.as_ref()?;
                let sw = f32::from_bits(sum.width_bits);
                let sh = f32::from_bits(sum.height_bits);
                let slide_w = if sw > 0.0 { sw } else { 960.0 };
                let slide_h = if sh > 0.0 { sh } else { 540.0 };
                let rect = d
                    .gesture
                    .and_then(|g| g.ghost_rect())
                    .unwrap_or(shape.bounds);
                let angle = d
                    .gesture
                    .and_then(|g| g.ghost_angle_deg())
                    .unwrap_or_else(|| shape.angle.degrees());
                let lp = (rect.x() / slide_w * 100.0).clamp(0.0, 96.0);
                let tp = (rect.y() / slide_h * 100.0).clamp(0.0, 96.0);
                let wp = (rect.w() / slide_w * 100.0).clamp(4.0, 100.0);
                let hp = (rect.h() / slide_h * 100.0).clamp(4.0, 100.0);
                Some((
                    shape.id,
                    lp,
                    tp,
                    wp,
                    hp,
                    rect.x(),
                    rect.y(),
                    rect.w(),
                    rect.h(),
                    angle,
                ))
            })
        } else {
            None
        };
        if let Some((id, lp, tp, wp, hp, rx, ry, rw, rh, ang)) = shara_metrics {
            attr(&shara_ov, "data-shape-id", &id.to_string());
            attr(&shara_ov, "data-shape-x", &rx.round().to_string());
            attr(&shara_ov, "data-shape-y", &ry.round().to_string());
            attr(&shara_ov, "data-shape-w", &rw.round().to_string());
            attr(&shara_ov, "data-shape-h", &rh.round().to_string());
            attr(&shara_ov, "data-shape-angle", &ang.round().to_string());
            set_css(&shara_ov, "left", &format!("{lp:.2}%"));
            set_css(&shara_ov, "top", &format!("{tp:.2}%"));
            set_css(&shara_ov, "width", &format!("{wp:.2}%"));
            set_css(&shara_ov, "height", &format!("{hp:.2}%"));
            sync_attached(&host_el, &shara_ov, true);
        } else {
            sync_attached(&host_el, &shara_ov, false);
        }

        // 3. Snap guides
        let guides: Vec<SnapGuide> = if is_rosoom {
            rosoom_state.with(|s| s.active_guides.clone())
        } else {
            shara2e7_state.with(|d| d.active_guides.clone())
        };
        if !guides.is_empty() {
            if let Some(d) = doc() {
                guides_ov.set_text_content(None);
                for g in guides {
                    let line = match g {
                        SnapGuide::Vertical(x) => {
                            let el = mk(&d, "div", "scene-snap-guide-x", "");
                            attr(&el, "data-guide-axis", "x");
                            attr(&el, "data-guide-pos", &x.round().to_string());
                            set_css(&el, "left", &format!("{x:.1}px"));
                            el
                        }
                        SnapGuide::Horizontal(y) => {
                            let el = mk(&d, "div", "scene-snap-guide-y", "");
                            attr(&el, "data-guide-axis", "y");
                            attr(&el, "data-guide-pos", &y.round().to_string());
                            set_css(&el, "top", &format!("{y:.1}px"));
                            el
                        }
                    };
                    let _ = guides_ov.append_child(&line);
                }
            }
            sync_attached(&host_el, &guides_ov, true);
        } else {
            sync_attached(&host_el, &guides_ov, false);
        }

        // 4. Drag ghost
        let ghost_delta = rosoom_state
            .with(|s| s.gesture.map(|g| g.ghost_delta()))
            .or_else(|| shara2e7_state.with(|d| d.gesture.map(|_| (0.0_f32, 0.0_f32))));
        if let Some((dx, dy)) = ghost_delta {
            attr(&ghost_ov, "data-ghost-dx", &dx.round().to_string());
            attr(&ghost_ov, "data-ghost-dy", &dy.round().to_string());
            sync_attached(&host_el, &ghost_ov, true);
        } else {
            sync_attached(&host_el, &ghost_ov, false);
        }
    });

    view! { <div class="scene-canvas-overlays" node_ref=host_ref></div> }
}
