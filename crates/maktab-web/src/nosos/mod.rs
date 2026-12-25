//! Editing a Nosos document in place.
//!
//! [`document`] decides, without I/O, what one paragraph's input surface shows and
//! what the engine is asked. [`semantics`] says what the accessibility tree and the
//! layout make of it. The rest binds both to the browser: a native textarea over the
//! active paragraph, the toolbar, and the review of a draft that could not be applied.

pub mod document;
pub mod semantics;
#[cfg(target_arch = "wasm32")]
pub mod toolbar;

#[cfg(target_arch = "wasm32")]
pub use wired::{DraftReview, RichEditor, RichOverlay};

#[cfg(target_arch = "wasm32")]
mod wired {
    use super::document::{key_of, Notice, RichDocument, Step, Surface};
    use super::semantics;
    use crate::locale::{Locale, LocaleStrings};
    use crate::supervisor::EngineStatus;
    use crate::worker_host::{EngineEvent, EngineHost, EngineView, CANVAS_ID};
    use leptos::ev;
    use leptos::html::{Div, Textarea};
    use leptos::prelude::*;
    use maktab_protocol::web::frame::{FormatPatch, Point};
    use maktab_protocol::web::WebErrorCode;
    use wasm_bindgen::prelude::Closure;
    use wasm_bindgen::JsCast;
    use web_sys::{Element, Event, EventTarget, InputEvent, KeyboardEvent};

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

    /// Binds one [`RichDocument`] to the engine host and the overlay element.
    #[derive(Clone, Copy)]
    pub struct RichEditor {
        doc: StoredValue<RichDocument, LocalStorage>,
        host: StoredValue<EngineHost, LocalStorage>,
        area: NodeRef<Textarea>,
        /// Focus is arriving with a pointer, which says where the caret goes.
        by_pointer: StoredValue<bool>,
        /// Paragraph the overlay element last showed.
        shown: StoredValue<Option<u32>>,
        pub surface: RwSignal<Option<Surface>>,
        pub draft: RwSignal<Option<String>>,
        pub composing: RwSignal<bool>,
        pub busy: RwSignal<bool>,
        /// Text waits for the first caret.
        ahead: RwSignal<bool>,
        /// Last thing to tell the user, with a counter so a repeat is told again.
        pub notice: RwSignal<Option<(Notice, u32)>>,
        /// Bold, italic and underline of the selection, as marks: what the toolbar
        /// shows pressed.
        pub pressed: RwSignal<u8>,
        /// A change said politely to a screen reader, such as "Bold on".
        pub said: RwSignal<String>,
    }

    impl RichEditor {
        pub fn new(host: StoredValue<EngineHost, LocalStorage>) -> Self {
            // Nothing is asked of the engine before its worker is ready.
            let mut doc = RichDocument::new();
            doc.suspend();
            Self {
                doc: StoredValue::new_local(doc),
                host,
                area: NodeRef::new(),
                by_pointer: StoredValue::new(false),
                shown: StoredValue::new(None),
                surface: RwSignal::new(None),
                draft: RwSignal::new(None),
                composing: RwSignal::new(false),
                busy: RwSignal::new(false),
                ahead: RwSignal::new(false),
                notice: RwSignal::new(None),
                pressed: RwSignal::new(0),
                said: RwSignal::new(String::new()),
            }
        }

        /// Something typed is not in the document: it waits for the first caret, or for
        /// the user to insert or drop it.
        pub fn has_loose_text(&self) -> bool {
            self.ahead.get() || self.draft.with(Option::is_some)
        }

        /// What the toolbar shows follows the selection.
        fn refresh_pressed(&self) {
            let marks = self.doc.read_value().marks(self.selection());
            if self.pressed.get_untracked() != marks {
                self.pressed.set(marks);
            }
        }

        fn selection(&self) -> (u32, u32) {
            self.area.get_untracked().map_or((0, 0), |area| {
                let start = area.selection_start().ok().flatten().unwrap_or(0);
                let end = area.selection_end().ok().flatten().unwrap_or(start);
                (start, end)
            })
        }

        fn value(&self) -> String {
            self.area
                .get_untracked()
                .map_or_else(String::new, |area| area.value())
        }

        /// Carry out one step. True when the event was consumed.
        fn apply(&self, step: Step) -> bool {
            use super::document::Intent;
            let host = self.host.get_value();
            let mut refused = false;
            for intent in step.intents {
                match intent {
                    Intent::Locate(point) => host.locate(point),
                    Intent::Edit(command) => refused |= !host.edit(command),
                }
            }
            if step.render {
                self.render();
            }
            if let Some(notice) = step.notice {
                let count = self.notice.get_untracked().map_or(0, |(_, count)| count);
                self.notice.set(Some((notice, count.wrapping_add(1))));
            }
            if refused {
                // The edit never left the shell: the surface goes back to the engine's text.
                let step = self.doc.write_value().rejected(WebErrorCode::Limit);
                self.apply(step);
            }
            self.composing.set(self.doc.read_value().is_composing());
            self.busy.set(self.doc.read_value().is_busy());
            let ahead = !self.doc.read_value().ahead().is_empty();
            if self.ahead.get_untracked() != ahead {
                self.ahead.set(ahead);
            }
            self.refresh_pressed();
            step.handled
        }

        /// Put the document state into the overlay. A composing surface is left alone.
        fn render(&self) {
            let (surface, draft, composing) = {
                let doc = self.doc.read_value();
                (
                    doc.surface(),
                    doc.draft().map(str::to_owned),
                    doc.is_composing(),
                )
            };
            if let (Some(area), Some(surface), false) =
                (self.area.get_untracked(), surface.as_ref(), composing)
            {
                // The selection is the user's while the same text of the same
                // paragraph stays under it. It moves only with the text.
                let moved = self.shown.get_value() != Some(surface.block);
                let changed = area.value() != surface.text;
                if changed {
                    area.set_value(&surface.text);
                }
                if moved || changed {
                    let _ = area.set_selection_range(surface.select.0, surface.select.1);
                }
                self.shown.set_value(Some(surface.block));
            }
            if let (Some(area), None, false) =
                (self.area.get_untracked(), surface.as_ref(), composing)
            {
                // Only what was typed ahead of the first caret, if anything.
                let ahead = self.doc.read_value().ahead().to_owned();
                if area.value() != ahead {
                    area.set_value(&ahead);
                }
            }
            if let Some(surface) = surface.as_ref() {
                let host = self.host.get_value();
                let height = document()
                    .get_element_by_id(CANVAS_ID)
                    .map_or(0, |canvas| canvas.client_height());
                if let Some(top) = semantics::scroll_into_view(surface.caret, host.scroll(), height)
                {
                    host.scroll_to(top);
                }
            }
            if self.draft.with_untracked(|old| *old != draft) {
                self.draft.set(draft);
            }
            // Placed before anything says which paragraph this is, so the box and
            // its name never disagree.
            self.place(surface.as_ref());
            self.surface.set(surface);
        }

        /// Put the overlay's box on its paragraph. Through the style object: the
        /// content policy refuses style attributes.
        fn place(&self, surface: Option<&Surface>) {
            let Some(area) = self.area.get_untracked() else {
                return;
            };
            let style = semantics::overlay_style(surface, self.host.get_value().scroll());
            // The element's own style object, not the view builder's `style`.
            let element: &web_sys::HtmlElement = &area;
            let css = web_sys::HtmlElement::style(element);
            for name in semantics::OVERLAY_PROPERTIES {
                let _ = css.remove_property(name);
            }
            for (name, value) in style.split(';').filter_map(|part| part.split_once(':')) {
                let _ = css.set_property(name, value);
            }
        }

        /// Forget the document, when another one is opened or it is closed.
        pub fn reset(&self) {
            {
                let mut doc = self.doc.write_value();
                doc.reset();
                doc.suspend();
            }
            self.shown.set_value(None);
            if let Some(area) = self.area.get_untracked() {
                area.set_value("");
            }
            self.surface.set(None);
            self.draft.set(None);
            self.composing.set(false);
            self.busy.set(false);
            self.ahead.set(false);
            self.notice.set(None);
            self.pressed.set(0);
            self.said.set(String::new());
        }

        /// Follow the engine: geometry is void while its worker restarts.
        pub fn status(&self, view: EngineView) {
            if !view.rich {
                return;
            }
            let step = {
                let mut doc = self.doc.write_value();
                match view.status {
                    EngineStatus::Ready => doc.resume(),
                    _ => doc.suspend(),
                }
            };
            self.apply(step);
        }

        /// One event of the engine about the document.
        pub fn event(&self, event: &EngineEvent) {
            let step = {
                let mut doc = self.doc.write_value();
                match event {
                    EngineEvent::Selection(selection) => doc.place(selection.focus),
                    EngineEvent::HitFailed => doc.missed(),
                    EngineEvent::Caret(caret) => doc.located(caret.clone()),
                    EngineEvent::CaretFailed(code) => doc.locate_failed(*code),
                    EngineEvent::Advanced { idle } => doc.advanced(*idle),
                    EngineEvent::Rejected(code) => doc.rejected(*code),
                    EngineEvent::Exported(_) | EngineEvent::ExportFailed(_) => return,
                }
            };
            self.apply(step);
        }

        /// A pointer went down on the page, in document pixels.
        pub fn pointer(&self, x: i32, y: i32) {
            self.by_pointer.set_value(true);
            self.focus();
            self.by_pointer.set_value(false);
            let asked = self.host.get_value().hit(Point { x, y });
            self.doc.write_value().pressed(asked);
        }

        pub fn focus(&self) {
            if let Some(area) = self.area.get_untracked() {
                let _ = area.focus();
            }
        }

        /// Switch bold, italic or underline, one of the marks, from the toolbar.
        pub fn toggle(&self, mark: u8) {
            let select = self.selection();
            let step = self.doc.write_value().toggle(mark, select);
            self.apply(step);
            self.focus();
        }

        pub fn format(&self, patch: FormatPatch) {
            let select = self.selection();
            let step = self.doc.write_value().format(patch, select);
            self.apply(step);
            self.focus();
        }

        pub fn undo(&self) {
            let step = self.doc.write_value().undo();
            self.apply(step);
            self.focus();
        }

        pub fn redo(&self) {
            let step = self.doc.write_value().redo();
            self.apply(step);
            self.focus();
        }

        /// Insert the kept draft at the caret, after the user asked for it.
        pub fn apply_draft(&self) {
            let select = self.selection();
            let step = self.doc.write_value().apply_draft(select);
            self.apply(step);
            self.focus();
        }

        pub fn discard_draft(&self) {
            let step = self.doc.write_value().discard_draft();
            self.apply(step);
            self.focus();
        }

        fn on_focus(&self) {
            if self.by_pointer.get_value() {
                return;
            }
            // Reached by keyboard with no paragraph yet: start at the first one.
            let step = self.doc.write_value().enter();
            self.apply(step);
        }

        fn on_key(&self, ev: &ev::KeyboardEvent) {
            if ev.is_composing() || ev.key_code() == 229 || ev.alt_key() {
                return;
            }
            let command = ev.ctrl_key() || ev.meta_key();
            let (name, code) = (ev.key(), ev.code());
            if name.starts_with("Arrow")
                || matches!(name.as_str(), "Home" | "End" | "PageUp" | "PageDown")
            {
                // The caret moves: what is typed next is a new undo step.
                self.doc.write_value().moved();
            }
            let Some(key) = key_of(&name, &code, command, ev.shift_key()) else {
                return;
            };
            let select = self.selection();
            let step = self.doc.write_value().key(key, select);
            if self.apply(step) {
                ev.prevent_default();
            }
        }

        /// The browser's own undo and redo, from its menu, are the document's. A deletion
        /// says whether something was selected.
        fn on_before_input(&self, ev: &ev::InputEvent) {
            let kind = ev.input_type();
            let (start, end) = self.selection();
            self.doc
                .write_value()
                .before_input(kind.starts_with("delete") && start == end);
            let undo = match kind.as_str() {
                "historyUndo" => true,
                "historyRedo" => false,
                _ => return,
            };
            ev.prevent_default();
            if undo {
                self.undo();
            } else {
                self.redo();
            }
        }

        fn on_input(&self) {
            self.doc.write_value().tick(js_sys::Date::now() as u64);
            let (value, select) = (self.value(), self.selection());
            let step = self.doc.write_value().input(&value, select);
            self.apply(step);
        }

        fn on_composition_start(&self) {
            self.doc.write_value().composition_start();
            self.composing.set(true);
        }

        fn on_composition_end(&self) {
            self.doc.write_value().tick(js_sys::Date::now() as u64);
            let (value, select) = (self.value(), self.selection());
            let step = self.doc.write_value().composition_end(&value, select);
            self.apply(step);
        }

        fn on_blur(&self) {
            if !self.doc.read_value().is_composing() {
                return;
            }
            let (value, select) = (self.value(), self.selection());
            let step = self.doc.write_value().blur(&value, select);
            self.apply(step);
        }
    }

    /// The single textbox of a document edited in place: a native textarea placed on
    /// the active paragraph. It is never remounted, so a composition survives every
    /// redraw around it.
    #[component]
    pub fn RichOverlay(
        editor: RichEditor,
        view: RwSignal<EngineView>,
        strings: Memo<LocaleStrings>,
        locale: ReadSignal<Locale>,
    ) -> impl IntoView {
        let listeners = StoredValue::new_local(Listeners::default());
        on_cleanup(move || listeners.update_value(Listeners::clear));

        let wired = StoredValue::new_local(false);
        Effect::new(move |_| {
            let Some(area) = editor.area.get() else {
                return;
            };
            let el: Element = area.unchecked_into();
            if !wired.get_value() {
                wired.set_value(true);
                attr(&el, "spellcheck", "false");
                attr(&el, "autocapitalize", "off");
                attr(&el, "rows", "1");
                attr(&el, "aria-multiline", "true");
                let mut bag = Listeners::default();
                bag.on(&el, "focus", move |_| editor.on_focus());
                bag.on(&el, "keydown", move |ev| {
                    if let Ok(kev) = ev.dyn_into::<KeyboardEvent>() {
                        editor.on_key(&kev);
                    }
                });
                bag.on(&el, "keyup", move |_| editor.refresh_pressed());
                bag.on(&el, "select", move |_| editor.refresh_pressed());
                bag.on(&el, "pointerdown", move |_| {
                    editor.doc.write_value().moved()
                });
                bag.on(&el, "pointerup", move |_| editor.refresh_pressed());
                bag.on(&el, "beforeinput", move |ev| {
                    if let Ok(iev) = ev.dyn_into::<InputEvent>() {
                        editor.on_before_input(&iev);
                    }
                });
                bag.on(&el, "compositionstart", move |_| {
                    editor.on_composition_start();
                });
                bag.on(&el, "compositionend", move |_| editor.on_composition_end());
                bag.on(&el, "input", move |_| editor.on_input());
                bag.on(&el, "blur", move |_| editor.on_blur());
                listeners.set_value(bag);
            }

            let _scroll = view.get().scroll;
            let surface = editor.surface.get();
            let composing = editor.composing.get();
            let busy = editor.busy.get();
            let s = strings.get();
            let label = match surface.as_ref() {
                Some(surface) => semantics::paragraph_label(
                    &s.rich_paragraph_label,
                    locale.get(),
                    surface.block,
                    surface.blocks,
                ),
                None => s.rich_surface_label.clone(),
            };
            el.set_class_name(if composing {
                "caret-overlay composing"
            } else {
                "caret-overlay"
            });
            attr(&el, "aria-label", &label);
            attr(&el, "aria-busy", if busy { "true" } else { "false" });
            attr(
                &el,
                "dir",
                surface.as_ref().map_or("auto", |sf| semantics::dir(sf.rtl)),
            );
            match surface.as_ref().and_then(|sf| semantics::lang(&sf.text)) {
                Some(lang) => attr(&el, "lang", lang),
                None => {
                    let _ = el.remove_attribute("lang");
                }
            }
            // Read-only while the paragraph is looked up, but never under an open
            // composition: that would end it. Before the first caret there is no text
            // to protect, and what is typed is kept for it.
            set_flag(
                &el,
                "readonly",
                !composing && surface.as_ref().is_some_and(|sf| sf.read_only),
            );
            match surface.as_ref() {
                Some(sf) => attr(&el, "data-block", &sf.block.to_string()),
                None => {
                    let _ = el.remove_attribute("data-block");
                }
            }
            editor.place(surface.as_ref());
        });

        view! {
            <textarea
                class="caret-overlay"
                id=semantics::OVERLAY_ID
                node_ref=editor.area
            />
        }
    }

    /// A composition that could not be applied, shown as text for the user to insert
    /// or drop. Nothing is applied without that choice. The draft comes from the
    /// caret overlay or from the plain text surface, whichever the document uses.
    #[component]
    pub fn DraftReview<A, D>(
        draft: Signal<Option<String>>,
        /// Inserting has to wait, for instance while an edit is on its way.
        blocked: Signal<bool>,
        on_apply: A,
        on_discard: D,
        strings: Memo<LocaleStrings>,
    ) -> impl IntoView
    where
        A: Fn() + 'static,
        D: Fn() + 'static,
    {
        let root = NodeRef::<Div>::new();
        let listeners = StoredValue::new_local(Listeners::default());
        let apply_cb = StoredValue::new_local(on_apply);
        let discard_cb = StoredValue::new_local(on_discard);

        on_cleanup(move || listeners.update_value(Listeners::clear));

        let mounted = StoredValue::new_local(false);
        Effect::new(move |_| {
            let Some(host) = root.get() else {
                return;
            };
            if mounted.get_value() {
                return;
            }
            mounted.set_value(true);
            let d = document();
            let host_el: Element = host.into();
            attr(&host_el, "role", "group");
            let mut bag = Listeners::default();

            let title = d.create_element("span").expect("span");
            title.set_class_name("draft-title");
            let text = d.create_element("bdi").expect("bdi");
            text.set_class_name("draft-text");
            text.set_id("draftText");
            let apply_btn = d.create_element("button").expect("button");
            apply_btn.set_class_name("btn");
            apply_btn.set_id("draftApply");
            attr(&apply_btn, "type", "button");
            bag.on(&apply_btn, "click", move |_| apply_cb.with_value(|f| f()));
            let discard_btn = d.create_element("button").expect("button");
            discard_btn.set_class_name("btn");
            discard_btn.set_id("draftDiscard");
            attr(&discard_btn, "type", "button");
            bag.on(&discard_btn, "click", move |_| {
                discard_cb.with_value(|f| f());
            });

            let _ = host_el.append_child(&title);
            let _ = host_el.append_child(&text);
            let _ = host_el.append_child(&apply_btn);
            let _ = host_el.append_child(&discard_btn);
            listeners.set_value(bag);

            Effect::new(move |_| {
                let s = strings.get();
                let current = draft.get();
                attr(&host_el, "aria-label", &s.draft_review_title);
                set_flag(&host_el, "hidden", current.is_none());
                set_text(&title, &s.draft_review_title);
                set_text(&text, current.as_deref().unwrap_or(""));
                set_flag(&apply_btn, "disabled", blocked.get());
                set_text(&apply_btn, &s.draft_apply);
                set_text(&discard_btn, &s.draft_discard);
            });
        });

        view! {
            <div class="draft-review" id="draftReview" node_ref=root></div>
        }
    }

    /// Document pixels of a pointer event on the engine canvas.
    pub fn canvas_point(ev: &ev::MouseEvent, scroll: i32) -> (i32, i32) {
        (ev.offset_x(), ev.offset_y().saturating_add(scroll))
    }
}

#[cfg(target_arch = "wasm32")]
pub use wired::canvas_point;
