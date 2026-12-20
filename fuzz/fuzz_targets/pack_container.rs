#![no_main]

use libfuzzer_sys::fuzz_target;
use maktab_protocol::web::pack::parse_container;
use maktab_wasm::sfnt::Sfnt;

// Faces of a container that parses stay inside the buffer and never overlap.
fuzz_target!(|data: &[u8]| {
    if let Ok(contents) = parse_container(data) {
        let mut total = 0usize;
        for face in &contents.faces {
            assert!(!face.data.is_empty());
            total += face.data.len();
            if let Some(font) = Sfnt::parse(face.data, face.index) {
                if let Some(glyph) = font.glyph_index('A') {
                    let _ = font.advance(glyph);
                }
            }
        }
        assert!(total <= data.len());
    }
});
