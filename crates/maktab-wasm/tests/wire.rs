//! Wire contract of the browser-local worker protocol: golden vectors, canonical
//! round trips, a deterministic fuzzer and "malformed input cannot mutate state".

mod support;

use maktab_protocol::web::frame::{
    check_attachment, engine_release, marks, paragraphs_tag, release_tag, Attachment, Caps, Caret,
    CaretAsk, CaretRequest, CaretView, CellAt, Command, DocEdit, Envelope, EnvelopeHead,
    FormatPatch, FrameMeta, MarkRun, Meta, Motion, Op, ParagraphFormat, ParagraphLook, PdfEdit,
    PixelMode, Point, Reply, Request, SceneEdit, SheetEdit, SpanChange, SpanEdit, TextEdit, Trail,
    Typed, Unit, Viewport, Window, ENVELOPE_LEN, MAX_CARET_TEXT_BYTES, MAX_HEADER_BYTES,
    PROTOCOL_VERSION, WEB_RELEASE,
};
use maktab_protocol::web::pack::{PackId, PackRef};
use maktab_protocol::web::patch::{
    Affinity, Node, Patch, PatchStatus, Role, Selection, TextPoint, MAX_NODE_TEXT_BYTES,
    MAX_PATCH_NODES,
};
use maktab_protocol::web::pdf::{
    CropKey, LinkKind, PageSlotId, PageSummary, PartialReason, PdfDocumentSummary, PdfLink,
    PdfReadOnlyReason, PdfReply, PdfRequest, PdfSearchMatch, PdfSearchQuery, PdfSearchResults,
    PdfTileRequest, RegionPx, SecurityReport, SlotRect, TileKey, UnlockInput,
};
use maktab_protocol::web::{LocalFormat, WebEngine, WebErrorCode};
use maktab_wasm::dispatch::Payload;
use support::{base_pack, Harness};

fn envelope<T>(body: T) -> Envelope<T> {
    Envelope {
        v: PROTOCOL_VERSION,
        session: [0x11; 16],
        generation: 2,
        request: 3,
        rev: 4,
        view: 5,
        body,
    }
}

/// `01 00`, sixteen `11`, then generation 2, request 3, revision 4, view 5.
fn golden_prefix() -> Vec<u8> {
    let mut bytes = vec![0x01, 0x00];
    bytes.extend_from_slice(&[0x11; 16]);
    for field in [2u8, 3, 4, 5] {
        bytes.extend_from_slice(&[field, 0, 0, 0]);
    }
    assert_eq!(bytes.len(), ENVELOPE_LEN);
    bytes
}

fn golden(tail: &[u8]) -> Vec<u8> {
    let mut bytes = golden_prefix();
    bytes.extend_from_slice(tail);
    bytes
}

fn pack_ref() -> PackRef {
    PackRef {
        schema: 1,
        id: PackId::Base,
        version: 3,
        br_len: 400,
        raw_len: 900,
        br_sha256: [0xB0; 32],
        raw_sha256: [0xA0; 32],
    }
}

fn patch() -> Patch {
    Patch {
        rev: 9,
        view: 5,
        fingerprint: [0xF1; 32],
        upserts: vec![
            Node {
                id: u64::MAX,
                role: Role::Paragraph,
                rtl: true,
                text: "العَرَبِيَّة A12 ٣٤".into(),
            },
            Node {
                id: 0,
                role: Role::Cell,
                rtl: false,
                text: String::new(),
            },
        ],
        removed: vec![1, u64::MAX - 1],
        focus: Some(1 << 53),
        status: PatchStatus::Substituted,
    }
}

fn text_op(id: u8, start: u32, end: u32, text: &str) -> Op {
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

fn doc_op(id: u8, edit: DocEdit) -> Request {
    Request::Apply(Op {
        id: [id; 16],
        command: Command::Doc(edit),
    })
}

fn caret() -> Caret {
    Caret {
        point: TextPoint {
            block: 3,
            byte: 2,
            affinity: Affinity::Downstream,
        },
        rtl: true,
        text: "\u{639}\u{644}\u{645}".into(),
        bounds: [96, -40, 624, 19],
        caret: [700, -40, 1, 19],
        blocks: 72,
        runs: vec![
            MarkRun {
                end: 2,
                marks: marks::BOLD,
            },
            MarkRun { end: 6, marks: 0 },
        ],
        list: Some(2),
    }
}

const CELL: CellAt = CellAt {
    block: 4,
    row: 1,
    col: 2,
};

/// Bytes 1 of block 1 to byte 3 of block 2.
fn stretch() -> Selection {
    let at = |block, byte| TextPoint {
        block,
        byte,
        affinity: Affinity::Downstream,
    };
    Selection {
        anchor: at(1, 1),
        focus: at(2, 3),
    }
}

fn change(id: u8, command: Command) -> Request {
    Request::Apply(Op {
        id: [id; 16],
        command,
    })
}

fn span(change: SpanChange) -> Command {
    Command::Span(SpanEdit {
        from: (1, 1),
        to: (2, 3),
        change,
    })
}

/// What is asked about the caret, and the edits that came with it.
fn caret_requests() -> Vec<Request> {
    let ask = |cell, ask| {
        Request::Caret(CaretRequest {
            cell,
            band: [-1, 600],
            ask,
        })
    };
    vec![
        ask(None, CaretAsk::Show(stretch())),
        ask(
            None,
            CaretAsk::Hit {
                point: Point { x: 7, y: -2 },
                unit: Unit::Word,
                base: Some(stretch()),
            },
        ),
        ask(
            Some(CELL),
            CaretAsk::Move {
                selection: stretch(),
                motion: Motion::PreviousCell,
                extend: true,
                trail: Trail {
                    column: Some(9),
                    left_down: Some(true),
                },
                page: 500,
            },
        ),
        ask(None, CaretAsk::All),
        ask(
            None,
            CaretAsk::Compose {
                selection: stretch(),
                text: "\u{639}".into(),
                caret: 2,
            },
        ),
        ask(None, CaretAsk::Copy(stretch())),
        change(0xE1, span(SpanChange::Replace("a\n".into()))),
        change(
            0xE2,
            Command::Within(
                CELL,
                Box::new(span(SpanChange::Format(FormatPatch {
                    bold: Some(true),
                    italic: None,
                    underline: None,
                }))),
            ),
        ),
        change(0xE3, span(SpanChange::Clear)),
        change(0xE6, span(SpanChange::More("b\n".into()))),
        doc_op(0xE4, DocEdit::AddRow { block: 4 }),
        change(
            0xE5,
            Command::Over(
                stretch(),
                Box::new(Command::Within(CELL, Box::new(span(SpanChange::Clear)))),
            ),
        ),
        change(0xE7, span(SpanChange::Shift(true))),
        change(0xE8, span(SpanChange::Shift(false))),
        change(
            0xE9,
            span(SpanChange::Paragraph(ParagraphFormat::AlignStart)),
        ),
        change(
            0xEA,
            Command::Within(
                CELL,
                Box::new(span(SpanChange::Paragraph(ParagraphFormat::NoList))),
            ),
        ),
        ask(
            None,
            CaretAsk::Changed(TextPoint {
                block: 3,
                byte: 14,
                affinity: Affinity::Upstream,
            }),
        ),
    ]
}

fn every_request() -> Vec<Request> {
    let mut requests = vec![
        Request::Hello {
            engine: WebEngine::Wathaeq,
            release: release_tag(WEB_RELEASE),
            bitmap: true,
        },
        Request::Install(pack_ref()),
        Request::Open {
            format: LocalFormat::PlainText,
            len: 77,
        },
        Request::New { rtl: true },
        Request::Apply(text_op(0xAA, 1, 2, "ع")),
        Request::Apply(Op {
            id: [1; 16],
            command: Command::Pdf(PdfEdit::Rotate(vec![PageSlotId([4; 16])], 270)),
        }),
        Request::Apply(Op {
            id: [11; 16],
            command: Command::Pdf(PdfEdit::Reorder(vec![
                PageSlotId([2; 16]),
                PageSlotId([1; 16]),
            ])),
        }),
        Request::Apply(Op {
            id: [15; 16],
            command: Command::Pdf(PdfEdit::Move {
                slot: PageSlotId([2; 16]),
                to: 589,
            }),
        }),
        Request::Apply(Op {
            id: [12; 16],
            command: Command::Pdf(PdfEdit::Delete(vec![PageSlotId([3; 16])])),
        }),
        Request::Apply(Op {
            id: [13; 16],
            command: Command::Pdf(PdfEdit::Undo),
        }),
        Request::Apply(Op {
            id: [14; 16],
            command: Command::Pdf(PdfEdit::Redo),
        }),
        Request::Apply(Op {
            id: [2; 16],
            command: Command::Sheet(SheetEdit {
                sheet: 1,
                row: u32::MAX,
                col: 16_383,
                input: "=SUM(A1:A9)".into(),
            }),
        }),
        Request::Apply(Op {
            id: [3; 16],
            command: Command::Scene(SceneEdit {
                node: 0x0102_0304_0506_0708,
                dx: -40,
                dy: i32::MAX,
            }),
        }),
        Request::Paint(Viewport {
            x: -8,
            y: 1200,
            w: 1440,
            h: 900,
            scale: 3 << 15,
            font_epoch: 2,
        }),
        Request::Hit(Point { x: -1, y: 44 }),
        Request::Describe(Window {
            start: 256,
            len: 64,
        }),
        Request::Export(LocalFormat::Csv),
        Request::Cancel(41),
        Request::Release(7),
        Request::Close,
        Request::Create {
            format: LocalFormat::Docx,
            rtl: true,
        },
        Request::Locate(TextPoint {
            block: 3,
            byte: 14,
            affinity: Affinity::Upstream,
        }),
        doc_op(
            0xD1,
            DocEdit::Split {
                block: 1,
                offset: 6,
            },
        ),
        doc_op(0xD2, DocEdit::MergePrevious { block: 2 }),
        doc_op(
            0xD3,
            DocEdit::Format {
                block: 1,
                start: 0,
                end: 6,
                patch: FormatPatch {
                    bold: Some(true),
                    italic: Some(false),
                    underline: None,
                },
            },
        ),
        doc_op(0xD4, DocEdit::Undo),
        doc_op(0xD5, DocEdit::Redo),
        doc_op(
            0xD6,
            DocEdit::List {
                block: 2,
                level: Some(1),
            },
        ),
        doc_op(
            0xD7,
            DocEdit::List {
                block: 2,
                level: None,
            },
        ),
        Request::Apply(Op {
            id: [0xD8; 16],
            command: Command::Type(Typed {
                edit: TextEdit {
                    block: 1,
                    start: 6,
                    end: 6,
                    text: "\u{639}".into(),
                },
                join: true,
                format: FormatPatch {
                    bold: Some(true),
                    italic: None,
                    underline: Some(false),
                },
            }),
        }),
        Request::Pdf(PdfRequest::Inspect),
        Request::Pdf(PdfRequest::Unlock(
            UnlockInput::new("demo-pass".into()).unwrap(),
        )),
        Request::Pdf(PdfRequest::Search(PdfSearchQuery {
            query: "العقد".into(),
            max_matches: 50,
            ignore_diacritics: true,
        })),
        Request::Pdf(PdfRequest::RenderTile(PdfTileRequest {
            key: TileKey {
                slot: PageSlotId([5; 16]),
                rev: 2,
                scale_q: Viewport::UNIT_SCALE,
                rotation: 90,
                crop: CropKey {
                    x0_q: 1000,
                    y0_q: 2000,
                    x1_q: 61_200,
                    y1_q: 79_200,
                },
                x: 1,
                y: 2,
                options: 0,
                font_epoch: 1,
            },
            region: RegionPx {
                left: 512,
                top: 512,
                width: 256,
                height: 256,
                bleed: 1,
            },
            view_rotation: 90,
            canvas_x: 0,
            canvas_y: 0,
            thumbnail: false,
        })),
        Request::Pdf(PdfRequest::PageMeta { index: 589 }),
        Request::Pdf(PdfRequest::PageMetaBySlot(PageSlotId([9; 16]))),
    ];
    requests.extend(caret_requests());
    requests
}

fn caret_view() -> CaretView {
    CaretView {
        cell: Some(CELL),
        caret: caret(),
        anchor: stretch().anchor,
        trail: Trail {
            column: None,
            left_down: Some(false),
        },
        marks: marks::ITALIC,
        rects: vec![[1, 2, 3, 4]],
        look: None,
    }
}

/// The same with how the selected paragraphs are set.
fn caret_view_with_look() -> CaretView {
    CaretView {
        look: Some(ParagraphLook {
            any: ParagraphFormat::Heading1.bit()
                | ParagraphFormat::Normal.bit()
                | ParagraphFormat::Numbers.bit(),
            all: ParagraphFormat::Numbers.bit(),
        }),
        ..caret_view()
    }
}

fn every_reply() -> Vec<Reply> {
    let point = TextPoint {
        block: 2,
        byte: 19,
        affinity: Affinity::Upstream,
    };
    vec![
        Reply::Ready(Caps {
            engine: WebEngine::Shara2e7,
            release: release_tag(WEB_RELEASE),
            pixel: PixelMode::Bitmap,
            frame_credits: 2,
            max_surface_px: 4 << 20,
        }),
        Reply::Installed(PackId::Emoji),
        Reply::Opened(Meta {
            format: LocalFormat::Docx,
            blocks: 12,
            editable: true,
            rtl: true,
            across: [816, 96, 720, 861_696],
            fingerprint: [0x5A; 32],
        }),
        Reply::NeedPack(PackId::Base),
        Reply::Applied {
            id: [0xAA; 16],
            next: 10,
            patch: patch(),
        },
        Reply::Frame(FrameMeta {
            lease: 8,
            x: -3,
            y: 600,
            w: 640,
            h: 480,
            stride: 2560,
            partial: true,
            mode: PixelMode::StraightRgba8,
        }),
        Reply::Selection(Selection {
            anchor: point,
            focus: TextPoint {
                affinity: Affinity::Downstream,
                ..point
            },
        }),
        Reply::Semantics(patch()),
        Reply::Bytes { len: 123_456 },
        Reply::Failed {
            code: WebErrorCode::Conflict,
            retryable: true,
        },
        Reply::Closed,
        Reply::Caret(caret()),
        Reply::View(Box::new(caret_view())),
        Reply::View(Box::new(caret_view_with_look())),
        Reply::Pdf(PdfReply::Document(PdfDocumentSummary {
            rev: 1,
            page_count: 1,
            security: SecurityReport {
                encrypted: false,
                password_required: false,
                has_signatures: true,
                signature_count: 1,
                signature_verified: false,
                allow_modify: false,
                allow_copy: true,
                allow_print: true,
                restricted: false,
                can_save_incremental: false,
                read_only_reason: PdfReadOnlyReason::Signed,
            },
            pages: vec![PageSummary {
                slot: PageSlotId([1; 16]),
                source_page: 0,
                label: "i".into(),
                crop: CropKey {
                    x0_q: 0,
                    y0_q: 0,
                    x1_q: 61_200,
                    y1_q: 79_200,
                },
                width_pt_bits: 792.0f32.to_bits(),
                height_pt_bits: 612.0f32.to_bits(),
                initial_rotation: 90,
                organizer_rotation: 0,
                image_only: false,
                partial_reasons: vec![PartialReason::RecursionLimit],
                link_count: 1,
            }],
            links: vec![PdfLink {
                id: 1,
                slot: PageSlotId([1; 16]),
                rect: SlotRect {
                    x0: 100_000,
                    y0: 100_000,
                    x1: 300_000,
                    y1: 200_000,
                },
                kind: LinkKind::SafeExternal,
                target: "https://example.org/doc".into(),
            }],
            can_undo: false,
            can_redo: false,
            dirty: false,
            has_deleted_pages: false,
            partial_reasons: vec![],
        })),
        Reply::Pdf(PdfReply::SearchResults(PdfSearchResults {
            rev: 1,
            total_matches: 1,
            capped: false,
            matches: vec![PdfSearchMatch {
                slot: PageSlotId([1; 16]),
                page_index: 0,
                byte_start: 0,
                byte_end: 10,
                rects: vec![SlotRect {
                    x0: 10_000,
                    y0: 20_000,
                    x1: 90_000,
                    y1: 50_000,
                }],
                snippet: "الْعَقْد".into(),
            }],
        })),
        Reply::Pdf(PdfReply::PageMeta {
            index: 589,
            page: PageSummary {
                slot: PageSlotId([9; 16]),
                source_page: 589,
                label: "590".into(),
                crop: CropKey {
                    x0_q: 0,
                    y0_q: 0,
                    x1_q: 61_200,
                    y1_q: 79_200,
                },
                width_pt_bits: 612.0f32.to_bits(),
                height_pt_bits: 792.0f32.to_bits(),
                initial_rotation: 0,
                organizer_rotation: 0,
                image_only: false,
                partial_reasons: vec![],
                link_count: 0,
            },
        }),
    ]
}

#[test]
fn paragraph_edit_and_caret_vectors_are_stable() {
    // Apply, the operation id, the document family, then the edit.
    let op = |id: u8, tail: &[u8]| {
        let mut bytes = vec![0x05];
        bytes.extend_from_slice(&[id; 16]);
        bytes.push(0x05);
        bytes.extend_from_slice(tail);
        golden(&bytes)
    };
    // Find the paragraph requests by value, not by their place at the end of the
    // list: other engines append their own requests after them.
    let requests = every_request();
    let from = requests
        .iter()
        .position(|request| matches!(request, Request::Create { .. }))
        .unwrap();
    let encoded: Vec<Vec<u8>> = requests[from..from + 10]
        .iter()
        .map(|request| envelope(request.clone()).encode().unwrap())
        .collect();
    // Wathaeq owns request 13 and reply 12; Create, Locate and Caret come after.
    assert_eq!(encoded[0], golden(&[0x0E, 2, 1]));
    assert_eq!(encoded[1], golden(&[0x0F, 3, 0, 0, 0, 14, 0, 0, 0, 0]));
    assert_eq!(encoded[2], op(0xD1, &[1, 1, 0, 0, 0, 6, 0, 0, 0]));
    assert_eq!(encoded[3], op(0xD2, &[2, 2, 0, 0, 0]));
    assert_eq!(
        encoded[4],
        op(0xD3, &[3, 1, 0, 0, 0, 0, 0, 0, 0, 6, 0, 0, 0, 2, 1, 0])
    );
    assert_eq!(encoded[5], op(0xD4, &[4]));
    assert_eq!(encoded[6], op(0xD5, &[5]));
    assert_eq!(encoded[7], op(0xD6, &[6, 2, 0, 0, 0, 1]));
    assert_eq!(encoded[8], op(0xD7, &[6, 2, 0, 0, 0, 0xFF]));
    // Typing is a text edit under its own tag, after the five main ships, then
    // whether it joins the typing run and the switches it is typed with.
    let mut typing = vec![0x05];
    typing.extend_from_slice(&[0xD8; 16]);
    typing.extend_from_slice(&[
        6, 1, 0, 0, 0, 6, 0, 0, 0, 6, 0, 0, 0, 2, 0, 0, 0, 0xD8, 0xB9, 1, 2, 0, 1,
    ]);
    assert_eq!(encoded[9], golden(&typing));

    // A format that changes nothing, a backwards range and an unknown switch or
    // edit are refused before they reach an engine.
    for tail in [
        &[3u8, 1, 0, 0, 0, 0, 0, 0, 0, 6, 0, 0, 0, 0, 0, 0][..],
        &[3, 1, 0, 0, 0, 7, 0, 0, 0, 6, 0, 0, 0, 2, 0, 0],
        &[3, 1, 0, 0, 0, 0, 0, 0, 0, 6, 0, 0, 0, 3, 0, 0],
        // A list level past the deepest one.
        &[6, 2, 0, 0, 0, 9],
        // Nothing to delete, a backwards range, and an edit that does not exist.
        &[7, 1, 0, 0, 0, 4, 0, 0, 0, 4, 0, 0, 0],
        &[7, 1, 0, 0, 0, 5, 0, 0, 0, 4, 0, 0, 0],
        &[7],
        &[8],
        &[9],
    ] {
        assert_eq!(
            Envelope::<Request>::decode(&op(1, tail)).err(),
            Some(WebErrorCode::BadFrame)
        );
    }
    // Text deleted beside the caret, with nothing selected.
    let erase = Request::Apply(Op {
        id: [0xD9; 16],
        command: Command::Doc(DocEdit::Erase {
            block: 1,
            start: 4,
            end: 9,
        }),
    });
    let encoded = envelope(erase.clone()).encode().unwrap();
    assert_eq!(encoded, op(0xD9, &[7, 1, 0, 0, 0, 4, 0, 0, 0, 9, 0, 0, 0]));
    assert_eq!(
        Envelope::<Request>::decode(&encoded).unwrap(),
        envelope(erase)
    );
    // Typing that neither joins nor stands alone, or with an unknown switch.
    let typed = |join: u8, bold: u8| {
        let mut bytes = vec![0x05];
        bytes.extend_from_slice(&[1; 16]);
        bytes.extend_from_slice(&[6, 1, 0, 0, 0, 6, 0, 0, 0, 6, 0, 0, 0, 1, 0, 0, 0, b'a']);
        bytes.extend_from_slice(&[join, bold, 0, 0]);
        golden(&bytes)
    };
    assert!(Envelope::<Request>::decode(&typed(0, 2)).is_ok());
    for broken in [typed(2, 0), typed(1, 3)] {
        assert_eq!(
            Envelope::<Request>::decode(&broken).err(),
            Some(WebErrorCode::BadFrame)
        );
    }

    // A caret names a whole character and has a real size.
    let sent = envelope(Reply::Caret(caret()));
    let bytes = sent.encode().unwrap();
    assert_eq!(Envelope::<Reply>::decode(&bytes).unwrap(), sent);
    assert_eq!(&bytes[..=ENVELOPE_LEN], &golden(&[0x0D])[..]);
    // Wathaeq's shipped request tag stays 13.
    let inspect = envelope(Request::Pdf(PdfRequest::Inspect))
        .encode()
        .unwrap();
    assert_eq!(&inspect[..=ENVELOPE_LEN], &golden(&[0x0D])[..]);
    for broken in [
        Caret {
            point: TextPoint {
                byte: 1,
                ..caret().point
            },
            ..caret()
        },
        Caret {
            bounds: [0, 0, -1, 4],
            ..caret()
        },
        Caret {
            caret: [0, 0, 1, -4],
            ..caret()
        },
        // Formatting stretches must follow each other to the end of the text, on
        // characters, with known marks, and a list level must exist.
        Caret {
            runs: vec![MarkRun { end: 4, marks: 0 }],
            ..caret()
        },
        Caret {
            runs: vec![MarkRun { end: 1, marks: 0 }, MarkRun { end: 6, marks: 0 }],
            ..caret()
        },
        Caret {
            runs: vec![MarkRun { end: 4, marks: 0 }, MarkRun { end: 2, marks: 0 }],
            ..caret()
        },
        Caret {
            runs: vec![MarkRun { end: 6, marks: 16 }],
            ..caret()
        },
        Caret {
            list: Some(9),
            ..caret()
        },
    ] {
        let bytes = envelope(Reply::Caret(broken)).encode();
        assert!(bytes.is_err() || Envelope::<Reply>::decode(&bytes.unwrap()).is_err());
    }
}

#[test]
fn caret_question_and_span_vectors_are_stable() {
    // Anchor and focus: block, byte and side of each.
    const STRETCH: &[u8] = &[1, 0, 0, 0, 1, 0, 0, 0, 1, 2, 0, 0, 0, 3, 0, 0, 0, 1];
    const CELL_BYTES: &[u8] = &[4, 0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0];
    const BAND: &[u8] = &[0xFF, 0xFF, 0xFF, 0xFF, 0x58, 2, 0, 0];
    let asked = |cell: Option<&[u8]>, parts: &[&[u8]]| {
        let mut bytes = vec![0x11, u8::from(cell.is_some())];
        bytes.extend_from_slice(cell.unwrap_or_default());
        bytes.extend_from_slice(BAND);
        bytes.extend(parts.concat());
        golden(&bytes)
    };
    let changed = |id: u8, parts: &[&[u8]]| {
        let mut bytes = vec![0x05];
        bytes.extend_from_slice(&[id; 16]);
        bytes.extend(parts.concat());
        golden(&bytes)
    };
    let from_to: &[u8] = &[1, 0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0];
    let expected = [
        asked(None, &[&[1], STRETCH]),
        asked(
            None,
            &[&[2, 7, 0, 0, 0, 0xFE, 0xFF, 0xFF, 0xFF, 1, 1], STRETCH],
        ),
        asked(
            Some(CELL_BYTES),
            &[&[3], STRETCH, &[17, 1, 1, 9, 0, 0, 0, 1, 1, 0xF4, 1, 0, 0]],
        ),
        asked(None, &[&[4]]),
        asked(
            None,
            &[&[5], STRETCH, &[2, 0, 0, 0, 0xD8, 0xB9, 2, 0, 0, 0]],
        ),
        asked(None, &[&[6], STRETCH]),
        changed(0xE1, &[&[8], from_to, &[1, 2, 0, 0, 0, b'a', b'\n']]),
        changed(0xE2, &[&[9], CELL_BYTES, &[8], from_to, &[2, 2, 0, 0]]),
        changed(0xE3, &[&[8], from_to, &[3]]),
        changed(0xE6, &[&[8], from_to, &[4, 2, 0, 0, 0, b'b', b'\n']]),
        changed(0xE4, &[&[5, 8, 4, 0, 0, 0]]),
        changed(
            0xE5,
            &[&[10], STRETCH, &[9], CELL_BYTES, &[8], from_to, &[3]],
        ),
        changed(0xE7, &[&[8], from_to, &[5, 1]]),
        changed(0xE8, &[&[8], from_to, &[5, 0]]),
        changed(0xE9, &[&[8], from_to, &[6, 4]]),
        changed(0xEA, &[&[9], CELL_BYTES, &[8], from_to, &[6, 12]]),
        asked(None, &[&[7, 3, 0, 0, 0, 14, 0, 0, 0, 0]]),
    ];
    for (request, bytes) in caret_requests().into_iter().zip(expected) {
        let name = format!("{request:?}");
        assert_eq!(envelope(request).encode().unwrap(), bytes, "{name}");
    }
    let sent = envelope(Reply::View(Box::new(caret_view())));
    let bytes = sent.encode().unwrap();
    assert_eq!(bytes[ENVELOPE_LEN], 0x0F);
    assert_eq!(Envelope::<Reply>::decode(&bytes).unwrap(), sent);

    // Refused before an engine sees them: a stretch that runs backwards, a format that
    // changes nothing, an undo or a second cell inside a cell, a key that does not exist
    // and a caret inside a letter.
    let backwards: &[u8] = &[2, 0, 0, 0, 3, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0];
    for broken in [
        changed(1, &[&[8], backwards, &[3]]),
        changed(1, &[&[8], from_to, &[2, 0, 0, 0]]),
        changed(1, &[&[8], from_to, &[6, 13]]),
        changed(1, &[&[8], from_to, &[7]]),
        changed(1, &[&[9], CELL_BYTES, &[5, 4]]),
        changed(
            1,
            &[&[9], CELL_BYTES, &[9], CELL_BYTES, &[8], from_to, &[3]],
        ),
        // One selection only, around an edit, and of something.
        changed(1, &[&[10], STRETCH, &[10], STRETCH, &[8], from_to, &[3]]),
        changed(1, &[&[10], STRETCH, &[5, 4]]),
        changed(
            1,
            &[
                &[10],
                &STRETCH[..STRETCH.len() / 2],
                &STRETCH[..STRETCH.len() / 2],
                &[8],
                from_to,
                &[3],
            ],
        ),
        asked(None, &[&[3], STRETCH, &[18, 0, 0, 0, 0, 0, 0, 0]]),
        asked(
            None,
            &[&[5], STRETCH, &[2, 0, 0, 0, 0xD8, 0xB9, 1, 0, 0, 0]],
        ),
        asked(None, &[&[7]]),
        asked(None, &[&[8]]),
    ] {
        assert_eq!(
            Envelope::<Request>::decode(&broken).err(),
            Some(WebErrorCode::BadFrame)
        );
    }
}

#[test]
fn golden_wire_vectors_are_stable() {
    assert_eq!(envelope(Request::Close).encode().unwrap(), golden(&[0x0C]));
    assert_eq!(
        envelope(Request::Release(7)).encode().unwrap(),
        golden(&[0x0B, 7, 0, 0, 0])
    );
    assert_eq!(
        envelope(Request::Cancel(0x0102_0304)).encode().unwrap(),
        golden(&[0x0A, 4, 3, 2, 1])
    );
    assert_eq!(
        envelope(Request::New { rtl: true }).encode().unwrap(),
        golden(&[0x04, 1])
    );

    let mut hello = vec![0x01, 0x02];
    hello.extend_from_slice(b"0.2.0-s01-02");
    hello.extend_from_slice(&[0; 20]);
    hello.push(1);
    assert_eq!(
        envelope(Request::Hello {
            engine: WebEngine::Wathaeq,
            release: release_tag(WEB_RELEASE),
            bitmap: true,
        })
        .encode()
        .unwrap(),
        golden(&hello)
    );

    // Text edit: id, family tag 1, block 0, start 1, end 2, then the UTF-8 of "ع".
    let mut apply = vec![0x05];
    apply.extend_from_slice(&[0xAA; 16]);
    apply.push(1);
    apply.extend_from_slice(&[0, 0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 2, 0, 0, 0, 0xD8, 0xB9]);
    assert_eq!(
        envelope(Request::Apply(text_op(0xAA, 1, 2, "ع")))
            .encode()
            .unwrap(),
        golden(&apply)
    );

    // A 64-bit node identifier keeps all eight bytes, little endian.
    let mut scene = vec![0x05];
    scene.extend_from_slice(&[3; 16]);
    scene.push(4);
    scene.extend_from_slice(&[8, 7, 6, 5, 4, 3, 2, 1]);
    scene.extend_from_slice(&(-40i32).to_le_bytes());
    scene.extend_from_slice(&i32::MAX.to_le_bytes());
    let scene_req = every_request()
        .into_iter()
        .find(|r| {
            matches!(
                r,
                Request::Apply(Op {
                    command: Command::Scene(_),
                    ..
                })
            )
        })
        .unwrap();
    assert_eq!(envelope(scene_req).encode().unwrap(), golden(&scene));

    assert_eq!(
        envelope(Reply::Failed {
            code: WebErrorCode::Conflict,
            retryable: true,
        })
        .encode()
        .unwrap(),
        golden(&[0x0A, 8, 1])
    );
    assert_eq!(envelope(Reply::Closed).encode().unwrap(), golden(&[0x0B]));
    assert_eq!(
        envelope(Reply::NeedPack(PackId::Base)).encode().unwrap(),
        golden(&[0x04, 1])
    );
    assert_eq!(
        envelope(Reply::Bytes { len: 0x0001_E240 })
            .encode()
            .unwrap(),
        golden(&[0x09, 0x40, 0xE2, 0x01, 0x00])
    );
}

#[test]
fn every_request_and_reply_round_trips_canonically() {
    for request in every_request() {
        let sent = envelope(request);
        let bytes = sent.encode().unwrap();
        assert!(bytes.len() <= MAX_HEADER_BYTES);
        let received = Envelope::<Request>::decode(&bytes).unwrap();
        assert_eq!(received, sent);
        assert_eq!(received.encode().unwrap(), bytes);
        assert_eq!(EnvelopeHead::peek(&bytes), Some(sent.head()));
    }
    for reply in every_reply() {
        let sent = envelope(reply);
        let bytes = sent.encode().unwrap();
        let received = Envelope::<Reply>::decode(&bytes).unwrap();
        assert_eq!(received, sent);
        assert_eq!(received.encode().unwrap(), bytes);
    }
}

#[test]
fn every_truncation_and_any_trailing_byte_is_rejected() {
    for request in every_request() {
        let bytes = envelope(request).encode().unwrap();
        for cut in 0..bytes.len() {
            assert!(
                Envelope::<Request>::decode(&bytes[..cut]).is_err(),
                "prefix of {cut} bytes decoded"
            );
        }
        let mut longer = bytes.clone();
        longer.push(0);
        assert_eq!(
            Envelope::<Request>::decode(&longer),
            Err(WebErrorCode::BadFrame)
        );
    }
    for reply in every_reply() {
        let bytes = envelope(reply).encode().unwrap();
        for cut in 0..bytes.len() {
            assert!(Envelope::<Reply>::decode(&bytes[..cut]).is_err());
        }
        let mut longer = bytes;
        longer.push(0);
        assert!(Envelope::<Reply>::decode(&longer).is_err());
    }
}

// One-based wire order, independent of the codec so reordering breaks the test.
const FAILURE_CODES: &[WebErrorCode] = &[
    WebErrorCode::BadVersion,
    WebErrorCode::BadFrame,
    WebErrorCode::CorruptPack,
    WebErrorCode::MissingFont,
    WebErrorCode::Unsupported,
    WebErrorCode::Limit,
    WebErrorCode::Permission,
    WebErrorCode::Conflict,
    WebErrorCode::UnsafeExport,
    WebErrorCode::Trap,
    WebErrorCode::TimedOut,
    WebErrorCode::Cancelled,
    WebErrorCode::MergeSize,
    WebErrorCode::Unchanged,
    WebErrorCode::InputSpill,
    WebErrorCode::MoveResults,
    WebErrorCode::ResultsUnclear,
    WebErrorCode::MoveHeader,
    WebErrorCode::TableHeader,
    WebErrorCode::TableHidden,
];

#[test]
fn failure_codes_keep_their_wire_tags() {
    for (index, &code) in FAILURE_CODES.iter().enumerate() {
        let tag = u8::try_from(index + 1).unwrap();
        for retryable in [false, true] {
            let bytes = golden(&[0x0A, tag, u8::from(retryable)]);
            let reply = envelope(Reply::Failed { code, retryable });
            assert_eq!(reply.encode().unwrap(), bytes, "{code:?}");
            assert_eq!(Envelope::<Reply>::decode(&bytes).unwrap(), reply);
        }
    }
}

#[test]
fn invalid_versions_tags_enums_and_lengths_are_rejected() {
    let close = envelope(Request::Close).encode().unwrap();

    let mut stale = close.clone();
    stale[0] = 2;
    assert_eq!(
        Envelope::<Request>::decode(&stale),
        Err(WebErrorCode::BadVersion)
    );

    for tag in [0u8, 14, 0x7F, 0xFF] {
        let mut unknown = close.clone();
        unknown[ENVELOPE_LEN] = tag;
        assert!(Envelope::<Request>::decode(&unknown).is_err());
        assert!(Envelope::<Reply>::decode(&unknown).is_err());
    }

    // Booleans are exactly 0 or 1, so one message has one encoding.
    let mut odd_bool = envelope(Request::New { rtl: true }).encode().unwrap();
    *odd_bool.last_mut().unwrap() = 2;
    assert_eq!(
        Envelope::<Request>::decode(&odd_bool),
        Err(WebErrorCode::BadFrame)
    );

    // Unknown engine, format, pack, pixel mode and error code.
    let mut engine = envelope(every_request().remove(0)).encode().unwrap();
    engine[ENVELOPE_LEN + 1] = 6;
    assert!(Envelope::<Request>::decode(&engine).is_err());
    let mut format = envelope(Request::Export(LocalFormat::Csv))
        .encode()
        .unwrap();
    format[ENVELOPE_LEN + 1] = LocalFormat::ALL.len() as u8;
    assert!(Envelope::<Request>::decode(&format).is_err());
    let mut pack = envelope(Reply::NeedPack(PackId::Base)).encode().unwrap();
    pack[ENVELOPE_LEN + 1] = 7;
    assert!(Envelope::<Reply>::decode(&pack).is_err());
    let first_unknown = u8::try_from(FAILURE_CODES.len() + 1).unwrap();
    for tag in std::iter::once(0).chain(first_unknown..=u8::MAX) {
        assert_eq!(
            Envelope::<Reply>::decode(&golden(&[0x0A, tag, 0])),
            Err(WebErrorCode::BadFrame),
            "failure code {tag}"
        );
    }

    // A declared text length beyond the buffer, and one beyond the inline limit.
    let mut apply = envelope(Request::Apply(text_op(1, 0, 0, "abc")))
        .encode()
        .unwrap();
    let len_at = apply.len() - 3 - 4;
    apply[len_at..len_at + 4].copy_from_slice(&4u32.to_le_bytes());
    assert_eq!(
        Envelope::<Request>::decode(&apply),
        Err(WebErrorCode::BadFrame)
    );
    apply[len_at..len_at + 4].copy_from_slice(&u32::MAX.to_le_bytes());
    assert_eq!(
        Envelope::<Request>::decode(&apply),
        Err(WebErrorCode::Limit)
    );

    // Invalid UTF-8, a reversed range and more than three quarter turns.
    let mut bad_text = envelope(Request::Apply(text_op(1, 0, 0, "ab")))
        .encode()
        .unwrap();
    let last = bad_text.len() - 1;
    bad_text[last] = 0xFF;
    assert_eq!(
        Envelope::<Request>::decode(&bad_text),
        Err(WebErrorCode::BadFrame)
    );
    let mut reversed = golden(&[0x05]);
    reversed.extend_from_slice(&[9; 16]);
    reversed.push(1);
    reversed.extend_from_slice(&[0, 0, 0, 0, 5, 0, 0, 0, 4, 0, 0, 0, 0, 0, 0, 0]);
    assert_eq!(
        Envelope::<Request>::decode(&reversed),
        Err(WebErrorCode::BadFrame)
    );
    let mut turns = golden(&[0x05]);
    turns.extend_from_slice(&[9; 16]);
    // PdfEdit::Rotate with 1 slot and invalid non-90-degree angle (45 deg).
    turns.extend_from_slice(&[2, 2, 1, 0]);
    turns.extend_from_slice(&[7; 16]);
    turns.extend_from_slice(&45i16.to_le_bytes());
    assert_eq!(
        Envelope::<Request>::decode(&turns),
        Err(WebErrorCode::BadFrame)
    );
}

#[test]
fn headers_above_the_control_cap_never_encode_or_decode() {
    let oversized = text_op(1, 0, 0, &"x".repeat(MAX_HEADER_BYTES));
    assert_eq!(
        envelope(Request::Apply(oversized)).encode(),
        Err(WebErrorCode::Limit)
    );
    assert_eq!(
        Envelope::<Request>::decode(&vec![0u8; MAX_HEADER_BYTES + 1]),
        Err(WebErrorCode::Limit)
    );
    assert_eq!(EnvelopeHead::peek(&vec![1u8; MAX_HEADER_BYTES + 1]), None);

    let mut many = patch();
    many.upserts = vec![many.upserts[0].clone(); MAX_PATCH_NODES + 1];
    assert!(!many.within_bounds());
    let mut long = patch();
    long.upserts[0].text = "ن".repeat(MAX_NODE_TEXT_BYTES);
    assert!(!long.within_bounds());
    assert!(patch().within_bounds());
}

#[test]
fn dimensions_are_checked_before_any_surface_exists() {
    let view = |w, h, scale| {
        envelope(Request::Paint(Viewport {
            x: 0,
            y: 0,
            w,
            h,
            scale,
            font_epoch: 0,
        }))
        .encode()
        .unwrap()
    };
    assert_eq!(
        Envelope::<Request>::decode(&view(0, 10, 1)),
        Err(WebErrorCode::Limit)
    );
    assert_eq!(
        Envelope::<Request>::decode(&view(10, 0, 1)),
        Err(WebErrorCode::Limit)
    );
    assert_eq!(
        Envelope::<Request>::decode(&view(65_536, 65_536, 1)),
        Err(WebErrorCode::Limit)
    );
    assert_eq!(
        Envelope::<Request>::decode(&view(40_000, 40_000, 1)),
        Err(WebErrorCode::Limit)
    );
    assert_eq!(
        Envelope::<Request>::decode(&view(10, 10, 0)),
        Err(WebErrorCode::BadFrame)
    );
    assert!(Envelope::<Request>::decode(&view(1, 1, 1)).is_ok());

    // A frame whose stride disagrees with its width would overrun the attachment.
    let frame = |w, h, stride| {
        envelope(Reply::Frame(FrameMeta {
            lease: 1,
            x: 0,
            y: 0,
            w,
            h,
            stride,
            partial: false,
            mode: PixelMode::StraightRgba8,
        }))
        .encode()
        .unwrap()
    };
    assert!(Envelope::<Reply>::decode(&frame(8, 2, 32)).is_ok());
    assert_eq!(
        Envelope::<Reply>::decode(&frame(8, 2, 36)),
        Err(WebErrorCode::BadFrame)
    );
    assert_eq!(
        Envelope::<Reply>::decode(&frame(0, 2, 0)),
        Err(WebErrorCode::Limit)
    );
}

#[test]
fn attachments_are_typed_and_sized_per_message() {
    assert_eq!(
        Request::Install(pack_ref()).expected_attachment(),
        Attachment::Bytes(400)
    );
    assert_eq!(
        Request::Open {
            format: LocalFormat::Pdf,
            len: 9
        }
        .expected_attachment(),
        Attachment::Bytes(9)
    );
    for request in every_request() {
        if !matches!(request, Request::Install(_) | Request::Open { .. }) {
            assert_eq!(request.expected_attachment(), Attachment::None);
        }
    }
    let frame = |mode| {
        Reply::Frame(FrameMeta {
            lease: 1,
            x: 0,
            y: 0,
            w: 8,
            h: 2,
            stride: 32,
            partial: false,
            mode,
        })
    };
    assert_eq!(
        frame(PixelMode::Bitmap).expected_attachment(),
        Attachment::Bitmap
    );
    assert_eq!(
        frame(PixelMode::StraightRgba8).expected_attachment(),
        Attachment::Bytes(64)
    );
    assert_eq!(
        Reply::Bytes { len: 5 }.expected_attachment(),
        Attachment::Bytes(5)
    );
    assert!(check_attachment(Attachment::Bytes(5), Attachment::Bytes(5)).is_ok());
    for (expected, actual) in [
        (Attachment::Bytes(5), Attachment::Bytes(4)),
        (Attachment::Bytes(5), Attachment::None),
        (Attachment::None, Attachment::Bytes(0)),
        (Attachment::Bitmap, Attachment::Bytes(64)),
        (Attachment::None, Attachment::Bitmap),
    ] {
        assert_eq!(
            check_attachment(expected, actual),
            Err(WebErrorCode::BadFrame)
        );
    }
}

/// xorshift64*: deterministic, so a failure reproduces from the seed alone.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

#[test]
fn fuzzed_headers_never_panic_and_only_decode_canonically() {
    let mut rng = Rng(0x5EED_0102_0304_0506);
    let requests: Vec<Vec<u8>> = every_request()
        .into_iter()
        .map(|r| envelope(r).encode().unwrap())
        .collect();
    let replies: Vec<Vec<u8>> = every_reply()
        .into_iter()
        .map(|r| envelope(r).encode().unwrap())
        .collect();
    for round in 0..40_000 {
        let pool = if round % 2 == 0 { &requests } else { &replies };
        let mut bytes = pool[rng.below(pool.len())].clone();
        for _ in 0..1 + rng.below(4) {
            match rng.below(4) {
                0 => {
                    let at = rng.below(bytes.len());
                    bytes[at] = rng.next() as u8;
                }
                1 => bytes.truncate(rng.below(bytes.len() + 1)),
                2 => bytes.push(rng.next() as u8),
                _ => {
                    let at = rng.below(bytes.len());
                    bytes[at] ^= 1 << rng.below(8);
                }
            }
            if bytes.is_empty() {
                bytes.push(0);
            }
        }
        if let Ok(decoded) = Envelope::<Request>::decode(&bytes) {
            assert_eq!(decoded.encode().unwrap(), bytes);
        }
        if let Ok(decoded) = Envelope::<Reply>::decode(&bytes) {
            assert_eq!(decoded.encode().unwrap(), bytes);
        }
        let _ = EnvelopeHead::peek(&bytes);
    }
}

fn failed(reply: &Reply) -> (WebErrorCode, bool) {
    match reply {
        Reply::Failed { code, retryable } => (*code, *retryable),
        other => panic!("expected a failure, got {other:?}"),
    }
}

#[test]
fn nothing_is_accepted_before_a_valid_handshake() {
    let mut worker = Harness::new(WebEngine::Nosos);
    for request in [
        Request::New { rtl: false },
        Request::Close,
        Request::Paint(Viewport {
            x: 0,
            y: 0,
            w: 4,
            h: 4,
            scale: 1,
            font_epoch: 0,
        }),
    ] {
        assert_eq!(
            failed(&worker.send(request, None)),
            (WebErrorCode::BadFrame, false)
        );
    }
    // The wrong engine and a skewed release both stop before any input is transferred.
    assert_eq!(
        failed(&worker.hello(WebEngine::Jadawel, true)),
        (WebErrorCode::Unsupported, false)
    );
    assert_eq!(
        failed(&worker.send(
            Request::Hello {
                engine: WebEngine::Nosos,
                release: release_tag("0.1.0-s01-01"),
                bitmap: false,
            },
            None
        )),
        (WebErrorCode::BadVersion, false)
    );
    let Reply::Ready(caps) = worker.hello(WebEngine::Nosos, true) else {
        panic!("handshake failed");
    };
    // The worker realm has not proven bitmap transfer here, so it must not claim it.
    assert_eq!(caps.pixel, PixelMode::StraightRgba8);
    assert_eq!(caps.frame_credits, 2);
    assert_eq!(caps.max_surface_px, 4 << 20);
    assert_eq!(caps.release, release_tag(WEB_RELEASE));
    // A second handshake cannot rebind the session.
    assert_eq!(
        failed(&worker.hello(WebEngine::Nosos, true)),
        (WebErrorCode::BadFrame, false)
    );
}

/// Only the worker of text knows the longer tag, and only for its own release. Refused, a shell
/// may greet it again with the plain one: a worker from before answers that, too.
#[test]
fn a_shell_can_ask_for_paragraphs_and_be_refused_and_ask_again() {
    let plain = release_tag(WEB_RELEASE);
    let tag = paragraphs_tag(plain);
    assert!(tag.starts_with(b"0.2.0-s01-02+paragraphs\0"));
    let hello = |engine, release| Request::Hello {
        engine,
        release,
        bitmap: false,
    };
    let mut worker = Harness::new(WebEngine::Nosos);
    let Reply::Ready(caps) = worker.send(hello(WebEngine::Nosos, tag), None) else {
        panic!("handshake failed");
    };
    assert_eq!(caps.release, tag);
    for (engine, refused) in [
        (WebEngine::Jadawel, tag),
        (
            WebEngine::Nosos,
            paragraphs_tag(release_tag("0.1.0-s01-01")),
        ),
        (WebEngine::Nosos, paragraphs_tag(tag)),
    ] {
        let mut worker = Harness::new(engine);
        assert_eq!(
            failed(&worker.send(hello(engine, refused), None)),
            (WebErrorCode::BadVersion, false)
        );
        let plain = engine_release(engine, plain);
        let Reply::Ready(caps) = worker.send(hello(engine, plain), None) else {
            panic!("the plain greeting is taken after that");
        };
        assert_eq!(caps.release, plain);
    }
}

/// A shell from before results could be out of date reads a shorter description of a sheet.
/// It is refused before it sends a document that it could not show.
#[test]
fn a_worker_of_sheets_refuses_a_shell_that_cannot_read_its_answers() {
    let plain = release_tag(WEB_RELEASE);
    let tag = engine_release(WebEngine::Jadawel, plain);
    assert!(tag.starts_with(b"0.2.0-s01-02+results\0"));
    for engine in [
        WebEngine::Nosos,
        WebEngine::Wathaeq,
        WebEngine::Rosoom,
        WebEngine::Shara2e7,
    ] {
        assert_eq!(engine_release(engine, plain), plain);
    }
    let hello = |release| Request::Hello {
        engine: WebEngine::Jadawel,
        release,
        bitmap: false,
    };
    let mut worker = Harness::new(WebEngine::Jadawel);
    let other = engine_release(WebEngine::Jadawel, release_tag("0.1.0-s01-01"));
    for refused in [plain, other, engine_release(WebEngine::Jadawel, tag)] {
        assert_eq!(
            failed(&worker.send(hello(refused), None)),
            (WebErrorCode::BadVersion, false)
        );
        assert_eq!(
            failed(&worker.send(Request::New { rtl: false }, None)),
            (WebErrorCode::BadFrame, false)
        );
    }
    let Reply::Ready(caps) = worker.send(hello(tag), None) else {
        panic!("handshake failed");
    };
    assert_eq!(caps.release, tag);
}

#[test]
fn foreign_stale_and_replayed_envelopes_are_isolated() {
    let mut worker = Harness::ready(WebEngine::Nosos);
    let before = worker.fingerprint();
    let op = Request::Apply(text_op(1, 0, 0, "kept"));

    let mut foreign = worker.envelope(op.clone());
    foreign.session = [8; 16];
    let (reply, _) = worker.raw(&foreign.encode().unwrap(), None).unwrap();
    assert_eq!(failed(&reply.body), (WebErrorCode::BadFrame, false));

    let mut stale = worker.envelope(op.clone());
    stale.generation = 0;
    let (reply, _) = worker.raw(&stale.encode().unwrap(), None).unwrap();
    assert_eq!(failed(&reply.body), (WebErrorCode::BadFrame, false));

    let mut replayed = worker.envelope(op.clone());
    replayed.request = 1;
    let (reply, _) = worker.raw(&replayed.encode().unwrap(), None).unwrap();
    assert_eq!(failed(&reply.body), (WebErrorCode::BadFrame, false));

    assert_eq!(worker.fingerprint(), before);
    assert_eq!(worker.dispatcher.rev(), 0);
    assert!(matches!(
        worker.send(op, None),
        Reply::Applied { next: 1, .. }
    ));
    assert_ne!(worker.fingerprint(), before);
}

#[test]
fn malformed_and_mismatched_requests_cannot_mutate_state() {
    let mut worker = Harness::ready(WebEngine::Nosos);
    assert!(matches!(
        worker.send(Request::Apply(text_op(1, 0, 0, "مرحبا")), None),
        Reply::Applied { next: 1, .. }
    ));
    let fingerprint = worker.fingerprint();
    let pack = base_pack();

    // Unexpected, missing and wrongly sized attachments.
    let rejected = [
        (Request::Apply(text_op(2, 0, 0, "x")), Some(&b"extra"[..])),
        (Request::Install(pack.key), None),
        (Request::Install(pack.key), Some(&pack.compressed[1..])),
        (
            Request::Open {
                format: LocalFormat::PlainText,
                len: 4,
            },
            Some(&b"12345"[..]),
        ),
        (Request::Close, Some(&b""[..])),
    ];
    for (request, attachment) in rejected {
        assert_eq!(
            failed(&worker.send(request, attachment)),
            (WebErrorCode::BadFrame, false)
        );
    }

    // A command from another engine's family, a stale base revision, a range past the
    // end and a range that splits a character.
    let scene = Op {
        id: [5; 16],
        command: Command::Scene(SceneEdit {
            node: 1,
            dx: 1,
            dy: 1,
        }),
    };
    assert_eq!(
        failed(&worker.send(Request::Apply(scene), None)),
        (WebErrorCode::Unsupported, false)
    );
    worker.rev = 0;
    assert_eq!(
        failed(&worker.send(Request::Apply(text_op(6, 0, 0, "late")), None)),
        (WebErrorCode::Conflict, true)
    );
    worker.rev = 1;
    for (start, end) in [(0, 99), (1, 2), (11, 11)] {
        assert_eq!(
            failed(&worker.send(Request::Apply(text_op(7, start, end, "z")), None)),
            (WebErrorCode::Conflict, true)
        );
    }

    // Garbage, an empty header and an unknown lease.
    for header in [&b""[..], &[0xFF; 9][..], &[1, 0, 0][..]] {
        let (reply, payload) = worker.raw(header, None).unwrap();
        assert!(matches!(reply.body, Reply::Failed { .. }));
        assert_eq!(payload, Payload::None);
    }
    assert_eq!(
        failed(&worker.send(Request::Release(99), None)),
        (WebErrorCode::BadFrame, false)
    );
    // A second document cannot replace the open one.
    assert_eq!(
        failed(&worker.send(Request::New { rtl: false }, None)),
        (WebErrorCode::Conflict, true)
    );

    assert_eq!(worker.fingerprint(), fingerprint);
    assert_eq!(worker.dispatcher.rev(), 1);
    assert_eq!(worker.dispatcher.live_leases(), 0);
}

#[test]
fn duplicate_operation_ids_apply_once_and_collisions_are_refused() {
    let mut worker = Harness::ready(WebEngine::Nosos);
    let op = text_op(0x42, 0, 0, "once ");
    let first = worker.send(Request::Apply(op.clone()), None);
    let Reply::Applied { id, next, patch } = &first else {
        panic!("not applied: {first:?}");
    };
    assert_eq!((*id, *next), ([0x42; 16], 1));
    let fingerprint = worker.fingerprint();
    assert_eq!(patch.fingerprint, fingerprint);

    // A retry, even from a stale base revision, returns the same acknowledgement.
    worker.rev = 0;
    assert_eq!(worker.send(Request::Apply(op.clone()), None), first);
    worker.rev = 1;
    assert_eq!(worker.send(Request::Apply(op), None), first);
    assert_eq!(worker.fingerprint(), fingerprint);
    assert_eq!(worker.dispatcher.rev(), 1);

    // The same identifier with different content is a collision, not a retry.
    assert_eq!(
        failed(&worker.send(Request::Apply(text_op(0x42, 0, 0, "twice")), None)),
        (WebErrorCode::Conflict, false)
    );
    assert_eq!(worker.fingerprint(), fingerprint);
    assert_eq!(worker.dispatcher.rev(), 1);
}

#[test]
fn cancel_and_release_are_silent_and_close_resets_the_link() {
    let mut worker = Harness::ready(WebEngine::Rosoom);
    assert!(worker.try_send(Request::Cancel(3), None).is_none());
    assert_eq!(worker.send(Request::Close, None), Reply::Closed);
    // After `Close` the worker is unlinked again and accepts only a new handshake.
    assert_eq!(
        failed(&worker.send(Request::New { rtl: false }, None)),
        (WebErrorCode::BadFrame, false)
    );
}

#[test]
fn sheet_wire_tags_round_trip_and_reject_invalid_dates_and_zoom() {
    use maktab_protocol::web::sheet::{
        CellDetail, CellRef, CellSpan, CellSummary, CellValueState, CivilDate, ColId, GridEdge,
        GridEdit, GridFillDirection, GridHit, GridNavDirection, GridPatch, GridRange, GridViewport,
        RecalcStatus, RowId, SheetId, SheetReply, SheetRequest, SheetTabSummary, StaleReason,
        WorkbookSummary,
    };

    let date = CivilDate::new(2024, 2, 29).unwrap();
    assert!(CivilDate::new(2023, 2, 29).is_err());

    let vp = GridViewport {
        sheet: SheetId(1),
        scroll_x: 64,
        scroll_y: 48,
        width_px: 800,
        height_px: 480,
        zoom_q: Viewport::UNIT_SCALE,
        active_row: RowId(2),
        active_col: ColId(1),
        sel_anchor_row: 1,
        sel_anchor_col: 0,
        sel_focus_row: 2,
        sel_focus_col: 1,
        dark: false,
        arabic: true,
        nav_epoch: 2,
        nav_seq: 7,
    };

    let requests = [
        Request::Apply(Op {
            id: [91; 16],
            command: Command::Grid(GridEdit::SetInput {
                at: CellRef::new(1, 0, 0),
                raw: "=SUM(A1:A3)".into(),
                date,
            }),
        }),
        Request::Apply(Op {
            id: [92; 16],
            command: Command::Grid(GridEdit::Recalculate { date }),
        }),
        Request::Apply(Op {
            id: [93; 16],
            command: Command::Grid(GridEdit::Undo),
        }),
        Request::Apply(Op {
            id: [94; 16],
            command: Command::Grid(GridEdit::Redo { date: Some(date) }),
        }),
        Request::Apply(Op {
            id: [95; 16],
            command: Command::Grid(GridEdit::ClearRange {
                sheet: SheetId(1),
                start_row: RowId(0),
                start_col: ColId(0),
                end_row: RowId(2),
                end_col: ColId(2),
                date,
            }),
        }),
        Request::Apply(Op {
            id: [96; 16],
            command: Command::Grid(GridEdit::FillRange {
                sheet: SheetId(1),
                start_row: RowId(0),
                start_col: ColId(0),
                end_row: RowId(5),
                end_col: ColId(2),
                direction: GridFillDirection::Down,
                date,
            }),
        }),
        Request::Sheet(SheetRequest::Inspect),
        Request::Sheet(SheetRequest::SyncViewport(vp)),
        Request::Sheet(SheetRequest::HitTest {
            viewport: vp,
            x_px: 120,
            y_px: 48,
        }),
        Request::Sheet(SheetRequest::CellDetail {
            at: CellRef::new(1, 2, 3),
        }),
        Request::Sheet(SheetRequest::ExportDelimited {
            sheet: SheetId(1),
            delimiter: b',',
        }),
        Request::Sheet(SheetRequest::FindEdge {
            sheet: SheetId(1),
            from_row: RowId(0),
            from_col: ColId(0),
            direction: GridNavDirection::Down,
            extend: true,
            nav_epoch: 2,
            nav_seq: 9,
        }),
        Request::Sheet(SheetRequest::ExtendSelection {
            sheet: SheetId(1),
            anchor_row: RowId(1),
            anchor_col: ColId(2),
            from_row: RowId(3),
            from_col: ColId(4),
            direction: GridNavDirection::Left,
            nav_epoch: 2,
            nav_seq: 9,
        }),
    ];
    for req in requests {
        let env = Envelope {
            v: PROTOCOL_VERSION,
            session: [5; 16],
            generation: 1,
            request: 1,
            rev: 0,
            view: 1,
            body: req,
        };
        let encoded = env.encode().unwrap();
        let decoded = Envelope::<Request>::decode(&encoded).unwrap();
        assert_eq!(decoded, env);
    }

    let replies = [
        Reply::Sheet(SheetReply::Workbook(WorkbookSummary {
            sheets: vec![SheetTabSummary {
                id: SheetId(1),
                index: 0,
                name: "الميزانية".into(),
                rtl: true,
                protected: false,
                truncated: false,
                frozen_rows: 1,
                frozen_cols: 1,
                row_count: 1000,
                col_count: 26,
                total_width_px: 1664,
                total_height_px: 24000,
                header_col_width: 50,
                header_row_height: 24,
            }],
            active_sheet: SheetId(1),
            editable: true,
            truncated: false,
            date_1904: false,
            has_external_refs: false,
            dirty: false,
            can_undo: true,
            can_redo: false,
            source_format: LocalFormat::Xlsx,
            recalc: RecalcStatus {
                evaluated: 3,
                circular: 0,
                unsupported: 1,
                timed_out: false,
                incomplete: true,
                cache_only: false,
                stale: true,
            },
            fingerprint: [7; 32],
        })),
        Reply::Sheet(SheetReply::Grid(GridPatch {
            sheet: SheetId(1),
            rtl: true,
            protected: false,
            active: CellRef::new(1, 0, 0),
            active_row_index: 0,
            active_col_index: 0,
            active_raw: "=TODAY()".into(),
            active_display: "45351".into(),
            active_is_formula: true,
            active_state: CellValueState::Stale,
            active_stale: Some(StaleReason::Reads(CellRef::new(2, 3, 4))),
            active_merge: Some(CellSpan {
                row_span: 2,
                col_span: 2,
            }),
            visible_row_start: 0,
            visible_row_end: 10,
            visible_col_start: 0,
            visible_col_end: 5,
            frozen_rows: 1,
            frozen_cols: 1,
            total_rows: 1000,
            total_cols: 26,
            total_width_px: 1664,
            total_height_px: 24000,
            cells: vec![CellSummary {
                at: CellRef::new(1, 0, 0),
                row_index: 0,
                col_index: 0,
                display: "45351".into(),
                is_formula: true,
                state: CellValueState::Calculated,
                rtl: false,
                merge: None,
            }],
            recalc: RecalcStatus::default(),
            can_undo: true,
            can_redo: false,
            cells_truncated: false,
            fingerprint: [8; 32],
            nav_epoch: 2,
            nav_seq: 7,
            selection: GridRange::spanning((4, 3), (1, 2)),
            has_merges: true,
            stale_here: true,
        })),
        Reply::Sheet(SheetReply::Hit(GridHit {
            hit: Some(CellRef::new(1, 1, 1)),
            row_index: 1,
            col_index: 1,
            merge: None,
            raw: "123".into(),
            display: "123".into(),
            is_formula: false,
            state: CellValueState::Stale,
            stale: Some(StaleReason::Function("MYSTERY".into())),
            in_frozen_row: false,
            in_frozen_col: false,
        })),
        Reply::Sheet(SheetReply::Cell(CellDetail {
            at: CellRef::new(1, 1, 1),
            row_index: 1,
            col_index: 1,
            raw: "123".into(),
            display: "123".into(),
            is_formula: false,
            state: CellValueState::Literal,
            stale: None,
            protected: false,
            merge: None,
        })),
        Reply::Sheet(SheetReply::Edge(GridEdge {
            sheet: SheetId(1),
            row_index: 49,
            col_index: 0,
            extend: true,
            nav_epoch: 2,
            nav_seq: 9,
        })),
    ];
    for reply in replies {
        let env = Envelope {
            v: PROTOCOL_VERSION,
            session: [5; 16],
            generation: 1,
            request: 1,
            rev: 1,
            view: 1,
            body: reply,
        };
        let encoded = env.encode().unwrap();
        let decoded = Envelope::<Reply>::decode(&encoded).unwrap();
        assert_eq!(decoded, env);
    }

    // Out-of-bounds zoom (below 0.25x) is rejected as BadFrame.
    let bad_vp = GridViewport { zoom_q: 1, ..vp };
    let bad_bytes = Envelope {
        v: PROTOCOL_VERSION,
        session: [5; 16],
        generation: 1,
        request: 1,
        rev: 0,
        view: 1,
        body: Request::Sheet(SheetRequest::SyncViewport(bad_vp)),
    }
    .encode()
    .unwrap();
    assert_eq!(
        Envelope::<Request>::decode(&bad_bytes),
        Err(WebErrorCode::BadFrame)
    );
}

/// Every reason for an old result comes through, and a name that is too long does not.
#[test]
fn the_reasons_for_old_results_round_trip() {
    use maktab_protocol::web::sheet::{
        CellDetail, CellRef, CellValueState, SheetReply, StaleReason, MAX_STALE_NAME_BYTES,
    };

    let detail = |stale| {
        envelope(Reply::Sheet(SheetReply::Cell(CellDetail {
            at: CellRef::new(1, 1, 1),
            row_index: 1,
            col_index: 1,
            raw: "=1".into(),
            display: "1".into(),
            is_formula: true,
            state: CellValueState::Stale,
            stale,
            protected: false,
            merge: None,
        })))
    };
    let name = "ا".repeat(MAX_STALE_NAME_BYTES / 2);
    for reason in [
        StaleReason::Function(name.clone()),
        StaleReason::Name(name.clone()),
        StaleReason::OtherFile,
        StaleReason::TooLarge,
        StaleReason::Formula,
        StaleReason::Reads(CellRef::new(2, 1_048_575, 16_383)),
    ] {
        let reply = detail(Some(reason));
        let read = Envelope::<Reply>::decode(&reply.encode().unwrap());
        assert_eq!(read, Ok(reply));
    }
    let long = detail(Some(StaleReason::Name(name + "x")));
    assert!(Envelope::<Reply>::decode(&long.encode().unwrap()).is_err());
    // A reason that is not known: the tag is before the two last flags.
    let mut bytes = detail(Some(StaleReason::Formula)).encode().unwrap();
    let tag = bytes.len() - 3;
    assert_eq!(bytes[tag], 5);
    bytes[tag] = 7;
    assert_eq!(
        Envelope::<Reply>::decode(&bytes),
        Err(WebErrorCode::BadFrame)
    );
}

/// A caret in the longest paragraph there is fits in a message, and in a longer one it does
/// not come through.
#[test]
fn a_caret_comes_with_a_long_paragraph() {
    for (length, fits) in [
        (MAX_CARET_TEXT_BYTES, true),
        (MAX_CARET_TEXT_BYTES + 1, false),
    ] {
        let mut view = caret_view();
        view.caret.text = "x".repeat(length);
        view.caret.runs = Vec::new();
        let reply = envelope(Reply::View(Box::new(view)));
        let read = Envelope::<Reply>::decode(&reply.encode().unwrap());
        assert_eq!(read.is_ok_and(|read| read == reply), fits);
    }
}

#[test]
fn open_format_wire_tags_round_trip_without_moving_drawio() {
    for (tag, kind) in [
        (12, LocalFormat::Markdown),
        (13, LocalFormat::Tsv),
        (14, LocalFormat::Odg),
        (15, LocalFormat::Fodg),
        (16, LocalFormat::Xfdf),
        (17, LocalFormat::Vsdx),
        (40, LocalFormat::Drawio),
    ] {
        let request = envelope(Request::Export(kind));
        let bytes = request.encode().unwrap();
        assert_eq!(bytes[ENVELOPE_LEN + 1], tag);
        assert_eq!(Envelope::<Request>::decode(&bytes).unwrap(), request);
    }
}

/// How paragraphs are set comes behind a view as it always was. Only a bit of the marks says
/// so, and every view from before reads as one that does not say.
#[test]
fn a_view_says_how_paragraphs_are_set_without_moving_what_was_there() {
    let plain = envelope(Reply::View(Box::new(caret_view())));
    let with = envelope(Reply::View(Box::new(caret_view_with_look())));
    let (plain, with) = (plain.encode().unwrap(), with.encode().unwrap());
    let (body, look) = with.split_at(plain.len());
    assert_eq!(look, [0b11, 0b1000, 0, 0b1000], "{look:?}");
    // The count of the rectangles and one of them are behind the marks.
    let marks_at = plain.len() - 4 - 16 - 1;
    assert_eq!(plain[marks_at], marks::ITALIC);
    assert_eq!(body[marks_at], marks::ITALIC | 0x80);
    assert_eq!(body[..marks_at], plain[..marks_at]);
    assert_eq!(body[marks_at + 1..], plain[marks_at + 1..]);

    // A bit nobody knows, and one that all paragraphs have and none does.
    for broken in [[0, 0b1_0000, 0, 0], [0b1, 0, 0b10, 0]] {
        let mut bytes = with.clone();
        bytes[plain.len()..].copy_from_slice(&broken);
        assert_eq!(
            Envelope::<Reply>::decode(&bytes).err(),
            Some(WebErrorCode::BadFrame)
        );
    }
    // Each way to set a paragraph has a bit of its own, but for being in no list.
    let mut seen = 0;
    for format in ParagraphFormat::ALL {
        assert_eq!(seen & format.bit(), 0);
        seen |= format.bit();
        let look = ParagraphLook {
            any: format.bit(),
            all: 0,
        };
        let known = (format == ParagraphFormat::NoList).then_some(false);
        assert_eq!(look.has(format), known, "{format:?}");
    }
    assert_eq!(seen, 0x0FFF);
}
