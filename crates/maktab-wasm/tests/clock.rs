//! S01-05 unit tests for injected browser calculation clocks in `maktab-wasm` (`jadawel`).
#![cfg(not(target_arch = "wasm32"))]

mod support;

use jadawel_core::clock::{CalcClock, CivilDate as CoreCivilDate, ClockError};
use jadawel_core::formula::EvalLimits;
use jadawel_core::model::{Cell, CellValue, Sheet, SourceFormat, Workbook};
use jadawel_core::write::write_xlsx;
use maktab_protocol::web::frame::{
    engine_release, release_tag, Command, Envelope, Op, Reply, Request, PROTOCOL_VERSION,
    WEB_RELEASE,
};
use maktab_protocol::web::sheet::{
    CellRef, CellValueState, CivilDate, ColId, GridEdit, GridFillDirection, RowId, SheetId,
    SheetReply, SheetRequest, StaleReason,
};
use maktab_protocol::web::{LocalFormat, WebEngine, WebErrorCode};
use maktab_wasm::dispatch::{Dispatcher, Inbound};
use maktab_wasm::jadawel::JadawelSession;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use support::base_pack;

struct FakeClock {
    readings: Vec<Result<f64, ClockError>>,
    idx: AtomicUsize,
    date: Mutex<Result<CoreCivilDate, ClockError>>,
}

impl FakeClock {
    fn new(readings: Vec<Result<f64, ClockError>>, date: CoreCivilDate) -> Arc<Self> {
        Arc::new(Self {
            readings,
            idx: AtomicUsize::new(0),
            date: Mutex::new(Ok(date)),
        })
    }

    fn set_date(&self, date: CoreCivilDate) {
        *self.date.lock().unwrap() = Ok(date);
    }
}

impl CalcClock for FakeClock {
    fn monotonic_ms(&self) -> Result<f64, ClockError> {
        let i = self.idx.fetch_add(1, Ordering::SeqCst);
        self.readings
            .get(i)
            .copied()
            .unwrap_or_else(|| *self.readings.last().unwrap_or(&Ok(0.0)))
    }

    fn local_date(&self) -> Result<CoreCivilDate, ClockError> {
        *self.date.lock().unwrap()
    }
}

struct WorkerRig {
    dispatcher: Dispatcher<JadawelSession>,
    session: [u8; 16],
    seq: u32,
    rev: u32,
}

impl WorkerRig {
    fn new(clock: Arc<dyn CalcClock>, limits: EvalLimits) -> Self {
        let mut sess = JadawelSession::with_clock(clock);
        sess.set_eval_limits(limits);
        let dispatcher = Dispatcher::new(WebEngine::Jadawel, release_tag(WEB_RELEASE), sess);
        let mut rig = Self {
            dispatcher,
            session: *b"JADAWEL-CLOCK-16",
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
            ),
            Reply::Ready(_)
        ));
        let pack = base_pack();
        assert!(matches!(
            rig.send(Request::Install(pack.key), Some(&pack.compressed)),
            Reply::Installed(_)
        ));
        rig
    }

    fn send(&mut self, body: Request, payload: Option<&[u8]>) -> Reply {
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
        env.body
    }
}

fn calendar_xlsx(date_1904: bool) -> Vec<u8> {
    let mut wb = Workbook::new("Calendar", SourceFormat::Xlsx);
    wb.date_1904 = date_1904;
    let mut sh = Sheet::new("Dates");
    sh.set_cell(
        0,
        0,
        Cell {
            value: CellValue::Number(11111.0),
            formula: Some("TODAY()".into()),
            ..Default::default()
        },
    );
    sh.set_cell(
        1,
        0,
        Cell {
            value: CellValue::Number(22222.0),
            formula: Some("HIJRI.TODAY()".into()),
            ..Default::default()
        },
    );
    wb.sheets.push(sh);
    write_xlsx(&wb).unwrap()
}

#[test]
fn midnight_leap_day_and_1900_1904_epochs_work_without_native_clock() {
    for date_1904 in [false, true] {
        let bytes = calendar_xlsx(date_1904);
        let leap = CoreCivilDate::new(2024, 2, 29).unwrap();
        let clock = FakeClock::new(vec![Ok(10.0), Ok(11.0), Ok(12.0), Ok(13.0)], leap);
        let mut rig = WorkerRig::new(clock, EvalLimits::default());

        assert!(matches!(
            rig.send(
                Request::Open {
                    format: LocalFormat::Xlsx,
                    len: bytes.len() as u32,
                },
                Some(&bytes)
            ),
            Reply::Opened(_)
        ));

        // Open is cache-first: TODAY() still shows cached 11111 before recalc.
        let before = match rig.send(
            Request::Sheet(SheetRequest::CellDetail {
                at: CellRef::new(1, 0, 0),
            }),
            None,
        ) {
            Reply::Sheet(SheetReply::Cell(c)) => c,
            other => panic!("unexpected {other:?}"),
        };
        assert_eq!(before.display, "11111");
        assert_eq!(before.state, CellValueState::Cached);

        // Recalculate on leap day 2024-02-29.
        let leap_wire = CivilDate::new(2024, 2, 29).unwrap();
        assert!(matches!(
            rig.send(
                Request::Apply(Op {
                    id: [1; 16],
                    command: Command::Grid(GridEdit::Recalculate { date: leap_wire }),
                }),
                None
            ),
            Reply::Applied { .. }
        ));
        let expected_leap = if date_1904 { "43889" } else { "45351" };
        let after_today = match rig.send(
            Request::Sheet(SheetRequest::CellDetail {
                at: CellRef::new(1, 0, 0),
            }),
            None,
        ) {
            Reply::Sheet(SheetReply::Cell(c)) => c,
            other => panic!("unexpected {other:?}"),
        };
        let after_hijri = match rig.send(
            Request::Sheet(SheetRequest::CellDetail {
                at: CellRef::new(1, 1, 0),
            }),
            None,
        ) {
            Reply::Sheet(SheetReply::Cell(c)) => c,
            other => panic!("unexpected {other:?}"),
        };
        assert_eq!(after_today.display, expected_leap);
        assert_eq!(after_hijri.display, expected_leap);
        assert_eq!(after_today.state, CellValueState::Calculated);

        // Midnight rollover to 2024-03-01 advances by +1.
        let next_wire = CivilDate::new(2024, 3, 1).unwrap();
        assert!(matches!(
            rig.send(
                Request::Apply(Op {
                    id: [2; 16],
                    command: Command::Grid(GridEdit::Recalculate { date: next_wire }),
                }),
                None
            ),
            Reply::Applied { .. }
        ));
        let expected_next = if date_1904 { "43890" } else { "45352" };
        let next_today = match rig.send(
            Request::Sheet(SheetRequest::CellDetail {
                at: CellRef::new(1, 0, 0),
            }),
            None,
        ) {
            Reply::Sheet(SheetReply::Cell(c)) => c,
            other => panic!("unexpected {other:?}"),
        };
        assert_eq!(next_today.display, expected_next);
    }
}

#[test]
fn invalid_and_regressing_monotonic_readings_are_rejected_and_keep_cache() {
    let bytes = calendar_xlsx(false);
    let clock = FakeClock::new(
        vec![Ok(50.0), Ok(55.0), Ok(40.0)],
        CoreCivilDate::new(2026, 5, 10).unwrap(),
    );
    let mut rig = WorkerRig::new(clock, EvalLimits::default());
    assert!(matches!(
        rig.send(
            Request::Open {
                format: LocalFormat::Xlsx,
                len: bytes.len() as u32,
            },
            Some(&bytes)
        ),
        Reply::Opened(_)
    ));

    let reply = rig.send(
        Request::Apply(Op {
            id: [7; 16],
            command: Command::Grid(GridEdit::Recalculate {
                date: CivilDate::new(2026, 5, 10).unwrap(),
            }),
        }),
        None,
    );
    assert_eq!(
        reply,
        Reply::Failed {
            code: WebErrorCode::Conflict,
            retryable: true,
        }
    );

    // Cached value was preserved untouched.
    let detail = match rig.send(
        Request::Sheet(SheetRequest::CellDetail {
            at: CellRef::new(1, 0, 0),
        }),
        None,
    ) {
        Reply::Sheet(SheetReply::Cell(c)) => c,
        other => panic!("unexpected {other:?}"),
    };
    assert_eq!(detail.display, "11111");
    assert_eq!(detail.state, CellValueState::Cached);
}

#[test]
fn deadline_exhaustion_in_graph_and_evaluation_preserves_cache_and_flags_incomplete() {
    let mut wb = Workbook::new("Deadline", SourceFormat::Xlsx);
    let mut sh = Sheet::new("Sheet1");
    sh.set_cell(
        0,
        0,
        Cell {
            value: CellValue::Number(1.0),
            ..Default::default()
        },
    );
    for r in 1..=25u32 {
        sh.set_cell(
            r,
            0,
            Cell {
                value: CellValue::Number(777.0),
                formula: Some(format!("A{r}+1").into()),
                ..Default::default()
            },
        );
    }
    wb.sheets.push(sh);
    let bytes = write_xlsx(&wb).unwrap();

    // Monotonic clock jumps past 20ms deadline during graph construction.
    let clock = FakeClock::new(
        vec![Ok(0.0), Ok(5.0), Ok(25.0)],
        CoreCivilDate::new(2026, 5, 10).unwrap(),
    );
    let limits = EvalLimits {
        max_duration: Duration::from_millis(20),
        ..EvalLimits::default()
    };
    let mut rig = WorkerRig::new(clock, limits);
    assert!(matches!(
        rig.send(
            Request::Open {
                format: LocalFormat::Xlsx,
                len: bytes.len() as u32,
            },
            Some(&bytes)
        ),
        Reply::Opened(_)
    ));

    assert!(matches!(
        rig.send(
            Request::Apply(Op {
                id: [9; 16],
                command: Command::Grid(GridEdit::Recalculate {
                    date: CivilDate::new(2026, 5, 10).unwrap(),
                }),
            }),
            None
        ),
        Reply::Applied { .. }
    ));

    let summary = match rig.send(Request::Sheet(SheetRequest::Inspect), None) {
        Reply::Sheet(SheetReply::Workbook(w)) => w,
        other => panic!("unexpected {other:?}"),
    };
    assert!(summary.recalc.timed_out);
    assert!(summary.recalc.incomplete);
    let cell = match rig.send(
        Request::Sheet(SheetRequest::CellDetail {
            at: CellRef::new(1, 25, 0),
        }),
        None,
    ) {
        Reply::Sheet(SheetReply::Cell(c)) => c,
        other => panic!("unexpected {other:?}"),
    };
    assert_eq!(cell.display, "777");
    // There was no time for it, so nobody knows whether the saved result is still right.
    assert!(summary.recalc.stale);
    assert_eq!(cell.state, CellValueState::Stale);
    assert_eq!(cell.stale, Some(StaleReason::TooLarge));
}

#[test]
fn replay_across_simulated_midnight_reproduces_fingerprint_and_detects_divergence() {
    let bytes = calendar_xlsx(false);
    let day1 = CoreCivilDate::new(2026, 3, 31).unwrap();
    let day2 = CoreCivilDate::new(2026, 4, 1).unwrap();
    let day1_wire = CivilDate::new(2026, 3, 31).unwrap();
    let day2_wire = CivilDate::new(2026, 4, 1).unwrap();

    // Worker 1 executes on day 1.
    let clock1 = FakeClock::new(vec![Ok(1.0), Ok(2.0), Ok(3.0), Ok(4.0)], day1);
    let mut w1 = WorkerRig::new(clock1, EvalLimits::default());
    assert!(matches!(
        w1.send(
            Request::Open {
                format: LocalFormat::Xlsx,
                len: bytes.len() as u32,
            },
            Some(&bytes)
        ),
        Reply::Opened(_)
    ));
    let op_day1 = Op {
        id: [21; 16],
        command: Command::Grid(GridEdit::SetInput {
            at: CellRef::new(SheetId(1).0, 2, 0),
            raw: "=TODAY()+1".into(),
            date: day1_wire,
        }),
    };
    let fp1 = match w1.send(Request::Apply(op_day1.clone()), None) {
        Reply::Applied { patch, .. } => patch.fingerprint,
        other => panic!("unexpected {other:?}"),
    };

    // Worker 2 starts AFTER midnight (host clock now reads day 2), replays op with original day 1 date.
    let clock2 = FakeClock::new(vec![Ok(100.0), Ok(101.0), Ok(102.0), Ok(103.0)], day2);
    let mut w2 = WorkerRig::new(clock2.clone(), EvalLimits::default());
    assert!(matches!(
        w2.send(
            Request::Open {
                format: LocalFormat::Xlsx,
                len: bytes.len() as u32,
            },
            Some(&bytes)
        ),
        Reply::Opened(_)
    ));
    let fp2 = match w2.send(Request::Apply(op_day1), None) {
        Reply::Applied { patch, .. } => patch.fingerprint,
        other => panic!("unexpected {other:?}"),
    };
    assert_eq!(
        fp1, fp2,
        "replaying with journaled CivilDate across midnight must reproduce exact fingerprint"
    );

    // If a divergent calculation runs with day 2 instead, fingerprint MUST differ (triggering conflict).
    let mut w3 = WorkerRig::new(clock2, EvalLimits::default());
    assert!(matches!(
        w3.send(
            Request::Open {
                format: LocalFormat::Xlsx,
                len: bytes.len() as u32,
            },
            Some(&bytes)
        ),
        Reply::Opened(_)
    ));
    let fp_diverged = match w3.send(
        Request::Apply(Op {
            id: [21; 16],
            command: Command::Grid(GridEdit::SetInput {
                at: CellRef::new(1, 2, 0),
                raw: "=TODAY()+1".into(),
                date: day2_wire,
            }),
        }),
        None,
    ) {
        Reply::Applied { patch, .. } => patch.fingerprint,
        other => panic!("unexpected {other:?}"),
    };
    assert_ne!(
        fp1, fp_diverged,
        "different calculation outcome must produce a distinct fingerprint"
    );

    // Backwards wall-clock jump between operations stays unaffected.
    let back_clock = FakeClock::new(vec![Ok(1.0), Ok(2.0), Ok(3.0), Ok(4.0)], day2);
    let mut w4 = WorkerRig::new(back_clock.clone(), EvalLimits::default());
    assert!(matches!(
        w4.send(Request::New { rtl: false }, None),
        Reply::Opened(_)
    ));
    assert!(matches!(
        w4.send(
            Request::Apply(Op {
                id: [31; 16],
                command: Command::Grid(GridEdit::SetInput {
                    at: CellRef::new(1, 0, 0),
                    raw: "=TODAY()".into(),
                    date: day2_wire,
                }),
            }),
            None
        ),
        Reply::Applied { .. }
    ));
    back_clock.set_date(day1);
    assert!(matches!(
        w4.send(
            Request::Apply(Op {
                id: [32; 16],
                command: Command::Grid(GridEdit::SetInput {
                    at: CellRef::new(1, 1, 0),
                    raw: "=TODAY()".into(),
                    date: day1_wire,
                }),
            }),
            None
        ),
        Reply::Applied { .. }
    ));
}

fn formula_inputs() -> Vec<u8> {
    let mut book = Workbook::new("Inputs", SourceFormat::Xlsx);
    let mut sheet = Sheet::new("Inputs");
    for row in 0..2048 {
        sheet.set_cell(
            row,
            1,
            Cell {
                value: CellValue::Number(99.0),
                formula: Some(format!("A{}+1", row + 1).into()),
                ..Default::default()
            },
        );
    }
    sheet.set_cell(
        0,
        2,
        Cell {
            formula: Some("TODAY()".into()),
            value: CellValue::Number(11111.0),
            ..Default::default()
        },
    );
    book.sheets.push(sheet);
    write_xlsx(&book).unwrap()
}

#[test]
fn thousands_of_inputs_take_one_calculation_on_apply_and_replay() {
    let bytes = formula_inputs();
    let date = CivilDate::new(2024, 2, 29).unwrap();
    let paste = Op {
        id: [1; 16],
        command: Command::Grid(GridEdit::Paste {
            at: CellRef::new(1, 0, 0),
            text: "7\n".repeat(2048),
            date,
        }),
    };
    let run = |day| {
        let clock = FakeClock::new(vec![Ok(0.0)], CoreCivilDate::new(2027, 1, day).unwrap());
        let mut rig = WorkerRig::new(clock.clone(), EvalLimits::default());
        let open = Request::Open {
            format: LocalFormat::Xlsx,
            len: bytes.len() as u32,
        };
        assert!(matches!(rig.send(open, Some(&bytes)), Reply::Opened(_)));
        let reads = || clock.idx.load(Ordering::SeqCst);
        let start = reads();
        let Reply::Applied { next: 1, patch, .. } = rig.send(Request::Apply(paste.clone()), None)
        else {
            panic!("paste was refused")
        };
        let batch = reads() - start;
        for (row, col, expected) in [(0, 1, "8"), (2047, 1, "8"), (0, 2, "45351")] {
            let at = CellRef::new(1, row, col);
            let Reply::Sheet(SheetReply::Cell(cell)) =
                rig.send(Request::Sheet(SheetRequest::CellDetail { at }), None)
            else {
                panic!("missing cell")
            };
            assert_eq!(cell.display, expected);
        }
        // A control calculation on the same graph gives a deterministic bound
        // on deadline checks, independent of the CI machine's wall clock.
        let start = reads();
        let recalc = Op {
            id: [2; 16],
            command: Command::Grid(GridEdit::Recalculate { date }),
        };
        assert!(matches!(
            rig.send(Request::Apply(recalc), None),
            Reply::Applied { next: 2, .. }
        ));
        let single = reads() - start;
        assert!(
            batch > 0 && batch <= single,
            "{batch} clock reads vs {single} for one calculation"
        );
        patch.fingerprint
    };
    assert_eq!(run(1), run(2));
}

#[test]
fn thousands_of_fields_with_a_late_oversize_input_never_start_calculating() {
    let bytes = formula_inputs();
    let date = CivilDate::new(2026, 12, 25).unwrap();
    let clock = FakeClock::new(vec![Ok(0.0)], CoreCivilDate::new(2027, 1, 1).unwrap());
    let mut rig = WorkerRig::new(clock.clone(), EvalLimits::default());
    let open = Request::Open {
        format: LocalFormat::Xlsx,
        len: bytes.len() as u32,
    };
    assert!(matches!(rig.send(open, Some(&bytes)), Reply::Opened(_)));
    let cell = |rig: &mut WorkerRig, col| {
        let at = CellRef::new(1, 0, col);
        match rig.send(Request::Sheet(SheetRequest::CellDetail { at }), None) {
            Reply::Sheet(SheetReply::Cell(cell)) => cell,
            _ => panic!("missing cell detail"),
        }
    };
    let before = [cell(&mut rig, 0), cell(&mut rig, 1)];
    // The final field fits until the literal-text prefix is included.
    let text = format!("{}={}", "1\n".repeat(2048), "x".repeat(32_766));
    let edit = GridEdit::Paste {
        at: CellRef::new(1, 0, 0),
        text,
        date,
    };
    let op = Op {
        id: [1; 16],
        command: Command::Grid(edit),
    };
    let reads = clock.idx.load(Ordering::SeqCst);
    assert!(matches!(
        rig.send(Request::Apply(op), None),
        Reply::Failed {
            code: WebErrorCode::Limit,
            ..
        }
    ));
    // Every real recalculation starts a deadline on this clock.
    assert_eq!(clock.idx.load(Ordering::SeqCst), reads);
    assert_eq!(rig.rev, 0);
    assert_eq!([cell(&mut rig, 0), cell(&mut rig, 1)], before);
}

/// Two workers with clocks that agree in nothing, and the same recorded edits. After each edit
/// every cell must be the same, or a crash would cost the edits.
#[test]
fn edits_with_random_or_changing_formulas_replay_to_the_same_state() {
    let date = CivilDate::new(2026, 12, 25).unwrap();
    let set = |row: u32, col: u32, raw: &str| GridEdit::SetInput {
        at: CellRef::new(SheetId(1).0, row, col),
        raw: raw.into(),
        date,
    };
    for formula in [
        "=RANDARRAY(3,2)",
        "=RANDARRAY(2,2,1,1000,TRUE)",
        "=SUM(RANDARRAY(5,5))",
        "=RAND()",
        "=RANDBETWEEN(1,1000000)",
        "=NOW()",
        "=TODAY()",
        "=HIJRI.TODAY()",
        "=INDIRECT(\"A1\")",
        "=OFFSET(A1,1,0)",
        "=INFO(\"directory\")",
        "=CELL(\"address\")",
    ] {
        let edits = [
            set(0, 3, formula),
            set(5, 6, "=D1"),
            GridEdit::Recalculate { date },
            set(4, 5, "12"),
            GridEdit::Paste {
                at: CellRef::new(1, 9, 0),
                text: "7\t8\n9\t=TODAY()".into(),
                date,
            },
            GridEdit::Undo,
            GridEdit::Redo { date: Some(date) },
            GridEdit::FillRange {
                sheet: SheetId(1),
                start_row: RowId(5),
                start_col: ColId(6),
                end_row: RowId(7),
                end_col: ColId(6),
                direction: GridFillDirection::Down,
                date,
            },
            GridEdit::ClearRange {
                sheet: SheetId(1),
                start_row: RowId(4),
                start_col: ColId(5),
                end_row: RowId(4),
                end_col: ColId(5),
                date,
            },
        ];
        let states = |start: f64, day: u8| {
            let host_date = CoreCivilDate::new(2027, 1, day).unwrap();
            let clock = FakeClock::new(vec![Ok(start)], host_date);
            let mut worker = WorkerRig::new(clock, EvalLimits::default());
            let bytes = calendar_xlsx(false);
            let open = Request::Open {
                format: LocalFormat::Xlsx,
                len: bytes.len() as u32,
            };
            assert!(matches!(worker.send(open, Some(&bytes)), Reply::Opened(_)));
            let mut apply = |(index, edit): (usize, &GridEdit)| {
                let op = Op {
                    id: [index as u8 + 1; 16],
                    command: Command::Grid(edit.clone()),
                };
                match worker.send(Request::Apply(op), None) {
                    Reply::Applied { patch, .. } => patch.fingerprint,
                    other => panic!("{formula}, edit {index}: {other:?}"),
                }
            };
            edits.iter().enumerate().map(&mut apply).collect::<Vec<_>>()
        };
        assert_eq!(states(1.0, 1), states(9000.0, 2), "{formula}");
    }
}

/// Random numbers on two sheets, and an undo between the edits: what comes back is the state
/// from before, and the edits after it have the same numbers again.
#[test]
fn random_numbers_on_two_sheets_replay_with_an_undo_between_them() {
    let date = CivilDate::new(2026, 12, 25).unwrap();
    let mut wb = Workbook::new("Two", SourceFormat::Xlsx);
    wb.sheets.push(Sheet::new("One"));
    wb.sheets.push(Sheet::new("Two"));
    let bytes = write_xlsx(&wb).unwrap();
    let set = |sheet: u32, row: u32, raw: &str| GridEdit::SetInput {
        at: CellRef::new(sheet, row, 0),
        raw: raw.into(),
        date,
    };
    let edits = [
        set(1, 0, "=RANDARRAY(3,2)"),
        set(2, 0, "=RANDARRAY(2,2,1,1000,TRUE)"),
        set(1, 6, "=SUM(Two!A1:B2)"),
        GridEdit::Undo,
        set(2, 6, "=SUM(One!A1:B3)"),
        GridEdit::Recalculate { date },
        GridEdit::Undo,
        GridEdit::Undo,
        GridEdit::Redo { date: Some(date) },
        set(1, 8, "5"),
    ];
    let states = |start: f64| {
        let host_date = CoreCivilDate::new(2027, 1, 1).unwrap();
        let clock = FakeClock::new(vec![Ok(start)], host_date);
        let mut worker = WorkerRig::new(clock, EvalLimits::default());
        let open = Request::Open {
            format: LocalFormat::Xlsx,
            len: bytes.len() as u32,
        };
        assert!(matches!(worker.send(open, Some(&bytes)), Reply::Opened(_)));
        let mut apply = |(index, edit): (usize, &GridEdit)| {
            let op = Op {
                id: [index as u8 + 1; 16],
                command: Command::Grid(edit.clone()),
            };
            match worker.send(Request::Apply(op), None) {
                Reply::Applied { patch, .. } => patch.fingerprint,
                other => panic!("edit {index}: {other:?}"),
            }
        };
        edits.iter().enumerate().map(&mut apply).collect::<Vec<_>>()
    };
    let first = states(1.0);
    assert_eq!(first, states(9000.0));
    // The numbers of both sheets are in the state.
    assert!(first[0] != first[1] && first[1] != first[2], "{first:?}");
}

#[test]
fn each_edit_has_random_numbers_of_its_own() {
    let clock = FakeClock::new(vec![Ok(1.0)], CoreCivilDate::new(2026, 12, 25).unwrap());
    let mut worker = WorkerRig::new(clock, EvalLimits::default());
    let blank = worker.send(Request::New { rtl: false }, None);
    assert!(matches!(blank, Reply::Opened(_)));
    let date = CivilDate::new(2026, 12, 25).unwrap();
    let mut state = |id: u8, edit: GridEdit| {
        let op = Op {
            id: [id; 16],
            command: Command::Grid(edit),
        };
        match worker.send(Request::Apply(op), None) {
            Reply::Applied { patch, .. } => patch.fingerprint,
            other => panic!("{other:?}"),
        }
    };
    let first = state(
        1,
        GridEdit::SetInput {
            at: CellRef::new(SheetId(1).0, 0, 0),
            raw: "=RANDARRAY(3,2)".into(),
            date,
        },
    );
    let second = state(2, GridEdit::Recalculate { date });
    assert_ne!(first, second);
    assert_ne!(second, state(3, GridEdit::Recalculate { date }));
}
