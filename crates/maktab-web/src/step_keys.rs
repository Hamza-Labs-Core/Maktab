//! Undo and Redo by the keyboard for slides, diagrams and PDF files: the keys do what the
//! two buttons do, wherever the focus is, except in a field that is being typed in.

use crate::commands::StepKey;
use crate::icons;
use crate::jadawel::views::is_mac;
use crate::locale::LocaleStrings;
use crate::scene::Steps;
use crate::scene_format::is_begun;
use crate::scene_views::{attr, dress};
use leptos::prelude::*;
use maktab_protocol::web::scene::SceneOp;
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
/// `asks`: told whether the button is on, says whether to press it now.
pub fn press(
    ev: &KeyboardEvent,
    buttons: StepButtons,
    key: StepKey,
    can_edit: bool,
    asks: impl FnOnce(bool) -> bool,
) {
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
    let on = !button.has_attribute("disabled");
    if !on && !can_edit {
        return;
    }
    // Else the browser may undo in a field that was typed in before.
    ev.prevent_default();
    if asks(on) {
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

/// Do `key`, or remember it for after the answer it depends on. For the two buttons.
pub fn step<S: Steps + Send + Sync + 'static>(
    editor: RwSignal<S>,
    key: StepKey,
    emit: impl Fn(SceneOp),
) {
    if asks(editor, key, true, false) {
        emit(op_of(key));
    }
}

/// See [`crate::commands::StepLine::asks`].
pub fn asks<S: Steps + Send + Sync + 'static>(
    editor: RwSignal<S>,
    key: StepKey,
    on: bool,
    repeats: bool,
) -> bool {
    let now = editor.try_update_untracked(|st| st.sent_edits().asks_step(key, on, repeats));
    now == Some(true)
}

/// Do the next remembered press, if the answer it waited for is there. `on`: whether the
/// document has an Undo and a Redo.
pub fn go_on<S: Steps + Send + Sync + 'static>(
    editor: RwSignal<S>,
    on: [bool; 2],
    emit: impl Fn(SceneOp),
) {
    let next = editor.try_update_untracked(|st| st.sent_edits().next_step(on));
    if let Some(key) = next.flatten() {
        untrack(|| emit(op_of(key)));
        let _ = editor.try_update_untracked(|st| st.sent_edits().step_done());
    }
}

fn op_of(key: StepKey) -> SceneOp {
    match key {
        StepKey::Undo => SceneOp::Undo,
        StepKey::Redo => SceneOp::Redo,
    }
}

/// Called after the controls of an editor were turned on and off. If the one with the focus
/// is off now, the page gets the focus: Firefox sends the keys to a control that is off, and
/// nobody hears of them. Not from a field that was typed in: the next letters would take the
/// place of the text of the selected shape. Controls outside the editor are not its own.
pub fn leave_what_is_off(d: &Document) {
    const OFF: &str = ":is(#rosoomEditor, #shara2e7Editor, #wathaeqViewer) :disabled";
    let leaves = d
        .active_element()
        .is_some_and(|el| el.matches(OFF).unwrap_or(false) && !keeps_keys(&el));
    let page = d.get_element_by_id("pdfViewport").filter(|_| leaves);
    if let Some(page) = page.and_then(|page| page.dyn_into::<HtmlElement>().ok()) {
        let options = FocusOptions::new();
        options.set_prevent_scroll(true);
        let _ = page.focus_with_options(&options);
    }
}
