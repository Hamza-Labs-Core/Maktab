//! A sheet on the web is laid out and drawn as on the desktop: the same widths, the same
//! numbers cut off, the same pixels, for regular and bold, Latin and Arabic.
//!
//! The desktop has its fonts built in, and the web gets them in packs. One program cannot
//! have both, so this runs twice. With the feature `desktop-fonts` it writes down what the
//! desktop does, to the file that `MAKTAB_DESKTOP_SHEET` names. Without it, the same code
//! runs on the fonts of the packs, which `MAKTAB_BASE_FONTS_DIR` holds, and has to agree.
#![cfg(not(target_arch = "wasm32"))]

mod support;

use jadawel_core::model::{Cell, CellStyle, ColumnSpec, RowSpec, Sheet};
use jadawel_core::text::{TextMeasurer, TextStyleSpec};
use jadawel_core::write::write_xlsx;
use jadawel_core::{CellValue, DisplayCommand, GridLayout, SourceFormat, Workbook};
use jadawel_render::NososShaper;
use maktab_protocol::web::frame::Viewport;
use maktab_protocol::web::pack::{FaceFamily, PackId};
use maktab_protocol::web::{LocalFormat, WebEngine};
use maktab_wasm::dispatch::EngineSession;
use maktab_wasm::fonts::{sha256, FontStore};
use maktab_wasm::jadawel::JadawelSession;
use maktab_wasm::limits::Limits;
use std::fmt::Write;
use std::path::PathBuf;
use support::{face, pack, BuiltPack, FaceSpec};

const TEXTS: [&str; 5] = [
    "Total revenue by region",
    "1,234,567.89",
    "##########",
    "إجمالي الإيرادات حسب المنطقة",
    "المجموع ١٬٢٣٤٫٥٦",
];
const NUMBERS: [f64; 4] = [1_234_567.891, 45_250.5, -98_765.432_1, 0.000_123_456];

fn from_env(name: &str) -> PathBuf {
    std::env::var_os(name)
        .unwrap_or_else(|| panic!("set {name}, as the job jadawel-engine in web.yml does"))
        .into()
}

fn font(name: &str) -> Vec<u8> {
    let path = from_env("MAKTAB_BASE_FONTS_DIR").join(name);
    std::fs::read(path).unwrap_or_else(|_| panic!("missing {name}"))
}

fn regular_pack() -> BuiltPack {
    let faces = [
        face(FaceFamily::Carlito, font("Carlito-Regular.ttf")),
        face(FaceFamily::NotoNaskhArabic, font("NotoNaskhArabic.ttf")),
    ];
    pack(PackId::Base, 1, &faces)
}

fn bold_pack() -> BuiltPack {
    let face = FaceSpec {
        weight: 700,
        ..face(FaceFamily::Carlito, font("Carlito-Bold.ttf"))
    };
    pack(PackId::Weights, 1, &[face])
}

/// Packs as the worker installs them.
fn store(packs: &[BuiltPack]) -> FontStore {
    let mut store = FontStore::new();
    for built in packs {
        store.install(&built.key, &built.compressed).unwrap();
    }
    store
}

/// Every number, with and without a format, regular and bold, in columns from far too narrow
/// to wide enough, and two titles that need more than one line.
fn workbook() -> Workbook {
    let mut book = Workbook::new("Fonts", SourceFormat::Xlsx);
    let mut sheet = Sheet::new("Fonts");
    for col in 0..22 {
        let width_px = Some(12.0 + 4.0 * col as f32);
        sheet.columns.insert(
            col,
            ColumnSpec {
                width_px,
                ..ColumnSpec::default()
            },
        );
    }
    let mut row = 0;
    for bold in [false, true] {
        for code in [None, Some("#,##0.00")] {
            let mut style = CellStyle::default();
            style.font.bold = bold;
            if let Some(code) = code {
                style.num_fmt_id = 4;
                style.num_fmt_code = Some(code.into());
            }
            let style_id = book.add_style(style);
            for number in NUMBERS {
                for col in 0..22 {
                    let value = CellValue::Number(number);
                    let cell = Cell {
                        value,
                        style_id,
                        ..Cell::default()
                    };
                    sheet.set_cell(row, col, cell);
                }
                row += 1;
            }
        }
        let mut style = CellStyle::default();
        style.font.bold = bold;
        style.alignment.wrap_text = true;
        let style_id = book.add_style(style);
        for (col, text) in [(18, TEXTS[0]), (20, TEXTS[3])] {
            let value = CellValue::text(text);
            let cell = Cell {
                value,
                style_id,
                ..Cell::default()
            };
            sheet.set_cell(row, col, cell);
        }
        let height_px = Some(80.0);
        sheet.rows.insert(
            row,
            RowSpec {
                height_px,
                ..RowSpec::default()
            },
        );
        row += 1;
    }
    book.sheets.push(sheet);
    book
}

fn width(shaper: &NososShaper, text: &str, size: f32, bold: bool) -> f32 {
    let style = TextStyleSpec {
        font_size_pt: size,
        bold,
        rtl: jadawel_core::text::is_rtl_text(text),
        ..TextStyleSpec::default()
    };
    shaper.measure(text, &style, None).width
}

/// The first sheet of a workbook, drawn by the session of the worker, which gives the engine
/// its fonts first.
fn painted(book: &Workbook, w: u32, h: u32, fonts: &FontStore) -> Vec<u8> {
    let bytes = write_xlsx(book).unwrap();
    let mut session = JadawelSession::new();
    session.open(LocalFormat::Xlsx, &bytes).unwrap();
    let view = Viewport {
        x: 0,
        y: 0,
        w,
        h,
        scale: Viewport::UNIT_SCALE,
        font_epoch: 0,
    };
    let limits = Limits::for_engine(WebEngine::Jadawel);
    session.paint(view, &limits, fonts).unwrap().data
}

/// A sheet with one text in a wide column.
fn picture(text: &str, bold: bool, fonts: &FontStore) -> Vec<u8> {
    let mut book = Workbook::new("Text", SourceFormat::Xlsx);
    let mut style = CellStyle::default();
    style.font.bold = bold;
    let style_id = book.add_style(style);
    let mut sheet = Sheet::new("Text");
    let width_px = Some(400.0);
    sheet.columns.insert(
        1,
        ColumnSpec {
            width_px,
            ..ColumnSpec::default()
        },
    );
    let value = CellValue::text(text);
    let cell = Cell {
        value,
        style_id,
        ..Cell::default()
    };
    sheet.set_cell(2, 1, cell);
    book.sheets.push(sheet);
    painted(&book, 640, 160, fonts)
}

/// All that the fonts decide, one thing in a line.
fn drawn(fonts: &FontStore) -> String {
    let book = workbook();
    let pixels = painted(&book, 1400, 620, fonts);

    let mut out = String::new();
    let shaper = NososShaper::new();
    for text in TEXTS {
        for size in [11.0, 14.0, 24.0] {
            for bold in [false, true] {
                let width = width(&shaper, text, size, bold);
                writeln!(out, "width {width} of {text} at {size}, bold: {bold}").unwrap();
            }
        }
    }
    let sheet = &book.sheets[0];
    let window = jadawel_core::Viewport {
        width: 1400.0,
        height: 620.0,
        ..Default::default()
    };
    let list = GridLayout::for_sheet(sheet).build_display_list(&book, sheet, &window, &shaper);
    for command in &list.commands {
        if let DisplayCommand::DrawText {
            rect, text, style, ..
        } = command
        {
            let (bold, size) = (style.bold, style.font_size_pt);
            writeln!(out, "text {text:?} at {rect:?}, size {size}, bold: {bold}").unwrap();
        }
    }
    let ink = pixels.iter().filter(|&&part| part < 128).count();
    writeln!(out, "pixels {:02x?}, {ink} dark", sha256(&pixels)).unwrap();
    out
}

#[test]
fn a_sheet_looks_as_on_the_desktop() {
    let file = from_env("MAKTAB_DESKTOP_SHEET");
    if cfg!(feature = "desktop-fonts") {
        std::fs::write(&file, drawn(&FontStore::new())).unwrap();
        return;
    }
    let desktop = std::fs::read_to_string(&file)
        .expect("run this with the feature desktop-fonts first, it writes the file");
    let fonts = store(&[regular_pack(), bold_pack()]);
    let web = drawn(&fonts);
    for (line, (web, desktop)) in web.lines().zip(desktop.lines()).enumerate() {
        assert_eq!(web, desktop, "line {line}");
    }
    assert_eq!(web.lines().count(), desktop.lines().count());

    // Some of these columns are too narrow for a number, whatever its weight.
    for bold in [false, true] {
        let ending = format!("bold: {bold}");
        let is_cut = |line: &&str| line.starts_with("text \"##") && line.ends_with(&ending);
        let cut = web.lines().filter(is_cut).count();
        println!("{cut} numbers shown as ##, bold: {bold}");
        assert!(cut > 0, "none is cut off, bold: {bold}");
    }

    // Bold is a font of its own, not the regular one under another name. Some characters are
    // equally wide in both fonts, such as the digits and "#", but all have more ink in bold.
    let (regular, bold) = (store(&[regular_pack()]), store(&[bold_pack()]));
    let advance = |fonts: &FontStore, text: &str| -> u32 {
        let glyphs = text.chars().map(|ch| fonts.glyph(ch).unwrap());
        glyphs.map(|glyph| u32::from(glyph.advance)).sum()
    };
    let shaper = NososShaper::new();
    let empty = picture("", false, &fonts);
    for text in TEXTS {
        let widths = [false, true].map(|bold| width(&shaper, text, 24.0, bold));
        assert!(widths[0] > 0.0, "{text}");
        // The Arabic font is variable, and its letters depend on those beside them.
        if text.is_ascii() && advance(&regular, text) != advance(&bold, text) {
            assert_ne!(widths[0], widths[1], "{text}");
        }
        let [regular, bold] = [false, true].map(|bold| {
            let drawn = picture(text, bold, &fonts);
            let parts = drawn.iter().zip(&empty);
            parts.map(|(a, b)| u64::from(a.abs_diff(*b))).sum::<u64>()
        });
        assert!(regular > 0, "{text}");
        assert!(bold * 100 > regular * 112, "{text}: {regular} {bold}");
    }
    assert_eq!(advance(&regular, "#"), advance(&bold, "#"));
    assert_ne!(advance(&regular, TEXTS[0]), advance(&bold, TEXTS[0]));
}
