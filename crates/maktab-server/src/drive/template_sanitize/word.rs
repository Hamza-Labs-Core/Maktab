//! What Word shows: the formatting a run ends up with, after document defaults, the table
//! style and the condition of its cell, the paragraph style, the character style and its
//! own properties; and where a paragraph, row, cell or picture is placed.
//!
//! Text is left out of a template when Word would not draw it where a reader sees it: hidden,
//! too small or squeezed to read, the colour of what is behind it, without a fill, outside
//! the page, cut off by a row of fixed height, or covered by a merged cell.

use super::color::{self, blends, drawing_color, drawing_fill, Rgb, Theme, BLACK, WHITE};
use super::xml::{child, is, ns, on_off, NS_A, NS_MS_OFFICE, NS_W, NS_WP, NS_WPG, NS_WPS};
use super::{invalid, refuse};
use crate::drive::DriveError;
use maktab_protocol::drive::TemplateRefusal;
use roxmltree::Node;
use std::collections::{BTreeMap, BTreeSet};

/// The ways Word hides text: switched off, and the paragraph mark that joins two paragraphs
/// into one. Text hidden only in the web layout (`webHidden`) is printed and shown on the
/// page, like the page numbers of a table of contents.
const HIDING: [&str; 2] = ["vanish", "specVanish"];

/// The smallest text that can be read, in points, and the narrowest scale, in percent.
const LEAST_SIZE: f64 = 3.0;
const LEAST_SCALE: f64 = 15.0;
/// Text raised or lowered by more than this, in points, leaves its line.
const MOST_RAISE: f64 = 72.0;
/// Below this, in EMU, a picture is a dot.
const LEAST_EXTENT: i64 = 12_700;
const EMU_PER_TWIP: i64 = 635;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Paint {
    Auto,
    Color(Rgb),
    /// A colour that cannot be worked out: nothing is judged by it.
    Unknown,
}

/// What a text fill of Word 2010 does.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Fill {
    None,
    Color(Rgb, f64),
    Unknown,
}

/// The run properties that decide whether text is seen. `None` is "not said here".
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct RunLook {
    hides: [Option<bool>; 2],
    color: Option<Paint>,
    fill: Option<Fill>,
    /// Half-points.
    size: Option<f64>,
    scale: Option<f64>,
    /// Half-points.
    position: Option<f64>,
    /// Twips.
    spacing: Option<f64>,
    highlight: Option<Option<Rgb>>,
    shade: Option<Option<Rgb>>,
}

impl RunLook {
    /// Lay `top` over `self`: what `top` says wins.
    fn over(mut self, top: &RunLook) -> RunLook {
        for (slot, hide) in self.hides.iter_mut().zip(top.hides) {
            *slot = hide.or(*slot);
        }
        self.color = top.color.or(self.color);
        self.fill = top.fill.or(self.fill);
        self.size = top.size.or(self.size);
        self.scale = top.scale.or(self.scale);
        self.position = top.position.or(self.position);
        self.spacing = top.spacing.or(self.spacing);
        self.highlight = top.highlight.or(self.highlight);
        self.shade = top.shade.or(self.shade);
        self
    }

    fn hidden(&self) -> bool {
        self.hides.contains(&Some(true))
    }
}

/// Paragraph properties that decide where its text is.
#[derive(Clone, Copy, Debug, Default)]
struct ParLook {
    shade: Option<Option<Rgb>>,
    off_page: Option<bool>,
}

impl ParLook {
    fn over(self, top: &ParLook) -> ParLook {
        ParLook {
            shade: top.shade.or(self.shade),
            off_page: top.off_page.or(self.off_page),
        }
    }
}

/// What a table style sets for the cells one condition applies to.
#[derive(Clone, Copy, Debug, Default)]
struct Condition {
    run: RunLook,
    cell_shade: Option<Option<Rgb>>,
    par: ParLook,
}

impl Condition {
    fn over(self, top: &Condition) -> Condition {
        Condition {
            run: self.run.over(&top.run),
            cell_shade: top.cell_shade.or(self.cell_shade),
            par: self.par.over(&top.par),
        }
    }
}

#[derive(Clone, Default)]
struct Style {
    based_on: Option<String>,
    next: Option<String>,
    link: Option<String>,
    shown: bool,
    run: RunLook,
    par: ParLook,
    /// The whole table, then each condition (`firstRow`, `band1Horz`…).
    table: BTreeMap<String, Condition>,
}

/// The page: size and margins in twips.
#[derive(Clone, Copy, Debug)]
struct Page {
    width: f64,
    height: f64,
    left: f64,
    top: f64,
}

impl Default for Page {
    fn default() -> Self {
        Self {
            width: 12_240.0,
            height: 15_840.0,
            left: 1_440.0,
            top: 1_440.0,
        }
    }
}

/// Where a run sits: what its cell and paragraph give it, and whether its place is seen.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Place {
    table: RunLook,
    paragraph: RunLook,
    par_shade: Option<Rgb>,
    cell_shade: Option<Rgb>,
    /// The height of a row of fixed height, in twips.
    row_exact: Option<f64>,
    /// Outside the page, in a hidden table, or covered by a merged cell.
    unseen: bool,
    /// The colour a shape gives the text in its text box, when the text has none.
    ink: Option<Rgb>,
}

/// The styles, theme and page of a Word document, and which styles, lists and fonts the
/// content that stays uses.
#[derive(Default)]
pub(super) struct Word {
    styles: BTreeMap<String, Style>,
    defaults: BTreeMap<String, String>,
    base: RunLook,
    base_par: ParLook,
    /// Styles that hide text in the copy Word 2007 reads.
    effects_hide: BTreeSet<String>,
    theme: Theme,
    page: Page,
    background: Option<Rgb>,
    pub used_styles: BTreeSet<String>,
    pub used_lists: BTreeSet<String>,
    pub used_fonts: BTreeSet<String>,
    kept_styles: Option<BTreeSet<String>>,
}

fn val<'a>(node: Node<'a, '_>) -> Option<&'a str> {
    node.attribute((NS_W, "val"))
}

fn number(node: Node<'_, '_>, name: &str) -> Result<Option<f64>, DriveError> {
    node.attribute((NS_W, name))
        .map(|v| v.trim().parse::<f64>().map_err(|_| invalid()))
        .transpose()
}

/// A Word toggle is on when it is present without a value.
fn emu(node: Node<'_, '_>, name: &str) -> Result<f64, DriveError> {
    node.attribute(name)
        .ok_or_else(invalid)?
        .trim()
        .parse::<f64>()
        .map_err(|_| invalid())
}

pub(super) fn toggle(node: Node<'_, '_>) -> Result<bool, DriveError> {
    val(node).map_or(Ok(true), on_off)
}

fn byte(value: Option<&str>) -> Option<f64> {
    value
        .and_then(|v| u8::from_str_radix(v, 16).ok())
        .map(|v| f64::from(v) / 255.0)
}

impl Word {
    /// Read the document's styles, theme and page size.
    pub fn read(
        styles: Option<Node<'_, '_>>,
        effects: Option<Node<'_, '_>>,
        theme: Option<Node<'_, '_>>,
        document: Node<'_, '_>,
    ) -> Result<Self, DriveError> {
        let mut out = Self {
            theme: theme.map(Theme::read).unwrap_or_default(),
            ..Self::default()
        };
        if let Some(body) = child(document, NS_W, "body") {
            for section in body.descendants().filter(|n| is(*n, NS_W, "sectPr")) {
                if let Some(size) = child(section, NS_W, "pgSz") {
                    out.page.width = out.page.width.max(number(size, "w")?.unwrap_or(0.0));
                    out.page.height = out.page.height.max(number(size, "h")?.unwrap_or(0.0));
                }
                if let Some(margin) = child(section, NS_W, "pgMar") {
                    out.page.left = number(margin, "left")?.unwrap_or(out.page.left);
                    out.page.top = number(margin, "top")?.unwrap_or(out.page.top);
                }
            }
        }
        if let Some(background) = child(document, NS_W, "background") {
            out.background = out.paint(background, "color")?.and_then(|p| match p {
                Paint::Color(rgb) => Some(rgb),
                _ => None,
            });
        }
        if let Some(root) = styles {
            out.read_styles(root)?;
        }
        if let Some(root) = effects {
            let mut other = Self {
                theme: out.theme.clone(),
                ..Self::default()
            };
            other.read_styles(root)?;
            for id in other.styles.keys() {
                if other.chain(Some(id), "paragraph").0.hidden() {
                    out.effects_hide.insert(id.clone());
                }
            }
        }
        Ok(out)
    }

    fn read_styles(&mut self, root: Node<'_, '_>) -> Result<(), DriveError> {
        if let Some(defaults) = child(root, NS_W, "docDefaults") {
            if let Some(run) = child(defaults, NS_W, "rPrDefault") {
                self.base = self.run_look(child(run, NS_W, "rPr"))?;
            }
            if let Some(par) = child(defaults, NS_W, "pPrDefault") {
                self.base_par = self.par_look(child(par, NS_W, "pPr"))?;
            }
        }
        for style in root.children().filter(|c| is(*c, NS_W, "style")) {
            let Some(id) = style.attribute((NS_W, "styleId")) else {
                continue;
            };
            let mut entry = Style {
                based_on: child(style, NS_W, "basedOn")
                    .and_then(val)
                    .map(str::to_owned),
                next: child(style, NS_W, "next").and_then(val).map(str::to_owned),
                link: child(style, NS_W, "link").and_then(val).map(str::to_owned),
                shown: child(style, NS_W, "qFormat").map_or(Ok(false), toggle)?,
                run: self.run_look(child(style, NS_W, "rPr"))?,
                par: self.par_look(child(style, NS_W, "pPr"))?,
                table: BTreeMap::new(),
            };
            let whole = Condition {
                run: entry.run,
                cell_shade: self.cell_shade(child(style, NS_W, "tcPr"))?,
                par: entry.par,
            };
            entry.table.insert(String::from("wholeTable"), whole);
            for part in style.children().filter(|c| is(*c, NS_W, "tblStylePr")) {
                let kind = part.attribute((NS_W, "type")).ok_or_else(invalid)?;
                let condition = Condition {
                    run: self.run_look(child(part, NS_W, "rPr"))?,
                    cell_shade: self.cell_shade(child(part, NS_W, "tcPr"))?,
                    par: self.par_look(child(part, NS_W, "pPr"))?,
                };
                entry.table.insert(kind.to_owned(), condition);
            }
            if style
                .attribute((NS_W, "default"))
                .map_or(Ok(false), on_off)?
            {
                let kind = style.attribute((NS_W, "type")).unwrap_or("paragraph");
                self.defaults.insert(kind.to_owned(), id.to_owned());
            }
            self.styles.insert(id.to_owned(), entry);
        }
        Ok(())
    }

    /// A colour attribute with its theme colour, tint and shade.
    fn paint(&self, node: Node<'_, '_>, name: &str) -> Result<Option<Paint>, DriveError> {
        // `w:color` names its colour `val`, shading and backgrounds `color` and `fill`.
        let theme_name = match name {
            "fill" => "themeFill",
            _ => "themeColor",
        };
        let (tint, shade) = match name {
            "fill" => ("themeFillTint", "themeFillShade"),
            _ => ("themeTint", "themeShade"),
        };
        if let Some(slot) = node.attribute((NS_W, theme_name)) {
            let Some(mut rgb) = self.theme.slot(slot) else {
                return Ok(Some(Paint::Unknown));
            };
            if let Some(t) = byte(node.attribute((NS_W, tint))) {
                rgb = color::mix(rgb, WHITE, t);
            }
            if let Some(s) = byte(node.attribute((NS_W, shade))) {
                rgb = color::mix(rgb, BLACK, s);
            }
            return Ok(Some(Paint::Color(rgb)));
        }
        Ok(match node.attribute((NS_W, name)) {
            None => None,
            Some(v) if v.eq_ignore_ascii_case("auto") => Some(Paint::Auto),
            Some(v) => Some(color::hex(v).map_or(Paint::Unknown, Paint::Color)),
        })
    }

    /// The colour a shading paints, or `None` for none.
    fn shading(&self, shd: Node<'_, '_>) -> Result<Option<Rgb>, DriveError> {
        let pattern = val(shd).unwrap_or("clear");
        let fill = match self.paint(shd, "fill")? {
            Some(Paint::Color(rgb)) => Some(rgb),
            _ => None,
        };
        let ink = match self.paint(shd, "color")? {
            Some(Paint::Color(rgb)) => rgb,
            _ => BLACK,
        };
        Ok(match pattern {
            "nil" => None,
            "clear" => fill,
            "solid" => Some(ink),
            other => {
                let share = other
                    .strip_prefix("pct")
                    .and_then(|p| p.parse::<f64>().ok())
                    .map_or(0.5, |p| p / 100.0);
                Some(color::mix(ink, fill.unwrap_or(WHITE), share))
            }
        })
    }

    fn cell_shade(
        &self,
        properties: Option<Node<'_, '_>>,
    ) -> Result<Option<Option<Rgb>>, DriveError> {
        properties
            .and_then(|p| child(p, NS_W, "shd"))
            .map(|shd| self.shading(shd))
            .transpose()
    }

    fn run_look(&self, properties: Option<Node<'_, '_>>) -> Result<RunLook, DriveError> {
        let mut look = RunLook::default();
        let Some(properties) = properties else {
            return Ok(look);
        };
        for item in properties.children().filter(Node::is_element) {
            if ns(item).starts_with(NS_MS_OFFICE) {
                if item.tag_name().name() == "textFill" {
                    look.fill = Some(self.text_fill(item));
                }
                continue;
            }
            if ns(item) != NS_W {
                continue;
            }
            let name = item.tag_name().name();
            if let Some(slot) = HIDING.iter().position(|h| *h == name) {
                // Twice in one list: any of them hides.
                let hidden = toggle(item)?;
                look.hides[slot] = Some(look.hides[slot].unwrap_or(false) || hidden);
                continue;
            }
            match name {
                "color" => look.color = self.paint(item, "val")?,
                "sz" | "szCs" => {
                    // The smaller of the two sizes: a reader may see either script.
                    if let Some(size) = number(item, "val")? {
                        look.size = Some(look.size.map_or(size, |s: f64| s.min(size)));
                    }
                }
                "w" => look.scale = number(item, "val")?,
                "position" => look.position = number(item, "val")?,
                "spacing" => look.spacing = number(item, "val")?,
                "highlight" => {
                    look.highlight = Some(match val(item).unwrap_or("none") {
                        "none" => None,
                        name => Some(highlight(name).ok_or_else(invalid)?),
                    });
                }
                "shd" => look.shade = Some(self.shading(item)?),
                _ => {}
            }
        }
        Ok(look)
    }

    fn text_fill(&self, fill: Node<'_, '_>) -> Fill {
        let Some(inner) = fill.children().find(Node::is_element) else {
            return Fill::Unknown;
        };
        match inner.tag_name().name() {
            "noFill" => Fill::None,
            "solidFill" => {
                let Some(value) = inner.children().find(Node::is_element) else {
                    return Fill::Unknown;
                };
                // The same colour elements as DrawingML, in Word's own namespace.
                drawing_color(value, &self.theme, None)
                    .map_or(Fill::Unknown, |(rgb, alpha)| Fill::Color(rgb, alpha))
            }
            _ => Fill::Unknown,
        }
    }

    fn par_look(&self, properties: Option<Node<'_, '_>>) -> Result<ParLook, DriveError> {
        let mut look = ParLook::default();
        let Some(properties) = properties else {
            return Ok(look);
        };
        if let Some(shd) = child(properties, NS_W, "shd") {
            look.shade = Some(self.shading(shd)?);
        }
        if let Some(frame) = child(properties, NS_W, "framePr") {
            look.off_page = Some(self.frame_off_page(frame)?);
        }
        if let Some(indent) = child(properties, NS_W, "ind") {
            let mut off = false;
            for side in ["left", "start", "right", "end"] {
                if let Some(v) = number(indent, side)? {
                    off |= v.abs() >= self.page.width;
                }
            }
            if off {
                look.off_page = Some(true);
            }
        }
        Ok(look)
    }

    /// Whether a frame is placed outside the page, or is too small to show anything.
    fn frame_off_page(&self, frame: Node<'_, '_>) -> Result<bool, DriveError> {
        let width = number(frame, "w")?.unwrap_or(0.0);
        let height = number(frame, "h")?.unwrap_or(0.0);
        let exact = frame.attribute((NS_W, "hRule")) == Some("exact");
        if (width > 0.0 && width < 20.0 * LEAST_SIZE) || (exact && height < 20.0 * LEAST_SIZE) {
            return Ok(true);
        }
        let place = |offset: Option<f64>,
                     aligned: bool,
                     anchor: Option<&str>,
                     margin: f64,
                     size: f64,
                     page: f64| {
            if aligned {
                return false;
            }
            let Some(offset) = offset else { return false };
            let start = match anchor {
                Some("page") => offset,
                _ => margin + offset,
            };
            start + size.max(0.0) <= 0.0 || start >= page
        };
        Ok(place(
            number(frame, "x")?,
            frame.attribute((NS_W, "xAlign")).is_some(),
            frame.attribute((NS_W, "hAnchor")),
            self.page.left,
            width,
            self.page.width,
        ) || place(
            number(frame, "y")?,
            frame.attribute((NS_W, "yAlign")).is_some(),
            frame.attribute((NS_W, "vAnchor")),
            self.page.top,
            height,
            self.page.height,
        ))
    }

    /// A style and those it is based on, nearest last: their run and paragraph looks.
    fn chain(&self, style: Option<&str>, kind: &str) -> (RunLook, ParLook) {
        let mut ids = Vec::new();
        // A style Word does not know falls back to the default of its kind.
        let mut at = style
            .filter(|id| self.styles.contains_key(*id))
            .or(self.defaults.get(kind).map(String::as_str));
        while let Some(id) = at {
            if ids.contains(&id) || ids.len() > self.styles.len() {
                break;
            }
            ids.push(id);
            at = self.styles.get(id).and_then(|s| s.based_on.as_deref());
        }
        let mut run = RunLook::default();
        let mut par = ParLook::default();
        for id in ids.iter().rev() {
            if let Some(style) = self.styles.get(*id) {
                run = run.over(&style.run);
                par = par.over(&style.par);
            }
        }
        if style.is_some_and(|id| self.effects_hide.contains(id)) {
            run.hides[0] = Some(true);
        }
        (run, par)
    }

    fn style_of<'a>(&self, properties: Option<Node<'a, '_>>, name: &str) -> Option<&'a str> {
        properties.and_then(|p| child(p, NS_W, name)).and_then(val)
    }

    /// The place of a paragraph's runs.
    pub fn paragraph(
        &mut self,
        paragraph: Node<'_, '_>,
        mut place: Place,
    ) -> Result<Place, DriveError> {
        let properties = child(paragraph, NS_W, "pPr");
        let style = self.style_of(properties, "pStyle");
        let (run, par) = self.chain(style, "paragraph");
        let par = self.base_par.over(&par).over(&self.par_look(properties)?);
        place.paragraph = run;
        if let Some(Some(shade)) = par.shade {
            place.par_shade = Some(shade);
        }
        if par.off_page == Some(true) {
            place.unseen = true;
        }
        Ok(place)
    }

    /// The place of a table's cells, before each row and cell says more.
    pub fn table(&self, table: Node<'_, '_>, mut place: Place) -> Place {
        let properties = child(table, NS_W, "tblPr");
        let style = self.style_of(properties, "tblStyle");
        let (run, _) = self.chain(style, "table");
        if run.hidden() {
            // A nested table stays inside the hidden one.
            place.unseen = true;
        }
        place
    }

    pub fn row(&self, row: Node<'_, '_>, mut place: Place) -> Result<Place, DriveError> {
        if let Some(height) = child(row, NS_W, "trPr").and_then(|p| child(p, NS_W, "trHeight")) {
            if height.attribute((NS_W, "hRule")) == Some("exact") {
                place.row_exact = Some(number(height, "val")?.unwrap_or(0.0));
            }
        }
        Ok(place)
    }

    /// The place of a cell: the conditions of the table style that apply to it, its
    /// shading, and whether a merge covers it.
    pub fn cell(&self, cell: Node<'_, '_>, mut place: Place) -> Result<Place, DriveError> {
        let properties = child(cell, NS_W, "tcPr");
        if let Some(properties) = properties {
            for merge in ["vMerge", "hMerge"] {
                if let Some(m) = child(properties, NS_W, merge) {
                    if val(m) != Some("restart") {
                        place.unseen = true;
                    }
                }
            }
        }
        let Some(row) = cell.ancestors().skip(1).find(|n| is(*n, NS_W, "tr")) else {
            return Err(invalid());
        };
        let Some(table) = row.ancestors().skip(1).find(|n| is(*n, NS_W, "tbl")) else {
            return Err(invalid());
        };
        let rows: Vec<Node<'_, '_>> = table
            .descendants()
            .filter(|n| {
                is(*n, NS_W, "tr")
                    && n.ancestors().skip(1).find(|a| is(*a, NS_W, "tbl")) == Some(table)
            })
            .collect();
        let row_at = rows.iter().position(|r| *r == row).unwrap_or(0);
        let cells: Vec<Node<'_, '_>> = row
            .descendants()
            .filter(|n| {
                is(*n, NS_W, "tc")
                    && n.ancestors().skip(1).find(|a| is(*a, NS_W, "tr")) == Some(row)
            })
            .collect();
        let cell_at = cells.iter().position(|c| *c == cell).unwrap_or(0);
        let table_properties = child(table, NS_W, "tblPr");
        let look = table_properties.and_then(|p| child(p, NS_W, "tblLook"));
        let on = |name: &str, bit: u32, default: bool| -> bool {
            let Some(look) = look else { return default };
            if let Some(v) = look.attribute((NS_W, name)) {
                return on_off(v).unwrap_or(true);
            }
            look.attribute((NS_W, "val"))
                .and_then(|v| u32::from_str_radix(v, 16).ok())
                .map_or(default, |v| v & bit != 0)
        };
        let first_row = on("firstRow", 0x0020, true);
        let last_row = on("lastRow", 0x0040, false);
        let first_col = on("firstColumn", 0x0080, true);
        let last_col = on("lastColumn", 0x0100, false);
        let row_bands = !on("noHBand", 0x0200, false);
        let col_bands = !on("noVBand", 0x0400, true);

        let style = self.style_of(table_properties, "tblStyle");
        let mut ids = Vec::new();
        let mut at = style
            .filter(|id| self.styles.contains_key(*id))
            .or(self.defaults.get("table").map(String::as_str));
        while let Some(id) = at {
            if ids.contains(&id) || ids.len() > self.styles.len() {
                break;
            }
            ids.push(id);
            at = self.styles.get(id).and_then(|s| s.based_on.as_deref());
        }
        let is_first_row = first_row && row_at == 0;
        let is_last_row = last_row && row_at + 1 == rows.len();
        let is_first_col = first_col && cell_at == 0;
        let is_last_col = last_col && cell_at + 1 == cells.len();
        let band_row = row_at - usize::from(first_row && row_at > 0);
        let band_col = cell_at - usize::from(first_col && cell_at > 0);
        let mut kinds = vec!["wholeTable"];
        if col_bands && !is_first_col && !is_last_col {
            kinds.push(if band_col % 2 == 0 {
                "band1Vert"
            } else {
                "band2Vert"
            });
        }
        if row_bands && !is_first_row && !is_last_row {
            kinds.push(if band_row % 2 == 0 {
                "band1Horz"
            } else {
                "band2Horz"
            });
        }
        if is_first_col {
            kinds.push("firstCol");
        }
        if is_last_col {
            kinds.push("lastCol");
        }
        if is_first_row {
            kinds.push("firstRow");
        }
        if is_last_row {
            kinds.push("lastRow");
        }
        match (is_first_row, is_last_row, is_first_col, is_last_col) {
            (true, _, true, _) => kinds.push("nwCell"),
            (true, _, _, true) => kinds.push("neCell"),
            (_, true, true, _) => kinds.push("swCell"),
            (_, true, _, true) => kinds.push("seCell"),
            _ => {}
        }
        let mut condition = Condition::default();
        for id in ids.iter().rev() {
            if let Some(style) = self.styles.get(*id) {
                for kind in &kinds {
                    if let Some(c) = style.table.get(*kind) {
                        condition = condition.over(c);
                    }
                }
            }
        }
        place.table = condition.run;
        let shade = match self.cell_shade(properties)? {
            Some(direct) => direct,
            None => condition
                .cell_shade
                .flatten()
                .or_else(|| self.table_shade(table_properties)),
        };
        if shade.is_some() {
            place.cell_shade = shade;
        }
        if let Some(Some(par)) = condition.par.shade {
            place.par_shade = Some(par);
        }
        // A column of fixed width too narrow for a letter.
        let fixed = table_properties
            .and_then(|p| child(p, NS_W, "tblLayout"))
            .and_then(|l| l.attribute((NS_W, "type")))
            == Some("fixed");
        if fixed {
            if let Some(width) = properties.and_then(|p| child(p, NS_W, "tcW")) {
                let kind = width.attribute((NS_W, "type")).unwrap_or("dxa");
                if kind == "dxa" && number(width, "w")?.is_some_and(|w| w < 20.0 * LEAST_SIZE) {
                    place.unseen = true;
                }
            }
        }
        Ok(place)
    }

    fn table_shade(&self, properties: Option<Node<'_, '_>>) -> Option<Rgb> {
        properties
            .and_then(|p| child(p, NS_W, "shd"))
            .and_then(|s| self.shading(s).ok().flatten())
    }

    /// Whether Word would not show the text of a run.
    pub fn run_hidden(&mut self, run: Node<'_, '_>, place: Place) -> Result<bool, DriveError> {
        if place.unseen {
            return Ok(true);
        }
        let properties = child(run, NS_W, "rPr");
        let direct = self.run_look(properties)?;
        if direct.hidden() {
            return Ok(true);
        }
        let (character, _) = self.chain(self.style_of(properties, "rStyle"), "character");
        let below = self
            .base
            .over(&place.table)
            .over(&place.paragraph)
            .over(&character);
        // Shown on purpose where a style hides it.
        if direct.hides[0] != Some(false) && below.hidden() {
            return Ok(true);
        }
        let look = below.over(&direct);
        let size = look.size.unwrap_or(20.0) / 2.0;
        let scale = look.scale.unwrap_or(100.0);
        if size < LEAST_SIZE || scale < LEAST_SCALE {
            return Ok(true);
        }
        if look.position.is_some_and(|p| (p / 2.0).abs() > MOST_RAISE) {
            return Ok(true);
        }
        if look.spacing.is_some_and(|s| s / 20.0 < -0.6 * size) {
            return Ok(true);
        }
        if place.row_exact.is_some_and(|h| h < size * 20.0 * 0.6) {
            return Ok(true);
        }
        let ink = match look.fill {
            Some(Fill::None) => return Ok(true),
            Some(Fill::Color(_, alpha)) if alpha < 0.1 => return Ok(true),
            Some(Fill::Color(rgb, _)) => Some(rgb),
            Some(Fill::Unknown) => None,
            None => match look.color {
                Some(Paint::Color(rgb)) => Some(rgb),
                None => place.ink,
                _ => None,
            },
        };
        let Some(ink) = ink else {
            return Ok(false);
        };
        let behind = look
            .highlight
            .flatten()
            .or(look.shade.flatten())
            .or(place.par_shade)
            .or(place.cell_shade);
        Ok(match behind {
            Some(background) => blends(ink, background),
            // The page colour is shown on screen but not printed: text must show on both.
            None => blends(ink, WHITE) || self.background.is_some_and(|b| blends(ink, b)),
        })
    }

    /// Where the text of a shape's text box sits, or `None` when the shape can't be seen:
    /// too small, or outside the group it belongs to. A text box whose text may not fit is
    /// refused, since Word cuts off what does not fit; so is one over a picture or a
    /// pattern, which nothing here can judge text against.
    pub fn shape(&self, shape: Node<'_, '_>) -> Result<Option<Place>, DriveError> {
        let properties = child(shape, NS_WPS, "spPr");
        let frame = properties.and_then(|p| child(p, NS_A, "xfrm"));
        let text = child(shape, NS_WPS, "txbx").and_then(|t| child(t, NS_W, "txbxContent"));
        let (mut width, mut height) = match frame.and_then(|f| child(f, NS_A, "ext")) {
            Some(ext) => (emu(ext, "cx")?, emu(ext, "cy")?),
            None => (f64::MAX, f64::MAX),
        };
        // Each group a shape is in scales what it holds, and draws what lies inside it.
        let mut inner = shape;
        let mut place = frame.map(|f| (f, width, height));
        for group in shape
            .ancestors()
            .skip(1)
            .filter(|a| is(*a, NS_WPG, "grpSp") || is(*a, NS_WPG, "wgp"))
        {
            let Some(group_frame) =
                child(group, NS_WPG, "grpSpPr").and_then(|p| child(p, NS_A, "xfrm"))
            else {
                continue;
            };
            let ext = child(group_frame, NS_A, "ext");
            let child_ext = child(group_frame, NS_A, "chExt");
            let child_off = child(group_frame, NS_A, "chOff");
            if let (Some(ext), Some(child_ext)) = (ext, child_ext) {
                let (cx, cy) = (emu(child_ext, "cx")?, emu(child_ext, "cy")?);
                if cx > 0.0 {
                    width *= emu(ext, "cx")? / cx;
                }
                if cy > 0.0 {
                    height *= emu(ext, "cy")? / cy;
                }
                // The shape right inside this group must overlap what the group draws.
                if let (Some((own, w, h)), Some(child_off)) = (place, child_off) {
                    if inner.parent_element() == Some(group) {
                        if let Some(off) = child(own, NS_A, "off") {
                            let (x, y) = (emu(off, "x")?, emu(off, "y")?);
                            let (x0, y0) = (emu(child_off, "x")?, emu(child_off, "y")?);
                            if x + w <= x0 || y + h <= y0 || x >= x0 + cx || y >= y0 + cy {
                                return Ok(None);
                            }
                        }
                    }
                }
            }
            inner = group;
            place = child(group, NS_WPG, "grpSpPr")
                .and_then(|p| child(p, NS_A, "xfrm"))
                .and_then(|f| {
                    let ext = child(f, NS_A, "ext")?;
                    Some((f, emu(ext, "cx").ok()?, emu(ext, "cy").ok()?))
                });
        }
        let Some(text) = text else {
            return Ok(Some(Place::default()));
        };
        if width < LEAST_EXTENT as f64 || height < LEAST_EXTENT as f64 {
            return Ok(None);
        }
        let theme = &self.theme;
        let mut out = Place::default();
        match properties.and_then(|p| drawing_fill(p, theme, None)) {
            Some(Some((rgb, alpha))) => {
                out.cell_shade = Some(color::mix(rgb, self.background.unwrap_or(WHITE), alpha));
            }
            Some(None) => {}
            None if properties.is_some_and(|p| {
                p.children().any(|c| {
                    matches!(
                        c.tag_name().name(),
                        "blipFill" | "pattFill" | "grpFill" | "gradFill" | "solidFill"
                    )
                })
            }) =>
            {
                return Err(refuse(TemplateRefusal::TextBox));
            }
            None => {
                let reference =
                    child(shape, NS_WPS, "style").and_then(|s| child(s, NS_A, "fillRef"));
                if let Some(reference) = reference.filter(|r| r.attribute("idx") != Some("0")) {
                    let rgb = reference
                        .children()
                        .find(Node::is_element)
                        .and_then(|c| drawing_color(c, theme, None))
                        .ok_or_else(|| refuse(TemplateRefusal::TextBox))?;
                    out.cell_shade = Some(rgb.0);
                }
            }
        }
        out.ink = child(shape, NS_WPS, "style")
            .and_then(|s| child(s, NS_A, "fontRef"))
            .and_then(|f| f.children().find(Node::is_element))
            .and_then(|c| drawing_color(c, theme, None))
            .map(|(rgb, _)| rgb);

        let body = child(shape, NS_WPS, "bodyPr");
        let grows = body.is_some_and(|b| child(b, NS_A, "spAutoFit").is_some());
        if !grows && !self.fits(text, body, width, height)? {
            return Err(refuse(TemplateRefusal::HiddenFormatting));
        }
        Ok(Some(out))
    }

    /// Whether the text of a text box of `width` by `height` (in EMU) fits in it, by an
    /// estimate that gives the text the room it needs at the least.
    fn fits(
        &self,
        text: Node<'_, '_>,
        body: Option<Node<'_, '_>>,
        width: f64,
        height: f64,
    ) -> Result<bool, DriveError> {
        const EMU_PER_POINT: f64 = 12_700.0;
        let inset = |name: &str, default: f64| -> Result<f64, DriveError> {
            Ok(match body.and_then(|b| b.attribute(name)) {
                Some(v) => v.trim().parse::<f64>().map_err(|_| invalid())?,
                None => default,
            })
        };
        let inside_width =
            (width - inset("lIns", 91_440.0)? - inset("rIns", 91_440.0)?) / EMU_PER_POINT;
        let inside_height =
            (height - inset("tIns", 45_720.0)? - inset("bIns", 45_720.0)?) / EMU_PER_POINT;
        let vertical = body
            .and_then(|b| b.attribute("vert"))
            .is_some_and(|v| v != "horz");
        let (across, down) = if vertical {
            (inside_height, inside_width)
        } else {
            (inside_width, inside_height)
        };
        let default_size = self.base.size.unwrap_or(20.0) / 2.0;
        let size_of = |properties: Option<Node<'_, '_>>| {
            properties
                .and_then(|p| child(p, NS_W, "sz"))
                .and_then(|s| s.attribute((NS_W, "val")))
                .and_then(|v| v.parse::<f64>().ok())
                .map(|v| v / 2.0)
        };
        // Each paragraph's height, and whether it holds text.
        let mut heights = Vec::new();
        for paragraph in text.descendants().filter(|p| is(*p, NS_W, "p")) {
            // A paragraph of a text box inside this one is measured with that box.
            if paragraph.ancestors().find(|a| is(*a, NS_W, "txbxContent")) != Some(text) {
                continue;
            }
            let mark = size_of(child(paragraph, NS_W, "pPr").and_then(|p| child(p, NS_W, "rPr")));
            let mut size: f64 = 0.0;
            let mut letters = 0usize;
            for run in paragraph.descendants().filter(|r| is(*r, NS_W, "r")) {
                let count: usize = run
                    .children()
                    .filter(|t| is(*t, NS_W, "t"))
                    .map(|t| t.text().unwrap_or_default().chars().count())
                    .sum();
                letters += count;
                size = size.max(size_of(child(run, NS_W, "rPr")).unwrap_or(default_size));
            }
            if size == 0.0 {
                size = mark.unwrap_or(default_size);
            }
            // A letter is at least half as wide as it is tall, a line a little taller.
            let per_line = (across / (size * 0.5)).floor().max(1.0);
            let lines = (letters as f64 / per_line).ceil().max(1.0);
            heights.push((lines * size * 1.15, size * 1.15, letters > 0));
        }
        let Some(first) = heights.iter().position(|h| h.2) else {
            return Ok(true);
        };
        let last = heights.iter().rposition(|h| h.2).unwrap_or(first);
        // Empty paragraphs above the text push it down in a box filled from the top.
        let top = body
            .and_then(|b| b.attribute("anchor"))
            .is_none_or(|a| a == "t");
        let start = if top { 0 } else { first };
        let needed: f64 = heights[start..=last].iter().map(|h| h.0).sum();
        // Word always shows the first line.
        let first_line = heights[first].1;
        Ok(needed - first_line <= down + 2.0 - first_line.min(down))
    }

    /// Whether a picture is too small to see, or placed outside the page.
    pub fn drawing_hidden(&self, drawing: Node<'_, '_>, place: Place) -> Result<bool, DriveError> {
        if place.unseen {
            return Ok(true);
        }
        let extent = child(drawing, NS_WP, "extent").ok_or_else(invalid)?;
        let size = |name: &str| -> Result<i64, DriveError> {
            extent
                .attribute(name)
                .ok_or_else(invalid)?
                .parse::<i64>()
                .map_err(|_| invalid())
        };
        let (width, height) = (size("cx")?, size("cy")?);
        if width < LEAST_EXTENT || height < LEAST_EXTENT {
            return Ok(true);
        }
        if drawing.tag_name().name() != "anchor" {
            return Ok(false);
        }
        let page_width = self.page.width as i64 * EMU_PER_TWIP;
        let page_height = self.page.height as i64 * EMU_PER_TWIP;
        let outside = |axis: &str, size: i64, page: i64, margin: f64| -> Result<bool, DriveError> {
            let Some(position) = child(drawing, NS_WP, axis) else {
                return Ok(false);
            };
            let Some(offset) = child(position, NS_WP, "posOffset") else {
                return Ok(false);
            };
            let offset: i64 = offset
                .text()
                .unwrap_or_default()
                .trim()
                .parse()
                .map_err(|_| invalid())?;
            let start = match position.attribute("relativeFrom") {
                Some("page") => offset,
                _ => offset + margin as i64 * EMU_PER_TWIP,
            };
            Ok(start + size <= 0 || start >= page)
        };
        Ok(outside("positionH", width, page_width, self.page.left)?
            || outside("positionV", height, page_height, self.page.top)?)
    }

    /// Whether a numbering level hides its number.
    pub fn level_hidden(&self, level: Node<'_, '_>) -> Result<bool, DriveError> {
        let look = self.run_look(child(level, NS_W, "rPr"))?;
        Ok(look.hidden() || look.size.is_some_and(|s| s / 2.0 < LEAST_SIZE))
    }

    /// Whether a style stays: one the content uses, a default, one shown in the style
    /// gallery, or one those lead to.
    pub fn style_kept(&mut self, id: &str) -> bool {
        if self.kept_styles.is_none() {
            let mut kept: BTreeSet<String> = self.used_styles.clone();
            kept.extend(self.defaults.values().cloned());
            kept.extend(
                self.styles
                    .iter()
                    .filter(|(_, s)| s.shown)
                    .map(|(id, _)| id.clone()),
            );
            let mut todo: Vec<String> = kept.iter().cloned().collect();
            while let Some(id) = todo.pop() {
                if let Some(style) = self.styles.get(&id) {
                    for next in [&style.based_on, &style.next, &style.link]
                        .into_iter()
                        .flatten()
                    {
                        if kept.insert(next.clone()) {
                            todo.push(next.clone());
                        }
                    }
                }
            }
            self.kept_styles = Some(kept);
        }
        self.kept_styles
            .as_ref()
            .is_some_and(|kept| kept.contains(id))
    }

    /// Fonts a theme names are used even where no run names them.
    pub fn use_theme_fonts(&mut self, theme: Node<'_, '_>) {
        for font in theme.descendants().filter(|n| {
            ns(*n) == NS_A && matches!(n.tag_name().name(), "latin" | "ea" | "cs" | "font")
        }) {
            if let Some(face) = font.attribute("typeface").filter(|f| !f.is_empty()) {
                self.used_fonts.insert(face.to_owned());
            }
        }
    }
}

/// The colours Word highlights with.
fn highlight(name: &str) -> Option<Rgb> {
    Some(match name {
        "black" => BLACK,
        "white" => WHITE,
        "blue" => [0, 0, 255],
        "cyan" => [0, 255, 255],
        "green" => [0, 255, 0],
        "magenta" => [255, 0, 255],
        "red" => [255, 0, 0],
        "yellow" => [255, 255, 0],
        "darkBlue" => [0, 0, 139],
        "darkCyan" => [0, 139, 139],
        "darkGreen" => [0, 100, 0],
        "darkMagenta" => [139, 0, 139],
        "darkRed" => [139, 0, 0],
        "darkYellow" => [128, 128, 0],
        "darkGray" => [169, 169, 169],
        "lightGray" => [211, 211, 211],
        _ => return None,
    })
}

/// A language tag such as `ar-SA`: anything else in a language attribute is left out.
pub(super) fn language_tag(value: &str) -> bool {
    let mut parts = value.split('-');
    let first = parts.next().unwrap_or_default();
    (2..=3).contains(&first.len())
        && first.bytes().all(|b| b.is_ascii_alphabetic())
        && value.len() <= 20
        && parts.all(|p| (2..=8).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_alphanumeric()))
}

/// What a refused Word element is, for the person.
pub(super) fn refusal(node: Node<'_, '_>) -> TemplateRefusal {
    match node.tag_name().name() {
        "pict" => {
            if node.descendants().any(|n| n.tag_name().name() == "textbox") {
                TemplateRefusal::TextBox
            } else if node
                .descendants()
                .any(|n| n.tag_name().name() == "OLEObject")
            {
                TemplateRefusal::EmbeddedObject
            } else {
                TemplateRefusal::TextBox
            }
        }
        "object" | "control" | "altChunk" | "subDoc" => TemplateRefusal::EmbeddedObject,
        _ => TemplateRefusal::Unknown,
    }
}
