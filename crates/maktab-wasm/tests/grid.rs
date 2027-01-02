//! S01-05 grid layout, RTL frozen pane hits, merged anchors, hidden rows, sparse 500k
//! bounded DOM projection, security limits and telemetry redaction tests.
#![cfg(not(target_arch = "wasm32"))]

mod support;

use jadawel_core::model::{
    Cell, CellValue, FreezePanes, MergedRange, RowSpec, Sheet, SourceFormat, Workbook,
};
use jadawel_core::security::SecurityLimits;
use jadawel_core::write::write_xlsx;
use maktab_protocol::web::frame::{
    engine_release, release_tag, Command, Envelope, Op, Reply, Request, Viewport, PROTOCOL_VERSION,
    WEB_RELEASE,
};
use maktab_protocol::web::sheet::{
    CellRef, CivilDate, ColId, GridEdit, GridFillDirection, GridNavDirection, GridRange,
    GridViewport, RowId, SheetId, SheetRange, SheetReply, SheetRequest, MAX_GRID_PATCH_CELLS,
};
use maktab_protocol::web::{LocalFormat, WebEngine, WebErrorCode};
use maktab_wasm::dispatch::{Dispatcher, Inbound, Payload};
use maktab_wasm::jadawel::grid::{build_layout, extend_selection, find_data_edge};
use maktab_wasm::jadawel::JadawelSession;
use std::sync::atomic::{AtomicU64, Ordering};
use support::base_pack;

/// Build a minimal valid ZIP archive containing one highly-compressible entry whose
/// compression ratio exceeds `SecurityLimits::max_compression_ratio`.
fn make_zip_bomb(entry_name: &str, uncompressed: &[u8]) -> Vec<u8> {
    let deflated = miniz_oxide::deflate::compress_to_vec(uncompressed, 9);
    let crc = crc32_ieee(uncompressed);
    let name_bytes = entry_name.as_bytes();
    let comp_len = deflated.len() as u32;
    let uncomp_len = uncompressed.len() as u32;
    let name_len = name_bytes.len() as u16;

    let mut out = Vec::new();
    // Local file header
    out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
    out.extend_from_slice(&20u16.to_le_bytes()); // version needed
    out.extend_from_slice(&0u16.to_le_bytes()); // flags
    out.extend_from_slice(&8u16.to_le_bytes()); // deflate
    out.extend_from_slice(&0u32.to_le_bytes()); // time/date
    out.extend_from_slice(&crc.to_le_bytes());
    out.extend_from_slice(&comp_len.to_le_bytes());
    out.extend_from_slice(&uncomp_len.to_le_bytes());
    out.extend_from_slice(&name_len.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // extra len
    out.extend_from_slice(name_bytes);
    out.extend_from_slice(&deflated);

    let cd_offset = out.len() as u32;
    // Central directory header
    out.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
    out.extend_from_slice(&20u16.to_le_bytes()); // version made by
    out.extend_from_slice(&20u16.to_le_bytes()); // version needed
    out.extend_from_slice(&0u16.to_le_bytes()); // flags
    out.extend_from_slice(&8u16.to_le_bytes()); // deflate
    out.extend_from_slice(&0u32.to_le_bytes()); // time/date
    out.extend_from_slice(&crc.to_le_bytes());
    out.extend_from_slice(&comp_len.to_le_bytes());
    out.extend_from_slice(&uncomp_len.to_le_bytes());
    out.extend_from_slice(&name_len.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // extra
    out.extend_from_slice(&0u16.to_le_bytes()); // comment
    out.extend_from_slice(&0u16.to_le_bytes()); // disk start
    out.extend_from_slice(&0u16.to_le_bytes()); // internal attr
    out.extend_from_slice(&0u32.to_le_bytes()); // external attr
    out.extend_from_slice(&0u32.to_le_bytes()); // local header offset
    out.extend_from_slice(name_bytes);

    let cd_size = (out.len() as u32) - cd_offset;
    // End of central directory
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

const SHEET_NAME_SENTINEL: &str = "SECRET_BUDGET_SHEET_999";
const FORMULA_SENTINEL: &str = "CONFIDENTIAL_SECRET_TEXT_777";

static STEP_CLOCK: AtomicU64 = AtomicU64::new(0);
fn step_ms() -> u64 {
    STEP_CLOCK.fetch_add(20, Ordering::Relaxed)
}

struct Rig {
    dispatcher: Dispatcher<JadawelSession>,
    session: [u8; 16],
    seq: u32,
    rev: u32,
}

impl Rig {
    fn new(sess: JadawelSession) -> Self {
        let mut dispatcher = Dispatcher::new(WebEngine::Jadawel, release_tag(WEB_RELEASE), sess);
        dispatcher.set_clock(step_ms);
        let mut rig = Self {
            dispatcher,
            session: *b"JADAWEL-GRID-T16",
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

    fn release(&mut self, lease: u32) {
        self.seq += 1;
        let header = Envelope {
            v: PROTOCOL_VERSION,
            session: self.session,
            generation: 1,
            request: self.seq,
            rev: self.rev,
            view: 1,
            body: Request::Release(lease),
        }
        .encode()
        .unwrap();
        assert!(self.dispatcher.handle(&header, Inbound::None).is_none());
    }
}

fn rtl_frozen_merged_xlsx() -> Vec<u8> {
    let mut wb = Workbook::new("RtlFrozen", SourceFormat::Xlsx);
    let mut sh = Sheet::new(SHEET_NAME_SENTINEL);
    sh.right_to_left = true;
    sh.freeze_panes = FreezePanes {
        frozen_rows: 1,
        frozen_cols: 1,
    };
    sh.set_cell(
        0,
        0,
        Cell {
            value: CellValue::text("العنوان"),
            ..Default::default()
        },
    );
    sh.set_cell(
        1,
        0,
        Cell {
            value: CellValue::text("مَبْلَغ ١٢٣"),
            ..Default::default()
        },
    );
    // Merge B2:C3 (rows 1..=2, cols 1..=2)
    sh.merged_cells.push(MergedRange::clamped(1, 1, 2, 2));
    sh.set_cell(
        1,
        1,
        Cell {
            value: CellValue::text("مدمج"),
            ..Default::default()
        },
    );
    // Hide row 3 (0-based index 3 -> row 4 in Excel)
    sh.rows.insert(
        3,
        RowSpec {
            hidden: true,
            ..Default::default()
        },
    );
    sh.set_cell(
        4,
        0,
        Cell {
            value: CellValue::text(FORMULA_SENTINEL),
            ..Default::default()
        },
    );
    wb.sheets.push(sh);
    write_xlsx(&wb).unwrap()
}

#[test]
fn rtl_frozen_pane_hit_merged_anchor_and_hidden_row_projection() {
    let bytes = rtl_frozen_merged_xlsx();
    let mut rig = Rig::new(JadawelSession::new());
    assert!(matches!(
        rig.send(
            Request::Open {
                format: LocalFormat::Xlsx,
                len: bytes.len() as u32,
            },
            Some(&bytes)
        )
        .0,
        Reply::Opened(meta) if meta.rtl && meta.editable
    ));

    let vp = GridViewport {
        sheet: SheetId(1),
        scroll_x: 128, // Scrolled past 2 columns; frozen col A must stay at the RTL leading edge!
        scroll_y: 48,
        width_px: 800,
        height_px: 400,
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

    // In RTL, row header sits on the RIGHT edge (~72px wide). Frozen column A sits immediately
    // left of the row header (around x = 800 - 72 - 30 = 698), and frozen row 0 is at y = 30.
    let hit_frozen = match rig
        .send(
            Request::Sheet(SheetRequest::HitTest {
                viewport: vp,
                x_px: 700,
                y_px: 30,
            }),
            None,
        )
        .0
    {
        Reply::Sheet(SheetReply::Hit(h)) => h,
        other => panic!("unexpected {other:?}"),
    };
    assert_eq!(hit_frozen.hit, Some(CellRef::new(1, 0, 0)));
    assert!(hit_frozen.in_frozen_row);
    assert!(hit_frozen.in_frozen_col);

    // Unscrolled viewport: hitting merged follower C3 (row 2, col 2) resolves to anchor B2 (1, 1).
    let vp0 = GridViewport {
        scroll_x: 0,
        scroll_y: 0,
        ..vp
    };
    // Row header width is ~75px for 1,048,576 rows -> col A is [661..725], col B is [597..661], col C is [533..597].
    // Header height is 24px -> row 0 is [24..48], row 1 is [48..72], row 2 is [72..96].
    let hit_merged = match rig
        .send(
            Request::Sheet(SheetRequest::HitTest {
                viewport: vp0,
                x_px: 560,
                y_px: 80,
            }),
            None,
        )
        .0
    {
        Reply::Sheet(SheetReply::Hit(h)) => h,
        other => panic!("unexpected {other:?}"),
    };
    assert_eq!(hit_merged.hit, Some(CellRef::new(1, 1, 1)));
    assert_eq!(hit_merged.merge.unwrap().row_span, 2);
    assert_eq!(hit_merged.merge.unwrap().col_span, 2);

    // SyncViewport projects bounded cells, skips hidden row 3, and includes active cell.
    let patch = match rig
        .send(Request::Sheet(SheetRequest::SyncViewport(vp0)), None)
        .0
    {
        Reply::Sheet(SheetReply::Grid(g)) => g,
        other => panic!("unexpected {other:?}"),
    };
    assert!(patch.rtl);
    assert!(patch.cells.len() <= MAX_GRID_PATCH_CELLS);
    assert!(
        !patch.cells.iter().any(|c| c.row_index == 3),
        "hidden row 3 must not be projected"
    );
    assert!(patch
        .cells
        .iter()
        .any(|c| c.row_index == 1 && c.col_index == 1 && c.merge.is_some()));

    // Paint succeeds and returns a valid straight RGBA8 buffer.
    let (frame_reply, payload) = rig.send(
        Request::Paint(Viewport {
            x: 0,
            y: 0,
            w: 400,
            h: 200,
            scale: Viewport::UNIT_SCALE,
            font_epoch: 1,
        }),
        None,
    );
    assert!(matches!(frame_reply, Reply::Frame(meta) if meta.w == 400 && meta.h == 200));
    assert!(matches!(payload, Payload::Bytes(b) if b.len() == 400 * 200 * 4));
}

#[test]
fn sparse_large_sheet_projects_bounded_viewport_and_enforces_truncation_read_only() {
    // 1. Sparse sheet with cells at row 499_999 stays bounded in DOM projection.
    let mut wb = Workbook::new("Sparse", SourceFormat::Xlsx);
    let mut sh = Sheet::new("Big");
    sh.set_cell(
        0,
        0,
        Cell {
            value: CellValue::Number(1.0),
            ..Default::default()
        },
    );
    sh.set_cell(
        499_999,
        10,
        Cell {
            value: CellValue::text("FarCorner"),
            ..Default::default()
        },
    );
    wb.sheets.push(sh);
    let bytes = write_xlsx(&wb).unwrap();

    let mut rig = Rig::new(JadawelSession::new());
    assert!(matches!(
        rig.send(
            Request::Open {
                format: LocalFormat::Xlsx,
                len: bytes.len() as u32,
            },
            Some(&bytes)
        )
        .0,
        Reply::Opened(meta) if meta.editable
    ));
    let patch = match rig
        .send(
            Request::Sheet(SheetRequest::SyncViewport(GridViewport {
                sheet: SheetId(1),
                scroll_x: 0,
                scroll_y: 0,
                width_px: 800,
                height_px: 480,
                zoom_q: Viewport::UNIT_SCALE,
                active_row: RowId(499_999),
                active_col: ColId(10),
                sel_anchor_row: 499_999,
                sel_anchor_col: 10,
                sel_focus_row: 499_999,
                sel_focus_col: 10,
                dark: false,
                arabic: false,
                nav_epoch: 1,
                nav_seq: 2,
            })),
            None,
        )
        .0
    {
        Reply::Sheet(SheetReply::Grid(g)) => g,
        other => panic!("unexpected {other:?}"),
    };
    assert!(patch.cells.len() <= MAX_GRID_PATCH_CELLS);
    assert!(
        patch
            .cells
            .iter()
            .any(|c| c.row_index == 499_999 && c.col_index == 10),
        "active cell must always remain mounted during virtualization"
    );

    // 2. Truncated workbook (e.g. merged-cell cap hit) opens read-only and refuses edits.
    let merged_bytes = rtl_frozen_merged_xlsx();
    let mut sess = JadawelSession::new();
    sess.set_security_limits(SecurityLimits {
        max_merged_cells: 0,
        ..SecurityLimits::default()
    });
    let mut trunc_rig = Rig::new(sess);
    let opened = trunc_rig
        .send(
            Request::Open {
                format: LocalFormat::Xlsx,
                len: merged_bytes.len() as u32,
            },
            Some(&merged_bytes),
        )
        .0;
    assert!(matches!(opened, Reply::Opened(meta) if !meta.editable));
    let summary = match trunc_rig
        .send(Request::Sheet(SheetRequest::Inspect), None)
        .0
    {
        Reply::Sheet(SheetReply::Workbook(w)) => w,
        other => panic!("unexpected {other:?}"),
    };
    assert!(summary.truncated);
    assert!(!summary.editable);
    let edit_reply = trunc_rig
        .send(
            Request::Apply(Op {
                id: [55; 16],
                command: Command::Grid(GridEdit::SetInput {
                    at: CellRef::new(1, 0, 0),
                    raw: "42".into(),
                    date: CivilDate::new(2026, 6, 1).unwrap(),
                }),
            }),
            None,
        )
        .0;
    assert_eq!(
        edit_reply,
        Reply::Failed {
            code: WebErrorCode::Permission,
            retryable: false,
        }
    );
    // F9 Recalculate must also be refused on read-only / truncated workbooks.
    let f9_refused = trunc_rig
        .send(
            Request::Apply(Op {
                id: [56; 16],
                command: Command::Grid(GridEdit::Recalculate {
                    date: CivilDate::new(2026, 6, 1).unwrap(),
                }),
            }),
            None,
        )
        .0;
    assert_eq!(
        f9_refused,
        Reply::Failed {
            code: WebErrorCode::Permission,
            retryable: false,
        }
    );
}

#[test]
fn protected_sheet_zip_bomb_formula_delimited_export_and_fill_shifting() {
    // Batched multi-column Fill Down fills each column from its own top cell, preserves `$`
    // absolute refs & quoted strings, undoes in one step, and hides leading `'` text prefix.
    let date = CivilDate::new(2026, 6, 1).unwrap();
    let mut fill_rig = Rig::new(JadawelSession::new());
    assert!(matches!(
        fill_rig.send(Request::New { rtl: false }, None).0,
        Reply::Opened(_)
    ));
    for (id, r, c, raw) in [
        (1u8, 0u32, 0u32, "10"),
        (2, 1, 0, "20"),
        (3, 2, 0, "30"),
        (4, 0, 1, "=A1*2"),
        (5, 0, 2, "=$A$1+A1"),
        (6, 0, 3, "'=HYPERLINK(\"https://evil.example\")"),
    ] {
        assert!(matches!(
            fill_rig
                .send(
                    Request::Apply(Op {
                        id: [id; 16],
                        command: Command::Grid(GridEdit::SetInput {
                            at: CellRef::new(1, r, c),
                            raw: raw.into(),
                            date,
                        }),
                    }),
                    None,
                )
                .0,
            Reply::Applied { .. }
        ));
    }
    // Leading `'` stores literal text with prefix hidden in display and preserved in raw.
    let quoted = match fill_rig
        .send(
            Request::Sheet(SheetRequest::CellDetail {
                at: CellRef::new(1, 0, 3),
            }),
            None,
        )
        .0
    {
        Reply::Sheet(SheetReply::Cell(c)) => c,
        other => panic!("unexpected {other:?}"),
    };
    assert!(!quoted.is_formula);
    assert_eq!(quoted.display, "=HYPERLINK(\"https://evil.example\")");
    assert_eq!(quoted.raw, "'=HYPERLINK(\"https://evil.example\")");

    // B1:C3 Fill Down: column B gets A2*2/A3*2; column C gets $A$1+A2/$A$1+A3 (not B1!).
    assert!(matches!(
        fill_rig
            .send(
                Request::Apply(Op {
                    id: [7; 16],
                    command: Command::Grid(GridEdit::FillRange {
                        sheet: SheetId(1),
                        start_row: RowId(0),
                        start_col: ColId(1),
                        end_row: RowId(2),
                        end_col: ColId(2),
                        direction: GridFillDirection::Down,
                        date,
                    }),
                }),
                None,
            )
            .0,
        Reply::Applied { .. }
    ));
    let c3 = match fill_rig
        .send(
            Request::Sheet(SheetRequest::CellDetail {
                at: CellRef::new(1, 2, 2),
            }),
            None,
        )
        .0
    {
        Reply::Sheet(SheetReply::Cell(c)) => c,
        other => panic!("unexpected {other:?}"),
    };
    assert_eq!(c3.raw, "=$A$1+A3");
    assert_eq!(c3.display, "40");
    // Single undo reverts all filled cells at once.
    assert!(matches!(
        fill_rig
            .send(
                Request::Apply(Op {
                    id: [8; 16],
                    command: Command::Grid(GridEdit::Undo),
                }),
                None,
            )
            .0,
        Reply::Applied { .. }
    ));
    let c3_after = match fill_rig
        .send(
            Request::Sheet(SheetRequest::CellDetail {
                at: CellRef::new(1, 2, 2),
            }),
            None,
        )
        .0
    {
        Reply::Sheet(SheetReply::Cell(c)) => c,
        other => panic!("unexpected {other:?}"),
    };
    assert_eq!(c3_after.display, "");

    // Protected sheet refuses edits with Permission.
    let mut wb = Workbook::new("Protected", SourceFormat::Xlsx);
    let mut sh = Sheet::new("Locked");
    sh.protected = true;
    sh.set_cell(
        0,
        0,
        Cell {
            value: CellValue::text("=CMD|' /C calc'!A0"),
            ..Default::default()
        },
    );
    wb.sheets.push(sh);
    let bytes = write_xlsx(&wb).unwrap();

    let mut rig = Rig::new(JadawelSession::new());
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
    let refused = rig
        .send(
            Request::Apply(Op {
                id: [61; 16],
                command: Command::Grid(GridEdit::SetInput {
                    at: CellRef::new(1, 0, 0),
                    raw: "hack".into(),
                    date: CivilDate::new(2026, 6, 1).unwrap(),
                }),
            }),
            None,
        )
        .0;
    assert_eq!(
        refused,
        Reply::Failed {
            code: WebErrorCode::Permission,
            retryable: false,
        }
    );

    // Explicit delimited export neutralizes formula-leading fields with leading `'`.
    let (exp_reply, exp_payload) = rig.send(
        Request::Sheet(SheetRequest::ExportDelimited {
            sheet: SheetId(1),
            delimiter: b',',
        }),
        None,
    );
    assert!(matches!(exp_reply, Reply::Bytes { .. }));
    let csv = match exp_payload {
        Payload::Bytes(b) => String::from_utf8(b).unwrap(),
        other => panic!("unexpected {other:?}"),
    };
    assert!(
        csv.trim_start_matches('\u{feff}').starts_with("'=CMD"),
        "formula-leading delimited field must be neutralized, got: {csv}"
    );

    // ZIP bomb (huge compression ratio) is rejected with Limit.
    let bomb_buf = make_zip_bomb("xl/workbook.xml", &vec![b'A'; 4 * 1024 * 1024]);
    let mut bomb_rig = Rig::new(JadawelSession::new());
    let bomb_reply = bomb_rig
        .send(
            Request::Open {
                format: LocalFormat::Xlsx,
                len: bomb_buf.len() as u32,
            },
            Some(&bomb_buf),
        )
        .0;
    assert_eq!(
        bomb_reply,
        Reply::Failed {
            code: WebErrorCode::Limit,
            retryable: false,
        }
    );
}

#[test]
fn whole_sheet_find_edge_quote_prefix_round_trip_and_merge_write_guards() {
    let date = CivilDate::new(2026, 6, 15).unwrap();
    let mut wb = Workbook::new("EdgeQuoteMerge", SourceFormat::Xlsx);
    let mut sh = Sheet::new("Sheet1");
    // Fill A1:A50 (well past a 20-row viewport) and leave A51 blank, with A60 filled.
    for r in 0..50u32 {
        sh.set_cell(
            r,
            0,
            Cell {
                value: CellValue::Number(f64::from(r + 1)),
                ..Default::default()
            },
        );
    }
    sh.set_cell(
        59,
        0,
        Cell {
            value: CellValue::text("AfterGap"),
            ..Default::default()
        },
    );
    // Horizontal run on row 0: A1, B1, C1 (cols 0..=2), gap at D1, E1 filled (col 4).
    sh.set_cell(
        0,
        1,
        Cell {
            value: CellValue::Number(2.0),
            ..Default::default()
        },
    );
    sh.set_cell(
        0,
        2,
        Cell {
            value: CellValue::Number(3.0),
            ..Default::default()
        },
    );
    sh.set_cell(
        0,
        4,
        Cell {
            value: CellValue::Number(5.0),
            ..Default::default()
        },
    );
    // Vertical merge C2:C4 (rows 1..=3, col 2) with anchor C2.
    sh.merged_cells.push(MergedRange::clamped(1, 2, 3, 2));
    sh.set_cell(
        1,
        2,
        Cell {
            value: CellValue::text("MergedAnchor"),
            ..Default::default()
        },
    );
    wb.sheets.push(sh);
    let bytes = write_xlsx(&wb).unwrap();

    let mut rig = Rig::new(JadawelSession::new());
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

    // 1. Whole-sheet FindEdge crosses beyond the visible 20-row viewport!
    let find = |rig: &mut Rig, row: u32, col: u32, dir: GridNavDirection, extend: bool| match rig
        .send(
            Request::Sheet(SheetRequest::FindEdge {
                sheet: SheetId(1),
                from_row: RowId(row),
                from_col: ColId(col),
                direction: dir,
                extend,
                nav_epoch: 1,
                nav_seq: 42,
            }),
            None,
        )
        .0
    {
        Reply::Sheet(SheetReply::Edge(e)) => e,
        other => panic!("unexpected {other:?}"),
    };
    // Filled A1 -> Ctrl+Down lands on A50 (row 49), NOT row 19!
    let e1 = find(&mut rig, 0, 0, GridNavDirection::Down, false);
    assert_eq!((e1.row_index, e1.col_index, e1.extend), (49, 0, false));
    // From A50 (edge of block, A51 blank) -> Ctrl+Down jumps across blank gap to A60 (row 59).
    let e2 = find(&mut rig, 49, 0, GridNavDirection::Down, true);
    assert_eq!((e2.row_index, e2.col_index, e2.extend), (59, 0, true));
    // From A60 with nothing below -> Ctrl+Down jumps to the sheet bottom edge.
    let e3 = find(&mut rig, 59, 0, GridNavDirection::Down, false);
    assert_eq!((e3.row_index, e3.col_index), (1_048_575, 0));
    // From bottom edge -> Ctrl+Up jumps back to A60 (row 59).
    let e4 = find(&mut rig, 1_048_575, 0, GridNavDirection::Up, false);
    assert_eq!((e4.row_index, e4.col_index), (59, 0));
    // From A1 -> Ctrl+Right lands on C1 (col 2); from C1 -> Ctrl+Right lands on E1 (col 4).
    let e5 = find(&mut rig, 0, 0, GridNavDirection::Right, false);
    assert_eq!((e5.row_index, e5.col_index), (0, 2));
    let e6 = find(&mut rig, 0, 2, GridNavDirection::Right, false);
    assert_eq!((e6.row_index, e6.col_index), (0, 4));

    // 2. Leading `'` round-trips `'00123`, `'TRUE`, and `'1/1/2026` through edit, CellDetail,
    // re-commit, AND XLSX export/reopen!
    let quoted_cases = [
        (0u32, 6u32, "'00123", "00123"),
        (1, 6, "'TRUE", "TRUE"),
        (2, 6, "'1/1/2026", "1/1/2026"),
    ];
    for (idx, &(r, c, raw, display)) in quoted_cases.iter().enumerate() {
        assert!(matches!(
            rig.send(
                Request::Apply(Op {
                    id: [(100 + idx) as u8; 16],
                    command: Command::Grid(GridEdit::SetInput {
                        at: CellRef::new(1, r, c),
                        raw: raw.into(),
                        date,
                    }),
                }),
                None,
            )
            .0,
            Reply::Applied { .. }
        ));
        let detail = match rig
            .send(
                Request::Sheet(SheetRequest::CellDetail {
                    at: CellRef::new(1, r, c),
                }),
                None,
            )
            .0
        {
            Reply::Sheet(SheetReply::Cell(d)) => d,
            other => panic!("unexpected {other:?}"),
        };
        assert_eq!(detail.display, display, "display hides quote prefix");
        assert_eq!(detail.raw, raw, "cell_raw_input preserves leading '");

        // Re-committing `detail.raw` keeps it as text with exact same display and raw!
        assert!(matches!(
            rig.send(
                Request::Apply(Op {
                    id: [(110 + idx) as u8; 16],
                    command: Command::Grid(GridEdit::SetInput {
                        at: CellRef::new(1, r, c),
                        raw: detail.raw.clone(),
                        date,
                    }),
                }),
                None,
            )
            .0,
            Reply::Applied { .. }
        ));
        let detail2 = match rig
            .send(
                Request::Sheet(SheetRequest::CellDetail {
                    at: CellRef::new(1, r, c),
                }),
                None,
            )
            .0
        {
            Reply::Sheet(SheetReply::Cell(d)) => d,
            other => panic!("unexpected {other:?}"),
        };
        assert_eq!(detail2.display, display);
        assert_eq!(detail2.raw, raw);
    }

    // Export to XLSX and reopen in a fresh worker: `quotePrefix="1"` survives!
    let (exp_reply, exp_payload) = rig.send(Request::Export(LocalFormat::Xlsx), None);
    assert!(matches!(exp_reply, Reply::Bytes { .. }));
    let saved = match exp_payload {
        Payload::Bytes(b) => b,
        other => panic!("unexpected {other:?}"),
    };
    let mut rig2 = Rig::new(JadawelSession::new());
    assert!(matches!(
        rig2.send(
            Request::Open {
                format: LocalFormat::Xlsx,
                len: saved.len() as u32,
            },
            Some(&saved),
        )
        .0,
        Reply::Opened(_)
    ));
    for &(r, c, raw, display) in &quoted_cases {
        let detail = match rig2
            .send(
                Request::Sheet(SheetRequest::CellDetail {
                    at: CellRef::new(1, r, c),
                }),
                None,
            )
            .0
        {
            Reply::Sheet(SheetReply::Cell(d)) => d,
            other => panic!("unexpected {other:?}"),
        };
        assert_eq!(detail.display, display);
        assert_eq!(detail.raw, raw);
    }

    // 3. Attempting to write to hidden merged follower C4 (3, 2) redirects to anchor C2 (1, 2).
    assert!(matches!(
        rig.send(
            Request::Apply(Op {
                id: [120; 16],
                command: Command::Grid(GridEdit::SetInput {
                    at: CellRef::new(1, 3, 2),
                    raw: "UpdatedAnchor".into(),
                    date,
                }),
            }),
            None,
        )
        .0,
        Reply::Applied { .. }
    ));
    let anchor = match rig
        .send(
            Request::Sheet(SheetRequest::CellDetail {
                at: CellRef::new(1, 1, 2),
            }),
            None,
        )
        .0
    {
        Reply::Sheet(SheetReply::Cell(d)) => d,
        other => panic!("unexpected {other:?}"),
    };
    assert_eq!(anchor.display, "UpdatedAnchor");

    // 4. FillRange over part of merge C2:C4 (e.g. C1:C3) is refused without mutating C2.
    let partial_fill = rig
        .send(
            Request::Apply(Op {
                id: [121; 16],
                command: Command::Grid(GridEdit::FillRange {
                    sheet: SheetId(1),
                    start_row: RowId(0),
                    start_col: ColId(2),
                    end_row: RowId(2),
                    end_col: ColId(2),
                    direction: GridFillDirection::Down,
                    date,
                }),
            }),
            None,
        )
        .0;
    assert_eq!(
        partial_fill,
        Reply::Failed {
            code: WebErrorCode::MergeSize,
            retryable: false,
        }
    );
    let anchor_after = match rig
        .send(
            Request::Sheet(SheetRequest::CellDetail {
                at: CellRef::new(1, 1, 2),
            }),
            None,
        )
        .0
    {
        Reply::Sheet(SheetReply::Cell(d)) => d,
        other => panic!("unexpected {other:?}"),
    };
    assert_eq!(anchor_after.display, "UpdatedAnchor");
}

fn a1(text: &str) -> (u32, u32) {
    (
        text[1..].parse::<u32>().unwrap() - 1,
        u32::from(text.as_bytes()[0] - b'A'),
    )
}

fn span(text: &str) -> MergedRange {
    let (from, to) = text.split_once(':').unwrap_or((text, text));
    let ((r1, c1), (r2, c2)) = (a1(from), a1(to));
    MergedRange::clamped(r1, c1, r2, c2)
}

fn sheet_with(filled: &[&str], merges: &[&str]) -> Sheet {
    let mut sheet = Sheet::new("S");
    for range in filled.iter().map(|f| span(f)) {
        for r in range.start_row..=range.end_row {
            for c in range.start_col..=range.end_col {
                let value = CellValue::Number(1.0);
                sheet.set_cell(
                    r,
                    c,
                    Cell {
                        value,
                        ..Default::default()
                    },
                );
            }
        }
    }
    sheet.merged_cells = merges.iter().map(|m| span(m)).collect();
    sheet
}

/// Expected cells were read back from Excel 16 (`Range.End`).
#[test]
fn data_edge_skips_hidden_lines_and_treats_covered_cells_as_blank() {
    use GridNavDirection::{Down, Left, Right, Up};
    type Case<'a> = (
        &'a [&'a str],
        &'a [&'a str],
        &'a [u32],
        &'a [u32],
        &'a [(&'a str, GridNavDirection, (u32, u32))],
    );
    let last = 1_048_575;
    let cases: &[Case<'_>] = &[
        // Filled, merged, hidden rows, hidden columns (1-based), jumps.
        (
            &["A1:A10"],
            &[],
            &[9, 10],
            &[],
            &[("A1", Down, a1("A8")), ("A8", Down, (last, 0))],
        ),
        (
            &["A1:A10"],
            &[],
            &[5],
            &[],
            &[("A1", Down, a1("A10")), ("A10", Up, a1("A1"))],
        ),
        (
            &["A1:A4", "A6:A10"],
            &[],
            &[5],
            &[],
            &[("A1", Down, a1("A10")), ("A10", Up, a1("A1"))],
        ),
        (
            &["A1", "A5", "A9"],
            &[],
            &[5],
            &[],
            &[("A1", Down, a1("A9")), ("A9", Up, a1("A1"))],
        ),
        (&["A3"], &[], &[1, 2], &[], &[("A3", Up, a1("A3"))]),
        (
            &["A1"],
            &[],
            &[1_048_575, 1_048_576],
            &[],
            &[("A1", Down, (last - 2, 0))],
        ),
        (
            &["A1:E1"],
            &[],
            &[],
            &[4, 5],
            &[("A1", Right, a1("C1")), ("C1", Right, (0, 16_383))],
        ),
        (
            &["A1:E1"],
            &[],
            &[],
            &[3],
            &[("A1", Right, a1("E1")), ("E1", Left, a1("A1"))],
        ),
        (
            &["A1:A4", "A7:A8"],
            &["A4:A6"],
            &[],
            &[],
            &[
                ("A1", Down, a1("A4")),
                ("A4", Down, a1("A7")),
                ("A7", Down, a1("A8")),
                ("A8", Up, a1("A7")),
                ("A7", Up, a1("A4")),
                ("A4", Up, a1("A1")),
            ],
        ),
        (
            &["A1:A4", "A7:A8"],
            &["A4:A6"],
            &[4],
            &[],
            &[("A1", Down, a1("A3")), ("A3", Down, a1("A7"))],
        ),
        (
            &["A1", "C1:D1"],
            &["A1:B1"],
            &[],
            &[],
            &[
                ("A1", Right, a1("C1")),
                ("D1", Left, a1("C1")),
                ("C1", Left, a1("A1")),
            ],
        ),
    ];
    for (filled, merges, hidden_rows, hidden_cols, jumps) in cases {
        let mut sheet = sheet_with(filled, merges);
        for row in *hidden_rows {
            let spec = RowSpec {
                hidden: true,
                ..Default::default()
            };
            sheet.rows.insert(row - 1, spec);
        }
        for col in *hidden_cols {
            let spec = jadawel_core::model::ColumnSpec {
                hidden: true,
                ..Default::default()
            };
            sheet.columns.insert(col - 1, spec);
        }
        let layout = build_layout(&sheet, true);
        for (from, direction, expected) in *jumps {
            let (r, c) = a1(from);
            assert_eq!(
                find_data_edge(&sheet, &layout, r, c, *direction),
                *expected,
                "{filled:?} {merges:?} {hidden_rows:?} {hidden_cols:?} {from} {direction:?}"
            );
        }
    }
}

#[test]
fn shift_arrow_grows_and_shrinks_by_whole_merges() {
    use GridNavDirection::{Down, Left, Right, Up};
    let sheet = sheet_with(&[], &["A1:B1", "A2:B2", "A3:A5", "D900:F902"]);
    let layout = build_layout(&sheet, true);
    for (anchor, from, direction, expected) in [
        ("A1", "A1", Down, "A2"),
        ("A1", "A2", Down, "A3"),
        // The whole of A3:A5 is in, so the next step leaves it in either direction.
        ("A1", "A3", Down, "A6"),
        ("A1", "A3", Up, "A2"),
        ("A1", "A6", Up, "A5"),
        ("A1", "A2", Up, "A1"),
        ("A1", "A1", Right, "C1"),
        ("A1", "C1", Left, "B1"),
        ("A8", "A8", Up, "A7"),
        ("A8", "A4", Down, "A6"),
        ("A8", "A4", Up, "A2"),
        // Merges far off screen count too, whichever column the focus is in.
        ("E899", "E899", Down, "E900"),
        ("E899", "E900", Down, "E903"),
        ("E899", "E900", Up, "E899"),
        ("E901", "E901", Left, "C901"),
    ] {
        let (anchor, from) = (a1(anchor), a1(from));
        assert_eq!(
            extend_selection(&sheet, &layout, anchor, from, direction),
            a1(expected),
            "{anchor:?} {from:?} {direction:?}"
        );
    }
}

fn open_sheet(sheet: Sheet) -> Rig {
    let mut workbook = Workbook::new("W", SourceFormat::Xlsx);
    workbook.sheets.push(sheet);
    open_xlsx(&write_xlsx(&workbook).unwrap())
}

fn open_xlsx(bytes: &[u8]) -> Rig {
    open_xlsx_with(JadawelSession::new(), bytes)
}

fn open_xlsx_with(session: JadawelSession, bytes: &[u8]) -> Rig {
    let mut rig = Rig::new(session);
    let open = Request::Open {
        format: LocalFormat::Xlsx,
        len: bytes.len() as u32,
    };
    assert!(matches!(rig.send(open, Some(bytes)).0, Reply::Opened(_)));
    rig
}

fn sync(
    rig: &mut Rig,
    anchor: (u32, u32),
    focus: (u32, u32),
) -> maktab_protocol::web::sheet::GridPatch {
    let viewport = GridViewport {
        sheet: SheetId(1),
        scroll_x: 0,
        scroll_y: 0,
        width_px: 800,
        height_px: 480,
        zoom_q: Viewport::UNIT_SCALE,
        active_row: RowId(anchor.0),
        active_col: ColId(anchor.1),
        sel_anchor_row: anchor.0,
        sel_anchor_col: anchor.1,
        sel_focus_row: focus.0,
        sel_focus_col: focus.1,
        dark: false,
        arabic: false,
        nav_epoch: 1,
        nav_seq: 1,
    };
    match rig
        .send(Request::Sheet(SheetRequest::SyncViewport(viewport)), None)
        .0
    {
        Reply::Sheet(SheetReply::Grid(patch)) => patch,
        other => panic!("unexpected {other:?}"),
    }
}

fn grid_edit(rig: &mut Rig, id: u8, edit: GridEdit) -> Reply {
    rig.send(
        Request::Apply(Op {
            id: [id; 16],
            command: Command::Grid(edit),
        }),
        None,
    )
    .0
}

fn paste(text: &str) -> GridEdit {
    GridEdit::Paste {
        at: CellRef::new(1, 0, 0),
        text: text.into(),
        date: CivilDate::new(2026, 6, 15).unwrap(),
    }
}

fn source(first: &str, last: &str) -> SheetRange {
    SheetRange {
        sheet: SheetId(1),
        range: GridRange::spanning(a1(first), a1(last)),
    }
}

fn clipboard(rig: &mut Rig, source: SheetRange, cut: bool) -> Reply {
    rig.send(
        Request::Sheet(SheetRequest::Clipboard { source, cut }),
        None,
    )
    .0
}

#[test]
fn clipboard_reads_complete_visible_values_in_logical_order() {
    let mut sheet = sheet_with(&["A2:B2", "A4:B4", "B500"], &["A4:B4"]);
    sheet.right_to_left = true;
    sheet.rows.insert(
        1,
        RowSpec {
            hidden: true,
            ..Default::default()
        },
    );
    let mut rig = open_sheet(sheet);
    let long = "أ".repeat(3000);
    let text = format!("{long}\t\"x\ty\"\n1\t2\n\"a\"\"b\nc\rd\"\t");
    assert!(matches!(
        grid_edit(&mut rig, 1, paste(&text)),
        Reply::Applied { .. }
    ));
    let before = sync(&mut rig, a1("A1"), a1("B4"));
    let read = |text: &str| Reply::Sheet(SheetReply::Clipboard(text.into()));
    assert_eq!(
        clipboard(&mut rig, source("A1", "B4"), false),
        read(&format!("{long}\t\"x\ty\"\n\"a\"\"b\nc\rd\"\t\n1\t"))
    );
    assert_eq!(
        clipboard(&mut rig, source("B500", "B501"), false),
        read("1\n\"\"")
    );
    assert!(matches!(
        clipboard(&mut rig, source("A1", "B4"), true),
        Reply::Failed {
            code: WebErrorCode::Permission,
            ..
        }
    ));
    assert!(matches!(
        clipboard(&mut rig, source("A4", "A4"), false),
        Reply::Failed {
            code: WebErrorCode::MergeSize,
            ..
        }
    ));
    assert_eq!(sync(&mut rig, a1("A1"), a1("B4")), before);
}

#[test]
fn clipboard_refuses_oversize_reads_and_protected_cuts() {
    let mut sheet = sheet_with(&["A1"], &[]);
    sheet.protected = true;
    let mut rig = open_sheet(sheet);
    let area = source("A1", "A1");
    assert_eq!(
        clipboard(&mut rig, area, false),
        Reply::Sheet(SheetReply::Clipboard("1".into()))
    );
    assert!(matches!(
        clipboard(&mut rig, area, true),
        Reply::Failed {
            code: WebErrorCode::Permission,
            ..
        }
    ));
    let mut rig = open_sheet(sheet_with(&[], &[]));
    for row in 0..2 {
        let edit = GridEdit::Paste {
            at: CellRef::new(1, row, 0),
            text: vec!["x".repeat(30_000); 4].join("\t"),
            date: CivilDate::new(2026, 6, 15).unwrap(),
        };
        assert!(matches!(
            grid_edit(&mut rig, row as u8 + 1, edit),
            Reply::Applied { .. }
        ));
    }
    assert!(matches!(
        clipboard(&mut rig, source("A1", "D2"), false),
        Reply::Failed {
            code: WebErrorCode::Limit,
            ..
        }
    ));
}

/// `A1`, the merged `A2:B2` and `A3` hold `=5*2`. Only the first two hide it.
fn hidden_formulas(protected: bool) -> Rig {
    let mut workbook = Workbook::new("W", SourceFormat::Xlsx);
    let mut style = workbook.styles[0].clone();
    style.hidden_formula = true;
    let hidden = workbook.add_style(style);
    let mut sheet = sheet_with(&["A4"], &["A2:B2"]);
    sheet.protected = protected;
    for (row, style_id) in [(0, hidden), (1, hidden), (2, 0)] {
        sheet.set_cell(
            row,
            0,
            Cell {
                value: CellValue::Number(10.0),
                formula: Some("5*2".into()),
                style_id,
                ..Default::default()
            },
        );
    }
    workbook.sheets.push(sheet);
    open_xlsx(&write_xlsx(&workbook).unwrap())
}

/// What the formula bar, the cell's details and a click give as the contents of a cell. Each
/// of them has to show its result and say that it is calculated.
fn contents(rig: &mut Rig, cell: &str) -> [String; 3] {
    let at = a1(cell);
    let patch = sync(rig, at, at);
    assert_eq!(patch.active_display, "10");
    assert!(patch.active_is_formula);
    let ask = SheetRequest::CellDetail {
        at: CellRef::new(1, at.0, at.1),
    };
    let detail = match rig.send(Request::Sheet(ask), None).0 {
        Reply::Sheet(SheetReply::Cell(detail)) => detail,
        other => panic!("unexpected {other:?}"),
    };
    assert_eq!(detail.display, "10");
    assert!(detail.is_formula);
    // Down column A until the cell is hit, also where the column header ends.
    let viewport = GridViewport {
        sheet: SheetId(1),
        scroll_x: 0,
        scroll_y: 0,
        width_px: 800,
        height_px: 480,
        zoom_q: Viewport::UNIT_SCALE,
        active_row: RowId(at.0),
        active_col: ColId(at.1),
        sel_anchor_row: at.0,
        sel_anchor_col: at.1,
        sel_focus_row: at.0,
        sel_focus_col: at.1,
        dark: false,
        arabic: false,
        nav_epoch: 1,
        nav_seq: 1,
    };
    let hit = (0..480)
        .step_by(4)
        .find_map(|y_px| {
            let ask = SheetRequest::HitTest {
                viewport,
                x_px: 90,
                y_px,
            };
            match rig.send(Request::Sheet(ask), None).0 {
                Reply::Sheet(SheetReply::Hit(hit)) => (hit.hit == Some(detail.at)).then_some(hit),
                other => panic!("unexpected {other:?}"),
            }
        })
        .expect("the cell is in view");
    assert_eq!(hit.display, "10");
    assert!(hit.is_formula);
    [patch.active_raw, detail.raw, hit.raw]
}

#[test]
fn a_protected_sheet_shows_the_result_of_a_hidden_formula_and_never_its_text() {
    let mut rig = hidden_formulas(true);
    for hidden in ["A1", "A2", "B2"] {
        assert_eq!(contents(&mut rig, hidden), ["", "", ""], "{hidden}");
    }
    assert_eq!(contents(&mut rig, "A3"), ["=5*2"; 3]);

    // Neither the empty text that was shown nor anything else replaces the formula.
    for (id, raw) in [(1, ""), (2, "42")] {
        let edit = GridEdit::SetInput {
            at: CellRef::new(1, 0, 0),
            raw: raw.into(),
            date: CivilDate::new(2026, 6, 15).unwrap(),
        };
        assert!(matches!(
            grid_edit(&mut rig, id, edit),
            Reply::Failed {
                code: WebErrorCode::Permission,
                ..
            }
        ));
    }
    assert_eq!(rig.rev, 0);

    // The saved file still has it, and still hides it.
    let saved = saved_xlsx(&mut rig);
    let book = jadawel_core::parser::parse_bytes(
        &saved,
        Some("protected.xlsx"),
        &jadawel_core::SecurityLimits::default(),
    )
    .unwrap();
    let sheet = &book.sheets[0];
    for row in [0, 1] {
        let cell = sheet.get_cell(row, 0).unwrap();
        assert_eq!(cell.formula.as_deref(), Some("5*2"));
        assert!(sheet.hides_formula(&book, cell));
    }
    assert_eq!(contents(&mut open_xlsx(&saved), "A1"), ["", "", ""]);
}

#[test]
fn a_formula_that_would_be_hidden_is_shown_and_edited_while_nothing_protects_the_sheet() {
    let mut rig = hidden_formulas(false);
    for cell in ["A1", "A2", "B2", "A3"] {
        assert_eq!(contents(&mut rig, cell), ["=5*2"; 3], "{cell}");
    }
    let edit = GridEdit::SetInput {
        at: CellRef::new(1, 0, 0),
        raw: "=20/2".into(),
        date: CivilDate::new(2026, 6, 15).unwrap(),
    };
    assert!(matches!(
        grid_edit(&mut rig, 1, edit),
        Reply::Applied { .. }
    ));
    assert_eq!(contents(&mut rig, "A1"), ["=20/2"; 3]);
}

#[test]
fn a_refused_destination_keeps_source_destination_and_history() {
    let mut sheet = sheet_with(&["A1:B1", "C2", "A3"], &["C2:D2"]);
    sheet.rows.insert(
        2,
        RowSpec {
            hidden: true,
            ..Default::default()
        },
    );
    let mut rig = open_sheet(sheet);
    let original = sync(&mut rig, a1("A1"), a1("B1"));
    for (row, col, expected) in [
        (1, 1, WebErrorCode::MergeSize),
        (2, 0, WebErrorCode::Permission),
    ] {
        let edit = GridEdit::MoveRange {
            source: source("A1", "B1"),
            at: CellRef::new(1, row, col),
            before: original.fingerprint,
            date: CivilDate::new(2026, 6, 15).unwrap(),
        };
        assert!(matches!(
            grid_edit(&mut rig, row as u8, edit),
            Reply::Failed { code, .. } if code == expected
        ));
        assert_eq!(sync(&mut rig, a1("A1"), a1("B1")), original);
        assert_eq!(rig.rev, 0);
    }
}

#[test]
fn a_reversed_selection_becomes_one_regular_table_and_round_trips() {
    for header_row in [true, false] {
        let mut rig = open_sheet(sheet_with(&[], &[]));
        assert!(matches!(
            grid_edit(&mut rig, 1, paste("Key\tAmount\nx\t42\ny\t50")),
            Reply::Applied { .. }
        ));
        let view = |rig: &mut Rig| sync(rig, a1("B3"), a1("A1"));
        let before = view(&mut rig);
        assert_eq!(before.selection, source("A1", "B3").range);
        let create = |fingerprint| GridEdit::CreateTable {
            source: SheetRange {
                sheet: before.sheet,
                range: before.selection,
            },
            header_row,
            before: fingerprint,
            date: CivilDate::new(2026, 6, 15).unwrap(),
        };
        let applied = grid_edit(&mut rig, 2, create(before.fingerprint));
        assert!(matches!(applied, Reply::Applied { next: 2, .. }));
        assert_eq!(grid_edit(&mut rig, 2, create(before.fingerprint)), applied);
        let made = view(&mut rig);
        assert_ne!(made.fingerprint, before.fingerprint);
        assert!(made.can_undo && !made.can_redo);
        assert!(matches!(
            grid_edit(&mut rig, 3, create(before.fingerprint)),
            Reply::Failed {
                code: WebErrorCode::Conflict,
                ..
            }
        ));
        assert_eq!(view(&mut rig), made);
        assert!(matches!(
            grid_edit(&mut rig, 4, GridEdit::Undo),
            Reply::Applied { .. }
        ));
        let undone = view(&mut rig);
        assert_eq!(undone.fingerprint, before.fingerprint);
        assert!(undone.can_redo);
        assert!(matches!(
            grid_edit(&mut rig, 5, GridEdit::Redo { date: None }),
            Reply::Applied { .. }
        ));
        assert_eq!(view(&mut rig), made);
        let (_, Payload::Bytes(saved)) = rig.send(Request::Export(LocalFormat::Xlsx), None) else {
            panic!("expected XLSX");
        };
        let book = jadawel_core::parser::parse_bytes(
            &saved,
            Some("table.xlsx"),
            &SecurityLimits::default(),
        )
        .unwrap();
        let [table] = book.sheets[0].tables.as_slice() else {
            panic!("expected one regular table");
        };
        assert_eq!(table.range, span("A1:B3"));
        assert_eq!(table.header_row, header_row);
        assert_eq!(table.autofilter.is_some(), header_row);
        if header_row {
            assert_eq!(table.columns[1].name, "Amount");
        }
        let mut reopened = open_xlsx(&saved);
        let original = view(&mut reopened);
        assert_eq!(original.active_raw, "50");
        assert!(matches!(
            grid_edit(&mut reopened, 1, create(original.fingerprint)),
            Reply::Failed {
                code: WebErrorCode::Unsupported,
                ..
            }
        ));
        assert_eq!(view(&mut reopened), original);
    }
}

#[test]
fn unsafe_table_headers_and_ranges_leave_cells_history_and_cached_results_alone() {
    let refuse = |mut rig: Rig, first: &str, last: &str, code| {
        let view = |rig: &mut Rig| sync(rig, a1(first), a1(last));
        let before = view(&mut rig);
        let edit = GridEdit::CreateTable {
            source: source(first, last),
            header_row: true,
            before: before.fingerprint,
            date: CivilDate::new(2026, 6, 15).unwrap(),
        };
        let reply = grid_edit(&mut rig, 1, edit);
        assert!(
            matches!(reply, Reply::Failed { code: why, .. } if why == code),
            "{reply:?}"
        );
        assert_eq!(rig.rev, 0);
        assert_eq!(view(&mut rig), before);
    };
    let mut protected = sheet_with(&["A1:B2"], &[]);
    protected.protected = true;
    refuse(open_sheet(protected), "A1", "B2", WebErrorCode::Permission);
    refuse(
        open_sheet(sheet_with(&[], &[])),
        "A1",
        "B1",
        WebErrorCode::Unsupported,
    );
    refuse(
        open_sheet(sheet_with(&[], &["A1:B1"])),
        "A1",
        "B2",
        WebErrorCode::Unsupported,
    );
    let mut hidden = sheet_with(&["A1:B3"], &[]);
    hidden.rows.insert(
        1,
        RowSpec {
            hidden: true,
            ..Default::default()
        },
    );
    refuse(open_sheet(hidden), "A1", "B3", WebErrorCode::TableHidden);
    let mut hidden = sheet_with(&["A1:B3"], &[]);
    hidden.columns.insert(
        1,
        jadawel_core::model::ColumnSpec {
            hidden: true,
            ..Default::default()
        },
    );
    refuse(open_sheet(hidden), "A1", "B3", WebErrorCode::TableHidden);
}

fn make_table(rig: &mut Rig, id: u8, range: SheetRange, header_row: bool) -> Reply {
    let r = range.range;
    let shown = sync(rig, (r.start_row, r.start_col), (r.end_row, r.end_col));
    assert_eq!(shown.selection, r);
    grid_edit(
        rig,
        id,
        GridEdit::CreateTable {
            source: range,
            header_row,
            before: shown.fingerprint,
            date: CivilDate::new(2026, 6, 15).unwrap(),
        },
    )
}

fn saved_xlsx(rig: &mut Rig) -> Vec<u8> {
    let (_, Payload::Bytes(saved)) = rig.send(Request::Export(LocalFormat::Xlsx), None) else {
        panic!("expected XLSX");
    };
    saved
}

#[test]
fn tables_never_displace_spills_or_fixed_arrays_even_in_sparse_files() {
    use jadawel_core::{calculation::Mode, parser::parse_bytes};
    for mode in [Mode::Automatic, Mode::AutoNoTable, Mode::Manual] {
        for dynamic in [true, false] {
            let mut book = manual_spill_workbook();
            book.calculation.mode = mode;
            let sheet = &mut book.sheets[0];
            let mut anchor = sheet.get_cell(0, 2).unwrap().clone();
            anchor.array_range = Some(span("C2:C4"));
            if !dynamic {
                anchor.spill = None;
                anchor.formula = Some("ROW(A1:A3)".into());
            }
            sheet.set_cell(
                0,
                2,
                Cell {
                    value: CellValue::text("Items"),
                    ..Default::default()
                },
            );
            sheet.set_cell(1, 2, anchor);
            // C3 has a saved result. C4 is claimed but has no stored cell.
            let bytes = write_xlsx(&book).unwrap();
            let parsed =
                parse_bytes(&bytes, Some("array.xlsx"), &SecurityLimits::default()).unwrap();
            assert_eq!(parsed.calculation.mode, mode);
            let sheet = &parsed.sheets[0];
            let anchor = sheet.get_cell(1, 2).unwrap();
            assert_eq!(anchor.spill.is_some(), dynamic);
            assert_eq!(anchor.array_range, Some(span("C2:C4")));
            assert!(sheet
                .get_cell(3, 2)
                .is_none_or(|cell| cell.value.is_empty()));
            let mut rig = open_xlsx(&bytes);
            let view = |rig: &mut Rig| sync(rig, a1("C2"), a1("C4"));
            let before = view(&mut rig);
            let mut id = 0;
            for header in [true, false] {
                for range in [
                    source("C1", "C4"),
                    source("C2", "C3"),
                    source("C3", "C4"),
                    source("C4", "C5"),
                ] {
                    id += 1;
                    let reply = make_table(&mut rig, id, range, header);
                    assert!(
                        matches!(
                            reply,
                            Reply::Failed {
                                code: WebErrorCode::InputSpill,
                                ..
                            }
                        ),
                        "{mode:?} {dynamic} {range:?} {header} {reply:?}"
                    );
                    assert_eq!(rig.rev, 0);
                    assert_eq!(view(&mut rig), before);
                }
            }
            assert_eq!(saved_xlsx(&mut rig), bytes);
        }
    }
}

#[test]
fn unsafe_headers_keep_their_data_and_can_be_used_as_a_headerless_table() {
    use jadawel_core::model::{CellStyle, FontStyle, Hyperlink, RichTextRun};
    use jadawel_core::parser::parse_bytes;

    let mut book = Workbook::new("W", SourceFormat::Xlsx);
    let date = book.add_style(CellStyle {
        num_fmt_id: 14,
        ..Default::default()
    });
    let mut sheet = sheet_with(&["A2:F2"], &[]);
    let link = Hyperlink {
        target: "https://example.org/price".into(),
        display: Some("Price".into()),
        tooltip: Some("Open list".into()),
        is_external: true,
    };
    let rich = CellValue::RichText(
        vec![
            RichTextRun {
                text: "First".into(),
                font: Some(FontStyle {
                    bold: true,
                    ..Default::default()
                }),
            },
            RichTextRun {
                text: " run".into(),
                font: None,
            },
        ]
        .into(),
    );
    for (col, value) in [
        CellValue::text("Price"),
        rich,
        CellValue::text("😀".repeat(128)),
        CellValue::Number(2024.456),
        CellValue::Number(45_000.0),
        CellValue::Bool(true),
    ]
    .into_iter()
    .enumerate()
    {
        sheet.set_cell(
            0,
            col as u32,
            Cell {
                value,
                hyperlink: (col == 0).then(|| link.clone().into()),
                style_id: if col == 4 { date } else { 0 },
                ..Default::default()
            },
        );
    }
    book.sheets.push(sheet);
    let bytes = write_xlsx(&book).unwrap();
    let parse = |bytes: &[u8]| {
        parse_bytes(bytes, Some("headers.xlsx"), &SecurityLimits::default()).unwrap()
    };
    let original = parse(&bytes);
    let first = &original.sheets[0];
    assert_eq!(
        first.get_cell(0, 0).unwrap().hyperlink.as_deref(),
        Some(&link)
    );
    assert!(matches!(
        first.get_cell(0, 1).unwrap().value,
        CellValue::RichText(_)
    ));
    let date_cell = first.get_cell(0, 4).unwrap();
    assert_eq!(date_cell.value, CellValue::Number(45_000.0));
    assert!(original.format_code_for(date_cell.style_id).is_some());
    let mut rig = open_xlsx(&bytes);
    let view = |rig: &mut Rig| sync(rig, a1("A1"), a1("F2"));
    let before = view(&mut rig);
    for col in 0..6 {
        let range = SheetRange {
            sheet: SheetId(1),
            range: GridRange::spanning((0, col), (1, col)),
        };
        let reply = make_table(&mut rig, col as u8 + 1, range, true);
        assert!(
            matches!(
                reply,
                Reply::Failed {
                    code: WebErrorCode::TableHeader,
                    ..
                }
            ),
            "{col}: {reply:?}"
        );
        assert_eq!(view(&mut rig), before);
        assert_eq!(rig.rev, 0);
    }
    assert_eq!(saved_xlsx(&mut rig), bytes);
    assert!(matches!(
        make_table(&mut rig, 7, source("A1", "F2"), false),
        Reply::Applied { .. }
    ));
    let saved = parse(&saved_xlsx(&mut rig));
    let after = &saved.sheets[0];
    assert!(!after.tables[0].header_row);
    assert_eq!(
        after.get_cell(0, 0).unwrap().hyperlink.as_deref(),
        Some(&link)
    );
    for col in 0..6 {
        let old = first.get_cell(0, col).unwrap();
        let new = after.get_cell(0, col).unwrap();
        assert_eq!(old.value, new.value);
        assert_eq!(
            original.format_code_for(old.style_id),
            saved.format_code_for(new.style_id)
        );
    }
}

#[test]
fn generated_header_collisions_preserve_both_history_directions() {
    let mut rig = open_sheet(sheet_with(&[], &[]));
    for (id, edit) in [
        (1, paste("\tColumn1\n1\t2")),
        (2, paste("later")),
        (3, GridEdit::Undo),
    ] {
        assert!(matches!(
            grid_edit(&mut rig, id, edit),
            Reply::Applied { .. }
        ));
    }
    let view = |rig: &mut Rig| sync(rig, a1("A1"), a1("B2"));
    let before = view(&mut rig);
    assert!(before.can_undo && before.can_redo);
    assert!(matches!(
        make_table(&mut rig, 4, source("A1", "B2"), true),
        Reply::Failed {
            code: WebErrorCode::TableHeader,
            ..
        }
    ));
    assert_eq!(view(&mut rig), before);
    assert_eq!(rig.rev, 3);
    assert!(matches!(
        grid_edit(&mut rig, 5, GridEdit::Redo { date: None }),
        Reply::Applied { .. }
    ));
    assert_eq!(view(&mut rig).active_raw, "later");
    assert!(matches!(
        make_table(&mut rig, 6, source("A1", "B2"), true),
        Reply::Applied { .. }
    ));
}

#[test]
fn generated_names_are_bounded_and_safe_labels_and_body_formulas_survive() {
    let mut rig = open_sheet(sheet_with(&[], &[]));
    let wide = SheetRange {
        sheet: SheetId(1),
        range: GridRange::spanning((0, 0), (1, 1024)),
    };
    for (id, header) in [(1, true), (2, false)] {
        assert!(matches!(
            make_table(&mut rig, id, wide, header),
            Reply::Failed {
                code: WebErrorCode::Limit,
                ..
            }
        ));
    }
    let label = "a".repeat(255);
    let duplicate = format!("{label}\t{}", label.to_uppercase());
    assert!(matches!(
        grid_edit(&mut rig, 3, paste(&duplicate)),
        Reply::Applied { .. }
    ));
    assert!(matches!(
        make_table(&mut rig, 4, source("A1", "B2"), true),
        Reply::Failed {
            code: WebErrorCode::TableHeader,
            ..
        }
    ));
    assert!(matches!(
        grid_edit(&mut rig, 5, GridEdit::Undo),
        Reply::Applied { .. }
    ));
    for (id, row, raw) in [(6, 0, label.as_str()), (7, 1, "=1+2")] {
        let edit = GridEdit::SetInput {
            at: CellRef::new(1, row, 0),
            raw: raw.into(),
            date: CivilDate::new(2026, 6, 15).unwrap(),
        };
        assert!(matches!(
            grid_edit(&mut rig, id, edit),
            Reply::Applied { .. }
        ));
    }
    assert!(matches!(
        make_table(&mut rig, 8, source("A2", "B3"), true),
        Reply::Failed {
            code: WebErrorCode::TableHeader,
            ..
        }
    ));
    assert!(matches!(
        make_table(&mut rig, 9, source("A1", "B2"), true),
        Reply::Applied { .. }
    ));
    let mut reopened = open_xlsx(&saved_xlsx(&mut rig));
    assert_eq!(sync(&mut reopened, a1("A1"), a1("A1")).active_raw, label);
    assert_eq!(
        sync(&mut reopened, a1("B1"), a1("B1")).active_raw,
        "Column1"
    );
    assert_eq!(sync(&mut reopened, a1("A2"), a1("A2")).active_raw, "=1+2");
}

#[test]
fn table_and_filter_headers_cannot_be_moved_or_overwritten() {
    for table in [false, true] {
        let mut edit = jadawel_core::edit::EditSession::new_blank(false);
        for (row, col, text) in [(0, 0, "Item"), (1, 0, "x"), (2, 0, "y"), (0, 3, "50")] {
            edit.set_cell_input(0, row, col, text).unwrap();
        }
        if table {
            edit.create_table(0, 0, 0, 2, 1, Default::default())
                .unwrap();
        } else {
            edit.filter_values(0, span("A1:A3"), 0, ["x".into()].into())
                .unwrap();
        }
        let mut rig = open_xlsx(&write_xlsx(edit.workbook()).unwrap());
        let before = sync(&mut rig, a1("A1"), a1("A1"));
        let overlapping = GridEdit::CreateTable {
            source: source("A1", "B3"),
            header_row: false,
            before: before.fingerprint,
            date: CivilDate::new(2026, 6, 15).unwrap(),
        };
        assert!(matches!(
            grid_edit(&mut rig, 3, overlapping),
            Reply::Failed {
                code: WebErrorCode::Unsupported,
                ..
            }
        ));
        assert_eq!(sync(&mut rig, a1("A1"), a1("A1")), before);
        if !table {
            // The filter is in column A, but it hides the entire third row.
            assert!(matches!(
                make_table(&mut rig, 4, source("D1", "D3"), false),
                Reply::Failed {
                    code: WebErrorCode::TableHidden,
                    ..
                }
            ));
            assert_eq!(sync(&mut rig, a1("A1"), a1("A1")), before);
        }
        for (id, from, to, text) in [(1, "A1", "D1", "Item"), (2, "D1", "A1", "50")] {
            assert!(matches!(
                cut_one(&mut rig, id, from, to, text),
                Reply::Failed {
                    code: WebErrorCode::MoveHeader,
                    ..
                }
            ));
            assert_eq!(rig.rev, 0);
            assert_eq!(sync(&mut rig, a1("A1"), a1("A1")), before);
        }
    }
}

fn manual_spill_workbook() -> Workbook {
    use jadawel_core::{calculation::Mode, edit::EditSession};

    // Let the engine generate the dynamic array, then save its cached results
    // in manual mode. The stale total makes an actual F9 observable.
    let mut edit = EditSession::new_blank(false);
    edit.set_cell_input(0, 0, 0, "50").unwrap();
    edit.set_cell_input(0, 0, 2, "=SEQUENCE(3)").unwrap();
    let mut book = edit.workbook().clone();
    book.calculation.mode = Mode::Manual;
    book.sheets[0].set_cell(
        0,
        3,
        Cell {
            formula: Some("SUM(C1:C3)".into()),
            value: CellValue::Number(99.0),
            ..Default::default()
        },
    );
    book
}

fn open_manual_spill() -> Rig {
    use jadawel_core::{calculation::Mode, parser::parse_bytes};
    use maktab_protocol::web::sheet::CellValueState;

    let bytes = write_xlsx(&manual_spill_workbook()).unwrap();
    // The wire view shows values but cannot distinguish spill followers from
    // ordinary numbers. Check the metadata of the exact file the worker opens.
    let saved = parse_bytes(&bytes, Some("manual.xlsx"), &SecurityLimits::default()).unwrap();
    assert_eq!(saved.calculation.mode, Mode::Manual);
    let anchor = saved.sheets[0].get_cell(0, 2).unwrap();
    assert!(anchor.spill.is_some());
    assert_eq!(anchor.array_range, Some(span("C1:C3")));

    let mut rig = open_xlsx(&bytes);
    let anchor = sync(&mut rig, a1("C1"), a1("C1"));
    assert_eq!(anchor.active_raw, "=SEQUENCE(3)");
    assert_eq!(anchor.active_state, CellValueState::Cached);
    assert!(anchor.recalc.cache_only);
    assert!(!anchor.can_undo && !anchor.can_redo);
    assert_eq!(
        clipboard(&mut rig, source("C1", "C3"), false),
        Reply::Sheet(SheetReply::Clipboard("1\n2\n3".into()))
    );
    assert_eq!(sync(&mut rig, a1("D1"), a1("D1")).active_display, "99");
    rig
}

fn cut_one(rig: &mut Rig, id: u8, from: &str, to: &str, expected: &str) -> Reply {
    cut_range(rig, id, from, from, to, expected)
}

fn cut_range(rig: &mut Rig, id: u8, first: &str, last: &str, to: &str, expected: &str) -> Reply {
    let area = source(first, last);
    let before = sync(rig, a1(first), a1(last)).fingerprint;
    assert_eq!(
        clipboard(rig, area, true),
        Reply::Sheet(SheetReply::Clipboard(expected.into()))
    );
    let (row, col) = a1(to);
    assert_eq!(sync(rig, a1(to), a1(to)).fingerprint, before);
    grid_edit(
        rig,
        id,
        GridEdit::MoveRange {
            source: area,
            at: CellRef::new(1, row, col),
            before,
            date: CivilDate::new(2026, 6, 15).unwrap(),
        },
    )
}

fn recalculate_spill(rig: &mut Rig, id: u8, column: &str) {
    let date = CivilDate::new(2026, 6, 15).unwrap();
    assert!(matches!(
        grid_edit(rig, id, GridEdit::Recalculate { date }),
        Reply::Applied { .. }
    ));
    let report = sync(rig, a1("D1"), a1("D1")).recalc;
    assert!(!report.cache_only && !report.incomplete);
    assert_spill(rig, column, "6");
}

fn assert_spill(rig: &mut Rig, column: &str, total: &str) {
    let first = format!("{column}1");
    let last = format!("{column}3");
    assert_eq!(sync(rig, a1(&first), a1(&first)).active_raw, "=SEQUENCE(3)");
    assert_eq!(
        clipboard(rig, source(&first, &last), false),
        Reply::Sheet(SheetReply::Clipboard("1\n2\n3".into()))
    );
    let sum = sync(rig, a1("D1"), a1("D1"));
    assert_eq!(sum.active_raw, format!("=SUM({first}:{last})"));
    assert_eq!(sum.active_display, total);
}

fn assert_partial_spill_cut_refused(from: &str, to: &str, expected: &str, refusal: WebErrorCode) {
    let mut rig = open_manual_spill();
    let before = sync(&mut rig, a1("C1"), a1("C1"));
    let reply = cut_one(&mut rig, 1, from, to, expected);
    assert!(
        matches!(reply, Reply::Failed { code, .. } if code == refusal),
        "{reply:?}"
    );
    assert_eq!(rig.rev, 0);
    // Includes the fingerprint, both history flags, cached results and formula.
    assert_eq!(sync(&mut rig, a1("C1"), a1("C1")), before);
    let unchanged = |rig: &mut Rig| {
        assert_eq!(sync(rig, a1("A1"), a1("A1")).active_raw, "50");
        assert_eq!(sync(rig, a1("B2"), a1("B2")).active_raw, "");
    };
    unchanged(&mut rig);
    recalculate_spill(&mut rig, 2, "C");
    assert_eq!(rig.rev, 1);
    unchanged(&mut rig);

    // Undo F9 and try the cut again with an actual redo entry to preserve.
    assert!(matches!(
        grid_edit(&mut rig, 3, GridEdit::Undo),
        Reply::Applied { .. }
    ));
    let cached = sync(&mut rig, a1("D1"), a1("D1"));
    assert_eq!(cached.active_display, "99");
    assert!(!cached.can_undo && cached.can_redo);
    assert_eq!(cut_one(&mut rig, 4, from, to, expected), reply);
    assert_eq!(sync(&mut rig, a1("D1"), a1("D1")), cached);
    assert!(matches!(
        grid_edit(&mut rig, 5, GridEdit::Redo { date: None }),
        Reply::Applied { next: 3, .. }
    ));
    assert_eq!(sync(&mut rig, a1("D1"), a1("D1")).active_display, "6");
    unchanged(&mut rig);
}

#[test]
fn a_cut_cannot_replace_a_cached_result_that_f9_would_reclaim() {
    assert_partial_spill_cut_refused("A1", "C2", "50", WebErrorCode::InputSpill);
}

#[test]
fn cutting_only_the_formula_cannot_strand_its_cached_results() {
    assert_partial_spill_cut_refused("C1", "B2", "1", WebErrorCode::MoveResults);
}

#[test]
fn a_whole_manual_spill_moves_with_its_results_and_references_in_one_step() {
    let mut rig = open_manual_spill();
    let empty = |rig: &mut Rig, col| {
        for row in 0..3 {
            assert_eq!(sync(rig, (row, col), (row, col)).active_raw, "");
        }
    };
    assert!(matches!(
        cut_range(&mut rig, 1, "C1", "C3", "E1", "1\n2\n3"),
        Reply::Applied { next: 1, .. }
    ));
    assert_spill(&mut rig, "E", "99");
    empty(&mut rig, 2);
    let moved = sync(&mut rig, a1("E1"), a1("E1"));
    assert!(moved.can_undo && !moved.can_redo);
    assert!(matches!(
        grid_edit(&mut rig, 2, GridEdit::Undo),
        Reply::Applied { next: 2, .. }
    ));
    assert_spill(&mut rig, "C", "99");
    empty(&mut rig, 4);
    let restored = sync(&mut rig, a1("C1"), a1("C1"));
    assert!(!restored.can_undo && restored.can_redo);
    assert!(matches!(
        grid_edit(&mut rig, 3, GridEdit::Redo { date: None }),
        Reply::Applied { next: 3, .. }
    ));
    assert_eq!(sync(&mut rig, a1("E1"), a1("E1")), moved);
    assert_spill(&mut rig, "E", "99");
    empty(&mut rig, 2);
    recalculate_spill(&mut rig, 4, "E");
    empty(&mut rig, 2);
}

#[test]
fn automatic_spill_results_are_protected_only_when_they_must_stay_in_place() {
    let mut book = manual_spill_workbook();
    book.calculation.mode = jadawel_core::calculation::Mode::Automatic;
    // A sparse file can claim more results than it stores. B1 claims 100
    // cells before C1 claims three. The same six stored cells fit both limits.
    let mut earlier = book.sheets[0].get_cell(0, 2).unwrap().clone();
    earlier.array_range = Some(span("B1:B100"));
    book.sheets[0].set_cell(0, 1, earlier);
    let bytes = write_xlsx(&book).unwrap();
    let open = |max_materialized_cells| {
        let mut session = JadawelSession::new();
        session.set_security_limits(SecurityLimits {
            max_materialized_cells,
            ..SecurityLimits::default()
        });
        open_xlsx_with(session, &bytes)
    };
    let mut limited = open(102);
    assert_spill(&mut limited, "C", "99");
    let before = sync(&mut limited, a1("A1"), a1("A1"));
    assert!(matches!(
        cut_one(&mut limited, 1, "A1", "C2", "50"),
        Reply::Failed {
            code: WebErrorCode::InputSpill,
            ..
        }
    ));
    assert!(matches!(
        cut_one(&mut limited, 2, "C1", "E1", "1"),
        Reply::Failed {
            code: WebErrorCode::MoveResults,
            ..
        }
    ));
    assert_eq!(limited.rev, 0);
    assert_eq!(sync(&mut limited, a1("A1"), a1("A1")), before);
    assert_spill(&mut limited, "C", "99");

    // With room to retract C1:C3, automatic recalculation can safely leave
    // the moved value at C2 and report the blocked formula at C1.
    let mut roomy = open(103);
    assert!(matches!(
        cut_one(&mut roomy, 1, "A1", "C2", "50"),
        Reply::Applied { next: 1, .. }
    ));
    assert_eq!(sync(&mut roomy, a1("A1"), a1("A1")).active_raw, "");
    assert_eq!(
        sync(&mut roomy, a1("C1"), a1("C1")).active_display,
        "#SPILL!"
    );
    assert_eq!(sync(&mut roomy, a1("C2"), a1("C2")).active_raw, "50");
    assert_eq!(sync(&mut roomy, a1("C3"), a1("C3")).active_raw, "");
}

#[test]
fn editing_a_formula_cannot_clear_results_that_may_belong_to_a_merged_cell() {
    let mut book = manual_spill_workbook();
    book.sheets[0].merged_cells.push(span("C2:D2"));
    let mut rig = open_xlsx(&write_xlsx(&book).unwrap());
    let before = sync(&mut rig, a1("C1"), a1("C1"));
    assert!(before.has_merges);
    assert_eq!(before.active_raw, "=SEQUENCE(3)");
    // A batch that touches only part of the spill is refused before any input.
    assert!(matches!(
        grid_edit(&mut rig, 1, paste("new\tvalues\t42")),
        Reply::Failed {
            code: WebErrorCode::InputSpill,
            ..
        }
    ));
    assert_eq!(sync(&mut rig, a1("C1"), a1("C1")), before);
    // Replacing the formula itself would normally clear its results, but C2
    // also belongs to a merge so the engine cannot identify them safely.
    let replace = GridEdit::SetInput {
        at: CellRef::new(1, 0, 2),
        raw: "42".into(),
        date: CivilDate::new(2026, 6, 15).unwrap(),
    };
    assert!(matches!(
        grid_edit(&mut rig, 2, replace),
        Reply::Failed {
            code: WebErrorCode::ResultsUnclear,
            ..
        }
    ));
    assert_eq!(rig.rev, 0);
    assert_eq!(sync(&mut rig, a1("C1"), a1("C1")), before);
    assert_eq!(sync(&mut rig, a1("A1"), a1("A1")).active_raw, "50");
}

#[test]
fn a_cut_beside_the_same_manual_spill_survives_recalculation() {
    let mut rig = open_manual_spill();
    assert!(matches!(
        cut_one(&mut rig, 1, "A1", "B2", "50"),
        Reply::Applied { next: 1, .. }
    ));
    let moved = sync(&mut rig, a1("B2"), a1("B2"));
    assert_eq!(moved.active_raw, "50");
    assert!(moved.can_undo && !moved.can_redo);
    assert_eq!(sync(&mut rig, a1("A1"), a1("A1")).active_raw, "");
    assert_eq!(sync(&mut rig, a1("D1"), a1("D1")).active_display, "99");
    recalculate_spill(&mut rig, 2, "C");
    assert_eq!(sync(&mut rig, a1("A1"), a1("A1")).active_raw, "");
    assert_eq!(sync(&mut rig, a1("B2"), a1("B2")).active_raw, "50");
}

#[test]
fn a_cut_moves_the_original_formula_and_its_references_in_one_step() {
    let mut rig = open_sheet(sheet_with(&["A3"], &[]));
    let date = CivilDate::new(2026, 6, 15).unwrap();
    for (col, raw) in [(0, "=1+2"), (2, "=A1*2")] {
        let edit = GridEdit::SetInput {
            at: CellRef::new(1, 0, col),
            raw: raw.into(),
            date,
        };
        assert!(matches!(
            grid_edit(&mut rig, col as u8 + 1, edit),
            Reply::Applied { .. }
        ));
    }
    let area = source("A1", "A1");
    let read = |rig: &mut Rig, addr| sync(rig, a1(addr), a1(addr));
    let original = read(&mut rig, "A1");
    assert_eq!(
        clipboard(&mut rig, area, true),
        Reply::Sheet(SheetReply::Clipboard("3".into()))
    );
    let moving = |before| GridEdit::MoveRange {
        source: area,
        at: CellRef::new(1, 2, 0),
        before,
        date,
    };
    assert!(matches!(
        grid_edit(&mut rig, 4, moving([0; 32])),
        Reply::Failed {
            code: WebErrorCode::Conflict,
            ..
        }
    ));
    assert_eq!(read(&mut rig, "A1"), original);
    let edit = moving(original.fingerprint);
    let applied = grid_edit(&mut rig, 5, edit.clone());
    assert!(matches!(applied, Reply::Applied { next: 3, .. }));
    assert_eq!(grid_edit(&mut rig, 5, edit), applied);
    assert_eq!(read(&mut rig, "A1").active_raw, "");
    assert_eq!(read(&mut rig, "A3").active_raw, "=1+2");
    assert_eq!(read(&mut rig, "C1").active_display, "6");
    assert!(read(&mut rig, "C1").active_raw.contains("A3"));
    assert!(matches!(
        grid_edit(&mut rig, 6, GridEdit::Undo),
        Reply::Applied { .. }
    ));
    assert_eq!(read(&mut rig, "A1").fingerprint, original.fingerprint);
    assert_eq!(read(&mut rig, "A3").active_display, "1");
    assert!(matches!(
        grid_edit(&mut rig, 7, GridEdit::Redo { date: None }),
        Reply::Applied { .. }
    ));
    assert!(read(&mut rig, "A3").active_is_formula);
    assert_eq!(read(&mut rig, "A1").active_raw, "");
}

#[test]
fn paste_is_one_revision_and_one_history_step_with_literal_formulas() {
    let mut sheet = sheet_with(&["A1:B2"], &[]);
    sheet.right_to_left = true;
    sheet.set_cell(
        0,
        2,
        Cell {
            formula: Some("A1+A2".into()),
            value: CellValue::Number(2.0),
            ..Default::default()
        },
    );
    let mut rig = open_sheet(sheet);
    let edit = paste("10\t\"=1+1\"\r\n20\t\r\n");
    let first = grid_edit(&mut rig, 1, edit.clone());
    assert!(matches!(first, Reply::Applied { next: 1, .. }));
    assert_eq!(grid_edit(&mut rig, 1, edit), first, "retry is idempotent");
    let read = |rig: &mut Rig, addr| sync(rig, a1(addr), a1(addr));
    assert_eq!(read(&mut rig, "C1").active_display, "30");
    let literal = read(&mut rig, "B1");
    assert!(!literal.active_is_formula);
    assert_eq!(literal.active_raw, "'=1+1");
    assert_eq!(read(&mut rig, "B2").active_display, "");

    assert!(matches!(
        grid_edit(&mut rig, 2, GridEdit::Undo),
        Reply::Applied { next: 2, .. }
    ));
    for addr in ["A1", "A2", "B1", "B2"] {
        let cell = read(&mut rig, addr);
        assert_eq!(cell.active_display, "1");
        assert!(!cell.can_undo && cell.can_redo);
    }
    assert!(matches!(
        grid_edit(&mut rig, 3, GridEdit::Redo { date: None }),
        Reply::Applied { next: 3, .. }
    ));
    assert_eq!(read(&mut rig, "A1").active_display, "10");
    assert_eq!(read(&mut rig, "A2").active_display, "20");
    assert_eq!(read(&mut rig, "B1").fingerprint, literal.fingerprint);
    assert!(!read(&mut rig, "B2").can_redo);
}

#[test]
fn paste_matches_typed_values_and_formats_including_ragged_rows() {
    let original = sheet_with(&["A1:D2"], &[]);
    let mut typed = open_sheet(original.clone());
    let mut pasted = open_sheet(original);
    let date = CivilDate::new(2026, 6, 15).unwrap();
    let inputs = [
        (0, 0, "007"),
        (0, 1, "12.5%"),
        (0, 2, "2026-06-15"),
        (0, 3, "'001"),
        (1, 0, "'=2+3"),
        (1, 1, "a\r\nb"),
        (1, 2, ""),
    ];
    for (i, (row, col, raw)) in inputs.into_iter().enumerate() {
        let edit = GridEdit::SetInput {
            at: CellRef::new(1, row, col),
            raw: raw.into(),
            date,
        };
        assert!(matches!(
            grid_edit(&mut typed, i as u8 + 1, edit),
            Reply::Applied { .. }
        ));
    }
    let edit = paste("007\t12.5%\t2026-06-15\t'001\n=2+3\t\"a\r\nb\"\t");
    assert!(matches!(
        grid_edit(&mut pasted, 1, edit),
        Reply::Applied { .. }
    ));
    for addr in ["A1", "B1", "C1", "D1", "A2", "B2", "C2", "D2"] {
        let compare = |rig: &mut Rig| {
            let cell = sync(rig, a1(addr), a1(addr));
            (
                cell.active_raw,
                cell.active_display,
                cell.active_is_formula,
                cell.fingerprint,
            )
        };
        assert_eq!(compare(&mut pasted), compare(&mut typed), "{addr}");
    }
}

#[test]
fn late_paste_failure_restores_cells_recalc_and_both_history_stacks() {
    let mut rig = open_sheet(sheet_with(&["A1:B1"], &[]));
    for (id, edit) in [(1, paste("2\t3")), (2, paste("4\t5")), (3, GridEdit::Undo)] {
        assert!(matches!(
            grid_edit(&mut rig, id, edit),
            Reply::Applied { .. }
        ));
    }
    let before = sync(&mut rig, a1("A1"), a1("A1"));
    assert!(before.can_undo && before.can_redo);
    // Within the wire limit, but the second entry exceeds Excel's UTF-16 limit.
    let bad = paste(&format!("1234567890123\t{}", "x".repeat(32_768)));
    assert!(matches!(
        grid_edit(&mut rig, 4, bad),
        Reply::Failed {
            code: WebErrorCode::Limit,
            ..
        }
    ));
    assert_eq!(rig.rev, 3);
    assert_eq!(sync(&mut rig, a1("A1"), a1("A1")), before);
    assert!(matches!(
        grid_edit(&mut rig, 5, GridEdit::Redo { date: None }),
        Reply::Applied { .. }
    ));
    assert_eq!(sync(&mut rig, a1("A1"), a1("A1")).active_display, "4");
    assert_eq!(sync(&mut rig, a1("B1"), a1("B1")).active_display, "5");
}

#[test]
fn paste_refuses_invented_table_headers_and_preserves_prior_history() {
    let mut book = jadawel_core::edit::EditSession::new_blank(false);
    book.set_cell_input(0, 0, 1, "a").unwrap();
    book.set_cell_input(0, 0, 2, "b").unwrap();
    book.create_table(0, 0, 1, 1, 2, Default::default())
        .unwrap();
    let mut rig = open_sheet(book.workbook().sheets[0].clone());
    for (id, edit) in [
        (1, paste("prior")),
        (2, paste("later")),
        (3, GridEdit::Undo),
    ] {
        assert!(matches!(
            grid_edit(&mut rig, id, edit),
            Reply::Applied { .. }
        ));
    }
    let before = sync(&mut rig, a1("A1"), a1("C1"));
    assert!(before.can_undo && before.can_redo);
    for (id, text) in [(4, "prefix\tb"), (5, "prefix\tx\tx"), (6, "prefix\tx\t")] {
        assert!(matches!(
            grid_edit(&mut rig, id, paste(text)),
            Reply::Failed {
                code: WebErrorCode::Unsupported,
                ..
            }
        ));
        assert_eq!(sync(&mut rig, a1("A1"), a1("C1")), before);
        assert_eq!(rig.rev, 3);
    }
    assert!(matches!(
        grid_edit(&mut rig, 7, GridEdit::Redo { date: None }),
        Reply::Applied { .. }
    ));
    assert_eq!(sync(&mut rig, a1("A1"), a1("A1")).active_raw, "later");
    assert!(matches!(
        grid_edit(&mut rig, 8, paste("ok\tb\ta")),
        Reply::Applied { .. }
    ));
    let check = |rig: &mut Rig, names: [&str; 3]| {
        for (addr, name) in ["A1", "B1", "C1"].into_iter().zip(names) {
            assert_eq!(sync(rig, a1(addr), a1(addr)).active_raw, name);
        }
    };
    check(&mut rig, ["ok", "b", "a"]);
    assert!(matches!(
        grid_edit(&mut rig, 9, GridEdit::Undo),
        Reply::Applied { .. }
    ));
    check(&mut rig, ["later", "a", "b"]);
    assert!(matches!(
        grid_edit(&mut rig, 10, GridEdit::Redo { date: None }),
        Reply::Applied { .. }
    ));
    check(&mut rig, ["ok", "b", "a"]);
}

#[test]
fn paste_keeps_physical_rows_even_when_the_filter_hides_one() {
    let mut book = jadawel_core::edit::EditSession::new_blank(false);
    for (row, value) in ["key", "show", "hide", "show"].into_iter().enumerate() {
        book.set_cell_input(0, row as u32, 0, value).unwrap();
    }
    book.filter_values(0, span("A1:B4"), 0, ["show".to_owned()].into())
        .unwrap();
    let sheet = &book.workbook().sheets[0];
    assert!(sheet.filtered_out(2));
    let mut rig = open_sheet(sheet.clone());
    let edit = GridEdit::Paste {
        at: CellRef::new(1, 1, 1),
        text: "before\ninside\nafter".into(),
        date: CivilDate::new(2026, 6, 15).unwrap(),
    };
    assert!(matches!(
        grid_edit(&mut rig, 1, edit),
        Reply::Applied { next: 1, .. }
    ));
    for (row, expected) in [(1, "before"), (2, "inside"), (3, "after"), (4, "")] {
        let at = CellRef::new(1, row, 1);
        let Reply::Sheet(SheetReply::Cell(cell)) = rig
            .send(Request::Sheet(SheetRequest::CellDetail { at }), None)
            .0
        else {
            panic!("missing cell")
        };
        assert_eq!(cell.raw, expected);
    }
}

#[test]
fn paste_reserves_redo_against_the_existing_history() {
    // Three typed edits each keep a little over 5 MiB of this sheet. Adding
    // six new cells costs little to undo, but their text needs 192 KiB to redo.
    let line = "x".repeat(32_767) + "\n";
    let csv = line.repeat(169);
    let mut rig = Rig::new(JadawelSession::new());
    let open = Request::Open {
        format: LocalFormat::Csv,
        len: csv.len() as u32,
    };
    assert!(matches!(
        rig.send(open, Some(csv.as_bytes())).0,
        Reply::Opened(_)
    ));
    let date = CivilDate::new(2026, 6, 15).unwrap();
    let apply = |rig: &mut Rig, id, edit| {
        let Reply::Applied { patch, .. } = grid_edit(rig, id, edit) else {
            panic!("edit {id} was refused")
        };
        patch.fingerprint
    };
    let mut prior = Vec::new();
    for id in 1..=3 {
        prior.push(apply(
            &mut rig,
            id,
            GridEdit::SetInput {
                at: CellRef::new(1, 0, 5),
                raw: id.to_string(),
                date,
            },
        ));
    }
    let pasted = apply(
        &mut rig,
        4,
        GridEdit::Paste {
            at: CellRef::new(1, 0, 1),
            text: line.repeat(6),
            date,
        },
    );
    assert_ne!(prior[2], pasted);
    assert_eq!(apply(&mut rig, 5, GridEdit::Undo), prior[2]);
    // A refused paste must leave that redo intact.
    assert!(matches!(
        grid_edit(
            &mut rig,
            6,
            paste(&format!("first\t{}", "x".repeat(32_768)))
        ),
        Reply::Failed {
            code: WebErrorCode::Limit,
            ..
        }
    ));
    assert_eq!(apply(&mut rig, 7, GridEdit::Redo { date: None }), pasted);
    assert_eq!(apply(&mut rig, 8, GridEdit::Undo), prior[2]);
    assert_eq!(apply(&mut rig, 9, GridEdit::Undo), prior[1]);
    assert_eq!(apply(&mut rig, 10, GridEdit::Undo), prior[0]);
}

#[test]
fn paste_cannot_overwrite_a_merged_follower_or_a_protected_sheet() {
    for protected in [false, true] {
        let mut sheet = sheet_with(&["A1"], &["B1:C1"]);
        sheet.protected = protected;
        let mut rig = open_sheet(sheet);
        let before = sync(&mut rig, a1("A1"), a1("A1"));
        let expected = if protected {
            WebErrorCode::Permission
        } else {
            WebErrorCode::MergeSize
        };
        assert!(
            matches!(grid_edit(&mut rig, 1, paste("2\t3\t4")), Reply::Failed { code, .. } if code == expected)
        );
        assert_eq!(rig.rev, 0);
        assert_eq!(sync(&mut rig, a1("A1"), a1("A1")), before);
        if !protected {
            // C1 is not a destination of the shorter first row.
            assert!(matches!(
                grid_edit(&mut rig, 2, paste("2\t3\n4\t5\t6")),
                Reply::Applied { .. }
            ));
            assert_eq!(sync(&mut rig, a1("C2"), a1("C2")).active_display, "6");
        }
    }
}

fn fill_down(rig: &mut Rig, id: u8, range: &str) -> Reply {
    let range = span(range);
    let edit = GridEdit::FillRange {
        sheet: SheetId(1),
        start_row: RowId(range.start_row),
        start_col: ColId(range.start_col),
        end_row: RowId(range.end_row),
        end_col: ColId(range.end_col),
        direction: GridFillDirection::Down,
        date: CivilDate::new(2026, 6, 15).unwrap(),
    };
    rig.send(
        Request::Apply(Op {
            id: [id; 16],
            command: Command::Grid(edit),
        }),
        None,
    )
    .0
}

#[test]
fn selecting_and_filling_take_in_whole_merges() {
    let mut rig = open_sheet(sheet_with(&["A1"], &["A1:B1", "A2:B2"]));
    let patch = sync(&mut rig, a1("A1"), a1("A2"));
    assert!(patch.has_merges);
    assert_eq!(
        patch.selection,
        GridRange::spanning(a1("A1"), a1("B2")),
        "the reported selection covers both merged rows"
    );
    assert!(matches!(
        fill_down(&mut rig, 1, "A1:B2"),
        Reply::Applied { .. }
    ));
    let patch = sync(&mut rig, a1("A2"), a1("A2"));
    assert_eq!(patch.active_display, "1");
    assert_eq!(
        patch.active_merge.map(|m| (m.row_span, m.col_span)),
        Some((1, 2))
    );
    assert_eq!(patch.selection, GridRange::spanning(a1("A2"), a1("B2")));
}

#[test]
fn uneven_merges_are_refused_with_their_own_code() {
    let mut rig = open_sheet(sheet_with(&["A1"], &["A1:A2", "A3:A5"]));
    assert_eq!(
        fill_down(&mut rig, 1, "A1:A5"),
        Reply::Failed {
            code: WebErrorCode::MergeSize,
            retryable: false,
        }
    );
    // One merged cell has nothing to fill, and that is not an error.
    assert!(matches!(
        fill_down(&mut rig, 2, "A3:A5"),
        Reply::Applied { .. }
    ));
    assert!(!sync(&mut rig, a1("A3"), a1("A3")).can_undo);
}

#[test]
fn paint_uses_wire_scale_dpr_and_caches_fingerprint_by_revision() {
    let mut rig = open_sheet(sheet_with(&["A1", "B2"], &[]));
    let p1 = sync(&mut rig, a1("A1"), a1("A1"));
    let p2 = sync(&mut rig, a1("B2"), a1("B2"));
    assert_eq!(
        p1.fingerprint, p2.fingerprint,
        "cached fingerprint must stay identical across read-only viewport syncs"
    );

    // Painting with a resized backing store and explicit 1x wire scale must succeed and
    // return exact surface dimensions without deriving a bogus DPR from the old CSS width.
    let (reply, payload) = rig.send(
        Request::Paint(Viewport {
            x: 0,
            y: 0,
            w: 1200,
            h: 600,
            scale: Viewport::UNIT_SCALE,
            font_epoch: 0,
        }),
        None,
    );
    let lease0 = match reply {
        Reply::Frame(frame) if frame.w == 1200 && frame.h == 600 => frame.lease,
        other => panic!("unexpected paint reply: {other:?}"),
    };
    assert!(matches!(
        payload,
        Payload::Bytes(b) if b.len() == 1200 * 600 * 4
    ));
    rig.release(lease0);

    // An edit invalidates the cached fingerprint so the next viewport sync reflects the mutation.
    let date = CivilDate::new(2026, 6, 15).unwrap();
    assert!(matches!(
        rig.send(
            Request::Apply(Op {
                id: [99; 16],
                command: Command::Grid(GridEdit::SetInput {
                    at: CellRef::new(1, 0, 0),
                    raw: "changed".into(),
                    date,
                }),
            }),
            None,
        )
        .0,
        Reply::Applied { .. }
    ));
    let p3 = sync(&mut rig, a1("A1"), a1("A1"));
    assert_ne!(p3.fingerprint, p1.fingerprint);

    // P2-6: High-DPI (clamped DPR 3.0 from DPR 4.0) and surface-capped uniform DPR
    // must keep painted logical dimensions aligned with CSS hit-testing.
    let (reply_hi, payload_hi) = rig.send(
        Request::Paint(Viewport {
            x: 0,
            y: 0,
            w: 1800,
            h: 1200,
            scale: 3 * Viewport::UNIT_SCALE,
            font_epoch: 0,
        }),
        None,
    );
    let lease_hi = match reply_hi {
        Reply::Frame(f) if f.w == 1800 && f.h == 1200 => f.lease,
        other => panic!("unexpected hi-dpi paint reply: {other:?}"),
    };
    assert!(matches!(payload_hi, Payload::Bytes(b) if b.len() == 1800 * 1200 * 4));
    rig.release(lease_hi);

    // Surface-capped uniform DPR (e.g., 800x600 at DPR 4 -> 2364x1773 at ~2.956x).
    let capped_scale = (2.955_8_f64 * f64::from(Viewport::UNIT_SCALE)).round() as u32;
    let (reply_cap, payload_cap) = rig.send(
        Request::Paint(Viewport {
            x: 0,
            y: 0,
            w: 2364,
            h: 1773,
            scale: capped_scale,
            font_epoch: 0,
        }),
        None,
    );
    assert!(matches!(reply_cap, Reply::Frame(f) if f.w == 2364 && f.h == 1773));
    assert!(matches!(payload_cap, Payload::Bytes(b) if b.len() == 2364 * 1773 * 4));

    let vp_css = GridViewport {
        sheet: SheetId(1),
        scroll_x: 0,
        scroll_y: 0,
        width_px: 800,
        height_px: 600,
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
    let (hit_reply, _) = rig.send(
        Request::Sheet(SheetRequest::HitTest {
            viewport: vp_css,
            x_px: 120,
            y_px: 40,
        }),
        None,
    );
    assert!(
        matches!(
            hit_reply,
            Reply::Sheet(SheetReply::Hit(ref hit)) if hit.hit == Some(CellRef::new(1, 0, 0))
        ),
        "hit test at CSS (120, 40) on 800x600 viewport must resolve A1: {hit_reply:?}"
    );
}

/// The engine paints the formatting rules of a sheet, and a save keeps them.
#[test]
fn formatting_rules_are_painted_and_kept() {
    use jadawel_core::model::Color;
    use jadawel_core::rules::{RuleSpec, RuleTest};
    use jadawel_core::EditSession;

    let color = Color::rgb(201, 33, 147);
    let mut book = EditSession::new_blank(false);
    for (row, number) in ["10", "80"].into_iter().enumerate() {
        book.set_cell_input(0, row as u32, 0, number).unwrap();
    }
    let bar = RuleSpec {
        test: RuleTest::bar(color),
        format: Default::default(),
        stop: false,
    };
    book.add_format_rule(0, &[span("A1:A2")], &bar).unwrap();
    let bytes = write_xlsx(book.workbook()).unwrap();

    let mut rig = Rig::new(JadawelSession::new());
    let open = |rig: &mut Rig, bytes: &[u8]| {
        let request = Request::Open {
            format: LocalFormat::Xlsx,
            len: bytes.len() as u32,
        };
        assert!(matches!(rig.send(request, Some(bytes)).0, Reply::Opened(_)));
    };
    let painted = |rig: &mut Rig| {
        sync(rig, a1("D9"), a1("D9"));
        let request = Request::Paint(Viewport {
            x: 0,
            y: 0,
            w: 800,
            h: 480,
            scale: Viewport::UNIT_SCALE,
            font_epoch: 0,
        });
        let (Reply::Frame(frame), Payload::Bytes(pixels)) = rig.send(request, None) else {
            panic!("no frame");
        };
        rig.release(frame.lease);
        pixels
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[..3] == [color.r, color.g, color.b])
            .count()
    };
    open(&mut rig, &bytes);
    let before = painted(&mut rig);
    assert!(before > 100, "the bars are not painted: {before} pixels");

    // The bars follow the numbers, and are still there in the file that is saved.
    let edit = Request::Apply(Op {
        id: [7; 16],
        command: Command::Grid(GridEdit::SetInput {
            at: CellRef::new(1, 0, 0),
            raw: "80".into(),
            date: CivilDate::new(2026, 6, 15).unwrap(),
        }),
    });
    assert!(matches!(rig.send(edit, None).0, Reply::Applied { .. }));
    let after = painted(&mut rig);
    assert!(after > before, "{after} pixels after {before}");
    let (_, Payload::Bytes(saved)) = rig.send(Request::Export(LocalFormat::Xlsx), None) else {
        panic!("not saved");
    };
    let mut again = Rig::new(JadawelSession::new());
    open(&mut again, &saved);
    assert_eq!(painted(&mut again), after);
}

/// What the formula bar shows gives the same cell when it is typed again.
#[test]
fn the_formula_bar_text_can_be_typed_again() {
    let mut rig = open_sheet(sheet_with(&["A1"], &[]));
    let date = CivilDate::new(2026, 6, 15).unwrap();
    let cases = [
        "50%",
        "'50%",
        "'1,234",
        "'2026-06-15",
        "1:30",
        "plain",
        "'=A1",
    ];
    for (index, typed) in cases.into_iter().enumerate() {
        let at = CellRef::new(1, index as u32, 3);
        let mut seen = Vec::new();
        let mut raw = typed.to_owned();
        for round in 0..2u8 {
            let edit = Request::Apply(Op {
                id: [index as u8 * 2 + round + 1; 16],
                command: Command::Grid(GridEdit::SetInput { at, raw, date }),
            });
            assert!(matches!(rig.send(edit, None).0, Reply::Applied { .. }));
            let detail = Request::Sheet(SheetRequest::CellDetail { at });
            let Reply::Sheet(SheetReply::Cell(cell)) = rig.send(detail, None).0 else {
                panic!("no cell");
            };
            raw = cell.raw.clone();
            seen.push((cell.raw, cell.display));
        }
        assert_eq!(seen[0], seen[1], "{typed}");
        assert_eq!(
            seen[0].0.starts_with('\''),
            typed.starts_with('\''),
            "{typed}: {seen:?}"
        );
    }
}
