//! Colours, as Word, Excel, PowerPoint and diagrams write them, and whether text can be
//! told from what is behind it.
//!
//! A colour that cannot be worked out is `None`: the checks then judge nothing by colour,
//! and the other checks still apply.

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
    colors: BTreeMap<String, Rgb>,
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
            if let Some((rgb, _)) = value.and_then(|v| drawing_color(v, &Theme::default(), None)) {
                colors.insert(slot.tag_name().name().to_owned(), rgb);
            }
        }
        Self { colors }
    }

    /// The colour of a scheme slot. Without a theme, Office's own defaults: black text on a
    /// white page.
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
        self.colors.get(name).copied().or(match name {
            "dk1" => Some(BLACK),
            "lt1" => Some(WHITE),
            _ => None,
        })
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

/// A DrawingML colour element (`srgbClr`, `schemeClr`…) with its modifiers, and its
/// opacity from 0 to 1. `map` turns `tx1` and the like into scheme slots.
pub(super) fn drawing_color(
    node: Node<'_, '_>,
    theme: &Theme,
    map: Option<&ColorMap>,
) -> Option<(Rgb, f64)> {
    // Word 2010 writes the same colours in its own namespace, with every attribute in it,
    // and says how transparent a colour is rather than how opaque.
    let word = ns(node) == NS_W14;
    if ns(node) != NS_A && !word {
        return None;
    }
    let value = local(node, "val");
    let mut rgb = match node.tag_name().name() {
        "srgbClr" => hex(value?)?,
        "sysClr" => match local(node, "lastClr").and_then(hex) {
            Some(rgb) => rgb,
            None => match value? {
                "window" | "highlightText" | "btnHighlight" => WHITE,
                _ => BLACK,
            },
        },
        "schemeClr" => {
            let name = value?;
            let slot = map.and_then(|m| m.get(name)).map_or(name, String::as_str);
            theme.slot(slot)?
        }
        "prstClr" => match value? {
            "white" | "snow" | "ivory" | "ghostWhite" | "floralWhite" | "whiteSmoke" => WHITE,
            "black" => BLACK,
            "red" => [255, 0, 0],
            "green" => [0, 128, 0],
            "blue" => [0, 0, 255],
            "yellow" => [255, 255, 0],
            "gray" | "grey" => [128, 128, 128],
            "silver" => [192, 192, 192],
            _ => return None,
        },
        "scrgbClr" => {
            let part = |name: &str| -> Option<u8> {
                let linear = local(node, name)?.parse::<f64>().ok()? / 100_000.0;
                let linear = linear.clamp(0.0, 1.0);
                let srgb = if linear <= 0.003_130_8 {
                    linear * 12.92
                } else {
                    1.055 * linear.powf(1.0 / 2.4) - 0.055
                };
                Some((srgb * 255.0).round() as u8)
            };
            [part("r")?, part("g")?, part("b")?]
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
    };
    let mut alpha = 1.0;
    for modifier in node.children().filter(Node::is_element) {
        let amount = local(modifier, "val")
            .and_then(|v| v.parse::<f64>().ok())
            .map(|v| v / 100_000.0);
        match (modifier.tag_name().name(), amount) {
            ("alpha", Some(a)) if word => alpha = 1.0 - a,
            ("alpha", Some(a)) => alpha = a,
            ("alphaMod", Some(a)) => alpha *= a,
            ("alphaOff", Some(a)) => alpha += a,
            ("tint", Some(t)) => rgb = mix(rgb, WHITE, t),
            ("shade", Some(s)) => rgb = mix(rgb, BLACK, s),
            ("lumMod", Some(m)) => {
                let (h, s, l) = to_hsl(rgb);
                rgb = from_hsl(h, s, l * m);
            }
            ("lumOff", Some(o)) => {
                let (h, s, l) = to_hsl(rgb);
                rgb = from_hsl(h, s, l + o);
            }
            ("satMod", Some(m)) => {
                let (h, s, l) = to_hsl(rgb);
                rgb = from_hsl(h, s * m, l);
            }
            ("inv", _) => rgb = rgb.map(|c| 255 - c),
            ("gray", _) => {
                let v = (luminance(rgb).powf(1.0 / 2.2) * 255.0).round() as u8;
                rgb = [v, v, v];
            }
            ("comp", _) => {
                let (h, s, l) = to_hsl(rgb);
                rgb = from_hsl((h + 0.5) % 1.0, s, l);
            }
            _ => {}
        }
    }
    Some((rgb, alpha.clamp(0.0, 1.0)))
}

/// An attribute by its local name, in whatever namespace it is written.
fn local<'a>(node: Node<'a, '_>, name: &str) -> Option<&'a str> {
    node.attributes()
        .find(|a| a.name() == name)
        .map(|a| a.value())
}

/// Word 2010's own vocabulary, where it writes the fill of text.
const NS_W14: &str = "http://schemas.microsoft.com/office/word/2010/wordml";

/// What a DrawingML fill paints: `Some(None)` for none, `Some(Some(colour, opacity))` for a
/// plain colour, and `None` when it cannot be told (a picture, a pattern) or is not given.
pub(super) fn drawing_fill(
    properties: Node<'_, '_>,
    theme: &Theme,
    map: Option<&ColorMap>,
) -> Option<Option<(Rgb, f64)>> {
    for fill in properties.children().filter(|c| ns(*c) == NS_A) {
        match fill.tag_name().name() {
            "noFill" => return Some(None),
            "solidFill" => {
                return fill
                    .children()
                    .find(Node::is_element)
                    .and_then(|c| drawing_color(c, theme, map))
                    .map(Some);
            }
            "gradFill" => {
                // The average of the stops: text that blends into it blends into most of it.
                let stops: Vec<(Rgb, f64)> = child(fill, NS_A, "gsLst")
                    .into_iter()
                    .flat_map(|l| l.children())
                    .filter_map(|gs| gs.children().find(Node::is_element))
                    .filter_map(|c| drawing_color(c, theme, map))
                    .collect();
                if stops.is_empty() {
                    return None;
                }
                let n = stops.len() as f64;
                let avg = |i: usize| {
                    (stops.iter().map(|(c, _)| f64::from(c[i])).sum::<f64>() / n).round() as u8
                };
                let alpha = stops.iter().map(|(_, a)| a).sum::<f64>() / n;
                return Some(Some(([avg(0), avg(1), avg(2)], alpha)));
            }
            "blipFill" | "pattFill" | "grpFill" => return None,
            _ => {}
        }
    }
    None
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
