//! The buttons, lists and fields for the look of the selected shape, on the toolbar and in
//! the properties. What they hold and mean is in [`crate::shara2e7::format`].

use crate::icons;
use crate::jadawel::views::is_mac;
use crate::locale::LocaleStrings;
use crate::scene_views::{attr, dress, icon_btn, mk, set_flag, set_text, with_tip, Listeners};
use crate::scene_views::{LocalCb, BTN_SEC};
use crate::shara2e7::format::{
    fonts, letter_style, size_limits, Field, ARABIC_SHOWN, LATIN_SHOWN, MIXED,
};
use crate::shara2e7::Shara2e7EditorState;
use leptos::prelude::*;
use maktab_protocol::web::look::{FillKind, Look, LookChange};
use maktab_protocol::web::scene::{SceneOp, SceneTarget, TextSide};
use wasm_bindgen::JsCast;
use web_sys::{Document, Element, HtmlInputElement, HtmlSelectElement, KeyboardEvent};

/// The shape a value is being typed for. It stays with that shape when another one is
/// selected before the value is done.
const BEGUN: &str = "data-begun";
/// The value of this list is being looked for with the keys. A closed list takes each entry
/// an arrow goes past, and only the last one is a choice.
const LOOKING: &str = "data-looking";

const STYLES: [(&str, &str); 3] = [
    ("shapeBold", "b"),
    ("shapeItalic", "i"),
    ("shapeUnderline", "u"),
];
const SIDES: [(&str, TextSide); 4] = [
    ("shapeAlignLeft", TextSide::Left),
    ("shapeAlignCenter", TextSide::Center),
    ("shapeAlignRight", TextSide::Right),
    ("shapeJustify", TextSide::Justify),
];
const STEPS: [(&str, bool); 2] = [("shapeSizeSmaller", false), ("shapeSizeLarger", true)];
const NONE: [(&str, LookChange); 2] = [
    ("shapeNoFill", LookChange::Fill(None)),
    ("shapeNoOutline", LookChange::Outline(None)),
];

/// What the controls work on.
#[derive(Clone, Copy)]
pub(crate) struct Format {
    pub deck: RwSignal<Shara2e7EditorState>,
    pub strings: Memo<LocaleStrings>,
    pub on_op: LocalCb<SceneOp>,
    pub on_error: LocalCb<String>,
}

fn value_of(el: &Element) -> String {
    match el.dyn_ref::<HtmlSelectElement>() {
        Some(list) => list.value(),
        None => el.unchecked_ref::<HtmlInputElement>().value(),
    }
}

/// Show `value` in `el`, and forget what was begun there.
fn put_back(el: &Element, value: Option<String>) {
    let _ = el.remove_attribute(BEGUN);
    let _ = el.remove_attribute(LOOKING);
    set_value(el, &value.unwrap_or_default());
}

fn set_value(el: &Element, value: &str) {
    if value_of(el) == value {
        return;
    }
    match el.dyn_ref::<HtmlSelectElement>() {
        Some(list) => list.set_value(value),
        None => el.unchecked_ref::<HtmlInputElement>().set_value(value),
    }
}

/// The value `el` was given is for this shape.
fn begun(el: &Element) -> Option<SceneTarget> {
    let name = el.get_attribute(BEGUN)?;
    let (slide, shape) = name.split_once(' ')?;
    Some(SceneTarget::Shape {
        slide: slide.parse().ok()?,
        shape: shape.parse().ok()?,
    })
}

/// A value that is being typed, or looked for with the keys, is done: the document is about
/// to be saved. Its control takes it as if it had been left.
pub(crate) fn finish_begun() {
    let Some(d) = web_sys::window().and_then(|w| w.document()) else {
        return;
    };
    for field in Field::ALL {
        if let Some(el) = d.get_element_by_id(field.id()) {
            if el.has_attribute(BEGUN) {
                let _ = el.remove_attribute(LOOKING);
                if let Ok(done) = web_sys::Event::new("change") {
                    let _ = el.dispatch_event(&done);
                }
            }
        }
    }
}

impl Format {
    fn send(self, op: Option<SceneOp>) {
        if let Some(op) = op {
            self.on_op.with_value(|f| f(op));
        }
    }

    /// Change the selected shape by what a button means for its look.
    fn press(self, change: impl FnOnce(&Look) -> Option<LookChange>) {
        self.send(self.deck.with_untracked(|st| {
            let change = change(st.selected_look()?)?;
            st.format_shape(st.selected()?, change)
        }));
    }

    /// The value of `el` is for the shape that is selected now, unless it was begun before.
    fn begin(self, el: &Element) {
        let target = self.deck.with_untracked(Shara2e7EditorState::selected);
        if let Some(SceneTarget::Shape { slide, shape }) =
            target.filter(|_| !el.has_attribute(BEGUN))
        {
            attr(el, BEGUN, &format!("{slide} {shape}"));
        }
    }

    /// Show in `el` what the selected shape has.
    fn restore(self, el: &Element, field: Field) {
        self.deck.with_untracked(|st| {
            let look = st.selected_look();
            put_back(el, look.map(|look| field.value(look)));
            set_flag(el, "disabled", look.is_none());
        });
    }

    /// The value in `el` is done: send it for the shape it was begun for.
    fn finish(self, el: &Element, field: Field) {
        let Some(target) = begun(el) else {
            return;
        };
        let change = field.change(&value_of(el));
        if change.is_none() && field == Field::Size {
            let (from, to) = size_limits();
            let words = self.strings.with_untracked(|s| s.shape_size_wrong.clone());
            let words = words.replace("{from}", &from).replace("{to}", &to);
            self.on_error.with_value(|f| f(words));
        }
        let op = change.and_then(|change| {
            self.deck
                .with_untracked(|st| st.format_shape(target, change))
        });
        self.send(op);
        self.restore(el, field);
    }

    fn listen(self, bag: &mut Listeners, el: &Element, field: Field) {
        for event in ["input", "change", "blur", "keydown", "pointerdown"] {
            let own = el.clone();
            bag.on(el, event, move |ev| {
                let begun = own.has_attribute(BEGUN);
                match event {
                    "input" => self.begin(&own),
                    "change" => {
                        // Not every browser tells of a list more than once.
                        if field.is_list() {
                            self.begin(&own);
                        }
                        if !own.has_attribute(LOOKING) {
                            self.finish(&own, field);
                        }
                    }
                    "keydown" => {
                        let Some(key) = ev.dyn_ref::<KeyboardEvent>() else {
                            return;
                        };
                        let (name, opens) = (key.key(), key.alt_key());
                        // These open the list, or take what an open one shows. On a Mac the
                        // arrows open it, and what is chosen there is the choice.
                        let takes = opens
                            || matches!(name.as_str(), "Enter" | " " | "F4")
                            || (is_mac() && matches!(name.as_str(), "ArrowUp" | "ArrowDown"));
                        set_flag(&own, LOOKING, field.is_list() && !takes);
                        match name.as_str() {
                            "Enter" if begun => {
                                ev.prevent_default();
                                self.finish(&own, field);
                            }
                            "Escape" if begun => self.restore(&own, field),
                            _ => {}
                        }
                    }
                    "pointerdown" => set_flag(&own, LOOKING, false),
                    // The entry the keys stopped at is the choice.
                    _ if begun && own.has_attribute(LOOKING) => self.finish(&own, field),
                    // A value that was not changed after all.
                    _ if begun => self.restore(&own, field),
                    _ => set_flag(&own, LOOKING, false),
                }
            });
        }
    }

    fn field(self, d: &Document, bag: &mut Listeners, field: Field) -> Element {
        let list = field.is_list();
        let el = mk(
            d,
            if list { "select" } else { "input" },
            "shape-field",
            field.id(),
        );
        match field {
            Field::Size => {
                attr(&el, "type", "text");
                attr(&el, "inputmode", "decimal");
                attr(&el, "autocomplete", "off");
                attr(&el, "dir", "ltr");
            }
            _ if !list => attr(&el, "type", "color"),
            _ => {}
        }
        self.listen(bag, &el, field);
        el
    }

    /// Put the controls into `toolbar` and `panel`.
    pub fn build(self, d: &Document, bag: &mut Listeners, toolbar: &Element, panel: &Element) {
        let group = mk(d, "div", "pdf-toolbar-group", "shapeTextGroup");
        attr(&group, "role", "group");
        let step = |bag: &mut Listeners, (id, larger): (&str, bool)| {
            icon_btn(d, bag, &group, BTN_SEC, id, move || {
                self.press(|_| Some(LookChange::SizeStep(larger)));
            });
        };
        step(bag, STEPS[0]);
        with_tip(d, &group, &self.field(d, bag, Field::Size));
        step(bag, STEPS[1]);
        for (id, key) in STYLES {
            icon_btn(d, bag, &group, BTN_SEC, id, move || {
                self.press(|look| letter_style(look, key));
            });
        }
        let _ = toolbar.append_child(&group);

        let form = mk(d, "div", "shape-look", "shapeLook");
        attr(&form, "role", "group");
        for field in [Field::Font, Field::ArabicFont] {
            let row = self.row(d, bag, field);
            let _ = form.append_child(&row);
        }
        let note = mk(d, "p", "shape-note", "shapeFontNote");
        let _ = form.append_child(&note);
        let _ = form.append_child(&self.row(d, bag, Field::Color));
        let sides = mk(d, "div", "shape-row", "shapeSides");
        attr(&sides, "role", "group");
        // The left button is on the left in every language.
        attr(&sides, "dir", "ltr");
        for (id, side) in SIDES {
            icon_btn(d, bag, &sides, BTN_SEC, id, move || {
                self.press(|_| Some(LookChange::Side(side)));
            });
        }
        let _ = form.append_child(&sides);
        for (field, (id, change)) in [Field::Fill, Field::Outline].into_iter().zip(NONE) {
            let row = self.row(d, bag, field);
            icon_btn(d, bag, &row, BTN_SEC, id, move || {
                self.press(|_| Some(change.clone()));
            });
            let _ = form.append_child(&row);
        }
        let _ = panel.append_child(&form);
    }

    /// A control with its name before it, and behind a colour the words for no colour.
    fn row(self, d: &Document, bag: &mut Listeners, field: Field) -> Element {
        let row = mk(d, "div", "shape-row", "");
        let id = field.id();
        let label = mk(d, "label", "", &format!("{id}Label"));
        attr(&label, "for", id);
        let el = self.field(d, bag, field);
        let _ = row.append_child(&label);
        let _ = row.append_child(&el);
        if matches!(field, Field::Color | Field::Fill | Field::Outline) {
            let state = format!("{id}State");
            attr(&el, "aria-describedby", &state);
            let _ = row.append_child(&mk(d, "span", "shape-state", &state));
        }
        row
    }
}

/// The options of a list of fonts: first the one this page draws, then the ones it saves.
fn font_options(
    d: &Document,
    list: &Element,
    arabic: bool,
    look: Option<&Look>,
    s: &LocaleStrings,
) {
    let current = look.map(|look| {
        let name = if arabic {
            &look.arabic_font
        } else {
            &look.font
        };
        name.as_deref()
    });
    let (shown, saved) = fonts(arabic, current.flatten());
    let filled = format!("{} {current:?}", s.shape_font);
    if list.get_attribute("data-filled").as_deref() == Some(filled.as_str()) {
        return;
    }
    attr(list, "data-filled", &filled);
    list.set_text_content(None);
    let option = |parent: &Element, value: &str, words: &str| {
        let el = mk(d, "option", "", "");
        attr(&el, "value", value);
        set_text(&el, words);
        let _ = parent.append_child(&el);
        el
    };
    // Several fonts are told, but cannot be chosen.
    if current == Some(None) {
        set_flag(&option(list, MIXED, &s.shape_mixed), "disabled", true);
    }
    // The way back from a font of its own.
    option(list, "", &s.shape_font_theme.replace("{shown}", shown));
    let group = |words: &str| {
        let el = mk(d, "optgroup", "", "");
        attr(&el, "label", words);
        let _ = list.append_child(&el);
        el
    };
    option(&group(&s.shape_fonts_shown), shown, shown);
    let others = group(&s.shape_fonts_saved);
    for name in saved {
        option(&others, name, &s.shape_font_saved.replace("{font}", name));
    }
}

/// Which fonts of the shape this page cannot draw, and what it draws instead.
fn font_note(look: &Look, arabic_text: bool, s: &LocaleStrings) -> String {
    let mut notes = Vec::new();
    for (name, shown) in [(&look.font, LATIN_SHOWN), (&look.arabic_font, ARABIC_SHOWN)] {
        let note = match name.as_deref() {
            // The list says what the font of the theme is shown in.
            Some(name) if name.is_empty() || name == shown => continue,
            Some(name) => s.shape_font_note.replace("{font}", name),
            None => s.shape_font_mixed_note.clone(),
        };
        notes.push(note.replace("{shown}", shown));
    }
    if arabic_text && look.italic != Some(false) {
        notes.push(s.shape_italic_note.clone());
    }
    notes.join("\n")
}

fn is_arabic(text: &str) -> bool {
    text.chars()
        .any(|c| matches!(c, '\u{0600}'..='\u{06FF}' | '\u{0750}'..='\u{077F}'))
}

/// Show the look of the selected shape in the controls, in the language of `s`.
pub(crate) fn sync(d: &Document, st: &Shara2e7EditorState, s: &LocaleStrings) {
    let by_id = |id: &str| d.get_element_by_id(id);
    let look = st.selected_look();
    let shape = st.selected_shape_summary();
    let is_line = shape.is_some_and(|sh| sh.line.is_some());
    let can_edit = st.can_edit_slide_text();
    for (id, words) in [
        ("shapeTextGroup", &s.shape_text),
        ("shapeLook", &s.shape_look),
    ] {
        if let Some(el) = by_id(id) {
            attr(&el, "aria-label", words);
        }
    }
    for field in Field::ALL {
        let Some(el) = by_id(field.id()) else {
            continue;
        };
        let words = match field {
            Field::Size => &s.shape_size,
            Field::Font => &s.shape_font,
            Field::ArabicFont => &s.shape_arabic_font,
            Field::Color => &s.shape_text_color,
            Field::Fill => &s.shape_fill,
            Field::Outline => &s.shape_outline,
        };
        match by_id(&format!("{}Label", field.id())) {
            Some(label) => set_text(&label, words),
            None => dress(&el, "", words),
        }
        if !can_edit {
            // The document is away, as when its worker starts again. The value was for a
            // shape of before, and there may be another one in its place.
            put_back(&el, None);
        }
        // A value that is being typed is left alone, also when an object without a look is
        // selected: its shape gets it when it is done.
        let typing = el.has_attribute(BEGUN);
        let thin = look.is_some_and(|look| !look.outline_takes_color());
        let off = look.is_none()
            || (field == Field::Fill && is_line)
            || (field == Field::Outline && thin);
        set_flag(&el, "disabled", off && !typing);
        if field.is_list() && !typing {
            font_options(d, &el, field == Field::ArabicFont, look, s);
        }
        if let Some(state) = by_id(&format!("{}State", field.id())) {
            let words: &str = match (field, look) {
                (_, None) => "",
                (Field::Color, Some(look)) if look.color.is_none() => &s.shape_mixed,
                (Field::Fill, Some(look)) if look.fill.is_none() => match look.fill_kind {
                    Some(FillKind::Picture) => &s.shape_fill_picture,
                    Some(FillKind::Gradient) => &s.shape_fill_gradient,
                    Some(FillKind::Other) => &s.shape_fill_other,
                    None => &s.shape_none,
                },
                (Field::Outline, Some(look)) if look.outline.is_none() => &s.shape_none,
                (Field::Outline, Some(_)) if thin => &s.shape_outline_thin,
                _ => "",
            };
            set_text(&state, words);
            // The colour a list of colours starts from is not one the shape has.
            let unset = !words.is_empty() && !(field == Field::Outline && thin);
            set_flag(&el, "data-unset", unset);
        }
        if !typing {
            let value = look.map(|look| field.value(look));
            set_value(&el, &value.unwrap_or_default());
        }
    }
    let button = |id: &str, icon: &str, words: &str, on: Option<&str>, off: bool| {
        if let Some(el) = by_id(id) {
            dress(&el, icon, words);
            set_flag(&el, "disabled", off);
            if let Some(on) = on {
                attr(&el, "aria-pressed", on);
            }
        }
    };
    let off = look.is_none();
    button(
        STEPS[0].0,
        icons::TEXT_SMALLER,
        &s.shape_size_smaller,
        None,
        off,
    );
    button(
        STEPS[1].0,
        icons::TEXT_LARGER,
        &s.shape_size_larger,
        None,
        off,
    );
    let state = |on: Option<Option<bool>>| match on {
        Some(None) => "mixed",
        Some(Some(true)) => "true",
        _ => "false",
    };
    let styles = [
        (icons::BOLD, &s.rich_bold, look.map(|look| look.bold)),
        (icons::ITALIC, &s.rich_italic, look.map(|look| look.italic)),
        (
            icons::UNDERLINE,
            &s.rich_underline,
            look.map(|look| look.underline),
        ),
    ];
    for ((id, _), (icon, words, on)) in STYLES.into_iter().zip(styles) {
        button(id, icon, words, Some(state(on)), off);
    }
    let sides = [
        (icons::ALIGN_LEFT, &s.shape_align_left),
        (icons::ALIGN_CENTER, &s.shape_align_center),
        (icons::ALIGN_RIGHT, &s.shape_align_right),
        (icons::JUSTIFY, &s.shape_justify),
    ];
    for ((id, side), (icon, words)) in SIDES.into_iter().zip(sides) {
        let on = look.is_some_and(|look| look.side == Some(side));
        button(id, icon, words, Some(state(Some(Some(on)))), off);
    }
    let no_fill =
        look.is_none_or(|look| look.fill.is_none() && look.fill_kind.is_none()) || is_line;
    button(NONE[0].0, icons::NONE, &s.shape_no_fill, None, no_fill);
    let no_outline = look.is_none_or(|look| look.outline.is_none());
    button(
        NONE[1].0,
        icons::NONE,
        &s.shape_no_outline,
        None,
        no_outline,
    );
    if let Some(note) = by_id("shapeFontNote") {
        let arabic = shape.is_some_and(|sh| is_arabic(&sh.text));
        let words = look
            .map(|look| font_note(look, arabic, s))
            .unwrap_or_default();
        set_flag(&note, "hidden", words.is_empty());
        set_text(&note, &words);
    }
}
