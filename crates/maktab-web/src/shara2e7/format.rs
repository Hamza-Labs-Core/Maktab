//! What the buttons, lists and fields for the look of a shape hold, and what they mean.

use maktab_protocol::web::look::{Look, LookChange, Rgb, NEW_OUTLINE, OUTLINE_WIDTHS, TEXT_SIZES};

/// The value of a list or field when not all of the text has the same.
pub const MIXED: &str = "-";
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
/// The sizes the two buttons step through, in points. Above them they step by 10.
const SIZES: [u32; 20] = [
    4, 6, 8, 9, 10, 11, 12, 14, 16, 18, 20, 24, 28, 32, 36, 40, 48, 60, 72, 96,
];

/// A control that holds a value.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Field {
    Size,
    Font,
    ArabicFont,
    Color,
    Fill,
    Outline,
    OutlineWidth,
}

impl Field {
    pub const ALL: [Self; 7] = [
        Self::Size,
        Self::Font,
        Self::ArabicFont,
        Self::Color,
        Self::Fill,
        Self::Outline,
        Self::OutlineWidth,
    ];

    /// The control on the page.
    pub fn id(self) -> &'static str {
        match self {
            Self::Size => "shapeSize",
            Self::Font => "shapeFont",
            Self::ArabicFont => "shapeArabicFont",
            Self::Color => "shapeTextColor",
            Self::Fill => "shapeFill",
            Self::Outline => "shapeOutline",
            Self::OutlineWidth => "shapeOutlineWidth",
        }
    }

    /// What the control holds for `look`. A size with a plus: some of the text is larger.
    pub fn value(self, look: &Look) -> String {
        let font = |name: &Option<String>| name.clone().unwrap_or_else(|| MIXED.to_owned());
        match self {
            Self::Size if look.sizes => format!("{}+", decimal(look.size, 1)),
            Self::Size => decimal(look.size, 1),
            Self::Font => font(&look.font),
            Self::ArabicFont => font(&look.arabic_font),
            Self::Color => hex(look.color.unwrap_or_default()),
            Self::Fill => hex(look.fill.unwrap_or([255; 3])),
            Self::Outline => hex(look.outline.unwrap_or(NEW_OUTLINE)),
            Self::OutlineWidth if look.outline.is_none() => String::new(),
            Self::OutlineWidth => decimal(look.outline_width, 2),
        }
    }

    /// The change a person means by `value` in this control. `None`: it means nothing.
    pub fn change(self, value: &str) -> Option<LookChange> {
        let change = match self {
            Self::Size => LookChange::Size(parse_decimal(value, 1)?),
            Self::OutlineWidth => LookChange::OutlineWidth(parse_decimal(value, 2)?),
            Self::Font if value != MIXED => LookChange::Font(value.to_owned()),
            Self::ArabicFont if value != MIXED => LookChange::ArabicFont(value.to_owned()),
            Self::Font | Self::ArabicFont => return None,
            Self::Color => LookChange::Color(parse_hex(value)?),
            Self::Fill => LookChange::Fill(Some(parse_hex(value)?)),
            Self::Outline => LookChange::Outline(Some(parse_hex(value)?)),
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

/// The next size up or down from the smallest of the text.
pub fn next_size(look: &Look, larger: bool) -> LookChange {
    let steps = || SIZES.iter().map(|size| size * 10);
    let top = 960;
    let size = look.size;
    let next = if larger {
        steps()
            .find(|step| *step > size)
            .unwrap_or((size / 100 + 1) * 100)
    } else if size > top + 100 {
        (size - 1) / 100 * 100
    } else {
        steps().rev().find(|step| *step < size).unwrap_or(size)
    };
    LookChange::Size(next.clamp(*TEXT_SIZES.start(), *TEXT_SIZES.end()))
}

/// What Ctrl with `key` does to the letters of a shape: on, unless all of them have it.
pub fn letter_style(look: &Look, key: &str) -> Option<LookChange> {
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

/// The largest and the smallest value a number field takes, for the words that say so.
pub fn limits(field: Field) -> (String, String) {
    match field {
        Field::OutlineWidth => (
            decimal(*OUTLINE_WIDTHS.start(), 2),
            decimal(*OUTLINE_WIDTHS.end(), 2),
        ),
        _ => (
            decimal(*TEXT_SIZES.start(), 1),
            decimal(*TEXT_SIZES.end(), 1),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
            outline: Some([16, 0, 0]),
            outline_width: 113,
        }
    }

    #[test]
    fn a_field_holds_the_look_and_gives_the_same_look_back() {
        let look = look();
        let values = Field::ALL.map(|field| field.value(&look));
        assert_eq!(
            values,
            ["18.5", "", "Amiri", "#0102ff", "#ffffff", "#100000", "1.13"]
        );
        for (field, value) in Field::ALL.into_iter().zip(&values) {
            match field.change(value) {
                Some(LookChange::Fill(Some(white))) => assert_eq!(white, [255; 3]),
                Some(change) => assert_eq!(look.with(&change), look, "{field:?}"),
                // The font of the theme is what is there without a choice.
                None => assert_eq!(field, Field::Font),
            }
        }
        let mixed = Look {
            sizes: true,
            font: None,
            outline: None,
            ..look
        };
        assert_eq!(Field::Size.value(&mixed), "18.5+");
        assert_eq!(Field::Font.value(&mixed), MIXED);
        assert_eq!(Field::OutlineWidth.value(&mixed), "");
        for field in [Field::Size, Field::Font, Field::OutlineWidth] {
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
        let width = Field::OutlineWidth;
        assert_eq!(width.change("0.25"), Some(LookChange::OutlineWidth(25)));
        assert_eq!(width.change("0"), None);
        assert_eq!(Field::Color.change("#12345"), None);
        assert_eq!(limits(width), ("0.01".into(), "100".into()));
        assert_eq!(limits(Field::Size), ("4".into(), "400".into()));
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
    fn the_buttons_step_through_the_sizes_and_stop_at_both_ends() {
        let step = |size, larger| match next_size(&Look { size, ..look() }, larger) {
            LookChange::Size(size) => size,
            _ => unreachable!(),
        };
        let mut size = 40;
        let mut up = vec![size];
        while step(size, true) != size {
            size = step(size, true);
            up.push(size);
        }
        assert_eq!(size, 4_000);
        while step(size, false) != size {
            assert_eq!(up.pop(), Some(size));
            size = step(size, false);
        }
        assert_eq!((size, up), (40, vec![40]));
        assert_eq!((step(185, true), step(185, false)), (200, 180));
    }

    #[test]
    fn a_letter_style_goes_on_unless_all_of_the_text_has_it() {
        let look = look();
        assert_eq!(letter_style(&look, "b"), Some(LookChange::Bold(true)));
        assert_eq!(letter_style(&look, "I"), Some(LookChange::Italic(true)));
        assert_eq!(letter_style(&look, "u"), Some(LookChange::Underline(false)));
        assert_eq!(letter_style(&look, "e"), None);
    }
}
