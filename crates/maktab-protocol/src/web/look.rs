//! How a shape and its text look, and one change of that.
//!
//! A change names the value it ends with, never "switch bold". Only a step in size does not:
//! text in several sizes keeps them apart. After a fault all changes are done again, in the
//! same order from the same document, so that ends the same too.

use super::frame::{Reader, Writer};
use super::scene::{DiagramNodeKind, TextSide};
use super::WebErrorCode;
use alloc::string::String;
use core::ops::RangeInclusive;

/// The longest name of a font, as the engine takes it.
pub const MAX_FONT_NAME_BYTES: usize = 128;
/// Sizes of text, in tenths of a point.
pub const TEXT_SIZES: RangeInclusive<u32> = 40..=4_000;
/// What one step makes text larger or smaller by, in tenths of a point, as on the desktop.
pub const SIZE_STEP: u32 = 20;

/// Widths of an outline on a slide, in hundredths of a point, and of a line in a diagram, in
/// hundredths of the unit draw.io shows.
pub const LINE_WIDTHS: RangeInclusive<u32> = 10..=6_400;
/// The width of a new outline or line in a diagram, as draw.io starts one.
pub const NEW_LINE_WIDTH: u32 = 100;

/// The largest text a diagram can have, in tenths of the unit draw.io shows.
pub const MAX_DIAGRAM_TEXT: u32 = 2_560;
/// The longest name of a font that can be given to a label of a diagram.
const MAX_DIAGRAM_FONT_BYTES: usize = 96;

/// Red, green and blue. How far a colour lets others through stays as it is.
pub type Rgb = [u8; 3];

/// A fill that is more than one colour.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FillKind {
    Picture,
    Gradient,
    /// A pattern, or another fill the engine does not draw.
    Other,
}

impl FillKind {
    const ALL: [Self; 3] = [Self::Picture, Self::Gradient, Self::Other];
}

/// How a shape and all of its text look. `None` for the text: not the same everywhere.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Look {
    /// The font of Latin letters, or an empty name for the one of the theme.
    pub font: Option<String>,
    pub arabic_font: Option<String>,
    /// In tenths of a point. Of text in several sizes, the smallest.
    pub size: u32,
    /// Some of the text is larger than `size`.
    pub sizes: bool,
    pub bold: Option<bool>,
    pub italic: Option<bool>,
    pub underline: Option<bool>,
    pub color: Option<Rgb>,
    pub side: Option<TextSide>,
    /// `None`: it has none, or one that is no colour.
    pub fill: Option<Rgb>,
    /// The fill is not the one colour `fill`, but this.
    pub fill_kind: Option<FillKind>,
    pub outline: Option<Rgb>,
    /// In hundredths of a point. 0 without an outline.
    pub outline_width: u32,
    /// It is a connector: a line, which is its outline here, without a fill and letters.
    pub connector: bool,
}

/// One thing a person chose for all of a shape, in one undo step.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LookChange {
    /// The font of Latin letters. An empty name goes back to the one of the theme.
    Font(String),
    ArabicFont(String),
    /// In tenths of a point.
    Size(u32),
    Bold(bool),
    Italic(bool),
    Underline(bool),
    Color(Rgb),
    Side(TextSide),
    /// `None` takes it away.
    Fill(Option<Rgb>),
    Outline(Option<Rgb>),
    /// Every part of the text one [`SIZE_STEP`] larger, or else smaller.
    SizeStep(bool),
    /// The width of an outline or a connector, in hundredths of a point on a slide and of the
    /// unit of its diagram.
    LineWidth(u32),
    /// A connector in dashes, or in one piece.
    Dashed(bool),
    /// Text without a colour of its own, in a diagram: black or white, by what is under it.
    AutoColor,
}

/// The name of a font, kept in place: a diagram has a look for each of its objects.
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct FontName {
    len: u8,
    bytes: [u8; MAX_FONT_NAME_BYTES],
}

impl FontName {
    /// `name`, or as much of its start as there is room for.
    pub fn new(name: &str) -> Self {
        let mut end = name.len().min(MAX_FONT_NAME_BYTES);
        while !name.is_char_boundary(end) {
            end -= 1;
        }
        let mut bytes = [0; MAX_FONT_NAME_BYTES];
        bytes[..end].copy_from_slice(&name.as_bytes()[..end]);
        Self {
            len: end as u8,
            bytes,
        }
    }

    pub fn as_str(&self) -> &str {
        let bytes = self.bytes.get(..usize::from(self.len));
        core::str::from_utf8(bytes.unwrap_or_default()).unwrap_or_default()
    }
}

impl core::fmt::Debug for FontName {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        self.as_str().fmt(f)
    }
}

/// How the letters of a label in a diagram look, or the Latin ones of a shape on a slide. `None`: not the same everywhere in it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Letters {
    /// The font the file names, or an empty name where it names none.
    pub font: Option<FontName>,
    /// In tenths of the unit draw.io shows. Of text in several sizes, the smallest.
    pub size: u32,
    /// Some of the text is larger than `size`.
    pub sizes: bool,
    pub bold: Option<bool>,
    pub italic: Option<bool>,
    pub underline: Option<bool>,
    /// `None` for a label that has a place of its own: on a connector, under an icon or in
    /// the head of a frame.
    pub side: Option<TextSide>,
}

impl From<&Look> for Letters {
    fn from(look: &Look) -> Self {
        Self {
            font: look.font.as_deref().map(FontName::new),
            size: look.size,
            sizes: look.sizes,
            bold: look.bold,
            italic: look.italic,
            underline: look.underline,
            side: look.side,
        }
    }
}

impl Letters {
    fn write(self, w: &mut Writer) {
        write_option(w, self.font, |w, font| w.str(font.as_str()));
        w.u32(self.size);
        w.bool(self.sizes);
        for on in [self.bold, self.italic, self.underline] {
            write_option(w, on, |w, on| w.bool(on));
        }
        write_option(w, self.side, |w, side| w.u8(side as u8));
    }

    fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        let on = |r: &mut Reader<'_>| r.bool();
        Ok(Self {
            font: read_option(r, |r| Ok(FontName::new(&r.string(MAX_FONT_NAME_BYTES)?)))?,
            size: r.u32()?,
            sizes: r.bool()?,
            bold: read_option(r, on)?,
            italic: read_option(r, on)?,
            underline: read_option(r, on)?,
            side: read_option(r, read_side)?,
        })
    }

    /// How both look together.
    pub fn and(self, other: Self) -> Self {
        fn same<T: PartialEq>(a: Option<T>, b: Option<T>) -> Option<T> {
            if a == b {
                a
            } else {
                None
            }
        }
        Self {
            font: same(self.font, other.font),
            size: self.size.min(other.size),
            sizes: self.sizes || other.sizes || self.size != other.size,
            bold: same(self.bold, other.bold),
            italic: same(self.italic, other.italic),
            underline: same(self.underline, other.underline),
            side: same(self.side, other.side),
        }
    }

    fn with(mut self, change: &LookChange) -> Self {
        match change {
            LookChange::Font(name) => self.font = Some(FontName::new(name)),
            LookChange::Size(size) => (self.size, self.sizes) = (*size, false),
            LookChange::SizeStep(larger) => {
                let next = stepped(self.size, *larger);
                self.size = next.min(MAX_DIAGRAM_TEXT.max(self.size));
            }
            LookChange::Bold(on) => self.bold = Some(*on),
            LookChange::Italic(on) => self.italic = Some(*on),
            LookChange::Underline(on) => self.underline = Some(*on),
            LookChange::Side(side) => self.side = Some(*side),
            _ => {}
        }
        self
    }

    /// The engine can do `change` to such a label.
    fn takes(&self, change: &LookChange) -> bool {
        match change {
            LookChange::Font(name) => {
                !name.trim().is_empty()
                    && name.len() <= MAX_DIAGRAM_FONT_BYTES
                    // What ends a name in the file, or a value there.
                    && !name.contains(|c: char| c.is_control() || ";=<>\"'&".contains(c))
            }
            LookChange::Size(size) => *size <= MAX_DIAGRAM_TEXT,
            // The engine has one size for a whole label, so a step would make several one.
            LookChange::SizeStep(_) => !self.sizes,
            LookChange::Bold(_) | LookChange::Italic(_) | LookChange::Underline(_) => true,
            LookChange::Side(side) => self.side.is_some() && *side != TextSide::Justify,
            _ => false,
        }
    }
}

/// Rosoom uses white where black falls below 4.5:1 contrast. The worker
/// resolves layered artwork. A pending solid fill needs just its sRGB colour.
pub fn dark_for_text([r, g, b]: Rgb) -> bool {
    // The protocol is also built without std. Tabulate sRGB linearization
    // at compile time, so the shell needs neither powf nor a math dependency.
    const LINEAR: [f64; 256] = {
        let mut values = [0.0; 256];
        let mut i = 0;
        while i < values.len() {
            let channel = i as f64 / 255.0;
            values[i] = if channel <= 0.04045 {
                channel / 12.92
            } else {
                let x = (channel + 0.055) / 1.055;
                // x^2.4 = x² times the fifth root of x². Newton's method
                // converges from above over this branch of the sRGB curve.
                let square = x * x;
                let mut root = 1.0;
                let mut step = 0;
                while step < 12 {
                    root = (4.0 * root + square / (root * root * root * root)) / 5.0;
                    step += 1;
                }
                square * root
            };
            i += 1;
        }
        values
    };
    let linear = |v: u8| LINEAR[usize::from(v)];
    let luminance = 0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b);
    g < 140 && (luminance + 0.05) / 0.05 < 4.5
}

/// How a shape or a connector of a diagram looks, with all of its text.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DiagramLook {
    /// Of the text, as this page draws it. Black for a connector: the colour of its label is
    /// not told.
    pub color: Rgb,
    /// The text has no colour of its own: `color` is black, or white where the page is dark.
    pub auto_color: bool,
    /// Whether automatic letters on the page itself need white ink.
    pub dark_paper: bool,
    /// Some of the text has another colour than `color`.
    pub colors: bool,
    pub fill: Option<Rgb>,
    /// The outline of a shape, or the line of a connector. `None`: it is not drawn.
    pub outline: Option<Rgb>,
    /// In hundredths of the unit draw.io shows, also while there is no outline.
    pub width: u32,
    pub dashed: bool,
    /// It cannot be changed: it, its layer or what it is in is locked or hidden.
    pub locked: bool,
    /// `None`: it can have no label, as a group without one.
    pub letters: Option<Letters>,
}

impl DiagramLook {
    /// How it looks after `change`.
    pub fn with(mut self, change: &LookChange) -> Self {
        match change {
            LookChange::Color(color) => {
                self.color = *color;
                (self.auto_color, self.colors) = (false, false);
            }
            LookChange::AutoColor => {
                if !self.auto_color {
                    (self.auto_color, self.colors) = (true, false);
                    self.color = self.automatic_ink();
                }
            }
            LookChange::Fill(color) => {
                if self.fill != *color {
                    self.fill = *color;
                    if self.auto_color {
                        self.color = self.automatic_ink();
                    }
                }
            }
            LookChange::Outline(color) => {
                self.outline = *color;
                if color.is_some() && self.width == 0 {
                    self.width = NEW_LINE_WIDTH;
                }
            }
            LookChange::LineWidth(width) => self.width = *width,
            LookChange::Dashed(on) => self.dashed = *on,
            _ => self.letters = self.letters.map(|letters| letters.with(change)),
        }
        self
    }

    fn automatic_ink(&self) -> Rgb {
        if self.fill.map_or(self.dark_paper, dark_for_text) {
            [255; 3]
        } else {
            [0; 3]
        }
    }

    /// The engine can do `change` to this: to a node of `kind`, or without one to a
    /// connector.
    pub fn takes(&self, kind: Option<DiagramNodeKind>, change: &LookChange) -> bool {
        let is_text = kind == Some(DiagramNodeKind::TextBox);
        !self.locked
            && match change {
                LookChange::Color(_) | LookChange::AutoColor => {
                    kind.is_some() && self.letters.is_some()
                }
                LookChange::Fill(_) | LookChange::Outline(None) => kind.is_some() && !is_text,
                LookChange::Outline(Some(_)) => !is_text,
                LookChange::LineWidth(_) => !is_text && self.outline.is_some(),
                LookChange::Dashed(_) => kind.is_none(),
                // The engine does not tell whether some words on a connector are larger, and
                // a step would make them all alike.
                LookChange::SizeStep(_) if kind.is_none() => false,
                _ => self.letters.is_some_and(|letters| letters.takes(change)),
            }
    }

    pub(crate) fn write(&self, w: &mut Writer) {
        write_rgb(w, self.color);
        // Keep the original automatic bit and the same one-byte field.
        w.u8(u8::from(self.auto_color) | (u8::from(self.dark_paper) << 1));
        w.bool(self.colors);
        write_option(w, self.fill, write_rgb);
        write_option(w, self.outline, write_rgb);
        w.u32(self.width);
        w.bool(self.dashed);
        w.bool(self.locked);
        write_option(w, self.letters, |w, letters| letters.write(w));
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        let color = read_rgb(r)?;
        let ink = r.u8()?;
        if ink > 3 {
            return Err(WebErrorCode::BadFrame);
        }
        Ok(Self {
            color,
            auto_color: ink & 1 != 0,
            dark_paper: ink & 2 != 0,
            colors: r.bool()?,
            fill: read_option(r, read_rgb)?,
            outline: read_option(r, read_rgb)?,
            width: r.u32()?,
            dashed: r.bool()?,
            locked: r.bool()?,
            letters: read_option(r, Letters::read)?,
        })
    }
}

/// The looks of a diagram one after another. Most are like the one before, and take one
/// byte then: a large diagram has to fit into one message.
#[derive(Default)]
pub(crate) struct LookRun(DiagramLook);

impl LookRun {
    pub(crate) fn write(&mut self, w: &mut Writer, look: DiagramLook) {
        w.bool(look != self.0);
        if look != self.0 {
            look.write(w);
            self.0 = look;
        }
    }

    pub(crate) fn read(&mut self, r: &mut Reader<'_>) -> Result<DiagramLook, WebErrorCode> {
        if r.bool()? {
            let look = DiagramLook::read(r)?;
            // There is one way to write a message.
            if look == self.0 {
                return Err(WebErrorCode::BadFrame);
            }
            self.0 = look;
        }
        Ok(self.0)
    }
}

/// The width of a new outline: 1.5 page units.
pub const NEW_OUTLINE_WIDTH: u32 = 113;
/// The colour of an outline of a new shape.
pub const NEW_OUTLINE: Rgb = [28, 32, 38];

fn is_font_name(name: &str) -> bool {
    name.len() <= MAX_FONT_NAME_BYTES && !name.chars().any(char::is_control)
}

/// One step from `size`, in tenths of a point. Larger is never smaller than before, nor the
/// other way round, also for a size no person can type.
pub fn stepped(size: u32, larger: bool) -> u32 {
    if larger {
        (size + SIZE_STEP).min(*TEXT_SIZES.end()).max(size)
    } else {
        let next = size.saturating_sub(SIZE_STEP);
        next.max(*TEXT_SIZES.start()).min(size)
    }
}

impl LookChange {
    /// The engine can do this.
    pub fn is_valid(&self) -> bool {
        match self {
            Self::Font(name) | Self::ArabicFont(name) => is_font_name(name),
            Self::Size(size) => TEXT_SIZES.contains(size),
            Self::LineWidth(width) => LINE_WIDTHS.contains(width),
            _ => true,
        }
    }

    /// A slide connector can change or remove its stroke.
    pub fn is_for_connector(&self) -> bool {
        matches!(self, Self::Outline(_) | Self::LineWidth(_))
    }

    pub(crate) fn heap_bytes(&self) -> usize {
        match self {
            Self::Font(name) | Self::ArabicFont(name) => name.capacity(),
            _ => 0,
        }
    }

    pub(crate) fn write(&self, w: &mut Writer) {
        match self {
            Self::Font(name) => {
                w.u8(1);
                w.str(name);
            }
            Self::ArabicFont(name) => {
                w.u8(2);
                w.str(name);
            }
            Self::Size(size) => {
                w.u8(3);
                w.u32(*size);
            }
            Self::Bold(on) => {
                w.u8(4);
                w.bool(*on);
            }
            Self::Italic(on) => {
                w.u8(5);
                w.bool(*on);
            }
            Self::Underline(on) => {
                w.u8(6);
                w.bool(*on);
            }
            Self::Color(color) => {
                w.u8(7);
                write_rgb(w, *color);
            }
            Self::Side(side) => {
                w.u8(8);
                w.u8(*side as u8);
            }
            Self::Fill(color) => {
                w.u8(9);
                write_option(w, *color, write_rgb);
            }
            Self::Outline(color) => {
                w.u8(10);
                write_option(w, *color, write_rgb);
            }
            Self::SizeStep(larger) => {
                w.u8(11);
                w.bool(*larger);
            }
            Self::LineWidth(width) => {
                w.u8(12);
                w.u32(*width);
            }
            Self::Dashed(on) => {
                w.u8(13);
                w.bool(*on);
            }
            Self::AutoColor => w.u8(14),
        }
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        let change = match r.u8()? {
            1 => Self::Font(r.string(MAX_FONT_NAME_BYTES)?),
            2 => Self::ArabicFont(r.string(MAX_FONT_NAME_BYTES)?),
            3 => Self::Size(r.u32()?),
            4 => Self::Bold(r.bool()?),
            5 => Self::Italic(r.bool()?),
            6 => Self::Underline(r.bool()?),
            7 => Self::Color(read_rgb(r)?),
            8 => Self::Side(read_side(r)?),
            9 => Self::Fill(read_option(r, read_rgb)?),
            10 => Self::Outline(read_option(r, read_rgb)?),
            11 => Self::SizeStep(r.bool()?),
            12 => Self::LineWidth(r.u32()?),
            13 => Self::Dashed(r.bool()?),
            14 => Self::AutoColor,
            _ => return Err(WebErrorCode::BadFrame),
        };
        if change.is_valid() {
            Ok(change)
        } else {
            Err(WebErrorCode::BadFrame)
        }
    }
}

impl Look {
    /// The look of a connector with a line of this colour and width.
    pub fn of_connector(line: Option<(Rgb, u32)>) -> Self {
        Self {
            font: None,
            arabic_font: None,
            size: 0,
            sizes: false,
            bold: None,
            italic: None,
            underline: None,
            color: None,
            side: None,
            fill: None,
            fill_kind: None,
            outline: line.map(|(color, _)| color),
            outline_width: line.map_or(0, |(_, width)| width),
            connector: true,
        }
    }

    /// How it looks after `change`.
    pub fn with(&self, change: &LookChange) -> Self {
        let mut next = self.clone();
        if self.connector && !change.is_for_connector() {
            return next;
        }
        match change {
            LookChange::Font(name) => next.font = Some(name.clone()),
            LookChange::ArabicFont(name) => next.arabic_font = Some(name.clone()),
            LookChange::Size(size) => (next.size, next.sizes) = (*size, false),
            LookChange::Bold(on) => next.bold = Some(*on),
            LookChange::Italic(on) => next.italic = Some(*on),
            LookChange::Underline(on) => next.underline = Some(*on),
            LookChange::Color(color) => next.color = Some(*color),
            LookChange::Side(side) => next.side = Some(*side),
            LookChange::Fill(color) => (next.fill, next.fill_kind) = (*color, None),
            LookChange::Outline(color) => {
                next.outline = *color;
                next.outline_width = match (color, self.outline) {
                    (None, _) => 0,
                    (Some(_), None) => NEW_OUTLINE_WIDTH,
                    (Some(_), Some(_)) => self.outline_width,
                };
            }
            LookChange::SizeStep(larger) => next.size = stepped(self.size, *larger),
            LookChange::LineWidth(width) if self.outline.is_some() => {
                next.outline_width = *width;
            }
            LookChange::LineWidth(_) => {}
            // Only in diagrams.
            LookChange::Dashed(_) | LookChange::AutoColor => {}
        }
        next
    }

    /// `change` makes a difference to this look.
    pub fn changes_with(&self, change: &LookChange) -> bool {
        // The smallest text may be at the end already while the rest is not.
        self.sizes && matches!(change, LookChange::SizeStep(_)) || self.with(change) != *self
    }

    pub(crate) fn write(&self, w: &mut Writer) {
        let str = |w: &mut Writer, name: &String| w.str(name);
        write_option(w, self.font.as_ref(), str);
        write_option(w, self.arabic_font.as_ref(), str);
        w.u32(self.size);
        w.bool(self.sizes);
        for on in [self.bold, self.italic, self.underline] {
            write_option(w, on, |w, on| w.bool(on));
        }
        write_option(w, self.color, write_rgb);
        write_option(w, self.side, |w, side| w.u8(side as u8));
        write_option(w, self.fill, write_rgb);
        write_option(w, self.fill_kind, |w, kind| w.u8(kind as u8));
        write_option(w, self.outline, write_rgb);
        w.u32(self.outline_width);
        w.bool(self.connector);
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        let name = |r: &mut Reader<'_>| r.string(MAX_FONT_NAME_BYTES);
        let on = |r: &mut Reader<'_>| r.bool();
        Ok(Self {
            font: read_option(r, name)?,
            arabic_font: read_option(r, name)?,
            size: r.u32()?,
            sizes: r.bool()?,
            bold: read_option(r, on)?,
            italic: read_option(r, on)?,
            underline: read_option(r, on)?,
            color: read_option(r, read_rgb)?,
            side: read_option(r, read_side)?,
            fill: read_option(r, read_rgb)?,
            fill_kind: read_option(r, read_fill_kind)?,
            outline: read_option(r, read_rgb)?,
            outline_width: r.u32()?,
            connector: r.bool()?,
        })
    }
}

fn write_rgb(w: &mut Writer, color: Rgb) {
    for part in color {
        w.u8(part);
    }
}

fn read_rgb(r: &mut Reader<'_>) -> Result<Rgb, WebErrorCode> {
    Ok([r.u8()?, r.u8()?, r.u8()?])
}

fn read_fill_kind(r: &mut Reader<'_>) -> Result<FillKind, WebErrorCode> {
    FillKind::ALL
        .get(usize::from(r.u8()?))
        .copied()
        .ok_or(WebErrorCode::BadFrame)
}

fn read_side(r: &mut Reader<'_>) -> Result<TextSide, WebErrorCode> {
    TextSide::ALL
        .get(usize::from(r.u8()?))
        .copied()
        .ok_or(WebErrorCode::BadFrame)
}

pub(crate) fn write_option<T>(
    w: &mut Writer,
    value: Option<T>,
    write: impl FnOnce(&mut Writer, T),
) {
    w.bool(value.is_some());
    if let Some(value) = value {
        write(w, value);
    }
}

pub(crate) fn read_option<T>(
    r: &mut Reader<'_>,
    read: impl FnOnce(&mut Reader<'_>) -> Result<T, WebErrorCode>,
) -> Result<Option<T>, WebErrorCode> {
    if r.bool()? {
        read(r).map(Some)
    } else {
        Ok(None)
    }
}
