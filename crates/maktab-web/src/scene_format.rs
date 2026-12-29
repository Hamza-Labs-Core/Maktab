//! The buttons, lists and fields for the look of the selected object of a slide or a diagram,
//! on the toolbar and in the properties. What they hold and mean is in [`crate::shara2e7::format`].

use crate::icons;
use crate::jadawel::views::is_mac;
use crate::locale::LocaleStrings;
use crate::rosoom::RosoomEditorState;
use crate::scene::Steps;
use crate::scene_views::{attr, dress, icon_btn, mk, set_flag, set_text, with_tip, Listeners};
use crate::scene_views::{LocalCb, BTN_SEC};
use crate::shara2e7::format::{
    fonts, is_arabic, letters_for, Field, ObjectLook, ARABIC_SHOWN, LATIN_SHOWN, MIXED,
};
use crate::shara2e7::Shara2e7EditorState;
use leptos::prelude::*;
use maktab_protocol::web::look::{FillKind, Letters, Look, LookChange, MAX_DIAGRAM_TEXT};
use maktab_protocol::web::scene::{DiagramNodeKind, SceneOp, SceneTarget, TextSide};
use wasm_bindgen::JsCast;
use web_sys::{Document, Element, HtmlInputElement, HtmlSelectElement, KeyboardEvent};

/// The objects a value is being typed for. It stays with them when another one is selected
/// before the value is done.
const BEGUN: &str = "data-begun";
/// The value of this list is being looked for with the keys. A closed list takes each entry
/// an arrow goes past, and only the last one is a choice.
const LOOKING: &str = "data-looking";

/// `el` holds a value that is not in the document yet.
pub(crate) fn is_begun(el: &Element) -> bool {
    el.has_attribute(BEGUN)
}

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

/// Where the selected objects are.
#[derive(Clone, Copy)]
pub(crate) enum Objects {
    Deck(RwSignal<Shara2e7EditorState>),
    Diagram(RwSignal<RosoomEditorState>),
}

impl Objects {
    /// See [`crate::scene::SentEdits::forget_steps`].
    fn forget_steps(self) {
        match self {
            Self::Deck(deck) => deck.update_untracked(|st| st.sent_edits().forget_steps()),
            Self::Diagram(diagram) => diagram.update_untracked(|st| st.sent_edits().forget_steps()),
        }
    }

    fn selected(self) -> Vec<SceneTarget> {
        match self {
            Self::Deck(deck) => {
                let shape = deck.with_untracked(Shara2e7EditorState::selected);
                shape.into_iter().collect()
            }
            Self::Diagram(diagram) => diagram.with_untracked(RosoomEditorState::all_selected),
        }
    }

    /// What `field` holds for the selected objects, when it can change them.
    fn value(self, field: Field) -> Option<String> {
        match self {
            Self::Deck(deck) => deck.with_untracked(|st| {
                let is_line = st.selected_is_line();
                let look = st.selected_look();
                look.filter(|look| field.is_for_shape(look, is_line))
                    .map(|look| field.value(look))
            }),
            Self::Diagram(diagram) => diagram.with_untracked(|st| {
                let held = field.held(&st.looks());
                (st.can_edit() && held.on).then_some(held.value)
            }),
        }
    }

    /// `change` for `targets`, unless it makes no difference.
    fn change(self, targets: &[SceneTarget], change: LookChange) -> Option<SceneOp> {
        match self {
            Self::Deck(deck) => {
                deck.with_untracked(|st| st.format_shape(*targets.first()?, change))
            }
            Self::Diagram(diagram) => {
                diagram.with_untracked(|st| st.format_objects(targets, change))
            }
        }
    }

    /// `change` for the selected objects.
    fn press(self, change: LookChange) -> Option<SceneOp> {
        if let Self::Deck(deck) = self {
            deck.with_untracked(|st| st.selected_look().map(|_| ()))?;
        }
        self.change(&self.selected(), change)
    }

    /// See [`Shara2e7EditorState::style_letters`].
    fn letters(self, key: &str) -> Option<SceneOp> {
        match self {
            Self::Deck(deck) => deck.with_untracked(|st| st.style_letters(key)),
            Self::Diagram(diagram) => diagram.with_untracked(|st| st.style_letters(key)),
        }
    }

    /// `change` is not more than letters here can be.
    fn has_room(self, change: &LookChange) -> bool {
        let is_deck = matches!(self, Self::Deck(_));
        is_deck || !matches!(change, LookChange::Size(size) if *size > MAX_DIAGRAM_TEXT)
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

/// `target` as [`target_of`] reads it.
fn name_of(target: SceneTarget) -> String {
    match target {
        SceneTarget::Shape { slide, shape } => format!("shape {slide} {shape}"),
        SceneTarget::Node { page, node } => format!("node {page} {node}"),
        SceneTarget::Edge { page, edge } => format!("edge {page} {edge}"),
    }
}

/// The value `el` was given is for these objects.
fn begun(el: &Element) -> Vec<SceneTarget> {
    let names = el.get_attribute(BEGUN).unwrap_or_default();
    names.split(',').filter_map(target_of).collect()
}

fn target_of(name: &str) -> Option<SceneTarget> {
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

/// The controls that hold a value which is not in the document yet.
fn all_begun() -> impl Iterator<Item = Element> {
    let page = web_sys::window().and_then(|w| w.document());
    Field::SLIDE
        .into_iter()
        .chain(Field::DIAGRAM)
        .filter_map(move |field| page.as_ref()?.get_element_by_id(field.id()))
        .filter(is_begun)
}

/// A value is being typed, or looked for with the keys.
pub(crate) fn has_begun() -> bool {
    all_begun().next().is_some()
}

/// A value that is being typed, or looked for with the keys, is done: the document is about
/// to be saved. Its control takes it as if it had been left.
pub(crate) fn finish_begun() {
    for el in all_begun() {
        let _ = el.remove_attribute(LOOKING);
        if let Ok(done) = web_sys::Event::new("change") {
            let _ = el.dispatch_event(&done);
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

    /// The value of `el` is for what is selected now, unless it was begun before.
    fn begin(self, el: &Element) {
        self.objects.forget_steps();
        let targets = self.objects.selected();
        if !targets.is_empty() && !el.has_attribute(BEGUN) {
            let names: Vec<_> = targets.into_iter().map(name_of).collect();
            attr(el, BEGUN, &names.join(","));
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
        let targets = begun(el);
        if targets.is_empty() {
            return;
        }
        let change = field.change(&value_of(el));
        let change = change.filter(|change| self.objects.has_room(change));
        let in_diagram = matches!(self.objects, Objects::Diagram(_));
        if let Some((from, to)) = field.limits(in_diagram).filter(|_| change.is_none()) {
            let words = self.strings.with_untracked(|s| match field {
                Field::LineWidth => s.shape_line_width_wrong.clone(),
                _ => s.shape_size_wrong.clone(),
            });
            let words = words.replace("{from}", &from).replace("{to}", &to);
            self.on_error.with_value(|f| f(words));
        }
        let op = change.and_then(|change| self.objects.change(&targets, change));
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

    /// The size and the styles of letters, for the toolbar.
    fn letter_group(self, d: &Document, bag: &mut Listeners, toolbar: &Element) {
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
    }

    /// The sides letters can start from.
    fn side_row(self, d: &Document, bag: &mut Listeners, form: &Element) {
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
    }

    /// Put the controls for a slide into `toolbar` and `panel`.
    pub fn build(self, d: &Document, bag: &mut Listeners, toolbar: &Element, panel: &Element) {
        self.letter_group(d, bag, toolbar);
        let form = mk(d, "div", "shape-look", "shapeLook");
        attr(&form, "role", "group");
        for field in [Field::Font, Field::ArabicFont] {
            let row = self.row(d, bag, field);
            let _ = form.append_child(&row);
        }
        let note = mk(d, "p", "shape-note", "shapeFontNote");
        let _ = form.append_child(&note);
        let _ = form.append_child(&mk(d, "p", "shape-note", "shapeLookNote"));
        let _ = form.append_child(&self.row(d, bag, Field::Color));
        self.side_row(d, bag, &form);
        self.paint_rows(d, bag, &form);
        let _ = form.append_child(&self.row(d, bag, Field::LineWidth));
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

    /// Put the controls for a diagram into `toolbar` and `panel`.
    pub fn build_diagram(
        self,
        d: &Document,
        bag: &mut Listeners,
        toolbar: &Element,
        panel: &Element,
    ) {
        self.letter_group(d, bag, toolbar);
        let form = mk(d, "div", "shape-look", "shapeLook");
        attr(&form, "role", "group");
        attr(&form, "aria-describedby", "shapeLookNote");
        let _ = form.append_child(&self.row(d, bag, Field::Font));
        let _ = form.append_child(&mk(d, "p", "shape-note", "shapeFontNote"));
        let row = self.row(d, bag, Field::Color);
        icon_btn(d, bag, &row, BTN_SEC, AUTO_COLOR, move || {
            self.press(LookChange::AutoColor);
        });
        let _ = form.append_child(&row);
        self.side_row(d, bag, &form);
        self.paint_rows(d, bag, &form);
        let row = self.row(d, bag, Field::LineWidth);
        icon_btn(d, bag, &row, BTN_SEC, DASHED, move || {
            let Objects::Diagram(diagram) = self.objects else {
                return;
            };
            let on = diagram.with_untracked(|st| are_dashed(&st.looks()));
            self.press(LookChange::Dashed(!on));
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

/// All of `looks` that can be dashed are.
fn are_dashed(looks: &[ObjectLook]) -> bool {
    let mut lines = looks
        .iter()
        .filter(|(kind, look)| look.takes(*kind, &LookChange::Dashed(true)))
        .peekable();
    if lines.peek().is_some() {
        return lines.all(|(_, look)| look.dashed);
    }
    // One that is locked shows what it is.
    looks.iter().any(|(_, look)| look.dashed)
}

/// The options of a list of fonts of a shape: first the one this page draws, then the ones
/// it saves.
fn slide_fonts(d: &Document, list: &Element, arabic: bool, look: Option<&Look>, s: &LocaleStrings) {
    let current = look.map(|look| {
        let name = if arabic {
            &look.arabic_font
        } else {
            &look.font
        };
        name.as_deref()
    });
    let (shown, saved) = fonts(arabic, current.flatten());
    // The way back from a font of its own.
    let unset = Some((s.shape_font_theme.replace("{shown}", shown), false));
    font_options(d, list, current, unset, &[shown], &saved, s);
}

/// The options of the list of fonts of a label, where `current` is what the list holds. A
/// diagram can have only the fonts of this page. One of the file that is not here keeps its
/// name.
fn diagram_fonts(d: &Document, list: &Element, current: Option<&str>, s: &LocaleStrings) {
    const SHOWN: [&str; 2] = [LATIN_SHOWN, ARABIC_SHOWN];
    // The engine has no way back to it but Undo.
    let unset =
        (current == Some("")).then(|| (s.shape_font_unnamed.replace("{shown}", LATIN_SHOWN), true));
    let missing = current.filter(|name| !["", MIXED].contains(name) && !SHOWN.contains(name));
    let current = current.map(|name| Some(name).filter(|name| *name != MIXED));
    font_options(d, list, current, unset, &SHOWN, missing.as_slice(), s);
}

/// Fill `list`. `current`: what is selected has several fonts, or this one. `unset`: words
/// for no font of its own, and whether it cannot be chosen.
fn font_options(
    d: &Document,
    list: &Element,
    current: Option<Option<&str>>,
    unset: Option<(String, bool)>,
    shown: &[&str],
    saved: &[&str],
    s: &LocaleStrings,
) {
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
    if let Some((words, off)) = unset {
        set_flag(&option(list, "", &words), "disabled", off);
    }
    let group = |words: &str| {
        let el = mk(d, "optgroup", "", "");
        attr(&el, "label", words);
        let _ = list.append_child(&el);
        el
    };
    let here = group(&s.shape_fonts_shown);
    for name in shown {
        option(&here, name, name);
    }
    if saved.is_empty() {
        return;
    }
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

/// What the buttons for letters show.
struct LetterButtons<'a> {
    /// How the letters look that a change is for. `None`: it cannot be made.
    of: &'a dyn Fn(&LookChange) -> Option<Letters>,
    /// Some of them start from this side, and others from another one.
    some: &'a dyn Fn(TextSide) -> bool,
    /// Why a change cannot be made, when it is for what is selected.
    why: &'a dyn Fn(&LookChange) -> Option<&'a str>,
}

fn show_letters(d: &Document, s: &LocaleStrings, letters: &LetterButtons<'_>) {
    if let Some(el) = d.get_element_by_id("shapeTextGroup") {
        attr(&el, "aria-label", &s.shape_text);
    }
    let show = |id: &str, icon: &str, words: &str, change: LookChange, on: Option<&str>| {
        let off = (letters.of)(&change).is_none();
        let why = (letters.why)(&change).filter(|_| off);
        let words = why.map_or_else(|| words.to_owned(), |why| format!("{words}. {why}"));
        show_button(d, id, icon, &words, on, off);
    };
    let state = |on: Option<bool>| match on {
        None => "mixed",
        Some(true) => "true",
        Some(false) => "false",
    };
    let steps = [
        (icons::TEXT_SMALLER, &s.shape_size_smaller),
        (icons::TEXT_LARGER, &s.shape_size_larger),
    ];
    for ((id, larger), (icon, words)) in STEPS.into_iter().zip(steps) {
        show(id, icon, words, LookChange::SizeStep(larger), None);
    }
    let of = |change: &LookChange, own: fn(Letters) -> Option<bool>| {
        state((letters.of)(change).map_or(Some(false), own))
    };
    let styles: [(_, _, _, fn(Letters) -> Option<bool>); 3] = [
        (icons::BOLD, &s.rich_bold, LookChange::Bold(true), |all| {
            all.bold
        }),
        (
            icons::ITALIC,
            &s.rich_italic,
            LookChange::Italic(true),
            |all| all.italic,
        ),
        (
            icons::UNDERLINE,
            &s.rich_underline,
            LookChange::Underline(true),
            |all| all.underline,
        ),
    ];
    for ((id, _), (icon, words, change, own)) in STYLES.into_iter().zip(styles) {
        let on = of(&change, own);
        show(id, icon, words, change, Some(on));
    }
    let sides = [
        (icons::ALIGN_LEFT, &s.shape_align_left),
        (icons::ALIGN_CENTER, &s.shape_align_center),
        (icons::ALIGN_RIGHT, &s.shape_align_right),
        (icons::JUSTIFY, &s.shape_justify),
    ];
    for ((id, side), (icon, words)) in SIDES.into_iter().zip(sides) {
        let change = LookChange::Side(side);
        let all = (letters.of)(&change).is_some_and(|all| all.side == Some(side));
        let some = !all && (letters.some)(side);
        let on = state(if some { None } else { Some(all) });
        show(id, icon, words, change, Some(on));
    }
}

/// Why some of the look of the selected objects cannot be changed here.
fn diagram_note(st: &RosoomEditorState, looks: &[ObjectLook], s: &LocaleStrings) -> String {
    if st.summary.is_none() {
        return String::new();
    }
    if !st.can_edit() {
        return s.shape_note_view_only.clone();
    }
    let locked = looks.iter().filter(|(_, look)| look.locked).count();
    let own: &str = match looks {
        [] => "",
        [(_, look)] if look.locked => &s.shape_note_locked,
        [(None, _)] => &s.shape_note_connector,
        [(Some(DiagramNodeKind::TextBox), _)] => &s.shape_note_text_box,
        [_] => &s.shape_note_dashes,
        _ if locked == looks.len() => &s.shape_note_locked,
        _ if locked > 0 => &s.shape_note_some_locked,
        _ => "",
    };
    let is_open = |look: &ObjectLook| look.0.is_none() && !look.1.locked;
    if !looks.iter().any(is_open) {
        return own.to_owned();
    }
    let gap = if own.is_empty() { "" } else { "\n" };
    // A step in size is for the shapes among them, so its buttons do not say this.
    let has_step = |look: &ObjectLook| look.1.takes(look.0, &LookChange::SizeStep(true));
    let (rest, step) = if looks.iter().any(has_step) {
        ("\n", s.shape_note_size_step.as_str())
    } else {
        ("", "")
    };
    format!("{own}{gap}{}{rest}{step}", s.shape_note_all_words)
}

/// Show the look of the selected objects of a diagram in the controls, in the language of `s`.
pub(crate) fn sync_diagram(d: &Document, st: &RosoomEditorState, s: &LocaleStrings) {
    let by_id = |id: &str| d.get_element_by_id(id);
    if let Some(el) = by_id("shapeLook") {
        attr(&el, "aria-label", &s.shape_look);
    }
    let looks = st.looks();
    let can_edit = st.can_edit();
    let is_line = !looks.is_empty() && looks.iter().all(|(kind, _)| kind.is_none());
    for field in Field::DIAGRAM {
        let Some(el) = by_id(field.id()) else {
            continue;
        };
        let words = match field {
            Field::Size => &s.shape_size,
            Field::Font => &s.shape_font,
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
        let held = field.held(&looks);
        set_flag(&el, "disabled", !(can_edit && held.on) && !typing);
        if let Some(state) = by_id(&format!("{}State", field.id())) {
            let words = if held.mixed {
                s.shape_mixed.as_str()
            } else if held.none {
                s.shape_none.as_str()
            } else if held.auto {
                s.shape_color_auto.as_str()
            } else {
                ""
            };
            set_text(&state, words);
            set_flag(&el, "data-unset", !words.is_empty());
        }
        if !typing {
            if field.is_list() {
                let current = (!looks.is_empty()).then_some(held.value.as_str());
                diagram_fonts(d, &el, current, s);
            }
            set_value(&el, &held.value);
        }
    }
    // It can be made, and would change something.
    let does = |change: &LookChange| {
        can_edit
            && looks
                .iter()
                .any(|(kind, look)| look.takes(*kind, change) && look.with(change) != *look)
    };
    let words = [&s.shape_no_fill, &s.shape_no_outline];
    for ((id, change), words) in NONE.into_iter().zip(words) {
        show_button(d, id, icons::NONE, words, None, !does(&change));
    }
    let words = &s.shape_color_auto_button;
    let off = !does(&LookChange::AutoColor);
    show_button(d, AUTO_COLOR, icons::AUTO, words, None, off);
    let all_dashed = are_dashed(&looks);
    let dashed = if all_dashed { "true" } else { "false" };
    let off = !does(&LookChange::Dashed(!all_dashed));
    // Some of them are.
    let mixed = !all_dashed && does(&LookChange::Dashed(false));
    let dashed = if mixed { "mixed" } else { dashed };
    show_button(d, DASHED, icons::DASHED, &s.shape_dashed, Some(dashed), off);
    let left = LookChange::Side(TextSide::Left);
    let free = |look: &ObjectLook| look.1.takes(look.0, &LookChange::Bold(true));
    show_letters(
        d,
        s,
        &LetterButtons {
            of: &|change| letters_for(&looks, change).filter(|_| can_edit),
            some: &|side| {
                can_edit
                    && looks.iter().any(|(kind, look)| {
                        look.takes(*kind, &left)
                            && look.letters.is_some_and(|all| all.side == Some(side))
                    })
            },
            // What is locked, or cannot have letters, says so elsewhere.
            why: &|change| {
                if !can_edit || !looks.iter().any(free) {
                    return None;
                }
                Some(match change {
                    LookChange::SizeStep(_) if is_line => s.shape_size_step_line.as_str(),
                    LookChange::SizeStep(_) => s.shape_size_step_off.as_str(),
                    LookChange::Side(TextSide::Justify) => s.shape_justify_off.as_str(),
                    LookChange::Side(_) => s.shape_side_off.as_str(),
                    _ => return None,
                })
            },
        },
    );
    if let Some(note) = by_id("shapeFontNote") {
        let font = Field::Font.held(&looks).value;
        let here = [LATIN_SHOWN, ARABIC_SHOWN, MIXED, ""].contains(&font.as_str());
        let shown = if st.has_arabic_label() {
            ARABIC_SHOWN
        } else {
            LATIN_SHOWN
        };
        let words = s.shape_font_note.replace("{font}", &font);
        set_flag(&note, "hidden", here);
        let words = words.replace("{shown}", shown);
        set_text(&note, if here { "" } else { &words });
    }
    if let Some(note) = by_id("shapeLookNote") {
        let words = diagram_note(st, &looks, s);
        set_flag(&note, "hidden", words.is_empty());
        set_text(&note, &words);
    }
}

/// Show the look of the selected shape of a slide in the controls, in the language of `s`.
pub(crate) fn sync(d: &Document, st: &Shara2e7EditorState, s: &LocaleStrings) {
    let by_id = |id: &str| d.get_element_by_id(id);
    let look = st.selected_look();
    let shape = st.selected_shape_summary();
    let is_line = st.selected_is_line();
    let connector = look.is_some_and(|look| look.connector);
    let can_edit = st.can_edit_slide_text();
    if let Some(el) = by_id("shapeLook") {
        attr(&el, "aria-label", &s.shape_look);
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
            Field::Outline if connector => &s.shape_line,
            Field::Outline => &s.shape_outline,
            Field::LineWidth => &s.shape_line_width,
        };
        let look = look.filter(|look| field.is_part_of(look));
        name_field(d, &el, field, words);
        if !can_edit {
            // The document is away, as when its worker starts again. The value was for a
            // shape of before, and there may be another one in its place.
            put_back(&el, None);
        }
        // A value that is being typed is left alone, also when an object without a look is
        // selected: its shape gets it when it is done.
        let typing = el.has_attribute(BEGUN);
        let off = look.is_none_or(|look| !field.is_for_shape(look, is_line));
        set_flag(&el, "disabled", off && !typing);
        if field.is_list() && !typing {
            slide_fonts(d, &el, field == Field::ArabicFont, look, s);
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
                _ => "",
            };
            set_text(&state, words);
            // The colour a list of colours starts from is not one the shape has.
            set_flag(&el, "data-unset", !words.is_empty());
        }
        if !typing {
            let value = look.map(|look| field.value(look));
            set_value(&el, &value.unwrap_or_default());
        }
    }
    let no_outline = look.is_none_or(|look| look.outline.is_none());
    if let Some(note) = by_id("shapeLookNote") {
        set_flag(&note, "hidden", !connector);
        set_text(
            &note,
            if connector {
                &s.slide_note_connector
            } else {
                ""
            },
        );
    }
    let look = look.filter(|_| !connector);
    show_letters(
        d,
        s,
        &LetterButtons {
            of: &|_| look.map(Letters::from),
            some: &|_| false,
            why: &|_| None,
        },
    );
    let no_fill =
        look.is_none_or(|look| look.fill.is_none() && look.fill_kind.is_none()) || is_line;
    show_button(d, NONE[0].0, icons::NONE, &s.shape_no_fill, None, no_fill);
    show_button(
        d,
        NONE[1].0,
        icons::NONE,
        if connector {
            &s.shape_no_line
        } else {
            &s.shape_no_outline
        },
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
