//! What the side panels send to an engine worker and get back: every edit, question and
//! answer comes back as it was sent, and one over its limits never reaches an engine.

use maktab_protocol::web::frame::{
    Attachment, Command, CommandFamily, Envelope, Op, Reply, Request, ENVELOPE_LEN,
    PROTOCOL_VERSION,
};
use maktab_protocol::web::pdf::{PageSlotId, PdfOpKind, SlotRect};
use maktab_protocol::web::scene::is_valid_scene_action;
use maktab_protocol::web::sheet::{CellRef, CivilDate, ColId, RowId, SheetId};
use maktab_protocol::web::studio::{
    clipped, Arrange, DesignKind, DesignShape, DesignView, DesignsView, FieldFault, FieldKind,
    FieldView, FormView, GridArea, LaneView, LayerView, LayersView, PivotField, PivotFilter,
    PivotLayout, PivotView, PoolView, StudioAsk, StudioEdit, StudioView, Summary,
    MAX_FIELD_TEXT_BYTES, MAX_IMPORT_CHUNK_BYTES, MAX_LAYER_NAME_BYTES, MAX_MERGE_LETTERS,
    MAX_NEW_LANES, MAX_PIVOT_FIELDS, MAX_RECIPIENT_BYTES, MAX_REDACT_AREAS, MAX_STUDIO_NAME_BYTES,
    MAX_STUDIO_PX, MIN_LANE_PX,
};
use maktab_protocol::web::{WebEngine, WebErrorCode};

const SHEET: SheetId = SheetId(7);

fn envelope<T>(body: T) -> Envelope<T> {
    Envelope {
        v: PROTOCOL_VERSION,
        session: [0x41; 16],
        generation: 2,
        request: 3,
        rev: 4,
        view: 5,
        body,
    }
}

fn op(edit: StudioEdit) -> Request {
    Request::Apply(Op {
        id: [9; 16],
        command: Command::Studio(edit),
    })
}

/// What a worker makes of an edit that a page wrote.
fn received(edit: StudioEdit) -> Result<StudioEdit, WebErrorCode> {
    let bytes = envelope(op(edit)).encode()?;
    match Envelope::<Request>::decode(&bytes)?.body {
        Request::Apply(Op {
            command: Command::Studio(edit),
            ..
        }) => Ok(edit),
        other => panic!("another request: {other:?}"),
    }
}

fn asked(ask: StudioAsk) -> Result<StudioAsk, WebErrorCode> {
    let bytes = envelope(Request::Studio(ask)).encode()?;
    match Envelope::<Request>::decode(&bytes)?.body {
        Request::Studio(ask) => Ok(ask),
        other => panic!("another request: {other:?}"),
    }
}

fn cell(row: u32, col: u32) -> CellRef {
    CellRef {
        sheet: SHEET,
        row: RowId(row),
        col: ColId(col),
    }
}

fn area() -> GridArea {
    GridArea {
        sheet: SHEET,
        start_row: 0,
        start_col: 1,
        end_row: 40,
        end_col: 5,
    }
}

fn day() -> CivilDate {
    CivilDate {
        year: 2026,
        month: 12,
        day: 31,
    }
}

fn layout() -> PivotLayout {
    PivotLayout {
        rows: vec![0, 3],
        columns: vec![1],
        filters: vec![
            PivotFilter {
                field: 2,
                keep: vec!["الرياض".into(), "50% | off".into()],
            },
            PivotFilter {
                field: 4,
                keep: Vec::new(),
            },
        ],
        values: vec![(4, Summary::Average), (4, Summary::Count)],
    }
}

fn shape() -> DesignShape {
    DesignShape {
        id: 0,
        kind: DesignKind::Rounded,
        name: "شعار".into(),
        bounds: [-12, 8, 300, 40],
        color: Some([0x0D, 0x73, 0x77]),
        points: 24,
        rtl: true,
    }
}

fn page(tag: u8) -> PageSlotId {
    PageSlotId([tag; 16])
}

fn spot() -> SlotRect {
    SlotRect::from_unit_f64(0.1, 0.2, 0.5, 0.25)
}

fn every_edit() -> Vec<StudioEdit> {
    vec![
        StudioEdit::PivotCreate {
            source: area(),
            at: cell(0, 7),
            layout: layout(),
            rtl: true,
            date: day(),
        },
        StudioEdit::PivotChange {
            at: cell(2, 8),
            layout: layout(),
            rtl: false,
            date: day(),
        },
        StudioEdit::PivotRefresh {
            at: cell(2, 8),
            rtl: false,
            date: day(),
        },
        StudioEdit::LayoutApply {
            slides: vec![1, u64::MAX],
            layout: 3,
            rtl: true,
        },
        StudioEdit::DesignBackground {
            design: 1,
            color: [1, 2, 3],
        },
        StudioEdit::DesignColors { theme: 2 },
        StudioEdit::DesignPut {
            design: 0,
            shape: shape(),
        },
        StudioEdit::DesignRemove {
            design: 0,
            shape: 77,
        },
        StudioEdit::LayerAdd {
            page: 0,
            name: "شبكة".into(),
        },
        StudioEdit::LayerChange {
            page: 0,
            layer: 1,
            name: "Wires".into(),
            hidden: true,
            locked: false,
        },
        StudioEdit::LayerActive { page: 1, layer: 0 },
        StudioEdit::PoolInsert {
            page: 0,
            x: -40,
            y: 90,
            title: "Order".into(),
            lanes: vec!["البائع".into(), "Buyer".into()],
            down: true,
            rtl: true,
        },
        StudioEdit::LaneAdd {
            page: 0,
            part: 12,
            name: String::new(),
        },
        StudioEdit::LaneSize {
            page: 0,
            lane: 13,
            size: MIN_LANE_PX,
        },
        StudioEdit::Arrange {
            page: 0,
            by: Arrange::MindMap,
        },
        StudioEdit::FieldText {
            field: 0,
            text: "سارة\nAhmed".into(),
        },
        StudioEdit::FieldMark {
            field: 1,
            button: Some(2),
        },
        StudioEdit::FieldMark {
            field: 1,
            button: None,
        },
        StudioEdit::FieldItems {
            field: 2,
            items: vec![0, 4],
        },
        StudioEdit::FormClear,
        StudioEdit::PagesCrop {
            pages: vec![page(1), page(2)],
            edges: [10, 0, 250, 500],
        },
        StudioEdit::PagesAppend {
            first: true,
            last: false,
            bytes: b"%PDF-1.7".to_vec(),
        },
        StudioEdit::Redact {
            stamp: u64::MAX - 1,
            areas: vec![(page(3), spot()), (page(1), spot()), (page(3), spot())],
        },
    ]
}

fn every_ask() -> Vec<StudioAsk> {
    vec![
        StudioAsk::Merge,
        StudioAsk::Recipients { tabs: true, len: 9 },
        StudioAsk::Recipient {
            index: 3,
            arabic: true,
        },
        StudioAsk::Letters {
            first: 0,
            count: MAX_MERGE_LETTERS,
            arabic: false,
        },
        StudioAsk::Pivot(area()),
        StudioAsk::Designs,
        StudioAsk::Layers { page: 2 },
        StudioAsk::Form,
        StudioAsk::Check {
            field: 5,
            draft: 70_000,
            text: "31/12/2026".into(),
        },
    ]
}

fn field(kind: FieldKind) -> FieldView {
    FieldView {
        kind,
        label: "الاسم الكامل".into(),
        text: "سارة".into(),
        on: Some(1),
        items: vec![0, 2],
        options: vec!["one".into(), String::new()],
        required: true,
        read_only: false,
        multiline: true,
        multiple: false,
        page: Some(4),
    }
}

fn every_view() -> Vec<StudioView> {
    let mut views = vec![
        StudioView::Merge {
            columns: vec!["Name".into(), "المدينة".into()],
            rows: 120,
            used: vec!["Name".into()],
        },
        StudioView::Recipient {
            index: 7,
            values: vec!["سارة".into(), String::new()],
        },
        StudioView::Pivot(PivotView {
            source: area(),
            fields: vec![
                PivotField {
                    name: "Region".into(),
                    values: vec!["East".into(), String::new()],
                    whole: true,
                },
                PivotField {
                    name: "Order".into(),
                    values: vec!["100%20".into()],
                    whole: false,
                },
            ],
            layout: Some(layout()),
            ready: true,
            at: cell(0, 9),
        }),
        StudioView::Designs(DesignsView {
            layouts: vec!["Title".into()],
            designs: vec![DesignView {
                name: "Office".into(),
                master: true,
                background: Some([255, 255, 255]),
                shapes: vec![shape()],
            }],
            accent: [13, 115, 119],
            size: [1280, 720],
            more: true,
        }),
        StudioView::Layers(LayersView {
            page: 1,
            active: 1,
            layers: vec![LayerView {
                name: String::new(),
                hidden: false,
                locked: true,
                items: 12,
            }],
            pools: vec![PoolView {
                id: 4,
                name: "Order".into(),
                down: true,
                lanes: vec![LaneView {
                    id: 5,
                    name: "Buyer".into(),
                    size: 160,
                }],
            }],
            more: true,
        }),
        StudioView::Form(FormView {
            fields: FieldKind::ALL.iter().map(|kind| field(*kind)).collect(),
            missing: 2,
            more: true,
            adobe_only: true,
            stamp: u64::MAX - 1,
        }),
        StudioView::Checked {
            field: 3,
            draft: 70_000,
            fault: None,
        },
    ];
    views.extend(FieldFault::ALL.iter().map(|fault| StudioView::Checked {
        field: 3,
        draft: 1,
        fault: Some(*fault),
    }));
    views
}

#[test]
fn every_edit_and_question_comes_back_as_it_was_sent() {
    for edit in every_edit() {
        assert!(edit.is_within_limits(), "{edit:?}");
        assert_eq!(received(edit.clone()), Ok(edit));
    }
    for ask in every_ask() {
        assert_eq!(asked(ask.clone()), Ok(ask));
    }
}

#[test]
fn every_answer_comes_back_as_it_was_sent() {
    for view in every_view() {
        let sent = envelope(Reply::Studio(view));
        let bytes = sent.encode().expect("an answer");
        assert_eq!(Envelope::<Reply>::decode(&bytes), Ok(sent));
    }
}

/// The page reads on after a fault, so it must still end with an error and never with a view
/// that is partly made up.
#[test]
fn an_answer_that_is_cut_short_or_goes_on_is_refused() {
    for view in every_view() {
        let bytes = envelope(Reply::Studio(view)).encode().expect("an answer");
        for end in 0..bytes.len() {
            assert!(Envelope::<Reply>::decode(&bytes[..end]).is_err(), "{end}");
        }
        let mut longer = bytes;
        longer.push(0);
        assert!(Envelope::<Reply>::decode(&longer).is_err());
    }
}

#[test]
fn an_answer_with_an_unknown_part_is_refused() {
    let fault = |last: u8| {
        let checked = StudioView::Checked {
            field: 3,
            draft: 1,
            fault: Some(FieldFault::ALL[0]),
        };
        let mut bytes = envelope(Reply::Studio(checked)).encode().expect("bytes");
        *bytes.last_mut().expect("a last byte") = last;
        Envelope::<Reply>::decode(&bytes)
    };
    assert!(fault(1).is_ok());
    assert_eq!(fault(99), Err(WebErrorCode::BadFrame));
}

/// The largest redaction fits in one message, so it is never cut into several.
#[test]
fn the_most_areas_are_sent_in_one_edit() {
    let edit = StudioEdit::Redact {
        stamp: 1,
        areas: vec![(page(1), spot()); MAX_REDACT_AREAS],
    };
    assert_eq!(received(edit.clone()), Ok(edit));
}

/// Workers of an older release are never asked, but the numbers still must not move: a
/// log of edits outlives the page that wrote it.
#[test]
fn the_numbers_on_the_wire_stay() {
    let tail = |body: Request| envelope(body).encode().expect("a request")[ENVELOPE_LEN..].to_vec();
    assert_eq!(tail(Request::Studio(StudioAsk::Merge)), [41, 1]);
    assert_eq!(tail(Request::Studio(StudioAsk::Form)), [41, 8]);
    assert_eq!(
        tail(Request::Studio(StudioAsk::Layers { page: 2 })),
        [41, 7, 2, 0, 0, 0]
    );
    let clear = tail(op(StudioEdit::FormClear));
    assert!(clear.ends_with(&[41, 33]), "{clear:?}");
    let theme = tail(op(StudioEdit::DesignColors { theme: 2 }));
    assert!(theme.ends_with(&[41, 12, 2]), "{theme:?}");

    assert!(Summary::ALL.iter().map(|by| by.tag()).eq(1..=6));
    assert!(DesignKind::ALL.iter().map(|kind| kind.tag()).eq(1..=7));
    assert!(Arrange::ALL.iter().map(|by| by.tag()).eq(1..=9));
    assert!(FieldKind::ALL.iter().map(|kind| kind.tag()).eq(1..=5));
    assert!(FieldFault::ALL.iter().map(|fault| fault.tag()).eq(1..=6));
    assert_eq!(Arrange::from_tag(9), Some(Arrange::Compact));
    assert_eq!(Arrange::from_tag(0), None);
    assert_eq!(Summary::from_tag(7), None);
}

#[test]
fn a_frame_that_is_cut_short_or_goes_on_is_refused() {
    let edits = every_edit().into_iter().map(op);
    let asks = every_ask().into_iter().map(Request::Studio);
    for body in edits.chain(asks) {
        let bytes = envelope(body).encode().expect("a request");
        for end in 0..bytes.len() {
            assert!(Envelope::<Request>::decode(&bytes[..end]).is_err());
        }
        let mut longer = bytes;
        longer.push(0);
        assert!(Envelope::<Request>::decode(&longer).is_err());
    }
}

#[test]
fn an_edit_over_its_limits_is_refused_on_arrival() {
    let long = "x".repeat(MAX_STUDIO_NAME_BYTES + 1);
    let with = |change: fn(&mut PivotLayout)| {
        let mut layout = layout();
        change(&mut layout);
        StudioEdit::PivotChange {
            at: cell(0, 0),
            layout,
            rtl: false,
            date: day(),
        }
    };
    let put = |change: fn(&mut DesignShape)| {
        let mut shape = shape();
        change(&mut shape);
        StudioEdit::DesignPut { design: 0, shape }
    };
    let pool = |x: i32, lanes: Vec<String>| StudioEdit::PoolInsert {
        page: 0,
        x,
        y: 0,
        title: String::new(),
        lanes,
        down: true,
        rtl: false,
    };
    let crop = |pages: Vec<PageSlotId>, edges: [u16; 4]| StudioEdit::PagesCrop { pages, edges };
    let other_sheet = CellRef {
        sheet: SheetId(8),
        ..cell(0, 7)
    };
    let refused = [
        // Nothing to count, a field on both sides, and too many fields.
        with(|layout| layout.values.clear()),
        with(|layout| layout.columns = vec![0]),
        with(|layout| layout.rows = vec![9; MAX_PIVOT_FIELDS + 1]),
        StudioEdit::PivotCreate {
            source: area(),
            at: other_sheet,
            layout: layout(),
            rtl: false,
            date: day(),
        },
        StudioEdit::PivotRefresh {
            at: cell(0, 0),
            rtl: false,
            date: CivilDate {
                year: 2026,
                month: 2,
                day: 30,
            },
        },
        StudioEdit::LayoutApply {
            slides: Vec::new(),
            layout: 0,
            rtl: false,
        },
        put(|shape| shape.bounds[2] = 0),
        put(|shape| shape.bounds[0] = MAX_STUDIO_PX + 1),
        put(|shape| shape.bounds[1] = i32::MIN),
        put(|shape| shape.points = 0),
        put(|shape| shape.kind = DesignKind::Other),
        put(|shape| shape.name = "x".repeat(MAX_STUDIO_NAME_BYTES + 1)),
        StudioEdit::LayerAdd {
            page: 0,
            name: "  ".into(),
        },
        StudioEdit::LayerAdd {
            page: 0,
            name: "x".repeat(MAX_LAYER_NAME_BYTES + 1),
        },
        pool(0, Vec::new()),
        pool(0, vec![String::new(); MAX_NEW_LANES + 1]),
        pool(-MAX_STUDIO_PX - 1, vec![String::new()]),
        StudioEdit::LaneAdd {
            page: 0,
            part: 1,
            name: long,
        },
        StudioEdit::LaneSize {
            page: 0,
            lane: 1,
            size: MIN_LANE_PX - 1,
        },
        StudioEdit::FieldText {
            field: 0,
            text: "x".repeat(MAX_FIELD_TEXT_BYTES + 1),
        },
        crop(Vec::new(), [10; 4]),
        crop(vec![page(1)], [0; 4]),
        crop(vec![page(1)], [500, 0, 450, 0]),
        crop(vec![page(1)], [0, u16::MAX, 0, u16::MAX]),
        StudioEdit::PagesAppend {
            first: true,
            last: true,
            bytes: Vec::new(),
        },
        StudioEdit::PagesAppend {
            first: true,
            last: true,
            bytes: vec![0; MAX_IMPORT_CHUNK_BYTES + 1],
        },
        StudioEdit::Redact {
            stamp: 1,
            areas: Vec::new(),
        },
        StudioEdit::Redact {
            stamp: 1,
            areas: vec![(page(1), spot()); MAX_REDACT_AREAS + 1],
        },
    ];
    for edit in refused {
        let kind = edit.scene_action();
        assert!(!edit.is_within_limits(), "{kind}");
        assert!(received(edit).is_err(), "{kind}");
    }
}

#[test]
fn a_question_over_its_limits_is_refused_on_arrival() {
    let letters = |count| StudioAsk::Letters {
        first: 0,
        count,
        arabic: false,
    };
    let list = |len| StudioAsk::Recipients { tabs: false, len };
    for ask in [
        letters(0),
        letters(MAX_MERGE_LETTERS + 1),
        list(0),
        list(MAX_RECIPIENT_BYTES + 1),
        StudioAsk::Check {
            field: 0,
            draft: 1,
            text: "x".repeat(MAX_FIELD_TEXT_BYTES + 1),
        },
    ] {
        assert!(asked(ask).is_err());
    }
    let upside_down = GridArea {
        start_row: 5,
        end_row: 4,
        ..area()
    };
    assert_eq!(
        asked(StudioAsk::Pivot(upside_down)),
        Err(WebErrorCode::BadFrame)
    );
}

#[test]
fn each_edit_and_question_belongs_to_one_engine() {
    use WebEngine::{Jadawel, Nosos, Rosoom, Shara2e7, Wathaeq};
    let count = |engine| every_edit().iter().filter(|e| e.engine() == engine).count();
    assert_eq!(
        [Jadawel, Shara2e7, Rosoom, Wathaeq, Nosos].map(count),
        [3, 5, 7, 8, 0]
    );
    for edit in every_edit() {
        let family = match edit.engine() {
            Jadawel => CommandFamily::Sheet,
            Shara2e7 | Rosoom => CommandFamily::Scene,
            _ => CommandFamily::Pdf,
        };
        assert_eq!(Command::Studio(edit).family(), family);
    }
    let count = |engine| every_ask().iter().filter(|a| a.engine() == engine).count();
    assert_eq!(
        [Jadawel, Shara2e7, Rosoom, Wathaeq, Nosos].map(count),
        [1, 1, 1, 2, 4]
    );
}

#[test]
fn only_a_recipient_list_comes_with_bytes() {
    for ask in every_ask() {
        let expected = match ask {
            StudioAsk::Recipients { len, .. } => Attachment::Bytes(len),
            _ => Attachment::None,
        };
        assert_eq!(Request::Studio(ask).expected_attachment(), expected);
    }
    assert_eq!(Request::Studio(StudioAsk::Form).name(), "studio");
}

/// The names that go to the log are on its lists. None of them comes from a document.
#[test]
fn the_log_has_a_name_for_every_edit() {
    for edit in every_edit() {
        match edit.engine() {
            WebEngine::Shara2e7 | WebEngine::Rosoom => {
                assert!(is_valid_scene_action(edit.scene_action()), "{edit:?}");
            }
            WebEngine::Wathaeq => {
                let name = edit.pdf_kind().as_str();
                assert!(["fill", "crop", "merge", "redact"].contains(&name));
            }
            _ => {}
        }
    }
    assert_eq!(PdfOpKind::Redact.as_str(), "redact");
}

#[test]
fn a_field_is_empty_until_something_is_entered() {
    let mut field = field(FieldKind::Text);
    assert!(!field.is_empty());
    (field.on, field.items) = (None, Vec::new());
    assert!(!field.is_empty());
    field.text = " \n".into();
    assert!(field.is_empty());
    field.on = Some(0);
    assert!(!field.is_empty());
}

#[test]
fn a_long_text_is_cut_between_letters() {
    assert_eq!(clipped("سارة", 5), "سا");
    assert_eq!(clipped("سارة", 8), "سارة");
    assert_eq!(clipped("é", 1), "");
    assert_eq!(clipped("", 0), "");
}
