//! Editing a Nosos document on its page.
//!
//! [`document`] decides, without I/O, what the input element holds and what the engine
//! is asked. [`semantics`] says what the accessibility tree and the layout make of it.
//! The rest binds both to the browser: an unseen native textarea at the caret, the caret
//! and the selection drawn where the engine says, the toolbar, and the review of a draft
//! that could not be applied.

pub mod document;
pub mod fit;
pub mod semantics;
#[cfg(target_arch = "wasm32")]
pub mod toolbar;

#[cfg(target_arch = "wasm32")]
pub(crate) use wired::{by_finger, Reserved};
#[cfg(target_arch = "wasm32")]
pub use wired::{DraftReview, RichEditor, RichOverlay};

#[cfg(target_arch = "wasm32")]
mod wired {
    use super::document::{
        key_of, motion_of, only_history, Intent, Key, Notice, Reach, RichDocument, Step, Surface,
    };
    use super::fit::Fit;
    use super::semantics;
    use crate::commands::shortcut_key;
    use crate::locale::{Locale, LocaleStrings};
    use crate::small::distance;
    use crate::supervisor::EngineStatus;
    use crate::worker_host::{EngineEvent, EngineHost, EngineView, CANVAS_ID};
    use js_sys::{Array, Function, Object, Promise, Reflect};
    use leptos::ev;
    use leptos::html::{Div, Textarea};
    use leptos::prelude::*;
    use maktab_protocol::web::frame::{
        CaretAsk, CaretRequest, CaretView, ParagraphLook, Point, Unit,
    };
    use maktab_protocol::web::patch::Selection;
    use maktab_protocol::web::WebErrorCode;
    use std::time::Duration;
    use wasm_bindgen::prelude::Closure;
    use wasm_bindgen::{JsCast, JsValue};
    use wasm_bindgen_futures::JsFuture;
    use web_sys::{
        ClipboardEvent, Element, Event, EventTarget, FocusOptions, InputEvent, MouseEvent,
        PointerEvent,
    };

    /// The number of a question for the selected text, asked ahead of a copy. No other
    /// question gets that far.
    const COPY: u32 = u32::MAX;

    /// The same for text that goes to the clipboard as soon as it is there.
    const TAKE: u32 = COPY - 1;

    /// The number of the question in which direction the text in view goes.
    const ASIDE: u32 = TAKE - 1;

    /// Longest that the clipboard is waited for. What is typed waits meanwhile.
    const CLIPBOARD_WAIT: Duration = Duration::from_secs(3);

    type ListenerEntry = (EventTarget, &'static str, Closure<dyn FnMut(Event)>);

    #[derive(Default)]
    struct Listeners {
        entries: Vec<ListenerEntry>,
    }

    impl Listeners {
        fn on(&mut self, el: &EventTarget, ev: &'static str, f: impl FnMut(Event) + 'static) {
            self.add(el, ev, Closure::new(f));
        }

        /// The part that is the same for every listener, built once.
        fn add(&mut self, el: &EventTarget, ev: &'static str, cb: Closure<dyn FnMut(Event)>) {
            let target = el.clone();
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

    /// The text of the selection, kept ahead of a copy: the browser takes it only at once.
    #[derive(Default)]
    struct Copied {
        of: Option<Selection>,
        text: Option<String>,
        /// Answers still out.
        out: u32,
        /// The places of the copies that wait, each with the number of its copy.
        places: Vec<(u32, Reserved)>,
    }

    /// A place on the clipboard, taken while the key is pressed and filled when the text is
    /// there. Some browsers refuse a page that comes to the clipboard later than its key.
    pub(crate) struct Reserved {
        fill: Function,
        drop: Function,
        written: Promise,
    }

    impl Reserved {
        /// Nothing where the browser has no such thing.
        pub(crate) fn new() -> Option<Self> {
            let mut ends = None;
            let text = Promise::new(&mut |fill, drop| ends = Some((fill, drop)));
            let (fill, drop) = ends?;
            // That it stays empty at times is no error of the page.
            let empty = JsFuture::from(text.clone());
            leptos::task::spawn_local(async move {
                let _ = empty.await;
            });
            let item = Object::new();
            Reflect::set(&item, &"text/plain".into(), &text).ok()?;
            let kind = Reflect::get(&window(), &"ClipboardItem".into()).ok()?;
            let kind = kind.dyn_into::<Function>().ok()?;
            let item = Reflect::construct(&kind, &Array::of1(&item)).ok()?;
            let clipboard = window().navigator().clipboard();
            let write = Reflect::get(&clipboard, &"write".into()).ok()?;
            let write = write.dyn_into::<Function>().ok()?;
            let written = write
                .apply(&clipboard, &Array::of1(&Array::of1(&item)))
                .ok()?;
            Some(Self {
                fill,
                drop,
                written: written.dyn_into().ok()?,
            })
        }

        pub(crate) fn written(&self) -> Promise {
            self.written.clone()
        }

        /// For callers already observing the write promise.
        pub(crate) fn cancel(self) {
            let _ = self.drop.call0(&JsValue::NULL);
        }

        pub(crate) fn fill(self, text: &str) -> Promise {
            let bag = web_sys::BlobPropertyBag::new();
            bag.set_type("text/plain");
            let parts = Array::of1(&JsValue::from_str(text));
            let _ = match web_sys::Blob::new_with_str_sequence_and_options(&parts, &bag) {
                Ok(blob) => self.fill.apply(&JsValue::NULL, &Array::of1(&blob)),
                Err(error) => self.drop.apply(&JsValue::NULL, &Array::of1(&error)),
            };
            self.written
        }

        /// There is no text for it. The clipboard keeps what it has.
        fn free(self) {
            let _ = self.drop.call0(&JsValue::NULL);
            leptos::task::spawn_local(async move {
                let _ = JsFuture::from(self.written).await;
            });
        }
    }

    /// Minimum pointer travel in CSS pixels before a mouse press becomes a drag selection.
    /// Prevents 1–3 px hand jitter on fast clicks from creating phantom selections that the
    /// next keystroke overwrites.
    const DRAG_THRESHOLD_PX: i32 = 4;

    /// The button is down on the page.
    #[derive(Clone, Copy, Debug, Default)]
    struct Drag {
        unit: Option<Unit>,
        /// Where the pointer went down in the window.
        origin: (i32, i32),
        /// Whether the pointer has moved past [`DRAG_THRESHOLD_PX`] since going down.
        dragging: bool,
        /// Where the pointer is in the window.
        at: (i32, i32),
        timer: bool,
        /// Presses the browser counts with the last one that were on other text: the page was
        /// moved in between.
        apart: i32,
        /// How the page was at the last press: its top, its left and its zoom.
        page: [f64; 3],
    }

    /// The second finger on the page, and how the page was when it came.
    #[derive(Clone, Copy, Debug)]
    struct Pinch {
        id: i32,
        at: [f64; 2],
        fit: Fit,
        top: f64,
        /// How far apart the two were, and their middle.
        was: (f64, [f64; 2]),
    }

    /// How far apart two fingers are, and their middle.
    fn spread([a, b]: [f64; 2], [c, d]: [f64; 2]) -> (f64, [f64; 2]) {
        (
            distance(a - c, b - d).max(1.0),
            [(a + c) / 2.0, (b + d) / 2.0],
        )
    }

    /// One finger on the page: it scrolls, or selects after it rested.
    #[derive(Clone, Copy, Debug, Default)]
    struct Touch {
        id: Option<i32>,
        /// Counts touches, so that a timer or a glide knows its own.
        turn: u32,
        /// It may still rest long enough, or be a tap the browser makes no press of the mouse of.
        waits: bool,
        start: (i32, i32),
        /// Up to where the page has followed it, and where it is.
        done: [f64; 2],
        at_now: [f64; 2],
        moved: bool,
        /// It goes up or down, and across. The page goes with it only there.
        ways: [bool; 2],
        pinch: Option<Pinch>,
        selects: bool,
        /// It selected and went up. Some browsers tell of a press of the mouse after that.
        selected: bool,
        /// Pixels in a millisecond, and when that was.
        speed: f64,
        at: f64,
    }

    /// How far a finger moves before it scrolls, and how long it rests to select.
    const SLOP: i32 = 8;
    const REST: Duration = Duration::from_millis(500);

    fn canvas() -> Option<Element> {
        document().get_element_by_id(CANVAS_ID)
    }

    /// What the page is seen through. The canvas of a page that is fitted can be on its way to
    /// another place, and what is around it stays.
    fn frame(fit: Fit) -> Option<Element> {
        let canvas = canvas()?;
        if fit.is_narrow() {
            canvas.parent_element()
        } else {
            Some(canvas)
        }
    }

    /// The visible height of the window without the browser's zoom.
    fn room() -> f64 {
        window()
            .visual_viewport()
            .map_or(0.0, |seen| seen.height() * seen.scale())
    }

    /// The browser itself made the page larger, as some do for a field that gets the keyboard.
    /// Its two fingers are the way back, so they are not taken from it then.
    fn browser_zooms() -> bool {
        window()
            .visual_viewport()
            .is_some_and(|seen| seen.scale() > 1.01)
    }

    /// Through the style object: the content policy refuses style attributes.
    fn set_style(el: &Element, style: &str) {
        if let Some(el) = el.dyn_ref::<web_sys::HtmlElement>() {
            // The element's own style object, not the view builder's `style`.
            let css = web_sys::HtmlElement::style(el);
            for (name, value) in style.split(';').filter_map(|part| part.split_once(':')) {
                let _ = css.set_property(name, value);
            }
        }
    }

    /// Binds one [`RichDocument`] to the engine host and the overlay element. It holds only
    /// where its parts are: every closure that uses it has a copy of it, and the code that
    /// makes the copy.
    #[derive(Clone, Copy)]
    pub struct RichEditor(&'static RichParts);

    impl std::ops::Deref for RichEditor {
        type Target = RichParts;

        fn deref(&self) -> &RichParts {
            self.0
        }
    }

    pub struct RichParts {
        doc: StoredValue<RichDocument, LocalStorage>,
        host: StoredValue<EngineHost, LocalStorage>,
        area: NodeRef<Textarea>,
        /// Focus is arriving with a pointer, which says where the caret goes.
        by_pointer: StoredValue<bool>,
        /// The view goes along with the caret, until someone scrolls away from it.
        follow: StoredValue<bool>,
        /// Visible height of the window without the browser's zoom, when it last changed.
        room: StoredValue<f64>,
        /// Scroll position the drawn part of the selection is around.
        around: StoredValue<i32>,
        /// The page gets larger once it is known in which direction its text goes.
        aside: StoredValue<bool>,
        copied: StoredValue<Copied, LocalStorage>,
        drag: StoredValue<Drag>,
        touch: StoredValue<Touch>,
        pub surface: RwSignal<Option<Surface>>,
        pub draft: RwSignal<Option<String>>,
        pub composing: RwSignal<bool>,
        pub busy: RwSignal<bool>,
        /// The caret is on its way to where was pressed, and a kept draft can wait for it.
        pub on_way: RwSignal<bool>,
        /// Something typed is not in the engine's document yet.
        pub loose: RwSignal<bool>,
        /// Last thing to tell the user, with a counter so a repeat is told again.
        pub notice: RwSignal<Option<(Notice, u32)>>,
        /// Bold, italic and underline of the selection, as marks: what the toolbar
        /// shows pressed.
        pub pressed: RwSignal<u8>,
        /// How the selected paragraphs are set, which the toolbar shows too.
        pub look: RwSignal<ParagraphLook>,
        /// A change said politely to a screen reader, such as "Bold on".
        pub said: RwSignal<String>,
    }

    impl RichEditor {
        /// The page has one, and keeps it for as long as it is open.
        pub fn new(host: StoredValue<EngineHost, LocalStorage>) -> Self {
            // Nothing is asked of the engine before its worker is ready.
            let mut doc = RichDocument::new();
            doc.suspend();
            Self(Box::leak(Box::new(RichParts {
                doc: StoredValue::new_local(doc),
                host,
                area: NodeRef::new(),
                by_pointer: StoredValue::new(false),
                follow: StoredValue::new(true),
                around: StoredValue::new(0),
                aside: StoredValue::new(false),
                room: StoredValue::new(room()),
                copied: StoredValue::new_local(Copied::default()),
                drag: StoredValue::new(Drag::default()),
                touch: StoredValue::new(Touch::default()),
                surface: RwSignal::new(None),
                draft: RwSignal::new(None),
                composing: RwSignal::new(false),
                busy: RwSignal::new(false),
                on_way: RwSignal::new(false),
                loose: RwSignal::new(false),
                notice: RwSignal::new(None),
                pressed: RwSignal::new(0),
                look: RwSignal::new(ParagraphLook::default()),
                said: RwSignal::new(String::new()),
            })))
        }

        /// What the toolbar shows follows the selection.
        fn refresh_pressed(&self) {
            let marks = self.doc.read_value().marks(self.selection());
            if self.pressed.get_untracked() != marks {
                self.pressed.set(marks);
            }
            let look = self.doc.read_value().paragraph_look();
            if self.look.get_untracked() != look {
                self.look.set(look);
            }
        }

        /// UTF-16 units of the number or bullet, which the element does not hold.
        fn mark(&self) -> u32 {
            self.doc.read_value().mark().encode_utf16().count() as u32
        }

        fn selection(&self) -> (u32, u32) {
            let mark = self.mark();
            self.area.get_untracked().map_or((mark, mark), |area| {
                let start = area.selection_start().ok().flatten().unwrap_or(0);
                let end = area.selection_end().ok().flatten().unwrap_or(start);
                (start + mark, end + mark)
            })
        }

        fn value(&self) -> String {
            let mut value = self.doc.read_value().mark().to_owned();
            if let Some(area) = self.area.get_untracked() {
                value.push_str(&area.value());
            }
            value
        }

        fn fit(&self) -> Fit {
            self.host.get_value().fit()
        }

        /// How much of the document is in view, in its own pixels.
        fn view_height(&self) -> i32 {
            let height = canvas().map_or(0, |canvas| canvas.client_height());
            (f64::from(height) / self.fit().zoom) as i32
        }

        /// The part of it above the keys of a phone.
        fn seen_height(&self) -> i32 {
            let (height, fit) = (self.view_height(), self.fit());
            let (Some(frame), Some(seen)) = (frame(fit), window().visual_viewport()) else {
                return height;
            };
            let top = frame.get_bounding_client_rect().top() + f64::from(frame.client_top());
            let end = top + (seen.offset_top() + seen.height() - top) / fit.zoom;
            semantics::seen_height(height, top, end)
        }

        /// Fit the page to the width again, or make it larger where it is fitted: around the
        /// caret, or without one in view on the side where the lines begin. Both ways a caret
        /// in view stays where it is, and the view does not go to one that is elsewhere.
        pub fn zoom(&self) {
            let host = self.host.get_value();
            let (fit, top) = (host.fit(), f64::from(host.scroll()));
            let caret = self.caret_in_view();
            self.follow.set_value(caret.is_some());
            let (fit, top) = match caret {
                Some(at) if fit.moved => fit.pinch(0.0, at, at, top),
                Some(at) => fit.larger(at, top),
                None if fit.moved => (fit.fitted(), top),
                None => return self.ask_aside(),
            };
            host.set_fit(fit, top, false);
            if caret.is_some() && in_textbox() {
                self.bring();
                self.show_across();
            }
        }

        /// Where in the view the caret is, in CSS pixels.
        fn caret_in_view(&self) -> Option<[f64; 2]> {
            let caret = self.doc.read_value().caret()?;
            let (fit, scroll) = (self.fit(), self.host.get_value().scroll());
            let ([left, right], x) = (fit.seen(), f64::from(caret[0]));
            let seen = left <= x
                && x <= right
                && semantics::scroll_into_view(caret, scroll, self.seen_height()).is_none();
            let y = f64::from(caret[1] - scroll) + f64::from(caret[3]) / 2.0;
            seen.then_some([(x - left) * fit.zoom, y * fit.zoom])
        }

        /// Only the engine knows which text is in view. While it cannot be asked, the page
        /// gets larger all the same.
        fn ask_aside(&self) {
            self.aside.set_value(true);
            if !self.doc.read_value().answers() {
                return self.larger_aside(None);
            }
            let host = self.host.get_value();
            let (fit, scroll) = (host.fit(), host.scroll());
            let [left, right] = fit.seen();
            // In the part that stays in view.
            let point = Point {
                x: ((left + right) / 2.0) as i32,
                y: scroll.saturating_add(self.seen_height() / 3),
            };
            let request = CaretRequest {
                cell: None,
                band: [scroll, scroll],
                ask: CaretAsk::Hit {
                    point,
                    unit: Unit::Letter,
                    base: None,
                },
            };
            host.caret(request, ASIDE);
        }

        /// Make the page larger if that waits for the direction of its text. The top line
        /// stays. What a person did since they asked is newer: the view goes along with that.
        fn larger_aside(&self, view: Option<&CaretView>) {
            if !self.aside.get_value() {
                return;
            }
            self.aside.set_value(false);
            let host = self.host.get_value();
            let fit = host.fit();
            if fit.moved {
                return;
            }
            // It was not in view then: someone tapped since, or just before.
            if self.caret_in_view().is_some() {
                return self.zoom();
            }
            let rtl = view.map_or_else(
                || {
                    // The first paragraph is the best guess.
                    let first = document().get_element_by_id("engine-node-0");
                    first.and_then(|el| el.get_attribute("dir")).as_deref() == Some("rtl")
                },
                |view| view.caret.rtl,
            );
            let lines = view.map(|view| {
                let [left, _, width, _] = view.caret.bounds.map(f64::from);
                let (start, end) = if rtl {
                    (left + width, left)
                } else {
                    (left, left + width)
                };
                // A cell in the middle of a table begins no line of the page.
                [start, if view.cell.is_some() { start } else { end }]
            });
            host.set_fit(
                fit.larger_aside(rtl, lines),
                f64::from(host.scroll()),
                false,
            );
        }

        /// Ask the engine about the caret.
        fn ask(&self, mut ask: CaretAsk, number: u32) {
            let host = self.host.get_value();
            let (scroll, height) = (host.scroll(), self.view_height());
            if let CaretAsk::Move { page, .. } = &mut ask {
                // Two lines stay in view, as in Word.
                *page = height.saturating_sub(48).max(48) as u32;
            }
            self.around.set_value(scroll);
            let request = CaretRequest {
                cell: self.doc.read_value().cell(),
                band: semantics::band(scroll, height),
                ask,
            };
            host.caret(request, number);
        }

        /// Carry out what a person did. True when the event was consumed.
        fn act(&self, step: &mut dyn FnMut(&mut RichDocument) -> Step) -> bool {
            self.follow.set_value(true);
            self.touch.update_value(|touch| {
                if touch.id.is_none() {
                    // The page does not glide on. A finger that rests there still selects.
                    touch.turn = touch.turn.wrapping_add(1);
                    touch.waits = false;
                }
            });
            let step = {
                let mut doc = self.doc.write_value();
                doc.tick(js_sys::Date::now() as u64);
                step(&mut doc)
            };
            self.apply(step)
        }

        /// Carry out one step. True when the event was consumed.
        fn apply(&self, step: Step) -> bool {
            let host = self.host.get_value();
            let mut refused = Vec::new();
            for intent in step.intents {
                match intent {
                    Intent::Ask(ask) => {
                        let number = match ask {
                            CaretAsk::Copy(_) => TAKE,
                            _ => self.doc.read_value().asked(),
                        };
                        self.ask(ask, number);
                    }
                    // What was typed after a refused edit does not fit without it.
                    Intent::Edit(command) => {
                        if !refused.is_empty() || !host.edit(command.clone()) {
                            refused.push(command);
                        }
                    }
                }
            }
            if step.render {
                self.render();
            } else {
                self.place();
            }
            if let Some(notice) = step.notice {
                let count = self.notice.get_untracked().map_or(0, |(_, count)| count);
                self.notice.set(Some((notice, count.wrapping_add(1))));
            }
            if !refused.is_empty() {
                // The edit never left the shell: the surface goes back to the engine's text.
                let step = self
                    .doc
                    .write_value()
                    .refused(&refused, WebErrorCode::Limit);
                self.apply(step);
            }
            self.composing.set(self.doc.read_value().is_composing());
            self.refresh_busy();
            self.refresh_pressed();
            step.handled
        }

        /// Whether something is on its way, also the text a copy would take.
        fn refresh_busy(&self) {
            let out = self.copied.read_value().out > 0;
            self.busy.set(out || self.doc.read_value().is_busy());
            self.on_way.set(self.doc.read_value().draft_can_wait());
            self.loose.set(self.doc.read_value().is_loose());
            if !self.doc.read_value().is_copying() {
                self.place_of(u32::MAX);
            }
        }

        fn forget_copy(&self) {
            let mut copied = self.copied.write_value();
            (copied.of, copied.text, copied.out) = (None, None, 0);
        }

        /// The place on the clipboard of the copy with this number. The ones before it are
        /// given up: nothing came of those copies.
        fn place_of(&self, number: u32) -> Option<Reserved> {
            let places = std::mem::take(&mut self.copied.write_value().places);
            let mut mine = None;
            for (of, place) in places {
                if of < number {
                    place.free();
                } else if of == number {
                    mine = Some(place);
                } else {
                    self.copied.write_value().places.push((of, place));
                }
            }
            mine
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
                let mark = self.doc.read_value().mark().len();
                let text = surface.text.get(mark..).unwrap_or_default();
                if area.value() != text {
                    area.set_value(text);
                }
                if self.selection() != surface.select {
                    let _ = area.set_selection_range_with_direction(
                        surface.select.0.saturating_sub(surface.mark),
                        surface.select.1.saturating_sub(surface.mark),
                        if surface.backward {
                            "backward"
                        } else {
                            "forward"
                        },
                    );
                }
            }
            if let (Some(area), None, false) =
                (self.area.get_untracked(), surface.as_ref(), composing)
            {
                // What was typed is held or kept by now. Left here it would come twice.
                if !area.value().is_empty() {
                    area.set_value("");
                }
            }
            if surface.is_some() {
                self.bring();
            }
            if self.draft.with_untracked(|old| *old != draft) {
                self.draft.set(draft);
            }
            // Placed before anything says which paragraph this is, so the box and
            // its name never disagree.
            self.place();
            if self.follow.get_value() {
                self.show_across();
            }
            self.surface.set(surface);
        }

        /// Bring the caret into the part of the page that is seen, while the view goes along.
        fn bring(&self) {
            let Some(caret) = self.doc.read_value().caret() else {
                return;
            };
            let host = self.host.get_value();
            let to = semantics::scroll_into_view(caret, host.scroll(), self.seen_height());
            if let (Some(top), true) = (to, self.follow.get_value()) {
                host.scroll_to(top);
            }
        }

        /// The keys of a phone came or went, it was turned, or the browser zoomed. Only the
        /// first two bring the caret into view: who zooms looks at something else.
        fn on_window(&self) {
            if let Some(stage) = canvas().and_then(|canvas| canvas.parent_element()) {
                set_flag(&stage, "data-browser-zooms", browser_zooms());
            }
            let editor = *self;
            // Once the page has its new size.
            request_animation_frame(move || {
                let Some(before) = editor.room.try_get_value() else {
                    return;
                };
                let room = room();
                let other = semantics::is_other_room(before, room);
                if other {
                    editor.room.set_value(room);
                }
                if in_textbox() {
                    if other {
                        editor.bring();
                        if editor.follow.get_value() {
                            editor.show_across();
                        }
                    }
                    editor.place();
                }
            });
        }

        /// Put the input element, the caret and the selection where the engine says.
        fn place(&self) {
            let d = document();
            let (Some(area), Some(caret), Some(path)) = (
                self.area.get_untracked(),
                d.get_element_by_id(semantics::CARET_ID),
                d.get_element_by_id(semantics::SELECTION_ID),
            ) else {
                return;
            };
            // Read layout metrics before writing any DOM styles so we never trigger
            // a forced synchronous reflow on every keystroke.
            let seen_height = self.seen_height();
            let scroll = self.host.get_value().scroll();
            let fit = self.fit();
            if let Some(overlay) = area.parent_element() {
                // Everything on it is placed in pixels of the document. What is on it goes
                // aside, and not all of it, which would stick out of the view.
                let place = if fit.is_narrow() {
                    format!("scale({})", fit.zoom)
                } else {
                    "none".to_owned()
                };
                let style = format!(
                    "transform:{place};--zoom:{};--aside:{}px",
                    fit.zoom, -fit.left
                );
                if overlay.get_attribute("style").as_deref() != Some(style.as_str()) {
                    set_style(&overlay, &style);
                }
            }
            let doc = self.doc.read_value();
            let at = doc.caret();
            set_flag(&caret, "hidden", at.is_none() || doc.is_wide());
            let at = at.unwrap_or_default();
            let mut typed = at;
            if fit.is_narrow() {
                let [left, right] = fit.seen().map(|x| x as i32);
                typed[0] = at[0].clamp(left + 1, right.max(left + 2) - 1);
            }
            set_style(
                &area,
                &semantics::overlay_style(typed, scroll, Some(seen_height)),
            );
            let place = semantics::overlay_style(at, scroll, None);
            if caret.get_attribute("data-at").as_deref() != Some(&place) {
                set_style(&caret, &place);
                attr(&caret, "data-at", &place);
                // A caret that moves is seen at once: its blinking starts anew.
                let beat = caret.get_attribute("data-beat").as_deref() == Some("a");
                attr(&caret, "data-beat", if beat { "b" } else { "a" });
            }
            attr(&path, "d", &semantics::selection_path(doc.rects()));
            attr(
                &path,
                "transform",
                &format!("translate({} {})", -fit.left, -scroll),
            );
        }

        /// The view was scrolled: draw the caret and the selection where they are now.
        fn scrolled(&self, scroll: i32) {
            self.place();
            let far = (scroll - self.around.get_value()).abs() > self.view_height().max(400) / 2;
            if far && !self.doc.read_value().rects().is_empty() {
                self.follow.set_value(false);
                let step = self.doc.write_value().look();
                self.apply(step);
            }
        }

        /// Forget the document, when another one is opened or it is closed.
        pub fn reset(&self) {
            {
                let mut doc = self.doc.write_value();
                doc.reset();
                doc.suspend();
            }
            self.forget_copy();
            self.aside.set_value(false);
            self.place_of(u32::MAX);
            self.drag.set_value(Drag::default());
            // A finger that rests, or a page that glides on, was in the document before.
            self.touch.update_value(|touch| {
                *touch = Touch {
                    turn: touch.turn.wrapping_add(1),
                    ..Touch::default()
                }
            });
            if let Some(area) = self.area.get_untracked() {
                area.set_value("");
            }
            self.place();
            self.surface.set(None);
            self.draft.set(None);
            self.composing.set(false);
            self.busy.set(false);
            self.on_way.set(false);
            self.loose.set(false);
            self.notice.set(None);
            self.pressed.set(0);
            self.look.set(ParagraphLook::default());
            self.said.set(String::new());
            // On a phone the keys would stay up over a page nobody has tapped.
            if by_finger() && in_textbox() {
                if let Some(area) = self.area.get_untracked() {
                    let _ = area.blur();
                }
            }
        }

        /// Follow the engine: geometry is void while its worker restarts.
        /// A document that was taken for one that is edited here may turn out not to be. True
        /// when something was typed for it already, which is shown beside it then.
        pub fn status(&self, view: EngineView) -> bool {
            if !view.rich {
                if !self.doc.read_value().is_early() {
                    return false;
                }
                self.end_word();
                // What is not shown any more has lost the keyboard without a word.
                self.on_blur();
                let step = self.doc.write_value().unopened();
                self.apply(step);
                return self.draft.with_untracked(Option::is_some);
            }
            let step = self.doc.write_value().block(view.drafts, view.busy);
            if step != Step::default() {
                self.apply(step);
            }
            let step = {
                let mut doc = self.doc.write_value();
                match view.status {
                    EngineStatus::Ready => doc.resume(),
                    _ => {
                        // Its answers do not come any more.
                        self.forget_copy();
                        if view.status.is_terminal() {
                            doc.stop()
                        } else {
                            doc.suspend()
                        }
                    }
                }
            };
            self.apply(step);
            if !self.doc.read_value().answers() {
                self.larger_aside(None);
            }
            false
        }

        /// The document is only read. The keyboard goes back to what had it, unless it went
        /// to something else since.
        pub fn part(&self, opener: Option<Element>) {
            let active = document().active_element();
            let nowhere = active.is_none_or(|el| el.tag_name().eq_ignore_ascii_case("body"));
            if !nowhere && !in_textbox() {
                return;
            }
            if let Some(opener) = opener.and_then(|el| el.dyn_into::<web_sys::HtmlElement>().ok()) {
                let _ = opener.focus();
            }
        }

        /// One event of the engine about the document. True when it says that an edit was
        /// refused and something is lost with it: there may only be nothing to undo.
        pub fn event(&self, event: &EngineEvent) -> bool {
            let mut lost_one = false;
            let step = match event {
                EngineEvent::View(ASIDE, view) => {
                    self.larger_aside(Some(view.as_ref()));
                    return false;
                }
                EngineEvent::ViewFailed(ASIDE, _) => {
                    self.larger_aside(None);
                    return false;
                }
                EngineEvent::View(ask, view) => {
                    // What the browser selected since is newer than this answer.
                    self.on_selection();
                    self.doc.write_value().viewed(*ask, (**view).clone())
                }
                EngineEvent::ViewFailed(TAKE, _) => {
                    self.on_taken(None);
                    return false;
                }
                EngineEvent::Copied(TAKE, text) => {
                    self.on_taken(Some(text));
                    return false;
                }
                EngineEvent::ViewFailed(COPY, _) => {
                    self.on_copied(None);
                    return false;
                }
                EngineEvent::Copied(_, text) => {
                    self.on_copied(Some(text));
                    return false;
                }
                EngineEvent::ViewFailed(ask, code) => self.doc.write_value().failed(*ask, *code),
                EngineEvent::Advanced { idle, .. } => self.doc.write_value().advanced(*idle),
                EngineEvent::Rejected(code) => {
                    let lost = self.host.get_value().take_refused_edits();
                    lost_one = *code != WebErrorCode::Conflict || !only_history(&lost);
                    self.doc.write_value().rejected(*code, &lost)
                }
                EngineEvent::Exported(_) | EngineEvent::ExportFailed(_) => return false,
            };
            self.apply(step);
            match event {
                EngineEvent::View(..) => self.keep_copy(),
                EngineEvent::Advanced { .. } => self.preview(),
                _ => {}
            }
            lost_one
        }

        /// Get the text of a selection that is not all in the input element.
        fn keep_copy(&self) {
            let of = self.doc.read_value().wide();
            if self.drag.get_value().unit.is_some() || self.copied.read_value().of == of {
                return;
            }
            self.copied.update_value(|copied| {
                copied.of = of;
                copied.text = None;
                copied.out += u32::from(of.is_some());
            });
            if let Some(of) = of {
                self.ask(CaretAsk::Copy(of), COPY);
            }
            self.refresh_busy();
        }

        fn on_copied(&self, text: Option<&String>) {
            self.copied.update_value(|copied| {
                copied.out = copied.out.saturating_sub(1);
                if copied.out == 0 && copied.of.is_some() {
                    copied.text = text.cloned();
                }
            });
            self.refresh_busy();
        }

        /// The engine gave the text that was to be copied or cut. It is deleted only once
        /// the clipboard has it.
        fn on_taken(&self, text: Option<&String>) {
            let number = self.doc.read_value().takes();
            let Some(text) = text.cloned() else {
                self.place_of(number + 1);
                return self.taken(number, None);
            };
            let editor = *self;
            let written = self.place_of(number).map(|place| place.fill(&text));
            leptos::task::spawn_local(async move {
                let mut has = match written {
                    Some(written) => JsFuture::from(written).await.is_ok(),
                    None => false,
                };
                if !has {
                    let written = window().navigator().clipboard().write_text(&text);
                    has = JsFuture::from(written).await.is_ok();
                }
                editor.taken(number, has.then_some(text));
            });
            // One that never answers does not hold up what is typed.
            set_timeout(move || editor.taken(number, None), CLIPBOARD_WAIT);
        }

        fn taken(&self, number: u32, text: Option<String>) {
            let step = self
                .doc
                .try_update_value(|doc| doc.taken(number, text))
                .filter(|step| *step != Step::default());
            if let Some(step) = step {
                self.apply(step);
            }
        }

        /// Copy or cut. What is all in the input element is the browser's to copy.
        fn on_copy(&self, ev: &ClipboardEvent, cut: bool) {
            let (composing, waits, wide) = {
                let doc = self.doc.read_value();
                (doc.is_composing(), doc.waits(), doc.wide())
            };
            if composing || (!waits && wide.is_none()) {
                return;
            }
            ev.prevent_default();
            let put = !waits && {
                let copied = self.copied.read_value();
                let text = copied.text.as_ref().filter(|_| copied.of == wide);
                text.is_some_and(|text| {
                    ev.clipboard_data()
                        .is_some_and(|data| data.set_data("text/plain", text).is_ok())
                })
            };
            if !put {
                // Something goes before it, or its text is not here yet: it takes its turn.
                // Each copy has its own: another one would be refused or get the wrong text.
                if let Some(place) = Reserved::new() {
                    let number = self.doc.read_value().copies() + 1;
                    self.copied.write_value().places.push((number, place));
                }
                let select = self.selection();
                self.act(&mut |doc| doc.copy(cut, select));
            } else if cut {
                self.key(Key::Delete);
            }
        }

        fn on_paste(&self, ev: &ClipboardEvent) {
            let text = ev
                .clipboard_data()
                .and_then(|data| data.get_data("text/plain").ok());
            // The clipboard can still have what was there before.
            let copying = self.doc.read_value().is_copying();
            if text.is_none() && !copying {
                return;
            }
            ev.prevent_default();
            let (text, select) = (text.unwrap_or_default(), self.selection());
            self.act(&mut |doc| {
                if copying {
                    doc.paste(&text, select)
                } else {
                    doc.text(&text, select)
                }
            });
        }

        /// The pointer went down on the page.
        pub fn pointer(&self, ev: &ev::MouseEvent) {
            if ev.button() != 0 {
                return;
            }
            // The keyboard stays with the input element.
            ev.prevent_default();
            if self.touch.get_value().selected {
                // It is the finger that selected a word, told once more.
                self.touch.update_value(|touch| touch.selected = false);
                return;
            }
            // Two quick taps with a scroll between them are no double tap, wherever they are on
            // the screen: each brings the caret. A trackpad tells of a hair of a scroll all the
            // time, and the page can also go to its caret by itself: neither counts.
            let before = ev.detail() - 1;
            let at = (ev.client_x(), ev.client_y());
            let fit = self.fit();
            let page = [
                f64::from(self.host.get_value().scroll()),
                fit.left,
                fit.zoom,
            ];
            let prev = self.drag.get_value();
            let was = prev.page;
            let by = (page[0] - was[0]).abs().max((page[1] - was[1]).abs()) * fit.zoom;
            let moved = by > 4.0 || (page[2] - was[2]).abs() > 0.02;
            let far = (at.0 - prev.origin.0)
                .abs()
                .max((at.1 - prev.origin.1).abs())
                > DRAG_THRESHOLD_PX;
            let anew = before < 1 || far || (moved && !self.follow.get_value());
            self.drag.update_value(|drag| {
                drag.page = page;
                drag.origin = at;
                drag.dragging = false;
                if anew {
                    drag.apart = before.max(0);
                }
            });
            self.end_word();
            self.focus_pressed();
            let unit = match (before - self.drag.get_value().apart).rem_euclid(3) {
                0 => Unit::Letter,
                1 => Unit::Word,
                _ => Unit::Paragraph,
            };
            self.drag.update_value(|drag| {
                drag.unit = Some(unit);
                drag.at = at;
            });
            self.press(
                unit,
                if ev.shift_key() {
                    Reach::Extend
                } else {
                    Reach::New
                },
            );
        }

        /// A press elsewhere ends the word an input method is at, with what is there of it.
        /// True when there was one.
        fn end_word(&self) -> bool {
            // Read before: taking the focus away writes to the document at once.
            let composing = self.doc.read_value().is_composing();
            if let (true, Some(area)) = (composing, self.area.get_untracked()) {
                let _ = area.blur();
            }
            composing
        }

        /// The keyboard goes to the document, and the caret to where was pressed.
        fn focus_pressed(&self) {
            self.by_pointer.set_value(true);
            self.focus();
            self.by_pointer.set_value(false);
        }

        /// A finger is put on the page. A tap comes as a press of the mouse too.
        pub fn touch(&self, ev: &ev::PointerEvent) {
            if ev.pointer_type() != "touch" {
                // A mouse of its own: its press counts.
                self.touch.update_value(|touch| touch.selected = false);
                return;
            }
            let start = (ev.client_x(), ev.client_y());
            let at = [start.0, start.1].map(f64::from);
            if !ev.is_primary() {
                let host = self.host.get_value();
                let (fit, top) = (host.fit(), f64::from(host.scroll()));
                self.touch.update_value(|touch| {
                    if touch.id.is_none() || touch.selects {
                        return;
                    }
                    // The first one does not rest any more.
                    touch.waits = false;
                    if !fit.is_narrow() {
                        return;
                    }
                    // Nor does it scroll.
                    touch.turn = touch.turn.wrapping_add(1);
                    if browser_zooms() {
                        touch.id = None;
                        return;
                    }
                    touch.moved = true;
                    let _ = touch.pinch.get_or_insert(Pinch {
                        id: ev.pointer_id(),
                        at,
                        fit,
                        top,
                        was: spread(touch.at_now, at),
                    });
                });
                return;
            }
            let turn = self.touch.get_value().turn.wrapping_add(1);
            self.touch.set_value(Touch {
                id: Some(ev.pointer_id()),
                turn,
                waits: true,
                start,
                done: at,
                at_now: at,
                at: js_sys::Date::now(),
                ..Touch::default()
            });
            let editor = *self;
            set_timeout(
                move || {
                    let now = editor.touch.try_get_value().unwrap_or_default();
                    if now.turn == turn {
                        editor.rest(now);
                    }
                },
                REST,
            );
        }

        /// The finger rested, or it is up and its tap counts now. Not every browser makes a
        /// press of the mouse of a slow tap. With one, or with whatever else was done since,
        /// nothing waits here.
        fn rest(&self, touch: Touch) {
            if !touch.waits || touch.moved {
                return;
            }
            let rests = touch.id.is_some();
            self.touch
                .update_value(|touch| (touch.waits, touch.selects) = (false, rests));
            if self.end_word() || !rests {
                // The keys of a phone stay up.
                self.focus_pressed();
            }
            let unit = if rests { Unit::Word } else { Unit::Letter };
            self.drag.update_value(|drag| {
                drag.unit = Some(unit);
                drag.at = touch.start;
            });
            self.press(unit, Reach::New);
            if !rests {
                self.on_drop();
            }
        }

        /// One of two fingers moved.
        fn on_pinch(&self, id: i32, at: [f64; 2]) {
            self.touch.update_value(|touch| {
                if touch.id == Some(id) {
                    touch.at_now = at;
                } else if let Some(pinch) = touch.pinch.as_mut().filter(|pinch| pinch.id == id) {
                    pinch.at = at;
                }
            });
            let touch = self.touch.get_value();
            let (Some(pinch), Some(frame)) = (touch.pinch, frame(self.fit())) else {
                return;
            };
            let rect = frame.get_bounding_client_rect();
            let inside = |[x, y]: [f64; 2]| [x - rect.left(), y - rect.top()];
            let (far, middle) = spread(touch.at_now, pinch.at);
            let (was, from) = pinch.was;
            // From how it was at the start, so that nothing adds up.
            let (fit, top) = pinch
                .fit
                .pinch(far / was, inside(from), inside(middle), pinch.top);
            self.leave();
            self.host.get_value().set_fit(fit, top, true);
        }

        fn on_touch_move(&self, ev: &PointerEvent) {
            let touch = self.touch.get_value();
            let (x, y) = (ev.client_x(), ev.client_y());
            let at = [x, y].map(f64::from);
            if touch.pinch.is_some() {
                return self.on_pinch(ev.pointer_id(), at);
            }
            if touch.id != Some(ev.pointer_id()) {
                return;
            }
            if touch.selects {
                self.drag.update_value(|drag| drag.at = (x, y));
                return self.pull();
            }
            let (dx, dy) = ((x - touch.start.0).abs(), (y - touch.start.1).abs());
            let host = self.host.get_value();
            let fit = host.fit();
            if !touch.moved && dx.max(dy) <= SLOP {
                self.touch.update_value(|touch| touch.at_now = at);
                return;
            }
            // A page that is fitted or has room goes only up and down. A finger that goes
            // nearly straight does not take a larger one aside.
            let ways = if touch.moved {
                touch.ways
            } else if fit.moved {
                [dx < 2 * dy, dy < 2 * dx]
            } else {
                [true, false]
            };
            let [across, down] = [0, 1].map(|way| (touch.done[way] - at[way]) / fit.zoom);
            let down = if ways[0] { down as i32 } else { 0 };
            let now = js_sys::Date::now();
            self.touch.update_value(|touch| {
                touch.moved = true;
                touch.ways = ways;
                touch.speed = if ways[0] {
                    (touch.at_now[1] - at[1]) / fit.zoom / (now - touch.at).max(1.0)
                } else {
                    0.0
                };
                touch.at = now;
                touch.at_now = at;
                // The page scrolls by whole pixels of its own. The rest is for the next move.
                touch.done = [at[0], touch.done[1] - f64::from(down) * fit.zoom];
            });
            self.leave();
            let top = host.scroll().saturating_add(down);
            if fit.is_narrow() {
                let fit = if ways[1] { fit.pan(across) } else { fit };
                host.set_fit(fit, f64::from(top), false);
            } else {
                host.scroll_to(top);
            }
        }

        fn on_touch_end(&self, ev: &PointerEvent) {
            let touch = self.touch.get_value();
            let id = ev.pointer_id();
            if let Some(pinch) = touch.pinch {
                if touch.id == Some(id) || pinch.id == id {
                    self.touch
                        .update_value(|touch| (touch.id, touch.pinch) = (None, None));
                    // The page is drawn at its new size.
                    let host = self.host.get_value();
                    host.set_fit(host.fit(), f64::from(host.scroll()), false);
                }
                return;
            }
            if touch.id != Some(id) {
                return;
            }
            self.touch.update_value(|touch| {
                touch.id = None;
                touch.selects = false;
                // What the browser takes for itself is no tap.
                touch.moved |= ev.type_() == "pointercancel";
            });
            if touch.selects {
                self.on_drop();
                self.touch.update_value(|touch| touch.selected = true);
                // The word under the finger is asked for already, or waits for its turn.
                self.focus_pressed();
            } else if touch.moved && js_sys::Date::now() - touch.at < 60.0 {
                self.glide(touch.turn, touch.speed.clamp(-6.0, 6.0) * 16.0);
            }
        }

        /// The page goes on for a while after a quick finger, unless motion is reduced.
        fn glide(&self, turn: u32, by: f64) {
            let still = window()
                .match_media("(prefers-reduced-motion: reduce)")
                .ok()
                .flatten()
                .is_some_and(|query| query.matches());
            if by.abs() < 1.0 || still {
                return;
            }
            let editor = *self;
            request_animation_frame(move || {
                if editor.touch.try_get_value().map(|touch| touch.turn) == Some(turn) {
                    let host = editor.host.get_value();
                    host.scroll_to(host.scroll().saturating_add(by as i32));
                    editor.glide(turn, by * 0.95);
                }
            });
        }

        /// On a narrow screen the page is wider than its view: bring the caret into it.
        fn show_across(&self) {
            let host = self.host.get_value();
            let fit = host.fit();
            if fit.is_narrow() {
                let caret = {
                    let doc = self.doc.read_value();
                    doc.caret().filter(|_| !doc.is_wide())
                };
                if let Some(caret) = caret {
                    let shown = fit.show(f64::from(caret[0]));
                    if shown != fit {
                        host.set_fit(shown, f64::from(host.scroll()), false);
                    }
                }
                return;
            }
            let Some(caret) = document().get_element_by_id(semantics::CARET_ID) else {
                return;
            };
            let Some(stage) = canvas().and_then(|canvas| canvas.parent_element()) else {
                return;
            };
            if stage.scroll_width() <= stage.client_width() || caret.has_attribute("hidden") {
                return;
            }
            let (view, at) = (
                stage.get_bounding_client_rect(),
                caret.get_bounding_client_rect().left(),
            );
            let room = 24.0_f64.min(view.width() / 4.0);
            let by = (at - view.right() + room).max(0.0) + (at - view.left() - room).min(0.0);
            if by != 0.0 {
                stage.scroll_by_with_x_and_y(by, 0.0);
            }
        }

        /// Select from or to where the pointer is.
        fn press(&self, unit: Unit, reach: Reach) {
            let fit = self.fit();
            let Some(frame) = frame(fit) else { return };
            let (x, y) = self.drag.get_value().at;
            let rect = frame.get_bounding_client_rect();
            let on_page = |at: i32| f64::from(at) / fit.zoom;
            let point = Point {
                x: (fit.left + on_page(x - rect.left() as i32 - frame.client_left())).round()
                    as i32,
                y: (on_page(y - rect.top() as i32 - frame.client_top()).round() as i32)
                    // Outside the view the text runs under the pointer, not too fast.
                    .clamp(-60, self.view_height() + 60)
                    .saturating_add(self.host.get_value().scroll()),
            };
            let select = self.selection();
            self.act(&mut |doc| doc.press(point, unit, reach, select));
        }

        /// The pointer moves with its button down.
        fn on_drag(&self, ev: &MouseEvent) {
            let drag = self.drag.get_value();
            let at = (ev.client_x(), ev.client_y());
            if drag.unit.is_none() || drag.at == at {
                return;
            }
            if ev.buttons() & 1 == 0 {
                // It went up where nobody told.
                return self.on_drop();
            }
            if !drag.dragging {
                let travel = (at.0 - drag.origin.0)
                    .abs()
                    .max((at.1 - drag.origin.1).abs());
                if travel < DRAG_THRESHOLD_PX {
                    return;
                }
            }
            self.drag.update_value(|drag| {
                drag.dragging = true;
                drag.at = at;
            });
            self.pull();
        }

        fn pull(&self) {
            let drag = self.drag.get_value();
            let (Some(unit), Some(frame)) = (drag.unit, frame(self.fit())) else {
                return;
            };
            let rect = frame.get_bounding_client_rect();
            let y = f64::from(drag.at.1);
            let (above, below) = (rect.top() - y, y - rect.bottom());
            let outside = above > 0.0 || below > 0.0;
            let ended = self.doc.read_value().at_end();
            if above > 0.0 || (below > 0.0 && !ended) {
                // The text goes by at a speed of its own. It does not follow the caret:
                // between two pages there is no line for the caret to go to.
                let by = (above.max(below) as i32).clamp(16, 60);
                let host = self.host.get_value();
                host.scroll_to(host.scroll() + if above > 0.0 { -by } else { by });
            }
            self.press(unit, Reach::Drag);
            if outside && !ended {
                self.follow.set_value(false);
            }
            if outside && !drag.timer {
                // The pointer may rest there while the text goes on.
                self.drag.update_value(|drag| drag.timer = true);
                let editor = *self;
                set_timeout(
                    move || {
                        let _ = editor.drag.try_update_value(|drag| drag.timer = false);
                        if editor.drag.try_get_value().is_some() {
                            editor.pull();
                        }
                    },
                    Duration::from_millis(50),
                );
            }
        }

        fn on_drop(&self) {
            if self.drag.get_value().unit.is_some() {
                self.drag.update_value(|drag| {
                    drag.unit = None;
                    drag.dragging = false;
                });
                self.keep_copy();
            }
        }

        pub fn focus(&self) {
            if let Some(area) = self.area.get_untracked() {
                // The page stays where it is: the caret is brought into view when it moves.
                let options = FocusOptions::new();
                options.set_prevent_scroll(true);
                let _ = area.focus_with_options(&options);
            }
        }

        /// Keep a key for a document whose protection status is still unknown.
        pub fn pending_key(&self, key: &str) {
            self.act(&mut |doc| doc.text(key, (0, 0)));
        }

        /// A document that has just opened is ready to type in, as in Word, unless the
        /// keyboard went to something else since. `opener` is what had it then. On a phone that
        /// would bring the keys up over the page: there it waits for a tap.
        pub fn greet(&self, opener: Option<&Element>) {
            if by_finger() {
                return;
            }
            let taken = document().active_element().is_some_and(|el| {
                let body = el.tag_name().eq_ignore_ascii_case("body");
                // What is not shown any more, such as a card of the start page, has it no more.
                let shown = el.get_bounding_client_rect().width() > 0.0;
                !body && shown && opener != Some(&el)
            });
            if !taken {
                self.focus();
            }
            // It can have the keyboard since the document before, and hears of no focus then.
            if in_textbox() {
                let step = self.doc.write_value().enter();
                self.apply(step);
            }
        }

        /// On a phone nothing but a tap brings the caret, and with it the keys over the page.
        /// Once there is one, or something was typed, the keyboard may come back to it.
        pub fn waits_for_tap(&self) -> bool {
            by_finger()
                && self.surface.with_untracked(Option::is_none)
                && !self.loose.get_untracked()
        }

        /// Someone scrolls: the view no longer goes along with the caret.
        pub fn leave(&self) {
            self.follow.set_value(false);
        }

        fn key(&self, key: Key) -> bool {
            let select = self.selection();
            self.act(&mut |doc| doc.key(key, select))
        }

        /// A key of the toolbar. The keyboard goes back to the text.
        pub fn tool(&self, key: Key) {
            self.key(key);
            self.focus();
        }

        /// Put text where the caret is, for a button beside the page.
        pub fn insert(&self, text: &str) {
            let select = self.selection();
            self.act(&mut |doc| doc.text(text, select));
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
            let (mac, option) = (is_mac(), ev.alt_key());
            if ev.is_composing() || ev.key_code() == 229 || (option && !mac) {
                return;
            }
            let command = ev.ctrl_key() || ev.meta_key();
            let (name, code, shift) = (ev.key(), ev.code(), ev.shift_key());
            let select = self.selection();
            if !command && !option && matches!(name.as_str(), "Escape" | "F6") {
                if self.doc.read_value().is_composing() {
                    // The input method has it.
                    return;
                }
                // Tab can belong to the text. This is the way out, as in a sheet.
                if to_toolbar() {
                    ev.prevent_default();
                }
                return;
            }
            let handled = if let Some(motion) = motion_of(&name, command, option, mac) {
                self.act(&mut |doc| doc.go(motion, shift, select))
            } else if (command || option) && matches!(name.as_str(), "Backspace" | "Delete") {
                self.act(&mut |doc| doc.erase(name == "Backspace", select))
            } else if option {
                false
            } else if command && !shift && shortcut_key(&name, &code).eq_ignore_ascii_case("a") {
                self.act(&mut |doc| doc.select_all(select))
            } else if let Some(key) = key_of(&name, &code, command, shift) {
                self.act(&mut |doc| doc.key(key, select))
            } else {
                false
            };
            if handled {
                ev.prevent_default();
            }
        }

        /// What the browser is about to do to the input element. Most of it is told by
        /// keys already, but not by an on-screen keyboard, a menu or a voice.
        fn on_before_input(&self, ev: &InputEvent) {
            let kind = ev.input_type();
            if self.doc.read_value().is_composing() || kind.contains("Composition") {
                return;
            }
            let select = self.selection();
            if kind == "insertReplacementText" && self.doc.read_value().wide().is_none() {
                // Which word is replaced only the input element shows, afterwards.
                return;
            }
            {
                // A deletion says whether something was selected, by whatever name it comes.
                let mut doc = self.doc.write_value();
                let nothing = select.0 == select.1 && !doc.is_wide();
                doc.before_input(nothing);
            }
            let handled = match kind.as_str() {
                // The browser's own undo and redo are the document's.
                "historyUndo" => {
                    self.key(Key::Undo);
                    true
                }
                "historyRedo" => {
                    self.key(Key::Redo);
                    true
                }
                "insertLineBreak" | "insertParagraph" => self.key(Key::Enter),
                "deleteContentBackward" => self.key(Key::Backspace),
                "deleteContentForward" => self.key(Key::Delete),
                _ if kind.starts_with("delete") && kind.ends_with("Backward") => {
                    self.act(&mut |doc| doc.erase(true, select))
                }
                _ if kind.starts_with("delete") && kind.ends_with("Forward") => {
                    self.act(&mut |doc| doc.erase(false, select))
                }
                _ if kind.starts_with("insert") && !self.doc.read_value().takes_text() => {
                    let text = ev.data().unwrap_or_default();
                    self.act(&mut |doc| doc.text(&text, select))
                }
                _ => false,
            };
            if handled {
                ev.prevent_default();
            }
        }

        /// The selection of the input element changed, by the browser or from here.
        fn on_selection(&self) {
            if self.value() != self.doc.read_value().held_text() {
                return;
            }
            let select = self.selection();
            let step = self.doc.write_value().selected(select);
            if !step.intents.is_empty() {
                self.follow.set_value(true);
                self.apply(step);
            }
            self.refresh_pressed();
        }

        fn on_input(&self) {
            let (value, select) = (self.value(), self.selection());
            self.act(&mut |doc| doc.input(&value, select));
            self.preview();
        }

        /// The page shows the word an input method is still at.
        fn preview(&self) {
            if self.doc.read_value().is_composing() {
                let (value, select) = (self.value(), self.selection());
                self.act(&mut |doc| doc.compose(&value, select.1));
            }
        }

        fn on_composition_start(&self) {
            self.on_selection();
            self.doc.write_value().composition_start();
            self.composing.set(true);
        }

        fn on_composition_end(&self) {
            let (value, select) = (self.value(), self.selection());
            self.act(&mut |doc| doc.composition_end(&value, select));
        }

        fn on_event(&self, ev: &Event) {
            fn of<T: JsCast>(ev: &Event, hear: impl FnOnce(&T)) {
                // A browser that fills in a field sends keys that are none.
                if let Some(ev) = ev.dyn_ref() {
                    hear(ev);
                }
            }
            let kind = ev.type_();
            match kind.as_str() {
                "focus" => self.on_focus(),
                "keydown" => of(ev, |ev| self.on_key(ev)),
                "beforeinput" => of(ev, |ev| self.on_before_input(ev)),
                "compositionstart" => self.on_composition_start(),
                "compositionend" => self.on_composition_end(),
                "input" => self.on_input(),
                "blur" => self.on_blur(),
                "paste" => of(ev, |ev| self.on_paste(ev)),
                "copy" | "cut" => of(ev, |ev| self.on_copy(ev, kind == "cut")),
                "select" => self.on_selection(),
                "selectionchange" if in_textbox() => self.on_selection(),
                "resize" | "scroll" => self.on_window(),
                "mouseup" => self.on_drop(),
                "mousemove" => of(ev, |ev| self.on_drag(ev)),
                "pointermove" => of(ev, |ev| self.on_touch_move(ev)),
                // A tap before it counts first. Later it would take the keyboard from the
                // button that is pressed now.
                "pointerdown" => {
                    let touch = self.touch.get_value();
                    if touch.id.is_none() {
                        self.rest(touch);
                    }
                }
                // Else the browser takes the finger to pan the page across.
                "touchmove" if self.touch.get_value().selects => ev.prevent_default(),
                "pointerup" | "pointercancel" => of(ev, |ev| self.on_touch_end(ev)),
                _ => {}
            }
        }

        fn on_blur(&self) {
            if !self.doc.read_value().is_composing() {
                return;
            }
            let (value, select) = (self.value(), self.selection());
            self.act(&mut |doc| doc.blur(&value, select));
        }
    }

    /// The keyboard is with the document.
    fn in_textbox() -> bool {
        let active = document().active_element();
        active.is_some_and(|el| el.id() == semantics::OVERLAY_ID)
    }

    /// The keyboard goes to the toolbar itself. On a button of it the next letter or Space
    /// would press something. False when it is not there.
    fn to_toolbar() -> bool {
        let bar = document().get_element_by_id("richToolbar");
        if let Some(bar) = bar.and_then(|el| el.dyn_into::<web_sys::HtmlElement>().ok()) {
            let _ = bar.focus();
        }
        !in_textbox()
    }

    /// The page is used with fingers, as on a phone.
    pub(crate) fn by_finger() -> bool {
        window()
            .match_media("(pointer: coarse)")
            .ok()
            .flatten()
            .is_some_and(|query| query.matches())
    }

    /// A Mac, where Option goes by words and Command to the ends.
    fn is_mac() -> bool {
        window()
            .navigator()
            .platform()
            .is_ok_and(|p| p.starts_with("Mac") || p.starts_with("iP"))
    }

    /// The single textbox of a document edited on its page: a native textarea at the
    /// caret, which nobody sees, with the caret and the selection that are drawn over
    /// the page. It is never remounted, so a composition survives every redraw around it.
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
                attr(&el, "aria-describedby", "richLeave");
                let mut bag = Listeners::default();
                // One listener for all of them: each one of its own costs the download.
                let hear = move |ev: Event| editor.on_event(&ev);
                for name in [
                    "focus",
                    "keydown",
                    "beforeinput",
                    "compositionstart",
                    "compositionend",
                    "input",
                    "blur",
                    "copy",
                    "cut",
                    "paste",
                    "select",
                ] {
                    bag.on(&el, name, hear);
                }
                for name in [
                    "selectionchange",
                    "mousemove",
                    "mouseup",
                    "pointerdown",
                    "pointermove",
                    "pointerup",
                    "pointercancel",
                ] {
                    bag.on(&document(), name, hear);
                }
                if let Some(seen) = window().visual_viewport() {
                    bag.on(&seen, "resize", hear);
                    bag.on(&seen, "scroll", hear);
                }
                if let Some(stage) = canvas().and_then(|canvas| canvas.parent_element()) {
                    // Not on the whole page: there a browser does not let it be prevented.
                    bag.on(&stage, "touchmove", hear);
                }
                listeners.set_value(bag);
            }

            let scroll = view.get().scroll;
            let surface = editor.surface.get();
            let composing = editor.composing.get();
            let busy = editor.busy.get();
            let s = strings.get();
            let label = match surface.as_ref() {
                Some(surface) => match surface.cell {
                    Some(cell) => semantics::cell_label(
                        &s.rich_cell_label,
                        locale.get(),
                        cell,
                        surface.block,
                        surface.blocks,
                    ),
                    None => semantics::paragraph_label(
                        &s.rich_paragraph_label,
                        locale.get(),
                        surface.block,
                        surface.blocks,
                    ),
                },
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
            let cell = surface.as_ref().and_then(|sf| sf.cell);
            for (name, value) in [
                (
                    "data-block",
                    surface.as_ref().map(|sf| sf.block.to_string()),
                ),
                (
                    "data-cell",
                    cell.map(|at| format!("{},{},{}", at.block, at.row, at.col)),
                ),
            ] {
                match value {
                    Some(value) => attr(&el, name, &value),
                    None => {
                        let _ = el.remove_attribute(name);
                    }
                }
            }
            editor.scrolled(scroll);
        });

        view! {
            <svg class="doc-selection" aria-hidden="true">
                <path id=semantics::SELECTION_ID></path>
            </svg>
            <textarea
                class="caret-overlay"
                id=semantics::OVERLAY_ID
                node_ref=editor.area
            />
            <div class="doc-caret" id=semantics::CARET_ID aria-hidden="true" hidden></div>
            <span id="richLeave" hidden>
                {Box::new(move || strings.get().rich_leave.clone()) as Box<dyn Fn() -> String + Send + Sync>}
            </span>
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
}
