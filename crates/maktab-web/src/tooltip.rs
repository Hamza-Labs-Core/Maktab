//! One accessible tooltip pattern for every icon-only control and state icon.
//!
//! Markup contract: the anchor (a control, or a `role="img"` state icon) has an
//! `aria-label`, `aria-describedby` and `data-tip`, both naming the id of a sibling
//! `<span role="tooltip" class="tip">`. The tooltip text is the anchor's label plus its
//! shortcut, so assistive technology reads the same words the tooltip shows.
//!
//! The tooltip is shown on pointer hover and on keyboard focus (`:focus-visible`), is
//! hidden on pointer leave, blur, scroll and Escape, and is positioned with `fixed`
//! coordinates so scrolling toolbars never clip it.

use leptos::ev;
use leptos::prelude::*;
use wasm_bindgen::JsCast;
use web_sys::{Element, HtmlElement};

const GAP: f64 = 6.0;
const MARGIN: f64 = 4.0;

/// The tooltip span for an anchor: the label, then the shortcut chip when there is one.
pub fn tip(
    id: impl Into<String>,
    text: impl Fn() -> String + Send + Sync + 'static,
    shortcut: Option<&'static str>,
) -> impl IntoView {
    tip_inner(id.into(), Box::new(text), shortcut)
}

fn tip_inner(
    id: String,
    text: Box<dyn Fn() -> String + Send + Sync>,
    shortcut: Option<&'static str>,
) -> impl IntoView {
    let span = NodeRef::<leptos::html::Span>::new();
    let mounted = StoredValue::new_local(false);
    let label = StoredValue::new_local(text);
    Effect::new(move |_| {
        let Some(host) = span.get() else {
            return;
        };
        if mounted.get_value() {
            return;
        }
        mounted.set_value(true);
        let d = document();
        let host_el: Element = host.into();
        let txt = d.create_element("span").expect("span");
        txt.set_class_name("tip-text");
        let _ = host_el.append_child(&txt);
        if let Some(keys) = shortcut {
            let kbd = d.create_element("kbd").expect("kbd");
            kbd.set_class_name("tip-kbd");
            kbd.set_text_content(Some(keys));
            let _ = host_el.append_child(&kbd);
        }
        Effect::new(move |_| {
            let val = label.with_value(|f| f());
            if txt.text_content().as_deref() != Some(val.as_str()) {
                txt.set_text_content(Some(&val));
            }
        });
    });
    view! {
        <span class="tip" role="tooltip" id=id node_ref=span></span>
    }
}

fn anchor_from(target: Option<web_sys::EventTarget>) -> Option<Element> {
    target?
        .dyn_into::<Element>()
        .ok()?
        .closest("[data-tip]")
        .ok()
        .flatten()
}

fn tip_for(anchor: &Element) -> Option<HtmlElement> {
    let id = anchor.get_attribute("data-tip")?;
    document().get_element_by_id(&id)?.dyn_into().ok()
}

fn hide_all() {
    if let Ok(open) = document().query_selector_all(".tip.open") {
        for index in 0..open.length() {
            if let Some(el) = open.get(index).and_then(|n| n.dyn_into::<Element>().ok()) {
                let _ = el.class_list().remove_1("open");
            }
        }
    }
}

fn show(anchor: &Element) {
    let Some(tip) = tip_for(anchor) else {
        return;
    };
    hide_all();
    let _ = tip.class_list().add_1("open");
    let rect = anchor.get_bounding_client_rect();
    let win = window();
    let vw = win
        .inner_width()
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    let vh = win
        .inner_height()
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    let width = f64::from(tip.offset_width());
    let height = f64::from(tip.offset_height());
    let centre = rect.left() + rect.width() / 2.0;
    let left = (centre - width / 2.0).clamp(MARGIN, (vw - width - MARGIN).max(MARGIN));
    let below = rect.bottom() + GAP;
    let top = if below + height > vh - MARGIN {
        (rect.top() - GAP - height).max(MARGIN)
    } else {
        below
    };
    let style = tip.style();
    let _ = style.set_property("left", &format!("{left}px"));
    let _ = style.set_property("top", &format!("{top}px"));
}

/// Install the window listeners that show, place and hide tooltips. Call once from the
/// root component; the listeners are removed when it unmounts.
pub fn install() {
    let over = window_event_listener(ev::pointerover, |ev| {
        if let Some(anchor) = anchor_from(ev.target()) {
            show(&anchor);
        }
    });
    let out = window_event_listener(ev::pointerout, |ev| {
        let from = anchor_from(ev.target());
        let to = anchor_from(ev.related_target());
        if from.is_some() && from != to {
            hide_all();
        }
    });
    let focus_in = window_event_listener(ev::focusin, |ev| {
        let Some(anchor) = anchor_from(ev.target()) else {
            hide_all();
            return;
        };
        if anchor.matches(":focus-visible").unwrap_or(false) {
            show(&anchor);
        }
    });
    let focus_out = window_event_listener(ev::focusout, |_| hide_all());
    let scroll = window_event_listener(ev::scroll, |_| hide_all());
    let escape = window_event_listener(ev::keydown, |ev| {
        if ev.key() == "Escape" {
            hide_all();
        }
    });
    on_cleanup(move || {
        over.remove();
        out.remove();
        focus_in.remove();
        focus_out.remove();
        scroll.remove();
        escape.remove();
    });
}
