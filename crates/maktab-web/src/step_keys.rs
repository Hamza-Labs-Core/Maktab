//! Undo and Redo by the keyboard for slides, diagrams and PDF files: the keys do what the
//! two buttons do, wherever the focus is, except in a field that is being typed in.

use crate::commands::StepKey;
use crate::icons;
use crate::jadawel::views::is_mac;
use crate::locale::LocaleStrings;
use crate::scene_format::is_begun;
use crate::scene_views::{attr, dress, set_flag};
use wasm_bindgen::JsCast;
use web_sys::{Document, Element, FocusOptions, HtmlElement, HtmlInputElement, KeyboardEvent};

/// The Undo and the Redo button of an editor.
pub type StepButtons = [&'static str; 2];
pub const DIAGRAM: StepButtons = ["rosoomUndo", "rosoomRedo"];
pub const DECK: StepButtons = ["shara2e7Undo", "shara2e7Redo"];
pub const PDF: StepButtons = ["pdfUndo", "pdfRedo"];

/// `el` takes letters, or is in a question that waits for an answer. The browser undoes what
/// was typed there. A size or width that is not being typed is no such field.
fn keeps_keys(el: &Element) -> bool {
    let inside = |which: &str| el.closest(which).ok().flatten().is_some();
    if inside("textarea, [contenteditable]:not([contenteditable='false']), [role=dialog], [role=alertdialog]") {
        return true;
    }
    let Some(input) = el.dyn_ref::<HtmlInputElement>() else {
        return is_begun(el);
    };
    let types = !matches!(
        input.type_().as_str(),
        "button" | "checkbox" | "color" | "file" | "radio" | "range"
    );
    is_begun(el) || types && !inside(".shape-field")
}

/// Do what the button for `key` does. `can_edit`: the document is not only shown.
/// `waits`: the last such step is still on its way, and whether another one is there to
/// take back is not known before it arrives.
pub fn press(ev: &KeyboardEvent, buttons: StepButtons, key: StepKey, can_edit: bool, waits: bool) {
    let Some(d) = web_sys::window().and_then(|w| w.document()) else {
        return;
    };
    if ev.default_prevented() || d.active_element().is_some_and(|el| keeps_keys(&el)) {
        return;
    }
    let button = d.get_element_by_id(buttons[key as usize]);
    let Some(button) = button.and_then(|b| b.dyn_into::<HtmlElement>().ok()) else {
        return;
    };
    let off = button.has_attribute("disabled");
    if off && !can_edit {
        return;
    }
    // Else the browser may undo in a field that was typed in before.
    ev.prevent_default();
    if !off && !waits {
        button.click();
    }
}

/// Icon, name and keys of an Undo or Redo button.
pub fn dress_step(button: &Element, key: StepKey, s: &LocaleStrings) {
    let (icon, name, keys, own) = match key {
        StepKey::Undo => (
            icons::UNDO,
            &s.pdf_undo,
            "Control+Z Meta+Z",
            ["Ctrl+Z", "⌘Z"],
        ),
        StepKey::Redo => (
            icons::REDO,
            &s.pdf_redo,
            "Control+Y Control+Shift+Z Meta+Shift+Z",
            ["Ctrl+Y", "⇧⌘Z"],
        ),
    };
    // The keys run from left to right in Arabic words too.
    let own = own[usize::from(is_mac())];
    dress(button, icon, &format!("{name} (\u{2066}{own}\u{2069})"));
    attr(button, "aria-keyshortcuts", keys);
}

/// Like [`dress_step`] for both buttons of an editor.
pub fn dress_steps(d: &Document, buttons: StepButtons, s: &LocaleStrings) {
    for (id, key) in buttons.into_iter().zip([StepKey::Undo, StepKey::Redo]) {
        if let Some(button) = d.get_element_by_id(id) {
            dress_step(&button, key, s);
        }
    }
}

/// Turn an Undo or Redo button on or off. One that goes off while it has the focus gives it
/// to the page: a button that is off gets no keys, so the next ones would do nothing.
pub fn set_step(button: &Element, off: bool) {
    let d = button.owner_document();
    let leaves = off
        && !button.has_attribute("disabled")
        && d.as_ref().and_then(Document::active_element).as_ref() == Some(button);
    set_flag(button, "disabled", off);
    let page = d.filter(|_| leaves);
    let page = page.and_then(|d| d.get_element_by_id("pdfViewport"));
    if let Some(page) = page.and_then(|page| page.dyn_into::<HtmlElement>().ok()) {
        let options = FocusOptions::new();
        options.set_prevent_scroll(true);
        let _ = page.focus_with_options(&options);
    }
}
