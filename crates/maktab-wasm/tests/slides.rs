//! Shara2e7 worker integration tests (`--features shara2e7`, S01-06).

mod support;

use maktab_protocol::web::frame::{
    release_tag, Command, Envelope, Op, Reply, Request, Viewport, Window, PROTOCOL_VERSION,
    WEB_RELEASE,
};
use maktab_protocol::web::scene::{
    DeckSummary, SceneDelta, SceneOp, SceneRect, SceneReply, SceneRequest, SceneTarget,
    SlideLayout, SlideShapeKind,
};
use maktab_protocol::web::{LocalFormat, WebEngine, WebErrorCode};
use maktab_wasm::dispatch::{Dispatcher, Inbound, Payload};
use maktab_wasm::shara2e7::Shara2e7Session;
use support::base_pack;

struct Shara2e7Harness {
    dispatcher: Dispatcher<Shara2e7Session>,
    session: [u8; 16],
    request: u32,
}

impl Shara2e7Harness {
    fn ready() -> Self {
        let mut h = Self {
            dispatcher: Dispatcher::new(
                WebEngine::Shara2e7,
                release_tag(WEB_RELEASE),
                Shara2e7Session::default(),
            ),
            session: *b"SHARA2E7-TEST-16",
            request: 0,
        };
        assert!(matches!(
            h.send(
                Request::Hello {
                    engine: WebEngine::Shara2e7,
                    release: release_tag(WEB_RELEASE),
                    bitmap: false,
                },
                None,
            )
            .0,
            Reply::Ready(_)
        ));
        let pack = base_pack();
        assert_eq!(
            h.send(Request::Install(pack.key), Some(&pack.compressed)).0,
            Reply::Installed(pack.key.id)
        );
        h
    }

    fn send(&mut self, body: Request, attachment: Option<&[u8]>) -> (Reply, Payload) {
        self.request += 1;
        let header = Envelope {
            v: PROTOCOL_VERSION,
            session: self.session,
            generation: 1,
            request: self.request,
            rev: self.dispatcher.rev(),
            view: 1,
            body,
        }
        .encode()
        .expect("encode request");
        let inbound = attachment.map_or(Inbound::None, Inbound::Bytes);
        let out = self
            .dispatcher
            .handle(&header, inbound)
            .expect("expected reply");
        let reply = Envelope::<Reply>::decode(&out.header)
            .expect("decode reply")
            .body;
        (reply, out.payload)
    }

    fn apply(&mut self, id: u8, op: SceneOp) -> Reply {
        self.send(
            Request::Apply(Op {
                id: [id; 16],
                command: Command::SceneOp(op),
            }),
            None,
        )
        .0
    }

    fn inspect(&mut self) -> DeckSummary {
        match self.send(Request::Scene(SceneRequest::Inspect), None).0 {
            Reply::Scene(SceneReply::Deck(sum)) => sum,
            other => panic!("expected DeckSummary, got {other:?}"),
        }
    }
}

#[test]
fn deck_author_reorder_hide_notes_reconcile_render_save_and_reopen() {
    let mut h = Shara2e7Harness::ready();
    assert!(matches!(
        h.send(Request::New { rtl: true }, None).0,
        Reply::Opened(_)
    ));

    let initial = h.inspect();
    assert!(initial.editing);
    assert_eq!(initial.slides.len(), 1);
    let s1 = initial.slides[0].id;
    let title_shape = initial.slides[0].shapes[0].id;

    // Add a second and third slide; hide slide 2; reorder slide 3 before slide 2.
    assert!(matches!(
        h.apply(
            1,
            SceneOp::AddSlide {
                after_slide: Some(s1),
                layout: SlideLayout::TitleAndContent,
                rtl: true,
            }
        ),
        Reply::Applied { .. }
    ));
    let sum2 = h.inspect();
    assert_eq!(sum2.slides.len(), 2);
    let s2 = sum2.slides[1].id;

    assert!(matches!(
        h.apply(2, SceneOp::DuplicateSlide { slide: s2 }),
        Reply::Applied { .. }
    ));
    let sum3 = h.inspect();
    assert_eq!(sum3.slides.len(), 3);
    let s3 = sum3.slides[2].id;
    assert_ne!(s2, s3);

    assert!(matches!(
        h.apply(
            3,
            SceneOp::SetSlideHidden {
                slide: s2,
                hidden: true,
            }
        ),
        Reply::Applied { .. }
    ));
    assert!(matches!(
        h.apply(
            4,
            SceneOp::MoveSlide {
                slide: s3,
                to_index: 1,
            }
        ),
        Reply::Applied { .. }
    ));
    let reordered = h.inspect();
    assert_eq!(
        reordered.slides.iter().map(|s| s.id).collect::<Vec<_>>(),
        vec![s1, s3, s2]
    );
    assert!(reordered.slides[2].hidden);

    // Edit mixed-direction Arabic/Latin title via TextParagraph::reconcile and verify 1-step undo.
    let mixed_title = "مُدْخَل A → ٢";
    assert!(matches!(
        h.apply(
            5,
            SceneOp::Label {
                target: SceneTarget::Shape {
                    slide: s1,
                    shape: title_shape,
                },
                text: mixed_title.into(),
                rtl: Some(true),
            }
        ),
        Reply::Applied { .. }
    ));
    assert_eq!(h.inspect().slides[0].shapes[0].text, mixed_title);
    assert!(matches!(h.apply(6, SceneOp::Undo), Reply::Applied { .. }));
    assert_ne!(h.inspect().slides[0].shapes[0].text, mixed_title);
    assert!(matches!(h.apply(7, SceneOp::Redo), Reply::Applied { .. }));
    assert_eq!(h.inspect().slides[0].shapes[0].text, mixed_title);

    // Add a shape on s3 and move it.
    assert!(matches!(
        h.apply(
            8,
            SceneOp::AddSlideShape {
                slide: s3,
                kind: SlideShapeKind::RoundRect,
                bounds: SceneRect::new(120.0, 120.0, 240.0, 90.0).unwrap(),
                text: "بطاقة".into(),
                rtl: true,
            }
        ),
        Reply::Applied { .. }
    ));
    let s3_shape = h.inspect().slides[1].shapes.last().unwrap().id;
    assert!(matches!(
        h.apply(
            9,
            SceneOp::Move {
                target: SceneTarget::Shape {
                    slide: s3,
                    shape: s3_shape,
                },
                delta: SceneDelta::new(30.0, 15.0).unwrap(),
            }
        ),
        Reply::Applied { .. }
    ));

    // Set private speaker notes and prove they never leak into Describe semantic patch.
    let secret_note = "PRIVATE_PRESENTER_SENTINEL_NOTE_98765";
    assert!(matches!(
        h.apply(
            10,
            SceneOp::Notes {
                slide: s1,
                text: secret_note.into(),
            }
        ),
        Reply::Applied { .. }
    ));
    let Reply::Semantics(sem) = h
        .send(Request::Describe(Window { start: 0, len: 32 }), None)
        .0
    else {
        panic!("expected semantics");
    };
    for node in &sem.upserts {
        assert!(
            !node.text.contains(secret_note),
            "private speaker note leaked into public semantics"
        );
    }

    // Render isolated slide and thumbnail within frame lease bounds.
    let (slide_reply, slide_payload) = h.send(
        Request::Scene(SceneRequest::RenderSlide {
            slide: s1,
            long_edge: 640,
            thumbnail: false,
        }),
        None,
    );
    let Reply::Frame(meta) = slide_reply else {
        panic!("expected slide frame, got {slide_reply:?}");
    };
    assert!(meta.w == 640 && meta.h == 360);
    assert!(
        matches!(slide_payload, Payload::Bytes(ref b) if b.len() == (meta.w * meta.h * 4) as usize)
    );
    assert_eq!(h.dispatcher.live_leases(), 1);
    let _ = h.dispatcher.handle(
        &Envelope {
            v: PROTOCOL_VERSION,
            session: h.session,
            generation: 1,
            request: {
                h.request += 1;
                h.request
            },
            rev: h.dispatcher.rev(),
            view: 1,
            body: Request::Release(meta.lease),
        }
        .encode()
        .unwrap(),
        Inbound::None,
    );
    assert_eq!(h.dispatcher.live_leases(), 0);

    let (thumb_reply, _) = h.send(
        Request::Scene(SceneRequest::RenderSlide {
            slide: s3,
            long_edge: 192,
            thumbnail: true,
        }),
        None,
    );
    assert!(matches!(thumb_reply, Reply::Frame(m) if m.w == 192 && m.h == 108));

    // Export PPTX, reopen in View mode (editing == false), verify unchanged bytes & BeginDeckEdit.
    let (exp_reply, exp_payload) = h.send(Request::Export(LocalFormat::Pptx), None);
    assert!(matches!(exp_reply, Reply::Bytes { len } if len > 0));
    let Payload::Bytes(pptx_bytes) = exp_payload else {
        panic!("expected pptx bytes");
    };

    let mut h2 = Shara2e7Harness::ready();
    assert!(matches!(
        h2.send(
            Request::Open {
                format: LocalFormat::Pptx,
                len: pptx_bytes.len() as u32,
            },
            Some(&pptx_bytes),
        )
        .0,
        Reply::Opened(_)
    ));
    let viewed = h2.inspect();
    assert!(
        !viewed.editing,
        "PPTX must open in view mode until editing is requested"
    );
    assert_eq!(viewed.slides.len(), 3);
    assert_eq!(viewed.slides[0].notes, secret_note);
    assert!(viewed.slides[2].hidden);

    // Unchanged export preserves exact original bytes.
    let (_, orig_payload) = h2.send(Request::Export(LocalFormat::Pptx), None);
    let Payload::Bytes(orig_export) = orig_payload else {
        panic!("expected original pptx bytes");
    };
    assert_eq!(orig_export, pptx_bytes);

    // Editing before BeginDeckEdit is rejected cleanly.
    let premature = h2.apply(
        1,
        SceneOp::Notes {
            slide: viewed.slides[0].id,
            text: "blocked".into(),
        },
    );
    assert!(matches!(
        premature,
        Reply::Failed {
            code: WebErrorCode::Permission,
            ..
        }
    ));

    // Request editing via BeginDeckEdit; verify editable session & deleted target conflict.
    assert!(matches!(
        h2.apply(2, SceneOp::BeginDeckEdit),
        Reply::Applied { .. }
    ));
    let editable = h2.inspect();
    assert!(editable.editing);
    assert!(!editable.flattened);
    assert_eq!(editable.slides.len(), 3);
    assert_eq!(editable.slides[0].notes, secret_note);
    let del_slide = editable.slides[2].id;
    assert!(matches!(
        h2.apply(3, SceneOp::DeleteSlide { slide: del_slide }),
        Reply::Applied { .. }
    ));
    let stale_op = h2.apply(
        4,
        SceneOp::Notes {
            slide: del_slide,
            text: "orphaned".into(),
        },
    );
    assert!(matches!(
        stale_op,
        Reply::Failed {
            code: WebErrorCode::Conflict,
            ..
        }
    ));

    // Full-viewport Paint succeeds and returns exact requested dimensions.
    let (paint_reply, _) = h2.send(
        Request::Paint(Viewport {
            x: 0,
            y: 0,
            w: 320,
            h: 200,
            scale: Viewport::UNIT_SCALE,
            font_epoch: 1,
        }),
        None,
    );
    assert!(matches!(paint_reply, Reply::Frame(m) if m.w == 320 && m.h == 200));
}

#[test]
fn malformed_pptx_fails_closed() {
    let mut h = Shara2e7Harness::ready();
    let bad = b"PK\x03\x04not a real zip archive";
    assert!(matches!(
        h.send(
            Request::Open {
                format: LocalFormat::Pptx,
                len: bad.len() as u32,
            },
            Some(bad),
        )
        .0,
        Reply::Failed { .. }
    ));
}

#[test]
fn notes_and_flattened_pptx_fixtures_verify_hidden_notes_and_flattening() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/web/fixtures");

    let notes_bytes = std::fs::read(root.join("notes.pptx")).expect("read notes.pptx");
    let mut h = Shara2e7Harness::ready();
    assert!(matches!(
        h.send(
            Request::Open {
                format: LocalFormat::Pptx,
                len: notes_bytes.len() as u32,
            },
            Some(&notes_bytes),
        )
        .0,
        Reply::Opened(_)
    ));
    let view_sum = h.inspect();
    assert!(!view_sum.editing, "PPTX opens in View mode first");
    assert_eq!(view_sum.slides.len(), 3);
    assert!(view_sum.slides[1].hidden, "slide 2 must be hidden");
    assert!(
        view_sum.slides[0]
            .notes
            .contains("MAKTAB_PRIVATE_NOTE_SENTINEL_S0106"),
        "private note sentinel must survive open"
    );

    assert!(matches!(
        h.apply(1, SceneOp::BeginDeckEdit),
        Reply::Applied { .. }
    ));
    let edit_sum = h.inspect();
    assert!(edit_sum.editing);
    assert!(
        !edit_sum.flattened,
        "notes.pptx should stay natively editable"
    );
    assert!(!edit_sum.truncated);

    // Flattened PPTX triggers flattened=true on BeginDeckEdit.
    let flat_bytes = std::fs::read(root.join("flattened.pptx")).expect("read flattened.pptx");
    let mut hf = Shara2e7Harness::ready();
    assert!(matches!(
        hf.send(
            Request::Open {
                format: LocalFormat::Pptx,
                len: flat_bytes.len() as u32,
            },
            Some(&flat_bytes),
        )
        .0,
        Reply::Opened(_)
    ));
    assert!(matches!(
        hf.apply(1, SceneOp::BeginDeckEdit),
        Reply::Applied { .. }
    ));
    let flat_sum = hf.inspect();
    assert!(flat_sum.editing);
    assert!(
        flat_sum.flattened,
        "flattened.pptx with gradient fill must set flattened=true"
    );
}
