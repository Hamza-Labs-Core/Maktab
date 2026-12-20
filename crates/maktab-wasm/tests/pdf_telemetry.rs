//! Worker-realm Wathaeq PDF telemetry redaction and real elapsed-time bucket test.
//!
//! This is the only test in its binary so the scoped subscriber captures every callsite.
#![cfg(not(target_arch = "wasm32"))]

#[path = "support/pdf_fixtures.rs"]
mod pdf_fixtures;
mod support;

use maktab_protocol::web::frame::{
    release_tag, Command, Envelope, Op, PdfEdit, Reply, Request, Viewport, PROTOCOL_VERSION,
    WEB_RELEASE,
};
use maktab_protocol::web::pack::PackId;
use maktab_protocol::web::pdf::{
    PdfReply, PdfRequest, PdfSearchQuery, PdfTileRequest, RegionPx, TileKey,
};
use maktab_protocol::web::{LocalFormat, WebEngine};
use maktab_wasm::dispatch::{Dispatcher, Inbound};
use maktab_wasm::wathaeq::WathaeqSession;
use pdf_fixtures::{ascii_text_ops, build_flate_pdf, PageSpec};
use std::sync::atomic::{AtomicU64, Ordering};
use support::base_pack;

const DOC_SENTINEL: &str = "CONFIDENTIAL_CONTRACT_CLAUSE_991";
const LABEL_SENTINEL: &str = "SECRET_LABEL_XYZ";
const QUERY_SENTINEL: &str = "CONFIDENTIAL_CONTRACT";
const LINK_SENTINEL: &str = "https://private.example.org/secret-path-777";

static STEPPING_CLOCK: AtomicU64 = AtomicU64::new(0);

/// Deterministic test clock advancing 25 ms per read so `elapsed_bucket` proves real timing
/// (`lt_100ms`) rather than a hardcoded `duration_bucket(0)`.
fn stepping_clock() -> u64 {
    STEPPING_CLOCK.fetch_add(25, Ordering::Relaxed)
}

fn build_sentinel_pdf() -> Vec<u8> {
    build_flate_pdf(
        &[
            PageSpec {
                extra_dict: "/Annots [60 0 R]",
                extra_resources: "",
                content: ascii_text_ops(40.0, 700.0, 14.0, DOC_SENTINEL),
                inherit_media_box: false,
            },
            PageSpec {
                extra_dict: "",
                extra_resources: "",
                content: ascii_text_ops(40.0, 700.0, 12.0, "Page 2"),
                inherit_media_box: false,
            },
        ],
        "",
        &[(
            60,
            format!(
                "<< /Type /Annot /Subtype /Link /Rect [10 10 100 30] /A << /S /URI /URI ({LINK_SENTINEL}) >> >>"
            )
            .into_bytes(),
        )],
        &format!("/PageLabels << /Nums [0 << /S /D /P ({LABEL_SENTINEL}-) /St 1 >>] >>"),
        "",
    )
}

#[test]
fn pdf_worker_telemetry_emits_allowlisted_events_real_elapsed_buckets_and_suppresses_sentinels() {
    let dir = tempfile::tempdir().unwrap();
    let subscriber = maktab_telemetry::subscriber(maktab_telemetry::TelemetryConfig {
        log_dir: dir.path().into(),
    })
    .unwrap();

    STEPPING_CLOCK.store(0, Ordering::Relaxed);

    tracing::subscriber::with_default(subscriber, || {
        let mut dispatcher = Dispatcher::new(
            WebEngine::Wathaeq,
            release_tag(WEB_RELEASE),
            WathaeqSession::new(),
        );
        dispatcher.set_clock(stepping_clock);
        let session = *b"PDF-TELEMETRY-16";
        let mut seq = 0u32;
        let mut rev = 0u32;
        let mut send_opt = |body: Request, payload: Option<&[u8]>| -> Option<Reply> {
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
            let out = dispatcher.handle(&header, inbound)?;
            let env = Envelope::<Reply>::decode(&out.header).unwrap();
            if let Reply::Applied { next, .. } = &env.body {
                rev = *next;
            }
            Some(env.body)
        };

        assert!(matches!(
            send_opt(
                Request::Hello {
                    engine: WebEngine::Wathaeq,
                    release: release_tag(WEB_RELEASE),
                    bitmap: false,
                },
                None
            )
            .unwrap(),
            Reply::Ready(_)
        ));
        let pack = base_pack();
        assert_eq!(
            send_opt(Request::Install(pack.key), Some(&pack.compressed)).unwrap(),
            Reply::Installed(PackId::Base)
        );
        let pdf = build_sentinel_pdf();
        assert!(matches!(
            send_opt(
                Request::Open {
                    format: LocalFormat::Pdf,
                    len: pdf.len() as u32,
                },
                Some(&pdf)
            )
            .unwrap(),
            Reply::Opened(_)
        ));
        let inspect_reply = send_opt(Request::Pdf(PdfRequest::Inspect), None).unwrap();
        let Reply::Pdf(PdfReply::Document(summary)) = inspect_reply else {
            panic!("expected PDF summary");
        };
        assert!(matches!(
            send_opt(
                Request::Pdf(PdfRequest::Search(PdfSearchQuery {
                    query: QUERY_SENTINEL.into(),
                    max_matches: 10,
                    ignore_diacritics: true,
                })),
                None
            )
            .unwrap(),
            Reply::Pdf(PdfReply::SearchResults(_))
        ));
        let page0 = &summary.pages[0];
        let tile_reply = send_opt(
            Request::Pdf(PdfRequest::RenderTile(PdfTileRequest {
                key: TileKey {
                    slot: page0.slot,
                    rev: 0,
                    scale_q: Viewport::UNIT_SCALE,
                    rotation: 0,
                    crop: page0.crop,
                    x: 0,
                    y: 0,
                    options: 0,
                    font_epoch: 1,
                },
                region: RegionPx {
                    left: 0,
                    top: 0,
                    width: 256,
                    height: 256,
                    bleed: 1,
                },
                view_rotation: 0,
                canvas_x: 0,
                canvas_y: 0,
                thumbnail: false,
            })),
            None,
        )
        .unwrap();
        let Reply::Frame(frame) = tile_reply else {
            panic!("expected tile frame");
        };
        assert!(send_opt(Request::Release(frame.lease), None).is_none());

        assert!(matches!(
            send_opt(
                Request::Apply(Op {
                    id: [9; 16],
                    command: Command::Pdf(PdfEdit::Rotate(vec![page0.slot], 90)),
                }),
                None
            )
            .unwrap(),
            Reply::Applied { .. }
        ));
        assert!(matches!(
            send_opt(Request::Export(LocalFormat::Pdf), None).unwrap(),
            Reply::Bytes { .. }
        ));

        // Verify per-feature allowlist gating: PDF-only fields must be dropped on non-PDF events.
        tracing::info!(
            name: "shell.mount",
            tile_w = 512u64,
            cache_outcome = "hit",
            partial_reason = "recursion_limit",
            probe_field = DOC_SENTINEL,
            "non-pdf event"
        );
    });

    let entry = std::fs::read_dir(dir.path())
        .unwrap()
        .next()
        .unwrap()
        .unwrap();
    let output = std::fs::read_to_string(entry.path()).unwrap();

    for forbidden in [
        DOC_SENTINEL,
        LABEL_SENTINEL,
        QUERY_SENTINEL,
        LINK_SENTINEL,
        "PDF-TELEMETRY",
    ] {
        assert!(!output.contains(forbidden), "leaked sentinel: {forbidden}");
    }

    let events: Vec<serde_json::Value> = output
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let has = |name: &str| events.iter().any(|ev| ev["event"] == name);
    for required in [
        "pdf.open",
        "pdf.preflight",
        "pdf.tile",
        "pdf.organize",
        "pdf.save",
    ] {
        assert!(has(required), "missing required event {required}");
    }

    let tile_ev = events.iter().find(|ev| ev["event"] == "pdf.tile").unwrap();
    assert_eq!(tile_ev["tile_w"], 256);
    assert_eq!(tile_ev["tile_h"], 256);
    assert_eq!(tile_ev["cache_outcome"], "miss");
    assert_eq!(tile_ev["partial_reason"], "none");
    assert_eq!(tile_ev["op_kind"], "tile");
    // Stepping clock advances 25 ms between start and end -> proves real elapsed timing (`lt_100ms`).
    assert_eq!(tile_ev["elapsed_bucket"], "lt_100ms");

    let open_ev = events.iter().find(|ev| ev["event"] == "pdf.open").unwrap();
    assert_eq!(open_ev["elapsed_bucket"], "lt_100ms");

    let save_ev = events.iter().find(|ev| ev["event"] == "pdf.save").unwrap();
    assert_eq!(save_ev["elapsed_bucket"], "lt_100ms");

    let non_pdf = events
        .iter()
        .find(|ev| ev["event"] == "shell.mount")
        .unwrap();
    assert!(non_pdf.get("tile_w").is_none());
    assert!(non_pdf.get("cache_outcome").is_none());
    assert!(non_pdf.get("partial_reason").is_none());
    assert!(non_pdf.get("probe_field").is_none());
}
