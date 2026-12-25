//! The buttons, lists and fields for the look of the selected object of a slide or a diagram,
//! on the toolbar and in the properties. What they hold and mean is in [`crate::shara2e7::format`].

use crate::icons;
use crate::jadawel::views::is_mac;
use crate::locale::LocaleStrings;
use crate::rosoom::RosoomEditorState;
use crate::scene_views::{attr, dress, icon_btn, mk, set_flag, set_text, with_tip, Listeners};
use crate::scene_views::{LocalCb, BTN_SEC};
use crate::shara2e7::format::{fonts, Field, ARABIC_SHOWN, LATIN_SHOWN, MIXED};
use crate::shara2e7::Shara2e7EditorState;
use leptos::prelude::*;
use maktab_protocol::web::look::{DiagramLook, FillKind, Look, LookChange};
use maktab_protocol::web::scene::{DiagramNodeKind, SceneOp, SceneTarget, TextSide};
use wasm_bindgen::JsCast;
use web_sys::{Document, Element, HtmlInputElement, HtmlSelectElement, KeyboardEvent};

/// The object a value is being typed for. It stays with that object when another one is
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

const DASHED: &str = "shapeDashed";
const AUTO_COLOR: &str = "shapeAutoColor";

/// Where the selected object is.
#[derive(Clone, Copy)]
pub(crate) enum Objects {
    Deck(RwSignal<Shara2e7EditorState>),
    Diagram(RwSignal<RosoomEditorState>),
}

impl Objects {
    fn selected(self) -> Option<SceneTarget> {
        match self {
            Self::Deck(deck) => deck.with_untracked(Shara2e7EditorState::selected),
            Self::Diagram(diagram) => diagram.with_untracked(|st| st.selected),
        }
    }

    /// What `field` holds for the selected object, when it can change it.
    fn value(self, field: Field) -> Option<String> {
        match self {
            Self::Deck(deck) => {
                deck.with_untracked(|st| st.selected_look().map(|look| field.value(look)))
            }
            Self::Diagram(diagram) => diagram.with_untracked(|st| {
                let (kind, look) = st.selected_look().filter(|_| st.can_edit())?;
                field
                    .is_for(kind, &look)
                    .then(|| field.diagram_value(&look))
            }),
        }
    }

    /// `change` for `target`, unless it makes no difference.
    fn change(self, target: SceneTarget, change: LookChange) -> Option<SceneOp> {
        match self {
            Self::Deck(deck) => deck.with_untracked(|st| st.format_shape(target, change)),
            Self::Diagram(diagram) => diagram.with_untracked(|st| st.format_object(target, change)),
        }
    }

    /// `change` for the selected object.
    fn press(self, change: LookChange) -> Option<SceneOp> {
        if let Self::Deck(deck) = self {
            deck.with_untracked(|st| st.selected_look().map(|_| ()))?;
        }
        self.change(self.selected()?, change)
    }

    /// See [`Shara2e7EditorState::style_letters`]. A diagram has no such letters.
    fn letters(self, key: &str) -> Option<SceneOp> {
        match self {
            Self::Deck(deck) => deck.with_untracked(|st| st.style_letters(key)),
            Self::Diagram(_) => None,
        }
    }
}

/// What the controls work on.
#[derive(Clone, Copy)]
pub(crate) struct Format {
    pub objects: Objects,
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

/// `target` as [`begun`] reads it.
fn name_of(target: SceneTarget) -> String {
    match target {
        SceneTarget::Shape { slide, shape } => format!("shape {slide} {shape}"),
        SceneTarget::Node { page, node } => format!("node {page} {node}"),
        SceneTarget::Edge { page, edge } => format!("edge {page} {edge}"),
    }
}

/// The value `el` was given is for this object.
fn begun(el: &Element) -> Option<SceneTarget> {
    let name = el.get_attribute(BEGUN)?;
    let mut parts = name.split(' ');
    let (kind, on, id) = (parts.next()?, parts.next()?, parts.next()?);
    let id = id.parse().ok()?;
    Some(match kind {
        "shape" => SceneTarget::Shape {
            slide: on.parse().ok()?,
            shape: id,
        },
        "node" => SceneTarget::Node {
            page: on.parse().ok()?,
            node: id,
        },
        _ => SceneTarget::Edge {
            page: on.parse().ok()?,
            edge: id,
        },
    })
}

/// A value that is being typed, or looked for with the keys, is done: the document is about
/// to be saved. Its control takes it as if it had been left.
pub(crate) fn finish_begun() {
    let Some(d) = web_sys::window().and_then(|w| w.document()) else {
        return;
    };
    for field in Field::SLIDE.into_iter().chain(Field::DIAGRAM) {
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

    /// Change the selected object by what a button means for its look.
    fn press(self, change: LookChange) {
        self.send(self.objects.press(change));
    }

    /// The value of `el` is for the object that is selected now, unless it was begun before.
    fn begin(self, el: &Element) {
        let target = self.objects.selected();
        if let Some(target) = target.filter(|_| !el.has_attribute(BEGUN)) {
            attr(el, BEGUN, &name_of(target));
        }
    }

    /// Show in `el` what the selected object has.
    fn restore(self, el: &Element, field: Field) {
        let value = self.objects.value(field);
        set_flag(el, "disabled", value.is_none());
        put_back(el, value);
    }

    /// The value in `el` is done: send it for the object it was begun for.
    fn finish(self, el: &Element, field: Field) {
        let Some(target) = begun(el) else {
            return;
        };
        let change = field.change(&value_of(el));
        if let Some((from, to)) = field.limits().filter(|_| change.is_none()) {
            let words = self.strings.with_untracked(|s| match field {
                Field::LineWidth => s.shape_line_width_wrong.clone(),
                _ => s.shape_size_wrong.clone(),
            });
            let words = words.replace("{from}", &from).replace("{to}", &to);
            self.on_error.with_value(|f| f(words));
        }
        let op = change.and_then(|change| self.objects.change(target, change));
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
            Field::Size | Field::LineWidth => {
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

    /// Put the controls for a slide into `toolbar` and `panel`.
    pub fn build(self, d: &Document, bag: &mut Listeners, toolbar: &Element, panel: &Element) {
        let group = mk(d, "div", "pdf-toolbar-group", "shapeTextGroup");
        attr(&group, "role", "group");
        let step = |bag: &mut Listeners, (id, larger): (&str, bool)| {
            icon_btn(d, bag, &group, BTN_SEC, id, move || {
                self.press(LookChange::SizeStep(larger));
            });
        };
        step(bag, STEPS[0]);
        with_tip(d, &group, &self.field(d, bag, Field::Size));
        step(bag, STEPS[1]);
        for (id, key) in STYLES {
            icon_btn(d, bag, &group, BTN_SEC, id, move || {
                self.send(self.objects.letters(key));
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
                self.press(LookChange::Side(side));
            });
        }
        let _ = form.append_child(&sides);
        self.paint_rows(d, bag, &form);
        let _ = panel.append_child(&form);
    }

    /// Fill and outline, each with a button for none.
    fn paint_rows(self, d: &Document, bag: &mut Listeners, form: &Element) {
        for (field, (id, change)) in [Field::Fill, Field::Outline].into_iter().zip(NONE) {
            let row = self.row(d, bag, field);
            icon_btn(d, bag, &row, BTN_SEC, id, move || {
                self.press(change.clone())
            });
            let _ = form.append_child(&row);
        }
    }

    /// Put the controls for a diagram into `panel`.
    pub fn build_diagram(self, d: &Document, bag: &mut Listeners, panel: &Element) {
        let form = mk(d, "div", "shape-look", "shapeLook");
        attr(&form, "role", "group");
        attr(&form, "aria-describedby", "shapeLookNote");
        let row = self.row(d, bag, Field::Color);
        icon_btn(d, bag, &row, BTN_SEC, AUTO_COLOR, move || {
            self.press(LookChange::AutoColor);
        });
        let _ = form.append_child(&row);
        self.paint_rows(d, bag, &form);
        let row = self.row(d, bag, Field::LineWidth);
        icon_btn(d, bag, &row, BTN_SEC, DASHED, move || {
            let Objects::Diagram(diagram) = self.objects else {
                return;
            };
            let look = diagram.with_untracked(RosoomEditorState::selected_look);
            if let Some((_, look)) = look {
                self.press(LookChange::Dashed(!look.dashed));
            }
        });
        let _ = form.append_child(&row);
        let _ = form.append_child(&mk(d, "p", "shape-note", "shapeLookNote"));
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

/// Name `el`, the control of `field`: `words`, before it or in its tip.
fn name_field(d: &Document, el: &Element, field: Field, words: &str) {
    match d.get_element_by_id(&format!("{}Label", field.id())) {
        Some(label) => set_text(&label, words),
        None => dress(el, "", words),
    }
}

/// Name the button `id` and show whether it is on, and can be pressed.
fn show_button(d: &Document, id: &str, icon: &str, words: &str, on: Option<&str>, off: bool) {
    if let Some(el) = d.get_element_by_id(id) {
        dress(&el, icon, words);
        set_flag(&el, "disabled", off);
        if let Some(on) = on {
            attr(&el, "aria-pressed", on);
        }
    }
}

/// Why some of the look of the selected object cannot be changed here.
fn diagram_note(
    st: &RosoomEditorState,
    look: Option<(Option<DiagramNodeKind>, DiagramLook)>,
    s: &LocaleStrings,
) -> String {
    if st.summary.is_none() {
        return String::new();
    }
    if !st.can_edit() {
        return s.shape_note_view_only.clone();
    }
    let Some((kind, look)) = look else {
        return String::new();
    };
    if look.locked {
        return s.shape_note_locked.clone();
    }
    let own = match kind {
        None => &s.shape_note_connector,
        Some(DiagramNodeKind::TextBox) => &s.shape_note_text_box,
        Some(_) => &s.shape_note_dashes,
    };
    format!("{own}\n{}", s.shape_note_letters)
}

/// Show the look of the selected object of a diagram in the controls, in the language of `s`.
pub(crate) fn sync_diagram(d: &Document, st: &RosoomEditorState, s: &LocaleStrings) {
    let by_id = |id: &str| d.get_element_by_id(id);
    if let Some(el) = by_id("shapeLook") {
        attr(&el, "aria-label", &s.shape_look);
    }
    let selected = st.selected_look();
    let can_edit = st.can_edit();
    let is_line = matches!(selected, Some((None, _)));
    for field in Field::DIAGRAM {
        let Some(el) = by_id(field.id()) else {
            continue;
        };
        let words = match field {
            Field::Color => &s.shape_text_color,
            Field::Fill => &s.shape_fill,
            Field::Outline if is_line => &s.shape_line,
            Field::Outline => &s.shape_outline,
            _ => &s.shape_line_width,
        };
        name_field(d, &el, field, words);
        if !can_edit {
            put_back(&el, None);
        }
        // As on a slide, a value that is being typed is left alone.
        let typing = el.has_attribute(BEGUN);
        let on = can_edit && selected.is_some_and(|(kind, look)| field.is_for(kind, &look));
        set_flag(&el, "disabled", !on && !typing);
        if let Some(state) = by_id(&format!("{}State", field.id())) {
            let words: &str = match (field, selected.map(|(_, look)| look)) {
                (Field::Color, Some(look)) if look.colors => &s.shape_mixed,
                (Field::Color, Some(look)) if look.auto_color => &s.shape_color_auto,
                (Field::Fill, Some(look)) if look.fill.is_none() => &s.shape_none,
                (Field::Outline, Some(look)) if look.outline.is_none() => &s.shape_none,
                _ => "",
            };
            set_text(&state, words);
            set_flag(&el, "data-unset", !words.is_empty());
        }
        if !typing {
            let value = selected.map(|(_, look)| field.diagram_value(&look));
            set_value(&el, &value.unwrap_or_default());
        }
    }
    let takes = |change: LookChange| {
        can_edit && selected.is_some_and(|(kind, look)| look.takes(kind, &change))
    };
    let look = selected.map(|(_, look)| look).unwrap_or_default();
    let words = [&s.shape_no_fill, &s.shape_no_outline];
    let has = [look.fill.is_some(), look.outline.is_some()];
    for ((id, change), (words, has)) in NONE.into_iter().zip(words.into_iter().zip(has)) {
        show_button(d, id, icons::NONE, words, None, !has || !takes(change));
    }
    let off = look.auto_color || !takes(LookChange::AutoColor);
    show_button(
        d,
        AUTO_COLOR,
        icons::AUTO,
        &s.shape_color_auto_button,
        None,
        off,
    );
    let dashed = if look.dashed { "true" } else { "false" };
    let off = !takes(LookChange::Dashed(!look.dashed));
    show_button(d, DASHED, icons::DASHED, &s.shape_dashed, Some(dashed), off);
    if let Some(note) = by_id("shapeLookNote") {
        let words = diagram_note(st, selected, s);
        set_flag(&note, "hidden", words.is_empty());
        set_text(&note, &words);
    }
}

/// Show the look of the selected shape of a slide in the controls, in the language of `s`.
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
    for field in Field::SLIDE {
        let Some(el) = by_id(field.id()) else {
            continue;
        };
        let words = match field {
            Field::Size => &s.shape_size,
            Field::Font => &s.shape_font,
            Field::ArabicFont => &s.shape_arabic_font,
            Field::Color => &s.shape_text_color,
            Field::Fill => &s.shape_fill,
            _ => &s.shape_outline,
        };
        name_field(d, &el, field, words);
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
        show_button(d, id, icon, words, on, off);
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
