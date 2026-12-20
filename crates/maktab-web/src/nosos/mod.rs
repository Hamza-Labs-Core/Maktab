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
    use leptos::html::Textarea;
    use leptos::prelude::*;
    use maktab_protocol::web::frame::{FormatPatch, Point};
    use maktab_protocol::web::WebErrorCode;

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
                notice: RwSignal::new(None),
                pressed: RwSignal::new(0),
                said: RwSignal::new(String::new()),
            }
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
            self.host.get_value().hit(Point { x, y });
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

        /// The browser's own undo and redo, from its menu, are the document's.
        fn on_before_input(&self, ev: &ev::InputEvent) {
            let undo = match ev.input_type().as_str() {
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
        let label = move || {
            let s = strings.get();
            match editor.surface.get() {
                Some(surface) => semantics::paragraph_label(
                    &s.rich_paragraph_label,
                    locale.get(),
                    surface.block,
                    surface.blocks,
                ),
                None => s.rich_surface_label,
            }
        };
        // The view scrolled, or the element was mounted: the box follows.
        Effect::new(move |_| {
            let _scroll = view.get().scroll;
            let _mounted = editor.area.get();
            editor.place(editor.surface.get().as_ref());
        });
        view! {
            <textarea
                class="caret-overlay"
                class:composing=move || editor.composing.get()
                id=semantics::OVERLAY_ID
                node_ref=editor.area
                spellcheck="false"
                autocapitalize="off"
                rows="1"
                aria-label=label
                aria-multiline="true"
                aria-busy=move || editor.busy.get().to_string()
                dir=move || editor.surface.get().map_or("auto", |surface| semantics::dir(surface.rtl))
                lang=move || editor.surface.get().and_then(|surface| semantics::lang(&surface.text))
                // Read-only while the paragraph is looked up, but never under an open
                // composition: that would end it.
                readonly=move || {
                    !editor.composing.get()
                        && editor.surface.get().is_none_or(|surface| surface.read_only)
                }
                data-block=move || editor.surface.get().map(|surface| surface.block.to_string())
                on:focus=move |_| editor.on_focus()
                on:keydown=move |ev: ev::KeyboardEvent| editor.on_key(&ev)
                on:keyup=move |_| editor.refresh_pressed()
                on:select=move |_| editor.refresh_pressed()
                on:pointerdown=move |_| editor.doc.write_value().moved()
                on:pointerup=move |_| editor.refresh_pressed()
                on:beforeinput=move |ev: ev::InputEvent| editor.on_before_input(&ev)
                on:compositionstart=move |_| editor.on_composition_start()
                on:compositionend=move |_| editor.on_composition_end()
                on:input=move |_| editor.on_input()
                on:blur=move |_| editor.on_blur()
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
        view! {
            <div
                class="draft-review"
                id="draftReview"
                role="group"
                aria-label=move || strings.get().draft_review_title
                hidden=move || draft.get().is_none()
            >
                <span class="draft-title">{move || strings.get().draft_review_title}</span>
                <bdi class="draft-text" id="draftText">{move || draft.get().unwrap_or_default()}</bdi>
                <button
                    type="button"
                    class="btn"
                    id="draftApply"
                    disabled=move || blocked.get()
                    on:click=move |_| on_apply()
                >
                    {move || strings.get().draft_apply}
                </button>
                <button type="button" class="btn" id="draftDiscard" on:click=move |_| on_discard()>
                    {move || strings.get().draft_discard}
                </button>
            </div>
        }
    }

    /// Document pixels of a pointer event on the engine canvas.
    pub fn canvas_point(ev: &ev::MouseEvent, scroll: i32) -> (i32, i32) {
        (ev.offset_x(), ev.offset_y().saturating_add(scroll))
    }
}

#[cfg(target_arch = "wasm32")]
pub use wired::canvas_point;
