//! S01-05 recalculation provenance, external references, circular/unsupported formulas,
//! fill, undo/redo, and XLSX round-trip export tests.
#![cfg(not(target_arch = "wasm32"))]

mod support;

use jadawel_core::model::{Cell, CellValue, MergedRange, Sheet, SourceFormat, Workbook};
use jadawel_core::write::write_xlsx;
use maktab_protocol::web::frame::{
    engine_release, release_tag, Command, Envelope, Op, Reply, Request, SheetEdit, Viewport,
    PROTOCOL_VERSION, WEB_RELEASE,
};
use maktab_protocol::web::sheet::{
    CellDetail, CellRef, CellValueState, CivilDate, ColId, GridEdit, GridFillDirection, GridPatch,
    GridViewport, RowId, SheetId, SheetReply, SheetRequest, StaleReason, WorkbookSummary,
};
use maktab_protocol::web::{LocalFormat, WebEngine, WebErrorCode};
use maktab_wasm::dispatch::{Dispatcher, Inbound, Payload};
use maktab_wasm::jadawel::JadawelSession;
use std::sync::Arc;
use support::base_pack;

struct Rig {
    dispatcher: Dispatcher<JadawelSession>,
    session: [u8; 16],
    seq: u32,
    rev: u32,
}

impl Rig {
    fn new() -> Self {
        let dispatcher = Dispatcher::new(
            WebEngine::Jadawel,
            release_tag(WEB_RELEASE),
            JadawelSession::new(),
        );
        let mut rig = Self {
            dispatcher,
            session: *b"JADAWEL-RECALC16",
            seq: 0,
            rev: 0,
        };
        assert!(matches!(
            rig.send(
                Request::Hello {
                    engine: WebEngine::Jadawel,
                    release: engine_release(WebEngine::Jadawel, release_tag(WEB_RELEASE)),
                    bitmap: false,
                },
                None
            )
            .0,
            Reply::Ready(_)
        ));
        let pack = base_pack();
        assert!(matches!(
            rig.send(Request::Install(pack.key), Some(&pack.compressed))
                .0,
            Reply::Installed(_)
        ));
        rig
    }

    fn send(&mut self, body: Request, payload: Option<&[u8]>) -> (Reply, Payload) {
        self.seq += 1;
        let header = Envelope {
            v: PROTOCOL_VERSION,
            session: self.session,
            generation: 1,
            request: self.seq,
            rev: self.rev,
            view: 1,
            body,
        }
        .encode()
        .unwrap();
        let inbound = payload.map_or(Inbound::None, Inbound::Bytes);
        let out = self.dispatcher.handle(&header, inbound).unwrap();
        let env = Envelope::<Reply>::decode(&out.header).unwrap();
        if let Reply::Applied { next, .. } = &env.body {
            self.rev = *next;
        }
        (env.body, out.payload)
    }

    fn cell(&mut self, sheet: u32, row: u32, col: u32) -> maktab_protocol::web::sheet::CellDetail {
        match self
            .send(
                Request::Sheet(SheetRequest::CellDetail {
                    at: CellRef::new(sheet, row, col),
                }),
                None,
            )
            .0
        {
            Reply::Sheet(SheetReply::Cell(c)) => c,
            other => panic!("unexpected {other:?}"),
        }
    }
}

#[test]
fn only_a_file_with_formulas_says_that_it_shows_saved_results() {
    for formula in [None, Some("SUM(A1:A2)")] {
        let has_formula = formula.is_some();
        let mut wb = Workbook::new("Saved", SourceFormat::Xlsx);
        let mut sheet = Sheet::new("Sheet1");
        let value = CellValue::Number(3.0);
        sheet.set_cell(
            2,
            0,
            Cell {
                value,
                formula: formula.map(Into::into),
                ..Default::default()
            },
        );
        wb.sheets.push(sheet);
        let mut rig = Rig::new();
        let bytes = write_xlsx(&wb).unwrap();
        let open = Request::Open {
            format: LocalFormat::Xlsx,
            len: bytes.len() as u32,
        };
        assert!(matches!(rig.send(open, Some(&bytes)).0, Reply::Opened(_)));
        let summary = match rig.send(Request::Sheet(SheetRequest::Inspect), None).0 {
            Reply::Sheet(SheetReply::Workbook(w)) => w,
            other => panic!("unexpected {other:?}"),
        };
        assert_eq!(summary.recalc.cache_only, has_formula);
    }
}

#[test]
fn distinguishes_cached_calculated_unsupported_circular_and_inert_external_refs() {
    let mut wb = Workbook::new("RecalcMix", SourceFormat::Xlsx);
    let mut sh = Sheet::new("Sheet1");
    sh.set_cell(
        0,
        0,
        Cell {
            value: CellValue::Number(10.0),
            ..Default::default()
        },
    );
    sh.set_cell(
        1,
        0,
        Cell {
            value: CellValue::Number(20.0),
            ..Default::default()
        },
    );
    // Supported formula with stale cache 999 -> becomes Calculated 30 after recalc.
    sh.set_cell(
        2,
        0,
        Cell {
            value: CellValue::Number(999.0),
            formula: Some("SUM(A1:A2)".into()),
            ..Default::default()
        },
    );
    // Unsupported function with cached value 42 -> preserves 42 and reports Unsupported.
    sh.set_cell(
        3,
        0,
        Cell {
            value: CellValue::Number(42.0),
            formula: Some("UNKNOWN_CUSTOM_FN(A1)".into()),
            ..Default::default()
        },
    );
    // Circular reference A5 <-> A6.
    sh.set_cell(
        4,
        0,
        Cell {
            value: CellValue::Number(0.0),
            formula: Some("A6+1".into()),
            ..Default::default()
        },
    );
    sh.set_cell(
        5,
        0,
        Cell {
            value: CellValue::Number(0.0),
            formula: Some("A5+1".into()),
            ..Default::default()
        },
    );
    // Inert external workbook reference, never fetched. Without a saved result the value is
    // not known. `#REF!` would say that the reference itself is broken.
    sh.set_cell(
        6,
        0,
        Cell {
            value: CellValue::Empty,
            formula: Some("[1]OtherSheet!A1".into()),
            ..Default::default()
        },
    );
    wb.sheets.push(sh);
    wb.sheets.push(Sheet::new("Sheet2"));
    let bytes = write_xlsx(&wb).unwrap();

    let mut rig = Rig::new();
    assert!(matches!(
        rig.send(
            Request::Open {
                format: LocalFormat::Xlsx,
                len: bytes.len() as u32,
            },
            Some(&bytes)
        )
        .0,
        Reply::Opened(_)
    ));

    // Before recalc: A3 still shows stale cached 999 with state Cached.
    let a3_open = rig.cell(1, 2, 0);
    assert_eq!(a3_open.display, "999");
    assert_eq!(a3_open.raw, "=SUM(A1:A2)");
    assert_eq!(a3_open.state, CellValueState::Cached);

    // Unchanged export returns exact original bytes.
    let (exp_reply, exp_payload) = rig.send(Request::Export(LocalFormat::Xlsx), None);
    assert!(matches!(exp_reply, Reply::Bytes { len } if len as usize == bytes.len()));
    assert_eq!(exp_payload, Payload::Bytes(bytes.clone()));

    // Recalculate explicitly.
    let today = CivilDate::new(2026, 6, 15).unwrap();
    assert!(matches!(
        rig.send(
            Request::Apply(Op {
                id: [1; 16],
                command: Command::Grid(GridEdit::Recalculate { date: today }),
            }),
            None
        )
        .0,
        Reply::Applied { .. }
    ));

    let a3 = rig.cell(1, 2, 0);
    assert_eq!(a3.display, "30");
    assert_eq!(a3.state, CellValueState::Calculated);

    let a4 = rig.cell(1, 3, 0);
    assert_eq!(a4.display, "42");
    assert_eq!(a4.state, CellValueState::Unsupported);

    let a5 = rig.cell(1, 4, 0);
    assert_eq!(a5.display, "#CIRC!");
    assert_eq!(a5.state, CellValueState::Circular);

    let a7 = rig.cell(1, 6, 0);
    assert_eq!(a7.display, "#UNKNOWN!");
    assert_eq!(a7.state, CellValueState::Unsupported);

    let summary = match rig.send(Request::Sheet(SheetRequest::Inspect), None).0 {
        Reply::Sheet(SheetReply::Workbook(w)) => w,
        other => panic!("unexpected {other:?}"),
    };
    assert!(summary.recalc.incomplete);
    assert_eq!(summary.recalc.unsupported, 1);
    assert_eq!(summary.recalc.circular, 2);

    // Implicit multi-sheet XLSX -> CSV export is refused with UnsafeExport.
    assert_eq!(
        rig.send(Request::Export(LocalFormat::Csv), None).0,
        Reply::Failed {
            code: WebErrorCode::UnsafeExport,
            retryable: false,
        }
    );
}

#[test]
fn edit_fill_undo_redo_and_xlsx_reopen_round_trip() {
    let mut rig = Rig::new();
    assert!(matches!(
        rig.send(Request::New { rtl: true }, None).0,
        Reply::Opened(meta) if meta.rtl && meta.editable
    ));
    let date = CivilDate::new(2026, 6, 15).unwrap();
    for (id, row, raw) in [(1, 0, "10"), (2, 1, "20"), (3, 2, "=A1+A2")] {
        assert!(matches!(
            rig.send(
                Request::Apply(Op {
                    id: [id; 16],
                    command: Command::Grid(GridEdit::SetInput {
                        at: CellRef::new(1, row, 0),
                        raw: raw.into(),
                        date,
                    }),
                }),
                None
            )
            .0,
            Reply::Applied { .. }
        ));
    }
    assert_eq!(rig.cell(1, 2, 0).display, "30");

    // Fill A3 (=A1+A2) right into B3 (=B1+B2) after populating B1=5, B2=7.
    for (id, row, raw) in [(4, 0, "5"), (5, 1, "7")] {
        assert!(matches!(
            rig.send(
                Request::Apply(Op {
                    id: [id; 16],
                    command: Command::Grid(GridEdit::SetInput {
                        at: CellRef::new(1, row, 1),
                        raw: raw.into(),
                        date,
                    }),
                }),
                None
            )
            .0,
            Reply::Applied { .. }
        ));
    }
    assert!(matches!(
        rig.send(
            Request::Apply(Op {
                id: [6; 16],
                command: Command::Grid(GridEdit::FillRange {
                    sheet: SheetId(1),
                    start_row: RowId(2),
                    start_col: ColId(0),
                    end_row: RowId(2),
                    end_col: ColId(1),
                    direction: GridFillDirection::Right,
                    date,
                }),
            }),
            None
        )
        .0,
        Reply::Applied { .. }
    ));
    let b3 = rig.cell(1, 2, 1);
    assert_eq!(b3.raw, "=B1+B2");
    assert_eq!(b3.display, "12");

    // Multi-step Undo + Redo with explicit date must work repeatedly (not clear redo stack!).
    assert!(matches!(
        rig.send(
            Request::Apply(Op {
                id: [7; 16],
                command: Command::Grid(GridEdit::Undo),
            }),
            None
        )
        .0,
        Reply::Applied { .. }
    ));
    assert_eq!(rig.cell(1, 2, 1).display, "");
    assert!(matches!(
        rig.send(
            Request::Apply(Op {
                id: [17; 16],
                command: Command::Grid(GridEdit::Undo),
            }),
            None
        )
        .0,
        Reply::Applied { .. }
    ));
    assert_eq!(rig.cell(1, 1, 1).display, "");
    // First redo restores B2=7; second redo restores B3=12!
    assert!(matches!(
        rig.send(
            Request::Apply(Op {
                id: [8; 16],
                command: Command::Grid(GridEdit::Redo { date: Some(date) }),
            }),
            None
        )
        .0,
        Reply::Applied { .. }
    ));
    assert_eq!(rig.cell(1, 1, 1).display, "7");
    assert!(matches!(
        rig.send(
            Request::Apply(Op {
                id: [18; 16],
                command: Command::Grid(GridEdit::Redo { date: Some(date) }),
            }),
            None
        )
        .0,
        Reply::Applied { .. }
    ));
    assert_eq!(rig.cell(1, 2, 1).display, "12");

    // Legacy Command::Sheet reuses the session's journaled date instead of live clock.
    assert!(matches!(
        rig.send(
            Request::Apply(Op {
                id: [19; 16],
                command: Command::Sheet(SheetEdit {
                    sheet: 0,
                    row: 5,
                    col: 0,
                    input: "=TODAY()".into(),
                }),
            }),
            None
        )
        .0,
        Reply::Applied { .. }
    ));
    let today_serial = rig.cell(1, 5, 0).display;
    assert_eq!(today_serial, "46188");

    // Export edited XLSX and reopen in a fresh worker.
    let (exp_reply, exp_payload) = rig.send(Request::Export(LocalFormat::Xlsx), None);
    assert!(matches!(exp_reply, Reply::Bytes { len } if len > 0));
    let saved = match exp_payload {
        Payload::Bytes(b) => b,
        other => panic!("unexpected {other:?}"),
    };

    let mut rig2 = Rig::new();
    assert!(matches!(
        rig2.send(
            Request::Open {
                format: LocalFormat::Xlsx,
                len: saved.len() as u32,
            },
            Some(&saved)
        )
        .0,
        Reply::Opened(meta) if meta.rtl && meta.editable
    ));
    assert_eq!(rig2.cell(1, 2, 0).raw, "=A1+A2");
    assert_eq!(rig2.cell(1, 2, 0).display, "30");
    assert_eq!(rig2.cell(1, 2, 1).raw, "=B1+B2");
    assert_eq!(rig2.cell(1, 2, 1).display, "12");
}

impl Rig {
    fn opened(format: LocalFormat, bytes: &[u8]) -> Self {
        let mut rig = Self::new();
        let open = Request::Open {
            format,
            len: bytes.len() as u32,
        };
        assert!(matches!(rig.send(open, Some(bytes)).0, Reply::Opened(_)));
        rig
    }

    fn edit(&mut self, edit: GridEdit) {
        let id = u128::from(self.seq).to_le_bytes();
        let command = Command::Grid(edit);
        let reply = self.send(Request::Apply(Op { id, command }), None).0;
        assert!(matches!(reply, Reply::Applied { .. }), "{reply:?}");
    }

    fn set(&mut self, sheet: u32, row: u32, col: u32, raw: &str) {
        self.edit(GridEdit::SetInput {
            at: CellRef::new(sheet, row, col),
            raw: raw.into(),
            date: CivilDate::new(2026, 6, 15).unwrap(),
        });
    }

    fn summary(&mut self) -> WorkbookSummary {
        match self.send(Request::Sheet(SheetRequest::Inspect), None).0 {
            Reply::Sheet(SheetReply::Workbook(w)) => w,
            other => panic!("unexpected {other:?}"),
        }
    }

    fn view(&mut self, sheet: u32, row: u32, col: u32) -> GridPatch {
        let request = SheetRequest::SyncViewport(viewport(sheet, row, col));
        match self.send(Request::Sheet(request), None).0 {
            Reply::Sheet(SheetReply::Grid(g)) => g,
            other => panic!("unexpected {other:?}"),
        }
    }

    fn bytes(&mut self, request: Request) -> Vec<u8> {
        match self.send(request, None) {
            (Reply::Bytes { .. }, Payload::Bytes(bytes)) => bytes,
            other => panic!("unexpected {:?}", other.0),
        }
    }
}

fn viewport(sheet: u32, row: u32, col: u32) -> GridViewport {
    GridViewport {
        sheet: SheetId(sheet),
        scroll_x: 0,
        scroll_y: 0,
        width_px: 800,
        height_px: 480,
        zoom_q: Viewport::UNIT_SCALE,
        active_row: RowId(row),
        active_col: ColId(col),
        sel_anchor_row: row,
        sel_anchor_col: col,
        sel_focus_row: row,
        sel_focus_col: col,
        dark: false,
        arabic: false,
        nav_epoch: 1,
        nav_seq: 1,
    }
}

fn number(value: f64, formula: Option<&str>) -> Cell {
    Cell {
        value: CellValue::Number(value),
        formula: formula.map(Into::into),
        ..Default::default()
    }
}

/// A file of another program. It knows `MYSTERY`, which fills B1 and B2 if `fills` is there:
/// true for a result that spills, false for an older array formula.
fn mystery(fills: Option<bool>) -> Vec<u8> {
    let mut sheet = Sheet::new("Sheet1");
    sheet.set_cell(0, 0, number(5.0, None));
    let mut first = number(10.0, Some("MYSTERY(A1)"));
    if let Some(spills) = fills {
        first.array_range = Some(MergedRange::clamped(0, 1, 1, 1));
        first.spill = spills.then(Arc::default);
        sheet.set_cell(1, 1, number(20.0, None));
        sheet.set_cell(1, 2, number(21.0, Some("B2+1")));
    }
    sheet.set_cell(0, 1, first);
    sheet.set_cell(0, 2, number(11.0, Some("B1+1")));
    let mut wb = Workbook::new("Mystery", SourceFormat::Xlsx);
    wb.sheets = vec![sheet, Sheet::new("Sheet2")];
    write_xlsx(&wb).unwrap()
}

/// What a cell says must be the same wherever it is asked for. Returns its details.
fn same_everywhere(rig: &mut Rig, row: u32, col: u32) -> CellDetail {
    let detail = rig.cell(1, row, col);
    assert_eq!(
        detail.stale.is_some(),
        detail.state == CellValueState::Stale
    );
    let at = CellRef::new(1, row, col);
    let patch = rig.view(1, row, col);
    assert_eq!(patch.active_state, detail.state, "{at:?}");
    assert_eq!(patch.active_stale, detail.stale, "{at:?}");
    let cell = patch.cells.iter().find(|cell| cell.at == at).unwrap();
    assert_eq!(cell.state, detail.state, "{at:?}");
    // Look for the cell on the picture.
    let places = (0..480).step_by(8);
    let hit = places
        .flat_map(|y| (0..800).step_by(16).map(move |x| (x, y)))
        .find_map(|(x_px, y_px)| {
            let request = SheetRequest::HitTest {
                viewport: viewport(1, 0, 0),
                x_px,
                y_px,
            };
            match rig.send(Request::Sheet(request), None).0 {
                Reply::Sheet(SheetReply::Hit(hit)) => (hit.hit == Some(at)).then_some(hit),
                other => panic!("unexpected {other:?}"),
            }
        })
        .expect("the cell is on the picture");
    assert_eq!((hit.state, &hit.stale), (detail.state, &detail.stale));
    detail
}

fn function() -> Option<StaleReason> {
    Some(StaleReason::Function("MYSTERY".into()))
}

fn reads_b1() -> Option<StaleReason> {
    Some(StaleReason::Reads(CellRef::new(1, 0, 1)))
}

/// B1 and B2 show what `MYSTERY` gave for another A1, and C1 and C2 are worked out from that.
fn assert_all_stale(rig: &mut Rig) {
    for (row, col, display, why) in [
        (0, 1, "10", function()),
        (1, 1, "20", function()),
        (0, 2, "11", reads_b1()),
        (1, 2, "21", reads_b1()),
    ] {
        let cell = same_everywhere(rig, row, col);
        assert_eq!(cell.stale, why, "{row} {col}");
        assert_eq!(cell.display, display, "{row} {col}");
    }
    assert_eq!(same_everywhere(rig, 0, 0).state, CellValueState::Literal);
    assert!(rig.summary().recalc.stale);
    let patch = rig.view(1, 0, 0);
    assert!(patch.recalc.stale && patch.stale_here);
    let other = rig.view(2, 0, 0);
    assert!(other.recalc.stale && !other.stale_here);
}

#[test]
fn old_results_are_told_from_saved_and_new_ones_also_after_reopening() {
    for spills in [false, true] {
        let original = mystery(Some(spills));
        let mut rig = Rig::opened(LocalFormat::Xlsx, &original);
        // As the other program saved it, everything is right.
        let recalc = rig.summary().recalc;
        assert!(recalc.cache_only && !recalc.stale);
        for (row, col) in [(0, 1), (0, 2), (1, 2)] {
            assert_eq!(
                same_everywhere(&mut rig, row, col).state,
                CellValueState::Cached
            );
        }
        assert_eq!(same_everywhere(&mut rig, 1, 1).stale, None);
        assert_eq!(
            rig.bytes(Request::Export(LocalFormat::Xlsx)),
            original,
            "an untouched file is given back as it came"
        );

        // So it is after an edit that none of them reads.
        rig.set(1, 8, 7, "note");
        assert!(!rig.summary().recalc.stale);
        assert!(!rig.view(1, 0, 0).stale_here);
        for (row, col) in [(0, 1), (1, 1), (0, 2), (1, 2)] {
            assert_eq!(same_everywhere(&mut rig, row, col).stale, None);
        }

        rig.set(1, 0, 0, "6");
        assert_all_stale(&mut rig);
        rig.edit(GridEdit::Undo);
        assert!(!rig.summary().recalc.stale);
        assert_eq!(same_everywhere(&mut rig, 0, 2).stale, None);
        rig.set(1, 0, 0, "6");
        let saved = rig.bytes(Request::Export(LocalFormat::Xlsx));

        // The file says it: nothing was calculated here, and nothing is incomplete.
        let mut rig = Rig::opened(LocalFormat::Xlsx, &saved);
        let recalc = rig.summary().recalc;
        assert!(recalc.cache_only && !recalc.incomplete && recalc.stale);
        assert_all_stale(&mut rig);
        assert_eq!(rig.bytes(Request::Export(LocalFormat::Xlsx)), saved);
        rig.set(1, 8, 7, "another note");
        assert_all_stale(&mut rig);
    }
}

#[test]
fn a_new_value_instead_of_the_formula_clears_what_was_old() {
    let mut rig = Rig::opened(LocalFormat::Xlsx, &mystery(None));
    rig.set(1, 8, 7, "note");
    assert_eq!(
        same_everywhere(&mut rig, 0, 1).state,
        CellValueState::Unsupported
    );
    rig.set(1, 0, 0, "6");
    assert_eq!(same_everywhere(&mut rig, 0, 1).stale, function());
    assert_eq!(same_everywhere(&mut rig, 0, 2).stale, reads_b1());
    rig.set(1, 0, 1, "1");
    assert!(!rig.summary().recalc.stale);
    assert_eq!(
        same_everywhere(&mut rig, 0, 1).state,
        CellValueState::Literal
    );
    let reader = same_everywhere(&mut rig, 0, 2);
    assert_eq!(
        (reader.state, reader.display.as_str()),
        (CellValueState::Calculated, "2")
    );
    // A new workbook has none.
    let mut rig = Rig::new();
    let new = Request::New { rtl: false };
    assert!(matches!(rig.send(new, None).0, Reply::Opened(_)));
    assert!(!rig.summary().recalc.stale);
}

/// Why the user is asked before such a file is made.
#[test]
fn other_formats_lose_the_marks() {
    let mut rig = Rig::opened(LocalFormat::Xlsx, &mystery(None));
    rig.set(1, 0, 0, "6");
    for (delimiter, line) in [(b',', "6,10,11"), (b'\t', "6\t10\t11")] {
        let export = SheetRequest::ExportDelimited {
            sheet: SheetId(1),
            delimiter,
        };
        let text = String::from_utf8(rig.bytes(Request::Sheet(export))).unwrap();
        assert!(text.contains(line), "{text:?}");
    }
    let ods = rig.bytes(Request::Export(LocalFormat::Ods));
    let mut rig = Rig::opened(LocalFormat::Ods, &ods);
    assert_eq!(rig.cell(1, 0, 1).display, "10");
    assert_eq!(rig.cell(1, 0, 1).stale, None);
    assert!(!rig.summary().recalc.stale);
}

#[test]
fn the_reason_tells_nothing_of_a_hidden_formula() {
    let mut wb = Workbook::new("Secret", SourceFormat::Xlsx);
    let mut style = wb.styles[0].clone();
    style.hidden_formula = true;
    let style_id = wb.add_style(style);
    let mut input = Sheet::new("Input");
    input.set_cell(0, 0, number(5.0, None));
    let mut secret = Sheet::new("Secret");
    secret.protected = true;
    for (row, style_id) in [(0, style_id), (1, 0)] {
        let formula = number(10.0, Some("PRIVATE_RATE(Input!A1)"));
        secret.set_cell(
            row,
            0,
            Cell {
                style_id,
                ..formula
            },
        );
    }
    wb.sheets = vec![input, secret];
    let mut rig = Rig::opened(LocalFormat::Xlsx, &write_xlsx(&wb).unwrap());
    rig.set(1, 0, 0, "6");
    let hidden = rig.cell(2, 0, 0);
    assert_eq!(hidden.stale, Some(StaleReason::Formula));
    assert_eq!(rig.view(2, 0, 0).active_stale, Some(StaleReason::Formula));
    let shown = Some(StaleReason::Function("PRIVATE_RATE".into()));
    assert_eq!(rig.cell(2, 1, 0).stale, shown);
}

/// Only the first cell of an array has the formula. The others say no more than that one.
#[test]
fn the_reason_tells_nothing_of_a_hidden_formula_that_fills_other_cells() {
    for spills in [false, true] {
        for (is_protected, is_hidden) in [(true, true), (true, false), (false, true)] {
            let mut wb = Workbook::new("Secret", SourceFormat::Xlsx);
            let mut style = wb.styles[0].clone();
            style.hidden_formula = is_hidden;
            let style_id = wb.add_style(style);
            let mut secret = Sheet::new("Secret");
            secret.protected = is_protected;
            let mut first = Cell {
                style_id,
                ..number(10.0, Some("PRIVATE_RATE(Input!A1)"))
            };
            first.array_range = Some(MergedRange::clamped(0, 1, 1, 1));
            first.spill = spills.then(Arc::default);
            secret.set_cell(0, 1, first);
            secret.set_cell(1, 1, number(20.0, None));
            let mut input = Sheet::new("Input");
            input.set_cell(0, 0, number(5.0, None));
            wb.sheets = vec![secret, input];
            let mut rig = Rig::opened(LocalFormat::Xlsx, &write_xlsx(&wb).unwrap());
            rig.set(2, 0, 0, "6");
            let why = if is_protected && is_hidden {
                StaleReason::Formula
            } else {
                StaleReason::Function("PRIVATE_RATE".into())
            };
            for row in [0, 1] {
                let cell = same_everywhere(&mut rig, row, 1);
                let case = (spills, is_protected, is_hidden, row);
                assert_eq!(cell.stale.as_ref(), Some(&why), "{case:?}");
            }
        }
    }
}
