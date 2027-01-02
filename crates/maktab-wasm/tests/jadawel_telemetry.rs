//! Worker-realm Jadawel telemetry redaction test.
//!
//! This is the only test in its binary so the scoped subscriber captures every callsite
//! including `grid.open`, `grid.paint`, `formula.recalc`, `clock.invalid` and `sheet.export`.
#![cfg(not(target_arch = "wasm32"))]

mod support;

use jadawel_core::clock::{CalcClock, CivilDate as CoreCivilDate, ClockError};
use jadawel_core::model::{Cell, CellValue, Sheet, SourceFormat, Workbook};
use jadawel_core::write::write_xlsx;
use maktab_protocol::web::frame::{
    engine_release, release_tag, Command, Envelope, Op, Reply, Request, Viewport, PROTOCOL_VERSION,
    WEB_RELEASE,
};
use maktab_protocol::web::sheet::{CellRef, CivilDate, GridEdit};
use maktab_protocol::web::{LocalFormat, WebEngine};
use maktab_wasm::dispatch::{Dispatcher, Inbound};
use maktab_wasm::jadawel::JadawelSession;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use support::base_pack;

const SHEET_NAME_SENTINEL: &str = "SECRET_BUDGET_SHEET_999";
const FORMULA_SENTINEL: &str = "CONFIDENTIAL_SECRET_TEXT_777";
const WORKBOOK_SENTINEL: &str = "TOP_SECRET_Q4_BOOK_555";

static STEP_CLOCK: AtomicU64 = AtomicU64::new(0);
fn step_ms() -> u64 {
    STEP_CLOCK.fetch_add(25, Ordering::Relaxed)
}

struct BadClock;
impl CalcClock for BadClock {
    fn monotonic_ms(&self) -> Result<f64, ClockError> {
        Ok(f64::NAN)
    }
    fn local_date(&self) -> Result<CoreCivilDate, ClockError> {
        CoreCivilDate::new(2026, 6, 15)
    }
}

#[test]
fn jadawel_worker_telemetry_emits_allowlisted_events_and_suppresses_sentinels() {
    let dir = tempfile::tempdir().unwrap();
    let subscriber = maktab_telemetry::subscriber(maktab_telemetry::TelemetryConfig {
        log_dir: dir.path().into(),
    })
    .unwrap();

    let mut wb = Workbook::new(WORKBOOK_SENTINEL, SourceFormat::Xlsx);
    let mut sh = Sheet::new(SHEET_NAME_SENTINEL);
    sh.right_to_left = true;
    sh.set_cell(
        0,
        0,
        Cell {
            value: CellValue::text(FORMULA_SENTINEL),
            ..Default::default()
        },
    );
    wb.sheets.push(sh);
    let bytes = write_xlsx(&wb).unwrap();

    STEP_CLOCK.store(0, Ordering::Relaxed);
    tracing::subscriber::with_default(subscriber, || {
        let mut dispatcher = Dispatcher::new(
            WebEngine::Jadawel,
            release_tag(WEB_RELEASE),
            JadawelSession::new(),
        );
        dispatcher.set_clock(step_ms);
        let session = *b"JADAWEL-TELEM-16";
        let mut seq = 0u32;
        let mut rev = 0u32;
        let mut send = |body: Request, payload: Option<&[u8]>| -> Reply {
            seq += 1;
            let header = Envelope {
                v: PROTOCOL_VERSION,
                session,
                generation: 1,
                request: seq,
                rev,
                view: 1,
                body,
            }
            .encode()
            .unwrap();
            let inbound = payload.map_or(Inbound::None, Inbound::Bytes);
            let out = dispatcher.handle(&header, inbound).unwrap();
            let env = Envelope::<Reply>::decode(&out.header).unwrap();
            if let Reply::Applied { next, .. } = &env.body {
                rev = *next;
            }
            env.body
        };

        assert!(matches!(
            send(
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
            send(Request::Install(pack.key), Some(&pack.compressed)),
            Reply::Installed(_)
        ));
        assert!(matches!(
            send(
                Request::Open {
                    format: LocalFormat::Xlsx,
                    len: bytes.len() as u32,
                },
                Some(&bytes)
            ),
            Reply::Opened(_)
        ));
        assert!(matches!(
            send(
                Request::Apply(Op {
                    id: [71; 16],
                    command: Command::Grid(GridEdit::SetInput {
                        at: CellRef::new(1, 0, 1),
                        raw: format!("=\"{FORMULA_SENTINEL}\""),
                        date: CivilDate::new(2026, 6, 15).unwrap(),
                    }),
                }),
                None
            ),
            Reply::Applied { .. }
        ));
        let _ = send(
            Request::Paint(Viewport {
                x: 0,
                y: 0,
                w: 320,
                h: 160,
                scale: Viewport::UNIT_SCALE,
                font_epoch: 1,
            }),
            None,
        );
        let _ = send(Request::Export(LocalFormat::Xlsx), None);

        // Also trigger `clock.invalid` with a NaN monotonic reading.
        let mut bad_dispatcher = Dispatcher::new(
            WebEngine::Jadawel,
            release_tag(WEB_RELEASE),
            JadawelSession::with_clock(Arc::new(BadClock)),
        );
        let mut bseq = 0u32;
        let mut bsend = |body: Request, payload: Option<&[u8]>| -> Reply {
            bseq += 1;
            let header = Envelope {
                v: PROTOCOL_VERSION,
                session: *b"JADAWEL-BADCLK16",
                generation: 1,
                request: bseq,
                rev: 0,
                view: 1,
                body,
            }
            .encode()
            .unwrap();
            let inbound = payload.map_or(Inbound::None, Inbound::Bytes);
            let out = bad_dispatcher.handle(&header, inbound).unwrap();
            Envelope::<Reply>::decode(&out.header).unwrap().body
        };
        let _ = bsend(
            Request::Hello {
                engine: WebEngine::Jadawel,
                release: engine_release(WebEngine::Jadawel, release_tag(WEB_RELEASE)),
                bitmap: false,
            },
            None,
        );
        let _ = bsend(Request::Install(pack.key), Some(&pack.compressed));
        let _ = bsend(Request::New { rtl: false }, None);
        let _ = bsend(
            Request::Apply(Op {
                id: [72; 16],
                command: Command::Grid(GridEdit::Recalculate {
                    date: CivilDate::new(2026, 6, 15).unwrap(),
                }),
            }),
            None,
        );
    });

    let log_text: String = std::fs::read_dir(dir.path())
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| std::fs::read_to_string(e.path()).unwrap())
        .collect();

    for expected in [
        "\"event\":\"grid.open\"",
        "\"event\":\"grid.paint\"",
        "\"event\":\"formula.recalc\"",
        "\"event\":\"clock.invalid\"",
        "\"event\":\"sheet.export\"",
    ] {
        assert!(
            log_text.contains(expected),
            "missing {expected} in:\n{log_text}"
        );
    }
    for sentinel in [
        SHEET_NAME_SENTINEL,
        FORMULA_SENTINEL,
        WORKBOOK_SENTINEL,
        "2026-06-15",
    ] {
        assert!(
            !log_text.contains(sentinel),
            "sentinel `{sentinel}` leaked into telemetry:\n{log_text}"
        );
    }
}
