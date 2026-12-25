//! S01-05 recalculation provenance, external references, circular/unsupported formulas,
//! fill, undo/redo, and XLSX round-trip export tests.
#![cfg(not(target_arch = "wasm32"))]

mod support;

use jadawel_core::model::{Cell, CellValue, Sheet, SourceFormat, Workbook};
use jadawel_core::write::write_xlsx;
use maktab_protocol::web::frame::{
    release_tag, Command, Envelope, Op, Reply, Request, SheetEdit, PROTOCOL_VERSION, WEB_RELEASE,
};
use maktab_protocol::web::sheet::{
    CellRef, CellValueState, CivilDate, ColId, GridEdit, GridFillDirection, RowId, SheetId,
    SheetReply, SheetRequest,
};
use maktab_protocol::web::{LocalFormat, WebEngine, WebErrorCode};
use maktab_wasm::dispatch::{Dispatcher, Inbound, Payload};
use maktab_wasm::jadawel::JadawelSession;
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
                    release: release_tag(WEB_RELEASE),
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
