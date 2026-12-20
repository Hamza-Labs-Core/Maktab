//! Minimal, bounds-checked reader for the few font tables the worker needs before a
//! real engine is linked: glyph coverage (`cmap` formats 4 and 12), horizontal
//! advances (`hmtx`) and the design grid (`head`, `maxp`, `hhea`).
//!
//! Every read is checked against the slice it comes from. Nothing here allocates,
//! follows an offset outside its table or trusts a count without a bound.

const MAX_TABLES: usize = 256;
const MAX_CMAP_RECORDS: usize = 64;

fn be16(data: &[u8], at: usize) -> Option<u16> {
    let bytes = data.get(at..at.checked_add(2)?)?;
    Some(u16::from_be_bytes([bytes[0], bytes[1]]))
}

fn be32(data: &[u8], at: usize) -> Option<u32> {
    let bytes = data.get(at..at.checked_add(4)?)?;
    Some(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

#[derive(Clone, Copy)]
enum Coverage<'a> {
    /// Segmented coverage of the whole repertoire: sequential map groups.
    Groups { table: &'a [u8], count: usize },
    /// Segment mapping to delta values for the Basic Multilingual Plane.
    Segments { table: &'a [u8], doubled: usize },
}

/// One parsed face. It borrows the font data and owns nothing.
#[derive(Clone, Copy)]
pub struct Sfnt<'a> {
    coverage: Coverage<'a>,
    hmtx: &'a [u8],
    long_metrics: u16,
    glyphs: u16,
    units_per_em: u16,
}

impl<'a> Sfnt<'a> {
    /// Parse the face at `index`. `None` for anything malformed or unsupported.
    pub fn parse(data: &'a [u8], index: u32) -> Option<Self> {
        let base = if data.get(..4)? == b"ttcf" {
            if index >= be32(data, 8)? {
                return None;
            }
            be32(
                data,
                12usize.checked_add(usize::try_from(index).ok()?.checked_mul(4)?)?,
            )? as usize
        } else if index == 0 {
            0
        } else {
            return None;
        };
        let version = be32(data, base)?;
        if !matches!(version, 0x0001_0000 | 0x4F54_544F | 0x7472_7565) {
            return None;
        }
        let count = usize::from(be16(data, base.checked_add(4)?)?);
        if count == 0 || count > MAX_TABLES {
            return None;
        }
        let table = |tag: &[u8; 4]| -> Option<&'a [u8]> {
            (0..count).find_map(|i| {
                let at = base.checked_add(12)?.checked_add(i * 16)?;
                if data.get(at..at.checked_add(4)?)? != tag {
                    return None;
                }
                let start = be32(data, at + 8)? as usize;
                let len = be32(data, at + 12)? as usize;
                data.get(start..start.checked_add(len)?)
            })
        };
        let units_per_em = be16(table(b"head")?, 18)?;
        let glyphs = be16(table(b"maxp")?, 4)?;
        let long_metrics = be16(table(b"hhea")?, 34)?;
        let hmtx = table(b"hmtx")?;
        if !(16..=16384).contains(&units_per_em)
            || glyphs == 0
            || long_metrics == 0
            || long_metrics > glyphs
            || hmtx.len() < usize::from(long_metrics) * 4
        {
            return None;
        }
        Some(Self {
            coverage: Self::coverage(table(b"cmap")?)?,
            hmtx,
            long_metrics,
            glyphs,
            units_per_em,
        })
    }

    /// Pick the widest Unicode subtable this reader understands.
    fn coverage(cmap: &'a [u8]) -> Option<Coverage<'a>> {
        let records = usize::from(be16(cmap, 2)?).min(MAX_CMAP_RECORDS);
        let mut best: Option<Coverage<'a>> = None;
        for i in 0..records {
            let at = 4 + i * 8;
            let platform = be16(cmap, at)?;
            let encoding = be16(cmap, at + 2)?;
            let table = cmap.get(be32(cmap, at + 4)? as usize..)?;
            let unicode = matches!((platform, encoding), (0, 0..=4) | (0, 6) | (3, 1) | (3, 10));
            if !unicode {
                continue;
            }
            match be16(table, 0)? {
                12 => {
                    let count = be32(table, 12)? as usize;
                    if table.len() < 16usize.checked_add(count.checked_mul(12)?)? {
                        return None;
                    }
                    // Full-repertoire coverage wins over a BMP-only subtable.
                    return Some(Coverage::Groups { table, count });
                }
                4 => {
                    let doubled = usize::from(be16(table, 6)?);
                    if doubled == 0 || !doubled.is_multiple_of(2) || table.len() < 16 + doubled * 4
                    {
                        return None;
                    }
                    best = Some(Coverage::Segments { table, doubled });
                }
                _ => {}
            }
        }
        best
    }

    pub fn units_per_em(&self) -> u16 {
        self.units_per_em
    }

    /// Glyph of a character. `.notdef` and out-of-range glyphs count as unmapped.
    pub fn glyph_index(&self, ch: char) -> Option<u16> {
        let code = u32::from(ch);
        let glyph = match self.coverage {
            Coverage::Groups { table, count } => {
                let (mut low, mut high) = (0usize, count);
                let mut found = None;
                while low < high {
                    let mid = low + (high - low) / 2;
                    let at = 16 + mid * 12;
                    let (start, end) = (be32(table, at)?, be32(table, at + 4)?);
                    if code < start {
                        high = mid;
                    } else if code > end {
                        low = mid + 1;
                    } else {
                        found = be32(table, at + 8)?.checked_add(code - start);
                        break;
                    }
                }
                found?
            }
            Coverage::Segments { table, doubled } => {
                let code = u16::try_from(code).ok()?;
                let segments = doubled / 2;
                let (ends, starts) = (14, 16 + doubled);
                let (deltas, offsets) = (16 + doubled * 2, 16 + doubled * 3);
                let (mut low, mut high) = (0usize, segments);
                while low < high {
                    let mid = low + (high - low) / 2;
                    if be16(table, ends + mid * 2)? < code {
                        low = mid + 1;
                    } else {
                        high = mid;
                    }
                }
                if low == segments {
                    return None;
                }
                let start = be16(table, starts + low * 2)?;
                if code < start {
                    return None;
                }
                let delta = be16(table, deltas + low * 2)?;
                let slot = offsets + low * 2;
                let offset = usize::from(be16(table, slot)?);
                let raw = if offset == 0 {
                    code
                } else {
                    let indirect = be16(table, slot + offset + usize::from(code - start) * 2)?;
                    if indirect == 0 {
                        return None;
                    }
                    indirect
                };
                u32::from(raw.wrapping_add(delta))
            }
        };
        u16::try_from(glyph)
            .ok()
            .filter(|glyph| *glyph != 0 && *glyph < self.glyphs)
    }

    /// Horizontal advance in font units. Trailing glyphs share the last long metric.
    pub fn advance(&self, glyph: u16) -> u16 {
        let slot = usize::from(glyph.min(self.long_metrics - 1));
        be16(self.hmtx, slot * 4).unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(values: &[u16]) -> Vec<u8> {
        values
            .iter()
            .flat_map(|value| value.to_be_bytes())
            .collect()
    }

    #[test]
    fn bmp_segments_map_by_delta_and_by_glyph_array() {
        // Windows BMP record at offset 12, then a format 4 subtable with three
        // segments: A..Z by delta, one Arabic letter through the glyph array, and the
        // closing 0xFFFF segment.
        let mut cmap = words(&[0, 1, 3, 1, 0, 12]);
        cmap.extend(words(&[
            4,
            42,
            0,
            6,
            4,
            1,
            2,
            0x5A,
            0x0639,
            0xFFFF,
            0,
            0x41,
            0x0639,
            0xFFFF,
            1u16.wrapping_sub(0x41),
            0,
            1,
            0,
            4,
            0,
            30,
        ]));
        let hmtx: Vec<u8> = (0..32u16)
            .flat_map(|glyph| words(&[500 + glyph, 0]))
            .collect();
        let face = Sfnt {
            coverage: Sfnt::coverage(&cmap).unwrap(),
            hmtx: &hmtx,
            long_metrics: 32,
            glyphs: 40,
            units_per_em: 1000,
        };
        assert_eq!(face.glyph_index('A'), Some(1));
        assert_eq!(face.glyph_index('Z'), Some(26));
        assert_eq!(face.glyph_index('ع'), Some(30));
        assert_eq!(face.glyph_index('a'), None);
        assert_eq!(face.glyph_index('\u{FFFF}'), None);
        assert_eq!(face.glyph_index('😀'), None);
        assert_eq!(face.advance(30), 530);
        assert_eq!(face.advance(39), 531);
    }

    #[test]
    fn truncated_or_foreign_data_never_parses() {
        assert!(Sfnt::parse(b"", 0).is_none());
        assert!(Sfnt::parse(b"wOFF\0\0\0\0\0\0\0\0", 0).is_none());
        assert!(Sfnt::parse(&[0, 1, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0], 0).is_none());
        assert!(Sfnt::parse(&[0, 1, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0], 1).is_none());
        // A cmap whose subtable offset points past the table.
        assert!(Sfnt::coverage(&words(&[0, 1, 3, 1, 0, 900])).is_none());
    }
}
