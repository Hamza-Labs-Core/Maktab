//! How the objects of a slide are called in its list, and the words for the size and the
//! place of one.

use maktab_protocol::web::scene::{SceneRect, SlideShapeSummary};

/// `value` with one digit behind the point at most, and none that is zero.
fn short(value: f32) -> String {
    let text = format!("{value:.1}");
    let text = text.strip_suffix(".0").unwrap_or(&text);
    if text == "-0" { "0" } else { text }.to_owned()
}

/// `text` keeps its order from left to right, also between Arabic words.
fn ltr(text: &str) -> String {
    format!("\u{2066}{text}\u{2069}")
}

fn size(bounds: SceneRect) -> String {
    ltr(&format!("{} × {}", short(bounds.w()), short(bounds.h())))
}

/// The names of `shapes` in the list: their text, or what they are. When two would be the
/// same, what they are comes with the size.
pub fn list_names(shapes: &[SlideShapeSummary], arabic: bool) -> Vec<String> {
    let own = |shape: &SlideShapeSummary| match &shape.name {
        Some(name) if arabic => name.ar.clone(),
        Some(name) => name.en.clone(),
        None => shape.text.clone(),
    };
    let names: Vec<String> = shapes.iter().map(own).collect();
    shapes
        .iter()
        .zip(&names)
        .map(|(shape, name)| {
            let same = names.iter().filter(|other| *other == name).count();
            if shape.name.is_some() && same > 1 {
                format!("{name} {}", size(shape.bounds))
            } else {
                name.clone()
            }
        })
        .collect()
}

/// The words for the parts of [`size_and_place`].
#[derive(Clone, Copy)]
pub struct PlaceWords<'a> {
    pub width: &'a str,
    pub height: &'a str,
    pub angle: &'a str,
}

/// The size, the place and the angle of `shape`, each with its name. A name and its value stay
/// together, whatever the direction of the page and wherever the line breaks.
pub fn size_and_place(shape: &SlideShapeSummary, words: PlaceWords<'_>) -> String {
    let r = shape.bounds;
    let value = |name: &str, value: &str| format!("\u{2068}{name}\u{a0}{}\u{2069}", ltr(value));
    let angle = format!("{}°", short(shape.angle.degrees()));
    format!(
        "{} · {}\n{} · {}\n{}",
        value(words.width, &short(r.w())),
        value(words.height, &short(r.h())),
        value("X", &short(r.x())),
        value("Y", &short(r.y())),
        value(words.angle, &angle),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use maktab_protocol::web::scene::{ObjectName, SceneAngle};

    fn shape(text: &str, name: Option<(&str, &str)>, bounds: [f32; 4]) -> SlideShapeSummary {
        let [x, y, w, h] = bounds;
        SlideShapeSummary {
            id: 1,
            bounds: SceneRect::new(x, y, w, h).unwrap(),
            angle: SceneAngle::new(0.0).unwrap(),
            text: text.into(),
            rtl: false,
            editable: true,
            line: None,
            look: None,
            name: name.map(|(en, ar)| ObjectName {
                en: en.into(),
                ar: ar.into(),
            }),
        }
    }

    #[test]
    fn a_number_has_one_digit_behind_the_point_at_most() {
        for (value, wanted) in [
            (866.6667, "866.7"),
            (41.8, "41.8"),
            (13.333_333, "13.3"),
            (720.0, "720"),
            (99.96, "100"),
            (0.0, "0"),
            (-0.04, "0"),
            (-12.5, "-12.5"),
        ] {
            assert_eq!(short(value), wanted);
        }
    }

    #[test]
    fn a_shape_without_text_is_called_what_it_is() {
        let rect = Some(("Rectangle", "مستطيل"));
        let shapes = [
            shape("Plan", None, [0.0, 0.0, 100.0, 50.0]),
            shape("", rect, [70.666_664, 50.666_668, 866.6667, 41.8]),
            shape("", Some(("Ellipse", "شكل بيضاوي")), [0.0, 0.0, 9.0, 9.0]),
        ];
        assert_eq!(list_names(&shapes, false), ["Plan", "Rectangle", "Ellipse"]);
        assert_eq!(list_names(&shapes, true), ["Plan", "مستطيل", "شكل بيضاوي"]);
        // Two that would be the same have their size too, and a text stays as it is.
        let two = [
            shapes[1].clone(),
            shape("", rect, [0.0, 0.0, 13.333_333, 720.0]),
            shape("Rectangle", None, [0.0, 0.0, 5.0, 5.0]),
        ];
        assert_eq!(
            list_names(&two, false),
            [
                "Rectangle \u{2066}866.7 × 41.8\u{2069}",
                "Rectangle \u{2066}13.3 × 720\u{2069}",
                "Rectangle",
            ]
        );
        assert_eq!(
            list_names(&two, true)[1],
            "مستطيل \u{2066}13.3 × 720\u{2069}"
        );
    }

    #[test]
    fn each_value_of_the_place_stays_with_its_name() {
        let one = shape("", None, [70.666_664, -50.0, 866.6667, 41.8]);
        let plain = |words| -> String {
            let text = size_and_place(&one, words);
            assert_eq!(text.matches('\u{2068}').count(), 5);
            text.chars()
                .filter(|c| !('\u{2066}'..='\u{2069}').contains(c))
                .collect::<String>()
                .replace('\u{a0}', " ")
        };
        let english = PlaceWords {
            width: "Width",
            height: "Height",
            angle: "Angle",
        };
        assert_eq!(
            plain(english),
            "Width 866.7 · Height 41.8\nX 70.7 · Y -50\nAngle 0°"
        );
        let arabic = PlaceWords {
            width: "العرض",
            height: "الارتفاع",
            angle: "الزاوية",
        };
        assert_eq!(
            plain(arabic),
            "العرض 866.7 · الارتفاع 41.8\nX 70.7 · Y -50\nالزاوية 0°"
        );
    }
}
