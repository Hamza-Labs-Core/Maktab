//! Pinned OFL Noto Naskh Arabic (Nosos f343ecd), supplied on demand.
use super::*;
use harfrust::{Direction, FontRef, GlyphId, ShapeOptions, ShaperData, UnicodeBuffer};
use read_fonts::TableProvider;
use std::collections::BTreeMap;
use subsetter::GlyphRemapper;
use unicode_bidi::BidiInfo;

pub struct Font<'a> {
    face: FontRef<'a>,
    shaping: ShaperData,
    data: &'a [u8],
    glyphs: GlyphRemapper,
    unicode: BTreeMap<u16, String>,
}

fn hex(text: &str) -> String {
    let mut out = String::new();
    for unit in text.encode_utf16() {
        write!(out, "{unit:04X}").unwrap();
    }
    out
}

impl<'a> Font<'a> {
    pub fn new(data: &'a [u8]) -> Result<Self> {
        if data.len() != 307592
            || format!("{:x}", Sha256::digest(data))
                != "67b5a525a661b607971fbd3f96a81b89d3a768e74534fca84f18ac97e6fab72f"
        {
            return Err(Error::Unsupported);
        }
        let face = FontRef::new(data).map_err(|_| Error::Unsupported)?;
        Ok(Self {
            data,
            shaping: ShaperData::new(&face),
            face,
            glyphs: GlyphRemapper::new(),
            unicode: BTreeMap::new(),
        })
    }

    /// Absolute positions use visual run order. ActualText retains authored order,
    /// including combining marks and the original digit set.
    pub fn line(&mut self, ops: &mut String, line: &Line, height: f32) -> Result<()> {
        let text = &line.text;
        if text.is_empty()
            || text.len() > 4096
            || text.chars().any(char::is_control)
            || !(4..=144).contains(&line.size)
        {
            return Err(Error::Unsupported);
        }
        let bidi = BidiInfo::new(text, None);
        if bidi.paragraphs.len() != 1 {
            return Err(Error::Unsupported);
        }
        let para = &bidi.paragraphs[0];
        let (levels, runs) = bidi.visual_runs(para, para.range.clone());
        let shaper = self.shaping.shaper(&self.face).build();
        let scale = line.size as f32 / shaper.units_per_em() as f32;
        let mut pen = 0.;
        let mut placed = Vec::new();
        for run in runs {
            let mut buffer = UnicodeBuffer::new();
            let piece = &text[run.clone()];
            buffer.push_str(piece);
            buffer.set_direction(if levels[run.start].is_rtl() {
                Direction::RightToLeft
            } else {
                Direction::LeftToRight
            });
            buffer.guess_segment_properties();
            let shaped = shaper.shape(buffer, ShapeOptions::new());
            let mut ends: std::collections::BTreeSet<_> = shaped
                .glyph_infos()
                .iter()
                .map(|g| g.cluster as usize)
                .collect();
            ends.insert(piece.len());
            for (g, p) in shaped.glyph_infos().iter().zip(shaped.glyph_positions()) {
                if g.glyph_id == 0 {
                    return Err(Error::Unsupported);
                }
                let cid = self.glyphs.remap(g.glyph_id as u16);
                let start = g.cluster as usize;
                let end = *ends.range(start + 1..).next().ok_or(Error::Unsupported)?;
                self.unicode
                    .entry(cid)
                    .or_insert_with(|| hex(&piece[start..end]));
                placed.push((
                    cid,
                    pen + p.x_offset as f32 * scale,
                    p.y_offset as f32 * scale,
                ));
                pen += p.x_advance as f32 * scale;
            }
        }
        if pen > line.width || placed.is_empty() {
            return Err(Error::Unsupported);
        }
        let left = line.x
            + if para.level.is_rtl() {
                line.width - pen
            } else {
                0.
            };
        writeln!(
            ops,
            "/Span << /ActualText <FEFF{}> >> BDC BT /F {} Tf",
            hex(text),
            line.size
        )
        .unwrap();
        for (cid, x, y) in placed {
            let x = left + x;
            let y = height - line.baseline + y;
            writeln!(ops, "1 0 0 1 {x:.4} {y:.4} Tm <{cid:04X}> Tj").unwrap();
        }
        ops.push_str("ET EMC\n");
        Ok(())
    }

    pub fn embed(self, b: &mut PdfBuilder, id: u32) -> Result<()> {
        let data = subsetter::subset(self.data, 0, &self.glyphs).map_err(|_| Error::Unsupported)?;
        let tag: String = Sha256::digest(&data)[..6]
            .iter()
            .map(|v| char::from(b'A' + v % 26))
            .collect();
        let name = V::name(format!("{tag}+NotoNaskhArabic-Regular").as_bytes());
        let file = b
            .try_add_object(V::Stream {
                dict: vec![(b"Length1".to_vec(), V::Int(data.len() as i64))],
                data,
            })
            .map_err(invalid)?;
        let desc = b
            .try_add_object(dict(&[
                ("Type", V::name(b"FontDescriptor")),
                ("FontName", name.clone()),
                ("Flags", V::Int(4)),
                ("FontBBox", V::rect(-1200., -700., 2200., 1600.)),
                ("ItalicAngle", V::Int(0)),
                ("Ascent", V::Int(1069)),
                ("Descent", V::Int(-634)),
                ("CapHeight", V::Int(700)),
                ("StemV", V::Int(80)),
                ("FontFile2", V::obj_ref(file)),
            ]))
            .map_err(invalid)?;
        let metrics = self.face.hmtx().map_err(|_| Error::Unsupported)?;
        let units = self.shaping.shaper(&self.face).build().units_per_em();
        let mut widths = Vec::new();
        for gid in self.glyphs.remapped_gids() {
            let width = metrics
                .advance(GlyphId::new(u32::from(gid)))
                .ok_or(Error::Unsupported)?;
            widths.push(V::Int(i64::from(width) * 1000 / i64::from(units)));
        }
        let cid = b
            .try_add_object(dict(&[
                ("Type", V::name(b"Font")),
                ("Subtype", V::name(b"CIDFontType2")),
                ("BaseFont", name.clone()),
                ("CIDToGIDMap", V::name(b"Identity")),
                ("FontDescriptor", V::obj_ref(desc)),
                ("W", V::Array(vec![V::Int(0), V::Array(widths)])),
                (
                    "CIDSystemInfo",
                    dict(&[
                        ("Registry", V::Str(b"Adobe".to_vec())),
                        ("Ordering", V::Str(b"Identity".to_vec())),
                        ("Supplement", V::Int(0)),
                    ]),
                ),
            ]))
            .map_err(invalid)?;
        let mut cmap=String::from("/CIDInit /ProcSet findresource begin 12 dict begin begincmap\n/CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n/CMapName /Maktab def /CMapType 2 def\n1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n");
        for (code, value) in self.unicode {
            writeln!(cmap, "1 beginbfchar\n<{code:04X}> <{value}>\nendbfchar").unwrap();
        }
        cmap.push_str("endcmap CMapName currentdict /CMap defineresource pop end end");
        let map = b.try_add_object(stream(cmap)).map_err(invalid)?;
        b.set_object(
            id,
            dict(&[
                ("Type", V::name(b"Font")),
                ("Subtype", V::name(b"Type0")),
                ("BaseFont", name),
                ("Encoding", V::name(b"Identity-H")),
                ("DescendantFonts", V::Array(vec![V::obj_ref(cid)])),
                ("ToUnicode", V::obj_ref(map)),
            ]),
        );
        Ok(())
    }
}
