//! What PowerPoint shows: where each shape lands on the slide, after its groups, and the
//! colour and size its text ends up with, from the run, its paragraph, its shape, the
//! placeholder of the layout and the master, and the master's text styles.
//!
//! A shape outside the slide or without area is left out with what it holds, and so is
//! text without a fill, nearly transparent, too small to read or the colour of what is
//! behind it. Text whose colour, or what is behind it, cannot be worked out is refused:
//! a picture behind text, or a colour not known here.

use super::color::{self, blends, drawing_color, drawing_fill, ColorMap, Paint, Rgb, Theme, WHITE};
use super::refuse;
use super::xml::{child, is, ns, NS_A, NS_P};
use crate::drive::DriveError;
use maktab_protocol::drive::TemplateRefusal;
use roxmltree::Node;
use std::collections::BTreeMap;

/// The smallest text that can be read, in hundredths of a point.
const LEAST_SIZE: f64 = 300.0;
/// Text more transparent than this is not seen.
const LEAST_ALPHA: f64 = 0.1;

/// What a text style says about runs at one level.
#[derive(Clone, Copy, Debug, Default)]
struct RunDefault {
    fill: Option<Paint>,
    size: Option<f64>,
}

impl RunDefault {
    fn or(self, below: RunDefault) -> RunDefault {
        RunDefault {
            fill: self.fill.or(below.fill),
            size: self.size.or(below.size),
        }
    }
}

type Levels = [RunDefault; 10];

#[derive(Clone, Copy, Debug)]
pub(super) struct Rect {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

/// A placeholder of a layout or master, as the shapes that fill it inherit it.
#[derive(Clone, Debug)]
struct Holder {
    kind: String,
    index: Option<String>,
    rect: Option<Rect>,
    levels: Levels,
    /// What the placeholder paints behind its text, when it says.
    fill: Option<Paint>,
}

/// What a shape's own properties and style paint behind its text, if they say.
fn own_fill(shape: Node<'_, '_>, theme: &Theme, map: Option<&ColorMap>) -> Option<Paint> {
    if let Some(paint) = child(shape, NS_P, "spPr").and_then(|p| drawing_fill(p, theme, map)) {
        return Some(paint);
    }
    let reference = child(shape, NS_P, "style").and_then(|s| child(s, NS_A, "fillRef"))?;
    theme.style_fill(reference, map)
}

/// The parts of a table style, each with what it paints behind the text of its cells and
/// the colour it gives that text.
#[derive(Clone, Debug, Default)]
struct TableStyle {
    parts: BTreeMap<String, (Option<Paint>, Option<Paint>)>,
}

impl TableStyle {
    fn read(style: Node<'_, '_>, theme: &Theme, map: Option<&ColorMap>) -> Self {
        let mut parts = BTreeMap::new();
        for part in style.children().filter(|c| ns(*c) == NS_A) {
            let cell = child(part, NS_A, "tcStyle");
            let fill = cell.and_then(|c| {
                if let Some(fill) = child(c, NS_A, "fill") {
                    return Some(
                        fill.children()
                            .filter(Node::is_element)
                            .find_map(|f| color::paint_of(f, theme, map, None))
                            .unwrap_or(Paint::Unknown),
                    );
                }
                child(c, NS_A, "fillRef").and_then(|r| theme.style_fill(r, map))
            });
            let text = child(part, NS_A, "tcTxStyle").and_then(|t| {
                let colour = t
                    .children()
                    .filter(Node::is_element)
                    .find(|c| c.tag_name().name().ends_with("Clr"))
                    .or_else(|| {
                        child(t, NS_A, "fontRef").and_then(|f| f.children().find(Node::is_element))
                    })?;
                Some(
                    drawing_color(colour, theme, map)
                        .map_or(Paint::Unknown, |(rgb, alpha)| Paint::Color(rgb, alpha)),
                )
            });
            parts.insert(part.tag_name().name().to_owned(), (fill, text));
        }
        Self { parts }
    }
}

/// The theme, colour map, background, placeholders and text styles a slide, layout or
/// master draws with.
#[derive(Clone, Default)]
pub(super) struct Frame {
    theme: Theme,
    map: ColorMap,
    /// What the slide paints behind everything: a colour, a picture, or one that cannot be
    /// worked out.
    background: Paint,
    /// The table styles of the presentation, by their identifier.
    table_styles: BTreeMap<String, TableStyle>,
    holders: Vec<Holder>,
    title: Levels,
    body: Levels,
    other: Levels,
    width: f64,
    height: f64,
}

fn read_map(node: Option<Node<'_, '_>>) -> Option<ColorMap> {
    let node = node?;
    Some(
        node.attributes()
            .filter(|a| a.namespace().is_none())
            .map(|a| (a.name().to_owned(), a.value().to_owned()))
            .collect(),
    )
}

fn run_default(properties: Node<'_, '_>, theme: &Theme, map: Option<&ColorMap>) -> RunDefault {
    let fill = properties
        .children()
        .filter(|c| ns(*c) == NS_A)
        .find_map(|c| match c.tag_name().name() {
            "noFill" | "solidFill" | "gradFill" | "blipFill" | "pattFill" | "grpFill" => {
                color::paint_of(c, theme, map, None)
            }
            _ => None,
        });
    RunDefault {
        fill,
        size: properties
            .attribute("sz")
            .and_then(|s| s.parse::<f64>().ok()),
    }
}

/// The levels of a list style (`lstStyle`, `titleStyle`…): `defPPr`, then `lvl1pPr` to
/// `lvl9pPr`.
fn levels(list: Option<Node<'_, '_>>, theme: &Theme, map: Option<&ColorMap>) -> Levels {
    let mut out = Levels::default();
    let Some(list) = list else {
        return out;
    };
    for level in list.children().filter(|c| ns(*c) == NS_A) {
        let name = level.tag_name().name();
        let at = if name == "defPPr" {
            0
        } else if let Some(n) = name
            .strip_prefix("lvl")
            .and_then(|n| n.strip_suffix("pPr"))
            .and_then(|n| n.parse::<usize>().ok())
        {
            n.min(9)
        } else {
            continue;
        };
        if let Some(defaults) = child(level, NS_A, "defRPr") {
            out[at] = run_default(defaults, theme, map);
        }
    }
    out
}

fn over(top: &Levels, below: &Levels) -> Levels {
    let mut out = *below;
    for (slot, top) in out.iter_mut().zip(top) {
        *slot = top.or(*slot);
    }
    out
}

fn transform<'a, 'i>(node: Node<'a, 'i>) -> Option<Node<'a, 'i>> {
    node.children()
        .filter(Node::is_element)
        .find(|c| matches!(c.tag_name().name(), "spPr" | "grpSpPr" | "xfrm"))
        .and_then(|p| {
            if p.tag_name().name() == "xfrm" {
                Some(p)
            } else {
                child(p, NS_A, "xfrm")
            }
        })
}

fn pair(node: Option<Node<'_, '_>>, a: &str, b: &str) -> Option<(f64, f64)> {
    let node = node?;
    Some((
        node.attribute(a)?.parse().ok()?,
        node.attribute(b)?.parse().ok()?,
    ))
}

fn rect_of(xfrm: Node<'_, '_>) -> Option<Rect> {
    let (x, y) = pair(child(xfrm, NS_A, "off"), "x", "y")?;
    let (w, h) = pair(child(xfrm, NS_A, "ext"), "cx", "cy")?;
    Some(Rect { x, y, w, h })
}

/// The placeholder a shape fills: its type and index.
fn placeholder(shape: Node<'_, '_>) -> Option<(String, Option<String>)> {
    let ph = shape
        .children()
        .find(|c| c.is_element() && c.tag_name().name().starts_with("nv"))
        .and_then(|nv| child(nv, NS_P, "nvPr"))
        .and_then(|nv| child(nv, NS_P, "ph"))?;
    Some((
        ph.attribute("type").unwrap_or("body").to_owned(),
        ph.attribute("idx").map(str::to_owned),
    ))
}

fn family(kind: &str) -> &str {
    match kind {
        "title" | "ctrTitle" => "title",
        "body" | "subTitle" | "obj" | "chart" | "tbl" | "clipArt" | "dgm" | "media" | "pic" => {
            "body"
        }
        other => other,
    }
}

/// The background a slide, layout or master gives itself, laid over white, or `None` when
/// it gives none.
fn own_background(root: Node<'_, '_>, theme: &Theme, map: Option<&ColorMap>) -> Option<Paint> {
    let bg = child(root, NS_P, "cSld").and_then(|c| child(c, NS_P, "bg"))?;
    let paint = if let Some(properties) = child(bg, NS_P, "bgPr") {
        drawing_fill(properties, theme, map).unwrap_or(Paint::Unknown)
    } else if let Some(reference) = child(bg, NS_P, "bgRef") {
        theme.style_fill(reference, map).unwrap_or(Paint::Clear)
    } else {
        Paint::Unknown
    };
    Some(match paint {
        Paint::Color(rgb, alpha) => Paint::Color(color::mix(rgb, WHITE, alpha), 1.0),
        Paint::Clear => Paint::Color(WHITE, 1.0),
        other => other,
    })
}

/// The shapes of one slide-like part, as the layout and master below it fill them.
pub(super) struct Layers<'a, 'i> {
    pub part: Node<'a, 'i>,
    pub layout: Option<Node<'a, 'i>>,
    pub master: Option<Node<'a, 'i>>,
    pub theme: Option<Node<'a, 'i>>,
    pub presentation: Option<Node<'a, 'i>>,
    pub table_styles: Option<Node<'a, 'i>>,
}

impl Frame {
    pub fn build(layers: &Layers<'_, '_>) -> Frame {
        let theme = layers.theme.map(Theme::read).unwrap_or_default();
        let mut map = read_map(layers.master.and_then(|m| child(m, NS_P, "clrMap")))
            .or_else(|| read_map(child(layers.part, NS_P, "clrMap")))
            .unwrap_or_default();
        for over_part in [layers.layout, Some(layers.part)].into_iter().flatten() {
            if let Some(o) = child(over_part, NS_P, "clrMapOvr")
                .and_then(|o| child(o, NS_A, "overrideClrMapping"))
            {
                if let Some(m) = read_map(Some(o)) {
                    map = m;
                }
            }
        }
        let size = layers
            .presentation
            .and_then(|p| pair(child(p, NS_P, "sldSz"), "cx", "cy"))
            .unwrap_or((12_192_000.0, 6_858_000.0));
        let master = layers
            .master
            .or(Some(layers.part).filter(|p| p.tag_name().name() == "sldMaster"));
        let styles = master.and_then(|m| child(m, NS_P, "txStyles"));
        let style = |name: &str| {
            levels(
                styles.and_then(|s| child(s, NS_P, name)),
                &theme,
                Some(&map),
            )
        };
        let default_text = levels(
            layers
                .presentation
                .and_then(|p| child(p, NS_P, "defaultTextStyle")),
            &theme,
            Some(&map),
        );
        let mut frame = Frame {
            title: style("titleStyle"),
            body: style("bodyStyle"),
            other: over(&style("otherStyle"), &default_text),
            width: size.0,
            height: size.1,
            ..Frame::default()
        };
        frame.background = [Some(layers.part), layers.layout, master]
            .into_iter()
            .flatten()
            .find_map(|p| own_background(p, &theme, Some(&map)))
            .unwrap_or(Paint::Color(WHITE, 1.0));
        for style in layers
            .table_styles
            .into_iter()
            .flat_map(|t| t.children())
            .filter(|c| is(*c, NS_A, "tblStyle"))
        {
            if let Some(id) = style.attribute("styleId") {
                frame
                    .table_styles
                    .insert(id.to_owned(), TableStyle::read(style, &theme, Some(&map)));
            }
        }

        // Placeholders of the master, then those of the layout over them.
        let holders = |part: Node<'_, '_>| -> Vec<Holder> {
            shapes(part)
                .filter_map(|shape| {
                    let (kind, index) = placeholder(shape)?;
                    let list =
                        child(shape, NS_P, "txBody").and_then(|b| child(b, NS_A, "lstStyle"));
                    Some(Holder {
                        kind,
                        index,
                        rect: transform(shape).and_then(rect_of),
                        levels: levels(list, &theme, Some(&map)),
                        fill: own_fill(shape, &theme, Some(&map)),
                    })
                })
                .collect()
        };
        let mut found: Vec<Holder> = master.map(holders).unwrap_or_default();
        for holder in &mut found {
            let base = match family(&holder.kind) {
                "title" => frame.title,
                "body" => frame.body,
                _ => frame.other,
            };
            holder.levels = over(&holder.levels, &base);
        }
        if let Some(layout) = layers.layout.filter(|l| *l != layers.part) {
            let mut on_layout = holders(layout);
            for holder in &mut on_layout {
                let below = found
                    .iter()
                    .find(|m| family(&m.kind) == family(&holder.kind))
                    .cloned();
                if let Some(below) = below {
                    holder.rect = holder.rect.or(below.rect);
                    holder.fill = holder.fill.or(below.fill);
                    holder.levels = over(&holder.levels, &below.levels);
                } else {
                    holder.levels = over(&holder.levels, &frame.other);
                }
            }
            on_layout.extend(found);
            found = on_layout;
        }
        frame.theme = theme;
        frame.map = map;
        frame.holders = found;
        frame
    }

    fn holder(&self, shape: Node<'_, '_>) -> Option<&Holder> {
        let (kind, index) = placeholder(shape)?;
        self.holders
            .iter()
            .find(|h| index.is_some() && h.index == index)
            .or_else(|| self.holders.iter().find(|h| h.kind == kind))
            .or_else(|| {
                self.holders
                    .iter()
                    .find(|h| family(&h.kind) == family(&kind))
            })
    }

    /// Where a shape lands on the slide, after the groups it is in.
    fn place(&self, shape: Node<'_, '_>) -> Option<Rect> {
        let mut rect = match transform(shape).and_then(rect_of) {
            Some(rect) => rect,
            None => self.holder(shape)?.rect?,
        };
        for group in shape.ancestors().skip(1).filter(|a| is(*a, NS_P, "grpSp")) {
            let xfrm = transform(group)?;
            let own = rect_of(xfrm)?;
            let (cx, cy) = pair(child(xfrm, NS_A, "chOff"), "x", "y").unwrap_or((own.x, own.y));
            let (cw, ch) = pair(child(xfrm, NS_A, "chExt"), "cx", "cy").unwrap_or((own.w, own.h));
            let sx = if cw == 0.0 { 1.0 } else { own.w / cw };
            let sy = if ch == 0.0 { 1.0 } else { own.h / ch };
            rect = Rect {
                x: own.x + (rect.x - cx) * sx,
                y: own.y + (rect.y - cy) * sy,
                w: rect.w * sx,
                h: rect.h * sy,
            };
        }
        Some(rect)
    }

    /// Whether a shape, picture, table or group is outside the slide or has no area.
    pub fn shape_hidden(&self, shape: Node<'_, '_>) -> bool {
        let Some(rect) = self.place(shape) else {
            return false;
        };
        let name = shape.tag_name().name();
        let holds = name == "pic"
            || name == "graphicFrame"
            || shape
                .descendants()
                .any(|n| is(n, NS_A, "t") && !n.text().unwrap_or_default().trim().is_empty());
        // A line has no height, and shows nothing but itself.
        if holds && (rect.w <= 0.0 || rect.h <= 0.0) {
            return true;
        }
        let w = rect.w.max(0.0);
        let h = rect.h.max(0.0);
        rect.x + w <= 0.0 || rect.y + h <= 0.0 || rect.x >= self.width || rect.y >= self.height
    }

    /// Whether the text of a run cannot be seen. Refused when what it is drawn in, or
    /// what is behind it, cannot be worked out.
    pub fn run_hidden(&self, run: Node<'_, '_>) -> Result<bool, DriveError> {
        let Some(shape) = run
            .ancestors()
            .find(|a| ns(*a) == NS_P && matches!(a.tag_name().name(), "sp" | "graphicFrame"))
        else {
            return Ok(false);
        };
        let cell = run.ancestors().find(|a| is(*a, NS_A, "tc"));
        if let Some(cell) = cell {
            if ["hMerge", "vMerge"].iter().any(|m| {
                cell.attribute(*m)
                    .is_some_and(|v| matches!(v, "1" | "true"))
            }) {
                return Ok(true);
            }
        }
        let table = cell.map(|c| self.cell_style(c)).transpose()?;
        let paragraph = run.ancestors().find(|a| is(*a, NS_A, "p"));
        let level = paragraph
            .and_then(|p| child(p, NS_A, "pPr"))
            .and_then(|p| p.attribute("lvl"))
            .and_then(|l| l.parse::<usize>().ok())
            .map_or(1, |l| (l + 1).min(9));
        let body = run.ancestors().find(|a| a.tag_name().name() == "txBody");
        let mut look = RunDefault::default();
        let map = Some(&self.map);
        if let Some(properties) = child(run, NS_A, "rPr") {
            look = run_default(properties, &self.theme, map);
        }
        if let Some(defaults) = paragraph
            .and_then(|p| child(p, NS_A, "pPr"))
            .and_then(|p| child(p, NS_A, "defRPr"))
        {
            look = look.or(run_default(defaults, &self.theme, map));
        }
        let list = levels(
            body.and_then(|b| child(b, NS_A, "lstStyle")),
            &self.theme,
            map,
        );
        look = look.or(list[level]).or(list[0]);
        if let Some((_, text)) = table {
            look = look.or(RunDefault {
                fill: text,
                size: None,
            });
        }
        let inherited = match self.holder(shape) {
            Some(holder) => holder.levels,
            None if cell.is_some() => self.other,
            None => {
                // A shape's style may give its text a colour.
                if let Some(colour) = child(shape, NS_P, "style")
                    .and_then(|s| child(s, NS_A, "fontRef"))
                    .and_then(|f| f.children().find(Node::is_element))
                {
                    let fill = drawing_color(colour, &self.theme, map)
                        .map_or(Paint::Unknown, |(rgb, alpha)| Paint::Color(rgb, alpha));
                    look = look.or(RunDefault {
                        fill: Some(fill),
                        size: None,
                    });
                }
                self.other
            }
        };
        look = look.or(inherited[level]).or(inherited[0]);
        let scale = body
            .and_then(|b| child(b, NS_A, "bodyPr"))
            .and_then(|b| child(b, NS_A, "normAutofit"))
            .and_then(|a| a.attribute("fontScale"))
            .and_then(|s| s.parse::<f64>().ok())
            .map_or(1.0, |s| s / 100_000.0);
        if look.size.unwrap_or(1800.0) * scale < LEAST_SIZE {
            return Ok(true);
        }
        let ink = match look.fill {
            Some(Paint::Clear) => return Ok(true),
            Some(Paint::Color(_, alpha)) if alpha < LEAST_ALPHA => return Ok(true),
            Some(Paint::Color(rgb, _)) => rgb,
            Some(Paint::Picture | Paint::Unknown) => {
                return Err(refuse(TemplateRefusal::HiddenFormatting));
            }
            None => self
                .theme
                .slot(self.map.get("tx1").map_or("dk1", String::as_str))
                .ok_or_else(|| refuse(TemplateRefusal::HiddenFormatting))?,
        };
        let behind = self.behind(shape, cell, table.and_then(|t| t.0))?;
        Ok(blends(ink, behind))
    }

    /// What the table style of a cell's table paints behind its text, and the colour it
    /// gives the text: its parts that apply to the cell, the stronger over the weaker.
    fn cell_style(&self, cell: Node<'_, '_>) -> Result<(Option<Paint>, Option<Paint>), DriveError> {
        let Some(row) = cell.parent_element() else {
            return Ok((None, None));
        };
        let Some(table) = row.parent_element() else {
            return Ok((None, None));
        };
        let properties = child(table, NS_A, "tblPr");
        let Some(id) = properties
            .and_then(|p| child(p, NS_A, "tableStyleId"))
            .and_then(|i| i.text())
            .map(str::trim)
        else {
            return Ok((None, None));
        };
        let style = self
            .table_styles
            .get(id)
            .ok_or_else(|| refuse(TemplateRefusal::HiddenFormatting))?;
        let on = |name: &str| {
            properties
                .and_then(|p| p.attribute(name))
                .is_some_and(|v| matches!(v, "1" | "true"))
        };
        let rows: Vec<Node<'_, '_>> = table.children().filter(|c| is(*c, NS_A, "tr")).collect();
        let cells: Vec<Node<'_, '_>> = row.children().filter(|c| is(*c, NS_A, "tc")).collect();
        let r = rows.iter().position(|x| *x == row).unwrap_or(0);
        let c = cells.iter().position(|x| *x == cell).unwrap_or(0);
        let (last_r, last_c) = (rows.len().saturating_sub(1), cells.len().saturating_sub(1));
        let mut applied = vec!["wholeTbl"];
        if on("bandRow") {
            let skip = usize::from(on("firstRow"));
            if r >= skip {
                applied.push(if (r - skip) % 2 == 0 {
                    "band1H"
                } else {
                    "band2H"
                });
            }
        }
        if on("bandCol") {
            let skip = usize::from(on("firstCol"));
            if c >= skip {
                applied.push(if (c - skip) % 2 == 0 {
                    "band1V"
                } else {
                    "band2V"
                });
            }
        }
        let first_row = on("firstRow") && r == 0;
        let last_row = on("lastRow") && r == last_r;
        let first_col = on("firstCol") && c == 0;
        let last_col = on("lastCol") && c == last_c;
        for (yes, name) in [
            (last_col, "lastCol"),
            (first_col, "firstCol"),
            (last_row, "lastRow"),
            (first_row, "firstRow"),
            (last_row && last_col, "seCell"),
            (last_row && first_col, "swCell"),
            (first_row && last_col, "neCell"),
            (first_row && first_col, "nwCell"),
        ] {
            if yes {
                applied.push(name);
            }
        }
        let (mut fill, mut text) = (None, None);
        for name in applied {
            if let Some((f, t)) = style.parts.get(name) {
                fill = f.or(fill);
                text = t.or(text);
            }
        }
        Ok((fill, text))
    }

    /// What is behind the text of a shape or table cell, laid over the slide. Refused when
    /// it is a picture, or cannot be worked out.
    fn behind(
        &self,
        shape: Node<'_, '_>,
        cell: Option<Node<'_, '_>>,
        table_fill: Option<Paint>,
    ) -> Result<Rgb, DriveError> {
        let map = Some(&self.map);
        let fill = match cell {
            Some(cell) => child(cell, NS_A, "tcPr")
                .and_then(|p| drawing_fill(p, &self.theme, map))
                .or(table_fill),
            None => own_fill(shape, &self.theme, map)
                .or_else(|| self.holder(shape).and_then(|h| h.fill)),
        };
        let background = match self.background {
            Paint::Color(rgb, _) => Some(rgb),
            Paint::Picture => None,
            _ => return Err(refuse(TemplateRefusal::HiddenFormatting)),
        };
        match fill {
            Some(Paint::Color(rgb, alpha)) if alpha >= 1.0 => Ok(rgb),
            Some(Paint::Color(rgb, alpha)) => match background {
                Some(back) => Ok(color::mix(rgb, back, alpha)),
                None => Err(refuse(TemplateRefusal::TextOverPicture)),
            },
            Some(Paint::Clear) | None => {
                background.ok_or_else(|| refuse(TemplateRefusal::TextOverPicture))
            }
            Some(Paint::Picture) => Err(refuse(TemplateRefusal::TextOverPicture)),
            Some(Paint::Unknown) => Err(refuse(TemplateRefusal::HiddenFormatting)),
        }
    }
}

/// The shapes of a slide, layout or master, groups included.
fn shapes<'a, 'i>(part: Node<'a, 'i>) -> impl Iterator<Item = Node<'a, 'i>> {
    part.descendants()
        .filter(|n| ns(*n) == NS_P && matches!(n.tag_name().name(), "sp" | "pic" | "graphicFrame"))
}

/// Whether a shape is a placeholder: its text is the prompt shown in an empty one.
pub(super) fn is_placeholder(shape: Node<'_, '_>) -> bool {
    placeholder(shape).is_some()
}
