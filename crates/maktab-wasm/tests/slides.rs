//! Shara2e7 worker integration tests (`--features shara2e7`, S01-06).

#[path = "support/shell.rs"]
mod shell;
mod support;

use maktab_protocol::web::frame::{
    release_tag, Command, Envelope, Op, Reply, Request, Viewport, Window, PROTOCOL_VERSION,
    WEB_RELEASE,
};
use maktab_protocol::web::look::{FillKind, Look, LookChange};
use maktab_protocol::web::pack::FaceFamily;
use maktab_protocol::web::scene::{
    text_sum, DeckSummary, SceneDelta, SceneOp, ScenePoint, SceneRect, SceneReply, SceneRequest,
    SceneTarget, SlideLayout, SlideShapeKind, TextPlace, TextSide, TextStand, TextStyle, TypeJoin,
    TypedText,
};
use maktab_protocol::web::{LocalFormat, WebEngine, WebErrorCode};
use maktab_wasm::dispatch::{Dispatcher, Inbound, Payload};
use maktab_wasm::shara2e7::Shara2e7Session;
use maktab_web::recovery::DocSource;
use maktab_web::scene::TextDraft;
use maktab_web::shara2e7::Shara2e7EditorState;
use maktab_web::supervisor::{HostAction, WorkerSupervisor};
use shell::{typed_text_outlives_its_worker, Editor, Shell, NOW};
use support::{drawn_base_pack, unzip};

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
        let pack = drawn_base_pack();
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

    /// Gives a picture back. The worker sends no answer to that.
    fn release(&mut self, lease: u32) {
        self.request += 1;
        let header = Envelope {
            v: PROTOCOL_VERSION,
            session: self.session,
            generation: 1,
            request: self.request,
            rev: self.dispatcher.rev(),
            view: 1,
            body: Request::Release(lease),
        }
        .encode()
        .expect("encode release");
        assert!(self.dispatcher.handle(&header, Inbound::None).is_none());
        assert_eq!(self.dispatcher.live_leases(), 0);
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

    fn slide_detail(&mut self, slide: u64) -> maktab_protocol::web::scene::SlideDetail {
        match self
            .send(Request::Scene(SceneRequest::SlideDetail { slide }), None)
            .0
        {
            Reply::Scene(SceneReply::SlideDetail(detail)) => detail,
            other => panic!("expected SlideDetail, got {other:?}"),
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
    let title_shape = h.slide_detail(s1).shapes[0].id;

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
    assert_eq!(h.slide_detail(s1).shapes[0].text, mixed_title);
    assert!(matches!(h.apply(6, SceneOp::Undo), Reply::Applied { .. }));
    assert_ne!(h.slide_detail(s1).shapes[0].text, mixed_title);
    assert!(matches!(h.apply(7, SceneOp::Redo), Reply::Applied { .. }));
    assert_eq!(h.slide_detail(s1).shapes[0].text, mixed_title);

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
    let s3_shape = h.slide_detail(s3).shapes.last().unwrap().id;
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
    assert!(viewed.slides[0].has_notes);
    assert_eq!(h2.slide_detail(viewed.slides[0].id).notes, secret_note);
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
    assert_eq!(h2.slide_detail(editable.slides[0].id).notes, secret_note);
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
    assert!(view_sum.slides[0].has_notes);
    assert!(
        h.slide_detail(view_sum.slides[0].id)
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

    // A gradient has no tools in the editor. The slide keeps it, and stays editable.
    // `flattened.pptx` is the same deck without its list of content types: the engine
    // cannot put that file together again, so its slide becomes a picture.
    for (name, flattened) in [("gradient.pptx", false), ("flattened.pptx", true)] {
        let (mut h, slide) = editing(name);
        let sum = h.inspect();
        assert!(sum.editing);
        assert_eq!(sum.flattened, flattened, "{name}");
        let shapes = h.slide_detail(slide).shapes;
        assert_eq!(shapes.len(), 1, "{name}");
        assert_eq!(shapes[0].editable, !flattened, "{name}");
        assert_eq!(shapes[0].text == "Gradient Slide", !flattened, "{name}");
    }
}

/// The fixture `name`, being edited, and its first slide.
fn editing(name: &str) -> (Shara2e7Harness, u64) {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/web/fixtures");
    let bytes = std::fs::read(root.join(name)).expect("the fixture");
    let mut h = Shara2e7Harness::ready();
    let open = Request::Open {
        format: LocalFormat::Pptx,
        len: bytes.len() as u32,
    };
    assert!(matches!(h.send(open, Some(&bytes)).0, Reply::Opened(_)));
    let begun = h.apply(1, SceneOp::BeginDeckEdit);
    assert!(matches!(begun, Reply::Applied { .. }), "{name}: {begun:?}");
    let slide = h.inspect().slides[0].id;
    (h, slide)
}

#[test]
fn large_deck_over_256k_notes_and_64k_single_slide_do_not_overflow_or_clip() {
    // P1: 30 slides x 9 KiB notes = 270 KiB (> 256 KiB header cap).
    let mut h = Shara2e7Harness::ready();
    assert!(matches!(
        h.send(Request::New { rtl: false }, None).0,
        Reply::Opened(_)
    ));
    let mut op_id = 1u8;
    let first_id = h.inspect().slides[0].id;
    let note_9k = "N".repeat(9 * 1024);
    assert!(matches!(
        h.apply(
            op_id,
            SceneOp::Notes {
                slide: first_id,
                text: note_9k.clone(),
            }
        ),
        Reply::Applied { .. }
    ));
    for i in 1..30u32 {
        op_id = op_id.wrapping_add(1);
        assert!(matches!(
            h.apply(
                op_id,
                SceneOp::AddSlide {
                    after_slide: None,
                    layout: SlideLayout::Blank,
                    rtl: false,
                }
            ),
            Reply::Applied { .. }
        ));
        let sum = h.inspect();
        let sid = sum.slides.last().unwrap().id;
        op_id = op_id.wrapping_add(1);
        assert!(matches!(
            h.apply(
                op_id,
                SceneOp::Notes {
                    slide: sid,
                    text: format!("S{i:02}-{note_9k}"),
                }
            ),
            Reply::Applied { .. }
        ));
    }
    let big_sum = h.inspect();
    assert_eq!(big_sum.slides.len(), 30);

    // Export the 30-slide x 9 KiB deck and reopen in View mode AND Edit mode.
    let (exp_reply, exp_payload) = h.send(Request::Export(LocalFormat::Pptx), None);
    assert!(matches!(exp_reply, Reply::Bytes { len } if len > 0));
    let Payload::Bytes(pptx_bytes) = exp_payload else {
        panic!("expected pptx bytes");
    };

    let mut h_view = Shara2e7Harness::ready();
    assert!(matches!(
        h_view
            .send(
                Request::Open {
                    format: LocalFormat::Pptx,
                    len: pptx_bytes.len() as u32,
                },
                Some(&pptx_bytes),
            )
            .0,
        Reply::Opened(_)
    ));
    let view_sum = h_view.inspect();
    assert!(!view_sum.editing);
    assert_eq!(view_sum.slides.len(), 30);
    assert_eq!(h_view.slide_detail(view_sum.slides[0].id).notes, note_9k);
    assert!(h_view
        .slide_detail(view_sum.slides[29].id)
        .notes
        .starts_with("S29-"));

    // Transition to Edit mode on the >256 KiB deck without crashing or overflowing header cap.
    assert!(matches!(
        h_view.apply(1, SceneOp::BeginDeckEdit),
        Reply::Applied { .. }
    ));
    let edit_sum = h_view.inspect();
    assert!(edit_sum.editing);
    assert_eq!(edit_sum.slides.len(), 30);

    // P2.1: 40 KiB notes and 40 KB Arabic shape text (> 16 KiB, <= 64 KiB & <= 30k glyphs) survive untruncated.
    let s0 = edit_sum.slides[0].id;
    let note_40k = "A".repeat(40 * 1024);
    let shape_40k = "ب".repeat(20_000);
    assert!(shape_40k.len() == 40_000);
    assert!(matches!(
        h_view.apply(
            2,
            SceneOp::Notes {
                slide: s0,
                text: note_40k.clone(),
            }
        ),
        Reply::Applied { .. }
    ));
    assert!(matches!(
        h_view.apply(
            3,
            SceneOp::AddSlideShape {
                slide: s0,
                kind: SlideShapeKind::TextBox,
                bounds: SceneRect::new(40.0, 40.0, 500.0, 200.0).unwrap(),
                text: shape_40k.clone(),
                rtl: false,
            }
        ),
        Reply::Applied { .. }
    ));
    let d0 = h_view.slide_detail(s0);
    assert_eq!(d0.notes.len(), 40 * 1024);
    assert_eq!(d0.notes, note_40k);
    assert_eq!(d0.shapes.last().unwrap().text.len(), 40_000);
    assert_eq!(d0.shapes.last().unwrap().text, shape_40k);

    // P1: Typing notes past the 64 KiB cap fails cleanly with Limit instead of trapping or losing state.
    let over_cap = "X".repeat(65 * 1024);
    let over_env = Envelope {
        v: PROTOCOL_VERSION,
        session: h_view.session,
        generation: 1,
        request: {
            h_view.request += 1;
            h_view.request
        },
        rev: h_view.dispatcher.rev(),
        view: 1,
        body: Request::Apply(Op {
            id: [99u8; 16],
            command: Command::SceneOp(SceneOp::Notes {
                slide: s0,
                text: over_cap,
            }),
        }),
    };
    let encoded_over = over_env
        .encode()
        .expect("65 KiB op still fits 256 KiB header");
    let out = h_view
        .dispatcher
        .handle(&encoded_over, Inbound::None)
        .expect("oversized notes returns Reply::Failed");
    assert!(!out.header.is_empty(), "must never emit empty header");
    let reply = Envelope::<Reply>::decode(&out.header).expect("valid failed reply");
    assert!(matches!(
        reply.body,
        Reply::Failed {
            code: WebErrorCode::Limit,
            ..
        }
    ));
    // Prior 40 KiB notes are still completely intact.
    assert_eq!(h_view.slide_detail(s0).notes, note_40k);
}

/// Replace `range` of `now` with `text`, as the shell does while the user types.
fn typing(
    place: TextPlace,
    now: &str,
    range: std::ops::Range<usize>,
    text: &str,
    join: TypeJoin,
) -> SceneOp {
    SceneOp::Type(TypedText {
        place,
        base: text_sum(now),
        start: range.start as u32,
        end: range.end as u32,
        text: text.into(),
        rtl: None,
        join,
        steps: 1,
    })
}

fn slide_pixels(h: &mut Shara2e7Harness, slide: u64, thumbnail: bool) -> Vec<u8> {
    let (reply, payload) = h.send(
        Request::Scene(SceneRequest::RenderSlide {
            slide,
            long_edge: if thumbnail { 192 } else { 640 },
            thumbnail,
        }),
        None,
    );
    let Reply::Frame(meta) = reply else {
        panic!("expected slide frame, got {reply:?}");
    };
    h.release(meta.lease);
    match payload {
        Payload::Bytes(bytes) => bytes,
        _ => panic!("expected pixels"),
    }
}

fn text_style(h: &mut Shara2e7Harness, target: Option<SceneTarget>) -> Option<TextStyle> {
    match h
        .send(Request::Scene(SceneRequest::EditText(target)), None)
        .0
    {
        Reply::Scene(SceneReply::TextStyle(style)) => style,
        other => panic!("expected TextStyle, got {other:?}"),
    }
}

/// A new deck with a box that reads "Plan": the deck, its slide and the box.
fn deck_with_text() -> (Shara2e7Harness, u64, u64) {
    let mut h = Shara2e7Harness::ready();
    h.send(Request::New { rtl: false }, None);
    let slide = h.inspect().slides[0].id;
    let added = h.apply(
        1,
        SceneOp::AddSlideShape {
            slide,
            kind: SlideShapeKind::RoundRect,
            bounds: SceneRect::new(120.0, 120.0, 400.0, 160.0).unwrap(),
            text: "Plan".into(),
            rtl: false,
        },
    );
    assert!(matches!(added, Reply::Applied { .. }));
    let shape = h.slide_detail(slide).shapes.last().unwrap().id;
    (h, slide, shape)
}

/// How the last object of `slide` looks.
fn shape_look(h: &mut Shara2e7Harness, slide: u64) -> Look {
    let last = h.slide_detail(slide).shapes.pop().unwrap();
    last.look.expect("an object with a look")
}

fn format(slide: u64, shape: u64, change: LookChange) -> SceneOp {
    let target = SceneTarget::Shape { slide, shape };
    SceneOp::Format { target, change }
}

/// Each choice changes only its own value, on the slide and in the saved file, and one
/// Undo takes it back.
#[test]
fn every_choice_of_a_look_is_one_undo_step_and_is_saved() {
    let (mut h, slide, shape) = deck_with_text();
    let new = shape_look(&mut h, slide);
    assert_eq!((new.size, new.sizes), (200, false));
    assert_eq!((new.font.as_deref(), new.bold), (Some(""), Some(false)));
    assert_eq!(new.side, Some(TextSide::Left));
    assert_eq!((new.outline_width, new.outline), (113, Some([28, 32, 38])));
    let mut id = 1;
    let mut apply = |h: &mut Shara2e7Harness, op| {
        id += 1;
        match h.apply(id, op) {
            Reply::Applied { patch, .. } => patch.fingerprint,
            other => panic!("expected an applied edit, got {other:?}"),
        }
    };
    let mut look = new;
    apply(&mut h, SceneOp::Undo);
    let mut state = apply(&mut h, SceneOp::Redo);
    for (change, seen) in [
        (LookChange::Font("Arial".into()), false),
        (LookChange::ArabicFont("Amiri".into()), false),
        (LookChange::Size(355), true),
        // There is no bold font in this test, so letters that are bold and italic are drawn
        // as the regular ones. That is why italic comes first.
        (LookChange::Italic(true), true),
        (LookChange::Bold(true), false),
        (LookChange::Underline(true), true),
        (LookChange::Color([200, 0, 40]), true),
        (LookChange::Side(TextSide::Right), true),
        (LookChange::Fill(None), true),
        (LookChange::Fill(Some([240, 220, 10])), true),
        (LookChange::LineWidth(450), true),
        (LookChange::Outline(None), true),
        (LookChange::Outline(Some([0, 90, 200])), true),
        (LookChange::LineWidth(225), true),
    ] {
        let before = slide_pixels(&mut h, slide, false);
        let next = look.with(&change);
        let changed = apply(&mut h, format(slide, shape, change.clone()));
        assert_ne!(changed, state, "{change:?}");
        assert_eq!(shape_look(&mut h, slide), next, "{change:?}");
        let after = slide_pixels(&mut h, slide, false);
        if seen {
            assert_ne!(before, after, "{change:?} is not seen");
        }
        // Chosen again it changes nothing and gets no step.
        assert_eq!(apply(&mut h, format(slide, shape, change.clone())), changed);
        assert_eq!(apply(&mut h, SceneOp::Undo), state, "{change:?}");
        assert_eq!(shape_look(&mut h, slide), look, "{change:?}");
        assert_eq!(slide_pixels(&mut h, slide, false), before, "{change:?}");
        assert_eq!(apply(&mut h, SceneOp::Redo), changed, "{change:?}");
        (look, state) = (next, changed);
    }
    assert_eq!(shape_text(&mut h, slide), "Plan");

    let (_, saved) = h.send(Request::Export(LocalFormat::Pptx), None);
    let Payload::Bytes(saved) = saved else {
        panic!("expected a saved deck");
    };
    let mut again = Shara2e7Harness::ready();
    let open = Request::Open {
        format: LocalFormat::Pptx,
        len: saved.len() as u32,
    };
    assert!(matches!(again.send(open, Some(&saved)).0, Reply::Opened(_)));
    again.apply(1, SceneOp::BeginDeckEdit);
    let slide = again.inspect().slides[0].id;
    assert_eq!(shape_look(&mut again, slide), look);
}

/// The slide of a saved deck with one slide.
fn saved_slide(h: &mut Shara2e7Harness) -> String {
    let (_, saved) = h.send(Request::Export(LocalFormat::Pptx), None);
    let Payload::Bytes(saved) = saved else {
        panic!("expected a saved deck");
    };
    let mut parts = unzip(&saved);
    parts.retain(|name, _| name.starts_with("ppt/slides/slide"));
    assert_eq!(parts.len(), 1);
    String::from_utf8(parts.into_values().next().unwrap()).unwrap()
}

/// The object with the name `name` in the text of a slide.
fn object<'a>(slide: &'a str, name: &str) -> &'a str {
    let at = slide.find(&format!("name=\"{name}\"")).expect(name);
    let rest = &slide[at..];
    let ends = ["</p:sp>", "</p:cxnSp>"];
    &rest[..ends.iter().filter_map(|end| rest.find(end)).min().unwrap()]
}

fn state_after(h: &mut Shara2e7Harness, id: u8, op: SceneOp) -> [u8; 32] {
    match h.apply(id, op) {
        Reply::Applied { patch, .. } => patch.fingerprint,
        other => panic!("expected an applied edit, got {other:?}"),
    }
}

/// "Larger" and "Smaller" move every part of a text by the same step, so a heading stays a
/// heading. The same edits done again after a fault end in the same deck.
#[test]
fn a_step_in_size_keeps_large_and_small_text_apart() {
    let steps = |h: &mut Shara2e7Harness, slide| {
        let shape = h.slide_detail(slide).shapes[3].id;
        let look = |h: &mut Shara2e7Harness| {
            let look = h.slide_detail(slide).shapes[3].look.clone().unwrap();
            (look.size, look.sizes)
        };
        let mut states = Vec::new();
        let step = |larger| format(slide, shape, LookChange::SizeStep(larger));
        assert_eq!(look(h), (180, true));
        states.push(state_after(h, 2, step(true)));
        assert_eq!(look(h), (200, true));
        let xml = saved_slide(h);
        let plain = object(&xml, "Plain");
        assert!(
            plain.contains("sz=\"4200\"") && plain.contains("sz=\"2000\""),
            "{plain}"
        );
        // Back in one step, and again.
        states.push(state_after(h, 3, SceneOp::Undo));
        assert_eq!(look(h), (180, true));
        states.push(state_after(h, 4, SceneOp::Redo));
        assert_eq!(states[0], states[2]);
        // The small part stops at the smallest size, and the heading goes on.
        for id in 5..15 {
            states.push(state_after(h, id, step(false)));
        }
        assert_eq!(look(h), (40, true));
        let xml = saved_slide(h);
        assert!(object(&xml, "Plain").contains("sz=\"2200\""));
        states
    };
    let (mut h, slide) = editing("fills.pptx");
    let first = steps(&mut h, slide);
    let (mut again, slide) = editing("fills.pptx");
    assert_eq!(steps(&mut again, slide), first);
}

/// A picture, a gradient and a pattern are told apart from a colour and from nothing, and a
/// person can put a colour or nothing in their place, whatever the engine reads them as.
#[test]
fn a_fill_that_is_no_colour_is_named_and_can_be_replaced() {
    let (mut h, slide) = editing("fills.pptx");
    let looks = |h: &mut Shara2e7Harness| -> Vec<(u64, Look)> {
        let shapes = h.slide_detail(slide).shapes;
        shapes
            .into_iter()
            .map(|s| (s.id, s.look.unwrap()))
            .collect()
    };
    let start = looks(&mut h);
    let kinds: Vec<_> = start
        .iter()
        .map(|(_, look)| (look.fill_kind, look.fill))
        .collect();
    let plain = Some([0xEE, 0xF2, 0xFF]);
    assert_eq!(
        kinds,
        [
            (Some(FillKind::Picture), None),
            (Some(FillKind::Gradient), None),
            (Some(FillKind::Other), None),
            (None, plain),
            (None, None),
            (None, None),
        ]
    );
    // [which, the colour, what is there after it]. The first colour of the gradient and of
    // the pattern are what the engine reads for them.
    let mut id = 1;
    let mut apply = |h: &mut Shara2e7Harness, op| {
        id += 1;
        state_after(h, id, op)
    };
    for (n, color, wanted) in [
        (0, Some([1, 2, 3]), Some([1, 2, 3])),
        (0, None, None),
        (1, Some([0x25, 0x63, 0xEB]), Some([0x25, 0x63, 0xEA])),
        (1, Some([0x25, 0x63, 0xEC]), Some([0x25, 0x63, 0xEC])),
        (1, None, None),
        (2, Some([0xAA, 0, 0]), Some([0xAA, 0, 1])),
        (2, None, None),
        (3, None, None),
        (4, Some([9, 9, 9]), Some([9, 9, 9])),
    ] {
        let was = slide_pixels(&mut h, slide, false);
        apply(&mut h, format(slide, start[n].0, LookChange::Fill(color)));
        let look = looks(&mut h)[n].1.clone();
        assert_eq!((look.fill_kind, look.fill), (None, wanted), "{n} {color:?}");
        let xml = saved_slide(&mut h);
        let name = ["Picture", "Gradient", "Pattern", "Plain", "None"][n];
        for left in ["blipFill", "gradFill", "pattFill"] {
            assert!(!object(&xml, name).contains(left), "{name}: {left}");
        }
        // The other objects are as they were.
        let others = [
            ("Picture", "blipFill"),
            ("Gradient", "gradFill"),
            ("Pattern", "pattFill"),
        ];
        for (_, (name, kept)) in others.into_iter().enumerate().filter(|(i, _)| *i != n) {
            assert!(object(&xml, name).contains(kept), "{name}: {kept}");
        }
        assert_ne!(slide_pixels(&mut h, slide, false), was, "{n} {color:?}");
        // One Undo brings the original fill back.
        apply(&mut h, SceneOp::Undo);
        assert_eq!(looks(&mut h), start);
    }
    // First a colour, then nothing: the picture does not come back.
    let picture = start[0].0;
    apply(
        &mut h,
        format(slide, picture, LookChange::Fill(Some([1, 2, 3]))),
    );
    let none = apply(&mut h, format(slide, picture, LookChange::Fill(None)));
    assert_eq!(looks(&mut h)[0].1.fill_kind, None);
    assert!(!object(&saved_slide(&mut h), "Picture").contains("blipFill"));
    // Nothing twice is still nothing, and no step.
    let again = apply(&mut h, format(slide, picture, LookChange::Fill(None)));
    assert_eq!(again, none);
    apply(&mut h, SceneOp::Undo);
    assert_eq!(looks(&mut h)[0].1.fill, Some([1, 2, 3]));
    apply(&mut h, SceneOp::Undo);
    assert_eq!(looks(&mut h), start);
    apply(&mut h, SceneOp::Redo);
    apply(&mut h, SceneOp::Redo);
    assert_eq!(looks(&mut h)[0].1.fill_kind, None);
}

/// The same fills in open shapes, whose outlines have ends. The engine draws an end as a filled
/// shape, and that is not taken for the fill: the pattern is still named as a special one.
#[test]
fn the_ends_of_an_outline_are_not_taken_for_a_fill() {
    let (mut h, slide) = editing("fills-with-line-ends.pptx");
    let mut kinds = Vec::new();
    // What is not clear at once is known after the next request.
    for _ in 0..2 {
        let shapes = h.slide_detail(slide).shapes;
        kinds = shapes
            .into_iter()
            .map(|shape| shape.look.unwrap())
            .map(|look| (look.fill_kind, look.fill))
            .collect();
    }
    assert_eq!(
        kinds,
        [
            (Some(FillKind::Picture), None),
            (Some(FillKind::Gradient), None),
            (Some(FillKind::Other), None),
            (None, Some([0xEE, 0xF2, 0xFF])),
            (None, None),
            (None, None),
        ]
    );
}

/// Each shape that is not clear is drawn alone, which takes long for a large photo. So only a
/// few are for one request. The others are told as a special fill until their turn comes.
#[test]
fn only_a_few_fills_are_looked_up_alone_for_one_request() {
    let (mut h, slide) = editing("broken-photos.pptx");
    let mut told = Vec::new();
    for _ in 0..4 {
        let kinds: Vec<_> = h
            .slide_detail(slide)
            .shapes
            .into_iter()
            .map(|shape| shape.look.unwrap().fill_kind)
            .collect();
        assert_eq!(kinds.len(), 12);
        let known = [Some(FillKind::Picture), Some(FillKind::Other)];
        assert!(kinds.iter().all(|kind| known.contains(kind)), "{kinds:?}");
        told.push(kinds.iter().filter(|kind| **kind == known[0]).count());
    }
    assert_eq!(told, [4, 8, 12, 12]);
}

/// The outline of the object `name` in the text of a slide, or nothing.
fn line_of<'a>(slide: &'a str, name: &str) -> &'a str {
    let own = object(slide, name);
    // Not `<a:lnRef`, which names the outline of the style.
    let Some(at) = ["<a:ln ", "<a:ln>", "<a:ln/>"]
        .iter()
        .filter_map(|tag| own.find(tag))
        .min()
    else {
        return "";
    };
    let rest = &own[at..];
    let tag = rest.find('>').unwrap() + 1;
    if rest[..tag].ends_with("/>") {
        return &rest[..tag];
    }
    let end = "</a:ln>";
    &rest[..rest.find(end).unwrap() + end.len()]
}

/// Another width or another colour alone leaves the rest of an outline in the file: the other
/// one of the two, its dashes and its ends. That holds for a thin outline and for a line too.
/// Undo brings the old outline back as it was, and Redo the new one.
#[test]
fn a_new_width_or_color_of_an_outline_keeps_everything_else() {
    let (mut h, slide) = editing("fills.pptx");
    let shapes = h.slide_detail(slide).shapes;
    let start = saved_slide(&mut h);
    let mut id = 1;
    let mut apply = |h: &mut Shara2e7Harness, op| {
        id += 1;
        state_after(h, id, op)
    };
    for (n, name, width) in [
        (3, "Plain", "38100"),
        (4, "None", "3175"),
        (5, "Bracket", "38100"),
    ] {
        let look = shapes[n].look.clone().unwrap();
        let was = line_of(&start, name);
        let wide = was.replace(&format!("w=\"{width}\""), "w=\"57150\"");
        let red = was.replace("schemeClr val=\"accent1\"", "srgbClr val=\"C80028\"");
        assert!(wide != was && red != was, "{was}");
        for (change, wanted) in [
            (LookChange::LineWidth(450), wide),
            (LookChange::Outline(Some([200, 0, 40])), red),
        ] {
            let seen = slide_pixels(&mut h, slide, false);
            apply(&mut h, format(slide, shapes[n].id, change.clone()));
            let now = h.slide_detail(slide).shapes[n].look.clone().unwrap();
            assert_eq!(now, look.with(&change), "{name} {change:?}");
            assert_eq!(line_of(&saved_slide(&mut h), name), wanted, "{change:?}");
            assert_ne!(slide_pixels(&mut h, slide, false), seen, "{name}");
            apply(&mut h, SceneOp::Undo);
            assert_eq!(h.slide_detail(slide).shapes, shapes);
            assert_eq!(line_of(&saved_slide(&mut h), name), was);
            apply(&mut h, SceneOp::Redo);
            assert_eq!(line_of(&saved_slide(&mut h), name), wanted, "{change:?}");
            apply(&mut h, SceneOp::Undo);
        }
    }
    // The width it has is no change, so the file keeps its exact one.
    let state = apply(&mut h, SceneOp::Redo);
    let same = format(slide, shapes[4].id, LookChange::LineWidth(25));
    assert_eq!(apply(&mut h, same), state);
    assert!(line_of(&saved_slide(&mut h), "None").contains("w=\"3175\""));
}

/// An outline can come from the style of a shape or from the layout, and a connector has a line
/// like an outline. For a new width or a new colour alone, only that is written. The rest stays
/// that of the theme, and the rest of the slide stays as it was.
#[test]
fn a_new_width_or_color_leaves_the_rest_to_the_style_and_the_layout() {
    const ORANGE: [u8; 3] = [0xF9, 0x73, 0x16];
    const BLUE: [u8; 3] = [0x25, 0x63, 0xEB];
    const RED: &str = "<a:solidFill><a:srgbClr val=\"C80028\"/></a:solidFill>";
    let (mut h, slide) = editing("styled-outlines.pptx");
    let shapes = h.slide_detail(slide).shapes;
    let start = saved_slide(&mut h);
    let mut id = 1;
    let mut apply = |h: &mut Shara2e7Harness, op| {
        id += 1;
        state_after(h, id, op)
    };
    // Its name in the file, its colour, and its width as shown and as the file has it.
    let objects = [
        ("Styled", ORANGE, 200, ""),
        ("Placeholder", ORANGE, 300, ""),
        ("Grouped", ORANGE, 200, ""),
        ("Grouped own", BLUE, 100, "12700"),
        ("Straight Connector 6", BLUE, 225, "28575"),
        ("Own", BLUE, 100, "12700"),
        ("Straight Connector 8", BLUE, 75, ""),
    ];
    assert_eq!(shapes.len(), objects.len());
    for (shape, (name, color, shown, width)) in shapes.iter().zip(objects) {
        let look = shape.look.clone().unwrap();
        assert_eq!(
            (look.outline, look.outline_width),
            (Some(color), shown),
            "{name}"
        );
        assert_eq!(look.connector, name.starts_with("Straight"), "{name}");
        let was = line_of(&start, name);
        let (wide, red) = if was.is_empty() {
            (
                "<a:ln w=\"57150\"/>".to_owned(),
                format!("<a:ln>{RED}</a:ln>"),
            )
        } else if width.is_empty() {
            (
                was.replace("<a:ln>", "<a:ln w=\"57150\">"),
                was.replace("<a:ln>", &format!("<a:ln>{RED}")),
            )
        } else {
            (
                was.replace(&format!("w=\"{width}\""), "w=\"57150\""),
                was.replace("schemeClr val=\"accent1\"", "srgbClr val=\"C80028\""),
            )
        };
        assert!(wide != was && red != was, "{was}");
        for (change, wanted) in [
            (LookChange::LineWidth(450), wide),
            (LookChange::Outline(Some([200, 0, 40])), red),
        ] {
            let seen = slide_pixels(&mut h, slide, false);
            let changed = apply(&mut h, format(slide, shape.id, change.clone()));
            let mut now = h.slide_detail(slide).shapes;
            let new = shapes.iter().position(|old| old.id == shape.id).unwrap();
            assert_eq!(now[new].look, Some(look.with(&change)), "{name} {change:?}");
            now[new].look = Some(look.clone());
            assert_eq!(now, shapes, "{name} {change:?}");
            assert_ne!(slide_pixels(&mut h, slide, false), seen, "{name}");
            let xml = saved_slide(&mut h);
            assert_eq!(line_of(&xml, name), wanted, "{name} {change:?}");
            let at = xml.find(&format!("name=\"{name}\"")).unwrap();
            let (before, after) = xml.split_at(at);
            let back = format!("{before}{}", after.replacen(&wanted, was, 1));
            assert_eq!(back, start, "{name} {change:?}");
            let undone = apply(&mut h, SceneOp::Undo);
            assert_ne!(undone, changed, "{name}: the page would show the old one");
            assert_eq!(h.slide_detail(slide).shapes, shapes);
            assert_eq!(saved_slide(&mut h), start, "{name} {change:?}");
            assert_eq!(apply(&mut h, SceneOp::Redo), changed);
            assert_eq!(saved_slide(&mut h), xml, "{name} {change:?}");
            assert_eq!(apply(&mut h, SceneOp::Undo), undone);
        }
        // The width it has is no change.
        let state = apply(&mut h, SceneOp::Redo);
        let same = format(slide, shape.id, LookChange::LineWidth(shown));
        assert_eq!(apply(&mut h, same), state, "{name}");
        apply(&mut h, SceneOp::Undo);
        assert_eq!(saved_slide(&mut h), start, "{name}");
    }
}

/// A copy of a slide has the new line of a connector too.
#[test]
fn a_copy_of_a_slide_keeps_the_new_line_of_a_connector() {
    let (mut h, slide) = editing("styled-outlines.pptx");
    let connector = h.slide_detail(slide).shapes[6].id;
    let changes = [
        LookChange::LineWidth(450),
        LookChange::Outline(Some([200, 0, 40])),
    ];
    for (id, change) in (2..).zip(changes) {
        state_after(&mut h, id, format(slide, connector, change));
    }
    state_after(&mut h, 4, SceneOp::DuplicateSlide { slide });
    let looks = |h: &mut Shara2e7Harness, slide| -> Vec<_> {
        let shapes = h.slide_detail(slide).shapes;
        shapes.into_iter().map(|shape| shape.look).collect()
    };
    let copy = h.inspect().slides[1].id;
    let old = looks(&mut h, slide);
    assert_eq!(old[6].as_ref().unwrap().outline_width, 450);
    assert_eq!(looks(&mut h, copy), old);
}

/// A connector has no fill and no text, and what has no outline has no width of one. Nothing of
/// the deck changes then.
#[test]
fn what_an_object_does_not_have_is_refused() {
    let connector = [
        LookChange::Fill(Some([1, 2, 3])),
        LookChange::Fill(None),
        LookChange::Bold(true),
        LookChange::Size(200),
        LookChange::Color([1, 2, 3]),
    ];
    for (file, n, changes) in [
        ("styled-outlines.pptx", 4, &connector[..]),
        ("styled-outlines.pptx", 6, &connector[..]),
        ("fills.pptx", 0, &[LookChange::LineWidth(450)][..]),
    ] {
        let (mut h, slide) = editing(file);
        let shapes = h.slide_detail(slide).shapes;
        let start = saved_slide(&mut h);
        for (id, change) in (2..).zip(changes) {
            let reply = h.apply(id, format(slide, shapes[n].id, change.clone()));
            assert!(
                matches!(
                    reply,
                    Reply::Failed {
                        code: WebErrorCode::Unsupported,
                        ..
                    }
                ),
                "{file} {change:?}: {reply:?}"
            );
        }
        assert_eq!(h.slide_detail(slide).shapes, shapes, "{file}");
        assert_eq!(saved_slide(&mut h), start, "{file}");
    }
}

/// An object without text has the name of what it is, in both languages.
#[test]
fn an_object_without_text_is_named() {
    let (mut h, slide) = editing("styled-outlines.pptx");
    let names: Vec<_> = h
        .slide_detail(slide)
        .shapes
        .into_iter()
        .map(|shape| shape.name.map(|name| (name.en, name.ar)))
        .collect();
    let name = |en: &str, ar: &str| Some((en.to_owned(), ar.to_owned()));
    let rectangle = name("Rectangle", "مستطيل");
    assert_eq!(names[0], rectangle);
    assert_eq!(names[3], name("Ellipse", "شكل بيضاوي"));
    // The connectors have a name in the file, and the one between them has text.
    assert_eq!(names[4..], [None, None, None]);

    let (mut h, slide, _) = deck_with_text();
    assert_eq!(h.slide_detail(slide).shapes.last().unwrap().name, None);
    for (id, kind, wanted) in [
        (2, SlideShapeKind::TextBox, name("Text box", "مربع نص")),
        (3, SlideShapeKind::Line, name("Line", "خط")),
        (4, SlideShapeKind::Rect, rectangle),
    ] {
        let bounds = SceneRect::new(20.0, 20.0, 60.0, 40.0).unwrap();
        let added = SceneOp::AddSlideShape {
            slide,
            kind,
            bounds,
            text: String::new(),
            rtl: false,
        };
        state_after(&mut h, id, added);
        let shape = h.slide_detail(slide).shapes.pop().unwrap();
        let name = shape.name.map(|name| (name.en, name.ar));
        assert_eq!(name, wanted);
    }
}

/// A font of its own can be taken away again: the file then names none, and the text goes
/// by the theme.
#[test]
fn a_text_goes_back_to_the_font_of_its_theme() {
    let (mut h, slide, shape) = deck_with_text();
    let before = saved_slide(&mut h);
    let theme = state_after(&mut h, 2, format(slide, shape, LookChange::Bold(true)));
    for (id, name) in [(3, "Arial"), (5, "Georgia")] {
        state_after(
            &mut h,
            id,
            format(slide, shape, LookChange::Font(name.into())),
        );
        assert!(saved_slide(&mut h).contains(name));
        let back = format(slide, shape, LookChange::Font(String::new()));
        assert_eq!(state_after(&mut h, id + 1, back), theme);
        assert_eq!(shape_look(&mut h, slide).font.as_deref(), Some(""));
    }
    let after = saved_slide(&mut h);
    let fonts = |xml: &str| xml.matches("<a:latin").count();
    assert_eq!(fonts(&after), fonts(&before));
}

/// Letters in a style of their own show as "not all the same", and one choice makes them
/// alike without touching the rest of their style. An object without a look says so.
#[test]
fn a_look_tells_what_is_not_the_same_everywhere() {
    let (mut h, slide, shape) = deck_with_text();
    let on = TextPlace::On(SceneTarget::Shape { slide, shape });
    h.apply(2, format(slide, shape, LookChange::Italic(true)));
    h.apply(3, typing(on, "Plan", 4..4, "\n", TypeJoin::New));
    // A line without letters does not count, but its first letter gets the look.
    h.apply(4, format(slide, shape, LookChange::Size(300)));
    h.apply(5, typing(on, "Plan\n", 5..5, "Two", TypeJoin::New));
    let look = shape_look(&mut h, slide);
    assert_eq!((look.size, look.sizes), (300, false));
    assert_eq!(look.italic, Some(true));
    // Typing after a choice is a step of its own.
    h.apply(6, SceneOp::Undo);
    assert_eq!(shape_text(&mut h, slide), "Plan\n");
    assert_eq!(shape_look(&mut h, slide).size, 300);

    let (mut h, slide) = editing("fitted.pptx");
    let shapes = h.slide_detail(slide).shapes;
    for shape in &shapes {
        let lettered = shape.look.as_ref().is_some_and(|look| !look.connector);
        assert_eq!(lettered, shape.editable);
        if !shape.editable {
            assert!(matches!(
                h.apply(9, format(slide, shape.id, LookChange::Bold(true))),
                Reply::Failed {
                    code: WebErrorCode::Unsupported,
                    ..
                }
            ));
        }
    }
}

fn shape_text(h: &mut Shara2e7Harness, slide: u64) -> String {
    h.slide_detail(slide).shapes.last().unwrap().text.clone()
}

#[test]
fn typing_on_a_slide_is_one_undo_step_and_refuses_a_stale_text() {
    let (mut h, slide, shape) = deck_with_text();
    let on = TextPlace::On(SceneTarget::Shape { slide, shape });
    for (id, op) in [
        (2, typing(on, "Plan", 4..4, " A", TypeJoin::New)),
        (3, typing(on, "Plan A", 6..6, "\nTwo", TypeJoin::Run)),
        (4, typing(on, "Plan A\nTwo", 0..4, "Idea", TypeJoin::Step)),
    ] {
        assert!(matches!(h.apply(id, op), Reply::Applied { .. }));
    }
    assert_eq!(shape_text(&mut h, slide), "Idea A\nTwo");

    // A change made to another text is refused, and changes nothing.
    assert!(matches!(
        h.apply(5, typing(on, "Plan", 0..4, "Lost", TypeJoin::Run)),
        Reply::Failed {
            code: WebErrorCode::Conflict,
            ..
        }
    ));
    assert_eq!(shape_text(&mut h, slide), "Idea A\nTwo");

    assert!(matches!(h.apply(6, SceneOp::Undo), Reply::Applied { .. }));
    assert_eq!(shape_text(&mut h, slide), "Plan", "one Undo, one visit");

    // Notes are typed in the same way, and are a step of their own.
    let notes = TextPlace::Notes(slide);
    h.apply(7, typing(notes, "", 0..0, "Say", TypeJoin::New));
    h.apply(8, typing(notes, "Say", 3..3, " hello", TypeJoin::Run));
    assert_eq!(h.slide_detail(slide).notes, "Say hello");
    h.apply(9, SceneOp::Undo);
    assert_eq!(h.slide_detail(slide).notes, "");
    assert_eq!(shape_text(&mut h, slide), "Plan");
}

#[test]
fn the_slide_is_drawn_without_the_text_the_caret_is_in() {
    let (mut h, slide, shape) = deck_with_text();
    let whole = slide_pixels(&mut h, slide, false);
    let small = slide_pixels(&mut h, slide, true);
    let target = SceneTarget::Shape { slide, shape };

    // The same slide with the text deleted: the text is in both pictures.
    let wipe = typing(TextPlace::On(target), "Plan", 0..4, "", TypeJoin::New);
    assert!(matches!(h.apply(2, wipe), Reply::Applied { .. }));
    let bare = slide_pixels(&mut h, slide, false);
    assert!(bare != whole, "the slide shows its text");
    assert!(
        slide_pixels(&mut h, slide, true) != small,
        "so does its preview"
    );
    assert!(matches!(h.apply(3, SceneOp::Undo), Reply::Applied { .. }));
    assert!(slide_pixels(&mut h, slide, false) == whole);

    let style = text_style(&mut h, Some(target)).expect("a style");
    assert_eq!(style.target, target);
    // The corners are round, with a sixth of the height as radius. The engine keeps text
    // clear of them on all four sides.
    let clear = 160.0 / 6.0 * (1.0 - std::f32::consts::FRAC_1_SQRT_2);
    let b = style.bounds;
    for (now, want) in [
        (b.x(), 120.0 + clear),
        (b.y(), 120.0 + clear),
        (b.w(), 400.0 - 2.0 * clear),
        (b.h(), 160.0 - 2.0 * clear),
    ] {
        assert!((now - want).abs() < 0.05, "{b:?}: {now} is not {want}");
    }
    assert!(style.size() > 0.0 && !style.rtl);
    assert!(
        slide_pixels(&mut h, slide, false) == bare,
        "all of the text and nothing else is left out"
    );
    assert!(
        slide_pixels(&mut h, slide, true) == small,
        "previews keep it"
    );
    assert_eq!(shape_text(&mut h, slide), "Plan", "it is only not drawn");

    assert_eq!(text_style(&mut h, None), None);
    assert!(slide_pixels(&mut h, slide, false) == whole, "it is back");
}

#[test]
fn the_worker_hands_over_only_the_fonts_it_draws_with() {
    let (mut h, _, _) = deck_with_text();
    let mut ask = |family| h.send(Request::Scene(SceneRequest::Face(family)), None);
    for (family, file) in [
        (FaceFamily::Carlito, support::drawn_latin_font()),
        (FaceFamily::NotoNaskhArabic, support::drawn_arabic_font()),
    ] {
        let (reply, payload) = ask(family);
        assert_eq!(
            reply,
            Reply::Bytes {
                len: file.len() as u32
            }
        );
        assert!(matches!(payload, Payload::Bytes(bytes) if bytes == file));
    }
    assert!(matches!(
        ask(FaceFamily::Caladea).0,
        Reply::Failed {
            code: WebErrorCode::Unsupported,
            ..
        }
    ));
}

thread_local! {
    /// How many pixels the page of a slide covers. As in the browser, the page asks for its
    /// slide in the size it has at that moment.
    static PAGE_EDGE: std::cell::Cell<u32> = const { std::cell::Cell::new(320) };
}

impl Editor for Shara2e7EditorState {
    fn news(&mut self, news: HostAction, sup: &mut WorkerSupervisor) -> Vec<HostAction> {
        let mut out = Vec::new();
        match news {
            HostAction::SceneDeck(summary) => {
                self.on_summary(summary);
                if let Some(slide) = self.active_slide {
                    out.extend(sup.scene_slide_detail(slide));
                    out.extend(sup.scene_render_slide(slide, PAGE_EDGE.get(), false));
                }
            }
            HostAction::SceneSlideDetail { rev, detail } => self.on_slide_detail(detail, rev),
            HostAction::SceneTextStyle(None) => self.shape_text.close(),
            HostAction::SceneTextStyle(style) => self.shape_text.style = style,
            HostAction::EditRejected(code) | HostAction::SceneInspectFailed(code) => {
                panic!("the deck refused: {code:?}")
            }
            HostAction::SceneSlideDetailFailed { code, .. } => panic!("no slide: {code:?}"),
            _ => {}
        }
        out
    }

    fn restarted(&mut self, held: bool) {
        assert!(!held, "typed text goes on by itself");
        self.on_worker_restarted(0, held);
    }

    fn draft(&mut self) -> &mut TextDraft {
        &mut self.shape_text
    }

    fn target(&self) -> Option<SceneTarget> {
        self.text_target()
    }

    fn is_due(&self) -> bool {
        self.text_is_due()
    }

    fn take(&mut self) -> Vec<SceneOp> {
        self.take_text_edits()
    }

    fn left(&mut self, op: SceneOp) {
        self.sent(op);
    }

    fn unsaved_kind(&self) -> &'static str {
        self.unsaved()
    }

    fn in_document(&self) -> String {
        self.selected_shape_summary()
            .map(|shape| shape.text.clone())
            .expect("a selected shape")
    }
}

/// The deck of the browser tests, opened to view and then edited, as people do.
#[test]
fn text_typed_in_a_deck_outlives_its_worker() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/web/fixtures/notes.pptx");
    let bytes: std::rc::Rc<[u8]> = std::fs::read(path).expect("the fixture").into();
    typed_text_outlives_its_worker(|| {
        let source = DocSource::Bytes {
            format: LocalFormat::Pptx,
            bytes: bytes.clone(),
        };
        let mut shell = Shell::<Shara2e7Session, _>::open(
            WebEngine::Shara2e7,
            Shara2e7EditorState::default(),
            source,
        );
        shell.edit(SceneOp::BeginDeckEdit);
        assert!(shell.editor.is_editing_mode());
        let detail = shell.editor.active_slide_detail().expect("the slide");
        let first = detail.shapes[0].id;
        shell.editor.select_shape(Some(first));
        shell.enter_text();
        shell
    });
}

/// The log joins the edits of a visit. A worker that is given the joined edit ends in the
/// same state as the one that saw every letter, and Undo and Redo do the same there.
#[test]
fn a_visit_joined_in_the_log_replays_to_the_same_deck() {
    let fingerprint = |reply: Reply| match reply {
        Reply::Applied { patch, .. } => patch.fingerprint,
        other => panic!("expected an applied edit, got {other:?}"),
    };
    let (mut each, slide, shape) = deck_with_text();
    let (mut joined, ..) = deck_with_text();
    let on = TextPlace::On(SceneTarget::Shape { slide, shape });
    for (place, start, first) in [(on, "Plan", 10), (TextPlace::Notes(slide), "", 40)] {
        let end = start.len();
        let mut now = start.to_owned();
        let mut visit: Option<TypedText> = None;
        let mut last = [0; 32];
        // Two paragraphs, a letter taken back, and a word put before what was typed.
        for (i, (range, text)) in [
            (end..end, "one"),
            (end + 3..end + 3, "\ntwo"),
            (end + 6..end + 7, ""),
            (end..end, "a\nb "),
        ]
        .into_iter()
        .enumerate()
        {
            let join = if i == 0 { TypeJoin::New } else { TypeJoin::Run };
            let op = typing(place, &now, range, text, join);
            let SceneOp::Type(edit) = &op else {
                unreachable!()
            };
            now = edit.apply(&now).unwrap();
            visit = Some(match visit {
                Some(visit) => visit.then(edit).expect("one run"),
                None => edit.clone(),
            });
            last = fingerprint(each.apply(first + i as u8, op.clone()));
        }
        let visit = SceneOp::Type(visit.unwrap());
        assert_eq!(fingerprint(joined.apply(first, visit)), last);
        assert_eq!(joined.dispatcher.rev(), each.dispatcher.rev());
        for (id, op) in [(first + 20, SceneOp::Undo), (first + 21, SceneOp::Redo)] {
            let undone = matches!(op, SceneOp::Undo);
            let state = fingerprint(each.apply(id, op.clone()));
            assert_eq!(fingerprint(joined.apply(id, op)), state);
            let detail = joined.slide_detail(slide);
            let text = match place {
                TextPlace::Notes(_) => detail.notes,
                TextPlace::On(_) => detail.shapes.last().unwrap().text.clone(),
            };
            assert_eq!(text, if undone { start } else { now.as_str() });
        }
    }
}

/// `fitted.pptx` has a box that is as high as its text, one whose text shrinks to fit, and
/// a connector. A visit joined in the log changes the box and the size of the text as the
/// letters did one by one, and Undo brings both back.
#[test]
fn boxes_that_fit_their_text_replay_to_the_same_deck() {
    let fingerprint = |reply: Reply| match reply {
        Reply::Applied { patch, .. } => patch.fingerprint,
        other => panic!("expected an applied edit, got {other:?}"),
    };
    let (mut each, slide) = editing("fitted.pptx");
    let (mut joined, _) = editing("fitted.pptx");
    let opened = each.slide_detail(slide).shapes;
    assert_eq!(opened.len(), 3);
    for (index, start, first) in [(0, "Grow", 10), (1, "Shrink", 60)] {
        let shape = opened[index].id;
        let target = SceneTarget::Shape { slide, shape };
        let size = text_style(&mut each, Some(target)).expect("a style").size();
        text_style(&mut each, None);
        let mut now = start.to_owned();
        let mut visit: Option<TypedText> = None;
        let mut last = [0; 32];
        for i in 0..9u8 {
            let join = if i == 0 { TypeJoin::New } else { TypeJoin::Run };
            // Lines are added, and the last of them is taken back.
            let (range, text) = if i == 8 {
                (now.len() - 5..now.len(), "")
            } else {
                (now.len()..now.len(), "\nline")
            };
            let op = typing(TextPlace::On(target), &now, range, text, join);
            let SceneOp::Type(edit) = &op else {
                unreachable!()
            };
            now = edit.apply(&now).unwrap();
            visit = Some(match visit {
                Some(visit) => visit.then(edit).expect("one run"),
                None => edit.clone(),
            });
            last = fingerprint(each.apply(first + i, op.clone()));
        }
        let visit = SceneOp::Type(visit.unwrap());
        assert_eq!(fingerprint(joined.apply(first, visit)), last);

        let (was, is) = (
            opened[index].bounds,
            joined.slide_detail(slide).shapes[index].bounds,
        );
        let typed = text_style(&mut joined, Some(target))
            .expect("a style")
            .size();
        text_style(&mut joined, None);
        if index == 0 {
            assert!(is.h() > was.h() + 100.0, "the box grows: {was:?} {is:?}");
            assert_eq!(typed, size);
        } else {
            assert_eq!(is, was);
            assert!(typed < size, "the text shrinks: {typed} of {size}");
        }
        for (now, before) in [(is.x(), was.x()), (is.y(), was.y()), (is.w(), was.w())] {
            assert!(
                (now - before).abs() < 0.01,
                "only its height: {is:?} {was:?}"
            );
        }

        for (id, op) in [(first + 20, SceneOp::Undo), (first + 21, SceneOp::Redo)] {
            let undone = matches!(op, SceneOp::Undo);
            let state = fingerprint(each.apply(id, op.clone()));
            assert_eq!(fingerprint(joined.apply(id, op)), state);
            let bounds = joined.slide_detail(slide).shapes[index].bounds;
            assert_eq!(bounds, if undone { was } else { is });
        }
    }
}

#[test]
fn a_box_as_high_as_its_text_keeps_its_height_while_the_text_is_open() {
    let (mut h, slide) = editing("fitted.pptx");
    let shapes = h.slide_detail(slide).shapes;
    let grows = SceneTarget::Shape {
        slide,
        shape: shapes[0].id,
    };
    text_style(&mut h, Some(grows)).expect("a style");
    let pixels = slide_pixels(&mut h, slide, false);
    // Slides are 960 wide and drawn 640 wide.
    let at = |x: usize, y: usize| {
        let i = ((y * 2 / 3) * 640 + x * 2 / 3) * 4;
        &pixels[i..i + 3]
    };
    for (x, y) in [(110, 106), (390, 106), (110, 153), (390, 153)] {
        assert_eq!(at(x, y), [0xEE, 0xF2, 0xFF], "the box at {x},{y}");
    }

    // The caret goes where the engine puts the text: past the wide margin, in the middle.
    let style = text_style(
        &mut h,
        Some(SceneTarget::Shape {
            slide,
            shape: shapes[1].id,
        }),
    )
    .expect("a style");
    let (left, right) = (40.0, 9.6);
    assert!((style.inset.x() - right).abs() < 0.01);
    assert!((style.bounds.x() + style.inset.x() - (500.0 + left)).abs() < 0.01);
    assert!((style.bounds.x() + style.bounds.w() - 800.0).abs() < 0.01);
    assert_eq!(style.stand, TextStand::Middle);
}

/// The parts of a saved deck. A part that is missing or cut short ends the test.
fn parts(file: &[u8]) -> std::collections::HashMap<String, String> {
    let word = |at: usize| usize::from(u16::from_le_bytes([file[at], file[at + 1]]));
    let long = |at: usize| word(at) + (word(at + 2) << 16);
    let end = (0..=file.len() - 22)
        .rev()
        .find(|at| file[*at..].starts_with(b"PK\x05\x06"))
        .expect("a ZIP file");
    let mut at = long(end + 16);
    (0..word(end + 10))
        .map(|_| {
            let (packed, name, local) = (long(at + 20), word(at + 28), long(at + 42));
            let path = String::from_utf8(file[at + 46..at + 46 + name].to_vec()).expect("a name");
            let data = local + 30 + word(local + 26) + word(local + 28);
            let raw = &file[data..data + packed];
            let bytes = match word(at + 10) {
                0 => raw.to_vec(),
                _ => miniz_oxide::inflate::decompress_to_vec(raw).expect("a whole part"),
            };
            at += 46 + name + word(at + 30) + word(at + 32);
            (path, String::from_utf8_lossy(&bytes).into_owned())
        })
        .collect()
}

/// The value of `name` in every `tag` of `xml`, with the whole tag.
fn attributes<'a>(xml: &'a str, tag: &str, name: &str) -> Vec<(&'a str, &'a str)> {
    let name = format!(" {name}=\"");
    xml.split(&format!("<{tag} "))
        .skip(1)
        .map(|rest| {
            // The space in front of the first name belongs to it.
            let start = rest.as_ptr() as usize - xml.as_ptr() as usize - 1;
            let tag = xml[start..].split('>').next().unwrap();
            let from = tag.find(&name).expect("the attribute") + name.len();
            (tag, tag[from..].split('"').next().unwrap())
        })
        .collect()
}

/// A slide as the file has it, in the order the file shows them.
#[derive(Debug)]
struct SavedSlide {
    part: String,
    number: String,
    hidden: bool,
    texts: Vec<String>,
    notes: Option<String>,
}

fn saved_slides(file: &[u8]) -> Vec<SavedSlide> {
    let parts = parts(file);
    let texts = |xml: &str| -> Vec<String> {
        let texts = xml.split("<a:t>").skip(1);
        texts
            .map(|rest| rest.split("</a:t>").next().unwrap().to_owned())
            .collect()
    };
    let rels = &parts["ppt/_rels/presentation.xml.rels"];
    let list = &parts["ppt/presentation.xml"];
    let numbers = attributes(list, "p:sldId", "id");
    let links = attributes(list, "p:sldId", "r:id");
    let slides: Vec<_> = numbers
        .into_iter()
        .zip(links)
        .map(|((_, number), (_, link))| {
            let targets = attributes(rels, "Relationship", "Target");
            let ids = attributes(rels, "Relationship", "Id");
            let place = ids.iter().position(|id| id.1 == link).expect("the slide");
            let file = targets[place].1.rsplit('/').next().unwrap();
            let part = format!("ppt/slides/{file}");
            let xml = &parts[&part];
            let root = &xml[xml.find("<p:sld ").expect("a slide")..];
            let root = root.split('>').next().unwrap();
            let own = &parts[&format!("ppt/slides/_rels/{file}.rels")];
            let notes = attributes(own, "Relationship", "Target")
                .into_iter()
                .find(|(tag, _)| tag.contains("/relationships/notesSlide\""))
                .map(|(_, target)| {
                    let notes = target.rsplit('/').next().unwrap();
                    // Notes and slide have to name each other.
                    let back = &parts[&format!("ppt/notesSlides/_rels/{notes}.rels")];
                    assert!(back.contains(&format!("slides/{file}\"")), "{part}: {back}");
                    texts(&parts[&format!("ppt/notesSlides/{notes}")]).concat()
                });
            SavedSlide {
                hidden: root.contains(" show=\"0\"") || root.contains(" show=\"false\""),
                number: number.to_owned(),
                texts: texts(xml),
                part,
                notes,
            }
        })
        .collect();
    // No slide is left in the file that nothing shows.
    let mut there: Vec<_> = parts
        .keys()
        .filter(|name| name.starts_with("ppt/slides/slide"))
        .collect();
    let mut shown: Vec<_> = slides.iter().map(|slide| &slide.part).collect();
    there.sort();
    shown.sort();
    assert_eq!(there, shown);
    slides
}

#[test]
fn saved_slides_keep_their_order_number_notes_and_hiding() {
    let open = |bytes: &[u8]| {
        let mut h = Shara2e7Harness::ready();
        let open = Request::Open {
            format: LocalFormat::Pptx,
            len: bytes.len() as u32,
        };
        assert!(matches!(h.send(open, Some(bytes)).0, Reply::Opened(_)));
        let begun = h.apply(1, SceneOp::BeginDeckEdit);
        assert!(matches!(begun, Reply::Applied { .. }), "{begun:?}");
        h
    };
    let save = |h: &mut Shara2e7Harness| {
        let (_, Payload::Bytes(saved)) = h.send(Request::Export(LocalFormat::Pptx), None) else {
            panic!("the deck is not saved");
        };
        saved
    };
    // What the editor shows: the page number on the slide, whether it is hidden, its notes.
    let shown = |h: &mut Shara2e7Harness| -> Vec<(String, bool, String)> {
        let slides = h.inspect().slides;
        let details = slides.iter().map(|slide| h.slide_detail(slide.id));
        details
            .map(|slide| {
                let page = slide.shapes.into_iter().find(|s| s.text.ends_with(" / 06"));
                let page = page.map_or("new".to_owned(), |shape| shape.text[..2].to_owned());
                (page, slide.hidden, slide.notes)
            })
            .collect()
    };
    // The same, from the file.
    let stored = |slides: &[SavedSlide]| -> Vec<(String, bool, String)> {
        let slides = slides.iter();
        slides
            .map(|slide| {
                let page = slide.texts.iter().find(|text| text.ends_with(" / 06"));
                let page = page.map_or("new".to_owned(), |text| text[..2].to_owned());
                (page, slide.hidden, slide.notes.clone().unwrap_or_default())
            })
            .collect()
    };
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/web/fixtures");
    let original = std::fs::read(root.join("desktop/Tideline.pptx")).expect("the fixture");
    let first = saved_slides(&original);
    assert_eq!(first.len(), 6);

    // An edit alone leaves every slide where it was.
    let mut h = open(&original);
    let ids: Vec<u64> = h.inspect().slides.iter().map(|slide| slide.id).collect();
    let mut step = 1;
    let mut apply = |h: &mut Shara2e7Harness, op: SceneOp| {
        step += 1;
        let done = h.apply(step, op);
        assert!(matches!(done, Reply::Applied { .. }), "{done:?}");
    };
    apply(
        &mut h,
        SceneOp::SetSlideHidden {
            slide: ids[2],
            hidden: true,
        },
    );
    apply(
        &mut h,
        SceneOp::Notes {
            slide: ids[3],
            text: "Notes of the fourth".into(),
        },
    );
    let edited = save(&mut h);
    let second = saved_slides(&edited);
    assert_eq!(stored(&second), shown(&mut h));
    for (was, now) in first.iter().zip(&second) {
        assert_eq!((&was.part, &was.number), (&now.part, &now.number));
        assert_eq!(was.texts, now.texts);
    }
    assert!(second[2].hidden);
    assert_eq!(second[3].notes.as_deref(), Some("Notes of the fourth"));
    assert_eq!(second[0].notes, first[0].notes);
    assert!(first[0]
        .notes
        .as_ref()
        .is_some_and(|notes| !notes.is_empty()));

    // From the saved file: copy, delete, move and add slides, then save again.
    let mut h = open(&edited);
    assert_eq!(shown(&mut h), stored(&second));
    let ids: Vec<u64> = h.inspect().slides.iter().map(|slide| slide.id).collect();
    apply(&mut h, SceneOp::DuplicateSlide { slide: ids[1] });
    let copy = h.inspect().slides[2].id;
    apply(
        &mut h,
        SceneOp::Notes {
            slide: copy,
            text: "Notes of the copy".into(),
        },
    );
    apply(&mut h, SceneOp::DeleteSlide { slide: ids[4] });
    apply(
        &mut h,
        SceneOp::MoveSlide {
            slide: ids[5],
            to_index: 0,
        },
    );
    apply(
        &mut h,
        SceneOp::AddSlide {
            after_slide: Some(ids[0]),
            layout: SlideLayout::Title,
            rtl: false,
        },
    );
    let arranged = save(&mut h);
    let third = saved_slides(&arranged);
    let pages: Vec<String> = stored(&third).into_iter().map(|slide| slide.0).collect();
    assert_eq!(pages, ["06", "01", "new", "02", "02", "03", "04"]);
    assert_eq!(stored(&third), shown(&mut h));
    // A slide of the file keeps its part and its number wherever it goes.
    for (now, was) in [(0, 5), (1, 0), (3, 1), (5, 2), (6, 3)] {
        let (now, was) = (&third[now], &second[was]);
        assert_eq!((&now.part, &now.number), (&was.part, &was.number));
        assert_eq!(now.texts, was.texts);
        assert_eq!((now.hidden, &now.notes), (was.hidden, &was.notes));
    }
    // The added and the copied one take nobody's, not even those of the deleted one.
    for new in [&third[2], &third[4]] {
        assert!(second.iter().all(|was| was.part != new.part));
        assert!(second.iter().all(|was| was.number != new.number));
    }
    assert_ne!(third[2].part, third[4].part);
    assert_ne!(third[2].number, third[4].number);
    assert_eq!(third[4].texts, second[1].texts);
    assert_eq!(third[4].notes.as_deref(), Some("Notes of the copy"));

    // Opened once more, the editor shows what it showed before saving.
    let mut again = open(&arranged);
    assert_eq!(shown(&mut again), shown(&mut h));
}

#[test]
fn an_object_the_editor_has_no_tools_for_moves_and_is_saved() {
    let (mut h, slide) = editing("fitted.pptx");
    let link = h.slide_detail(slide).shapes.pop().expect("the connector");
    assert_eq!((link.text.as_str(), link.editable), ("Link", false));
    let target = SceneTarget::Shape {
        slide,
        shape: link.id,
    };
    let delta = SceneDelta::new(30.0, -20.0).unwrap();
    let moved = h.apply(2, SceneOp::Move { target, delta });
    assert!(matches!(moved, Reply::Applied { .. }), "{moved:?}");

    let (_, Payload::Bytes(saved)) = h.send(Request::Export(LocalFormat::Pptx), None) else {
        panic!("the deck is not saved");
    };
    let again = edited(&saved);
    let kept = again.slides()[0].elements.last().expect("the connector");
    assert!(matches!(
        &kept.kind,
        shara2e7_core::edit::ElementKind::Kept { name, .. } if name == "Link"
    ));
    assert!((kept.bounds.x - link.bounds.x() - 30.0).abs() < 0.01);
    assert!((kept.bounds.y - link.bounds.y() + 20.0).abs() < 0.01);
}

/// SmartArt with `labels` on a slide that says "Plan": the deck as it is edited, its slide and
/// the state it begins with.
fn deck_with_diagram(labels: [&str; 3], rtl: bool) -> (Shara2e7Harness, u64, [u8; 32]) {
    use shara2e7_core::diagram::{Family, Node, SmartArt};
    let (mut h, ..) = deck_with_text();
    let (_, Payload::Bytes(plain)) = h.send(Request::Export(LocalFormat::Pptx), None) else {
        panic!("the deck is not saved");
    };
    let mut deck = edited(&plain);
    let nodes = labels.map(|label| Node::new(label, 0)).to_vec();
    let art = SmartArt::new(Family::Cycle, nodes, rtl).expect("a diagram");
    let place = shara2e7_core::Box2::new(560.0, 200.0, 320.0, 240.0);
    deck.add_element(0, place, shara2e7_core::edit::ElementKind::SmartArt(art))
        .expect("a place on the slide");
    let bytes = shara2e7_core::write::write_pptx_bytes(&deck).expect("a file");

    let mut h = Shara2e7Harness::ready();
    let open = Request::Open {
        format: LocalFormat::Pptx,
        len: bytes.len() as u32,
    };
    assert!(matches!(h.send(open, Some(&bytes)).0, Reply::Opened(_)));
    let begun = state_after(&mut h, 1, SceneOp::BeginDeckEdit);
    let slide = h.inspect().slides[0].id;
    (h, slide, begun)
}

/// The objects of a saved deck, as the engine reads them.
fn edited(file: &[u8]) -> shara2e7_core::edit::DeckSession {
    let deck = shara2e7_core::open(file).expect("a deck");
    let (deck, flattened) =
        shara2e7_core::edit::DeckSession::import(&deck, |_| unreachable!("nothing is flattened"))
            .expect("an editable deck");
    assert!(!flattened);
    deck
}

#[test]
fn smartart_shows_its_labels_moves_as_a_whole_and_is_saved() {
    for (labels, rtl) in [
        (["Plan it", "Build it", "Ship it"], false),
        (["التخطيط", "التنفيذ", "التسليم"], true),
    ] {
        let (mut h, slide, begun) = deck_with_diagram(labels, rtl);
        let detail = h.slide_detail(slide);
        let art = detail.shapes.last().expect("the diagram");
        assert_eq!(art.text, labels.join("\n"));
        assert_eq!((art.rtl, art.editable), (rtl, false));
        assert_eq!((&art.name, &art.look), (&None, &None));
        let others = &detail.shapes[..detail.shapes.len() - 1];
        assert!(others.iter().any(|shape| shape.text == "Plan"));

        let target = SceneTarget::Shape {
            slide,
            shape: art.id,
        };
        let delta = SceneDelta::new(30.0, -20.0).unwrap();
        let moved = state_after(&mut h, 2, SceneOp::Move { target, delta });
        assert_ne!(moved, begun);
        assert_eq!(state_after(&mut h, 3, SceneOp::Undo), begun);
        assert_eq!(state_after(&mut h, 4, SceneOp::Redo), moved);

        let (_, Payload::Bytes(saved)) = h.send(Request::Export(LocalFormat::Pptx), None) else {
            panic!("the deck is not saved");
        };
        let again = edited(&saved);
        let last = again.slides()[0].elements.last().expect("the diagram");
        let kept = again.smart_art(0, last.id).expect("SmartArt");
        let words: Vec<_> = kept.nodes().iter().map(|node| node.text.as_str()).collect();
        assert_eq!((words.as_slice(), kept.rtl), (&labels[..], rtl));
        assert!((last.bounds.x - 590.0).abs() < 0.01);
        assert!((last.bounds.y - 180.0).abs() < 0.01);
    }
}

#[test]
fn smartart_without_words_is_named() {
    let (mut h, slide, _) = deck_with_diagram([""; 3], false);
    let art = h.slide_detail(slide).shapes.pop().expect("the diagram");
    let name = art.name.map(|name| (name.en, name.ar));
    assert_eq!(name, Some(("SmartArt".to_owned(), "SmartArt".to_owned())));
}

/// `macros.pptx` has a box that grows, text at the bottom, sideways and upside down, a
/// connector that rises over a text, and a macro.
#[test]
fn a_connector_is_found_at_its_line() {
    let (mut h, slide) = editing("macros.pptx");
    let shapes = h.slide_detail(slide).shapes;
    let lines: Vec<_> = shapes.iter().map(|shape| shape.line).collect();
    assert_eq!(lines, [None, None, None, None, None, Some(true)]);
    let (under, link) = (shapes[4].id, shapes[5].id);
    // At 300 the line is at 458, at 680 it is at 391.
    for (x, y, want) in [
        (300.0, 458.0, Some(link)),
        (680.0, 392.0, Some(link)),
        (680.0, 460.0, Some(under)),
        (300.0, 380.0, None),
        (120.0, 380.0, None),
    ] {
        let ask = SceneRequest::HitTest {
            page_or_slide: slide,
            point: ScenePoint::new(x, y).unwrap(),
        };
        let (reply, _) = h.send(Request::Scene(ask), None);
        let want = want.map(|shape| SceneTarget::Shape { slide, shape });
        assert_eq!(reply, Reply::Scene(SceneReply::Hit(want)), "{x},{y}");
    }
    let (mut h, slide) = editing("fitted.pptx");
    assert_eq!(h.slide_detail(slide).shapes[2].line, Some(false));
}

#[test]
fn text_is_typed_where_the_engine_draws_it() {
    let (mut h, slide) = editing("macros.pptx");
    let shapes = h.slide_detail(slide).shapes;
    for (index, stand, angle, [x, y, w, hh]) in [
        (0, TextStand::Top, 0.0, [60.0, 60.0, 300.0, 50.0]),
        (1, TextStand::Bottom, 0.0, [500.0, 60.0, 300.0, 160.0]),
        // It lies in a box as wide as the shape is high, about the same middle.
        (2, TextStand::Top, 90.0, [775.0, 145.0, 240.0, 70.0]),
        (3, TextStand::Top, 180.0, [500.0, 240.0, 300.0, 80.0]),
    ] {
        let shape = shapes[index].id;
        let target = SceneTarget::Shape { slide, shape };
        let style = text_style(&mut h, Some(target)).expect("a style");
        assert_eq!(style.stand, stand, "{index}");
        assert!((style.angle.degrees() - angle).abs() < 0.01, "{index}");
        let b = style.bounds;
        for (now, want) in [(b.x(), x), (b.y(), y), (b.w(), w), (b.h(), hh)] {
            assert!((now - want).abs() < 0.6, "{index}: {b:?}");
        }
        // The usual margins are 9.6 beside the lines and 4.8 above; they lie down too.
        let inset = if angle == 90.0 {
            (4.8, 9.6)
        } else {
            (9.6, 4.8)
        };
        assert!((style.inset.x() - inset.0).abs() < 0.1, "{index}");
        assert!((style.inset.y() - inset.1).abs() < 0.1, "{index}");
    }
    text_style(&mut h, None);

    // A circle has less room than its box, on all sides alike.
    let bounds = SceneRect::new(100.0, 200.0, 200.0, 100.0).unwrap();
    let kind = SlideShapeKind::Ellipse;
    let (text, rtl) = ("Round".to_owned(), false);
    let add = SceneOp::AddSlideShape {
        slide,
        kind,
        bounds,
        text,
        rtl,
    };
    assert!(matches!(h.apply(2, add), Reply::Applied { .. }));
    let shape = h.slide_detail(slide).shapes.last().unwrap().id;
    let target = SceneTarget::Shape { slide, shape };
    let room = text_style(&mut h, Some(target)).expect("a style").bounds;
    assert!(room.w() < 180.0 && room.h() < 90.0, "{room:?}");
    assert!((room.x() + room.w() / 2.0 - 200.0).abs() < 0.1, "{room:?}");
    assert!((room.y() + room.h() / 2.0 - 250.0).abs() < 0.1, "{room:?}");
}

/// Undo is for what was done last. A resize the box did not follow takes nothing else back.
#[test]
fn a_resize_of_only_the_height_of_a_growing_box_has_its_own_undo_step() {
    let (mut h, slide) = editing("macros.pptx");
    let first = h.slide_detail(slide).shapes[0].clone();
    let target = SceneTarget::Shape {
        slide,
        shape: first.id,
    };
    let delta = SceneDelta::new(20.0, 0.0).unwrap();
    assert!(matches!(
        h.apply(2, SceneOp::Move { target, delta }),
        Reply::Applied { .. }
    ));
    let moved = h.slide_detail(slide).shapes[0].bounds;
    let taller = SceneRect::new(moved.x(), moved.y(), moved.w(), moved.h() + 60.0).unwrap();
    let resize = SceneOp::Resize {
        target,
        bounds: taller,
    };
    assert!(matches!(h.apply(3, resize), Reply::Applied { .. }));
    let close = |a: SceneRect, b: SceneRect| {
        // The height the file has is not to the pixel the one of its text.
        (a.h() - b.h()).abs() < 5.0
            && [(a.x(), b.x()), (a.y(), b.y()), (a.w(), b.w())]
                .iter()
                .all(|(a, b)| (a - b).abs() < 0.01)
    };
    let stays = h.slide_detail(slide).shapes[0].bounds;
    assert!(close(stays, moved), "it is as high as its text: {stays:?}");
    assert!(matches!(h.apply(4, SceneOp::Undo), Reply::Applied { .. }));
    let after = h.slide_detail(slide).shapes[0].bounds;
    assert!(close(after, moved), "the move stays: {after:?}");
    assert!(matches!(h.apply(5, SceneOp::Undo), Reply::Applied { .. }));
    let back = h.slide_detail(slide).shapes[0].bounds;
    assert!((back.x() - first.bounds.x()).abs() < 0.01);
}

#[test]
fn what_a_save_leaves_out_is_named_in_both_languages() {
    let losses = |h: &mut Shara2e7Harness, rtl| match h
        .send(Request::Scene(SceneRequest::Losses { rtl }), None)
        .0
    {
        Reply::Scene(SceneReply::Losses(losses)) => losses,
        other => panic!("expected losses, got {other:?}"),
    };
    let (mut h, slide) = editing("macros.pptx");
    // Nothing was changed: the file is written as it was opened, with its macros.
    assert_eq!(losses(&mut h, false), "");
    let hide = SceneOp::SetSlideHidden {
        slide,
        hidden: true,
    };
    assert!(matches!(h.apply(2, hide), Reply::Applied { .. }));
    assert_eq!(losses(&mut h, false), "• Macros");
    assert_eq!(losses(&mut h, true), "• وحدات الماكرو");
    for name in ["fitted.pptx", "notes.pptx"] {
        assert_eq!(losses(&mut editing(name).0, false), "", "{name}");
    }

    // Two slide numbers on one slide. Another text is no slide number.
    let (mut h, slide) = editing("fields.pptx");
    let shapes: Vec<u64> = h.slide_detail(slide).shapes.iter().map(|s| s.id).collect();
    assert_eq!(shapes.len(), 2);
    let target = |i: usize| SceneTarget::Shape {
        slide,
        shape: shapes[i],
    };
    let write = |i| typing(TextPlace::On(target(i)), "1", 1..1, "2", TypeJoin::New);
    let mut id = 1;
    let mut apply = |h: &mut Shara2e7Harness, op| {
        id += 1;
        let reply = h.apply(id, op);
        assert!(matches!(reply, Reply::Applied { .. }), "{reply:?}");
    };
    let save = |h: &mut Shara2e7Harness| {
        let (reply, payload) = h.send(Request::Export(LocalFormat::Pptx), None);
        assert!(matches!(payload, Payload::Bytes(_)), "{reply:?}");
    };
    save(&mut h);
    apply(&mut h, write(0));
    let first = losses(&mut h, false);
    assert!(first.ends_with("slide 1"), "{first}");
    save(&mut h);
    // Agreed to, in every language, also when it is taken back.
    assert_eq!(losses(&mut h, false), "");
    assert_eq!(losses(&mut h, true), "");
    // The same kind on the same slide, and still something new.
    apply(&mut h, write(1));
    assert_eq!(losses(&mut h, false), first);
    apply(&mut h, SceneOp::DeleteTarget { target: target(1) });
    assert_eq!(losses(&mut h, false), "", "it went with its box");
    apply(&mut h, SceneOp::Undo);
    assert_eq!(losses(&mut h, false), first);
    apply(&mut h, SceneOp::Undo);
    assert_eq!(losses(&mut h, false), "");
    apply(&mut h, SceneOp::Undo);
    assert_eq!(losses(&mut h, false), "");
}

fn shell_with(name: &str) -> Shell<Shara2e7Session, Shara2e7EditorState> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/web/fixtures");
    let bytes: std::rc::Rc<[u8]> = std::fs::read(root.join(name)).expect("the fixture").into();
    let format = LocalFormat::Pptx;
    let mut shell = Shell::open(
        WebEngine::Shara2e7,
        Shara2e7EditorState::default(),
        DocSource::Bytes { format, bytes },
    );
    shell.edit(SceneOp::BeginDeckEdit);
    assert!(shell.editor.is_editing_mode());
    shell
}

/// The worker keeps two pictures at most, and refuses one more. The next slide of a show is
/// asked for after others, and has to come all the same.
#[test]
fn a_picture_of_a_slide_that_was_refused_or_not_sent_comes_later() {
    let mut shell = shell_with("notes.pptx");
    let slides = shell
        .editor
        .summary
        .as_ref()
        .expect("a deck")
        .slides
        .clone();
    let [a, b, c] = [slides[0].id, slides[1].id, slides[2].id];
    shell.pictures.clear();
    shell.hold = true;
    for (slide, long_edge, small) in [(a, 640, false), (b, 180, true), (c, 320, true)] {
        let actions = shell.sup.scene_render_slide(slide, long_edge, small);
        shell.perform(actions);
    }
    assert!(shell.pictures.is_empty());
    shell.let_go();
    let shown: Vec<_> = shell.pictures.iter().map(|p| (p.0, p.1)).collect();
    assert_eq!(shown, [(a, false), (b, true), (c, true)]);
    assert!(
        shell.pictures[2].2 > shell.pictures[1].2,
        "in the size asked for"
    );

    // Nothing is drawn for a window nobody sees, and everything once it is seen again.
    shell.pictures.clear();
    for visible in [false, true] {
        let actions = shell.sup.set_visible(visible);
        shell.perform(actions);
        let actions = if visible {
            Vec::new()
        } else {
            shell.sup.scene_render_slide(c, 320, true)
        };
        shell.perform(actions);
        let next = shell
            .pictures
            .iter()
            .filter(|p| (p.0, p.1) == (c, true))
            .count();
        assert_eq!(next, usize::from(visible));
    }

    // An edit on its way does not take the picture away for good.
    shell.pictures.clear();
    shell.hold = true;
    shell.edit(SceneOp::SetSlideHidden {
        slide: b,
        hidden: false,
    });
    let actions = shell.sup.scene_render_slide(c, 320, true);
    shell.perform(actions);
    shell.let_go();
    assert!(shell.pictures.iter().any(|p| (p.0, p.1) == (c, true)));

    // A slide that is not there is not asked for again and again.
    shell.pictures.clear();
    let actions = shell.sup.scene_render_slide(u64::from(u32::MAX), 320, true);
    shell.perform(actions);
    assert!(shell.pictures.is_empty());
}

/// The canvas has the size of the slide's picture. A picture in the size of the window would
/// be drawn into a part of it, so there is none, and each change is drawn once.
#[test]
fn a_shown_slide_is_drawn_once_a_change_and_only_in_its_own_size() {
    let mut shell = shell_with("fitted.pptx");
    let detail = shell.editor.active_slide_detail().expect("the slide");
    let (slide, shape) = (detail.id, detail.shapes[0].id);
    shell.editor.select_shape(Some(shape));
    let view = |w| Viewport {
        x: 0,
        y: 0,
        w,
        h: 240,
        scale: Viewport::UNIT_SCALE,
        font_epoch: 0,
    };
    let once = [(slide, false, 320)];
    let fresh = |shell: &mut Shell<_, _>| {
        shell.pictures.clear();
        shell.text_drawn.clear();
        shell.windows = 0;
    };

    fresh(&mut shell);
    shell.enter_text();
    assert_eq!(shell.pictures, once, "without the text");
    for letter in ["a", "b", "c"] {
        fresh(&mut shell);
        shell.type_keys(letter);
        assert_eq!(shell.pictures, once, "{letter}");
        assert_eq!(shell.windows, 0);
    }
    fresh(&mut shell);
    let actions = shell.sup.scene_edit_text(None);
    shell.perform(actions);
    assert_eq!(shell.pictures, once, "with the text");
    assert_eq!(shell.text_drawn, [1], "the picture has the text");
    assert_eq!(shell.windows, 0);

    // The page scales the picture to a window of another size.
    fresh(&mut shell);
    let actions = shell.sup.set_viewport(view(500));
    shell.perform(actions);
    assert_eq!((shell.pictures.len(), shell.windows), (0, 0));

    // A picture on its way is not shown if it has another size or still the text.
    shell.hold = true;
    let actions = shell.sup.scene_render_slide(slide, 640, false);
    shell.perform(actions);
    let actions = shell.sup.scene_render_slide(slide, 480, false);
    shell.perform(actions);
    shell.let_go();
    assert_eq!(shell.pictures, [(slide, false, 480)]);
    fresh(&mut shell);
    shell.hold = true;
    let actions = shell.sup.scene_render_slide(slide, 480, false);
    shell.perform(actions);
    let target = Some(SceneTarget::Shape { slide, shape });
    let actions = shell.sup.scene_edit_text(target);
    shell.perform(actions);
    shell.let_go();
    assert_eq!(shell.pictures, [(slide, false, 480)]);
    assert_eq!(shell.windows, 0);

    // The page is larger or the screen denser: asked for once, in the pixels it covers, and
    // every change after that has this size.
    for edge in [1440, 2048, 960] {
        PAGE_EDGE.set(edge);
        fresh(&mut shell);
        for _ in 0..3 {
            let actions = shell.sup.slide_long_edge(edge);
            shell.perform(actions);
        }
        assert_eq!(shell.pictures, [(slide, false, edge)]);
        fresh(&mut shell);
        shell.type_keys("d");
        assert_eq!(shell.pictures, [(slide, false, edge)]);
    }
}

/// The size a slide comes in when 2048 pixels are asked for.
fn size_on_a_dense_screen(h: &mut Shara2e7Harness, slide: u64) -> (u32, u32) {
    let ask = SceneRequest::RenderSlide {
        slide,
        long_edge: 2048,
        thumbnail: false,
    };
    let Reply::Frame(meta) = h.send(Request::Scene(ask), None).0 else {
        panic!("expected a picture");
    };
    h.release(meta.lease);
    (meta.w, meta.h)
}

/// A slide with 110 shapes as large as itself, and these shapes.
fn very_full_slide() -> (Shara2e7Harness, u64, Vec<SceneTarget>) {
    let (mut h, slide, _) = deck_with_text();
    h.dispatcher.set_clock(|| NOW.get());
    assert_eq!(size_on_a_dense_screen(&mut h, slide), (2048, 1152));
    for n in 0..110 {
        let add = SceneOp::AddSlideShape {
            slide,
            kind: SlideShapeKind::RoundRect,
            bounds: SceneRect::new(0.0, 0.0, 960.0, 540.0).unwrap(),
            text: String::new(),
            rtl: false,
        };
        assert!(matches!(h.apply(100 + n, add), Reply::Applied { .. }));
    }
    let shapes = h.slide_detail(slide).shapes;
    let shapes = (shapes.iter().skip(1))
        .map(|s| SceneTarget::Shape { slide, shape: s.id })
        .collect();
    (h, slide, shapes)
}

/// The engine refuses a picture that is too much work. A slide full of large shapes is over
/// that limit on a dense screen only, and was drawn before.
#[test]
fn a_very_full_slide_is_drawn_smaller_and_not_left_out() {
    let (mut h, slide, shapes) = very_full_slide();
    assert_eq!(size_on_a_dense_screen(&mut h, slide), (1280, 720));

    // The full size would fit after these, but while somebody works on the slide it is not
    // tried: a try can cost a whole drawing for each letter.
    let small = SceneRect::new(10.0, 10.0, 20.0, 20.0).unwrap();
    for (n, target) in shapes.iter().take(60).enumerate() {
        let resize = SceneOp::Resize {
            target: *target,
            bounds: small,
        };
        assert!(matches!(
            h.apply(2 + n as u8, resize),
            Reply::Applied { .. }
        ));
    }
    for _ in 0..3 {
        NOW.set(NOW.get() + 4_000);
        assert_eq!(size_on_a_dense_screen(&mut h, slide), (1280, 720));
    }
    // After a pause it is.
    NOW.set(NOW.get() + 5_000);
    assert_eq!(size_on_a_dense_screen(&mut h, slide), (2048, 1152));
}

/// The worker keeps a very full slide small while somebody works on it. The last change may
/// leave it small although it fits by then, and nobody else would ask for it again.
#[test]
fn a_slide_left_small_is_asked_for_once_more_after_a_pause() {
    let mut shell = shell_with("fitted.pptx");
    let slide = shell.editor.active_slide_detail().expect("the slide").id;
    PAGE_EDGE.set(2048);
    // Nothing is drawn for a window nobody sees, so the shapes are there quickly.
    let see = |shell: &mut Shell<_, _>, visible| {
        let actions = shell.sup.set_visible(visible);
        shell.perform(actions);
    };
    let main = |shell: &mut Shell<Shara2e7Session, Shara2e7EditorState>| {
        let all = std::mem::take(&mut shell.pictures);
        let main = all.into_iter().filter(|p| !p.1).map(|p| p.2);
        main.collect::<Vec<_>>()
    };
    see(&mut shell, false);
    let full = SceneRect::new(0.0, 0.0, 960.0, 540.0).unwrap();
    for _ in 0..110 {
        shell.edit(SceneOp::AddSlideShape {
            slide,
            kind: SlideShapeKind::RoundRect,
            bounds: full,
            text: String::new(),
            rtl: false,
        });
    }
    let actions = shell.sup.scene_render_slide(slide, 2048, false);
    shell.perform(actions);
    main(&mut shell);
    see(&mut shell, true);
    assert_eq!(main(&mut shell).last(), Some(&1280), "it is too much work");

    // It still is after a pause. That is tried once, and not again until something changes.
    shell.pass(5_000);
    assert!(main(&mut shell).is_empty(), "too early");
    shell.pass(1_000);
    assert_eq!(main(&mut shell), [1280]);
    shell.pass(60_000);
    assert!(main(&mut shell).is_empty(), "only once a change");

    // It fits after these edits. The worker has just drawn it small, and does so again.
    let shapes = shell.editor.active_slide_detail().expect("it").shapes.len();
    assert!(shapes > 100, "{shapes}");
    let last = shell.editor.active_slide_detail().expect("it").shapes[shapes - 1].id;
    shell.edit(SceneOp::Resize {
        target: SceneTarget::Shape { slide, shape: last },
        bounds: SceneRect::new(0.0, 0.0, 959.0, 540.0).unwrap(),
    });
    assert_eq!(main(&mut shell).last(), Some(&1280));
    let ids: Vec<_> = (shell.editor.active_slide_detail().expect("it").shapes)
        .iter()
        .map(|shape| shape.id)
        .collect();
    see(&mut shell, false);
    for shape in ids.into_iter().rev().take(60) {
        shell.edit(SceneOp::Resize {
            target: SceneTarget::Shape { slide, shape },
            bounds: SceneRect::new(10.0, 10.0, 20.0, 20.0).unwrap(),
        });
    }
    main(&mut shell);
    see(&mut shell, true);
    assert_eq!(main(&mut shell).last(), Some(&1280), "small for now");
    // Nothing is asked for here: the page does it by itself.
    shell.pass(5_000);
    assert!(main(&mut shell).is_empty(), "too early");
    shell.pass(1_000);
    assert_eq!(main(&mut shell), [2048], "sharp by itself");
    shell.pass(60_000);
    assert!(main(&mut shell).is_empty(), "and that was all");
}

#[test]
fn a_full_slide_that_loses_much_is_sharp_at_once() {
    let (mut h, slide, shapes) = very_full_slide();
    assert_eq!(size_on_a_dense_screen(&mut h, slide), (1280, 720));
    for (n, target) in shapes.iter().take(60).enumerate() {
        let delete = SceneOp::DeleteTarget { target: *target };
        assert!(matches!(
            h.apply(2 + n as u8, delete),
            Reply::Applied { .. }
        ));
    }
    assert_eq!(size_on_a_dense_screen(&mut h, slide), (2048, 1152));
}

#[test]
fn a_save_asks_for_its_losses_after_the_last_edit() {
    let mut shell = shell_with("macros.pptx");
    let detail = shell.editor.active_slide_detail().expect("the slide");
    let (slide, shape) = (detail.id, detail.shapes[1].id);
    let target = SceneTarget::Shape { slide, shape };
    let delta = SceneDelta::new(20.0, 0.0).unwrap();
    shell.hold = true;
    shell.edit(SceneOp::Move { target, delta });
    let ask = shell.sup.losses_when_idle(LocalFormat::Pptx, false);
    assert!(ask.expect("it waits").is_empty());
    assert!(shell.losses.is_empty());
    shell.let_go();
    assert_eq!(shell.losses, ["• Macros"]);
}

/// A deck without a change loses nothing. When the first one is made while the worker still
/// looks that up, the file has it too, so the user is asked about the deck with it.
#[test]
fn an_edit_made_while_a_save_asks_is_asked_about_too() {
    for behind in [false, true] {
        let mut shell = shell_with("macros.pptx");
        let slide = shell.editor.active_slide_detail().expect("the slide").id;
        shell.hold = true;
        let ask = shell.sup.losses_when_idle(LocalFormat::Pptx, false);
        let ask = ask.expect("it is asked");
        shell.perform(ask);
        if behind {
            let hidden = true;
            shell.edit(SceneOp::SetSlideHidden { slide, hidden });
        }
        assert!(shell.losses.is_empty());
        shell.let_go();
        let losses = if behind { "• Macros" } else { "" };
        assert_eq!(shell.losses, [losses], "asked once");
    }
}

/// The answer was on its way when a slide number became text. It says nothing about that,
/// so it does not count, and the losses are asked for again.
#[test]
fn a_deck_edited_before_its_losses_are_known_is_asked_again() {
    let mut shell = shell_with("fields.pptx");
    let detail = shell.editor.active_slide_detail().expect("the slide");
    let (slide, shape) = (detail.id, detail.shapes[0].id);
    let on = TextPlace::On(SceneTarget::Shape { slide, shape });
    shell.hold = true;
    let ask = shell.sup.losses_when_idle(LocalFormat::Pptx, false);
    shell.perform(ask.expect("it is asked"));
    shell.edit(typing(on, "1", 1..1, "2", TypeJoin::New));
    shell.let_go();
    assert_eq!(shell.losses.len(), 1, "{:?}", shell.losses);
    assert!(shell.losses[0].ends_with("slide 1"), "{:?}", shell.losses);
}

/// The field and the outline follow the box as it grows, while the text is still open.
#[test]
fn the_field_grows_with_the_box_it_is_in() {
    let mut shell = shell_with("macros.pptx");
    let first = shell
        .editor
        .active_slide_detail()
        .expect("the slide")
        .shapes[0]
        .clone();
    shell.editor.select_shape(Some(first.id));
    shell.enter_text();
    let field = |shell: &Shell<_, Shara2e7EditorState>| {
        shell
            .editor
            .shape_text
            .style
            .as_ref()
            .expect("a style")
            .bounds
    };
    assert!((field(&shell).h() - first.bounds.h()).abs() < 1.0);
    shell.type_keys("\none\ntwo\nthree");
    let outline = shell
        .editor
        .selected_shape_summary()
        .expect("a shape")
        .bounds;
    assert!(
        outline.h() > first.bounds.h() + 60.0,
        "the outline: {outline:?}"
    );
    assert!(
        (field(&shell).h() - outline.h()).abs() < 0.01,
        "the field follows"
    );
    shell.edit(SceneOp::Undo);
    let outline = shell
        .editor
        .selected_shape_summary()
        .expect("a shape")
        .bounds;
    assert!((outline.h() - first.bounds.h()).abs() < 1.0, "{outline:?}");
    assert!((field(&shell).h() - outline.h()).abs() < 0.01, "back again");
}
