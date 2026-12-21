//! What Excel shows in a cell: its number format, section by section, the colour of its
//! font against its fill, its size, and the conditional formats over it.
//!
//! A value is left out when Excel would not draw it: a format whose section for that
//! value shows no part of it, text the colour of its fill or too small to read, a cell
//! under a merge, or a rule that may turn any of that on. Text whose colour, or the colour
//! of whose fill, cannot be worked out is refused.

use super::color::{self, blends, Rgb, Theme, WHITE};
use super::xml::{child, flag, is, El, Item, NS_X};
use super::{invalid, refuse};
use crate::drive::DriveError;
use maktab_protocol::drive::TemplateRefusal;
use roxmltree::Node;
use std::collections::BTreeMap;

/// The smallest font that can be read, in points.
const LEAST_SIZE: f64 = 3.0;
/// Rows lower than this, in points, and columns narrower than this, in characters, show
/// nothing.
pub(super) const LEAST_HEIGHT: f64 = 2.0;
pub(super) const LEAST_WIDTH: f64 = 0.5;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Ink {
    Auto,
    Color(Rgb),
    Unknown,
}

#[derive(Clone, Copy, Debug, Default)]
struct Font {
    color: Option<Ink>,
    size: Option<f64>,
}

#[derive(Clone, Copy, Debug, Default)]
struct Format {
    font: Option<usize>,
    fill: Option<usize>,
    number: Option<usize>,
    apply_font: Option<bool>,
    apply_fill: Option<bool>,
    apply_number: Option<bool>,
    parent: Option<usize>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct Resolved {
    font: usize,
    fill: usize,
    number: usize,
}

#[derive(Clone, Debug, Default)]
struct Differential {
    color: Option<Ink>,
    fill: Option<Option<Rgb>>,
    number: Option<String>,
}

/// What a cell holds.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Value {
    Number,
    Text,
    Other,
}

/// The styles of a workbook, as far as they decide what is seen.
#[derive(Default)]
pub(super) struct Look {
    theme: Theme,
    fonts: Vec<Font>,
    /// `None` for no fill; `Some(None)` for a fill that cannot be worked out.
    fills: Vec<Option<Option<Rgb>>>,
    cell_formats: Vec<Format>,
    style_formats: Vec<Format>,
    numbers: BTreeMap<usize, String>,
    differentials: Vec<Differential>,
}

fn number(node: Node<'_, '_>, name: &str) -> Result<Option<usize>, DriveError> {
    node.attribute(name)
        .map(|v| v.trim().parse().map_err(|_| invalid()))
        .transpose()
}

impl Look {
    pub fn read(styles: Option<Node<'_, '_>>, theme: Theme) -> Result<Self, DriveError> {
        let mut out = Self {
            theme,
            ..Self::default()
        };
        let Some(root) = styles else {
            return Ok(out);
        };
        if let Some(list) = child(root, NS_X, "numFmts") {
            for format in list.children().filter(|c| is(*c, NS_X, "numFmt")) {
                let id = number(format, "numFmtId")?.ok_or_else(invalid)?;
                let code = format.attribute("formatCode").ok_or_else(invalid)?;
                out.numbers.insert(id, code.to_owned());
            }
        }
        if let Some(list) = child(root, NS_X, "fonts") {
            for font in list.children().filter(|c| is(*c, NS_X, "font")) {
                out.fonts.push(out.font(font)?);
            }
        }
        if let Some(list) = child(root, NS_X, "fills") {
            for fill in list.children().filter(|c| is(*c, NS_X, "fill")) {
                out.fills.push(out.fill(fill));
            }
        }
        for (list, into) in [("cellXfs", true), ("cellStyleXfs", false)] {
            let Some(list) = child(root, NS_X, list) else {
                continue;
            };
            for xf in list.children().filter(|c| is(*c, NS_X, "xf")) {
                let format = Format {
                    font: number(xf, "fontId")?,
                    fill: number(xf, "fillId")?,
                    number: number(xf, "numFmtId")?,
                    apply_font: flag(xf, "applyFont")?,
                    apply_fill: flag(xf, "applyFill")?,
                    apply_number: flag(xf, "applyNumberFormat")?,
                    parent: if into { number(xf, "xfId")? } else { None },
                };
                if into {
                    out.cell_formats.push(format);
                } else {
                    out.style_formats.push(format);
                }
            }
        }
        if let Some(list) = child(root, NS_X, "dxfs") {
            for dxf in list.children().filter(|c| is(*c, NS_X, "dxf")) {
                let font = child(dxf, NS_X, "font").map(|f| out.font(f)).transpose()?;
                out.differentials.push(Differential {
                    color: font.and_then(|f| f.color),
                    fill: child(dxf, NS_X, "fill").map(|f| {
                        // In a rule, a solid fill's colour is its background colour.
                        let pattern = child(f, NS_X, "patternFill");
                        let colour = pattern
                            .and_then(|p| child(p, NS_X, "bgColor").or(child(p, NS_X, "fgColor")));
                        match colour.map(|c| out.ink(c)) {
                            Some(Ink::Color(rgb)) => Some(rgb),
                            // Excel's rule fill without a colour of its own.
                            Some(Ink::Auto) | None => Some(WHITE),
                            Some(Ink::Unknown) => None,
                        }
                    }),
                    number: child(dxf, NS_X, "numFmt")
                        .and_then(|n| n.attribute("formatCode"))
                        .map(str::to_owned),
                });
            }
        }
        Ok(out)
    }

    /// A `color` element: an ARGB value, a theme colour with its tint, an indexed one, or
    /// automatic.
    pub fn ink(&self, node: Node<'_, '_>) -> Ink {
        if flag(node, "auto").ok().flatten() == Some(true) {
            return Ink::Auto;
        }
        let tint = node
            .attribute("tint")
            .and_then(|t| t.parse::<f64>().ok())
            .unwrap_or(0.0);
        let rgb = if let Some(rgb) = node.attribute("rgb") {
            color::hex(rgb)
        } else if let Some(index) = node.attribute("theme") {
            index.parse().ok().and_then(|i| self.theme.excel(i))
        } else if let Some(index) = node.attribute("indexed") {
            index.parse().ok().and_then(color::excel_indexed)
        } else {
            return Ink::Auto;
        };
        rgb.map_or(Ink::Unknown, |rgb| Ink::Color(color::excel_tint(rgb, tint)))
    }

    fn font(&self, font: Node<'_, '_>) -> Result<Font, DriveError> {
        Ok(Font {
            color: child(font, NS_X, "color").map(|c| self.ink(c)),
            size: child(font, NS_X, "sz")
                .and_then(|s| s.attribute("val"))
                .map(|v| v.trim().parse::<f64>().map_err(|_| invalid()))
                .transpose()?,
        })
    }

    /// What a fill paints: `None` for nothing, `Some(None)` when a colour of it cannot be
    /// worked out. A gradient is the mix of its stops, a pattern the mix of its two colours.
    fn fill(&self, fill: Node<'_, '_>) -> Option<Option<Rgb>> {
        let Some(pattern) = child(fill, NS_X, "patternFill") else {
            let Some(gradient) = child(fill, NS_X, "gradientFill") else {
                return Some(None);
            };
            let mut stops = Vec::new();
            for stop in gradient.children().filter(|c| is(*c, NS_X, "stop")) {
                match child(stop, NS_X, "color").map(|c| self.ink(c)) {
                    Some(Ink::Color(rgb)) => stops.push(rgb),
                    Some(Ink::Auto) => stops.push(WHITE),
                    _ => return Some(None),
                }
            }
            if stops.is_empty() {
                return Some(None);
            }
            let n = stops.len() as f64;
            let avg =
                |i: usize| (stops.iter().map(|c| f64::from(c[i])).sum::<f64>() / n).round() as u8;
            return Some(Some([avg(0), avg(1), avg(2)]));
        };
        let kind = pattern.attribute("patternType").unwrap_or("none");
        // Without colours, a pattern is drawn black on white.
        let ink = |name: &str, default: Rgb| match child(pattern, NS_X, name).map(|c| self.ink(c)) {
            Some(Ink::Color(rgb)) => Some(rgb),
            Some(Ink::Auto) | None => Some(default),
            Some(Ink::Unknown) => None,
        };
        let share = match kind {
            "none" => return None,
            "solid" => return Some(ink("fgColor", color::BLACK)),
            "gray0625" => 0.0625,
            "gray125" => 0.125,
            "lightGray" => 0.25,
            "mediumGray" => 0.5,
            "darkGray" => 0.75,
            k if k.starts_with("light") => 0.25,
            k if k.starts_with("dark") => 0.5,
            _ => return Some(None),
        };
        Some(
            match (ink("fgColor", color::BLACK), ink("bgColor", WHITE)) {
                (Some(fore), Some(back)) => Some(color::mix(fore, back, share)),
                _ => None,
            },
        )
    }

    /// Resolve one property (`fontId`, `fillId`, `numFmtId`) from a `cellXf` and its
    /// parent `cellStyleXf`. Returns `(effective, direct_if_disagrees)`:
    /// - `apply="1"`/`true`: explicit cell override; the parent style's value is ignored.
    /// - `apply="0"`/`false`: inherits from the parent style; if `cell_val` is also present
    ///   and differs, returns it as a second candidate because Excel renders `cellXf` IDs
    ///   directly even when `apply*="0"`.
    /// - `apply` omitted: uses `cell_val` when explicitly set (except a zero placeholder
    ///   when the parent style specifies a non-zero ID), otherwise inherits the parent style.
    fn resolve_property(
        cell_val: Option<usize>,
        cell_apply: Option<bool>,
        style_val: Option<usize>,
    ) -> (usize, Option<usize>) {
        match cell_apply {
            Some(true) => (cell_val.unwrap_or(0), None),
            Some(false) => {
                let eff = style_val.or(cell_val).unwrap_or(0);
                let direct = cell_val.filter(|v| *v != eff);
                (eff, direct)
            }
            None => match (cell_val, style_val) {
                (Some(0), Some(s)) if s != 0 => (s, None),
                (Some(v), _) => (v, None),
                (None, Some(s)) => (s, None),
                (None, None) => (0, None),
            },
        }
    }

    /// Resolve a cell format index into its effective formatting. Returns `None` when a
    /// referenced cell format or parent style is missing (fail-closed).
    fn resolve(&self, index: usize) -> Option<Vec<Resolved>> {
        let cell = match self.cell_formats.get(index) {
            Some(format) => *format,
            None if index == 0 && self.cell_formats.is_empty() => {
                return Some(vec![Resolved::default()]);
            }
            None => return None,
        };
        let parent = match cell.parent {
            None => None,
            Some(p) => match self.style_formats.get(p) {
                Some(style) => Some(*style),
                None if p == 0 && self.style_formats.is_empty() => None,
                None => return None,
            },
        };
        let style_prop = |val: fn(Format) -> Option<usize>, apply: fn(Format) -> Option<bool>| {
            parent
                .filter(|s| apply(*s) != Some(false))
                .map(|s| val(s).unwrap_or(0))
        };
        let (font, direct_font) = Self::resolve_property(
            cell.font,
            cell.apply_font,
            style_prop(|s| s.font, |s| s.apply_font),
        );
        let (fill, direct_fill) = Self::resolve_property(
            cell.fill,
            cell.apply_fill,
            style_prop(|s| s.fill, |s| s.apply_fill),
        );
        let (number, direct_number) = Self::resolve_property(
            cell.number,
            cell.apply_number,
            style_prop(|s| s.number, |s| s.apply_number),
        );
        let primary = Resolved { font, fill, number };
        let mut out = vec![primary];
        if direct_font.is_some() || direct_fill.is_some() || direct_number.is_some() {
            let direct = Resolved {
                font: direct_font.unwrap_or(font),
                fill: direct_fill.unwrap_or(fill),
                number: direct_number.unwrap_or(number),
            };
            if direct != primary {
                out.push(direct);
            }
        }
        Some(out)
    }

    fn fill_color(&self, fill_id: usize) -> Option<Rgb> {
        match self.fills.get(fill_id) {
            None if fill_id == 0 && self.fills.is_empty() => Some(WHITE),
            None => None,
            Some(None) => Some(WHITE),
            Some(Some(rgb)) => *rgb,
        }
    }

    /// What is behind the text of a cell with format `index`: `None` when it cannot be told.
    pub fn background(&self, index: usize) -> Option<Rgb> {
        let resolved = self.resolve(index)?;
        let first = self.fill_color(resolved[0].fill)?;
        for other in &resolved[1..] {
            if self.fill_color(other.fill)? != first {
                return None;
            }
        }
        Some(first)
    }

    /// Whether Excel draws nothing of a value of kind `value` (with text `text`) in a cell
    /// with format `index`. Refused when a colour that decides it cannot be worked out.
    pub fn hides(&self, index: usize, value: Value, text: &str) -> Result<bool, DriveError> {
        let unknown = || refuse(TemplateRefusal::HiddenFormatting);
        let resolved = self.resolve(index).ok_or_else(unknown)?;
        for format in resolved {
            let back = self.fill_color(format.fill).ok_or_else(unknown)?;
            let font = match self.fonts.get(format.font) {
                Some(font) => *font,
                None if format.font == 0 && self.fonts.is_empty() => Font::default(),
                None => return Err(unknown()),
            };
            if font.size.is_some_and(|s| s < LEAST_SIZE) {
                return Ok(true);
            }
            let ink = match font.color {
                Some(Ink::Color(ink)) => ink,
                Some(Ink::Auto) | None => color::BLACK,
                Some(Ink::Unknown) => return Err(unknown()),
            };
            if blends(ink, back) {
                return Ok(true);
            }
            if let Some(code) = self.numbers.get(&format.number) {
                let (shows, ink) = format_shows(code, value, text);
                if !shows || ink.is_some_and(|ink| blends(ink, back)) {
                    return Ok(true);
                }
            } else if format.number >= 164 {
                return Err(unknown());
            }
        }
        Ok(false)
    }

    /// Whether a rule of conditional formatting may hide what it formats.
    pub fn rule_hides(&self, rule: Node<'_, '_>, cell_backgrounds: &[Option<Rgb>]) -> bool {
        for scale in ["dataBar", "iconSet"] {
            if child(rule, NS_X, scale)
                .and_then(|s| s.attribute("showValue"))
                .is_some_and(|v| matches!(v.trim(), "0" | "false"))
            {
                return true;
            }
        }
        let Some(differential) = number(rule, "dxfId")
            .ok()
            .flatten()
            .and_then(|i| self.differentials.get(i))
        else {
            return false;
        };
        if let Some(code) = &differential.number {
            for value in [Value::Number, Value::Text] {
                if !format_shows(code, value, "").0 {
                    return true;
                }
            }
        }
        let ink = match differential.color {
            Some(Ink::Color(ink)) => ink,
            // A colour that cannot be worked out may hide what it formats.
            Some(Ink::Unknown) => return true,
            _ => return false,
        };
        match differential.fill {
            Some(Some(fill)) => blends(ink, fill),
            Some(None) => true,
            _ => cell_backgrounds
                .iter()
                .any(|b| b.is_none_or(|b| blends(ink, b))),
        }
    }

    /// The runs of a rich text that cannot be seen in a cell with format `index`, by place.
    /// Refused when the colour of a run, or of the cell's fill, cannot be worked out.
    pub fn hidden_runs(&self, text: &El, index: usize) -> Result<Vec<bool>, DriveError> {
        let unknown = || refuse(TemplateRefusal::HiddenFormatting);
        let runs = text
            .children
            .iter()
            .filter(|c| matches!(c, Item::El(run) if run.name == "r"))
            .count();
        if runs == 0 {
            return Ok(Vec::new());
        }
        let background = self.background(index).ok_or_else(unknown)?;
        text.children
            .iter()
            .filter_map(|c| match c {
                Item::El(run) if run.name == "r" => Some(run),
                _ => None,
            })
            .map(|run| {
                let Some(properties) = run.child("rPr") else {
                    return Ok(false);
                };
                let small = properties
                    .child("sz")
                    .and_then(|s| s.value("val"))
                    .and_then(|v| v.parse::<f64>().ok())
                    .is_some_and(|s| s < LEAST_SIZE);
                let ink = match properties.child("color") {
                    None => None,
                    Some(c) if c.value("auto").is_some_and(|a| matches!(a, "1" | "true")) => None,
                    Some(c) => {
                        let tint = c.value("tint").and_then(|t| t.parse().ok()).unwrap_or(0.0);
                        let rgb = if let Some(rgb) = c.value("rgb") {
                            color::hex(rgb)
                        } else if let Some(i) = c.value("theme") {
                            i.parse().ok().and_then(|i| self.theme.excel(i))
                        } else if let Some(i) = c.value("indexed") {
                            i.parse().ok().and_then(color::excel_indexed)
                        } else {
                            return Ok(small);
                        };
                        Some(color::excel_tint(rgb.ok_or_else(unknown)?, tint))
                    }
                };
                Ok(small || ink.is_some_and(|i| blends(i, background)))
            })
            .collect()
    }

    /// The number formats the styles still use.
    pub fn used_numbers(root: Node<'_, '_>) -> Vec<String> {
        root.descendants()
            .filter(|n| is(*n, NS_X, "xf"))
            .filter_map(|n| n.attribute("numFmtId").map(str::to_owned))
            .collect()
    }
}

/// The sections of a number format, split at `;` outside quotes, escapes and brackets.
fn sections(code: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut chars = code.chars();
    let mut quoted = false;
    let mut bracket = false;
    while let Some(c) = chars.next() {
        let last = out.last_mut().expect("one section at least");
        match c {
            '"' if !bracket => {
                quoted = !quoted;
                last.push(c);
            }
            '\\' | '_' | '*' if !quoted && !bracket => {
                last.push(c);
                if let Some(next) = chars.next() {
                    last.push(next);
                }
            }
            '[' if !quoted => {
                bracket = true;
                last.push(c);
            }
            ']' if !quoted => {
                bracket = false;
                last.push(c);
            }
            ';' if !quoted && !bracket => out.push(String::new()),
            _ => last.push(c),
        }
    }
    out
}

/// What a section shows, outside its literal text: a number, text, or neither; its colour;
/// and whether it holds a condition.
struct Section {
    number: bool,
    text: bool,
    color: Option<Rgb>,
    condition: bool,
}

fn section(part: &str) -> Section {
    let mut out = Section {
        number: false,
        text: false,
        color: None,
        condition: false,
    };
    let mut chars = part.chars().peekable();
    let mut plain = String::new();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                for inner in chars.by_ref() {
                    if inner == '"' {
                        break;
                    }
                }
            }
            '\\' | '_' | '*' => {
                chars.next();
            }
            '[' => {
                let mut inside = String::new();
                for inner in chars.by_ref() {
                    if inner == ']' {
                        break;
                    }
                    inside.push(inner);
                }
                let lower = inside.to_ascii_lowercase();
                if lower.starts_with(['<', '>', '=']) {
                    out.condition = true;
                } else if matches!(lower.as_str(), "h" | "hh" | "m" | "mm" | "s" | "ss") {
                    out.number = true;
                } else if let Some(rgb) = named_color(&lower) {
                    out.color = Some(rgb);
                }
            }
            '@' => out.text = true,
            '0' | '#' | '?' => out.number = true,
            _ => plain.push(c.to_ascii_lowercase()),
        }
    }
    if plain.contains("general") {
        out.number = true;
        out.text = true;
    }
    if plain
        .chars()
        .any(|c| matches!(c, 'y' | 'm' | 'd' | 'h' | 's' | 'e' | 'b'))
    {
        out.number = true;
    }
    out
}

fn named_color(name: &str) -> Option<Rgb> {
    Some(match name {
        "black" => color::BLACK,
        "white" => WHITE,
        "red" => [255, 0, 0],
        "green" => [0, 255, 0],
        "blue" => [0, 0, 255],
        "yellow" => [255, 255, 0],
        "magenta" => [255, 0, 255],
        "cyan" => [0, 255, 255],
        other => {
            let index: usize = other.strip_prefix("color")?.parse().ok()?;
            return color::excel_indexed(index + 7);
        }
    })
}

/// Whether format `code` shows a value of kind `value` (text `text`), and the colour it
/// gives it.
pub(super) fn format_shows(code: &str, value: Value, text: &str) -> (bool, Option<Rgb>) {
    let parts: Vec<Section> = sections(code).iter().map(|p| section(p)).collect();
    match value {
        Value::Other => (true, None),
        Value::Text => match parts.get(3) {
            Some(s) => (s.text, s.color),
            None => (true, None),
        },
        Value::Number => {
            let numeric = &parts[..parts.len().min(3)];
            let pick = |s: &Section| (s.number, s.color);
            if numeric.iter().any(|s| s.condition) {
                // Which section applies cannot be told without the conditions: all must
                // show the number.
                let shows = numeric.iter().all(|s| s.number);
                return (shows, numeric.iter().find_map(|s| s.color));
            }
            match text.trim().parse::<f64>() {
                Ok(n) if n > 0.0 => pick(&numeric[0]),
                Ok(n) if n < 0.0 => pick(numeric.get(1).unwrap_or(&numeric[0])),
                Ok(_) => pick(numeric.get(2).unwrap_or(&numeric[0])),
                Err(_) => (
                    numeric.iter().all(|s| s.number),
                    numeric.iter().find_map(|s| s.color),
                ),
            }
        }
    }
}

/// The ranges of a `sqref` or `ref`: first and last column and row, from 1.
pub(super) fn ranges(sqref: &str) -> Vec<((usize, usize), (usize, usize))> {
    sqref
        .split_ascii_whitespace()
        .filter_map(|range| {
            let (a, b) = range.split_once(':').unwrap_or((range, range));
            let a = super::ooxml::cell_position(a)?;
            let b = super::ooxml::cell_position(b)?;
            Some(((a.0.min(b.0), a.1.min(b.1)), (a.0.max(b.0), a.1.max(b.1))))
        })
        .collect()
}

/// A range of cells: its first and last cell, each as column and row.
pub(super) type Range = ((usize, usize), (usize, usize));

pub(super) fn within(ranges: &[Range], column: usize, row: usize) -> bool {
    ranges
        .iter()
        .any(|((c0, r0), (c1, r1))| (*c0..=*c1).contains(&column) && (*r0..=*r1).contains(&row))
}
