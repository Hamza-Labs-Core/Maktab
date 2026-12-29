//! What the buttons, lists and fields for the look of an object hold, and what they mean, on
//! a slide and in a diagram.

use maktab_protocol::web::look::{
    DiagramLook, Letters, Look, LookChange, Rgb, LINE_WIDTHS, MAX_DIAGRAM_TEXT, NEW_OUTLINE,
    TEXT_SIZES,
};
use maktab_protocol::web::scene::DiagramNodeKind;

/// The value of a list or field when not all of the text has the same.
pub const MIXED: &str = "-";
/// What a list of colours starts from when there is no one colour. A browser tells nothing
/// when a person chooses the colour that is there already, so these are not white and black,
/// but a shade nobody looks for.
const NO_FILL: Rgb = [254; 3];
const NO_COLOR: Rgb = [1; 3];
/// The font this page draws Latin letters with, whatever font the file names.
pub const LATIN_SHOWN: &str = "Carlito";
/// The font this page draws Arabic letters with.
pub const ARABIC_SHOWN: &str = "Noto Naskh Arabic";
/// Well-known fonts a deck can name. The program that opens the file needs to have them.
const LATIN_SAVED: [&str; 8] = [
    "Arial",
    "Calibri",
    "Cambria",
    "Courier New",
    "Georgia",
    "Tahoma",
    "Times New Roman",
    "Verdana",
];
const ARABIC_SAVED: [&str; 8] = [
    "Amiri",
    "Arabic Typesetting",
    "Arial",
    "Sakkal Majalla",
    "Simplified Arabic",
    "Tahoma",
    "Times New Roman",
    "Traditional Arabic",
];

/// How an object of a diagram looks, with the kind of a node.
pub type ObjectLook = (Option<DiagramNodeKind>, DiagramLook);

/// What a control holds for the objects of a diagram that are selected.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Held {
    pub value: String,
    /// They have no such colour.
    pub none: bool,
    /// Their text has no colour of its own.
    pub auto: bool,
    /// Not all of them have the same.
    pub mixed: bool,
    /// The control can change them, or one of them.
    pub on: bool,
}

/// A control that holds a value.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Field {
    Size,
    Font,
    ArabicFont,
    Color,
    Fill,
    Outline,
    LineWidth,
}

impl Field {
    /// The controls for a shape on a slide.
    pub const SLIDE: [Self; 7] = [
        Self::Size,
        Self::Font,
        Self::ArabicFont,
        Self::Color,
        Self::Fill,
        Self::Outline,
        Self::LineWidth,
    ];
    /// The controls for a shape or a connector of a diagram.
    pub const DIAGRAM: [Self; 6] = [
        Self::Size,
        Self::Font,
        Self::Color,
        Self::Fill,
        Self::Outline,
        Self::LineWidth,
    ];

    /// The control is a list of names.
    pub fn is_list(self) -> bool {
        matches!(self, Self::Font | Self::ArabicFont)
    }

    /// The control on the page.
    pub fn id(self) -> &'static str {
        match self {
            Self::Size => "shapeSize",
            Self::Font => "shapeFont",
            Self::ArabicFont => "shapeArabicFont",
            Self::Color => "shapeTextColor",
            Self::Fill => "shapeFill",
            Self::Outline => "shapeOutline",
            Self::LineWidth => "shapeLineWidth",
        }
    }

    /// The size or the font of `letters`. A size with a plus: some of the text is larger.
    fn of_letters(self, letters: &Letters) -> String {
        if self == Self::Size {
            let more = if letters.sizes { "+" } else { "" };
            return format!("{}{more}", decimal(letters.size, 1));
        }
        let font = letters.font.as_ref().map_or(MIXED, |name| name.as_str());
        font.to_owned()
    }

    /// What the control holds for `look`.
    pub fn value(self, look: &Look) -> String {
        match self {
            Self::Size | Self::Font => self.of_letters(&look.into()),
            Self::ArabicFont => look.arabic_font.clone().unwrap_or_else(|| MIXED.to_owned()),
            Self::Color => hex(look.color.unwrap_or(NO_COLOR)),
            Self::Fill => hex(look.fill.unwrap_or(NO_FILL)),
            Self::Outline => hex(look.outline.unwrap_or(NEW_OUTLINE)),
            Self::LineWidth if look.outline.is_none() => String::new(),
            Self::LineWidth => decimal(look.outline_width, 2),
        }
    }

    /// The control is for something that an object on a slide with this `look` has. A
    /// connector has only a line.
    pub fn is_part_of(self, look: &Look) -> bool {
        !look.connector || matches!(self, Self::Outline | Self::LineWidth)
    }

    /// The control can change an object on a slide that looks like `look`.
    pub fn is_for_shape(self, look: &Look, is_line: bool) -> bool {
        self.is_part_of(look)
            && match self {
                Self::Fill => !is_line,
                Self::LineWidth => look.outline.is_some(),
                _ => true,
            }
    }

    /// What the control holds for `look`, the look of an object in a diagram.
    pub fn diagram_value(self, look: &DiagramLook) -> String {
        match self {
            Self::Color if look.colors => hex(NO_COLOR),
            // Nearly the one it is shown in: a list of colours tells only of another one than
            // it had, and this one can be chosen too.
            Self::Color if look.auto_color => hex(look.color.map(|part| part ^ 1)),
            Self::Color => hex(look.color),
            Self::Fill => hex(look.fill.unwrap_or(NO_FILL)),
            Self::Outline => hex(look.outline.unwrap_or(NEW_OUTLINE)),
            Self::LineWidth => decimal(look.width, 2),
            Self::Size | Self::Font => look
                .letters
                .map(|letters| self.of_letters(&letters))
                .unwrap_or_default(),
            Self::ArabicFont => String::new(),
        }
    }

    fn is_none(self, look: &DiagramLook) -> bool {
        match self {
            Self::Fill => look.fill.is_none(),
            Self::Outline => look.outline.is_none(),
            _ => false,
        }
    }

    /// What the control holds for all of `looks` that it can change. When it can change
    /// none of them, it shows them as they are.
    pub fn held(self, looks: &[ObjectLook]) -> Held {
        let own = |(kind, look): &&ObjectLook| self.is_for(*kind, look);
        let on = looks.iter().any(|look| own(&look));
        let mut own = looks
            .iter()
            .filter(|look| !on || own(look))
            .map(|(_, look)| look);
        let Some(first) = own.next() else {
            return Held::default();
        };
        if matches!(self, Self::Size | Self::Font) {
            let all = own.chain([first]).filter_map(|look| look.letters);
            let all = all.reduce(Letters::and);
            return Held {
                value: all.map(|all| self.of_letters(&all)).unwrap_or_default(),
                none: false,
                auto: false,
                mixed: all.is_some_and(|all| match self {
                    Self::Size => all.sizes,
                    _ => all.font.is_none(),
                }),
                on,
            };
        }
        let same = |look: &DiagramLook| match self {
            // Without a colour of its own, text is shown in the one that fits its place.
            Self::Color if look.auto_color || first.auto_color => {
                look.auto_color == first.auto_color
            }
            Self::Color => look.color == first.color && !look.colors,
            Self::Fill => look.fill == first.fill,
            Self::Outline => look.outline == first.outline,
            _ => look.width == first.width,
        };
        let mut mixed = self == Self::Color && first.colors;
        let mut width = first.width;
        for look in own {
            mixed |= !same(look);
            width = width.min(look.width);
        }
        Held {
            value: match self {
                _ if !mixed => self.diagram_value(first),
                Self::LineWidth => format!("{}+", decimal(width, 2)),
                _ => hex(NO_COLOR),
            },
            none: !mixed && self.is_none(first),
            auto: !mixed && self == Self::Color && first.auto_color,
            mixed,
            on,
        }
    }

    /// The control can change `look`: that of a node of `kind`, or without one of a
    /// connector.
    pub fn is_for(self, kind: Option<DiagramNodeKind>, look: &DiagramLook) -> bool {
        let change = match self {
            Self::Color => LookChange::Color(NO_COLOR),
            Self::Fill => LookChange::Fill(Some(NO_FILL)),
            Self::Outline => LookChange::Outline(Some(NEW_OUTLINE)),
            Self::LineWidth => LookChange::LineWidth(*LINE_WIDTHS.start()),
            Self::Size => LookChange::Size(*TEXT_SIZES.start()),
            Self::Font => LookChange::Font(LATIN_SHOWN.to_owned()),
            Self::ArabicFont => return false,
        };
        look.takes(kind, &change)
    }

    /// The smallest and the largest number for this control on a slide or in a diagram, for
    /// the words that say so.
    pub fn limits(self, in_diagram: bool) -> Option<(String, String)> {
        let (range, places) = match self {
            Self::Size if in_diagram => (*TEXT_SIZES.start()..=MAX_DIAGRAM_TEXT, 1),
            Self::Size => (TEXT_SIZES, 1),
            Self::LineWidth => (LINE_WIDTHS, 2),
            _ => return None,
        };
        Some((
            decimal(*range.start(), places),
            decimal(*range.end(), places),
        ))
    }

    /// The change a person means by `value` in this control. `None`: it means nothing.
    pub fn change(self, value: &str) -> Option<LookChange> {
        let change = match self {
            Self::Size => LookChange::Size(parse_decimal(value, 1)?),
            Self::Font if value != MIXED => LookChange::Font(value.to_owned()),
            Self::ArabicFont if value != MIXED => LookChange::ArabicFont(value.to_owned()),
            Self::Font | Self::ArabicFont => return None,
            Self::Color => LookChange::Color(parse_hex(value)?),
            Self::Fill => LookChange::Fill(Some(parse_hex(value)?)),
            Self::Outline => LookChange::Outline(Some(parse_hex(value)?)),
            Self::LineWidth => LookChange::LineWidth(parse_decimal(value, 2)?),
        };
        change.is_valid().then_some(change)
    }
}

/// The font of a list this page draws, and the ones it only saves: the well-known ones, and
/// `current` when the list would not have it.
pub fn fonts(arabic: bool, current: Option<&str>) -> (&'static str, Vec<&str>) {
    let (shown, saved) = if arabic {
        (ARABIC_SHOWN, ARABIC_SAVED)
    } else {
        (LATIN_SHOWN, LATIN_SAVED)
    };
    let mut saved = saved.to_vec();
    let current = current.filter(|name| !name.is_empty() && *name != shown);
    if let Some(name) = current.filter(|name| !saved.contains(name)) {
        saved.push(name);
    }
    (shown, saved)
}

/// `text` has Arabic letters.
pub fn is_arabic(text: &str) -> bool {
    text.chars()
        .any(|c| matches!(c, '\u{0600}'..='\u{06FF}' | '\u{0750}'..='\u{077F}'))
}

/// Ctrl with `key` is for a style of letters.
pub fn is_letter_style(key: &str) -> bool {
    ["b", "i", "u"]
        .iter()
        .any(|own| key.eq_ignore_ascii_case(own))
}

/// How the letters of those of `looks` look together that `change` can be made to.
pub fn letters_for(looks: &[ObjectLook], change: &LookChange) -> Option<Letters> {
    let own = looks
        .iter()
        .filter(|(kind, look)| look.takes(*kind, change));
    own.filter_map(|(_, look)| look.letters)
        .reduce(Letters::and)
}

/// What Ctrl with `key` does to letters: on, unless all of them have it.
pub fn letter_style(look: &Letters, key: &str) -> Option<LookChange> {
    let on = |now: Option<bool>| now != Some(true);
    Some(match key.to_ascii_lowercase().as_str() {
        "b" => LookChange::Bold(on(look.bold)),
        "i" => LookChange::Italic(on(look.italic)),
        "u" => LookChange::Underline(on(look.underline)),
        _ => return None,
    })
}

/// `value` with `places` digits behind the point, without zeros at the end.
fn decimal(value: u32, places: u32) -> String {
    let unit = 10_u32.pow(places);
    let mut text = (value / unit).to_string();
    let rest = value % unit;
    if rest > 0 {
        let digits = format!("{rest:0width$}", width = places as usize);
        text.push('.');
        text.push_str(digits.trim_end_matches('0'));
    }
    text
}

/// A number as typed, in units of `places` digits behind the point. Arabic digits and both
/// kinds of comma are fine.
fn parse_decimal(text: &str, places: usize) -> Option<u32> {
    let plain: String = text
        .trim()
        .chars()
        .map(|c| match c {
            '٠'..='٩' => char::from(b'0' + (c as u32 - '٠' as u32) as u8),
            '۰'..='۹' => char::from(b'0' + (c as u32 - '۰' as u32) as u8),
            ',' | '٫' | '،' => '.',
            c => c,
        })
        .collect();
    let (whole, rest) = plain.split_once('.').unwrap_or((&plain, ""));
    let digits = |text: &str| text.bytes().all(|b| b.is_ascii_digit());
    if whole.len() + rest.len() == 0 || !digits(whole) || !digits(rest) || whole.len() > 5 {
        return None;
    }
    // One digit more than there is room for, to round by.
    let mut rest: String = rest.chars().take(places + 1).collect();
    while rest.len() <= places {
        rest.push('0');
    }
    let all: u32 = format!("0{whole}{rest}").parse().ok()?;
    Some((all + 5) / 10)
}

fn hex([r, g, b]: Rgb) -> String {
    format!("#{r:02x}{g:02x}{b:02x}")
}

fn parse_hex(text: &str) -> Option<Rgb> {
    let digits = text.strip_prefix('#').filter(|digits| digits.len() == 6)?;
    let [_, r, g, b] = u32::from_str_radix(digits, 16).ok()?.to_be_bytes();
    Some([r, g, b])
}

#[cfg(test)]
mod tests {
    use super::*;
    use maktab_protocol::web::scene::TextSide;

    fn look() -> Look {
        Look {
            font: Some(String::new()),
            arabic_font: Some("Amiri".into()),
            size: 185,
            sizes: false,
            bold: Some(false),
            italic: None,
            underline: Some(true),
            color: Some([1, 2, 255]),
            side: None,
            fill: None,
            fill_kind: None,
            outline: Some([16, 0, 0]),
            outline_width: 113,
            connector: false,
        }
    }

    #[test]
    fn a_field_holds_the_look_and_gives_the_same_look_back() {
        let look = look();
        let values = Field::SLIDE.map(|field| field.value(&look));
        assert_eq!(
            values,
            ["18.5", "", "Amiri", "#0102ff", "#fefefe", "#100000", "1.13"]
        );
        for (field, value) in Field::SLIDE.into_iter().zip(&values) {
            match field.change(value).expect("a value of its own") {
                LookChange::Fill(start) => assert_eq!(start, Some(NO_FILL)),
                change => assert_eq!(look.with(&change), look, "{field:?}"),
            }
        }
        // A shape without an outline has no width of one, and a connector has only a line.
        let on = |look: &Look| Field::SLIDE.map(|field| field.is_for_shape(look, false));
        assert_eq!(on(&look), [true; 7]);
        let bare = look.with(&LookChange::Outline(None));
        assert_eq!(Field::LineWidth.value(&bare), "");
        assert_eq!(on(&bare), [true, true, true, true, true, true, false]);
        let line = Look::of_connector(Some(([16, 0, 0], 113)));
        assert_eq!(on(&line), [false, false, false, false, false, true, true]);
        assert_eq!(Field::Outline.value(&line), "#100000");
        assert_eq!(Field::LineWidth.value(&line), "1.13");
        assert!(!Field::Fill.is_for_shape(&look, true));
        let mixed = Look {
            sizes: true,
            font: None,
            color: None,
            ..look
        };
        assert_eq!(Field::Size.value(&mixed), "18.5+");
        assert_eq!(Field::Font.value(&mixed), MIXED);
        // Black can be chosen: it is not there already.
        assert_ne!(Field::Color.value(&mixed), "#000000");
        for field in [Field::Size, Field::Font] {
            assert_eq!(field.change(&field.value(&mixed)), None, "{field:?}");
        }
    }

    #[test]
    fn a_number_is_read_as_people_type_it() {
        let size = |text| match Field::Size.change(text) {
            Some(LookChange::Size(size)) => Some(size),
            _ => None,
        };
        for (text, wanted) in [
            ("18", Some(180)),
            (" 18.5 ", Some(185)),
            ("18,5", Some(185)),
            ("١٨٫٥", Some(185)),
            ("۲۴", Some(240)),
            ("18.55", Some(186)),
            ("4", Some(40)),
            ("400", Some(4_000)),
            ("3.9", None),
            ("400.1", None),
            ("", None),
            (".", None),
            ("-8", None),
            ("1e2", None),
            ("12pt", None),
            ("99999999999", None),
        ] {
            assert_eq!(size(text), wanted, "{text:?}");
        }
        assert_eq!(Field::Color.change("#12345"), None);
        let limits = |field: Field| field.limits(false).expect("a number");
        assert_eq!(limits(Field::Size), ("4".into(), "400".into()));
        assert_eq!(Field::Size.limits(true), Some(("4".into(), "256".into())));
        assert_eq!(limits(Field::LineWidth), ("0.1".into(), "64".into()));
        assert_eq!(Field::Font.limits(false), None);
        for (text, wanted) in [
            ("0.75", Some(75)),
            ("٢٫٢٥", Some(225)),
            ("64", Some(6_400)),
            ("64.01", None),
            ("0", None),
        ] {
            let change = wanted.map(LookChange::LineWidth);
            assert_eq!(Field::LineWidth.change(text), change, "{text:?}");
        }
    }

    #[test]
    fn a_field_is_only_for_what_the_object_of_a_diagram_has() {
        use DiagramNodeKind::{Ellipse, TextBox};
        let look = DiagramLook {
            color: [1, 2, 3],
            fill: Some([4, 5, 6]),
            outline: Some([7, 8, 9]),
            width: 150,
            letters: Some((&self::look()).into()),
            ..DiagramLook::default()
        };
        let named = look.with(&LookChange::Font("Georgia".into()));
        let values = Field::DIAGRAM.map(|field| field.diagram_value(&named));
        assert_eq!(
            values,
            ["18.5", "Georgia", "#010203", "#040506", "#070809", "1.5"]
        );
        for (field, value) in Field::DIAGRAM.into_iter().zip(&values) {
            let change = field.change(value).expect("a value of its own");
            assert_eq!(named.with(&change), named, "{field:?}");
        }
        // Text without a colour of its own is not black, so black is a change.
        let auto = DiagramLook {
            color: [0; 3],
            auto_color: true,
            ..look
        };
        assert_eq!(Field::Color.diagram_value(&auto), "#010101");
        let on_dark = DiagramLook {
            color: [255; 3],
            ..auto
        };
        assert_eq!(Field::Color.diagram_value(&on_dark), "#fefefe");
        let mixed = DiagramLook {
            colors: true,
            ..look
        };
        assert_eq!(Field::Color.diagram_value(&mixed), hex(NO_COLOR));
        assert_eq!(
            mixed.with(&LookChange::AutoColor),
            DiagramLook {
                color: [255; 3],
                auto_color: true,
                ..look
            }
        );
        let black = auto.with(&LookChange::Color([0; 3]));
        assert_ne!(black, auto);
        assert_eq!(Field::Color.diagram_value(&black), "#000000");
        let fields = |kind, look| Field::DIAGRAM.map(|field| field.is_for(kind, look));
        assert_eq!(fields(Some(Ellipse), &look), [true; 6]);
        assert_eq!(
            fields(Some(TextBox), &look),
            [true, true, true, false, false, false]
        );
        assert_eq!(fields(None, &look), [true, true, false, false, true, true]);
        let bare = look.with(&LookChange::Outline(None));
        assert_eq!(
            fields(Some(Ellipse), &bare),
            [true, true, true, true, true, false]
        );
        let locked = DiagramLook {
            locked: true,
            ..look
        };
        assert_eq!(fields(Some(Ellipse), &locked), [false; 6]);
        // A group without a label has no letters.
        let silent = DiagramLook {
            letters: None,
            ..look
        };
        assert_eq!(fields(Some(Ellipse), &silent)[..3], [false; 3]);
        assert_eq!(fields(Some(Ellipse), &silent)[3..], [true; 3]);
        assert!(!Field::ArabicFont.is_for(Some(Ellipse), &look));
    }

    #[test]
    fn a_field_tells_of_several_objects_what_they_share() {
        use DiagramNodeKind::{Rectangle, TextBox};
        let node = DiagramLook {
            color: [1, 2, 3],
            fill: Some([4, 5, 6]),
            outline: Some([7, 8, 9]),
            width: 150,
            letters: Some((&look()).into()),
            ..DiagramLook::default()
        };
        let held = |looks: &[ObjectLook]| Field::DIAGRAM.map(|field| field.held(looks));
        let values = |looks: &[ObjectLook]| held(looks).map(|held| held.value);
        let one = (Some(Rectangle), node);
        assert_eq!(held(&[one, one]), held(&[one]));
        assert!(held(&[one]).iter().all(|held| held.on && !held.mixed));
        assert_eq!(held(&[]), Field::DIAGRAM.map(|_| Held::default()));

        let mut other = node;
        for change in [
            LookChange::Size(120),
            LookChange::Font("Georgia".into()),
            LookChange::Color([9; 3]),
            LookChange::Fill(None),
            LookChange::Outline(Some([1; 3])),
            LookChange::LineWidth(75),
        ] {
            other = other.with(&change);
        }
        let both = held(&[one, (Some(Rectangle), other)]);
        assert!(both.iter().all(|held| held.on && held.mixed && !held.none));
        let dark = "#010101".to_owned();
        assert_eq!(
            both.map(|held| held.value),
            [
                "12+".into(),
                MIXED.into(),
                dark.clone(),
                dark.clone(),
                dark,
                "0.75+".into()
            ]
        );

        // Text without a colour of its own is shown in black on a light shape and in white on a
        // dark one. That is one choice, and not the same as black.
        let colored = |color, auto_color, colors| {
            let look = DiagramLook {
                color,
                auto_color,
                colors,
                ..node
            };
            (Some(Rectangle), look)
        };
        let auto = colored([0; 3], true, false);
        let on_dark = colored([255; 3], true, false);
        let black = colored([0; 3], false, false);
        let partly = colored([0; 3], false, true);
        for (looks, is_auto, is_mixed, value) in [
            (vec![auto, on_dark], true, false, "#010101"),
            (vec![black, black], false, false, "#000000"),
            (vec![auto, black], false, true, "#010101"),
            (vec![black, auto], false, true, "#010101"),
            (vec![partly, partly], false, true, "#010101"),
            (vec![black, partly], false, true, "#010101"),
            (vec![partly], false, true, "#010101"),
        ] {
            let held = Field::Color.held(&looks);
            assert_eq!((held.auto, held.mixed), (is_auto, is_mixed), "{looks:?}");
            assert_eq!(held.value, value, "{looks:?}");
            assert!(held.on && !held.none, "{looks:?}");
        }
        assert!(!Field::Fill.held(&[auto]).auto);

        // Only what a control can change counts. It shows what it cannot change as it is.
        let text = (Some(TextBox), other);
        let locked = DiagramLook {
            locked: true,
            ..other
        };
        let same = values(&[one]);
        assert_eq!(values(&[one, text])[3..], same[3..]);
        assert_eq!(values(&[(None, locked), one]), same);
        let alone = Field::Fill.held(&[(Some(Rectangle), locked)]);
        assert!(alone.none && !alone.on);

        // The letters of those that can have the change.
        let bold = LookChange::Bold(true);
        let bold_one = (Some(Rectangle), node.with(&bold));
        let shared = |looks: &[ObjectLook]| letters_for(looks, &bold).map(|all| all.bold);
        assert_eq!(shared(&[one, bold_one]), Some(None));
        assert_eq!(shared(&[bold_one, bold_one]), Some(Some(true)));
        assert_eq!(shared(&[(None, locked)]), None);
        let left = LookChange::Side(TextSide::Left);
        let aligned = (Some(Rectangle), {
            let mut look = node;
            look.letters = look.letters.map(|all| Letters {
                side: Some(TextSide::Left),
                ..all
            });
            look
        });
        // `look()` has no side: it stands for the label of a connector.
        let all = letters_for(&[aligned, one], &left).expect("one has a side");
        assert_eq!(all.side, Some(TextSide::Left));
    }

    #[test]
    fn the_font_this_page_draws_comes_first_and_the_font_of_the_file_is_there() {
        for (arabic, shown) in [(false, LATIN_SHOWN), (true, ARABIC_SHOWN)] {
            let (first, saved) = fonts(arabic, Some("Font of my own"));
            assert_eq!(first, shown);
            assert_eq!(saved.last(), Some(&"Font of my own"));
            assert!(!saved.contains(&shown));
            for current in [None, Some(""), Some(shown), Some("Arial")] {
                assert_eq!(fonts(arabic, current).1.len(), saved.len() - 1);
            }
        }
    }

    #[test]
    fn a_letter_style_goes_on_unless_all_of_the_text_has_it() {
        let look = Letters::from(&look());
        assert_eq!(letter_style(&look, "b"), Some(LookChange::Bold(true)));
        assert_eq!(letter_style(&look, "I"), Some(LookChange::Italic(true)));
        assert_eq!(letter_style(&look, "u"), Some(LookChange::Underline(false)));
        assert_eq!(letter_style(&look, "e"), None);
        for key in ["b", "I", "u", "e", "z", ""] {
            assert_eq!(is_letter_style(key), letter_style(&look, key).is_some());
        }
    }
}
