//! The real Base pack faces. CI points `MAKTAB_BASE_FONTS_DIR` at them.
#![allow(dead_code)]

use crate::support::{self, face, BuiltPack};
use maktab_protocol::web::pack::{FaceFamily, PackId};
use std::path::Path;

pub fn pack() -> BuiltPack {
    let dir = std::env::var_os("MAKTAB_BASE_FONTS_DIR")
        .expect("set MAKTAB_BASE_FONTS_DIR to the pinned nosos-text fonts");
    let read = |name: &str| {
        std::fs::read(Path::new(&dir).join(name)).unwrap_or_else(|_| panic!("missing {name}"))
    };
    let faces = [
        face(FaceFamily::Carlito, read("Carlito-Regular.ttf")),
        face(FaceFamily::NotoNaskhArabic, read("NotoNaskhArabic.ttf")),
        face(FaceFamily::NososSymbols, read("NososSymbols.ttf")),
    ];
    support::pack(PackId::Base, 1, &faces)
}
