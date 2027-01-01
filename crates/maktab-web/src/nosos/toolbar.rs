//! The formatting toolbar of a document edited in place.
//!
//! One tab stop: the arrow keys move between its buttons. A button acts on the
//! selection of the caret overlay and hands focus back to it.

use super::document::Key;
use super::semantics::paragraph_name;
use super::RichEditor;
use crate::icons;
use crate::locale::LocaleStrings;
use crate::worker_host::EngineView;
use leptos::html::Div;
use leptos::prelude::*;
use maktab_protocol::web::frame::{marks, ParagraphFormat};
use wasm_bindgen::prelude::Closure;
use wasm_bindgen::JsCast;
use web_sys::{Element, Event, EventTarget, HtmlElement, KeyboardEvent, MouseEvent};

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

/// Make `button` the toolbar's one tab stop, so Tab comes back to the button used
/// last, as a roving tab index does.
fn take_stop(bar: &Element, button: &Element) {
    if let Ok(buttons) = bar.query_selector_all("button") {
        for index in 0..buttons.length() {
            if let Some(other) = buttons
                .item(index)
                .and_then(|node| node.dyn_into::<Element>().ok())
            {
                let _ = other.set_attribute("tabindex", "-1");
            }
        }
    }
    let _ = button.set_attribute("tabindex", "0");
}

/// Keep the tab stop on a button that can be used, or Tab passes by the toolbar. While none
/// can, it stays where it was, unless that button is gone.
fn keep_stop(bar: &Element) {
    let find = |what: &str| bar.query_selector(what).ok().flatten();
    if find("[tabindex='0']:not([disabled])").is_some() {
        return;
    }
    let gone = find("[tabindex='0']:not([hidden])").is_none();
    let other = find("button:not([disabled])").or_else(|| find("button").filter(|_| gone));
    if let Some(other) = other {
        take_stop(bar, &other);
    }
}

/// A button pressed in the toolbar becomes its tab stop.
fn used(ev: &MouseEvent) {
    let bar = ev
        .current_target()
        .and_then(|target| target.dyn_into::<Element>().ok());
    let button = ev
        .target()
        .and_then(|target| target.dyn_into::<Element>().ok())
        .and_then(|target| target.closest("button").ok().flatten());
    if let (Some(bar), Some(button)) = (bar, button) {
        take_stop(&bar, &button);
    }
}

/// Move focus to the next or previous enabled button of the toolbar.
fn rove(ev: &KeyboardEvent) {
    let step: i32 = match ev.key().as_str() {
        "ArrowRight" | "ArrowDown" => 1,
        "ArrowLeft" | "ArrowUp" => -1,
        _ => return,
    };
    let Some(bar) = ev
        .current_target()
        .and_then(|target| target.dyn_into::<Element>().ok())
    else {
        return;
    };
    let Ok(buttons) = bar.query_selector_all("button:not([disabled])") else {
        return;
    };
    let count = buttons.length() as i32;
    if count == 0 {
        return;
    }
    let active = document().active_element();
    let current = (0..count).find(|index| {
        buttons
            .item(*index as u32)
            .and_then(|node| node.dyn_into::<Element>().ok())
            == active
    });
    // In a right-to-left toolbar the visual order is mirrored.
    let mirrored = ev.key().starts_with("ArrowL") || ev.key().starts_with("ArrowR");
    let rtl = mirrored
        && document()
            .document_element()
            .and_then(|root| root.get_attribute("dir"))
            .is_some_and(|dir| dir == "rtl");
    let step = if rtl { -step } else { step };
    // From the toolbar itself to its first or last button.
    let next = current.map_or(step.min(0), |current| current + step);
    let next = next.rem_euclid(count);
    if let Some(button) = buttons
        .item(next as u32)
        .and_then(|node| node.dyn_into::<HtmlElement>().ok())
    {
        ev.prevent_default();
        take_stop(&bar, &button);
        let _ = button.focus();
    }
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

/// The buttons that set paragraphs: what they do, their id and what is on them.
const SETS: [(ParagraphFormat, &str, &str); 12] = [
    (ParagraphFormat::Normal, "richNormal", "\u{b6}"),
    (ParagraphFormat::Heading1, "richHeading1", "H1"),
    (ParagraphFormat::Heading2, "richHeading2", "H2"),
    (ParagraphFormat::Heading3, "richHeading3", "H3"),
    (
        ParagraphFormat::AlignStart,
        "richAlignStart",
        icons::ALIGN_LEFT,
    ),
    (
        ParagraphFormat::AlignCenter,
        "richAlignCenter",
        icons::ALIGN_CENTER,
    ),
    (
        ParagraphFormat::AlignEnd,
        "richAlignEnd",
        icons::ALIGN_RIGHT,
    ),
    (ParagraphFormat::Justify, "richJustify", icons::JUSTIFY),
    (ParagraphFormat::Ltr, "richLtr", icons::LEFT_TO_RIGHT),
    (ParagraphFormat::Rtl, "richRtl", icons::RIGHT_TO_LEFT),
    (ParagraphFormat::Bullets, "richBullets", icons::BULLETS),
    (ParagraphFormat::Numbers, "richNumbers", icons::NUMBERS),
];

/// What `aria-pressed` says. Nothing known is some of the selection.
fn pressed(on: Option<bool>) -> &'static str {
    match on {
        Some(true) => "true",
        Some(false) => "false",
        None => "mixed",
    }
}

#[component]
pub fn RichToolbar(
    editor: RichEditor,
    view: RwSignal<EngineView>,
    strings: Memo<LocaleStrings>,
) -> impl IntoView {
    let wrap = NodeRef::<Div>::new();
    let listeners = StoredValue::new_local(Listeners::default());
    // The view changes with every picture, and this hardly ever.
    let paragraphs = Memo::new(move |_| view.with(|view| view.paragraphs));

    on_cleanup(move || {
        listeners.update_value(Listeners::clear);
    });

    let mounted = StoredValue::new_local(false);
    Effect::new(move |_| {
        let Some(host) = wrap.get() else {
            return;
        };
        if mounted.get_value() {
            return;
        }
        mounted.set_value(true);
        let d = document();
        let host_el: Element = host.into();
        let mut bag = Listeners::default();

        let bar = d.create_element("div").expect("div");
        bar.set_class_name("rich-toolbar");
        bar.set_id("richToolbar");
        attr(&bar, "role", "toolbar");
        attr(&bar, "aria-controls", "caretOverlay");
        // Escape goes here from the text. The arrow keys go on to the buttons.
        attr(&bar, "tabindex", "-1");
        bag.on(&bar, "keydown", move |ev| {
            if let Ok(kev) = ev.dyn_into::<KeyboardEvent>() {
                let plain = !kev.ctrl_key() && !kev.alt_key() && !kev.meta_key();
                if plain && matches!(kev.key().as_str(), "Escape" | "F6") {
                    kev.prevent_default();
                    return editor.focus();
                }
                rove(&kev);
            }
        });
        bag.on(&bar, "click", move |ev| {
            if let Ok(mev) = ev.dyn_into::<MouseEvent>() {
                used(&mev);
            }
        });

        let mk_btn = |bag: &mut Listeners,
                      cls: &str,
                      id: &str,
                      tab: &str,
                      keys: Option<&str>,
                      mut on_click: Box<dyn FnMut()>|
         -> Element {
            let b = d.create_element("button").expect("button");
            b.set_class_name(cls);
            b.set_id(id);
            attr(&b, "type", "button");
            attr(&b, "tabindex", tab);
            if let Some(k) = keys {
                attr(&b, "aria-keyshortcuts", k);
            }
            // A pointer press must not take the selection away from the overlay.
            bag.on(&b, "mousedown", move |ev| {
                ev.prevent_default();
            });
            bag.on(&b, "click", move |_| on_click());
            b
        };

        let bold = mk_btn(
            &mut bag,
            "btn rich-btn rich-bold",
            "richBold",
            "0",
            Some("Control+B Meta+B"),
            Box::new(move || editor.tool(Key::Bold)),
        );
        let italic = mk_btn(
            &mut bag,
            "btn rich-btn rich-italic",
            "richItalic",
            "-1",
            Some("Control+I Meta+I"),
            Box::new(move || editor.tool(Key::Italic)),
        );
        let underline = mk_btn(
            &mut bag,
            "btn rich-btn rich-underline",
            "richUnderline",
            "-1",
            Some("Control+U Meta+U"),
            Box::new(move || editor.tool(Key::Underline)),
        );
        let clear = mk_btn(
            &mut bag,
            "btn rich-btn",
            "richClear",
            "-1",
            None,
            Box::new(move || editor.tool(Key::Clear)),
        );
        let sets = SETS.map(|(format, id, _)| {
            mk_btn(
                &mut bag,
                "btn rich-btn",
                id,
                "-1",
                None,
                Box::new(move || editor.tool(Key::Paragraph(format))),
            )
        });
        let undo = mk_btn(
            &mut bag,
            "btn rich-btn",
            "richUndo",
            "-1",
            Some("Control+Z Meta+Z"),
            Box::new(move || editor.tool(Key::Undo)),
        );
        let redo = mk_btn(
            &mut bag,
            "btn rich-btn",
            "richRedo",
            "-1",
            Some("Control+Y Meta+Shift+Z"),
            Box::new(move || editor.tool(Key::Redo)),
        );

        let zoom = mk_btn(
            &mut bag,
            "btn rich-btn",
            "richZoom",
            "-1",
            None,
            Box::new(move || editor.zoom()),
        );

        let around = [&bold, &italic, &underline, &clear];
        for b in around.into_iter().chain(&sets).chain([&undo, &redo, &zoom]) {
            crate::scene_views::with_tip(&d, &bar, b);
        }

        // Outside the toolbar, which holds controls only.
        let announce = d.create_element("span").expect("span");
        announce.set_class_name("visually-hidden");
        announce.set_id("richAnnounce");
        attr(&announce, "role", "status");
        attr(&announce, "aria-live", "polite");

        let _ = host_el.append_child(&bar);
        let _ = host_el.append_child(&announce);
        listeners.set_value(bag);

        // Only for a page that is wider than its view.
        let around = bar.clone();
        let fit = Memo::new(move |_| view.with(|view| (view.fit.is_narrow(), view.fit.moved)));
        Effect::new(move |_| {
            let (narrow, moved) = fit.get();
            strings.with(|s| {
                let (glyph, label) = if moved {
                    (icons::FIT_PAGE, &s.rich_fit)
                } else {
                    (icons::ZOOM_IN, &s.rich_larger)
                };
                crate::scene_views::dress(&zoom, glyph, label);
            });
            if !narrow && document().active_element().as_ref() == Some(&zoom) {
                // The keyboard stays in the toolbar.
                if let Some(bar) = around.dyn_ref::<HtmlElement>() {
                    let _ = bar.focus();
                }
            }
            set_flag(&zoom, "hidden", !narrow);
            set_flag(&zoom, "disabled", !narrow);
            // The buttons are back after the word that is composed, and so is their stop.
            if !editor.composing.get_untracked() {
                keep_stop(&around);
            }
        });
        Effect::new(move |_| {
            let s = strings.get();
            // A key pressed while the engine is busy takes its turn.
            let idle = editor.surface.get().is_none() || editor.composing.get();
            let p = editor.pressed.get();
            attr(&bar, "aria-label", &s.rich_toolbar_label);
            for (b, label, glyph) in [
                (&bold, &s.rich_bold, "B"),
                (&italic, &s.rich_italic, "I"),
                (&underline, &s.rich_underline, "U"),
                (&clear, &s.rich_clear_format, "Tx"),
                (&undo, &s.rich_undo, icons::UNDO),
                (&redo, &s.rich_redo, icons::REDO),
            ] {
                crate::scene_views::dress(b, glyph, label);
                set_flag(b, "disabled", idle);
            }
            for (b, mark) in [
                (&bold, marks::BOLD),
                (&italic, marks::ITALIC),
                (&underline, marks::UNDERLINE),
            ] {
                attr(b, "aria-pressed", pressed(Some(p & mark != 0)));
            }
            let look = editor.look.get();
            let sets_them = paragraphs.get();
            for (b, (format, _, glyph)) in sets.iter().zip(SETS) {
                crate::scene_views::dress(b, glyph, paragraph_name(format, &s));
                set_flag(b, "disabled", idle || !sets_them);
                attr(b, "aria-pressed", pressed(look.has(format)));
            }
            set_text(&announce, &editor.said.get());
            if !editor.composing.get() {
                keep_stop(&bar);
            }
        });
    });

    view! {
        <div node_ref=wrap></div>
    }
}
