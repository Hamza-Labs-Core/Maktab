//! Colours, as Word, Excel, PowerPoint and diagrams write them, and whether text can be
//! told from what is behind it.
//!
//! A colour that cannot be worked out is `None`, or [`Paint::Unknown`]: the checks that
//! use it refuse text they cannot judge, rather than keep it.

use super::xml::{child, ns, NS_A};
use roxmltree::Node;
use std::collections::BTreeMap;

pub(super) type Rgb = [u8; 3];

pub(super) const WHITE: Rgb = [255, 255, 255];
pub(super) const BLACK: Rgb = [0, 0, 0];

/// Text whose contrast with its background is below this cannot be read: white on white,
/// or a grey a few steps away from its background.
const LEAST_CONTRAST: f64 = 1.25;

/// `RRGGBB`, `AARRGGBB` or `#RGB`, `#RRGGBB`.
pub(super) fn hex(value: &str) -> Option<Rgb> {
    let value = value.trim().trim_start_matches('#');
    let digits = match value.len() {
        3 => value.chars().flat_map(|c| [c, c]).collect::<String>(),
        6 => value.to_owned(),
        8 => value[2..].to_owned(),
        _ => return None,
    };
    let byte = |at: usize| u8::from_str_radix(digits.get(at..at + 2)?, 16).ok();
    Some([byte(0)?, byte(2)?, byte(4)?])
}

fn channel(value: u8) -> f64 {
    let c = f64::from(value) / 255.0;
    if c <= 0.039_28 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn luminance(rgb: Rgb) -> f64 {
    0.2126 * channel(rgb[0]) + 0.7152 * channel(rgb[1]) + 0.0722 * channel(rgb[2])
}

/// The contrast ratio of two colours, from 1 (the same) to 21 (black and white).
pub(super) fn contrast(a: Rgb, b: Rgb) -> f64 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// Whether text of colour `text` disappears into `background`.
pub(super) fn blends(text: Rgb, background: Rgb) -> bool {
    contrast(text, background) < LEAST_CONTRAST
}

/// `a` laid over `b` with opacity `amount` (0 to 1).
pub(super) fn mix(a: Rgb, b: Rgb, amount: f64) -> Rgb {
    let amount = amount.clamp(0.0, 1.0);
    let one = |x: u8, y: u8| (f64::from(x) * amount + f64::from(y) * (1.0 - amount)).round() as u8;
    [one(a[0], b[0]), one(a[1], b[1]), one(a[2], b[2])]
}

fn to_hsl(rgb: Rgb) -> (f64, f64, f64) {
    let [r, g, b] = rgb.map(|c| f64::from(c) / 255.0);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) / 2.0;
    if (max - min).abs() < f64::EPSILON {
        return (0.0, 0.0, l);
    }
    let d = max - min;
    let s = if l > 0.5 {
        d / (2.0 - max - min)
    } else {
        d / (max + min)
    };
    let h = if (max - r).abs() < f64::EPSILON {
        (g - b) / d + if g < b { 6.0 } else { 0.0 }
    } else if (max - g).abs() < f64::EPSILON {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    (h / 6.0, s, l)
}

fn from_hsl(h: f64, s: f64, l: f64) -> Rgb {
    let (s, l) = (s.clamp(0.0, 1.0), l.clamp(0.0, 1.0));
    if s == 0.0 {
        let v = (l * 255.0).round() as u8;
        return [v, v, v];
    }
    let q = if l < 0.5 {
        l * (1.0 + s)
    } else {
        l + s - l * s
    };
    let p = 2.0 * l - q;
    let hue = |mut t: f64| {
        if t < 0.0 {
            t += 1.0;
        }
        if t > 1.0 {
            t -= 1.0;
        }
        let v = if t < 1.0 / 6.0 {
            p + (q - p) * 6.0 * t
        } else if t < 0.5 {
            q
        } else if t < 2.0 / 3.0 {
            p + (q - p) * (2.0 / 3.0 - t) * 6.0
        } else {
            p
        };
        (v * 255.0).round() as u8
    };
    [hue(h + 1.0 / 3.0), hue(h), hue(h - 1.0 / 3.0)]
}

/// Excel's tint: towards white for a positive value, towards black for a negative one,
/// on the lightness of the colour.
pub(super) fn excel_tint(rgb: Rgb, tint: f64) -> Rgb {
    let (h, s, l) = to_hsl(rgb);
    let l = if tint < 0.0 {
        l * (1.0 + tint)
    } else {
        l * (1.0 - tint) + tint
    };
    from_hsl(h, s, l)
}

/// The colours of a theme, by their name in the colour scheme (`dk1`, `lt1`, `accent1`…).
#[derive(Clone, Default)]
pub(super) struct Theme {
    /// `None` for a slot whose colour cannot be worked out.
    colors: BTreeMap<String, Option<Rgb>>,
    /// The theme's fill styles, then its background fill styles, as written, each with
    /// the prefix it gives DrawingML.
    fills: Option<String>,
    backgrounds: Option<String>,
}

impl Theme {
    /// Read the colour scheme of a theme part.
    pub fn read(root: Node<'_, '_>) -> Self {
        let mut colors = BTreeMap::new();
        let scheme = child(root, NS_A, "themeElements").and_then(|e| child(e, NS_A, "clrScheme"));
        for slot in scheme
            .into_iter()
            .flat_map(|s| s.children())
            .filter(Node::is_element)
        {
            let value = slot.children().find(Node::is_element);
            let rgb = value
                .and_then(|v| drawing_color(v, &Theme::default(), None))
                .map(|(rgb, _)| rgb);
            colors.insert(slot.tag_name().name().to_owned(), rgb);
        }
        let format = child(root, NS_A, "themeElements").and_then(|e| child(e, NS_A, "fmtScheme"));
        let list = |name: &str| {
            let list = format.and_then(|f| child(f, NS_A, name))?;
            Some(standalone(list))
        };
        Self {
            colors,
            fills: list("fillStyleLst"),
            backgrounds: list("bgFillStyleLst"),
        }
    }

    /// What a style reference (`fillRef`, `bgRef`) paints: the theme's fill style at its
    /// index, in the colour of the reference. `None` when it paints nothing.
    pub fn style_fill(&self, reference: Node<'_, '_>, map: Option<&ColorMap>) -> Option<Paint> {
        let index: usize = match reference.attribute("idx")?.trim().parse() {
            Ok(i) => i,
            Err(_) => return Some(Paint::Unknown),
        };
        if index == 0 || index == 1000 {
            return Some(Paint::Clear);
        }
        let color = reference.children().find(Node::is_element);
        let placeholder = match color {
            Some(c) => match drawing_color(c, self, map) {
                Some((rgb, _)) => Some(rgb),
                None => return Some(Paint::Unknown),
            },
            None => None,
        };
        let (list, at) = if index > 1000 {
            (&self.backgrounds, index - 1001)
        } else {
            (&self.fills, index - 1)
        };
        let Some(wrapped) = list else {
            // No theme: the colour of the reference, plain.
            return Some(placeholder.map_or(Paint::Unknown, |rgb| Paint::Color(rgb, 1.0)));
        };
        let Ok(doc) = roxmltree::Document::parse(wrapped) else {
            return Some(Paint::Unknown);
        };
        let style = doc
            .root_element()
            .children()
            .find(Node::is_element)
            .and_then(|l| l.children().filter(Node::is_element).nth(at));
        Some(
            style
                .and_then(|s| paint_of(s, self, map, placeholder))
                .unwrap_or(Paint::Unknown),
        )
    }

    /// The colour of a scheme slot. Without a theme, the colours of Office's own theme.
    pub fn slot(&self, name: &str) -> Option<Rgb> {
        let name = match name {
            "tx1" | "dark1" | "text1" => "dk1",
            "bg1" | "light1" | "background1" => "lt1",
            "tx2" | "dark2" | "text2" => "dk2",
            "bg2" | "light2" | "background2" => "lt2",
            "hyperlink" => "hlink",
            "followedHyperlink" => "folHlink",
            other => other,
        };
        if let Some(rgb) = self.colors.get(name) {
            return *rgb;
        }
        match name {
            "dk1" => Some(BLACK),
            "lt1" => Some(WHITE),
            "dk2" => Some(rgb_of(0x44546A)),
            "lt2" => Some(rgb_of(0xE7E6E6)),
            "accent1" => Some(rgb_of(0x4472C4)),
            "accent2" => Some(rgb_of(0xED7D31)),
            "accent3" => Some(rgb_of(0xA5A5A5)),
            "accent4" => Some(rgb_of(0xFFC000)),
            "accent5" => Some(rgb_of(0x5B9BD5)),
            "accent6" => Some(rgb_of(0x70AD47)),
            "hlink" => Some(rgb_of(0x0563C1)),
            "folHlink" => Some(rgb_of(0x954F72)),
            _ => None,
        }
    }

    /// Excel names theme colours by number: light 1, dark 1, light 2, dark 2, then the
    /// accents and the two link colours.
    pub fn excel(&self, index: usize) -> Option<Rgb> {
        const SLOTS: [&str; 12] = [
            "lt1", "dk1", "lt2", "dk2", "accent1", "accent2", "accent3", "accent4", "accent5",
            "accent6", "hlink", "folHlink",
        ];
        SLOTS.get(index).and_then(|slot| self.slot(slot))
    }
}

/// How a slide master maps the names text uses (`tx1`, `bg1`…) to scheme slots.
pub(super) type ColorMap = BTreeMap<String, String>;

/// What a fill paints.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) enum Paint {
    /// Nothing: what is below shows through.
    #[default]
    Clear,
    /// A colour, and how opaque it is, from 0 to 1. A gradient or a pattern is the mix of
    /// its colours.
    Color(Rgb, f64),
    /// A picture, or the fill of the group a shape is in: what it shows is not judged here.
    Picture,
    /// A colour that cannot be worked out.
    Unknown,
}

/// A DrawingML colour element (`srgbClr`, `schemeClr`…) with its modifiers, and its
/// opacity from 0 to 1. `map` turns `tx1` and the like into scheme slots. `None` when the
/// colour cannot be worked out: a name or a modifier not known here.
pub(super) fn drawing_color(
    node: Node<'_, '_>,
    theme: &Theme,
    map: Option<&ColorMap>,
) -> Option<(Rgb, f64)> {
    let base = base_color(node, theme, map, None)?;
    modify(node, base)
}

/// The colour an element names, before its modifiers. `placeholder` is what `phClr`
/// stands for in a theme's fill styles.
fn base_color(
    node: Node<'_, '_>,
    theme: &Theme,
    map: Option<&ColorMap>,
    placeholder: Option<Rgb>,
) -> Option<Rgb> {
    if ns(node) != NS_A && ns(node) != NS_W14 {
        return None;
    }
    let value = local(node, "val");
    Some(match node.tag_name().name() {
        "srgbClr" => hex(value?)?,
        "sysClr" => match local(node, "lastClr").and_then(hex) {
            Some(rgb) => rgb,
            None => system_color(value?)?,
        },
        "schemeClr" => {
            let name = value?;
            if name == "phClr" {
                return placeholder;
            }
            let slot = map.and_then(|m| m.get(name)).map_or(name, String::as_str);
            theme.slot(slot)?
        }
        "prstClr" => preset_color(value?)?,
        "scrgbClr" => {
            let part = |name: &str| -> Option<f64> {
                Some(local(node, name)?.parse::<f64>().ok()? / 100_000.0)
            };
            from_linear([part("r")?, part("g")?, part("b")?])
        }
        "hslClr" => {
            let part = |name: &str, scale: f64| -> Option<f64> {
                Some(local(node, name)?.parse::<f64>().ok()? / scale)
            };
            from_hsl(
                part("hue", 21_600_000.0)?,
                part("sat", 100_000.0)?,
                part("lum", 100_000.0)?,
            )
        }
        _ => return None,
    })
}

fn to_linear(rgb: Rgb) -> [f64; 3] {
    rgb.map(channel)
}

fn from_linear(linear: [f64; 3]) -> Rgb {
    linear.map(|c| {
        let c = c.clamp(0.0, 1.0);
        let srgb = if c <= 0.003_130_8 {
            c * 12.92
        } else {
            1.055 * c.powf(1.0 / 2.4) - 0.055
        };
        (srgb * 255.0).round() as u8
    })
}

/// Apply the modifiers of a colour element, in order, to `rgb`. `None` for a modifier not
/// known here, or one without the value it needs.
fn modify(node: Node<'_, '_>, mut rgb: Rgb) -> Option<(Rgb, f64)> {
    // Word 2010 writes the same colours in its own namespace, and says how transparent a
    // colour is rather than how opaque.
    let word = ns(node) == NS_W14;
    let mut alpha = 1.0;
    for modifier in node.children().filter(Node::is_element) {
        let name = modifier.tag_name().name();
        let amount = local(modifier, "val")
            .and_then(|v| v.trim().parse::<f64>().ok())
            .map(|v| v / 100_000.0);
        let needs = || amount;
        let channel_at = |name: &str| match name.chars().next() {
            Some('r') => 0,
            Some('g') => 1,
            _ => 2,
        };
        match name {
            "alpha" if word => alpha = 1.0 - needs()?,
            "alpha" => alpha = needs()?,
            "alphaMod" => alpha *= needs()?,
            "alphaOff" => alpha += needs()?,
            "tint" => rgb = mix(rgb, WHITE, needs()?),
            "shade" => rgb = mix(rgb, BLACK, needs()?),
            "red" | "green" | "blue" => {
                let mut linear = to_linear(rgb);
                linear[channel_at(name)] = needs()?;
                rgb = from_linear(linear);
            }
            "redOff" | "greenOff" | "blueOff" => {
                let mut linear = to_linear(rgb);
                linear[channel_at(name)] += needs()?;
                rgb = from_linear(linear);
            }
            "redMod" | "greenMod" | "blueMod" => {
                let mut linear = to_linear(rgb);
                linear[channel_at(name)] *= needs()?;
                rgb = from_linear(linear);
            }
            "hue" | "hueOff" | "hueMod" | "sat" | "satOff" | "satMod" | "lum" | "lumOff"
            | "lumMod" => {
                let (mut h, mut s, mut l) = to_hsl(rgb);
                // A hue is written in 60000ths of a degree.
                let turn =
                    || Some(local(modifier, "val")?.trim().parse::<f64>().ok()? / 21_600_000.0);
                match name {
                    "hue" => h = turn()?,
                    "hueOff" => h = (h + turn()?).rem_euclid(1.0),
                    "hueMod" => h = (h * needs()?).rem_euclid(1.0),
                    "sat" => s = needs()?,
                    "satOff" => s += needs()?,
                    "satMod" => s *= needs()?,
                    "lum" => l = needs()?,
                    "lumOff" => l += needs()?,
                    _ => l *= needs()?,
                }
                rgb = from_hsl(h, s, l);
            }
            "inv" => rgb = rgb.map(|c| 255 - c),
            "gray" => {
                let v = (luminance(rgb).powf(1.0 / 2.2) * 255.0).round() as u8;
                rgb = [v, v, v];
            }
            "comp" => {
                let (h, s, l) = to_hsl(rgb);
                rgb = from_hsl((h + 0.5) % 1.0, s, l);
            }
            "gamma" => rgb = to_linear(rgb).map(|c| (c * 255.0).round() as u8),
            "invGamma" => rgb = from_linear(rgb.map(|c| f64::from(c) / 255.0)),
            _ => return None,
        }
    }
    Some((rgb, alpha.clamp(0.0, 1.0)))
}

/// The colours Windows gives its parts by default, for a system colour saved without the
/// colour it last had.
fn system_color(name: &str) -> Option<Rgb> {
    let value = match name {
        "scrollBar" => 0xC8C8C8,
        "background"
        | "windowText"
        | "menuText"
        | "captionText"
        | "btnText"
        | "inactiveCaptionText"
        | "infoText" => 0x000000,
        "3dDkShadow" => 0x696969,
        "activeCaption" => 0x99B4D1,
        "inactiveCaption" => 0xBFCDDB,
        "menu" | "btnFace" | "menuBar" => 0xF0F0F0,
        "window" | "highlightText" | "btnHighlight" => 0xFFFFFF,
        "windowFrame" => 0x646464,
        "activeBorder" => 0xB4B4B4,
        "inactiveBorder" => 0xF4F7FC,
        "appWorkspace" => 0xABABAB,
        "highlight" => 0x0078D7,
        "btnShadow" => 0xA0A0A0,
        "grayText" => 0x6D6D6D,
        "3dLight" => 0xE3E3E3,
        "infoBk" => 0xFFFFE1,
        "hotLight" => 0x0066CC,
        "gradientActiveCaption" => 0xB9D1EA,
        "gradientInactiveCaption" => 0xD7E4F2,
        "menuHighlight" => 0x3399FF,
        _ => return None,
    };
    Some(rgb_of(value))
}

fn rgb_of(value: u32) -> Rgb {
    let [_, r, g, b] = value.to_be_bytes();
    [r, g, b]
}

/// The colours DrawingML names: the web's named colours, with `dk`, `lt` and `med` for
/// dark, light and medium.
fn preset_color(name: &str) -> Option<Rgb> {
    let mut key = name.to_ascii_lowercase();
    for (short, long) in [("dk", "dark"), ("lt", "light"), ("med", "medium")] {
        if key.starts_with(short) && !key.starts_with(long) {
            key = format!("{long}{}", &key[short.len()..]);
        }
    }
    let key = key.replace("grey", "gray");
    const NAMED: &[(&str, u32)] = &[
        ("aliceblue", 0xF0F8FF),
        ("antiquewhite", 0xFAEBD7),
        ("aqua", 0x00FFFF),
        ("aquamarine", 0x7FFFD4),
        ("azure", 0xF0FFFF),
        ("beige", 0xF5F5DC),
        ("bisque", 0xFFE4C4),
        ("black", 0x000000),
        ("blanchedalmond", 0xFFEBCD),
        ("blue", 0x0000FF),
        ("blueviolet", 0x8A2BE2),
        ("brown", 0xA52A2A),
        ("burlywood", 0xDEB887),
        ("cadetblue", 0x5F9EA0),
        ("chartreuse", 0x7FFF00),
        ("chocolate", 0xD2691E),
        ("coral", 0xFF7F50),
        ("cornflowerblue", 0x6495ED),
        ("cornsilk", 0xFFF8DC),
        ("crimson", 0xDC143C),
        ("cyan", 0x00FFFF),
        ("darkblue", 0x00008B),
        ("darkcyan", 0x008B8B),
        ("darkgoldenrod", 0xB8860B),
        ("darkgray", 0xA9A9A9),
        ("darkgreen", 0x006400),
        ("darkkhaki", 0xBDB76B),
        ("darkmagenta", 0x8B008B),
        ("darkolivegreen", 0x556B2F),
        ("darkorange", 0xFF8C00),
        ("darkorchid", 0x9932CC),
        ("darkred", 0x8B0000),
        ("darksalmon", 0xE9967A),
        ("darkseagreen", 0x8FBC8F),
        ("darkslateblue", 0x483D8B),
        ("darkslategray", 0x2F4F4F),
        ("darkturquoise", 0x00CED1),
        ("darkviolet", 0x9400D3),
        ("deeppink", 0xFF1493),
        ("deepskyblue", 0x00BFFF),
        ("dimgray", 0x696969),
        ("dodgerblue", 0x1E90FF),
        ("firebrick", 0xB22222),
        ("floralwhite", 0xFFFAF0),
        ("forestgreen", 0x228B22),
        ("fuchsia", 0xFF00FF),
        ("gainsboro", 0xDCDCDC),
        ("ghostwhite", 0xF8F8FF),
        ("gold", 0xFFD700),
        ("goldenrod", 0xDAA520),
        ("gray", 0x808080),
        ("green", 0x008000),
        ("greenyellow", 0xADFF2F),
        ("honeydew", 0xF0FFF0),
        ("hotpink", 0xFF69B4),
        ("indianred", 0xCD5C5C),
        ("indigo", 0x4B0082),
        ("ivory", 0xFFFFF0),
        ("khaki", 0xF0E68C),
        ("lavender", 0xE6E6FA),
        ("lavenderblush", 0xFFF0F5),
        ("lawngreen", 0x7CFC00),
        ("lemonchiffon", 0xFFFACD),
        ("lightblue", 0xADD8E6),
        ("lightcoral", 0xF08080),
        ("lightcyan", 0xE0FFFF),
        ("lightgoldenrodyellow", 0xFAFAD2),
        ("lightgray", 0xD3D3D3),
        ("lightgreen", 0x90EE90),
        ("lightpink", 0xFFB6C1),
        ("lightsalmon", 0xFFA07A),
        ("lightseagreen", 0x20B2AA),
        ("lightskyblue", 0x87CEFA),
        ("lightslategray", 0x778899),
        ("lightsteelblue", 0xB0C4DE),
        ("lightyellow", 0xFFFFE0),
        ("lime", 0x00FF00),
        ("limegreen", 0x32CD32),
        ("linen", 0xFAF0E6),
        ("magenta", 0xFF00FF),
        ("maroon", 0x800000),
        ("mediumaquamarine", 0x66CDAA),
        ("mediumblue", 0x0000CD),
        ("mediumorchid", 0xBA55D3),
        ("mediumpurple", 0x9370DB),
        ("mediumseagreen", 0x3CB371),
        ("mediumslateblue", 0x7B68EE),
        ("mediumspringgreen", 0x00FA9A),
        ("mediumturquoise", 0x48D1CC),
        ("mediumvioletred", 0xC71585),
        ("midnightblue", 0x191970),
        ("mintcream", 0xF5FFFA),
        ("mistyrose", 0xFFE4E1),
        ("moccasin", 0xFFE4B5),
        ("navajowhite", 0xFFDEAD),
        ("navy", 0x000080),
        ("oldlace", 0xFDF5E6),
        ("olive", 0x808000),
        ("olivedrab", 0x6B8E23),
        ("orange", 0xFFA500),
        ("orangered", 0xFF4500),
        ("orchid", 0xDA70D6),
        ("palegoldenrod", 0xEEE8AA),
        ("palegreen", 0x98FB98),
        ("paleturquoise", 0xAFEEEE),
        ("palevioletred", 0xDB7093),
        ("papayawhip", 0xFFEFD5),
        ("peachpuff", 0xFFDAB9),
        ("peru", 0xCD853F),
        ("pink", 0xFFC0CB),
        ("plum", 0xDDA0DD),
        ("powderblue", 0xB0E0E6),
        ("purple", 0x800080),
        ("red", 0xFF0000),
        ("rosybrown", 0xBC8F8F),
        ("royalblue", 0x4169E1),
        ("saddlebrown", 0x8B4513),
        ("salmon", 0xFA8072),
        ("sandybrown", 0xF4A460),
        ("seagreen", 0x2E8B57),
        ("seashell", 0xFFF5EE),
        ("sienna", 0xA0522D),
        ("silver", 0xC0C0C0),
        ("skyblue", 0x87CEEB),
        ("slateblue", 0x6A5ACD),
        ("slategray", 0x708090),
        ("snow", 0xFFFAFA),
        ("springgreen", 0x00FF7F),
        ("steelblue", 0x4682B4),
        ("tan", 0xD2B48C),
        ("teal", 0x008080),
        ("thistle", 0xD8BFD8),
        ("tomato", 0xFF6347),
        ("turquoise", 0x40E0D0),
        ("violet", 0xEE82EE),
        ("wheat", 0xF5DEB3),
        ("white", 0xFFFFFF),
        ("whitesmoke", 0xF5F5F5),
        ("yellow", 0xFFFF00),
        ("yellowgreen", 0x9ACD32),
        ("rebeccapurple", 0x663399),
    ];
    NAMED
        .iter()
        .find(|(n, _)| *n == key)
        .map(|(_, v)| rgb_of(*v))
}

/// An element written again on its own, with every namespace it uses declared, so that it
/// can be read later without its document.
fn standalone(node: Node<'_, '_>) -> String {
    fn write(node: Node<'_, '_>, names: &mut Vec<String>, out: &mut String) {
        let mut name = |namespace: Option<&str>, local: &str| match namespace {
            Some(uri) => {
                let at = names.iter().position(|n| n == uri).unwrap_or_else(|| {
                    names.push(uri.to_owned());
                    names.len() - 1
                });
                format!("n{at}:{local}")
            }
            None => local.to_owned(),
        };
        let tag = name(node.tag_name().namespace(), node.tag_name().name());
        out.push('<');
        out.push_str(&tag);
        for attribute in node.attributes() {
            let key = name(attribute.namespace(), attribute.name());
            out.push_str(&format!(" {key}=\"{}\"", escape(attribute.value())));
        }
        out.push('>');
        for child in node.children() {
            if child.is_element() {
                write(child, names, out);
            } else if child.is_text() {
                out.push_str(&escape(child.text().unwrap_or_default()));
            }
        }
        out.push_str(&format!("</{tag}>"));
    }
    fn escape(text: &str) -> String {
        text.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('"', "&quot;")
    }
    let mut names = Vec::new();
    let mut body = String::new();
    write(node, &mut names, &mut body);
    let mut out = String::from("<x");
    for (at, uri) in names.iter().enumerate() {
        out.push_str(&format!(" xmlns:n{at}=\"{}\"", escape(uri)));
    }
    out.push('>');
    out.push_str(&body);
    out.push_str("</x>");
    out
}

/// An attribute by its local name, in whatever namespace it is written.
fn local<'a>(node: Node<'a, '_>, name: &str) -> Option<&'a str> {
    node.attributes()
        .find(|a| a.name() == name)
        .map(|a| a.value())
}

/// Word 2010's own vocabulary, where it writes the fill of text.
const NS_W14: &str = "http://schemas.microsoft.com/office/word/2010/wordml";

/// How much of an area a preset pattern paints with its foreground colour.
pub(super) fn pattern_share(preset: &str) -> f64 {
    if let Some(percent) = preset
        .strip_prefix("pct")
        .and_then(|p| p.parse::<f64>().ok())
    {
        return (percent / 100.0).clamp(0.0, 1.0);
    }
    if preset.starts_with("lt") || preset.starts_with("narrow") || preset.starts_with("sm") {
        0.25
    } else if preset.starts_with("dk") || preset.starts_with("wd") || preset.starts_with("solid") {
        0.6
    } else {
        0.5
    }
}

/// The fill element itself (`solidFill`, `gradFill`…), as it paints. `placeholder` is
/// what `phClr` stands for, in a theme's fill styles.
pub(super) fn paint_of(
    fill: Node<'_, '_>,
    theme: &Theme,
    map: Option<&ColorMap>,
    placeholder: Option<Rgb>,
) -> Option<Paint> {
    if ns(fill) != NS_A && ns(fill) != NS_W14 {
        return None;
    }
    let color = |node: Option<Node<'_, '_>>| -> Option<(Rgb, f64)> {
        let node = node?;
        modify(node, base_color(node, theme, map, placeholder)?)
    };
    fn first<'a, 'i>(node: Node<'a, 'i>) -> Option<Node<'a, 'i>> {
        node.children().find(Node::is_element)
    }
    Some(match fill.tag_name().name() {
        "noFill" => Paint::Clear,
        "solidFill" => color(first(fill)).map_or(Paint::Unknown, |(rgb, a)| Paint::Color(rgb, a)),
        "gradFill" => {
            // The mix of the stops: text that blends into it blends into most of it.
            let list = fill.children().find(|c| c.tag_name().name() == "gsLst");
            let mut stops = Vec::new();
            for stop in list
                .into_iter()
                .flat_map(|l| l.children())
                .filter(Node::is_element)
            {
                match color(first(stop)) {
                    Some(c) => stops.push(c),
                    None => return Some(Paint::Unknown),
                }
            }
            if stops.is_empty() {
                return Some(Paint::Unknown);
            }
            let n = stops.len() as f64;
            let avg = |i: usize| {
                (stops.iter().map(|(c, _)| f64::from(c[i])).sum::<f64>() / n).round() as u8
            };
            let alpha = stops.iter().map(|(_, a)| a).sum::<f64>() / n;
            Paint::Color([avg(0), avg(1), avg(2)], alpha)
        }
        "pattFill" => {
            let side = |name: &str| {
                color(
                    fill.children()
                        .find(|c| c.tag_name().name() == name)
                        .and_then(first),
                )
            };
            // Office paints a pattern without colours black on white.
            let fore = match fill.children().any(|c| c.tag_name().name() == "fgClr") {
                true => side("fgClr"),
                false => Some((BLACK, 1.0)),
            };
            let back = match fill.children().any(|c| c.tag_name().name() == "bgClr") {
                true => side("bgClr"),
                false => Some((WHITE, 1.0)),
            };
            let (Some((fore, fa)), Some((back, ba))) = (fore, back) else {
                return Some(Paint::Unknown);
            };
            let share = pattern_share(local(fill, "prst").unwrap_or("pct5"));
            Paint::Color(mix(fore, back, share), fa * share + ba * (1.0 - share))
        }
        "blipFill" | "grpFill" => Paint::Picture,
        _ => return None,
    })
}

/// What a DrawingML fill among `properties` paints, or `None` when they give none.
pub(super) fn drawing_fill(
    properties: Node<'_, '_>,
    theme: &Theme,
    map: Option<&ColorMap>,
) -> Option<Paint> {
    properties
        .children()
        .filter(Node::is_element)
        .find_map(|fill| paint_of(fill, theme, map, None))
}

/// Excel's 64 indexed colours, then the system text and window colours.
pub(super) fn excel_indexed(index: usize) -> Option<Rgb> {
    const PALETTE: [u32; 64] = [
        0x000000, 0xFFFFFF, 0xFF0000, 0x00FF00, 0x0000FF, 0xFFFF00, 0xFF00FF, 0x00FFFF, 0x000000,
        0xFFFFFF, 0xFF0000, 0x00FF00, 0x0000FF, 0xFFFF00, 0xFF00FF, 0x00FFFF, 0x800000, 0x008000,
        0x000080, 0x808000, 0x800080, 0x008080, 0xC0C0C0, 0x808080, 0x9999FF, 0x993366, 0xFFFFCC,
        0xCCFFFF, 0x660066, 0xFF8080, 0x0066CC, 0xCCCCFF, 0x000080, 0xFF00FF, 0xFFFF00, 0x00FFFF,
        0x800080, 0x800000, 0x008080, 0x0000FF, 0x00CCFF, 0xCCFFFF, 0xCCFFCC, 0xFFFF99, 0x99CCFF,
        0xFF99CC, 0xCC99FF, 0xFFCC99, 0x3366FF, 0x33CCCC, 0x99CC00, 0xFFCC00, 0xFF9900, 0xFF6600,
        0x666699, 0x969696, 0x003366, 0x339966, 0x003300, 0x333300, 0x993300, 0x993366, 0x333399,
        0x333333,
    ];
    match index {
        64 => Some(BLACK),
        65 => Some(WHITE),
        _ => PALETTE.get(index).map(|c| {
            let [_, r, g, b] = c.to_be_bytes();
            [r, g, b]
        }),
    }
}
