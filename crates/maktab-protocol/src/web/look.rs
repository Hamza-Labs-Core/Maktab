//! How a shape and its text look, and one change of that.
//!
//! A change always names the value it ends with, never "switch bold": after a fault it is
//! done again, and has to end in the same document.

use super::frame::{Reader, Writer};
use super::scene::TextSide;
use super::WebErrorCode;
use alloc::string::String;
use core::ops::RangeInclusive;

/// The longest name of a font, as the engine takes it.
pub const MAX_FONT_NAME_BYTES: usize = 128;
/// Sizes of text, in tenths of a point.
pub const TEXT_SIZES: RangeInclusive<u32> = 40..=4_000;
/// Widths of an outline, in hundredths of a point.
pub const OUTLINE_WIDTHS: RangeInclusive<u32> = 1..=10_000;

/// Red, green and blue. How far a colour lets others through stays as it is.
pub type Rgb = [u8; 3];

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
    /// `None`: it has none.
    pub fill: Option<Rgb>,
    pub outline: Option<Rgb>,
    /// In hundredths of a point. 0 without an outline.
    pub outline_width: u32,
}

/// One thing a person chose for a shape. All of it gets this value, in one undo step.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LookChange {
    /// The font of Latin letters.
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
    /// In hundredths of a point.
    OutlineWidth(u32),
}

/// The width of a new outline: 1.5 page units.
pub const NEW_OUTLINE_WIDTH: u32 = 113;
/// The colour of an outline that gets a width before it has one.
pub const NEW_OUTLINE: Rgb = [28, 32, 38];

fn is_font_name(name: &str) -> bool {
    (1..=MAX_FONT_NAME_BYTES).contains(&name.len()) && !name.chars().any(char::is_control)
}

impl LookChange {
    /// The engine can do this.
    pub fn is_valid(&self) -> bool {
        match self {
            Self::Font(name) | Self::ArabicFont(name) => is_font_name(name),
            Self::Size(size) => TEXT_SIZES.contains(size),
            Self::OutlineWidth(width) => OUTLINE_WIDTHS.contains(width),
            _ => true,
        }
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
            Self::OutlineWidth(width) => {
                w.u8(11);
                w.u32(*width);
            }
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
            11 => Self::OutlineWidth(r.u32()?),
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
    /// How it looks after `change`.
    pub fn with(&self, change: &LookChange) -> Self {
        let mut next = self.clone();
        match change {
            LookChange::Font(name) => next.font = Some(name.clone()),
            LookChange::ArabicFont(name) => next.arabic_font = Some(name.clone()),
            LookChange::Size(size) => (next.size, next.sizes) = (*size, false),
            LookChange::Bold(on) => next.bold = Some(*on),
            LookChange::Italic(on) => next.italic = Some(*on),
            LookChange::Underline(on) => next.underline = Some(*on),
            LookChange::Color(color) => next.color = Some(*color),
            LookChange::Side(side) => next.side = Some(*side),
            LookChange::Fill(color) => next.fill = *color,
            LookChange::Outline(color) => {
                next.outline = *color;
                next.outline_width = match (color, self.outline) {
                    (None, _) => 0,
                    (Some(_), None) => NEW_OUTLINE_WIDTH,
                    (Some(_), Some(_)) => self.outline_width,
                };
            }
            LookChange::OutlineWidth(width) => {
                next.outline_width = *width;
                next.outline = self.outline.or(Some(NEW_OUTLINE));
            }
        }
        next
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
        write_option(w, self.outline, write_rgb);
        w.u32(self.outline_width);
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
            outline: read_option(r, read_rgb)?,
            outline_width: r.u32()?,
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
