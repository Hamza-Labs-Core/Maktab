//! A sheet makes room for what is typed as on the desktop: a column grows for a number, a row
//! for wrapped text, and one with a size of its own stays.
//!
//! The desktop has its fonts built in, and the web gets them in packs. One program cannot
//! have both, so this runs twice. With the feature `desktop-fonts` the engine is used as the
//! desktop app uses it, and the sizes go to the file that `MAKTAB_DESKTOP_SIZES` names.
//! Without it, the session of the worker gets the same edits and has to agree.
#![cfg(not(target_arch = "wasm32"))]

mod support;

use jadawel_core::clock::CivilDate as CoreCivilDate;
use jadawel_core::model::{Cell, CellStyle, ColumnSpec, RowSpec, Sheet};
use jadawel_core::write::write_xlsx;
use jadawel_core::{parse_bytes, EditSession, SecurityLimits, SourceFormat, Workbook};
use jadawel_render::NososShaper;
use maktab_protocol::web::frame::{Command, Op, Viewport};
use maktab_protocol::web::pack::{FaceFamily, PackId};
use maktab_protocol::web::sheet::{
    CellRef, CivilDate, ColId, GridEdit, GridViewport, RowId, SheetId,
};
use maktab_protocol::web::{LocalFormat, WebEngine};
use maktab_wasm::dispatch::EngineSession;
use maktab_wasm::fonts::FontStore;
use maktab_wasm::jadawel::JadawelSession;
use maktab_wasm::limits::Limits;
use std::path::PathBuf;
use std::sync::Arc;
use support::{face, pack, FaceSpec};

/// Row, column and text. Column B and row 5 have a size that somebody chose.
const EDITS: [(u32, u32, &str); 11] = [
    (0, 0, "1234567890"),
    (0, 1, "1234567890"),
    (1, 0, "123,456,789,012.55"),
    (2, 0, "31 December 2026 18:00"),
    (
        3,
        3,
        "\u{661}\u{662}\u{663}\u{664}\u{665}\u{666}\u{667}\u{668}\u{669}\u{660}\u{661}",
    ),
    (1, 2, "Total revenue by region and by month"),
    (2, 2, "إجمالي الإيرادات حسب المنطقة وحسب الشهر"),
    (4, 2, "Total revenue by region and by month"),
    (5, 3, "A text that is wider than its column"),
    (1, 2, "Total"),
    (0, 0, "5"),
];

fn from_env(name: &str) -> PathBuf {
    std::env::var_os(name)
        .unwrap_or_else(|| panic!("set {name}, as the job jadawel-engine in web.yml does"))
        .into()
}

/// The fonts as the worker installs them.
fn packs() -> FontStore {
    let font = |name: &str| {
        let path = from_env("MAKTAB_BASE_FONTS_DIR").join(name);
        std::fs::read(path).unwrap_or_else(|_| panic!("missing {name}"))
    };
    let faces = [
        face(FaceFamily::Carlito, font("Carlito-Regular.ttf")),
        face(FaceFamily::NotoNaskhArabic, font("NotoNaskhArabic.ttf")),
    ];
    let bold = FaceSpec {
        weight: 700,
        ..face(FaceFamily::Carlito, font("Carlito-Bold.ttf"))
    };
    let mut store = FontStore::new();
    for built in [
        pack(PackId::Base, 1, &faces),
        pack(PackId::Weights, 1, &[bold]),
    ] {
        store.install(&built.key, &built.compressed).unwrap();
    }
    store
}

fn file(rtl: bool, bold: bool) -> Vec<u8> {
    let mut book = Workbook::new("Sizes", SourceFormat::Xlsx);
    let mut style = CellStyle::default();
    style.font.bold = bold;
    let number_id = book.add_style(style.clone());
    style.alignment.wrap_text = true;
    let style_id = book.add_style(style);
    let mut sheet = Sheet::new("Sizes");
    sheet.right_to_left = rtl;
    let column = ColumnSpec {
        width_px: Some(30.0),
        ..ColumnSpec::default()
    };
    sheet.columns.insert(1, column);
    let row = RowSpec {
        height_px: Some(28.0),
        ..RowSpec::default()
    };
    sheet.rows.insert(4, row);
    for row in [1, 2, 4] {
        let cell = Cell {
            style_id,
            ..Cell::default()
        };
        sheet.set_cell(row, 2, cell);
    }
    for (row, col) in [(0, 0), (1, 0), (2, 0), (3, 3)] {
        let cell = Cell {
            style_id: number_id,
            ..Cell::default()
        };
        sheet.set_cell(row, col, cell);
    }
    book.sheets.push(sheet);
    write_xlsx(&book).unwrap()
}

/// Widths of the columns A to D and heights of the rows 1 to 6 in a saved file. A size that
/// is not in the file is 0.
type Sizes = ([f32; 4], [f32; 6]);

fn sizes(saved: &[u8]) -> Sizes {
    let book = parse_bytes(saved, Some("a.xlsx"), &SecurityLimits::default()).unwrap();
    let sheet = &book.sheets[0];
    let width = |col: usize| {
        sheet
            .columns
            .get(&(col as u32))
            .and_then(|spec| spec.width_px)
    };
    let height = |row: usize| {
        sheet
            .rows
            .get(&(row as u32))
            .and_then(|spec| spec.height_px)
    };
    (
        std::array::from_fn(|col| width(col).unwrap_or(0.0)),
        std::array::from_fn(|row| height(row).unwrap_or(0.0)),
    )
}

/// The sizes at first, after every edit, and after every undo.
fn on_the_desktop(bytes: &[u8]) -> Vec<Sizes> {
    let book = parse_bytes(bytes, Some("a.xlsx"), &SecurityLimits::default()).unwrap();
    let mut session = EditSession::from_workbook(book);
    session.set_text_measurer(Arc::new(NososShaper::new()));
    let date = CoreCivilDate::new(2026, 12, 25).unwrap();
    let saved = |session: &EditSession| sizes(&write_xlsx(session.workbook()).unwrap());
    let mut out = vec![saved(&session)];
    for (row, col, text) in EDITS {
        session.set_cell_input_on(0, row, col, text, date).unwrap();
        out.push(saved(&session));
    }
    for _ in EDITS {
        assert!(session.undo());
        out.push(saved(&session));
    }
    out
}

struct Web {
    session: JadawelSession,
    fonts: FontStore,
    /// Draw after every edit. A new worker after a crash does all edits before it draws.
    draws: bool,
    edits: u8,
    states: Vec<[u8; 32]>,
}

impl Web {
    fn open(bytes: &[u8], draws: bool) -> Self {
        let mut session = JadawelSession::new();
        session.open(LocalFormat::Xlsx, bytes).unwrap();
        Self {
            session,
            fonts: packs(),
            draws,
            edits: 0,
            states: Vec::new(),
        }
    }

    fn edit(&mut self, edit: GridEdit) {
        self.edits += 1;
        let op = Op {
            id: [self.edits; 16],
            command: Command::Grid(edit),
        };
        let patch = self.session.apply(&op, &self.fonts).unwrap();
        self.states.push(patch.fingerprint);
        if self.draws {
            let view = Viewport {
                x: 0,
                y: 0,
                w: 600,
                h: 300,
                scale: Viewport::UNIT_SCALE,
                font_epoch: 1,
            };
            let limits = Limits::for_engine(WebEngine::Jadawel);
            self.session.paint(view, &limits, &self.fonts).unwrap();
        }
    }

    fn sizes(&self) -> Sizes {
        sizes(&self.session.export(LocalFormat::Xlsx).unwrap())
    }

    /// How many pixels of the first row belong to column A on screen.
    fn seen_width(&self) -> usize {
        let view = GridViewport {
            sheet: SheetId(1),
            scroll_x: 0,
            scroll_y: 0,
            width_px: 600,
            height_px: 300,
            zoom_q: Viewport::UNIT_SCALE,
            active_row: RowId(0),
            active_col: ColId(0),
            sel_anchor_row: 0,
            sel_anchor_col: 0,
            sel_focus_row: 0,
            sel_focus_col: 0,
            dark: false,
            arabic: false,
            nav_epoch: 1,
            nav_seq: 1,
        };
        let is_a = |x: &i32| {
            let hit = self.session.sheet_hit_test(&view, *x, 32).unwrap().hit;
            hit == Some(CellRef::new(1, 0, 0))
        };
        (0..600).filter(is_a).count()
    }
}

/// The same edits through the worker, with what it draws and with what a crash repeats.
fn on_the_web(bytes: &[u8]) -> Vec<Sizes> {
    let date = CivilDate::new(2026, 12, 25).unwrap();
    let mut web = Web::open(bytes, true);
    let mut out = vec![web.sizes()];
    let before = web.seen_width();
    for (index, (row, col, text)) in EDITS.into_iter().enumerate() {
        web.edit(GridEdit::SetInput {
            at: CellRef::new(1, row, col),
            raw: text.into(),
            date,
        });
        out.push(web.sizes());
        if index == 0 {
            assert!(before > 0 && web.seen_width() > before, "{before}");
        }
    }
    for _ in EDITS {
        web.edit(GridEdit::Undo);
        out.push(web.sizes());
    }
    assert_eq!(web.seen_width(), before);

    let mut again = Web::open(bytes, false);
    for (row, col, text) in EDITS {
        again.edit(GridEdit::SetInput {
            at: CellRef::new(1, row, col),
            raw: text.into(),
            date,
        });
    }
    assert_eq!(again.sizes(), out[EDITS.len()]);
    for _ in EDITS {
        again.edit(GridEdit::Undo);
    }
    assert_eq!(again.states, web.states);
    out
}

#[test]
fn a_sheet_makes_room_as_on_the_desktop() {
    let path = from_env("MAKTAB_DESKTOP_SIZES");
    let is_desktop = cfg!(feature = "desktop-fonts");
    let files = [(false, false), (true, false), (false, true), (true, true)];
    let files = files.map(|(rtl, bold)| file(rtl, bold));
    let all = files.each_ref().map(|bytes| match is_desktop {
        true => on_the_desktop(bytes),
        false => on_the_web(bytes),
    });

    for steps in &all {
        let (first, last) = (steps[0], steps[EDITS.len()]);
        let after = |edit: usize| steps[edit];
        // A number of ten digits needs more than the usual width, and longer ones even more.
        assert_eq!(first.0[0], 0.0);
        assert!(after(1).0[0] > 0.0);
        assert!(after(3).0[0] > after(1).0[0], "{steps:?}");
        assert!(after(5).0[3] > 0.0, "Arabic digits: {steps:?}");
        // It does not shrink again, and neither text nor another number changes it.
        assert_eq!(last.0[0], after(4).0[0]);
        assert_eq!(last.0[3], after(5).0[3]);
        // A chosen size stays, and so does a column with nothing but text.
        assert!(first.0[1] > 0.0 && first.1[4] > 0.0);
        assert!(steps
            .iter()
            .all(|s| s.0[1] == first.0[1] && s.1[4] == first.1[4]));
        assert!(steps.iter().all(|s| s.0[2] == 0.0));
        // A row grows for wrapped text, Latin and Arabic, and shrinks with it.
        assert!(after(6).1[1] > 20.0 && after(7).1[2] > 20.0, "{steps:?}");
        assert!(after(10).1[1] < after(6).1[1], "{steps:?}");
        // Each undo takes back the room together with its text.
        for undone in 1..=EDITS.len() {
            assert_eq!(steps[EDITS.len() + undone], steps[EDITS.len() - undone]);
        }
    }

    // Bold text is wider, and is measured in bold.
    assert_ne!(all[0], all[2]);

    let said = format!("{all:#?}");
    if is_desktop {
        std::fs::write(path, said).unwrap();
        return;
    }
    let desktop = std::fs::read_to_string(path)
        .expect("run this with the feature desktop-fonts first, it writes the file");
    assert_eq!(said, desktop);
}

/// The web measures Arial with Carlito, which is narrower. Its column shows the number on the
/// web, but Excel needs more: https://github.com/Hamza-Labs-Core/Maktab/issues/163. Once that
/// is done, both widths are the same.
#[test]
fn a_number_in_arial_gets_less_room_than_on_the_desktop() {
    let path = from_env("MAKTAB_DESKTOP_SIZES").with_extension("arial.txt");
    let mut book = Workbook::new("Arial", SourceFormat::Xlsx);
    let mut style = CellStyle::default();
    style.font.family = "Arial".into();
    style.font.size_pt = 10.0;
    let style_id = book.add_style(style);
    let mut sheet = Sheet::new("Arial");
    let cell = Cell {
        style_id,
        ..Cell::default()
    };
    sheet.set_cell(0, 0, cell);
    book.sheets.push(sheet);
    let bytes = write_xlsx(&book).unwrap();
    let (row, col, text) = EDITS[0];

    if cfg!(feature = "desktop-fonts") {
        let book = parse_bytes(&bytes, Some("a.xlsx"), &SecurityLimits::default()).unwrap();
        let mut session = EditSession::from_workbook(book);
        session.set_text_measurer(Arc::new(NososShaper::new()));
        let date = CoreCivilDate::new(2026, 12, 25).unwrap();
        session.set_cell_input_on(0, row, col, text, date).unwrap();
        let width = sizes(&write_xlsx(session.workbook()).unwrap()).0[0];
        // Ten digits of Arial at 10 points are 74 pixels wide.
        assert!(width > 74.0, "{width}");
        std::fs::write(path, width.to_string()).unwrap();
        return;
    }
    let desktop: f32 = std::fs::read_to_string(path)
        .expect("run this with the feature desktop-fonts first, it writes the file")
        .parse()
        .unwrap();
    let mut web = Web::open(&bytes, false);
    web.edit(GridEdit::SetInput {
        at: CellRef::new(1, row, col),
        raw: text.into(),
        date: CivilDate::new(2026, 12, 25).unwrap(),
    });
    let width = web.sizes().0[0];
    // Ten digits of Carlito are 68 pixels wide, six or seven less.
    assert!(width > 68.0, "{width}");
    assert!(
        (5.0..=8.0).contains(&(desktop - width)),
        "{desktop} {width}"
    );
}
