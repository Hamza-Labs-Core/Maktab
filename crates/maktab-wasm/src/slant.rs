//! Italic letters from a font that has only upright ones: every letter leans to the right.
//!
//! The text engine draws only what a font holds, and takes the upright letters for an
//! italic it does not have. So this writes a second font. The upright letters move behind
//! all numbers the font uses, and under its old number each letter is now a composite: the
//! upright one, leaning. Widths, pairs of letters and line breaks stay those of the upright
//! font.

use crate::sfnt::{be16, be32};

/// How far a letter leans for each unit of its height: the tangent of 12°, in 1/16384.
const LEAN: i32 = 3483;
/// 1 in the same unit.
const ONE: u16 = 1 << 14;
/// A composite of one part, without hints: header, flags, number, place and four factors.
const LEANING_BYTES: usize = 24;

// What the flags of a part of a composite say about the bytes after them.
const WORDS: u16 = 0x0001;
const IS_PLACE: u16 = 0x0002;
const ONE_FACTOR: u16 = 0x0008;
const MORE: u16 = 0x0020;
const TWO_FACTORS: u16 = 0x0040;
const FOUR_FACTORS: u16 = 0x0080;

fn put16(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_be_bytes());
}

fn put32(out: &mut Vec<u8>, value: usize) -> Option<()> {
    out.extend_from_slice(&u32::try_from(value).ok()?.to_be_bytes());
    Some(())
}

fn signed(data: &[u8], at: usize) -> Option<i32> {
    Some(i32::from(be16(data, at)? as i16))
}

/// `font` with leaning letters. `None` for one this cannot do: a collection, a font that
/// changes its weight, or one with other outlines than TrueType.
pub fn slanted(font: &[u8]) -> Option<Vec<u8>> {
    if !matches!(be32(font, 0)?, 0x0001_0000 | 0x7472_7565) {
        return None;
    }
    let count = usize::from(be16(font, 4)?);
    let mut tables = Vec::with_capacity(count);
    for i in 0..count {
        let at = 12 + i * 16;
        let tag: [u8; 4] = font.get(at..at + 4)?.try_into().ok()?;
        let start = be32(font, at + 8)? as usize;
        let end = start.checked_add(be32(font, at + 12)? as usize)?;
        tables.push((tag, font.get(start..end)?));
    }
    let table = |tag: &[u8; 4]| tables.iter().find(|(t, _)| t == tag).map(|(_, data)| *data);
    if table(b"fvar").is_some() || table(b"gvar").is_some() {
        return None;
    }
    let glyphs = be16(table(b"maxp")?, 4)?;
    if glyphs == 0 || glyphs > 0x7FFF {
        return None;
    }
    let (glyf, loca) = outlines(
        table(b"glyf")?,
        table(b"loca")?,
        be16(table(b"head")?, 50)? != 0,
        glyphs,
    )?;

    let mut parts: Vec<([u8; 4], Vec<u8>)> = Vec::with_capacity(count);
    for (tag, data) in &tables {
        let data = match tag {
            b"glyf" => glyf.clone(),
            b"loca" => loca.clone(),
            b"head" => {
                let mut head = data.to_vec();
                head.get_mut(50..52)?.copy_from_slice(&[0, 1]);
                head
            }
            b"maxp" => {
                let mut maxp = data.to_vec();
                maxp[4..6].copy_from_slice(&(glyphs * 2).to_be_bytes());
                maxp
            }
            b"hmtx" => {
                // The upright letters are not asked for their width: it is the last one.
                let long = usize::from(be16(table(b"hhea")?, 34)?);
                let used = long * 4 + usize::from(glyphs).checked_sub(long)? * 2;
                let mut hmtx = data.get(..used)?.to_vec();
                hmtx.resize(used + usize::from(glyphs) * 2, 0);
                hmtx
            }
            // Widths by size, one for each number of a letter.
            b"hdmx" | b"LTSH" => continue,
            _ => data.to_vec(),
        };
        parts.push((*tag, data));
    }

    let mut out = Vec::with_capacity(
        12 + parts
            .iter()
            .map(|(_, data)| 16 + data.len().next_multiple_of(4))
            .sum::<usize>(),
    );
    out.extend_from_slice(font.get(..4)?);
    put16(&mut out, u16::try_from(parts.len()).ok()?);
    out.extend_from_slice(&[0; 6]);
    let mut at = 12 + parts.len() * 16;
    for (tag, data) in &parts {
        out.extend_from_slice(tag);
        put32(&mut out, 0)?;
        put32(&mut out, at)?;
        put32(&mut out, data.len())?;
        at += data.len().next_multiple_of(4);
    }
    for (_, data) in parts {
        out.extend_from_slice(&data);
        out.resize(out.len().next_multiple_of(4), 0);
    }
    Some(out)
}

/// The letters and where each starts: first the leaning ones, then the upright ones.
fn outlines(glyf: &[u8], loca: &[u8], long: bool, glyphs: u16) -> Option<(Vec<u8>, Vec<u8>)> {
    let place = |glyph: usize| {
        if long {
            be32(loca, glyph * 4).map(|at| at as usize)
        } else {
            be16(loca, glyph * 2).map(|at| usize::from(at) * 2)
        }
    };
    let count = usize::from(glyphs);
    let mut next = Vec::with_capacity(count * LEANING_BYTES + glyf.len() + 3);
    let mut starts = Vec::with_capacity((count * 2 + 1) * 4);
    for glyph in 0..count {
        put32(&mut starts, next.len())?;
        let upright = glyf.get(place(glyph)?..place(glyph + 1)?)?;
        // The space has no outline.
        if !upright.is_empty() {
            leaning(&mut next, upright, u16::try_from(count + glyph).ok()?)?;
        }
    }
    let behind = next.len();
    next.extend_from_slice(glyf);
    for glyph in 0..count {
        let start = behind + place(glyph)?;
        put32(&mut starts, start)?;
        renumber(next.get_mut(start..behind + place(glyph + 1)?)?, glyphs)?;
    }
    put32(&mut starts, behind + place(count)?)?;
    Some((next, starts))
}

/// Letter `number`, whose outline is `upright`, leaning.
fn leaning(out: &mut Vec<u8>, upright: &[u8], number: u16) -> Option<()> {
    let [left, bottom, right, top] = [2, 4, 6, 8].map(|at| signed(upright, at));
    let (bottom, top) = (bottom?, top?);
    let lean = |height: i32| (height * LEAN).div_euclid(i32::from(ONE));
    put16(out, u16::MAX);
    for bound in [left? + lean(bottom), bottom, right? + lean(top) + 1, top] {
        let bound = bound.clamp(i32::from(i16::MIN), i32::from(i16::MAX));
        out.extend_from_slice(&i16::try_from(bound).ok()?.to_be_bytes());
    }
    put16(out, FOUR_FACTORS | IS_PLACE);
    put16(out, number);
    out.extend_from_slice(&[0, 0]);
    for factor in [ONE, 0, u16::try_from(LEAN).ok()?, ONE] {
        put16(out, factor);
    }
    Some(())
}

/// A letter made of others takes the upright ones, which are `by` further on now.
fn renumber(glyph: &mut [u8], by: u16) -> Option<()> {
    if glyph.is_empty() || signed(glyph, 0)? >= 0 {
        return Some(());
    }
    let mut at = 10;
    loop {
        let flags = be16(glyph, at)?;
        let number = be16(glyph, at + 2)?.checked_add(by)?;
        glyph[at + 2..at + 4].copy_from_slice(&number.to_be_bytes());
        at += 4 + if flags & WORDS != 0 { 4 } else { 2 };
        at += match flags {
            _ if flags & ONE_FACTOR != 0 => 2,
            _ if flags & TWO_FACTORS != 0 => 4,
            _ if flags & FOUR_FACTORS != 0 => 8,
            _ => 0,
        };
        if flags & MORE == 0 {
            return Some(());
        }
    }
}
