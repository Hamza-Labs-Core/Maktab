//! What PowerPoint shows: where each shape lands on the slide, after its groups, and the
//! colour and size its text ends up with, from the run, its paragraph, its shape, the
//! placeholder of the layout and the master, and the master's text styles.
//!
//! A shape outside the slide or without area is left out with what it holds, and so is
//! text without a fill, nearly transparent, too small to read or the colour of what is
//! behind it.

use super::color::{self, blends, drawing_color, drawing_fill, ColorMap, Rgb, Theme, WHITE};
use super::xml::{child, is, ns, NS_A, NS_P};
use roxmltree::Node;

/// The smallest text that can be read, in hundredths of a point.
const LEAST_SIZE: f64 = 300.0;
/// Text more transparent than this is not seen.
const LEAST_ALPHA: f64 = 0.1;

#[derive(Clone, Copy, Debug, PartialEq)]
enum TextFill {
    None,
    Color(Rgb, f64),
    Unknown,
}

/// What a text style says about runs at one level.
#[derive(Clone, Copy, Debug, Default)]
struct RunDefault {
    fill: Option<TextFill>,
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
    fill: Option<Behind>,
}

/// What a shape paints behind its text.
#[derive(Clone, Copy, Debug)]
enum Behind {
    /// A colour, and how opaque it is.
    Color(Rgb, f64),
    /// Nothing: the slide shows through.
    Clear,
    /// A picture or a pattern: it cannot be told.
    Unknown,
}

/// What a shape's own properties and style paint behind its text, if they say.
fn own_fill(shape: Node<'_, '_>, theme: &Theme, map: Option<&ColorMap>) -> Option<Behind> {
    let properties = child(shape, NS_P, "spPr");
    match properties.and_then(|p| drawing_fill(p, theme, map)) {
        Some(Some((rgb, alpha))) => return Some(Behind::Color(rgb, alpha)),
        Some(None) => return Some(Behind::Clear),
        None => {}
    }
    if properties.is_some_and(|p| {
        p.children().any(|c| {
            matches!(
                c.tag_name().name(),
                "blipFill" | "pattFill" | "grpFill" | "gradFill" | "solidFill"
            )
        })
    }) {
        return Some(Behind::Unknown);
    }
    let reference = child(shape, NS_P, "style").and_then(|s| child(s, NS_A, "fillRef"))?;
    if reference.attribute("idx") == Some("0") {
        return None;
    }
    Some(
        reference
            .children()
            .find(Node::is_element)
            .and_then(|c| drawing_color(c, theme, map))
            .map_or(Behind::Unknown, |(rgb, _)| Behind::Color(rgb, 1.0)),
    )
}

/// The theme, colour map, background, placeholders and text styles a slide, layout or
/// master draws with.
#[derive(Clone, Default)]
pub(super) struct Frame {
    theme: Theme,
    map: ColorMap,
    /// `None` when it cannot be told (a picture or a pattern).
    background: Option<Rgb>,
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
            "noFill" => Some(TextFill::None),
            "solidFill" | "gradFill" | "blipFill" | "pattFill" => {
                Some(match drawing_fill(properties, theme, map) {
                    Some(Some((rgb, alpha))) => TextFill::Color(rgb, alpha),
                    Some(None) => TextFill::None,
                    None => TextFill::Unknown,
                })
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

/// The background a slide, layout or master gives itself: `Some(None)` when it cannot be
/// told, `None` when it gives none.
fn own_background(
    root: Node<'_, '_>,
    theme: &Theme,
    map: Option<&ColorMap>,
) -> Option<Option<Rgb>> {
    let bg = child(root, NS_P, "cSld").and_then(|c| child(c, NS_P, "bg"))?;
    if let Some(properties) = child(bg, NS_P, "bgPr") {
        return Some(match drawing_fill(properties, theme, map) {
            Some(Some((rgb, alpha))) => Some(color::mix(rgb, WHITE, alpha)),
            Some(None) => Some(WHITE),
            None => None,
        });
    }
    if let Some(reference) = child(bg, NS_P, "bgRef") {
        // The theme's background fills are seldom plain: only the colour of the reference is
        // known, so it is trusted only for the first, plain, fill.
        let plain = reference.attribute("idx") == Some("1001");
        return Some(
            reference
                .children()
                .find(Node::is_element)
                .and_then(|c| drawing_color(c, theme, map))
                .filter(|_| plain)
                .map(|(rgb, _)| rgb),
        );
    }
    Some(None)
}

/// The shapes of one slide-like part, as the layout and master below it fill them.
pub(super) struct Layers<'a, 'i> {
    pub part: Node<'a, 'i>,
    pub layout: Option<Node<'a, 'i>>,
    pub master: Option<Node<'a, 'i>>,
    pub theme: Option<Node<'a, 'i>>,
    pub presentation: Option<Node<'a, 'i>>,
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
            .unwrap_or(Some(WHITE));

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

    /// Whether the text of a run cannot be seen.
    pub fn run_hidden(&self, run: Node<'_, '_>) -> bool {
        let Some(shape) = run
            .ancestors()
            .find(|a| ns(*a) == NS_P && matches!(a.tag_name().name(), "sp" | "graphicFrame"))
        else {
            return false;
        };
        let cell = run.ancestors().find(|a| is(*a, NS_A, "tc"));
        if let Some(cell) = cell {
            if ["hMerge", "vMerge"].iter().any(|m| {
                cell.attribute(*m)
                    .is_some_and(|v| matches!(v, "1" | "true"))
            }) {
                return true;
            }
        }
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
        let inherited = match self.holder(shape) {
            Some(holder) => holder.levels,
            None if cell.is_some() => self.other,
            None => {
                // A shape's style may give its text a colour.
                if let Some((rgb, alpha)) = child(shape, NS_P, "style")
                    .and_then(|s| child(s, NS_A, "fontRef"))
                    .and_then(|f| f.children().find(Node::is_element))
                    .and_then(|c| drawing_color(c, &self.theme, map))
                {
                    look = look.or(RunDefault {
                        fill: Some(TextFill::Color(rgb, alpha)),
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
            return true;
        }
        let ink = match look.fill {
            Some(TextFill::None) => return true,
            Some(TextFill::Color(_, alpha)) if alpha < LEAST_ALPHA => return true,
            Some(TextFill::Color(rgb, _)) => rgb,
            Some(TextFill::Unknown) => return false,
            None => self
                .theme
                .slot(self.map.get("tx1").map_or("dk1", String::as_str))
                .unwrap_or(color::BLACK),
        };
        match self.behind(shape, cell) {
            Some(background) => blends(ink, background),
            None => false,
        }
    }

    /// What is behind the text of a shape or table cell, when it can be told.
    fn behind(&self, shape: Node<'_, '_>, cell: Option<Node<'_, '_>>) -> Option<Rgb> {
        let map = Some(&self.map);
        if let Some(cell) = cell {
            let properties = child(cell, NS_A, "tcPr");
            return match properties.and_then(|p| drawing_fill(p, &self.theme, map)) {
                Some(Some((rgb, alpha))) => Some(color::mix(rgb, self.background?, alpha)),
                Some(None) => self.background,
                // A table style fills most cells: nothing is judged there.
                None => None,
            };
        }
        let fill =
            own_fill(shape, &self.theme, map).or_else(|| self.holder(shape).and_then(|h| h.fill));
        match fill {
            Some(Behind::Color(rgb, alpha)) => Some(color::mix(rgb, self.background?, alpha)),
            Some(Behind::Clear) | None => self.background,
            Some(Behind::Unknown) => None,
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
