#![no_main]

use libfuzzer_sys::fuzz_target;
use maktab_wasm::sfnt::{Layout, Sfnt};

const SAMPLED: [char; 12] = [
    ' ',
    'A',
    '~',
    '\u{A0}',
    '\u{0627}',
    '\u{06FF}',
    '\u{2600}',
    '\u{FFFD}',
    '\u{FFFF}',
    '\u{10000}',
    '\u{1F600}',
    char::MAX,
];

// The first byte picks the collection index, the rest is the font.
fuzz_target!(|data: &[u8]| {
    let Some((index, font)) = data.split_first() else {
        return;
    };
    let index = u32::from(*index % 4);
    let Some(layout) = Layout::parse(font, index) else {
        assert!(Sfnt::parse(font, index).is_none());
        return;
    };
    let _ = layout.units_per_em();
    let Some(face) = layout.view(font) else {
        return;
    };
    let _ = face.units_per_em();
    for ch in SAMPLED {
        if let Some(glyph) = face.glyph_index(ch) {
            let _ = face.advance(glyph);
        }
    }
    for glyph in [0, 1, 0x7FFF, u16::MAX] {
        let _ = face.advance(glyph);
    }
});
