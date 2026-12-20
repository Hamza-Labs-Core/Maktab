//! The formatting toolbar of a document edited in place.
//!
//! One tab stop: the arrow keys move between its buttons. A button acts on the
//! selection of the caret overlay and hands focus back to it.

use super::RichEditor;
use crate::locale::LocaleStrings;
use leptos::ev;
use leptos::prelude::*;
use maktab_protocol::web::frame::{marks, FormatPatch};
use wasm_bindgen::JsCast;

const PLAIN: FormatPatch = FormatPatch {
    bold: Some(false),
    italic: Some(false),
    underline: Some(false),
};

/// Make `button` the toolbar's one tab stop, so Tab comes back to the button used
/// last, as a roving tab index does.
fn take_stop(bar: &web_sys::Element, button: &web_sys::Element) {
    if let Ok(buttons) = bar.query_selector_all("button") {
        for index in 0..buttons.length() {
            if let Some(other) = buttons
                .item(index)
                .and_then(|node| node.dyn_into::<web_sys::Element>().ok())
            {
                let _ = other.set_attribute("tabindex", "-1");
            }
        }
    }
    let _ = button.set_attribute("tabindex", "0");
}

/// A button pressed in the toolbar becomes its tab stop.
fn used(ev: &ev::MouseEvent) {
    let bar = ev
        .current_target()
        .and_then(|target| target.dyn_into::<web_sys::Element>().ok());
    let button = ev
        .target()
        .and_then(|target| target.dyn_into::<web_sys::Element>().ok())
        .and_then(|target| target.closest("button").ok().flatten());
    if let (Some(bar), Some(button)) = (bar, button) {
        take_stop(&bar, &button);
    }
}

/// Move focus to the next or previous enabled button of the toolbar.
fn rove(ev: &ev::KeyboardEvent) {
    let step: i32 = match ev.key().as_str() {
        "ArrowRight" | "ArrowDown" => 1,
        "ArrowLeft" | "ArrowUp" => -1,
        _ => return,
    };
    let Some(bar) = ev
        .current_target()
        .and_then(|target| target.dyn_into::<web_sys::Element>().ok())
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
    let current = (0..count)
        .find(|index| {
            buttons
                .item(*index as u32)
                .and_then(|node| node.dyn_into::<web_sys::Element>().ok())
                == active
        })
        .unwrap_or(0);
    // In a right-to-left toolbar the visual order is mirrored.
    let mirrored = ev.key().starts_with("ArrowL") || ev.key().starts_with("ArrowR");
    let rtl = mirrored
        && document()
            .document_element()
            .and_then(|root| root.get_attribute("dir"))
            .is_some_and(|dir| dir == "rtl");
    let next = (current + if rtl { -step } else { step }).rem_euclid(count);
    if let Some(button) = buttons
        .item(next as u32)
        .and_then(|node| node.dyn_into::<web_sys::HtmlElement>().ok())
    {
        ev.prevent_default();
        take_stop(&bar, &button);
        let _ = button.focus();
    }
}

#[component]
pub fn RichToolbar(editor: RichEditor, strings: Memo<LocaleStrings>) -> impl IntoView {
    let idle = move || editor.surface.get().is_none() || editor.busy.get();
    // A pointer press must not take the selection away from the overlay.
    let keep = |ev: ev::MouseEvent| ev.prevent_default();
    // A switch says whether the selection has its format, as Word's buttons do.
    let pressed = move |mark: u8| move || (editor.pressed.get() & mark != 0).to_string();
    view! {
        <div
            class="rich-toolbar"
            id="richToolbar"
            role="toolbar"
            aria-label=move || strings.get().rich_toolbar_label
            aria-controls="caretOverlay"
            on:keydown=move |ev: ev::KeyboardEvent| rove(&ev)
            on:click=move |ev: ev::MouseEvent| used(&ev)
        >
            <button type="button" class="btn rich-btn rich-bold" id="richBold" tabindex="0"
                aria-keyshortcuts="Control+B Meta+B" disabled=idle aria-pressed=pressed(marks::BOLD)
                on:mousedown=keep on:click=move |_| editor.toggle(marks::BOLD)>
                {move || strings.get().rich_bold}
            </button>
            <button type="button" class="btn rich-btn rich-italic" id="richItalic" tabindex="-1"
                aria-keyshortcuts="Control+I Meta+I" disabled=idle aria-pressed=pressed(marks::ITALIC)
                on:mousedown=keep on:click=move |_| editor.toggle(marks::ITALIC)>
                {move || strings.get().rich_italic}
            </button>
            <button type="button" class="btn rich-btn rich-underline" id="richUnderline" tabindex="-1"
                aria-keyshortcuts="Control+U Meta+U" disabled=idle aria-pressed=pressed(marks::UNDERLINE)
                on:mousedown=keep on:click=move |_| editor.toggle(marks::UNDERLINE)>
                {move || strings.get().rich_underline}
            </button>
            <button type="button" class="btn rich-btn" id="richClear" tabindex="-1" disabled=idle
                on:mousedown=keep on:click=move |_| editor.format(PLAIN)>
                {move || strings.get().rich_clear_format}
            </button>
            <button type="button" class="btn rich-btn" id="richUndo" tabindex="-1"
                aria-keyshortcuts="Control+Z Meta+Z" disabled=idle
                on:mousedown=keep on:click=move |_| editor.undo()>
                {move || strings.get().rich_undo}
            </button>
            <button type="button" class="btn rich-btn" id="richRedo" tabindex="-1"
                aria-keyshortcuts="Control+Y Meta+Shift+Z" disabled=idle
                on:mousedown=keep on:click=move |_| editor.redo()>
                {move || strings.get().rich_redo}
            </button>
        </div>
        // Outside the toolbar, which holds controls only.
        <span class="visually-hidden" id="richAnnounce" role="status" aria-live="polite">
            {move || editor.said.get()}
        </span>
    }
}
