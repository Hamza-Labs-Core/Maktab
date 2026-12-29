//! The three faces this app carries: Carlito in two weights and Noto Naskh Arabic.
//!
//! The engines are built without their bundled fonts, so the binary holds one copy. Each engine
//! has a text registry of its own that copies what it is given, so a registry is filled only
//! when the first document of its kind opens.

use crate::demo::EngineKind;
use std::sync::OnceLock;

pub const CARLITO_REGULAR: &[u8] = include_bytes!("../assets/fonts/Carlito-Regular.ttf");
pub const CARLITO_BOLD: &[u8] = include_bytes!("../assets/fonts/Carlito-Bold.ttf");
/// Variable from 400 to 700, so one file gives both weights.
pub const NASKH: &[u8] = include_bytes!("../assets/fonts/NotoNaskhArabic.ttf");

/// SHA-256 of the files above, in the same order.
pub const DIGESTS: [&str; 3] = [
    "f6418f708baede9789daef5d458c0f53d2a888af9820e8062934e504fedc6595",
    "bb5d20f79b82599ec72983597437373a80f2d2085fa91fc144fd74e876a594db",
    "67b5a525a661b607971fbd3f96a81b89d3a768e74534fca84f18ac97e6fab72f",
];

/// Bytes one registry copies.
pub const REGISTRY_BYTES: u64 =
    (CARLITO_REGULAR.len() + CARLITO_BOLD.len() + 2 * NASKH.len()) as u64;

const FACES: [(&str, u16, &[u8]); 4] = [
    ("Carlito", 400, CARLITO_REGULAR),
    ("Carlito", 700, CARLITO_BOLD),
    ("Noto Naskh Arabic", 400, NASKH),
    ("Noto Naskh Arabic", 700, NASKH),
];

macro_rules! fill {
    ($registry:ty) => {{
        static DONE: OnceLock<()> = OnceLock::new();
        DONE.get_or_init(|| {
            let registry = <$registry>::default();
            for (family, weight, data) in FACES {
                if registry.register(family, weight, false, data, 0).is_err() {
                    tracing::warn!(name: "font.register", outcome = "refused", "face not registered");
                }
            }
        });
    }};
}

/// Make sure the engine for `kind` can shape Latin and Arabic. PDF files bring their own
/// fonts, or use the metric substitutes inside the PDF renderer.
pub fn ensure(kind: EngineKind) {
    match kind {
        EngineKind::Wathaeq => {}
        EngineKind::Nosos => fill!(nosos_text::FontRegistry),
        EngineKind::Jadawel => fill!(jadawel_render::FontRegistry),
        EngineKind::Shara2e7 => {
            fill!(shara2e7_core::FontRegistry);
            fill!(shara2e7_render::FontRegistry);
        }
        EngineKind::Rosoom => fill!(rosoom_render::FontRegistry),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_embedded_fonts_are_the_pinned_files() {
        for (data, expected) in [CARLITO_REGULAR, CARLITO_BOLD, NASKH].iter().zip(DIGESTS) {
            let digest: String = maktab_crypto::sha256(data)
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect();
            assert_eq!(digest, expected);
        }
    }
}
