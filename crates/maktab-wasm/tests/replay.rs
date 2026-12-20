//! Deterministic replay: a fresh worker that reopens the original and reapplies the
//! acknowledged operations reaches the same revision, fingerprint, pixels and bytes.
#![cfg(not(target_arch = "wasm32"))]

mod support;

use maktab_protocol::web::frame::{
    Command, Meta, Op, PdfEdit, Point, Reply, Request, SceneEdit, SheetEdit, TextEdit, Viewport,
};
use maktab_protocol::web::pack::hex;
use maktab_protocol::web::patch::{Affinity, PatchStatus};
use maktab_protocol::web::{LocalFormat, WebEngine, WebErrorCode};
use maktab_wasm::dispatch::Payload;
use support::{base_pack, Harness};

const SENTINEL: &str = "TOP_SECRET_DOCUMENT_BODY_VAULT_KEY_XYZ";

fn text(id: u8, start: u32, end: u32, text: &str) -> Op {
    Op {
        id: [id; 16],
        command: Command::Text(TextEdit {
            block: 0,
            start,
            end,
            text: text.into(),
        }),
    }
}

fn ops_for(engine: WebEngine) -> Vec<Op> {
    match engine {
        WebEngine::Nosos => vec![
            text(1, 0, 0, "العَرَبِيَّة A12 ٣٤"),
            text(2, 0, 0, "Hello\n"),
            // Replace "Hello" and then delete the newline.
            text(3, 0, 5, "مرحبا"),
            text(4, 10, 11, ""),
        ],
        WebEngine::Wathaeq => (1..=5u8)
            .map(|i| Op {
                id: [i; 16],
                command: Command::Pdf(PdfEdit {
                    page: u32::from(i % 2),
                    quarter_turns: i % 4,
                }),
            })
            .collect(),
        WebEngine::Jadawel => (1..=4u8)
            .map(|i| Op {
                id: [i; 16],
                command: Command::Sheet(SheetEdit {
                    sheet: 0,
                    row: u32::from(i % 3),
                    col: 2,
                    input: format!("=SUM(A{i}:B{i})"),
                }),
            })
            .collect(),
        WebEngine::Rosoom | WebEngine::Shara2e7 => (1..=4u8)
            .map(|i| Op {
                id: [i; 16],
                command: Command::Scene(SceneEdit {
                    node: u64::MAX - u64::from(i % 2),
                    dx: 7 * i32::from(i),
                    dy: -3,
                }),
            })
            .collect(),
    }
}

fn frame(worker: &mut Harness) -> Vec<u8> {
    let view = Viewport {
        x: 0,
        y: 0,
        w: 816,
        h: 120,
        scale: Viewport::UNIT_SCALE,
        font_epoch: 1,
    };
    match worker.try_send(Request::Paint(view), None) {
        Some((Reply::Frame(meta), Payload::Bytes(bytes))) => {
            assert_eq!(worker.try_send(Request::Release(meta.lease), None), None);
            bytes
        }
        other => panic!("no frame: {other:?}"),
    }
}

/// Apply every operation and return the fingerprint acknowledged after each one.
fn run(worker: &mut Harness, ops: &[Op]) -> Vec<[u8; 32]> {
    ops.iter()
        .enumerate()
        .map(
            |(index, op)| match worker.send(Request::Apply(op.clone()), None) {
                Reply::Applied { id, next, patch } => {
                    assert_eq!(id, op.id);
                    assert_eq!(next as usize, index + 1);
                    assert_eq!(patch.rev, next);
                    assert_eq!(patch.fingerprint, worker.fingerprint());
                    patch.fingerprint
                }
                other => panic!("operation {index} was not applied: {other:?}"),
            },
        )
        .collect()
}

#[test]
fn a_fresh_worker_replays_acknowledged_operations_to_the_same_state() {
    for engine in WebEngine::ALL {
        let ops = ops_for(engine);
        let mut original = Harness::ready(engine);
        let blank = original.fingerprint();
        let acknowledged = run(&mut original, &ops);
        let pixels = frame(&mut original);
        assert_ne!(acknowledged.last(), Some(&blank), "{engine:?}");

        // A new generation: new session nonce, fresh request sequence, same inputs.
        let mut restarted = Harness::new(engine);
        restarted.session = [9; 16];
        restarted.generation = 2;
        assert!(matches!(restarted.hello(engine, false), Reply::Ready(_)));
        restarted.install(&base_pack());
        let Reply::Opened(meta) = restarted.send(Request::New { rtl: true }, None) else {
            panic!("reopen failed");
        };
        assert_eq!(meta.fingerprint, blank);
        assert_eq!(run(&mut restarted, &ops), acknowledged);
        assert_eq!(restarted.dispatcher.rev(), original.dispatcher.rev());
        assert_eq!(restarted.fingerprint(), original.fingerprint());
        assert_eq!(frame(&mut restarted), pixels);
    }
}

#[test]
fn a_blank_binary_format_is_never_exported_as_text() {
    // A blank Nosos document is a DOCX, which has no writer in the test adapter.
    // Exporting its text would be a silent simplification.
    let mut worker = Harness::ready(WebEngine::Nosos);
    run(&mut worker, &ops_for(WebEngine::Nosos));
    for format in [LocalFormat::Docx, LocalFormat::PlainText, LocalFormat::Pdf] {
        assert_eq!(
            worker.send(Request::Export(format), None),
            Reply::Failed {
                code: WebErrorCode::UnsafeExport,
                retryable: false
            }
        );
    }
}

#[test]
fn an_opened_text_file_replays_and_exports_byte_for_byte() {
    let source = "سطر أول\nline two\n".as_bytes();
    let open = Request::Open {
        format: LocalFormat::PlainText,
        len: source.len() as u32,
    };
    let edits = [text(1, 0, 0, "> "), text(2, 2, 2, "عنوان: ")];

    let mut state = None;
    for generation in 1..=2 {
        let mut worker = Harness::new(WebEngine::Nosos);
        worker.generation = generation;
        worker.hello(WebEngine::Nosos, false);
        worker.install(&base_pack());
        let Reply::Opened(Meta {
            format,
            blocks,
            editable,
            rtl,
            fingerprint,
        }) = worker.send(open.clone(), Some(source))
        else {
            panic!("open failed");
        };
        assert_eq!(
            (format, blocks, editable, rtl),
            (LocalFormat::PlainText, 1, true, true)
        );

        // The unchanged document exports exactly the original bytes.
        let Some((Reply::Bytes { len }, Payload::Bytes(bytes))) =
            worker.try_send(Request::Export(LocalFormat::PlainText), None)
        else {
            panic!("export failed");
        };
        assert_eq!((len as usize, bytes.as_slice()), (source.len(), source));

        let acknowledged = run(&mut worker, &edits);
        let Some((_, Payload::Bytes(edited))) =
            worker.try_send(Request::Export(LocalFormat::PlainText), None)
        else {
            panic!("export failed");
        };
        assert_eq!(
            String::from_utf8(edited.clone()).unwrap(),
            "> عنوان: سطر أول\nline two\n"
        );
        // Another format would be a silent conversion.
        assert_eq!(
            worker.send(Request::Export(LocalFormat::Docx), None),
            Reply::Failed {
                code: WebErrorCode::UnsafeExport,
                retryable: false
            }
        );
        let snapshot = (fingerprint, acknowledged, edited, frame(&mut worker));
        match &state {
            None => state = Some(snapshot),
            Some(first) => assert_eq!(first, &snapshot),
        }
    }
}

#[test]
fn inputs_for_another_engine_or_with_invalid_text_are_refused() {
    let mut worker = Harness::new(WebEngine::Nosos);
    worker.hello(WebEngine::Nosos, false);
    worker.install(&base_pack());
    let pdf = b"%PDF-1.7 synthetic";
    assert_eq!(
        worker.send(
            Request::Open {
                format: LocalFormat::Pdf,
                len: pdf.len() as u32
            },
            Some(pdf)
        ),
        Reply::Failed {
            code: WebErrorCode::Unsupported,
            retryable: false
        }
    );
    assert_eq!(
        worker.send(
            Request::Open {
                format: LocalFormat::PlainText,
                len: 2
            },
            Some(&[0xC3, 0x28])
        ),
        Reply::Failed {
            code: WebErrorCode::Unsupported,
            retryable: false
        }
    );
    // Nothing was opened, so there is nothing to edit, paint or export.
    for request in [
        Request::Apply(text(1, 0, 0, "x")),
        Request::Export(LocalFormat::PlainText),
        Request::Hit(Point { x: 0, y: 0 }),
    ] {
        assert_eq!(
            worker.send(request, None),
            Reply::Failed {
                code: WebErrorCode::Conflict,
                retryable: true
            }
        );
    }

    // A binary original opens in its own engine and is never rewritten as text.
    let mut wathaeq = Harness::new(WebEngine::Wathaeq);
    wathaeq.hello(WebEngine::Wathaeq, false);
    wathaeq.install(&base_pack());
    assert!(matches!(
        wathaeq.send(
            Request::Open {
                format: LocalFormat::Pdf,
                len: pdf.len() as u32
            },
            Some(pdf)
        ),
        Reply::Opened(Meta { blocks: 0, .. })
    ));
    assert_eq!(
        wathaeq.send(Request::Export(LocalFormat::Pdf), None),
        Reply::Failed {
            code: WebErrorCode::UnsafeExport,
            retryable: false
        }
    );
}

#[test]
fn an_old_view_cannot_erase_an_acknowledged_mutation() {
    let mut worker = Harness::ready(WebEngine::Nosos);
    worker.view = 3;
    let header = worker
        .envelope(Request::Apply(text(1, 0, 0, "kept")))
        .encode()
        .unwrap();
    // The shell has already navigated twice by the time the worker sees the edit.
    worker.view = 5;
    let (reply, _) = worker.raw(&header, None).unwrap();
    assert_eq!((reply.rev, reply.view), (1, 3));
    let Reply::Applied { next, patch, .. } = reply.body else {
        panic!("not applied");
    };
    // The acknowledgement is valid by session, generation, request and base revision.
    // Its visual patch names the old view, so the shell refreshes instead of mounting it.
    assert_eq!((next, patch.rev, patch.view), (1, 1, 3));
    assert_eq!(patch.status, PatchStatus::Complete);

    let header = worker
        .envelope(Request::Paint(Viewport {
            x: 0,
            y: 0,
            w: 32,
            h: 32,
            scale: Viewport::UNIT_SCALE,
            font_epoch: 1,
        }))
        .encode()
        .unwrap();
    let (frame, _) = worker.raw(&header, None).unwrap();
    assert_eq!((frame.rev, frame.view), (1, 5));
    assert!(matches!(frame.body, Reply::Frame(_)));
}

#[test]
fn hit_testing_returns_a_logical_caret_on_a_character_boundary() {
    let mut worker = Harness::ready(WebEngine::Nosos);
    worker.send(Request::Apply(text(1, 0, 0, "abc\nعربي")), None);
    let hit = |worker: &mut Harness, x, y| match worker.send(Request::Hit(Point { x, y }), None) {
        Reply::Selection(selection) => {
            assert_eq!(selection.anchor, selection.focus);
            assert_eq!(selection.focus.affinity, Affinity::Downstream);
            (selection.focus.block, selection.focus.byte)
        }
        other => panic!("no selection: {other:?}"),
    };
    assert_eq!(hit(&mut worker, 0, 15), (0, 0));
    assert_eq!(hit(&mut worker, 20, 15), (0, 2));
    assert_eq!(hit(&mut worker, 400, 15), (0, 3));
    // The second line starts after the newline, and every stop is a char boundary.
    assert_eq!(hit(&mut worker, 900, 40), (0, 12));
    assert_eq!(hit(&mut worker, 0, 40), (0, 4));
    assert_eq!(hit(&mut worker, 0, 4000), (0, 12));
    assert_eq!(hit(&mut worker, -50, -50), (0, 0));
}

/// Worker-realm telemetry carries only allowlisted enums and bounded counters.
#[test]
fn worker_events_are_emitted_without_document_content() {
    let dir = tempfile::tempdir().unwrap();
    let subscriber = maktab_telemetry::subscriber(maktab_telemetry::TelemetryConfig {
        log_dir: dir.path().into(),
    })
    .unwrap();
    let mut fingerprints = Vec::new();
    tracing::subscriber::with_default(subscriber, || {
        let source = format!("{SENTINEL}\nسري {SENTINEL}");
        let mut worker = Harness::new(WebEngine::Nosos);
        worker.session = *b"SESSION-NONCE-16";
        worker.hello(WebEngine::Nosos, false);
        // A rejected pack and then the real one.
        let base = base_pack();
        let mut corrupt = base.compressed.clone();
        corrupt[3] ^= 0x10;
        worker.send(Request::Install(base.key), Some(&corrupt));
        worker.install(&base);
        let Reply::Opened(meta) = worker.send(
            Request::Open {
                format: LocalFormat::PlainText,
                len: source.len() as u32,
            },
            Some(source.as_bytes()),
        ) else {
            panic!("open failed");
        };
        fingerprints.push(meta.fingerprint);
        fingerprints.extend(run(&mut worker, &[text(1, 0, 0, SENTINEL)]));
        frame(&mut worker);
        // Failures carry a typed code only.
        worker.send(Request::Apply(text(2, 1, 0, SENTINEL)), None);
        worker.raw(SENTINEL.as_bytes(), None);
    });

    let entry = std::fs::read_dir(dir.path())
        .unwrap()
        .next()
        .unwrap()
        .unwrap();
    let output = std::fs::read_to_string(entry.path()).unwrap();
    assert!(!output.contains(SENTINEL));
    assert!(!output.contains("سري"));
    assert!(!output.contains("SESSION-NONCE"));
    for fingerprint in &fingerprints {
        assert!(!output.contains(&hex(fingerprint)));
        assert!(!output.contains(&hex(&fingerprint[..8])));
    }
    let events: Vec<serde_json::Value> = output
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let named = |name: &str| -> Vec<&serde_json::Value> {
        events
            .iter()
            .filter(|event| event["event"] == name)
            .collect()
    };
    let start = named("worker.start");
    assert_eq!(start.len(), 1);
    assert_eq!(start[0]["engine"], "nosos");
    assert_eq!(start[0]["generation"], 1);
    assert_eq!(start[0]["mode"], "straight_rgba8");
    assert_eq!(start[0]["outcome"], "ok");

    let packs = named("pack.verify");
    assert_eq!(packs.len(), 2);
    assert_eq!(packs[0]["outcome"], "failed");
    assert_eq!(packs[0]["code"], "corrupt_pack");
    assert_eq!(packs[1]["outcome"], "ok");
    for pack in &packs {
        assert_eq!(pack["pack_id"], "base");
        assert_eq!(pack["byte_len"], base_pack().key.br_len);
    }

    let frames = named("render.frame");
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0]["byte_len"], 816 * 120 * 4);
    assert_eq!(frames[0]["duration_bucket"], "lt_16ms");

    // Every event has ephemeral correlation and no regional or identity field.
    for event in &events {
        assert!(event["request_id"].is_string());
        assert!(event["op_id"].is_string());
        for absent in ["region", "tenant_id", "workspace_id", "doc_id", "actor_id"] {
            assert!(event.get(absent).is_none(), "{absent} leaked");
        }
        let allowed = [
            "timestamp_ms",
            "level",
            "event",
            "request_id",
            "op_id",
            "engine",
            "generation",
            "mode",
            "outcome",
            "pack_id",
            "byte_len",
            "code",
            "duration_bucket",
        ];
        for key in event.as_object().unwrap().keys() {
            assert!(allowed.contains(&key.as_str()), "unexpected field {key}");
        }
    }
}
