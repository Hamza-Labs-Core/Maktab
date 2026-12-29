//! Deterministic replay: a fresh worker that reopens the original and reapplies the
//! acknowledged operations reaches the same revision, fingerprint, pixels and bytes.
#![cfg(not(target_arch = "wasm32"))]

mod support;

// Each binary uses a different subset of the shared fixtures.
#[allow(dead_code, unused_imports)]
mod shared {
    include!("shared/replay.rs");
}
use shared::*;

#[test]
fn recovery_stream_preserves_a_valid_prefix_for_each_engine() {
    for engine in WebEngine::ALL {
        let ops = ops_for(engine);
        let mut bytes = Vec::new();
        for op in &ops {
            let raw = op.to_bytes();
            bytes.extend_from_slice(&(raw.len() as u32).to_le_bytes());
            bytes.extend_from_slice(&raw);
        }
        bytes.extend_from_slice(&u32::MAX.to_le_bytes());
        let mut seen = Vec::new();
        let count = maktab_wasm::recovery::replay(&bytes, |op| {
            seen.push(op);
            true
        });
        assert_eq!(seen, ops);
        assert_eq!(count, ops.len());
        assert_eq!(maktab_wasm::recovery::replay(&bytes, |_| false), 0);
    }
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
            across,
            fingerprint,
        }) = worker.send(open.clone(), Some(source))
        else {
            panic!("open failed");
        };
        assert_eq!(
            (format, blocks, editable, rtl),
            (LocalFormat::PlainText, 1, true, true)
        );
        assert_eq!(across, [0; 4], "a note has no pages");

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
