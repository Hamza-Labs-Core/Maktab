//! Seeded mutation loops over the two parsers that read untrusted bytes in the worker:
//! the font pack container and the sfnt table reader. Every mutant must be rejected or
//! read without a panic, an overflow or an out-of-bounds index.
//!
//! The synthetic fonts always run. CI also sets `MAKTAB_BASE_FONTS_DIR` to the pinned
//! Base pack TrueType files, so the same loops cover real `cmap` and `hmtx` tables.

mod support;

use maktab_protocol::web::pack::{
    build_container, parse_container, FaceFamily, FaceSource, PackId,
};
use maktab_wasm::sfnt::{Layout, Sfnt};
use std::path::{Path, PathBuf};
use support::{arabic_font, face, latin_font, pack, symbols_font};

/// xorshift64*: small, seeded and reproducible on every platform.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: usize) -> usize {
        if n == 0 {
            0
        } else {
            (self.next() % n as u64) as usize
        }
    }
}

/// Edits made to a buffer in place, undone after each round so large real fonts are
/// not copied once per mutant.
#[derive(Default)]
struct Undo(Vec<(usize, u8)>);

impl Undo {
    fn set(&mut self, data: &mut [u8], at: usize, value: u8) {
        if let Some(slot) = data.get_mut(at) {
            self.0.push((at, *slot));
            *slot = value;
        }
    }

    fn write(&mut self, data: &mut [u8], at: usize, bytes: &[u8]) {
        for (i, b) in bytes.iter().enumerate() {
            self.set(data, at.saturating_add(i), *b);
        }
    }

    fn revert(&mut self, data: &mut [u8]) {
        while let Some((at, old)) = self.0.pop() {
            data[at] = old;
        }
    }
}

/// Values that sit on the edges a length, count or offset check has to get right.
fn edge(rng: &mut Rng, len: usize) -> u32 {
    let len = len as u32;
    match rng.below(12) {
        0 => 0,
        1 => 1,
        2 => len.wrapping_sub(1),
        3 => len,
        4 => len.wrapping_add(1),
        5 => 0x7FFF_FFFF,
        6 => 0x8000_0000,
        7 => 0xFFFF_FFFF,
        8 => 0xFFFF,
        9 => 0x1_0000,
        10 => rng.below(len as usize + 1) as u32,
        _ => rng.next() as u32,
    }
}

fn be32_at(data: &[u8], at: usize) -> Option<usize> {
    let bytes = data.get(at..at.checked_add(4)?)?;
    Some(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize)
}

fn be16_at(data: &[u8], at: usize) -> Option<usize> {
    let bytes = data.get(at..at.checked_add(2)?)?;
    Some(u16::from_be_bytes([bytes[0], bytes[1]]) as usize)
}

/// Offset of a table in an unmutated single font, read from its directory.
fn table(data: &[u8], tag: &[u8; 4]) -> Option<usize> {
    let count = be16_at(data, 4)?;
    (0..count)
        .map(|i| 12 + i * 16)
        .find(|at| data.get(*at..*at + 4) == Some(tag.as_slice()))
        .and_then(|at| be32_at(data, at + 8))
}

/// Rewrite one count, offset or length field with an edge value.
fn rewrite_font_field(rng: &mut Rng, undo: &mut Undo, data: &mut [u8], tables: &Tables) {
    let len = data.len();
    let wide = edge(rng, len).to_be_bytes();
    let narrow = (edge(rng, len) as u16).to_be_bytes();
    match rng.below(10) {
        // Table directory: the table count, then one record's offset or length.
        0 => undo.write(data, 4, &narrow),
        1 | 2 => {
            let record = 12 + rng.below(tables.count.max(1)) * 16;
            undo.write(data, record + 8 + 4 * rng.below(2), &wide);
        }
        // `cmap`: subtable count, an encoding record, then the subtable's own fields.
        3 => undo.write(data, tables.cmap + 2, &narrow),
        4 => {
            let record = tables.cmap + 4 + rng.below(tables.subtables.max(1)) * 8;
            undo.write(data, record + 4, &wide);
        }
        5 | 6 => {
            let record = tables.cmap + 4 + rng.below(tables.subtables.max(1)) * 8;
            let subtable = tables.cmap + be32_at(data, record + 4).unwrap_or(0);
            let at = subtable.saturating_add(2 * rng.below(16));
            if rng.below(2) == 0 {
                undo.write(data, at, &narrow);
            } else {
                undo.write(data, at, &wide);
            }
        }
        // Glyph and metric counts, and the scale.
        7 => undo.write(data, tables.hhea + 34, &narrow),
        8 => undo.write(data, tables.maxp + 4, &narrow),
        _ => undo.write(data, tables.head + 18, &narrow),
    }
}

struct Tables {
    count: usize,
    cmap: usize,
    subtables: usize,
    head: usize,
    hhea: usize,
    maxp: usize,
}

impl Tables {
    fn of(data: &[u8]) -> Self {
        let cmap = table(data, b"cmap").unwrap_or(0);
        Self {
            count: be16_at(data, 4).unwrap_or(0),
            cmap,
            subtables: be16_at(data, cmap + 2).unwrap_or(0),
            head: table(data, b"head").unwrap_or(0),
            hhea: table(data, b"hhea").unwrap_or(0),
            maxp: table(data, b"maxp").unwrap_or(0),
        }
    }
}

/// Characters to look up. Every font has at least one of them: letters, or for a font
/// of signs `ELEMENT OF`.
const SAMPLED: [char; 25] = [
    '\0',
    ' ',
    'A',
    'z',
    '~',
    '\u{7F}',
    '\u{A0}',
    '\u{FF}',
    '\u{0600}',
    '\u{0627}',
    '\u{0644}',
    '\u{06FF}',
    '\u{200F}',
    '\u{2208}',
    '\u{2600}',
    '\u{D7FF}',
    '\u{E000}',
    '\u{FB50}',
    '\u{FEFF}',
    '\u{FFFD}',
    '\u{FFFF}',
    '\u{10000}',
    '\u{1F600}',
    '\u{E0001}',
    char::MAX,
];

/// Parse and read a font the way the worker does. Returns how many glyphs resolved,
/// which keeps the reads from being optimized away.
fn exercise(rng: &mut Rng, data: &[u8]) -> usize {
    let mut resolved = 0;
    for index in [0, 1, u32::MAX] {
        let Some(layout) = Layout::parse(data, index) else {
            assert!(Sfnt::parse(data, index).is_none());
            continue;
        };
        let _ = layout.units_per_em();
        let Some(font) = layout.view(data) else {
            continue;
        };
        let _ = font.units_per_em();
        for ch in SAMPLED {
            if let Some(glyph) = font.glyph_index(ch) {
                resolved += 1;
                let _ = font.advance(glyph);
            }
        }
        for _ in 0..8 {
            let Some(ch) = char::from_u32(rng.below(0x11_0000) as u32) else {
                continue;
            };
            if let Some(glyph) = font.glyph_index(ch) {
                resolved += 1;
                let _ = font.advance(glyph);
            }
        }
        for glyph in [0, 1, 0x7FFF, u16::MAX, rng.next() as u16] {
            let _ = font.advance(glyph);
        }
    }
    resolved
}

fn mutate_font(name: &str, original: &[u8], rounds: usize, seed: u64) {
    let mut rng = Rng(seed | 1);
    let mut data = original.to_vec();
    let tables = Tables::of(original);
    let mut undo = Undo::default();
    let intact = exercise(&mut rng, &data);
    assert!(intact > 0, "{name}: the unmutated font must resolve glyphs");

    for _ in 0..rounds {
        match rng.below(4) {
            0 => {
                for _ in 0..1 + rng.below(8) {
                    let at = rng.below(data.len());
                    let bit = 1u8 << rng.below(8);
                    let value = data[at] ^ bit;
                    undo.set(&mut data, at, value);
                }
            }
            1 => {
                // Flips near the front, where the directory and `cmap` usually sit.
                let front = data.len().min(4096);
                for _ in 0..1 + rng.below(4) {
                    let at = rng.below(front);
                    let value = rng.next() as u8;
                    undo.set(&mut data, at, value);
                }
            }
            _ => {
                for _ in 0..1 + rng.below(3) {
                    rewrite_font_field(&mut rng, &mut undo, &mut data, &tables);
                }
            }
        }
        exercise(&mut rng, &data);
        // The same mutant cut short, then the original cut short.
        let cut = rng.below(data.len() + 1);
        exercise(&mut rng, &data[..cut]);
        undo.revert(&mut data);
        exercise(&mut rng, &data[..cut]);
    }
    assert_eq!(data, original, "{name}: every mutation must be undone");
}

fn exercise_container(rng: &mut Rng, raw: &[u8]) {
    let Ok(contents) = parse_container(raw) else {
        return;
    };
    let _ = (contents.id, contents.version);
    let mut total = 0usize;
    for face in &contents.faces {
        assert!(!face.data.is_empty());
        total += face.data.len();
        let _ = (face.family, face.weight, face.italic, face.sha256);
        if let Some(font) = Sfnt::parse(face.data, face.index) {
            let ch = SAMPLED[rng.below(SAMPLED.len())];
            if let Some(glyph) = font.glyph_index(ch) {
                let _ = font.advance(glyph);
            }
        }
    }
    assert!(
        total <= raw.len(),
        "faces never overlap or leave the buffer"
    );
}

fn mutate_container(name: &str, original: &[u8], rounds: usize, seed: u64) {
    let mut rng = Rng(seed | 1);
    assert!(
        parse_container(original).is_ok(),
        "{name}: the unmutated container must parse"
    );
    let mut data = original.to_vec();
    let mut undo = Undo::default();
    // The head and the face records are the only structured part of a container.
    let head = data.len().min(1024);

    for _ in 0..rounds {
        match rng.below(4) {
            0 => {
                for _ in 0..1 + rng.below(8) {
                    let at = rng.below(data.len());
                    let bit = 1u8 << rng.below(8);
                    let value = data[at] ^ bit;
                    undo.set(&mut data, at, value);
                }
            }
            1 => {
                for _ in 0..1 + rng.below(4) {
                    let at = rng.below(head);
                    let value = rng.next() as u8;
                    undo.set(&mut data, at, value);
                }
            }
            _ => {
                for _ in 0..1 + rng.below(3) {
                    let at = rng.below(head);
                    let len = data.len();
                    let wide = edge(&mut rng, len).to_be_bytes();
                    let wide_le = edge(&mut rng, len).to_le_bytes();
                    match rng.below(4) {
                        0 => undo.write(&mut data, at, &wide),
                        1 => undo.write(&mut data, at, &wide_le),
                        2 => undo.write(&mut data, at, &wide[2..]),
                        _ => undo.write(&mut data, at, &wide[3..]),
                    }
                }
            }
        }
        exercise_container(&mut rng, &data);
        let cut = rng.below(data.len() + 1);
        exercise_container(&mut rng, &data[..cut]);
        undo.revert(&mut data);
        exercise_container(&mut rng, &data[..cut]);
    }
    assert_eq!(data, original, "{name}: every mutation must be undone");
}

fn collect_fonts(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_fonts(&path, out);
        } else if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("ttf") || e.eq_ignore_ascii_case("otf"))
        {
            out.push(path);
        }
    }
}

/// The real Base pack fonts, when CI points at them. Empty on a plain `cargo test`.
fn real_fonts() -> Vec<(String, Vec<u8>)> {
    let Some(dir) = std::env::var_os("MAKTAB_BASE_FONTS_DIR") else {
        return Vec::new();
    };
    let mut paths = Vec::new();
    collect_fonts(Path::new(&dir), &mut paths);
    paths.sort();
    let fonts: Vec<(String, Vec<u8>)> = paths
        .into_iter()
        .filter_map(|path| {
            let name = path.file_name()?.to_string_lossy().into_owned();
            Some((name, std::fs::read(&path).ok()?))
        })
        .filter(|(_, data)| Sfnt::parse(data, 0).is_some())
        .collect();
    assert!(
        !fonts.is_empty(),
        "MAKTAB_BASE_FONTS_DIR is set but holds no readable TrueType font"
    );
    fonts
}

#[test]
fn mutated_synthetic_fonts_never_panic_the_reader() {
    for (seed, (name, font)) in [
        ("latin", latin_font()),
        ("arabic", arabic_font()),
        ("symbols", symbols_font()),
    ]
    .into_iter()
    .enumerate()
    {
        mutate_font(name, &font, 6000, 0x5EED_0001 + seed as u64);
    }
}

#[test]
fn mutated_base_pack_fonts_never_panic_the_reader() {
    for (seed, (name, font)) in real_fonts().into_iter().enumerate() {
        mutate_font(&name, &font, 4000, 0x5EED_1001 + seed as u64);
    }
}

#[test]
fn mutated_synthetic_containers_never_panic_the_parser() {
    let base = pack(
        PackId::Base,
        1,
        &[
            face(FaceFamily::Carlito, latin_font()),
            face(FaceFamily::NotoNaskhArabic, arabic_font()),
        ],
    );
    mutate_container("base", &base.raw, 8000, 0x5EED_2001);
    let symbols = pack(
        PackId::Symbols,
        3,
        &[face(FaceFamily::Carlito, symbols_font())],
    );
    mutate_container("symbols", &symbols.raw, 4000, 0x5EED_2002);
}

#[test]
fn mutated_base_pack_containers_never_panic_the_parser() {
    let fonts = real_fonts();
    if fonts.is_empty() {
        return;
    }
    // A container of real faces, laid out exactly as the staged Base pack is.
    let families = FaceFamily::ALL;
    let mut budget = 8 * 1024 * 1024usize;
    let sources: Vec<FaceSource<'_>> = fonts
        .iter()
        .filter(|(_, data)| {
            let fits = data.len() <= budget;
            if fits {
                budget -= data.len();
            }
            fits
        })
        .take(families.len())
        .enumerate()
        .map(|(i, (_, data))| FaceSource {
            family: families[i],
            weight: 400,
            italic: false,
            index: 0,
            sha256: [0; 32],
            data,
        })
        .collect();
    let raw = build_container(PackId::Base, 1, &sources);
    mutate_container("real base", &raw, 3000, 0x5EED_3001);
}
