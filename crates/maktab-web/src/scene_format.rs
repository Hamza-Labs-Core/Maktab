//! The buttons, lists and fields for the look of the selected shape, on the toolbar and in
//! the properties. What they hold and mean is in [`crate::shara2e7::format`].

use crate::icons;
use crate::locale::LocaleStrings;
use crate::scene_views::{attr, dress, icon_btn, mk, set_flag, set_text, with_tip, Listeners};
use crate::scene_views::{LocalCb, BTN_SEC};
use crate::shara2e7::format::{
    fonts, letter_style, limits, next_size, Field, ARABIC_SHOWN, LATIN_SHOWN, MIXED,
};
use crate::shara2e7::Shara2e7EditorState;
use leptos::prelude::*;
use maktab_protocol::web::look::{Look, LookChange};
use maktab_protocol::web::scene::{SceneOp, SceneTarget, TextSide};
use wasm_bindgen::JsCast;
use web_sys::{Document, Element, HtmlInputElement, HtmlSelectElement, KeyboardEvent};

/// The shape a value is being typed for. It stays with that shape when another one is
/// selected before the value is done.
const BEGUN: &str = "data-begun";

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

    /// Show in `el` what the selected shape has.
    fn restore(self, el: &Element, field: Field) {
        let _ = el.remove_attribute(BEGUN);
        self.deck.with_untracked(|st| {
            let value = st.selected_look().map(|look| field.value(look));
            set_value(el, &value.unwrap_or_default());
        });
    }

    /// The value in `el` is done: send it for the shape it was begun for.
    fn finish(self, el: &Element, field: Field) {
        let Some(target) = begun(el) else {
            return;
        };
        let change = field.change(&value_of(el));
        if change.is_none() {
            let (from, to) = limits(field);
            let words = self.strings.with_untracked(|s| match field {
                Field::OutlineWidth => s.shape_width_wrong.clone(),
                _ => s.shape_size_wrong.clone(),
            });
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
        for event in ["input", "change", "blur", "keydown"] {
            let own = el.clone();
            bag.on(el, event, move |ev| match event {
                "input" => {
                    let target = self.deck.with_untracked(Shara2e7EditorState::selected);
                    if let Some(SceneTarget::Shape { slide, shape }) =
                        target.filter(|_| !own.has_attribute(BEGUN))
                    {
                        attr(&own, BEGUN, &format!("{slide} {shape}"));
                    }
                }
                "change" => self.finish(&own, field),
                "keydown" if own.has_attribute(BEGUN) => {
                    let key = ev.dyn_ref::<KeyboardEvent>().map(KeyboardEvent::key);
                    match key.as_deref() {
                        Some("Enter") => self.finish(&own, field),
                        Some("Escape") => self.restore(&own, field),
                        _ => {}
                    }
                }
                "keydown" => {}
                // A value that was not changed after all.
                _ if own.has_attribute(BEGUN) => self.restore(&own, field),
                _ => {}
            });
        }
    }

    fn field(self, d: &Document, bag: &mut Listeners, field: Field) -> Element {
        let list = matches!(field, Field::Font | Field::ArabicFont);
        let el = mk(
            d,
            if list { "select" } else { "input" },
            "shape-field",
            field.id(),
        );
        match field {
            Field::Size | Field::OutlineWidth => {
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
                self.press(|look| Some(next_size(look, larger)));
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
            if field == Field::Outline {
                with_tip(d, &row, &self.field(d, bag, Field::OutlineWidth));
            }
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
    // What is there without a choice is told, but cannot be chosen.
    let told = match current {
        Some(None) => Some((MIXED, &s.shape_mixed)),
        Some(Some("")) => Some(("", &s.shape_font_theme)),
        _ => None,
    };
    if let Some((value, words)) = told {
        set_flag(&option(list, value, words), "disabled", true);
    }
    let (shown, saved) = fonts(arabic, current.flatten());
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
        let name = name.as_deref().unwrap_or("");
        if !name.is_empty() && name != shown {
            let note = s.shape_font_note.replace("{font}", name);
            notes.push(note.replace("{shown}", shown));
        }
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
            Field::OutlineWidth => &s.shape_outline_width,
        };
        match by_id(&format!("{}Label", field.id())) {
            Some(label) => set_text(&label, words),
            None => dress(&el, "", words),
        }
        let off = look.is_none() || (field == Field::Fill && is_line);
        set_flag(&el, "disabled", off);
        if matches!(field, Field::Font | Field::ArabicFont) {
            font_options(d, &el, field == Field::ArabicFont, look, s);
        }
        if let Some(state) = by_id(&format!("{}State", field.id())) {
            let words: &str = match (field, look) {
                (_, None) => "",
                (Field::Color, Some(look)) if look.color.is_none() => &s.shape_mixed,
                (Field::Fill, Some(look)) if look.fill.is_none() => &s.shape_none,
                (Field::Outline, Some(look)) if look.outline.is_none() => &s.shape_none,
                _ => "",
            };
            set_text(&state, words);
            // The colour a list of colours starts from is not one the shape has.
            set_flag(&el, "data-unset", !words.is_empty());
        }
        // A value that is being typed is left alone.
        if !el.has_attribute(BEGUN) {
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
    let no_fill = look.is_none_or(|look| look.fill.is_none()) || is_line;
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
