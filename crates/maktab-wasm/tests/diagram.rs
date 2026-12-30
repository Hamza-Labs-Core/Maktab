//! Rosoom worker integration tests (`--features rosoom`, S01-06).

#[path = "support/lines.rs"]
mod lines;
#[path = "support/shell.rs"]
mod shell;
mod support;

use maktab_protocol::web::frame::{
    release_tag, Command, Envelope, Op, Reply, Request, Viewport, Window, PROTOCOL_VERSION,
    WEB_RELEASE,
};
use maktab_protocol::web::line::LineRoute;
use maktab_protocol::web::look::{DiagramLook, Letters, LookChange};
use maktab_protocol::web::scene::{
    text_sum, DiagramNodeKind, DiagramSummary, PortRef, Redraw, Redrawn, SceneAngle, SceneDelta,
    SceneOp, ScenePoint, ScenePort, SceneRect, SceneReply, SceneRequest, SceneTarget, SceneTrial,
    TextPlace, TextSide, TextStand, TextStyle, TypeJoin, TypedText,
};
use maktab_protocol::web::{LocalFormat, WebEngine, WebErrorCode};
use maktab_wasm::dispatch::{Dispatcher, Inbound, Payload};
use maktab_wasm::rosoom::RosoomSession;
use maktab_wasm::rosoom_sharp::canvases;
use maktab_web::recovery::DocSource;
use maktab_web::rosoom::RosoomEditorState;
use maktab_web::scene::{DragInput, TextDraft};
use maktab_web::supervisor::{HostAction, WorkerSupervisor};
use rosoom_core::edit::{MAX_CELLS_PER_PAGE, MAX_LABEL_BYTES, MAX_SESSION_TEXT_BYTES};
use rosoom_core::refusal::Refusal;
use shell::{typed_text_outlives_its_worker, Editor, Shell};
use support::drawn_base_pack;

struct RosoomHarness {
    dispatcher: Dispatcher<RosoomSession>,
    session: [u8; 16],
    request: u32,
}

impl RosoomHarness {
    fn ready() -> Self {
        let mut h = Self {
            dispatcher: Dispatcher::new(
                WebEngine::Rosoom,
                release_tag(WEB_RELEASE),
                RosoomSession::default(),
            ),
            session: *b"ROSOOM-TEST-0016",
            request: 0,
        };
        assert!(matches!(
            h.send(
                Request::Hello {
                    engine: WebEngine::Rosoom,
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
        self.send_at(self.dispatcher.rev(), body, attachment)
    }

    /// What the page sends when it knows the document as it was at `rev`.
    fn send_at(&mut self, rev: u32, body: Request, attachment: Option<&[u8]>) -> (Reply, Payload) {
        self.request += 1;
        let header = Envelope {
            v: PROTOCOL_VERSION,
            session: self.session,
            generation: 1,
            request: self.request,
            rev,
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

    fn inspect(&mut self) -> DiagramSummary {
        match self.send(Request::Scene(SceneRequest::Inspect), None).0 {
            Reply::Scene(SceneReply::Diagram(sum)) => sum,
            other => panic!("expected DiagramSummary, got {other:?}"),
        }
    }
}

#[test]
fn diagram_create_edit_connect_rotate_label_undo_save_and_reopen() {
    let mut h = RosoomHarness::ready();
    assert!(matches!(
        h.send(Request::New { rtl: true }, None).0,
        Reply::Opened(_)
    ));

    let r1 = h.apply(
        1,
        SceneOp::AddNode {
            page: 0,
            kind: DiagramNodeKind::RoundedRect,
            bounds: SceneRect::new(100.0, 100.0, 160.0, 80.0).unwrap(),
            label: "البداية".into(),
            rtl: Some(true),
        },
    );
    assert!(matches!(r1, Reply::Applied { .. }));

    let r2 = h.apply(
        2,
        SceneOp::AddNode {
            page: 0,
            kind: DiagramNodeKind::Diamond,
            bounds: SceneRect::new(400.0, 120.0, 140.0, 80.0).unwrap(),
            label: "قرار".into(),
            rtl: Some(true),
        },
    );
    assert!(matches!(r2, Reply::Applied { .. }));

    let sum = h.inspect();
    assert_eq!(sum.pages.len(), 1);
    assert_eq!(sum.pages[0].nodes.len(), 2);
    let n1 = sum.pages[0].nodes[0].id;
    let n2 = sum.pages[0].nodes[1].id;

    // Connect East of n1 to West of n2.
    assert!(matches!(
        h.apply(
            3,
            SceneOp::Connect {
                from: PortRef {
                    page: 0,
                    node: n1,
                    port: ScenePort::East,
                },
                to: PortRef {
                    page: 0,
                    node: n2,
                    port: ScenePort::West,
                },
                route: LineRoute::RightAngled,
                label: "تدفق".into(),
            }
        ),
        Reply::Applied { .. }
    ));

    let sum_conn = h.inspect();
    assert_eq!(sum_conn.pages[0].edges.len(), 1);
    let edge_id = sum_conn.pages[0].edges[0].id;
    let pts_before = &sum_conn.pages[0].edges[0].points;
    assert!(pts_before.len() >= 2);
    assert!((pts_before.first().unwrap().x() - 260.0).abs() < 0.2);

    // Move n2 and confirm connector tracks live anchor.
    assert!(matches!(
        h.apply(
            4,
            SceneOp::Move {
                target: SceneTarget::Node { page: 0, node: n2 },
                delta: SceneDelta::new(40.0, 20.0).unwrap(),
            }
        ),
        Reply::Applied { .. }
    ));
    let sum_moved = h.inspect();
    let last_pt = sum_moved.pages[0].edges[0].points.last().unwrap();
    assert!((last_pt.x() - 440.0).abs() < 0.2);

    // Resize & rotate n1, then hit-test rotated node.
    assert!(matches!(
        h.apply(
            5,
            SceneOp::Resize {
                target: SceneTarget::Node { page: 0, node: n1 },
                bounds: SceneRect::new(100.0, 100.0, 180.0, 90.0).unwrap(),
            }
        ),
        Reply::Applied { .. }
    ));
    assert!(matches!(
        h.apply(
            6,
            SceneOp::Rotate {
                target: SceneTarget::Node { page: 0, node: n1 },
                angle: SceneAngle::new(90.0).unwrap(),
            }
        ),
        Reply::Applied { .. }
    ));
    let hit = h
        .send(
            Request::Scene(SceneRequest::HitTest {
                page_or_slide: 0,
                point: ScenePoint::new(190.0, 145.0).unwrap(),
            }),
            None,
        )
        .0;
    assert_eq!(
        hit,
        Reply::Scene(SceneReply::Hit(Some(SceneTarget::Node {
            page: 0,
            node: n1
        })))
    );

    // Compose Arabic + Latin + arrow + Arabic-Indic digit on node label, verify 1-step undo.
    let mixed = "مُدْخَل A → ٢";
    assert!(matches!(
        h.apply(
            7,
            SceneOp::Label {
                target: SceneTarget::Node { page: 0, node: n1 },
                text: mixed.into(),
                rtl: Some(true),
            }
        ),
        Reply::Applied { .. }
    ));
    assert_eq!(h.inspect().pages[0].nodes[0].label, mixed);
    assert!(matches!(h.apply(8, SceneOp::Undo), Reply::Applied { .. }));
    assert_eq!(h.inspect().pages[0].nodes[0].label, "البداية");
    assert!(matches!(h.apply(9, SceneOp::Redo), Reply::Applied { .. }));
    assert_eq!(h.inspect().pages[0].nodes[0].label, mixed);

    // Label the connector edge too.
    assert!(matches!(
        h.apply(
            10,
            SceneOp::Label {
                target: SceneTarget::Edge {
                    page: 0,
                    edge: edge_id,
                },
                text: "مسار ١".into(),
                rtl: Some(true),
            }
        ),
        Reply::Applied { .. }
    ));

    // Render page viewport and verify non-empty straight RGBA8 frame.
    let (frame_reply, frame_payload) = h.send(
        Request::Paint(Viewport {
            x: 0,
            y: 0,
            w: 400,
            h: 300,
            scale: Viewport::UNIT_SCALE,
            font_epoch: 1,
        }),
        None,
    );
    assert!(matches!(frame_reply, Reply::Frame(meta) if meta.w == 400 && meta.h == 300));
    assert!(matches!(frame_payload, Payload::Bytes(ref b) if b.len() == 400 * 300 * 4));

    // Export .drawio and single-page .svg, then reopen .drawio in a fresh worker.
    let (exp_reply, exp_payload) = h.send(Request::Export(LocalFormat::Drawio), None);
    assert!(matches!(exp_reply, Reply::Bytes { len } if len > 0));
    let Payload::Bytes(drawio_bytes) = exp_payload else {
        panic!("expected drawio bytes");
    };
    let (svg_reply, svg_payload) = h.send(Request::Export(LocalFormat::Svg), None);
    assert!(matches!(svg_reply, Reply::Bytes { len } if len > 0));
    let Payload::Bytes(svg_bytes) = svg_payload else {
        panic!("expected svg bytes");
    };
    let svg_str = std::str::from_utf8(&svg_bytes).unwrap();
    assert!(svg_str.contains("<svg") && !svg_str.contains("<script"));

    let mut h2 = RosoomHarness::ready();
    assert!(matches!(
        h2.send(
            Request::Open {
                format: LocalFormat::Drawio,
                len: drawio_bytes.len() as u32,
            },
            Some(&drawio_bytes),
        )
        .0,
        Reply::Opened(_)
    ));
    let reopened = h2.inspect();
    assert_eq!(reopened.pages[0].nodes.len(), 2);
    assert_eq!(reopened.pages[0].edges.len(), 1);
    assert!(reopened.pages[0]
        .nodes
        .iter()
        .any(|n| n.label == mixed && n.rtl == Some(true)));

    // Unchanged export preserves exact original bytes.
    let (_, unchanged_payload) = h2.send(Request::Export(LocalFormat::Drawio), None);
    let Payload::Bytes(unchanged) = unchanged_payload else {
        panic!("expected unchanged bytes");
    };
    assert_eq!(unchanged, drawio_bytes);

    // Deleted target fails with Conflict rather than silently retargeting another node.
    let del_id = reopened.pages[0].nodes[0].id;
    assert!(matches!(
        h2.apply(
            1,
            SceneOp::DeleteTarget {
                target: SceneTarget::Node {
                    page: 0,
                    node: del_id,
                }
            }
        ),
        Reply::Applied { .. }
    ));
    let stale_move = h2.apply(
        2,
        SceneOp::Move {
            target: SceneTarget::Node {
                page: 0,
                node: del_id,
            },
            delta: SceneDelta::new(5.0, 5.0).unwrap(),
        },
    );
    assert!(matches!(
        stale_move,
        Reply::Failed {
            code: WebErrorCode::Conflict,
            ..
        }
    ));
}

#[test]
fn svg_security_and_malformed_xml_fail_closed_without_network() {
    // 1. Standalone SVG with remote external image becomes inert read-only placeholder; edits refused.
    let remote_svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="200" height="120">
        <rect x="10" y="10" width="80" height="40" fill="#2563eb"/>
        <image href="https://evil.example/track.png" x="100" y="10" width="40" height="40"/>
    </svg>"##;
    let mut h = RosoomHarness::ready();
    assert!(matches!(
        h.send(
            Request::Open {
                format: LocalFormat::Svg,
                len: remote_svg.len() as u32,
            },
            Some(remote_svg),
        )
        .0,
        Reply::Opened(meta) if !meta.editable
    ));
    let sum = h.inspect();
    assert!(!sum.editable);
    assert!(sum.partial, "remote SVG resource must be flagged visibly");
    let refused = h.apply(
        1,
        SceneOp::AddNode {
            page: 0,
            kind: DiagramNodeKind::Rectangle,
            bounds: SceneRect::new(10.0, 10.0, 50.0, 50.0).unwrap(),
            label: "nope".into(),
            rtl: None,
        },
    );
    assert!(matches!(
        refused,
        Reply::Failed {
            code: WebErrorCode::Permission,
            ..
        }
    ));

    // 2. SVG with <script> is rejected outright.
    let script_svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100"><script>alert(1)</script></svg>"#;
    let mut h_script = RosoomHarness::ready();
    assert!(matches!(
        h_script
            .send(
                Request::Open {
                    format: LocalFormat::Svg,
                    len: script_svg.len() as u32,
                },
                Some(script_svg),
            )
            .0,
        Reply::Failed {
            code: WebErrorCode::Unsupported,
            ..
        }
    ));

    // 3. Malformed XML fails closed.
    let malformed = b"<mxfile><diagram><unclosed";
    let mut h_bad = RosoomHarness::ready();
    assert!(matches!(
        h_bad
            .send(
                Request::Open {
                    format: LocalFormat::Drawio,
                    len: malformed.len() as u32,
                },
                Some(malformed),
            )
            .0,
        Reply::Failed { .. }
    ));

    // 4. Semantic describe works cleanly on read-only SVG.
    assert!(matches!(
        h.send(Request::Describe(Window { start: 0, len: 16 }), None)
            .0,
        Reply::Semantics(_)
    ));
}

#[test]
fn ports_drawio_fixture_opens_edits_and_exports_cleanly() {
    let bytes = std::fs::read(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/web/fixtures/ports.drawio"),
    )
    .expect("read ports.drawio fixture");
    let mut h = RosoomHarness::ready();
    assert!(matches!(
        h.send(
            Request::Open {
                format: LocalFormat::Drawio,
                len: bytes.len() as u32,
            },
            Some(&bytes),
        )
        .0,
        Reply::Opened(_)
    ));
    let sum = h.inspect();
    assert!(sum.editable);
    assert_eq!(sum.pages.len(), 1);
    assert_eq!(sum.pages[0].nodes.len(), 2);
    assert_eq!(sum.pages[0].edges.len(), 1);
}

#[test]
fn a_diagram_with_more_shapes_than_the_list_holds_says_so() {
    let open = |nodes: usize| {
        let cells: String = (0..nodes)
            .map(|i| {
                format!(
                    r#"<mxCell id="n{i}" value="{i}" style="rounded=0;html=1;" vertex="1" parent="1"><mxGeometry x="{}" y="{}" width="40" height="20" as="geometry"/></mxCell>"#,
                    (i % 30) * 50,
                    (i / 30) * 30
                )
            })
            .collect();
        let xml = format!(
            r#"<mxfile><diagram id="d" name="p"><mxGraphModel><root><mxCell id="0"/><mxCell id="1" parent="0"/>{cells}</root></mxGraphModel></diagram></mxfile>"#
        );
        let mut h = RosoomHarness::ready();
        let request = Request::Open {
            format: LocalFormat::Drawio,
            len: xml.len() as u32,
        };
        assert!(matches!(
            h.send(request, Some(xml.as_bytes())).0,
            Reply::Opened(_)
        ));
        h.inspect()
    };
    let all = open(512);
    assert_eq!(all.pages[0].nodes.len(), 512);
    assert!(!all.partial);
    let clipped = open(513);
    assert_eq!(clipped.pages[0].nodes.len(), 512);
    assert!(
        clipped.partial,
        "the shape left out of the list is reported"
    );
}

fn cell(i: usize, label: &str) -> String {
    format!(
        r#"<mxCell id="n{i}" value="{label}" style="rounded=0;html=1;" vertex="1" parent="1"><mxGeometry x="{}" y="{}" width="40" height="20" as="geometry"/></mxCell>"#,
        (i % 60) * 50,
        (i / 60) * 30
    )
}

fn edge(i: usize, from: usize, to: usize) -> String {
    format!(
        r#"<mxCell id="e{i}" edge="1" source="n{from}" target="n{to}" parent="1"><mxGeometry relative="1" as="geometry"/></mxCell>"#
    )
}

fn model(cells: &str) -> String {
    format!(
        r#"<mxGraphModel pageWidth="3200" pageHeight="2600"><root><mxCell id="0"/><mxCell id="1" parent="0"/>{cells}</root></mxGraphModel>"#
    )
}

fn open_bytes(h: &mut RosoomHarness, xml: &[u8]) -> Reply {
    let request = Request::Open {
        format: LocalFormat::Drawio,
        len: xml.len() as u32,
    };
    h.send(request, Some(xml)).0
}

/// A file that has to be editable, in a worker of its own.
fn open_to_edit(xml: &str) -> RosoomHarness {
    let mut h = RosoomHarness::ready();
    match open_bytes(&mut h, xml.as_bytes()) {
        Reply::Opened(meta) => assert!(meta.editable, "it is view only: {xml}"),
        other => panic!("it did not open: {other:?}: {xml}"),
    }
    h
}

fn render_page(h: &mut RosoomHarness, page: u32) -> Reply {
    h.send(
        Request::Scene(SceneRequest::RenderPage {
            page,
            x: 0,
            y: 0,
            w: 64,
            h: 64,
            scale: Viewport::UNIT_SCALE,
            font_epoch: 0,
            trial: None,
        }),
        None,
    )
    .0
}

#[test]
fn a_diagram_too_large_to_edit_opens_for_viewing_and_keeps_its_bytes() {
    // More label text than the editor holds, but a viewer can still draw it whole.
    let long = "x".repeat(MAX_LABEL_BYTES);
    let cells: String = (0..=MAX_SESSION_TEXT_BYTES / long.len())
        .map(|i| cell(i, &long))
        .collect();
    let xml = format!(
        r#"<mxfile><diagram name="Big">{}</diagram></mxfile>"#,
        model(&cells)
    );
    let mut h = RosoomHarness::ready();
    assert!(matches!(
        open_bytes(&mut h, xml.as_bytes()),
        Reply::Opened(_)
    ));
    let sum = h.inspect();
    assert!(!sum.editable);
    assert!(sum.too_large, "the reason it is read-only is given");
    assert!(!sum.partial, "everything is shown");
    assert_eq!(sum.pages.len(), 1);
    assert_eq!(sum.pages[0].name, "Big");
    assert!(matches!(render_page(&mut h, 0), Reply::Frame(_)));
    // Nothing can change it, and a saved copy is the file as it was.
    let add = SceneOp::AddNode {
        page: 0,
        kind: DiagramNodeKind::Rectangle,
        bounds: SceneRect::new(0.0, 0.0, 10.0, 10.0).unwrap(),
        label: String::new(),
        rtl: None,
    };
    assert!(matches!(
        h.apply(1, add),
        Reply::Failed {
            code: WebErrorCode::Permission,
            ..
        }
    ));
    match h.send(Request::Export(LocalFormat::Drawio), None) {
        (Reply::Bytes { .. }, Payload::Bytes(bytes)) => assert_eq!(bytes, xml.as_bytes()),
        other => panic!("expected the original bytes, got {other:?}"),
    }
}

#[test]
fn a_diagram_too_large_to_view_whole_shows_every_page_and_what_fits() {
    use base64::Engine as _;
    use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};

    // Page one is small and stored compressed, as diagrams.net saves it.
    let small: String = (0..10).map(|i| cell(i, "s")).collect();
    let packed = utf8_percent_encode(&model(&small), NON_ALPHANUMERIC).to_string();
    let raw = miniz_oxide::deflate::compress_to_vec(packed.as_bytes(), 6);
    let page_one = base64::engine::general_purpose::STANDARD.encode(raw);
    // Page two has more shapes than one page may hold, with connectors between them.
    let mut big: String = (0..=MAX_CELLS_PER_PAGE).map(|i| cell(i, "b")).collect();
    for i in 0..400 {
        big.push_str(&edge(i, i, i + 1));
    }
    big.push_str(&edge(9_999, 0, MAX_CELLS_PER_PAGE));
    let xml = format!(
        r#"<mxfile><diagram name="Small &amp; packed">{page_one}</diagram><diagram name="Huge">{}</diagram></mxfile>"#,
        model(&big)
    );
    let mut h = RosoomHarness::ready();
    assert!(matches!(
        open_bytes(&mut h, xml.as_bytes()),
        Reply::Opened(_)
    ));
    let sum = h.inspect();
    assert!(!sum.editable);
    assert!(sum.too_large);
    assert!(sum.partial, "the shapes left out are reported");
    let names: Vec<&str> = sum.pages.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["Small & packed", "Huge"]);
    assert!(matches!(render_page(&mut h, 0), Reply::Frame(_)));
    assert!(matches!(render_page(&mut h, 1), Reply::Frame(_)));
}

#[test]
fn a_diagram_with_no_readable_page_still_fails_cleanly() {
    let xml = format!(
        r#"<mxfile><diagram name="Broken">{}</diagram></mxfile>"#,
        "%%%not-a-page%%%".repeat(10)
    );
    let mut cells: String = (0..=MAX_CELLS_PER_PAGE).map(|i| cell(i, "b")).collect();
    cells.push_str("<mxCell");
    let mut h = RosoomHarness::ready();
    assert!(matches!(
        open_bytes(&mut h, xml.as_bytes()),
        Reply::Failed { .. }
    ));
    let bad = format!(
        r#"<mxfile><diagram name="Cut">{}</diagram></mxfile>"#,
        model(&cells)
    );
    assert!(matches!(
        open_bytes(&mut h, bad.as_bytes()),
        Reply::Failed { .. }
    ));
}

#[test]
fn readonly_diagram_over_page_cap_reports_partial_and_create_clears_too_large_flags() {
    use maktab_wasm::dispatch::EngineSession;

    // 65 pages exceeds MAX_DIAGRAM_PAGES (64), forcing read-only fallback with pages omitted.
    let pages: String = (0..65)
        .map(|i| format!(r#"<diagram name="P{i}">{}</diagram>"#, model(&cell(i, "x"))))
        .collect();
    let xml = format!(r#"<mxfile>{pages}</mxfile>"#);
    let mut session = RosoomSession::default();
    session.open(LocalFormat::Drawio, xml.as_bytes()).unwrap();
    let SceneReply::Diagram(sum) = session.scene_inspect().unwrap() else {
        panic!("expected DiagramSummary");
    };
    assert!(!sum.editable);
    assert!(sum.too_large);
    assert!(sum.partial, "pages past MAX_DIAGRAM_PAGES must set partial");
    assert_eq!(
        sum.pages.len(),
        maktab_protocol::web::scene::MAX_DIAGRAM_PAGES
    );

    // Creating a fresh blank diagram directly on the same session must clear too_large / left_out.
    session.create(false).unwrap();
    let SceneReply::Diagram(fresh) = session.scene_inspect().unwrap() else {
        panic!("expected DiagramSummary");
    };
    assert!(fresh.editable);
    assert!(!fresh.too_large);
    assert!(!fresh.partial);
}

#[test]
fn a_diagram_the_engine_cannot_edit_opens_for_viewing_and_says_why() {
    use maktab_wasm::dispatch::EngineSession;

    let shape = |id: &str, style: &str, x: &str| {
        format!(
            r#"<mxCell id="{id}" value="A" style="{style}" vertex="1" parent="1"><mxGeometry x="{x}" y="0" width="80" height="40" as="geometry"/></mxCell>"#
        )
    };
    let good = shape("good", "", "200");
    let layer = format!(
        r#"<mxCell id="l" value="{}" parent="0"/>"#,
        "name ".repeat(40)
    );
    let long = format!("myKey={};", "x".repeat(5_000));
    for (why, cells) in [
        (Refusal::LayerName, layer),
        (Refusal::LongStyle, shape("a", &long, "0")),
        (Refusal::SameId, shape("a", "", "0").repeat(2)),
        (Refusal::Unusual, shape("a", "fontSize=600;", "0")),
        (
            Refusal::Hidden,
            r#"<mxCell id="x" parent="1" visible="0"/>"#.to_owned(),
        ),
    ] {
        let xml = model(&(good.clone() + &cells));
        let mut h = RosoomHarness::ready();
        assert!(
            matches!(open_bytes(&mut h, xml.as_bytes()), Reply::Opened(meta) if !meta.editable),
            "{why:?}"
        );
        let sum = h.inspect();
        assert!(!sum.editable && !sum.too_large, "{why:?}");
        assert_eq!(
            sum.view_only,
            [why.reason(false), why.reason(true)],
            "{why:?}"
        );
        assert!(matches!(render_page(&mut h, 0), Reply::Frame(_)));
        match h.send(Request::Export(LocalFormat::Drawio), None) {
            (Reply::Bytes { .. }, Payload::Bytes(bytes)) => assert_eq!(bytes, xml.as_bytes()),
            other => panic!("expected the original bytes, got {other:?}"),
        }
        // The next diagram in the same session does not keep the reason.
        let mut session = RosoomSession::default();
        for (file, reason) in [
            (&xml, [why.reason(false), why.reason(true)]),
            (&model(&good), ["", ""]),
        ] {
            let meta = session
                .open(LocalFormat::Drawio, file.as_bytes())
                .unwrap_or_else(|code| panic!("{code:?}: {file}"));
            assert_eq!(meta.editable, reason[0].is_empty(), "{file}");
            let SceneReply::Diagram(sum) = session.scene_inspect().unwrap() else {
                panic!("expected DiagramSummary");
            };
            assert_eq!(sum.view_only, reason);
        }
    }
}

#[test]
fn a_group_takes_a_label_only_where_draw_io_shows_one() {
    let group = |id: &str, label: &str, style: &str, at: &str| {
        format!(
            r#"<mxCell id="{id}" value="{label}" style="group;{style}" vertex="1" parent="1"><mxGeometry {at} as="geometry"/></mxCell><mxCell id="in-{id}" value="In {id}" vertex="1" parent="{id}"><mxGeometry x="20" y="40" width="60" height="30" as="geometry"/></mxCell>"#
        )
    };
    let team = group(
        "team",
        "Team",
        "fontSize=14;",
        r#"x="100" y="100" width="200" height="120""#,
    );
    let plain = group(
        "plain",
        "",
        "",
        r#"x="400" y="100" width="200" height="120""#,
    );
    let bare = group("bare", "Bare", "transparentBounds=1;", "");
    let mut h = open_to_edit(&model(&(team + &plain)));
    let page = h.inspect().pages.remove(0);
    assert!(!page.hides_a_label, "every label is shown");
    let id = |mute: bool, label: &str| {
        let mut found = page
            .nodes
            .iter()
            .filter(|n| n.mute == mute && n.label == label);
        let node = found.next().expect("the group is listed").id;
        assert!(found.next().is_none());
        SceneTarget::Node { page: 0, node }
    };
    let (team_at, plain_at) = (id(false, "Team"), id(true, ""));

    // The group without a label has nothing to type in, and takes none.
    assert!(label_style(&mut h, Some(plain_at)).is_none());
    let before = h.inspect();
    let label = SceneOp::Label {
        target: plain_at,
        text: "new".into(),
        rtl: None,
    };
    let typed = SceneOp::Type(typed_in(plain_at, "", (0, 0), "new", TypeJoin::New));
    // Nor a colour for its text, also not together with one that has text.
    let color = SceneOp::FormatAll {
        targets: vec![team_at, plain_at],
        change: LookChange::Color([9; 3]),
    };
    for (i, op) in [label, typed, color].into_iter().enumerate() {
        assert!(matches!(
            h.apply(1 + i as u8, op),
            Reply::Failed {
                code: WebErrorCode::Unsupported,
                ..
            }
        ));
    }
    assert_eq!(h.inspect(), before, "a refused label changes nothing");

    // The one with a label is edited like a shape.
    assert!(label_style(&mut h, Some(team_at)).is_some());
    let typed = typed_in(team_at, "Team", (4, 4), " one", TypeJoin::New);
    state_after(h.apply(5, SceneOp::Type(typed)));
    match h.send(Request::Export(LocalFormat::Drawio), None) {
        (Reply::Bytes { .. }, Payload::Bytes(bytes)) => {
            let saved = String::from_utf8(bytes).unwrap();
            assert!(saved.contains("Team one"), "{saved}");
        }
        other => panic!("expected the edited bytes, got {other:?}"),
    }

    // The fitted group remains editable even when its child covers its label.
    // A group with room around that same child needs no warning.
    let padded = bare.replace(
        "transparentBounds=1;",
        "transparentBounds=1;groupPadding=50 0 0;",
    );
    let page = open_to_edit(&model(&padded)).inspect().pages.remove(0);
    assert!(!page.hides_a_label);
    assert!(page.nodes.iter().any(|n| n.label == "Bare" && !n.mute));

    let mut h = open_to_edit(&model(&bare));
    let page = h.inspect().pages.remove(0);
    assert!(page.hides_a_label);
    assert!(page.nodes.iter().any(|n| n.label == "Bare" && !n.mute));
    let inside = page.nodes.iter().find(|n| n.label == "In bare");
    let target = SceneTarget::Node {
        page: 0,
        node: inside.expect("the shape in the group").id,
    };
    let delta = SceneDelta::new(10.0, 0.0).unwrap();
    state_after(h.apply(6, SceneOp::Move { target, delta }));
    match h.send(Request::Export(LocalFormat::Drawio), None) {
        (Reply::Bytes { .. }, Payload::Bytes(bytes)) => {
            let saved = String::from_utf8(bytes).unwrap();
            assert!(saved.contains(r#"value="Bare""#), "{saved}");
        }
        other => panic!("expected the edited bytes, got {other:?}"),
    }
}

#[test]
fn typing_a_label_is_one_undo_step_and_the_page_is_drawn_without_it() {
    let mut h = RosoomHarness::ready();
    h.send(Request::New { rtl: false }, None);
    for (id, x) in [(1, 40.0), (2, 260.0)] {
        h.apply(
            id,
            SceneOp::AddNode {
                page: 0,
                kind: DiagramNodeKind::Rectangle,
                bounds: SceneRect::new(x, 60.0, 120.0, 60.0).unwrap(),
                label: "Start".into(),
                rtl: Some(false),
            },
        );
    }
    let nodes: Vec<u64> = h.inspect().pages[0].nodes.iter().map(|n| n.id).collect();
    let port = |node, port| PortRef {
        page: 0,
        node,
        port,
    };
    h.apply(
        3,
        SceneOp::Connect {
            from: port(nodes[0], ScenePort::East),
            to: port(nodes[1], ScenePort::West),
            route: LineRoute::Straight,
            label: String::new(),
        },
    );
    let node = SceneTarget::Node {
        page: 0,
        node: nodes[0],
    };
    let edge = SceneTarget::Edge {
        page: 0,
        edge: h.inspect().pages[0].edges[0].id,
    };
    let paint = |h: &mut RosoomHarness| {
        let view = Viewport {
            x: 0,
            y: 0,
            w: 400,
            h: 200,
            scale: Viewport::UNIT_SCALE,
            font_epoch: 1,
        };
        let (reply, payload) = h.send(Request::Paint(view), None);
        let Reply::Frame(meta) = reply else {
            panic!("expected a frame, got {reply:?}");
        };
        h.release(meta.lease);
        match payload {
            Payload::Bytes(bytes) => bytes,
            _ => panic!("expected pixels"),
        }
    };
    let edit = |h: &mut RosoomHarness, target| {
        let (reply, _) = h.send(Request::Scene(SceneRequest::EditText(target)), None);
        match reply {
            Reply::Scene(SceneReply::TextStyle(style)) => style,
            other => panic!("expected a style, got {other:?}"),
        }
    };
    let whole = paint(&mut h);

    // The same page with the label deleted: the label is in the picture.
    h.apply(
        4,
        SceneOp::Type(TypedText {
            place: TextPlace::On(node),
            base: text_sum("Start"),
            start: 0,
            end: 5,
            text: String::new(),
            rtl: None,
            join: TypeJoin::New,
            steps: 1,
        }),
    );
    assert_eq!(h.inspect().pages[0].nodes[0].label, "");
    let bare = paint(&mut h);
    assert!(bare != whole, "the page shows its labels");
    h.apply(5, SceneOp::Undo);
    assert!(paint(&mut h) == whole);

    // Only the text the caret is in is left out; the connector has none yet.
    for (target, picture) in [(node, &bare), (edge, &whole)] {
        let style = edit(&mut h, Some(target)).expect("a style");
        assert_eq!(style.target, target);
        assert!(style.stand == TextStand::Middle && style.size() > 0.0);
        assert!(paint(&mut h) == *picture, "{target:?}");
    }
    assert_eq!(edit(&mut h, None), None);
    assert!(paint(&mut h) == whole, "it is back");

    let typing = |target, now: &str, text: &str, join| {
        SceneOp::Type(TypedText {
            place: TextPlace::On(target),
            base: text_sum(now),
            start: now.len() as u32,
            end: now.len() as u32,
            text: text.into(),
            rtl: None,
            join,
            steps: 1,
        })
    };
    h.apply(6, typing(node, "Start", " he", TypeJoin::New));
    h.apply(7, typing(node, "Start he", "re", TypeJoin::Run));
    assert_eq!(h.inspect().pages[0].nodes[0].label, "Start here");
    assert!(matches!(
        h.apply(8, typing(node, "Start", "x", TypeJoin::Run)),
        Reply::Failed {
            code: WebErrorCode::Conflict,
            ..
        }
    ));
    let unnamed = paint(&mut h);
    h.apply(9, typing(edge, "", "yes", TypeJoin::New));
    assert_eq!(h.inspect().pages[0].edges[0].label, "yes");
    let named = paint(&mut h);
    assert!(named != unnamed, "the connector shows its label");
    edit(&mut h, Some(edge));
    assert!(paint(&mut h) == unnamed, "all of it is left out");
    edit(&mut h, None);
    assert!(paint(&mut h) == named, "it is back");
    h.apply(10, SceneOp::Undo);
    let page = &h.inspect().pages[0];
    assert_eq!(page.edges[0].label, "");
    assert_eq!(page.nodes[0].label, "Start here", "a step of its own");
    h.apply(11, SceneOp::Undo);
    assert_eq!(h.inspect().pages[0].nodes[0].label, "Start");
}

impl Editor for RosoomEditorState {
    fn news(&mut self, news: HostAction, sup: &mut WorkerSupervisor) -> Vec<HostAction> {
        match news {
            HostAction::SceneDiagram(summary) => self.on_summary(summary),
            HostAction::SceneLine { rev, view, is_last } => {
                self.on_line(rev, view, is_last);
                // The page asks on with the focus where it is now.
                return sup.scene_line(self.line_ask());
            }
            HostAction::EditUnchanged { rev } => self.edit_unchanged(rev),
            HostAction::SceneTextStyle(None) => self.label.close(),
            HostAction::SceneTextStyle(style) => self.label.style = style,
            HostAction::EditRejected(code) | HostAction::SceneInspectFailed(code) => {
                panic!("the diagram refused: {code:?}")
            }
            _ => {}
        }
        Vec::new()
    }

    fn restarted(&mut self, held: bool) {
        assert!(!held, "typed text goes on by itself");
        self.on_worker_restarted(held);
    }

    fn draft(&mut self) -> &mut TextDraft {
        &mut self.label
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
        self.selected_node()
            .map(|node| node.label.clone())
            .expect("a selected node")
    }
}

/// The diagram of the browser tests, with a node moved before its label is typed in.
#[test]
fn text_typed_in_a_diagram_outlives_its_worker() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/web/fixtures/ports.drawio");
    let bytes: std::rc::Rc<[u8]> = std::fs::read(path).expect("the fixture").into();
    typed_text_outlives_its_worker(|| {
        let source = DocSource::Bytes {
            format: LocalFormat::Drawio,
            bytes: bytes.clone(),
        };
        let mut shell = Shell::<RosoomSession, _>::open(
            WebEngine::Rosoom,
            RosoomEditorState::default(),
            source,
        );
        let page = shell.editor.active_page_summary().expect("the page");
        let target = SceneTarget::Node {
            page: page.index,
            node: page.nodes[0].id,
        };
        shell.edit(SceneOp::Move {
            target,
            delta: SceneDelta::new(10.0, 0.0).unwrap(),
        });
        shell.editor.select(Some(target));
        shell.enter_text();
        shell
    });
}

/// A text the document refused stays open while its shape is moved. Its field follows.
#[test]
fn an_open_text_is_told_where_its_moved_shape_is() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/web/fixtures/ports.drawio");
    let source = DocSource::Bytes {
        format: LocalFormat::Drawio,
        bytes: std::fs::read(path).expect("the fixture").into(),
    };
    let mut shell =
        Shell::<RosoomSession, _>::open(WebEngine::Rosoom, RosoomEditorState::default(), source);
    let page = shell.editor.active_page_summary().expect("the page");
    let target = SceneTarget::Node {
        page: page.index,
        node: page.nodes[0].id,
    };
    shell.editor.select(Some(target));
    shell.enter_text();
    let place = |shell: &Shell<RosoomSession, RosoomEditorState>| {
        let style = shell.editor.label.style.expect("the style of the text");
        (style.bounds.x(), style.bounds.y())
    };
    let (x, y) = place(&shell);
    shell.edit(SceneOp::Move {
        target,
        delta: SceneDelta::new(40.0, 30.0).unwrap(),
    });
    assert_eq!(place(&shell), (x + 40.0, y + 30.0));
}

fn ports() -> Vec<u8> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/web/fixtures/ports.drawio");
    std::fs::read(path).expect("the fixture")
}

/// The looks of the first page, shapes first, and the rest of it.
fn looks(h: &mut RosoomHarness) -> (Vec<DiagramLook>, DiagramSummary) {
    let mut sum = h.inspect();
    let page = &mut sum.pages[0];
    let nodes = page.nodes.iter_mut().map(|n| &mut n.look);
    let edges = page.edges.iter_mut().map(|e| &mut e.look);
    let looks = nodes.chain(edges).map(std::mem::take).collect();
    // These tell of the document, not of what is in it.
    (sum.rev, sum.dirty, sum.can_undo, sum.can_redo) = (0, false, false, false);
    (looks, sum)
}

/// Each choice changes only its own value of its own object, is one undo step, and is in
/// the file. A worker that gets the same edits ends in the same state.
#[test]
fn a_look_in_a_diagram_is_one_step_and_is_saved() {
    let fingerprint = |reply: Reply| match reply {
        Reply::Applied { patch, .. } => patch.fingerprint,
        other => panic!("expected an applied edit, got {other:?}"),
    };
    let open = |bytes: &[u8]| {
        let mut h = RosoomHarness::ready();
        assert!(matches!(open_bytes(&mut h, bytes), Reply::Opened(_)));
        h
    };
    let mut h = open(&ports());
    let mut again = open(&ports());
    let page = h.inspect().pages.remove(0);
    let node = SceneTarget::Node {
        page: 0,
        node: page.nodes[0].id,
    };
    let edge = SceneTarget::Edge {
        page: 0,
        edge: page.edges[0].id,
    };
    let (first, rest) = looks(&mut h);
    assert_eq!(first[0].fill, Some([0xda, 0xe8, 0xfc]));
    assert_eq!(first[0].outline, Some([0x6c, 0x8e, 0xbf]));
    assert!(!first[2].dashed && first[2].fill.is_none());

    let mut now = first.clone();
    let mut id = 0;
    for (target, at, change) in [
        (node, 0, LookChange::Color([0xa0, 0, 0x20])),
        (node, 0, LookChange::Fill(None)),
        (node, 0, LookChange::Fill(Some([0xff, 0xf0, 0xc0]))),
        (node, 0, LookChange::Outline(None)),
        (node, 0, LookChange::Outline(Some([0, 0x50, 0xc0]))),
        (node, 0, LookChange::LineWidth(425)),
        (edge, 2, LookChange::Outline(Some([0x10, 0x80, 0x30]))),
        (edge, 2, LookChange::LineWidth(300)),
        (edge, 2, LookChange::Dashed(true)),
        (node, 0, LookChange::Font("Carlito".into())),
        (node, 0, LookChange::Size(185)),
        (node, 0, LookChange::SizeStep(true)),
        (node, 0, LookChange::SizeStep(false)),
        (node, 0, LookChange::Bold(true)),
        (node, 0, LookChange::Italic(true)),
        (node, 0, LookChange::Underline(true)),
        (node, 0, LookChange::Bold(false)),
        (node, 0, LookChange::Side(TextSide::Left)),
        (edge, 2, LookChange::Font("Noto Naskh Arabic".into())),
        (edge, 2, LookChange::Size(160)),
        (edge, 2, LookChange::Bold(true)),
        (edge, 2, LookChange::Underline(true)),
    ] {
        let before = now.clone();
        now[at] = now[at].with(&change);
        assert_ne!(now, before, "{change:?}");
        let op = SceneOp::Format {
            target,
            change: change.clone(),
        };
        let mut step = |h: &mut RosoomHarness, again: &mut RosoomHarness, op: SceneOp| {
            id += 1;
            let state = fingerprint(h.apply(id, op.clone()));
            assert_eq!(fingerprint(again.apply(id, op)), state, "{change:?}");
            state
        };
        let on = step(&mut h, &mut again, op.clone());
        assert_eq!(looks(&mut h), (now.clone(), rest.clone()), "{change:?}");
        if matches!(change, LookChange::SizeStep(_)) {
            // Each press is a step of its own.
            let mut twice = now.clone();
            twice[at] = twice[at].with(&change);
            assert_ne!(step(&mut h, &mut again, op), on, "{change:?}");
            assert_eq!(looks(&mut h), (twice, rest.clone()), "{change:?}");
            assert_eq!(step(&mut h, &mut again, SceneOp::Undo), on, "{change:?}");
            assert_eq!(looks(&mut h), (now.clone(), rest.clone()), "{change:?}");
        } else {
            // The same once more is none: one Undo takes the first one back.
            assert_eq!(step(&mut h, &mut again, op), on, "{change:?}");
        }
        let off = step(&mut h, &mut again, SceneOp::Undo);
        assert_ne!(on, off, "{change:?}");
        assert_eq!(looks(&mut h), (before, rest.clone()), "{change:?}");
        assert_eq!(step(&mut h, &mut again, SceneOp::Redo), on, "{change:?}");
        assert_eq!(looks(&mut h), (now.clone(), rest.clone()), "{change:?}");
    }

    let (_, saved) = h.send(Request::Export(LocalFormat::Drawio), None);
    let Payload::Bytes(saved) = saved else {
        panic!("expected drawio bytes");
    };
    let xml = std::str::from_utf8(&saved).unwrap().to_ascii_lowercase();
    for part in [
        "fillcolor=#fff0c0;",
        "strokecolor=#0050c0;",
        "strokewidth=4.25;",
        "fontcolor=#a00020;",
        "strokecolor=#108030;",
        "strokewidth=3;",
        "dashed=1;",
        "fontfamily=carlito;",
        "fontsize=18.5;",
        "fontstyle=6;",
        "align=left;",
        "fontfamily=noto naskh arabic;",
        "fontsize=16;",
        "fontstyle=5;",
        // The other shape keeps its own.
        "fillcolor=#d5e8d4;",
        "strokecolor=#82b366;",
    ] {
        assert!(xml.contains(part), "{part} in {xml}");
    }
    assert_eq!(looks(&mut open(&saved)).0, now);

    // No outline comes back as none, and keeps its width.
    let none = SceneOp::Format {
        target: node,
        change: LookChange::Outline(None),
    };
    fingerprint(h.apply(100, none));
    let (_, saved) = h.send(Request::Export(LocalFormat::Drawio), None);
    let Payload::Bytes(saved) = saved else {
        panic!("expected drawio bytes");
    };
    let bare = looks(&mut open(&saved)).0[0];
    assert_eq!((bare.outline, bare.width), (None, 425));
}

/// Text without a colour of its own is black on a light page and white on a dark one. Black
/// that somebody chose is another thing, and is in the file.
#[test]
fn black_is_a_choice_for_text_without_a_colour_of_its_own() {
    let export = |h: &mut RosoomHarness| {
        let (_, saved) = h.send(Request::Export(LocalFormat::Drawio), None);
        let Payload::Bytes(saved) = saved else {
            panic!("expected drawio bytes");
        };
        saved
    };
    let open = |bytes: &[u8]| {
        let mut h = RosoomHarness::ready();
        assert!(matches!(open_bytes(&mut h, bytes), Reply::Opened(_)));
        h
    };
    let fingerprint = |reply: Reply| match reply {
        Reply::Applied { patch, .. } => patch.fingerprint,
        other => panic!("expected an applied edit, got {other:?}"),
    };
    let light = String::from_utf8(ports()).unwrap();
    let dark = light.replace("<mxGraphModel ", r##"<mxGraphModel background="#1C1F24" "##);
    assert_ne!(light, dark);
    for xml in [light, dark] {
        let mut h = open(xml.as_bytes());
        let auto = |h: &mut RosoomHarness| {
            let (looks, _) = looks(h);
            [looks[0].auto_color, looks[1].auto_color]
        };
        assert_eq!(auto(&mut h), [true, true]);
        let node = SceneTarget::Node {
            page: 0,
            node: h.inspect().pages[0].nodes[0].id,
        };
        let black = || SceneOp::Format {
            target: node,
            change: LookChange::Color([0; 3]),
        };
        let on = fingerprint(h.apply(1, black()));
        assert_eq!(auto(&mut h), [false, true]);
        let saved = export(&mut h);
        let text = std::str::from_utf8(&saved).unwrap();
        assert_eq!(text.matches("fontColor=#000000").count(), 1, "{text}");
        assert_eq!(auto(&mut open(&saved)), [false, true]);
        // Black once more is no step, so one Undo takes the choice back.
        assert_eq!(fingerprint(h.apply(2, black())), on);
        assert_ne!(fingerprint(h.apply(3, SceneOp::Undo)), on);
        assert_eq!(auto(&mut h), [true, true]);
        let text = export(&mut h);
        assert!(!String::from_utf8(text)
            .unwrap()
            .contains("fontColor=#000000"));
        assert_eq!(fingerprint(h.apply(4, SceneOp::Redo)), on);
    }
}

/// The colour told is the one on the page. A colour of some of the words, or one with a
/// name, is not "none of its own", and the way back takes both away.
#[test]
fn text_tells_the_colour_it_is_shown_in_and_can_go_back_to_none() {
    let shape = |id: u32, style: &str, words: &str| {
        let y = id * 60;
        format!(
            r#"<mxCell id="s{id}" value="{words}" style="html=1;{style}" vertex="1" parent="1"><mxGeometry x="20" y="{y}" width="160" height="40" as="geometry"/></mxCell>"#
        )
    };
    let red = |words: &str| format!("&lt;font color=&quot;#ff0000&quot;&gt;{words}&lt;/font&gt;");
    let cells = [
        shape(1, "text;", "on the page"),
        shape(2, "fillColor=#FFF2CC;", "on a card"),
        shape(3, "text;", &format!("some {}", red("red"))),
        shape(4, "text;", &red("all red")),
        shape(5, "text;fontColor=red;", "named"),
        shape(
            6,
            "text;fontColor=#00aa00;",
            &format!("green {}", red("red")),
        ),
    ];
    let light = model(&cells.concat());
    let dark = light.replace("<mxGraphModel ", r##"<mxGraphModel background="#1C1F24" "##);
    const BLACK: [u8; 3] = [0; 3];
    const WHITE: [u8; 3] = [255; 3];
    const RED: [u8; 3] = [255, 0, 0];
    const GREEN: [u8; 3] = [0, 170, 0];
    for (xml, page) in [(light, BLACK), (dark, WHITE)] {
        let mut h = RosoomHarness::ready();
        assert!(matches!(
            open_bytes(&mut h, xml.as_bytes()),
            Reply::Opened(_)
        ));
        let told = |h: &mut RosoomHarness| -> Vec<_> {
            let of = |look: &DiagramLook| (look.color, look.auto_color, look.colors);
            looks(h).0.iter().map(of).collect()
        };
        let start = told(&mut h);
        assert_eq!(
            [start[0], start[1], start[3], start[4], start[5]],
            [
                (page, true, false),
                (BLACK, true, false),
                (RED, false, false),
                (RED, false, false),
                (GREEN, false, true),
            ]
        );
        // Not "none of its own", and not one colour either.
        assert_eq!((start[2].1, start[2].2), (false, true));
        let ids: Vec<u64> = h.inspect().pages[0].nodes.iter().map(|n| n.id).collect();
        let op = |at: usize, change| SceneOp::Format {
            target: SceneTarget::Node {
                page: 0,
                node: ids[at],
            },
            change,
        };
        for at in [2, 3, 4, 5] {
            let before = told(&mut h)[at];
            for (change, wanted) in [
                (LookChange::Color(GREEN), (GREEN, false, false)),
                (LookChange::AutoColor, (page, true, false)),
            ] {
                let next = h.inspect().rev as u8;
                let reply = h.apply(next, op(at, change));
                assert!(matches!(reply, Reply::Applied { .. }), "{reply:?}");
                assert_eq!(told(&mut h)[at], wanted, "{at}");
            }
            for _ in 0..2 {
                let next = h.inspect().rev as u8;
                h.apply(next, SceneOp::Undo);
            }
            assert_eq!(told(&mut h)[at], before, "{at}");
            for _ in 0..2 {
                let next = h.inspect().rev as u8;
                h.apply(next, SceneOp::Redo);
            }
        }
        let (_, saved) = h.send(Request::Export(LocalFormat::Drawio), None);
        let Payload::Bytes(saved) = saved else {
            panic!("expected drawio bytes");
        };
        let mut again = RosoomHarness::ready();
        assert!(matches!(open_bytes(&mut again, &saved), Reply::Opened(_)));
        let shown = told(&mut again);
        assert_eq!(shown[1], (BLACK, true, false));
        for at in [0, 2, 3, 4, 5] {
            assert_eq!(shown[at], (page, true, false), "{at}");
        }
    }
}

/// Text that is black by itself, chosen black, partly coloured, or clear: all of it gets one
/// colour, or none of its own, in one step. A word in the colour of its label, and a space
/// between coloured words, make no difference.
#[test]
fn several_shapes_on_a_dark_page_get_one_colour_or_none_in_one_step() {
    const WHITE: [u8; 3] = [255; 3];
    const BLACK: [u8; 3] = [0; 3];
    const RED: [u8; 3] = [255, 0, 0];
    const GREEN: [u8; 3] = [0, 170, 0];
    let red = |words: &str| format!("&lt;font color=&quot;#ff0000&quot;&gt;{words}&lt;/font&gt;");
    let cells: String = [
        ("", "automatic".to_owned()),
        ("fontColor=#000000;", "black".to_owned()),
        ("", format!("some {}", red("red"))),
        ("fontColor=#ff0000;", format!("all {}", red("red"))),
        ("", format!("{} {}&lt;br&gt;{}", red("one"), red("two"), red("three"))),
        ("fontColor=#0000ff;textOpacity=40;", "clear".to_owned()),
    ]
    .into_iter()
    .enumerate()
    .map(|(at, (style, words))| {
        let y = 20 + at * 60;
        format!(
            r#"<mxCell id="s{at}" value="{words}" style="text;html=1;{style}" vertex="1" parent="1"><mxGeometry x="20" y="{y}" width="160" height="40" as="geometry"/></mxCell>"#
        )
    })
    .collect();
    let xml = model(&cells).replace("<mxGraphModel ", r##"<mxGraphModel background="#1C1F24" "##);
    assert!(xml.contains("#1C1F24"));
    let mut h = RosoomHarness::ready();
    let opened = open_bytes(&mut h, xml.as_bytes());
    assert!(matches!(opened, Reply::Opened(_)), "{opened:?}");
    let told = |h: &mut RosoomHarness| -> Vec<_> {
        let of = |look: &DiagramLook| (look.color, look.auto_color, look.colors);
        looks(h).0.iter().map(of).collect()
    };
    let start = told(&mut h);
    assert_eq!(start[0], (WHITE, true, false));
    assert_eq!(start[1], (BLACK, false, false));
    assert_eq!((start[2].1, start[2].2), (false, true));
    assert_eq!(
        (start[3], start[4]),
        ((RED, false, false), (RED, false, false))
    );
    let ids: Vec<u64> = h.inspect().pages[0].nodes.iter().map(|n| n.id).collect();
    let targets: Vec<_> = ids
        .iter()
        .map(|&node| SceneTarget::Node { page: 0, node })
        .collect();
    let clear = |bytes: &[u8]| -> Vec<u8> {
        let session = rosoom_core::edit::DiagramSession::from_drawio(bytes).expect("a diagram");
        let nodes = session.pages()[0].nodes.iter();
        nodes.map(|node| node.text_color[3]).collect()
    };
    let before = clear(xml.as_bytes());
    assert!(before[5] > 0 && before[5] < 255, "{before:?}");
    let mut id = 0;
    let mut apply = |h: &mut RosoomHarness, op: SceneOp| {
        id += 1;
        let reply = h.apply(id, op);
        assert!(matches!(reply, Reply::Applied { .. }), "{reply:?}");
    };
    for (change, look) in [
        (LookChange::Color(GREEN), (GREEN, false, false)),
        (LookChange::AutoColor, (WHITE, true, false)),
    ] {
        let wanted = vec![look; ids.len()];
        let all = SceneOp::FormatAll {
            targets: targets.clone(),
            change: change.clone(),
        };
        apply(&mut h, all);
        assert_eq!(told(&mut h), wanted, "{change:?}");
        apply(&mut h, SceneOp::Undo);
        assert_eq!(told(&mut h), start, "one Undo takes {change:?} back");
        apply(&mut h, SceneOp::Redo);
        assert_eq!(told(&mut h), wanted, "{change:?}");
        let (_, saved) = h.send(Request::Export(LocalFormat::Drawio), None);
        let Payload::Bytes(saved) = saved else {
            panic!("expected drawio bytes");
        };
        // How far each lets the page through is as it was.
        assert_eq!(clear(&saved), before, "{change:?}");
        let mut again = RosoomHarness::ready();
        assert!(matches!(open_bytes(&mut again, &saved), Reply::Opened(_)));
        assert_eq!(told(&mut again), wanted, "{change:?}");
        apply(&mut h, SceneOp::Undo);
    }
    assert_eq!(told(&mut h), start);
}

#[test]
fn a_look_a_diagram_cannot_have_is_refused_and_changes_nothing() {
    let refused = |h: &mut RosoomHarness, target, change: LookChange, wanted| {
        let before = h.inspect();
        let op = SceneOp::Format {
            target,
            change: change.clone(),
        };
        let reply = h.apply(9, op);
        assert!(
            matches!(reply, Reply::Failed { code, .. } if code == wanted),
            "{change:?}: {reply:?}"
        );
        assert_eq!(h.inspect(), before, "{change:?}");
    };
    let mut h = RosoomHarness::ready();
    assert!(matches!(open_bytes(&mut h, &ports()), Reply::Opened(_)));
    let page = h.inspect().pages.remove(0);
    let node = |page: &maktab_protocol::web::scene::DiagramPageSummary| SceneTarget::Node {
        page: 0,
        node: page.nodes[0].id,
    };
    let edge = SceneTarget::Edge {
        page: 0,
        edge: page.edges[0].id,
    };
    for change in [
        LookChange::ArabicFont("Amiri".into()),
        LookChange::Size(4_000),
        LookChange::Side(TextSide::Justify),
        LookChange::Dashed(true),
    ] {
        refused(&mut h, node(&page), change, WebErrorCode::Unsupported);
    }
    for change in [
        LookChange::Fill(Some([1; 3])),
        LookChange::Color([1; 3]),
        LookChange::Outline(None),
        LookChange::Side(TextSide::Left),
        LookChange::SizeStep(true),
    ] {
        refused(&mut h, edge, change, WebErrorCode::Unsupported);
    }
    let gone = SceneTarget::Node {
        page: 0,
        node: u64::MAX,
    };
    refused(&mut h, gone, LookChange::Fill(None), WebErrorCode::Conflict);

    // In something that is locked or hidden. Nothing says so on the shape itself.
    for (style, attribute) in [("locked=1;", ""), ("", r#"visible="0""#)] {
        let shape = |id: &str, parent: &str, style: &str, attribute: &str| {
            format!(
                r#"<mxCell id="{id}" value="{id}" style="html=0;{style}" vertex="1" parent="{parent}" {attribute}><mxGeometry x="20" y="40" width="80" height="40" as="geometry"/></mxCell>"#
            )
        };
        let line = r#"<mxCell id="line" edge="1" parent="box"><mxGeometry relative="1" as="geometry"><mxPoint x="10" y="10" as="sourcePoint"/><mxPoint x="90" y="10" as="targetPoint"/></mxGeometry></mxCell>"#;
        let cells = [
            shape("box", "1", &format!("swimlane;{style}"), attribute),
            shape("inside", "box", "", ""),
            line.to_owned(),
            shape("free", "1", "", ""),
        ];
        let mut h = RosoomHarness::ready();
        let xml = model(&cells.concat());
        assert!(matches!(
            open_bytes(&mut h, xml.as_bytes()),
            Reply::Opened(_)
        ));
        let page = h.inspect().pages.remove(0);
        let named = |label: &str| {
            page.nodes
                .iter()
                .find(|n| n.label == label)
                .expect("a shape")
        };
        assert!(!named("free").look.locked);
        let inside = named("inside");
        assert!(
            inside.look.locked && page.edges[0].look.locked,
            "{style}{attribute}"
        );
        let node = SceneTarget::Node {
            page: 0,
            node: inside.id,
        };
        let edge = SceneTarget::Edge {
            page: 0,
            edge: page.edges[0].id,
        };
        for (target, change) in [
            (node, LookChange::Fill(Some([1; 3]))),
            (node, LookChange::Color([0; 3])),
            (edge, LookChange::Outline(Some([1; 3]))),
        ] {
            refused(&mut h, target, change, WebErrorCode::Permission);
        }
    }

    // On a locked layer.
    let xml = String::from_utf8(ports()).unwrap();
    let layer = r#"<mxCell id="1" parent="0"/>"#;
    assert!(xml.contains(layer));
    let locked = xml.replace(layer, r#"<mxCell id="1" parent="0" style="locked=1;"/>"#);
    let mut h = RosoomHarness::ready();
    assert!(matches!(
        open_bytes(&mut h, locked.as_bytes()),
        Reply::Opened(_)
    ));
    let page = h.inspect().pages.remove(0);
    assert!(page.nodes[0].look.locked && page.edges[0].look.locked);
    let target = node(&page);
    for change in [LookChange::Fill(None), LookChange::Bold(true)] {
        refused(&mut h, target, change, WebErrorCode::Permission);
    }
}

/// All of several objects get a new look or none does, and one Undo takes it from all.
#[test]
fn several_objects_get_a_look_in_one_step_or_not_at_all() {
    let mut h = RosoomHarness::ready();
    assert!(matches!(open_bytes(&mut h, &ports()), Reply::Opened(_)));
    let page = h.inspect().pages.remove(0);
    let node = |at: usize| SceneTarget::Node {
        page: 0,
        node: page.nodes[at].id,
    };
    let edge = SceneTarget::Edge {
        page: 0,
        edge: page.edges[0].id,
    };
    let mut id = 0;
    let mut apply = |h: &mut RosoomHarness, op: SceneOp| {
        id += 1;
        h.apply(id, op)
    };
    let size = LookChange::Size(200);
    let bigger = SceneOp::Format {
        target: node(0),
        change: size,
    };
    assert!(matches!(apply(&mut h, bigger), Reply::Applied { .. }));
    let (start, rest) = looks(&mut h);
    let (both, all) = (vec![node(0), node(1)], vec![node(0), node(1), edge]);
    for (targets, change) in [
        (&all, LookChange::Bold(true)),
        (&all, LookChange::Font("Carlito".into())),
        // From different sizes, each gets the next one of its own.
        (&both, LookChange::SizeStep(true)),
        (&all, LookChange::LineWidth(250)),
        (&both, LookChange::Side(TextSide::Right)),
        (&both, LookChange::Fill(Some([1, 2, 3]))),
        (&both, LookChange::Color([3, 2, 1])),
    ] {
        let mut wanted = start.clone();
        for look in &mut wanted[..targets.len()] {
            *look = look.with(&change);
        }
        assert_ne!(wanted, start, "{change:?}");
        let op = SceneOp::FormatAll {
            targets: targets.clone(),
            change: change.clone(),
        };
        let reply = apply(&mut h, op);
        assert!(
            matches!(reply, Reply::Applied { .. }),
            "{change:?}: {reply:?}"
        );
        assert_eq!(looks(&mut h), (wanted.clone(), rest.clone()), "{change:?}");
        apply(&mut h, SceneOp::Undo);
        assert_eq!(looks(&mut h), (start.clone(), rest.clone()), "{change:?}");
        apply(&mut h, SceneOp::Redo);
        assert_eq!(looks(&mut h), (wanted, rest.clone()), "{change:?}");
        apply(&mut h, SceneOp::Undo);
    }
    // One of them cannot have it, or is not there.
    let gone = SceneTarget::Node {
        page: 0,
        node: u64::MAX,
    };
    let before = h.inspect();
    for (targets, change, wanted) in [
        (all, LookChange::Fill(None), WebErrorCode::Unsupported),
        (
            vec![node(0), gone],
            LookChange::Bold(true),
            WebErrorCode::Conflict,
        ),
        (
            vec![node(0), SceneTarget::Node { page: 1, node: 1 }],
            LookChange::Bold(true),
            WebErrorCode::Conflict,
        ),
    ] {
        let reply = apply(&mut h, SceneOp::FormatAll { targets, change });
        assert!(
            matches!(reply, Reply::Failed { code, .. } if code == wanted),
            "{reply:?}"
        );
        assert_eq!(h.inspect(), before);
    }
}

/// The engine does not tell how the words on a connector differ. A step in size is refused
/// then, and any other choice is for all of them and is one step.
#[test]
fn a_choice_for_a_mixed_label_on_a_connector_is_for_all_its_words() {
    let label = "&lt;font style=&quot;font-size: 24px&quot;&gt;Large&lt;/font&gt; small";
    let line = format!(
        r#"<mxCell id="e" value="{label}" style="html=1;" edge="1" source="n0" target="n1" parent="1"><mxGeometry relative="1" as="geometry"/></mxCell>"#
    );
    let cells = [cell(0, "A"), cell(1, "B"), line].concat();
    let xml = format!(
        r#"<mxfile><diagram name="Line">{}</diagram></mxfile>"#,
        model(&cells)
    );
    let mut h = RosoomHarness::ready();
    assert!(matches!(
        open_bytes(&mut h, xml.as_bytes()),
        Reply::Opened(_)
    ));
    let target = SceneTarget::Edge {
        page: 0,
        edge: h.inspect().pages[0].edges[0].id,
    };
    let saved = |h: &mut RosoomHarness| match h.send(Request::Export(LocalFormat::Drawio), None).1 {
        Payload::Bytes(bytes) => String::from_utf8(bytes).unwrap(),
        _ => panic!("expected drawio bytes"),
    };
    let before = saved(&mut h);
    assert!(before.contains("font-size: 24px"), "{before}");
    let format =
        |h: &mut RosoomHarness, id, change| h.apply(id, SceneOp::Format { target, change });
    for (id, larger) in [(1, true), (2, false)] {
        let step = format(&mut h, id, LookChange::SizeStep(larger));
        assert!(matches!(step, Reply::Failed { .. }), "{step:?}");
        assert_eq!(saved(&mut h), before);
    }
    let sized = format(&mut h, 3, LookChange::Size(180));
    assert!(matches!(sized, Reply::Applied { .. }), "{sized:?}");
    let after = saved(&mut h);
    assert!(
        after.contains("fontSize=18") && !after.contains("24px"),
        "{after}"
    );
    assert!(
        after.contains("Large") && after.contains("small"),
        "{after}"
    );
    h.apply(4, SceneOp::Undo);
    assert_eq!(saved(&mut h), before);
}

/// The most the list holds, and no two objects look the same: the answer still fits, and
/// all of them get one look in one step.
#[test]
fn a_full_page_of_different_looks_is_told_and_formatted_at_once() {
    const COUNT: usize = 512;
    let style = |i: usize| {
        format!(
            "html=1;fontFamily=A longer name of a font {i};fontSize={};fontStyle={};strokeColor=#{i:06x};",
            8 + i % 40,
            i % 8
        )
    };
    let cells: String = (0..COUNT)
        .map(|i| {
            let node = cell(i, &format!("Step {i}")).replace("rounded=0;html=1;", &style(i));
            let line = edge(i, i, (i + 1) % COUNT).replace(
                r#" edge="1""#,
                &format!(r#" value="to {i}" style="{}" edge="1""#, style(COUNT + i)),
            );
            node + &line
        })
        .collect();
    let xml = format!(
        r#"<mxfile><diagram name="Full">{}</diagram></mxfile>"#,
        model(&cells)
    );
    let mut h = RosoomHarness::ready();
    assert!(matches!(
        open_bytes(&mut h, xml.as_bytes()),
        Reply::Opened(_)
    ));
    let (start, rest) = looks(&mut h);
    assert_eq!(start.len(), 2 * COUNT);
    let page = &rest.pages[0];
    let nodes = page.nodes.iter().map(|n| SceneTarget::Node {
        page: 0,
        node: n.id,
    });
    let edges = page.edges.iter().map(|e| SceneTarget::Edge {
        page: 0,
        edge: e.id,
    });
    let all: Vec<_> = nodes.chain(edges).collect();
    for (id, range, change) in [
        (1, 0..2 * COUNT, LookChange::Size(300)),
        (4, 0..COUNT, LookChange::SizeStep(true)),
        (7, 0..COUNT, LookChange::Fill(Some([1, 2, 3]))),
        // The connectors, each of which is a change of its own to the engine.
        (10, COUNT..2 * COUNT, LookChange::LineWidth(250)),
        (13, 0..COUNT, LookChange::Color([1, 2, 3])),
    ] {
        let mut wanted = start.clone();
        for look in &mut wanted[range.clone()] {
            *look = look.with(&change);
        }
        let op = SceneOp::FormatAll {
            targets: all[range.clone()].to_vec(),
            change: change.clone(),
        };
        let began = std::time::Instant::now();
        let reply = h.apply(id, op);
        println!("{change:?} for {}: {:?}", range.len(), began.elapsed());
        assert!(matches!(reply, Reply::Applied { .. }), "{reply:?}");
        assert!(looks(&mut h).0 == wanted, "{change:?}");
        h.apply(id + 1, SceneOp::Undo);
        assert!(looks(&mut h).0 == start, "one Undo takes {change:?} back");
    }
}

/// Words inside a label can look different from the rest: that is told, and a choice makes
/// them all the same. A font that is not here keeps its name in the file.
#[test]
fn a_label_with_several_looks_says_so_and_a_missing_font_keeps_its_name() {
    let cells = r#"
        <mxCell id="a" value="&lt;b&gt;Bold&lt;/b&gt; plain" style="html=1;fontFamily=Georgia;" vertex="1" parent="1"><mxGeometry x="40" y="40" width="160" height="60" as="geometry"/></mxCell>
        <mxCell id="b" value="&lt;font style=&quot;font-size: 20px&quot;&gt;Large&lt;/font&gt; small" style="html=1;" vertex="1" parent="1"><mxGeometry x="40" y="160" width="160" height="60" as="geometry"/></mxCell>"#;
    let xml = format!(
        r#"<mxfile><diagram name="Words">{}</diagram></mxfile>"#,
        model(cells)
    );
    let mut h = RosoomHarness::ready();
    assert!(matches!(
        open_bytes(&mut h, xml.as_bytes()),
        Reply::Opened(_)
    ));
    let page = h.inspect().pages.remove(0);
    let node = |at: usize| SceneTarget::Node {
        page: 0,
        node: page.nodes[at].id,
    };
    let letters = |h: &mut RosoomHarness, at: usize| looks(h).0[at].letters.expect("a label");
    let font = |letters: Letters| letters.font.map(|name| name.as_str().to_owned());
    let format = |h: &mut RosoomHarness, id, at, change| {
        let target = node(at);
        h.apply(id, SceneOp::Format { target, change })
    };
    let first = letters(&mut h, 0);
    assert_eq!((first.bold, first.italic), (None, Some(false)));
    assert_eq!(font(first).as_deref(), Some("Georgia"));
    let second = letters(&mut h, 1);
    assert_eq!((second.size, second.sizes), (120, true));

    let step = format(&mut h, 1, 1, LookChange::SizeStep(true));
    assert!(
        matches!(
            step,
            Reply::Failed {
                code: WebErrorCode::Unsupported,
                ..
            }
        ),
        "{step:?}"
    );
    for (id, at, change) in [
        (2, 0, LookChange::Italic(true)),
        (3, 0, LookChange::Bold(true)),
        (4, 1, LookChange::Size(140)),
    ] {
        let reply = format(&mut h, id, at, change);
        assert!(matches!(reply, Reply::Applied { .. }), "{reply:?}");
    }
    let (_, saved) = h.send(Request::Export(LocalFormat::Drawio), None);
    let Payload::Bytes(saved) = saved else {
        panic!("expected drawio bytes");
    };
    let xml = std::str::from_utf8(&saved).unwrap();
    assert!(xml.contains("fontFamily=Georgia"), "{xml}");
    let mut again = RosoomHarness::ready();
    assert!(matches!(open_bytes(&mut again, &saved), Reply::Opened(_)));
    for h in [&mut h, &mut again] {
        let first = letters(h, 0);
        assert_eq!((first.bold, first.italic), (Some(true), Some(true)));
        assert_eq!(font(first).as_deref(), Some("Georgia"));
        let second = letters(h, 1);
        assert_eq!((second.size, second.sizes), (140, false));
    }
}

/// The answer was on its way when two rows were joined. It says nothing about that, so it
/// does not count, and the losses are asked for again, in the same language.
#[test]
fn a_diagram_edited_before_its_losses_are_known_is_asked_again() {
    let cell = r#"<mxCell id="n" value="&lt;b&gt;To do&lt;/b&gt;&lt;hr&gt;One" style="html=1;" vertex="1" parent="1"><mxGeometry x="40" y="20" width="200" height="120" as="geometry"/></mxCell>"#;
    let page = model(cell);
    let xml = format!(r#"<mxfile><diagram name="Page">{page}</diagram></mxfile>"#);
    let source = DocSource::Bytes {
        format: LocalFormat::Drawio,
        bytes: xml.into_bytes().into(),
    };
    let mut shell =
        Shell::<RosoomSession, _>::open(WebEngine::Rosoom, RosoomEditorState::default(), source);
    let page = shell.editor.active_page_summary().expect("the page");
    let node = SceneTarget::Node {
        page: page.index,
        node: page.nodes[0].id,
    };
    let joined = typed_in(node, "To do\nOne", (5, 6), " ", TypeJoin::New);
    shell.hold = true;
    let ask = shell.sup.losses_when_idle(LocalFormat::Drawio, true);
    shell.perform(ask.expect("it is asked"));
    shell.edit(SceneOp::Type(joined));
    shell.let_go();
    assert_eq!(shell.losses, ["• جزء من تنسيق النص الذي عدّلته"]);
}

/// Save, edit, then export a picture before the save is written: both files come, in the
/// order they were asked for, whether the save waits for its question or for an edit.
#[test]
fn a_save_is_not_lost_to_a_picture_asked_for_after_it() {
    use LocalFormat::{Drawio, Svg};
    let cell = r#"<mxCell id="n" value="One" vertex="1" parent="1"><mxGeometry x="40" y="20" width="200" height="120" as="geometry"/></mxCell>"#;
    let xml = format!(
        r#"<mxfile><diagram name="Page">{}</diagram></mxfile>"#,
        model(cell)
    );
    let start = |agrees: bool| {
        let source = DocSource::Bytes {
            format: Drawio,
            bytes: xml.as_bytes().into(),
        };
        let mut shell = Shell::<RosoomSession, _>::open(
            WebEngine::Rosoom,
            RosoomEditorState::default(),
            source,
        );
        shell.agrees = Some(agrees);
        shell.hold = true;
        shell
    };
    let edit = |shell: &mut Shell<RosoomSession, RosoomEditorState>| {
        let page = shell.editor.active_page_summary().expect("the page");
        let target = SceneTarget::Node {
            page: page.index,
            node: page.nodes[0].id,
        };
        let delta = SceneDelta::new(10.0, 0.0).unwrap();
        shell.edit(SceneOp::Move { target, delta });
    };
    let save = |shell: &mut Shell<RosoomSession, RosoomEditorState>| {
        let actions = shell.sup.losses_when_idle(Drawio, false);
        shell.perform(actions.expect("it is asked, or waits"));
    };
    let picture = |shell: &mut Shell<RosoomSession, RosoomEditorState>| {
        let actions = shell.sup.export_when_idle(Svg);
        shell.perform(actions.expect("it is written, or waits"));
    };

    // The question was on its way when the edit came.
    let mut shell = start(true);
    save(&mut shell);
    edit(&mut shell);
    picture(&mut shell);
    assert!(shell.sup.is_saving());
    shell.let_go();
    assert_eq!((&shell.saved[..], shell.lost), (&[Drawio, Svg][..], 0));
    assert_eq!(shell.losses.len(), 1, "asked once");
    assert!(!shell.sup.is_saving());

    // The save only waits for the edit. Pressed twice, it is still one.
    let mut shell = start(true);
    edit(&mut shell);
    save(&mut shell);
    picture(&mut shell);
    save(&mut shell);
    picture(&mut shell);
    shell.let_go();
    assert_eq!((&shell.saved[..], shell.lost), (&[Drawio, Svg][..], 0));

    // Nothing was edited, and the question is still open.
    let mut shell = start(true);
    save(&mut shell);
    picture(&mut shell);
    save(&mut shell);
    shell.let_go();
    assert_eq!((&shell.saved[..], shell.lost), (&[Drawio, Svg][..], 0));

    // The user does not want the first file. The picture is written all the same.
    let mut shell = start(false);
    save(&mut shell);
    edit(&mut shell);
    picture(&mut shell);
    shell.let_go();
    assert_eq!((&shell.saved[..], shell.lost), (&[Svg][..], 0));
    assert!(!shell.sup.is_saving());

    // The worker breaks with the question. That save is reported, by its format, and the
    // picture is written by the worker that takes over.
    let mut shell = start(true);
    save(&mut shell);
    picture(&mut shell);
    shell.break_worker();
    assert_eq!((&shell.saved[..], shell.lost), (&[Svg][..], 1));
    assert_eq!(shell.sup.take_failed_saves(), [Drawio]);

    // The document is closed: both are reported.
    let mut shell = start(true);
    save(&mut shell);
    picture(&mut shell);
    let actions = shell.sup.close();
    shell.perform(actions);
    assert_eq!((shell.saved.len(), shell.lost), (0, 2));
    assert_eq!(shell.sup.take_failed_saves(), [Drawio, Svg]);
}

/// The log joins the edits of a visit. A worker that is given the joined edit ends in the
/// same state as the one that saw every letter, and Undo and Redo do the same there.
#[test]
fn a_visit_joined_in_the_log_replays_to_the_same_diagram() {
    let fingerprint = |reply: Reply| match reply {
        Reply::Applied { patch, .. } => patch.fingerprint,
        other => panic!("expected an applied edit, got {other:?}"),
    };
    let start = || {
        let mut h = RosoomHarness::ready();
        h.send(Request::New { rtl: false }, None);
        h.apply(
            1,
            SceneOp::AddNode {
                page: 0,
                kind: DiagramNodeKind::Rectangle,
                bounds: SceneRect::new(40.0, 60.0, 120.0, 60.0).unwrap(),
                label: "Start".into(),
                rtl: Some(false),
            },
        );
        let node = h.inspect().pages[0].nodes[0].id;
        (h, SceneTarget::Node { page: 0, node })
    };
    let (mut each, target) = start();
    let (mut joined, same) = start();
    assert_eq!(target, same);

    let mut now = "Start".to_owned();
    let mut visit: Option<TypedText> = None;
    let mut last = [0; 32];
    for (i, (from, to, text)) in [(5, 5, " h"), (7, 7, "er"), (8, 9, ""), (0, 8, "Go")]
        .into_iter()
        .enumerate()
    {
        let edit = TypedText {
            place: TextPlace::On(target),
            base: text_sum(&now),
            start: from,
            end: to,
            text: text.into(),
            rtl: None,
            join: if i == 0 { TypeJoin::New } else { TypeJoin::Run },
            steps: 1,
        };
        now = edit.apply(&now).unwrap();
        last = fingerprint(each.apply(2 + i as u8, SceneOp::Type(edit.clone())));
        visit = Some(match visit {
            Some(visit) => visit.then(&edit).expect("one run"),
            None => edit,
        });
    }
    let visit = SceneOp::Type(visit.unwrap());
    assert_eq!(fingerprint(joined.apply(2, visit)), last);
    assert_eq!(joined.dispatcher.rev(), each.dispatcher.rev());
    assert_eq!(joined.inspect().pages[0].nodes[0].label, now);
    for (id, op, label) in [
        (20, SceneOp::Undo, "Start"),
        (21, SceneOp::Redo, now.as_str()),
    ] {
        let state = fingerprint(each.apply(id, op.clone()));
        assert_eq!(fingerprint(joined.apply(id, op)), state);
        assert_eq!(joined.inspect().pages[0].nodes[0].label, label);
    }
}

/// What a file of draw.io can have and the shell has no tools for: a formatted label, a
/// placeholder, a shape nobody knows, a connector that starts anywhere, and a background.
fn rich_diagram() -> RosoomHarness {
    let cells = r#"
        <mxCell id="a" value="&lt;b&gt;Bold&lt;/b&gt; plain" style="html=1;align=left;verticalAlign=top;spacingLeft=20;" vertex="1" parent="1"><mxGeometry x="40" y="40" width="160" height="60" as="geometry"/></mxCell>
        <object id="b" label="By %owner%" placeholders="1" owner="Maha"><mxCell style="html=0;" vertex="1" parent="1"><mxGeometry x="40" y="160" width="160" height="60" as="geometry"/></mxCell></object>
        <mxCell id="c" value="Known" style="shape=vendor.thing;" vertex="1" parent="1"><mxGeometry x="260" y="40" width="100" height="60" as="geometry"/></mxCell>
        <mxCell id="d" value="Fixed" style="locked=1;" vertex="1" parent="1"><mxGeometry x="260" y="160" width="100" height="60" as="geometry"/></mxCell>
        <mxCell id="e" value="" style="exitX=0.25;exitY=1;exitDx=0;exitDy=0;" edge="1" parent="1" source="a" target="b"><mxGeometry relative="1" as="geometry"/></mxCell>"#;
    let model = model(cells).replacen("<mxGraphModel", "<mxGraphModel background=\"#FF0000\"", 1);
    let xml = format!(r#"<mxfile><diagram name="Rich">{model}</diagram></mxfile>"#);
    let mut h = RosoomHarness::ready();
    let opened = open_bytes(&mut h, xml.as_bytes());
    assert!(matches!(opened, Reply::Opened(_)), "{opened:?}");
    h
}

fn page_pixels(h: &mut RosoomHarness) -> Vec<u8> {
    let view = Viewport {
        x: 0,
        y: 0,
        w: 400,
        h: 260,
        scale: Viewport::UNIT_SCALE,
        font_epoch: 1,
    };
    let (Reply::Frame(meta), Payload::Bytes(pixels)) = h.send(Request::Paint(view), None) else {
        panic!("the page is not drawn");
    };
    h.release(meta.lease);
    pixels
}

fn label_style(h: &mut RosoomHarness, target: Option<SceneTarget>) -> Option<TextStyle> {
    let (reply, _) = h.send(Request::Scene(SceneRequest::EditText(target)), None);
    match reply {
        Reply::Scene(SceneReply::TextStyle(style)) => style,
        other => panic!("expected a style, got {other:?}"),
    }
}

#[test]
fn what_the_shell_has_no_tools_for_is_shown_and_kept() {
    let mut h = rich_diagram();
    let page = h.inspect().pages.remove(0);
    let labels: Vec<&str> = page.nodes.iter().map(|n| n.label.as_str()).collect();
    assert_eq!(labels, ["Bold plain", "By %owner%", "Known", "Fixed"]);
    let locked: Vec<bool> = page.nodes.iter().map(|n| n.locked).collect();
    assert_eq!(locked, [false, false, false, true]);
    let on = |i: usize| SceneTarget::Node {
        page: 0,
        node: page.nodes[i].id,
    };
    // The nearest port the shell knows stands for the place a quarter along the side.
    assert_eq!(
        page.edges[0].from,
        Some((page.nodes[0].id, ScenePort::South))
    );
    let whole = page_pixels(&mut h);
    assert_eq!(whole[..4], [255, 0, 0, 255], "the background of the page");

    // The caret stands where the label is, and only that label is left out.
    let style = label_style(&mut h, Some(on(0))).expect("a style");
    assert_eq!(style.side, TextSide::Left);
    assert_eq!(style.stand, TextStand::Top);
    assert!(style.bounds.x() + style.inset.x() >= 60.0, "{style:?}");
    assert!(page_pixels(&mut h) != whole);
    // Without a label, a shape nobody knows shows its name. Not under the caret.
    let style = label_style(&mut h, Some(on(2))).expect("a style");
    assert_eq!(style.stand, TextStand::Middle);
    let open = page_pixels(&mut h);
    label_style(&mut h, None);
    assert!(page_pixels(&mut h) == whole, "it is back");
    let wipe = |text: &str| SceneOp::Label {
        target: on(2),
        text: text.into(),
        rtl: None,
    };
    h.apply(1, wipe(" "));
    assert!(page_pixels(&mut h) == open, "nothing of it is left");
    h.apply(2, SceneOp::Undo);
    h.apply(3, wipe(""));
    assert!(page_pixels(&mut h) != open, "its name");
    h.apply(4, SceneOp::Undo);

    // Typing keeps the formatting beside it, the values and the exact end.
    let typed = |i: usize, now: &str, text: &str| {
        SceneOp::Type(TypedText {
            place: TextPlace::On(on(i)),
            base: text_sum(now),
            start: now.len() as u32,
            end: now.len() as u32,
            text: text.into(),
            rtl: None,
            join: TypeJoin::New,
            steps: 1,
        })
    };
    for (id, op) in [
        (5, typed(0, "Bold plain", " text")),
        (6, typed(1, "By %owner%", "!")),
    ] {
        let reply = h.apply(id, op);
        assert!(matches!(reply, Reply::Applied { .. }), "{reply:?}");
    }
    let (_, Payload::Bytes(saved)) = h.send(Request::Export(LocalFormat::Drawio), None) else {
        panic!("the diagram is not saved");
    };
    let saved = String::from_utf8(saved).unwrap();
    for kept in [
        "&lt;b&gt;Bold&lt;/b&gt; plain text",
        "By %owner%!",
        "owner=\"Maha\"",
        "exitX=0.25",
        "shape=vendor.thing",
        "spacingLeft=20",
        "background=\"#FF0000\"",
        "locked=1",
    ] {
        assert!(saved.contains(kept), "{kept} is not in {saved}");
    }
}

/// A diagram with one shape and one connector from a corner to another.
fn labelled(shape: &str, line: &str) -> (RosoomHarness, SceneTarget, SceneTarget) {
    let html = |text: &str| text.replace('<', "&lt;").replace('>', "&gt;");
    let cells = format!(
        r#"<mxCell id="n" value="{}" style="html=1;" vertex="1" parent="1"><mxGeometry x="40" y="20" width="200" height="120" as="geometry"/></mxCell>
        <mxCell id="e" value="{}" style="html=1;" edge="1" parent="1"><mxGeometry relative="1" as="geometry"><mxPoint x="20" y="200" as="sourcePoint"/><mxPoint x="320" y="200" as="targetPoint"/></mxGeometry></mxCell>"#,
        html(shape),
        html(line)
    );
    let xml = format!(
        r#"<mxfile><diagram name="Page">{}</diagram></mxfile>"#,
        model(&cells)
    );
    let mut h = RosoomHarness::ready();
    let opened = open_bytes(&mut h, xml.as_bytes());
    assert!(matches!(opened, Reply::Opened(_)), "{opened:?}");
    let page = h.inspect().pages.remove(0);
    let node = SceneTarget::Node {
        page: 0,
        node: page.nodes[0].id,
    };
    let edge = SceneTarget::Edge {
        page: 0,
        edge: page.edges[0].id,
    };
    (h, node, edge)
}

fn typed_in(
    target: SceneTarget,
    now: &str,
    (start, end): (usize, usize),
    text: &str,
    join: TypeJoin,
) -> TypedText {
    TypedText {
        place: TextPlace::On(target),
        base: text_sum(now),
        start: start as u32,
        end: end as u32,
        text: text.into(),
        rtl: None,
        join,
        steps: 1,
    }
}

fn state_after(reply: Reply) -> [u8; 32] {
    match reply {
        Reply::Applied { patch, .. } => patch.fingerprint,
        other => panic!("expected an applied edit, got {other:?}"),
    }
}

/// The engine numbers a list anew when a row goes. An edit sent before the shell knew that
/// was made to the text as it was typed, and goes on from there.
#[test]
fn typing_goes_on_while_the_engine_numbers_a_list_anew() {
    for [one, two, three] in [["One", "Two", "Three"], ["واحد", "اثنان", "ثلاثة"]] {
        let list = format!("<ol><li>{one}</li><li>{two}</li><li>{three}</li></ol>");
        let old = format!("1. {one}\n2. {two}\n3. {three}");
        let typed = format!("1. {one}\n3. {three}");
        let kept = format!("1. {one}\n2. {three}");
        let row = format!("1. {one}\n").len();
        let cut = |node| {
            let gone = (row, row + format!("2. {two}\n").len());
            typed_in(node, &old, gone, "", TypeJoin::New)
        };
        let more =
            |node, now: &str| typed_in(node, now, (now.len(), now.len()), "!", TypeJoin::Step);
        let (mut h, node, _) = labelled(&list, "");
        assert_eq!(h.inspect().pages[0].nodes[0].label, old);
        state_after(h.apply(1, SceneOp::Type(cut(node))));
        assert_eq!(h.inspect().pages[0].nodes[0].label, kept);
        let live = state_after(h.apply(2, SceneOp::Type(more(node, &typed))));
        assert_eq!(h.inspect().pages[0].nodes[0].label, format!("{kept}!"));
        let (_, Payload::Bytes(saved)) = h.send(Request::Export(LocalFormat::Drawio), None) else {
            panic!("the diagram is not saved");
        };
        let saved = String::from_utf8(saved).unwrap();
        let items = format!("&lt;li&gt;{one}&lt;/li&gt;&lt;li&gt;{three}!&lt;/li&gt;");
        assert!(saved.contains(&items), "{saved}");

        // Replayed, it ends the same.
        let (mut again, same, _) = labelled(&list, "");
        assert_eq!(same, node);
        state_after(again.apply(1, SceneOp::Type(cut(node))));
        let replayed = state_after(again.apply(2, SceneOp::Type(more(node, &typed))));
        assert_eq!(replayed, live);

        // What is typed where the row was is one run with its deletion, and the log can
        // have both as one change.
        let there = typed_in(node, &typed, (row, row), "x", TypeJoin::Run);
        let (mut each, ..) = labelled(&list, "");
        state_after(each.apply(1, SceneOp::Type(cut(node))));
        let last = state_after(each.apply(2, SceneOp::Type(there.clone())));
        let both = cut(node).then(&there).expect("one run");
        let (mut joined, ..) = labelled(&list, "");
        assert_eq!(state_after(joined.apply(1, SceneOp::Type(both))), last);

        // One Undo brings the old label back. The typed text is not there any more.
        h.apply(3, SceneOp::Undo);
        assert_eq!(h.inspect().pages[0].nodes[0].label, old);
        for (id, now) in [(4, typed.as_str()), (5, "something else")] {
            assert!(matches!(
                h.apply(id, SceneOp::Type(more(node, now))),
                Reply::Failed {
                    code: WebErrorCode::Conflict,
                    ..
                }
            ));
        }

        // The shape was moved in between.
        let (mut h, node, _) = labelled(&list, "");
        state_after(h.apply(1, SceneOp::Type(cut(node))));
        let delta = SceneDelta::new(10.0, 0.0).unwrap();
        state_after(h.apply(
            2,
            SceneOp::Move {
                target: node,
                delta,
            },
        ));
        state_after(h.apply(3, SceneOp::Type(more(node, &typed))));
        assert_eq!(h.inspect().pages[0].nodes[0].label, format!("{kept}!"));
    }
}

/// All of it is sent before the first answer: a row goes in one label, then another label
/// is typed in, and then the first one again.
#[test]
fn every_label_keeps_what_was_typed_before_the_answer() {
    let list = "<ol><li>One</li><li>Two</li><li>Three</li></ol>";
    let (old, typed, kept) = (
        "1. One\n2. Two\n3. Three",
        "1. One\n3. Three",
        "1. One\n2. Three",
    );
    let (mut h, node, edge) = labelled(list, list);
    let cut = |target| SceneOp::Type(typed_in(target, old, (7, 14), "", TypeJoin::New));
    let more = |target, now: &str| {
        let end = (now.len(), now.len());
        SceneOp::Type(typed_in(target, now, end, "!", TypeJoin::New))
    };
    state_after(h.apply(1, cut(node)));
    state_after(h.apply(2, cut(edge)));
    state_after(h.apply(3, more(node, typed)));
    state_after(h.apply(4, more(edge, typed)));
    let page = h.inspect().pages.remove(0);
    assert_eq!(page.nodes[0].label, format!("{kept}!"));
    assert_eq!(page.edges[0].label, format!("{kept}!"));
    // The edit after that one knows it as well.
    state_after(h.apply(5, more(node, &format!("{typed}!"))));
    assert_eq!(h.inspect().pages[0].nodes[0].label, format!("{kept}!!"));
}

/// How long the fingerprint takes on a page full of labelled connectors: it is made after
/// every edit. The number goes to the log of the check.
#[test]
fn the_fingerprint_of_thousands_of_labelled_connectors_is_measured() {
    use maktab_wasm::dispatch::EngineSession;
    use std::io::Write;
    const EDGES: usize = 4_000;
    let measure = |label: &str| {
        let nodes = (0..200).map(|i| cell(i, "n"));
        let edges = (0..EDGES).map(|i| edge(i, i % 200, (i + 1) % 200));
        let cells: String = nodes.chain(edges).collect();
        let cells = cells.replace(
            " edge=\"1\"",
            &format!(" value=\"{label}\" style=\"html=1;\" edge=\"1\""),
        );
        let xml = format!(
            r#"<mxfile><diagram name="Big">{}</diagram></mxfile>"#,
            model(&cells)
        );
        let mut session = RosoomSession::default();
        session
            .open(LocalFormat::Drawio, xml.as_bytes())
            .expect("it opens");
        let first = session.fingerprint();
        let mut times: Vec<_> = (0..9)
            .map(|_| {
                let start = std::time::Instant::now();
                assert_eq!(session.fingerprint(), first);
                start.elapsed()
            })
            .collect();
        times.sort_unstable();
        let labels = match session.scene_inspect().expect("a summary") {
            SceneReply::Diagram(summary) => summary.pages[0].edges[0].label.clone(),
            other => panic!("expected a diagram, got {other:?}"),
        };
        (times[4], labels)
    };
    let (bare, none) = measure("");
    let (labelled, some) = measure("&lt;b&gt;Step&lt;/b&gt; one");
    assert_eq!((none.as_str(), some.as_str()), ("", "Step one"));
    // Written past the test's own output, which is shown only when it fails.
    let _ = writeln!(
        std::io::stderr(),
        "fingerprint of {EDGES} connectors: {bare:?} without labels, {labelled:?} with"
    );
}

/// The same letters with another formatting are another state, also on a connector: a
/// replay that ends there is noticed.
#[test]
fn the_formatting_of_a_connector_label_counts_in_the_fingerprint() {
    let label = "Bold plain";
    let end = (label.len(), label.len());
    let start = || {
        let (h, _, edge) = labelled("Shape", "<b>Bold</b> plain");
        (h, edge)
    };
    let (mut kept, edge) = start();
    assert_eq!(kept.inspect().pages[0].edges[0].label, label);
    let longer = typed_in(edge, label, end, "!", TypeJoin::New);
    let shorter = typed_in(
        edge,
        "Bold plain!",
        (label.len(), label.len() + 1),
        "",
        TypeJoin::New,
    );
    state_after(kept.apply(1, SceneOp::Type(longer.clone())));
    let kept_state = state_after(kept.apply(2, SceneOp::Type(shorter.clone())));

    let (mut again, _) = start();
    state_after(again.apply(1, SceneOp::Type(longer)));
    assert_eq!(
        state_after(again.apply(2, SceneOp::Type(shorter))),
        kept_state
    );

    let (mut plain, _) = start();
    let wipe = typed_in(edge, label, (0, label.len()), "", TypeJoin::New);
    state_after(plain.apply(1, SceneOp::Type(wipe)));
    let anew = typed_in(edge, "", (0, 0), label, TypeJoin::New);
    let plain_state = state_after(plain.apply(2, SceneOp::Type(anew)));
    let letters = |h: &mut RosoomHarness| h.inspect().pages[0].edges[0].label.clone();
    assert_eq!(letters(&mut kept), letters(&mut plain));
    assert_ne!(plain_state, kept_state, "one is bold, the other is not");

    // Joined in the log or letter by letter, a visit ends the same.
    let (mut each, _) = start();
    let (mut joined, _) = start();
    let first = typed_in(edge, label, (4, 4), "er", TypeJoin::New);
    let next = typed_in(edge, "Bolder plain", (3, 8), "x", TypeJoin::Run);
    state_after(each.apply(1, SceneOp::Type(first.clone())));
    let last = state_after(each.apply(2, SceneOp::Type(next.clone())));
    let both = first.then(&next).expect("one run");
    assert_eq!(state_after(joined.apply(1, SceneOp::Type(both))), last);
}

/// An edit that costs a label its formatting is told before the file is written.
#[test]
fn a_save_says_when_an_edit_cost_a_label_its_formatting() {
    let losses = |h: &mut RosoomHarness, rtl| match h
        .send(Request::Scene(SceneRequest::Losses { rtl }), None)
        .0
    {
        Reply::Scene(SceneReply::Losses(losses)) => losses,
        other => panic!("expected losses, got {other:?}"),
    };
    for [first, second] in [["To do", "One"], ["المهام", "واحد"]] {
        let html = format!("<b>{first}</b><hr>{second}");
        let (mut h, node, _) = labelled(&html, "");
        let label = h.inspect().pages[0].nodes[0].label.clone();
        assert_eq!(label, format!("{first}\n{second}"));
        assert_eq!(losses(&mut h, false), "");
        // A letter more keeps the line between the two.
        let end = (label.len(), label.len());
        let more = typed_in(node, &label, end, "!", TypeJoin::New);
        state_after(h.apply(1, SceneOp::Type(more)));
        assert_eq!(losses(&mut h, false), "");
        state_after(h.apply(2, SceneOp::Undo));
        // As one row they have no place for it.
        let gap = (first.len(), first.len() + 1);
        let joined = typed_in(node, &label, gap, " ", TypeJoin::New);
        state_after(h.apply(3, SceneOp::Type(joined)));
        assert_eq!(
            losses(&mut h, false),
            "• Part of the formatting of the text you edited"
        );
        assert_eq!(losses(&mut h, true), "• جزء من تنسيق النص الذي عدّلته");
        state_after(h.apply(4, SceneOp::Undo));
        assert_eq!(losses(&mut h, false), "", "it is back");
    }

    // What a saved file is without already is not told again. Another label is.
    let shape = |id: &str, y: u32| {
        format!(
            r#"<mxCell id="{id}" value="&lt;b&gt;To do&lt;/b&gt;&lt;hr&gt;One" style="html=1;" vertex="1" parent="1"><mxGeometry x="40" y="{y}" width="200" height="80" as="geometry"/></mxCell>"#
        )
    };
    let page = model(&[shape("a", 20), shape("b", 120)].concat());
    let xml = format!(r#"<mxfile><diagram name="Page">{page}</diagram></mxfile>"#);
    let mut h = RosoomHarness::ready();
    let opened = open_bytes(&mut h, xml.as_bytes());
    assert!(matches!(opened, Reply::Opened(_)), "{opened:?}");
    let nodes: Vec<u64> = h.inspect().pages[0].nodes.iter().map(|n| n.id).collect();
    let join = |i: usize| {
        let node = SceneTarget::Node {
            page: 0,
            node: nodes[i],
        };
        SceneOp::Type(typed_in(node, "To do\nOne", (5, 6), " ", TypeJoin::New))
    };
    let save = |h: &mut RosoomHarness, format| {
        let (reply, payload) = h.send(Request::Export(format), None);
        assert!(matches!(payload, Payload::Bytes(_)), "{reply:?}");
    };
    state_after(h.apply(1, join(0)));
    assert_ne!(losses(&mut h, false), "");
    save(&mut h, LocalFormat::Svg);
    assert_ne!(losses(&mut h, false), "", "a picture is not the saved file");
    save(&mut h, LocalFormat::Drawio);
    assert_eq!(losses(&mut h, false), "");
    state_after(h.apply(2, join(1)));
    assert_ne!(losses(&mut h, false), "", "the second label");
    save(&mut h, LocalFormat::Drawio);
    assert_eq!(losses(&mut h, false), "");
    state_after(h.apply(3, SceneOp::Undo));
    assert_eq!(
        losses(&mut h, false),
        "",
        "only the first is left, and known"
    );
    save(&mut h, LocalFormat::Drawio);
    state_after(h.apply(4, join(1)));
    assert_ne!(losses(&mut h, true), "", "the file had it again");
    let target = SceneTarget::Node {
        page: 0,
        node: nodes[1],
    };
    state_after(h.apply(5, SceneOp::DeleteTarget { target }));
    assert_eq!(
        losses(&mut h, true),
        "",
        "it is gone, and so is what it lost"
    );
}

/// The colour of `word` as the engine draws it.
fn drawn_in(items: &[rosoom_core::Item], word: &str) -> Option<[u8; 4]> {
    items.iter().find_map(|item| match item {
        rosoom_core::Item::Text(text) if text.text == word => {
            let own = text.runs.first().and_then(|run| run.color);
            Some(own.unwrap_or(text.color))
        }
        rosoom_core::Item::Group { items, .. } => drawn_in(items, word),
        _ => None,
    })
}

#[test]
fn letters_are_typed_in_the_colour_they_are_drawn_in() {
    const BLACK: [u8; 4] = [0, 0, 0, 255];
    const WHITE: [u8; 4] = [255; 4];
    // The words, with their colours on a light page and on a dark one.
    let words = [
        ("Free", BLACK, WHITE),
        ("حر", BLACK, WHITE),
        // These have a shape behind them, their own or another one.
        ("Night", WHITE, WHITE),
        ("Clear", BLACK, WHITE),
        ("Card", BLACK, BLACK),
        ("On the card", BLACK, BLACK),
        // These have a colour of their own.
        ("Named", [0x23, 0x39, 0x52, 255], [0x23, 0x39, 0x52, 255]),
        ("Red", [0xCC, 0, 0, 255], [0xCC, 0, 0, 255]),
        ("Black", BLACK, BLACK),
        ("Revise", BLACK, WHITE),
    ];
    let shape = |word: &str, style: &str, [x, y, w, h]: [i32; 4]| {
        format!(
            r#"<mxCell id="{x}.{y}" value="{word}" style="{style}" vertex="1" parent="1"><mxGeometry x="{x}" y="{y}" width="{w}" height="{h}" as="geometry"/></mxCell>"#
        )
    };
    let red = "&lt;font color=&quot;#CC0000&quot;&gt;Red&lt;/font&gt;";
    let black = "&lt;font color=&quot;#000000&quot;&gt;Black&lt;/font&gt;";
    let cells = [
        shape("Free", "text;html=0;", [20, 20, 100, 30]),
        shape("حر", "text;html=0;", [140, 20, 100, 30]),
        shape("Night", "html=0;fillColor=#102030;", [260, 20, 100, 40]),
        shape("Clear", "html=0;fillColor=none;", [380, 20, 100, 40]),
        shape("Card", "html=0;fillColor=#FFF2CC;verticalAlign=top;", [20, 80, 200, 100]),
        shape("On the card", "text;html=0;", [40, 130, 120, 30]),
        shape("Named", "text;html=0;fontColor=#233952;", [260, 80, 100, 30]),
        shape(red, "text;html=1;", [260, 120, 100, 30]),
        shape(black, "text;html=1;", [260, 160, 100, 30]),
        r##"<mxCell id="line" value="Revise" style="curved=1;html=0;strokeColor=#698EFF;rosoomAutoCurve=1;" edge="1" parent="1"><mxGeometry relative="1" as="geometry"><mxPoint x="20" y="230" as="sourcePoint"/><mxPoint x="360" y="230" as="targetPoint"/></mxGeometry></mxCell>"##.to_owned(),
    ]
    .concat();
    for (background, dark) in [("", false), ("#FFFFFF", false), ("#1C1F24", true)] {
        let mut model = model(&cells);
        if !background.is_empty() {
            let with = format!("<mxGraphModel background=\"{background}\"");
            model = model.replacen("<mxGraphModel", &with, 1);
        }
        let xml = format!(r#"<mxfile><diagram name="Ink">{model}</diagram></mxfile>"#);
        let drawn = rosoom_core::parse(xml.as_bytes()).expect("a diagram");
        let mut h = RosoomHarness::ready();
        assert!(matches!(
            open_bytes(&mut h, xml.as_bytes()),
            Reply::Opened(_)
        ));
        let page = h.inspect().pages.remove(0);
        let nodes = page.nodes.iter().map(|node| SceneTarget::Node {
            page: 0,
            node: node.id,
        });
        let edges = page.edges.iter().map(|edge| SceneTarget::Edge {
            page: 0,
            edge: edge.id,
        });
        let targets: Vec<_> = nodes.chain(edges).collect();
        assert_eq!(targets.len(), words.len());
        for (target, (word, on_light, on_dark)) in targets.into_iter().zip(words) {
            let ink = if dark { on_dark } else { on_light };
            if let SceneTarget::Node { node, .. } = target {
                let look = page.nodes.iter().find(|n| n.id == node).unwrap().look;
                assert_eq!(look.color, ink[..3], "{word} shown on {background:?}");
            }
            let style = label_style(&mut h, Some(target)).expect("a style");
            assert_eq!(style.color, ink, "{word} typed on {background:?}");
            let there = drawn_in(&drawn.pages[0].items, word);
            assert_eq!(there, Some(ink), "{word} drawn on {background:?}");
        }
    }
}

/// The preview, worker summary and typing overlay agree before and after a fill
/// is removed. Black chosen by the author stays black until automatic ink is restored.
#[test]
fn automatic_ink_tracks_the_fill_and_the_paper_under_it() {
    const BLACK: [u8; 3] = [0; 3];
    const WHITE: [u8; 3] = [255; 3];
    for (background, paper_ink) in [("#ffffff", BLACK), ("#1c1f24", WHITE)] {
        let xml = model(&cell(0, "Ink")).replacen(
            "<mxGraphModel ",
            &format!("<mxGraphModel background=\"{background}\" "),
            1,
        );
        let mut h = open_to_edit(&xml);
        let node = h.inspect().pages.remove(0).nodes.remove(0);
        let target = SceneTarget::Node {
            page: 0,
            node: node.id,
        };
        let mut look = node.look;
        assert!(look.auto_color);
        for (id, (change, ink)) in [
            (LookChange::Fill(Some([1, 2, 3])), WHITE),
            (LookChange::Fill(Some([116; 3])), WHITE),
            (LookChange::Fill(Some([117; 3])), BLACK),
            (LookChange::Fill(Some([0, 0, 255])), WHITE),
            (LookChange::Fill(Some([255, 0, 0])), BLACK),
            (LookChange::Fill(None), paper_ink),
            (LookChange::Color(BLACK), BLACK),
            (LookChange::Fill(Some([1, 2, 3])), BLACK),
            (LookChange::AutoColor, WHITE),
            (LookChange::Fill(None), paper_ink),
        ]
        .into_iter()
        .enumerate()
        {
            let preview = look.with(&change);
            assert_eq!(preview.color, ink, "{background} {change:?}");
            state_after(h.apply(id as u8 + 1, SceneOp::Format { target, change }));
            look = h.inspect().pages[0].nodes[0].look;
            assert_eq!(look, preview);
            let style = label_style(&mut h, Some(target)).unwrap();
            assert_eq!(style.color[..3], ink);
            assert!(label_style(&mut h, None).is_none());
        }
    }
}

/// The formatting of a label depends on every change of its text, so a visit joined in
/// the log has to end with the same formatting as its letters did one by one.
#[test]
fn a_visit_in_a_formatted_label_replays_to_the_same_diagram() {
    let fingerprint = |reply: Reply| match reply {
        Reply::Applied { patch, .. } => patch.fingerprint,
        other => panic!("expected an applied edit, got {other:?}"),
    };
    let (mut each, mut joined) = (rich_diagram(), rich_diagram());
    let target = SceneTarget::Node {
        page: 0,
        node: each.inspect().pages[0].nodes[0].id,
    };
    let mut now = "Bold plain".to_owned();
    let mut visit: Option<TypedText> = None;
    let mut last = [0; 32];
    // At the end of the bold word, back into it, and on into the plain one. Each change
    // touches the one before it, as those of a run do.
    for (i, (start, end, text)) in [(4, 4, "er"), (2, 6, ""), (2, 3, "x\ny"), (5, 7, "")]
        .into_iter()
        .enumerate()
    {
        let edit = TypedText {
            place: TextPlace::On(target),
            base: text_sum(&now),
            start,
            end,
            text: text.into(),
            rtl: None,
            join: if i == 0 { TypeJoin::New } else { TypeJoin::Run },
            steps: 1,
        };
        now = edit.apply(&now).unwrap();
        last = fingerprint(each.apply(1 + i as u8, SceneOp::Type(edit.clone())));
        visit = Some(match visit {
            Some(visit) => visit.then(&edit).expect("one run"),
            None => edit,
        });
    }
    let visit = SceneOp::Type(visit.unwrap());
    assert_eq!(fingerprint(joined.apply(1, visit)), last);
    assert_eq!(now, "Box\nyain");

    // A change somewhere else in the label is an entry of its own in the log, and still
    // belongs to the undo step of the visit.
    let step = TypedText {
        place: TextPlace::On(target),
        base: text_sum(&now),
        start: 0,
        end: 1,
        text: "F".into(),
        rtl: None,
        join: TypeJoin::Step,
        steps: 1,
    };
    now = step.apply(&now).unwrap();
    let step = SceneOp::Type(step);
    let state = fingerprint(each.apply(10, step.clone()));
    assert_eq!(fingerprint(joined.apply(10, step)), state);
    for (id, op, label) in [
        (20, SceneOp::Undo, "Bold plain"),
        (21, SceneOp::Redo, now.as_str()),
    ] {
        let state = fingerprint(each.apply(id, op.clone()));
        assert_eq!(fingerprint(joined.apply(id, op)), state);
        assert_eq!(joined.inspect().pages[0].nodes[0].label, label);
    }
}

/// Three shapes with a curved, dashed connector that has a text and two kinds of ends, and
/// a line across it that jumps over it.
fn wired_diagram() -> String {
    let shape = |id: &str, text: &str, x: i32, y: i32| {
        format!(
            r#"<mxCell id="{id}" value="{text}" style="rounded=1;html=1;fillColor=#dae8fc;" vertex="1" parent="1"><mxGeometry x="{x}" y="{y}" width="80" height="40" as="geometry"/></mxCell>"#
        )
    };
    let cells = [
        shape("a", "مرحبا A", 10, 20),
        shape("b", "ب 2", 200, 20),
        shape("c", "Third", 110, 150),
        r##"<mxCell id="ab" value="نص" style="curved=1;dashed=1;strokeWidth=3;strokeColor=#d6336c;startArrow=oval;endArrow=classic;html=1;" edge="1" source="a" target="b" parent="1"><mxGeometry relative="1" as="geometry"/></mxCell>"##.to_owned(),
        r##"<mxCell id="x" value="" style="jumpStyle=arc;strokeColor=#2f9e44;html=1;" edge="1" parent="1"><mxGeometry relative="1" as="geometry"><mxPoint x="150" y="5" as="sourcePoint"/><mxPoint x="150" y="130" as="targetPoint"/></mxGeometry></mxCell>"##.to_owned(),
    ]
    .concat();
    format!(
        r#"<mxfile><diagram name="Wired">{}</diagram></mxfile>"#,
        model(&cells)
    )
}

/// The page as it would be after `trial`, asked for by a page that knows revision `rev`.
fn tried_pixels(h: &mut RosoomHarness, rev: u32, trial: SceneTrial) -> Result<Vec<u8>, Box<Reply>> {
    let request = Request::Scene(SceneRequest::RenderPage {
        page: 0,
        x: 0,
        y: 0,
        w: 400,
        h: 260,
        scale: Viewport::UNIT_SCALE,
        font_epoch: 1,
        trial: Some(Box::new(trial)),
    });
    match h.send_at(rev, request, None) {
        (Reply::Frame(meta), Payload::Bytes(pixels)) => {
            h.release(meta.lease);
            Ok(pixels)
        }
        (reply, _) => Err(Box::new(reply)),
    }
}

/// While something is dragged the page is the one that is there after letting go, to the
/// last pixel, and the document does not know of it.
#[test]
fn a_drag_is_drawn_as_it_will_be_and_leaves_no_trace() {
    let mut h = open_to_edit(&wired_diagram());
    let ids: Vec<u64> = h.inspect().pages[0].nodes.iter().map(|n| n.id).collect();
    let target = |i: usize| SceneTarget::Node {
        page: 0,
        node: ids[i],
    };
    let port = |i: usize, port| PortRef {
        page: 0,
        node: ids[i],
        port,
    };
    let rest = page_pixels(&mut h);
    let ops = [
        SceneOp::Move {
            target: target(0),
            delta: SceneDelta::new(25.0, 95.0).unwrap(),
        },
        SceneOp::Resize {
            target: target(1),
            bounds: SceneRect::new(180.0, 40.0, 130.0, 90.0).unwrap(),
        },
        SceneOp::Rotate {
            target: target(0),
            angle: SceneAngle::new(35.0).unwrap(),
        },
        SceneOp::Connect {
            from: port(2, ScenePort::East),
            to: port(1, ScenePort::South),
            route: LineRoute::Curved,
            label: String::new(),
        },
    ];
    let mut id = 0;
    let mut apply = |h: &mut RosoomHarness, op| {
        id += 1;
        let reply = h.apply(id, op);
        assert!(matches!(reply, Reply::Applied { .. }), "{reply:?}");
    };
    for op in ops {
        let name = op.action_name();
        let rev = h.dispatcher.rev();
        let (before, state) = (h.inspect(), h.dispatcher.document().fingerprint());
        let tried = tried_pixels(&mut h, rev, SceneTrial::Edit(op.clone())).expect(name);
        assert!(tried != rest, "{name}: something is to be seen");
        assert_eq!(h.inspect(), before, "{name}");
        assert_eq!(h.dispatcher.document().fingerprint(), state, "{name}");
        assert!(page_pixels(&mut h) == rest, "{name}: the page is as it was");

        apply(&mut h, op.clone());
        assert!(page_pixels(&mut h) == tried, "{name}: it is what was shown");
        // Asked for before the edit and drawn after it, it would be made twice.
        assert!(
            matches!(
                tried_pixels(&mut h, rev, SceneTrial::Edit(op)).map_err(|reply| *reply),
                Err(Reply::Failed {
                    code: WebErrorCode::Conflict,
                    ..
                })
            ),
            "{name}"
        );
        apply(&mut h, SceneOp::Undo);
        assert!(page_pixels(&mut h) == rest, "{name}: undone");
    }

    // A new connector that has not reached another shape ends at the pointer.
    let line = |x, y| SceneTrial::Line {
        from: port(2, ScenePort::East),
        to: ScenePoint::new(x, y).unwrap(),
    };
    let rev = h.dispatcher.rev();
    let near = tried_pixels(&mut h, rev, line(230.0, 170.0)).unwrap();
    let far = tried_pixels(&mut h, rev, line(330.0, 230.0)).unwrap();
    assert!(near != rest && far != rest && near != far);
    // What cannot be done is refused, and nothing is left of it either.
    let missing = SceneOp::Move {
        target: SceneTarget::Node {
            page: 0,
            node: 9_999,
        },
        delta: SceneDelta::new(5.0, 5.0).unwrap(),
    };
    assert!(tried_pixels(&mut h, rev, SceneTrial::Edit(missing)).is_err());
    assert!(page_pixels(&mut h) == rest);
}

type DiagramShell = Shell<RosoomSession, RosoomEditorState>;

/// What the page does after each change of the editor.
fn show_drag(shell: &mut DiagramShell) {
    let trial = shell.editor.trial();
    let mut actions = shell.sup.scene_try(trial);
    actions.extend(shell.sup.scene_line(shell.editor.line_ask()));
    shell.perform(actions);
}

fn drag_to(shell: &mut DiagramShell, x: f32, y: f32) {
    let free = DragInput {
        shift: false,
        alt: true,
        ctrl: false,
        grid: 0.0,
        threshold: 0.0,
    };
    let at = ScenePoint::new(x, y).unwrap();
    shell.editor.update_drag(at, free).unwrap();
    show_drag(shell);
}

fn let_go_of_it(shell: &mut DiagramShell) {
    let op = shell.editor.finish_drag().unwrap().expect("an edit");
    shell.edit(op);
    show_drag(shell);
}

#[test]
fn the_last_place_of_a_drag_is_always_drawn_and_nothing_jumps_back() {
    let source = DocSource::Bytes {
        format: LocalFormat::Drawio,
        bytes: wired_diagram().into_bytes().into(),
    };
    let mut shell = DiagramShell::open(WebEngine::Rosoom, RosoomEditorState::default(), source);
    let nodes = &shell.editor.active_page_summary().expect("the page").nodes;
    let [a, b] = [0, 1].map(|i| SceneTarget::Node {
        page: 0,
        node: nodes[i].id,
    });
    let press = |shell: &mut DiagramShell, target, x, y| {
        let at = ScenePoint::new(x, y).unwrap();
        shell.editor.begin_drag(target, at, None).unwrap();
        show_drag(shell);
    };
    let rest = shell.screens.last().expect("a page").clone();

    // The worker is slower than the hand: it gets the first place and the last one.
    press(&mut shell, a, 40.0, 40.0);
    shell.hold = true;
    let drawn = shell.screens.len();
    for step in 1..=20_u8 {
        let step = f32::from(step);
        drag_to(&mut shell, 40.0 + step, 40.0 + 4.0 * step);
    }
    shell.let_go();
    assert_eq!(shell.screens.len(), drawn + 2);
    let dragged = shell.screens.last().unwrap().clone();
    assert!(dragged != rest);
    assert_eq!(shell.sup.rev(), 0, "nothing is changed yet");
    assert!(shell.sup.journal().is_empty() && shell.sup.is_settled());

    // It is let go while the worker is still busy with a place before.
    shell.hold = true;
    drag_to(&mut shell, 70.0, 100.0);
    drag_to(&mut shell, 60.0, 120.0);
    let_go_of_it(&mut shell);
    shell.let_go();
    assert_eq!((shell.sup.rev(), shell.sup.journal().len()), (1, 1));
    assert!(shell.screens[drawn..].iter().all(|seen| *seen != rest));
    let landed = shell.screens.last().unwrap().clone();
    assert!(
        landed == dragged,
        "the place it was let go at was drawn before"
    );

    // Given up: the picture that is still on its way is not shown.
    press(&mut shell, a, 60.0, 120.0);
    drag_to(&mut shell, 30.0, 130.0);
    shell.hold = true;
    let drawn = shell.screens.len();
    drag_to(&mut shell, 20.0, 140.0);
    shell.editor.cancel_drag();
    show_drag(&mut shell);
    shell.let_go();
    assert_eq!(shell.screens.len(), drawn + 1);
    assert!(*shell.screens.last().unwrap() == landed);
    assert_eq!(shell.sup.rev(), 1);

    // The worker breaks in the middle of a drag.
    press(&mut shell, a, 60.0, 120.0);
    drag_to(&mut shell, 30.0, 130.0);
    shell.hold = true;
    drag_to(&mut shell, 20.0, 140.0);
    shell.break_worker();
    show_drag(&mut shell);
    assert!(*shell.screens.last().unwrap() == landed);
    assert_eq!((shell.sup.rev(), shell.sup.journal().len()), (1, 1));

    // The next shape is dragged before the document has the drag before.
    press(&mut shell, a, 60.0, 120.0);
    shell.hold = true;
    let drawn = shell.screens.len();
    drag_to(&mut shell, 40.0, 170.0);
    let_go_of_it(&mut shell);
    press(&mut shell, b, 240.0, 40.0);
    drag_to(&mut shell, 250.0, 60.0);
    drag_to(&mut shell, 260.0, 90.0);
    shell.let_go();
    let both = shell.screens.last().unwrap().clone();
    assert!(shell.screens[drawn..].iter().all(|seen| *seen != landed));
    let_go_of_it(&mut shell);
    assert_eq!(shell.sup.rev(), 3);
    assert!(*shell.screens.last().unwrap() == both);
}

/// The parts a resting diagram is put together from on a 4K and an 8K screen are one
/// picture: where they meet, lines, arrows and letters go on without a step.
#[test]
fn the_parts_of_a_sharp_picture_meet_without_a_step() {
    let mut h = open_to_edit(&wired_diagram());
    let mut part = |view: Viewport| {
        let request = SceneRequest::RenderTile {
            page: 0,
            view,
            picture: 1,
        };
        match h.send(Request::Scene(request), None) {
            (Reply::Frame(meta), Payload::Bytes(pixels)) => {
                h.release(meta.lease);
                assert!(!meta.partial);
                assert_eq!(
                    (meta.x, meta.y, meta.w, meta.h),
                    (view.x, view.y, view.w, view.h)
                );
                pixels
            }
            (reply, _) => panic!("no picture: {reply:?}"),
        }
    };
    let mut same = |parts: &[Viewport], whole: Viewport| {
        let expected = part(whole);
        let mut colors = 0;
        let mut seen = 0;
        for tile in parts {
            let pixels = part(*tile);
            let (left, right) = (
                tile.x.max(whole.x),
                (tile.x + tile.w as i32).min(whole.x + whole.w as i32),
            );
            let (top, bottom) = (
                tile.y.max(whole.y),
                (tile.y + tile.h as i32).min(whole.y + whole.h as i32),
            );
            if left >= right {
                continue;
            }
            for y in top..bottom {
                let row = |of: &Viewport| {
                    let start = (y - of.y) as usize * of.w as usize + (left - of.x) as usize;
                    start * 4..(start + (right - left) as usize) * 4
                };
                let (one, other) = (&pixels[row(tile)], &expected[row(&whole)]);
                assert!(
                    one == other,
                    "row {y} of {tile:?} is another one in {whole:?}"
                );
                colors += one
                    .as_chunks::<4>()
                    .0
                    .windows(2)
                    .filter(|p| p[0] != p[1])
                    .count();
                seen += one.len();
            }
        }
        assert_eq!(seen, expected.len(), "all of it was compared");
        assert!(colors > 500, "something is drawn there: {colors}");
    };
    // The middle of a word, with a line through it, is where four parts meet.
    let screen = |w: u32, h: u32, scale: f64, meet: (i32, i32)| Viewport {
        x: (150.0 * scale) as i32 - meet.0,
        y: (170.0 * scale) as i32 - meet.1,
        w,
        h,
        scale: (scale * f64::from(Viewport::UNIT_SCALE)) as u32,
        font_epoch: 1,
    };
    let view = screen(3840, 2160, 9.6, (1920, 1440));
    let parts = maktab_web::compositor::plan_grid(view);
    assert_eq!(parts.len(), 6);
    // Cut elsewhere, so that each edge of the parts is in the middle of a picture.
    for (top, h) in [(0, 500), (500, 700), (1200, 960)] {
        let y = view.y + top;
        same(&parts, Viewport { y, h, ..view });
    }
    let view = screen(7680, 4320, 19.2, (3840, 2592));
    let around = Viewport {
        x: view.x + 3840 - 400,
        y: view.y + 2592 - 400,
        w: 800,
        h: 800,
        ..view
    };
    let meets = |at: i32, len: u32, from: i32| at == from || at + len as i32 == from;
    let parts: Vec<Viewport> = maktab_web::compositor::plan_grid(view)
        .into_iter()
        .filter(|t| meets(t.x, t.w, view.x + 3840) && meets(t.y, t.h, view.y + 2592))
        .collect();
    assert_eq!(parts.len(), 4);
    same(&parts, around);
}

/// The parts of a sharp picture are drawn from one prepared page. It is never an old one,
/// even when no other picture comes between.
#[test]
fn the_parts_of_a_sharp_picture_are_of_the_page_as_it_is() {
    let part = |h: &mut RosoomHarness| {
        let view = Viewport {
            x: 0,
            y: 0,
            w: 800,
            h: 520,
            scale: 2 * Viewport::UNIT_SCALE,
            font_epoch: 1,
        };
        let request = SceneRequest::RenderTile {
            page: 0,
            view,
            picture: 1,
        };
        match h.send(Request::Scene(request), None) {
            (Reply::Frame(meta), Payload::Bytes(pixels)) => {
                h.release(meta.lease);
                pixels
            }
            (reply, _) => panic!("no picture: {reply:?}"),
        }
    };
    let mut h = open_to_edit(&wired_diagram());
    let first = part(&mut h);
    assert!(part(&mut h) == first, "again from the prepared page");
    let target = h.inspect().pages[0].nodes[2].id;
    let target = SceneTarget::Node {
        page: 0,
        node: target,
    };
    let move_it = SceneOp::Move {
        target,
        delta: SceneDelta::new(20.0, 10.0).unwrap(),
    };
    h.apply(1, move_it);
    let moved = part(&mut h);
    assert!(moved != first);
    // The shell shows the text itself now, and then no more.
    h.send(Request::Scene(SceneRequest::EditText(Some(target))), None);
    let bare = part(&mut h);
    assert!(bare != moved);
    h.send(Request::Scene(SceneRequest::EditText(None)), None);
    assert!(part(&mut h) == moved);
    h.apply(2, SceneOp::Undo);
    assert!(part(&mut h) == first);
}

/// The same with a picture of pixels, one of lines, one that is not shown, a dashed shape, and
/// connectors between them: a straight dashed one, one with round corners and a curved one. Over
/// them is a shape that is half clear. draw.io's shadows are not drawn by the engine; one is asked
/// for, for the day it does.
fn varied_diagram() -> String {
    const PIXELS: &str = "iVBORw0KGgoAAAANSUhEUgAAAAwAAAAMCAYAAABWdVznAAAA5klEQVR42hXOQREAMQgEwRMREYhABCIQgQhEIAIRiIgXbvLqqv3Mft8ncb4JQUVDx/hk85stbBy8+H1n4hwJQUVDP7JxZhMLGwcvEqAgFFDRRNZllmETCxsHr7yCUlAKqCprOusYmFjYOHj1FYyCUTBZtVlDR1KbWNg4eO0VnILLis8qGjoGJhY2Dl5/hZA9McupVTR0DEwsbOTD3niFnD1JARUNHQMTCxsHb75CUSgKqGjoGJhY2Dh46xWaQlNARUPHwMTCxsHbrzAUhgIqGjoGJhY2Dt55hUvhUkBFQ8fAxMLGwYs/xGdDrSgAZ08AAAAASUVORK5CYII=";
    /// With a dashed line, which the engine refuses: it draws its hatched frame for a picture.
    const REFUSED: &str = "PHN2ZyB4bWxucz0iaHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmciIHZpZXdCb3g9IjAgMCAyNCAyNCI+PGNpcmNsZSBjeD0iMTIiIGN5PSIxMiIgcj0iOS41IiBmaWxsPSIjZmZmM2JmIiBzdHJva2U9IiNlODU5MGMiIHN0cm9rZS13aWR0aD0iMS4zIiBzdHJva2UtZGFzaGFycmF5PSIzIDIiLz48cGF0aCBkPSJNNSAxN0M5IDMgMTUgMjEgMTkgNyIgZmlsbD0ibm9uZSIgc3Ryb2tlPSIjMTg2NGFiIi8+PC9zdmc+";
    const LINES: &str = "PHN2ZyB4bWxucz0iaHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmciIHZpZXdCb3g9IjAgMCAyNCAyNCI+PGNpcmNsZSBjeD0iMTIiIGN5PSIxMiIgcj0iOS41IiBmaWxsPSIjZmZmM2JmIiBzdHJva2U9IiNlODU5MGMiIHN0cm9rZS13aWR0aD0iMS4zIi8+PHBhdGggZD0iTTUgMTdDOSAzIDE1IDIxIDE5IDciIGZpbGw9Im5vbmUiIHN0cm9rZT0iIzE4NjRhYiIvPjwvc3ZnPg==";
    let shape = |id: &str, style: &str, x: i32, y: i32| {
        format!(
            r#"<mxCell id="{id}" value="" style="{style}" vertex="1" parent="1"><mxGeometry x="{x}" y="{y}" width="44" height="36" as="geometry"/></mxCell>"#
        )
    };
    let line = |id: &str, style: &str, from: &str, to: &str| {
        format!(
            r#"<mxCell id="{id}" value="" style="{style}html=1;" edge="1" source="{from}" target="{to}" parent="1"><mxGeometry relative="1" as="geometry"/></mxCell>"#
        )
    };
    let cells = [
        shape(
            "p",
            &format!("shape=image;image=data:image/png,{PIXELS};"),
            15,
            90,
        ),
        shape(
            "v",
            &format!("shape=image;image=data:image/svg+xml,{REFUSED};"),
            235,
            90,
        ),
        shape(
            "d",
            "ellipse;dashed=1;shadow=1;fillColor=#ffe3e3;strokeColor=#c92a2a;",
            20,
            145,
        ),
        line(
            "pv",
            "dashed=1;edgeStyle=none;strokeColor=#5f3dc4;endArrow=open;",
            "p",
            "v",
        ),
        line(
            "dv",
            "rounded=1;edgeStyle=orthogonalEdgeStyle;strokeWidth=2;",
            "d",
            "v",
        ),
        line(
            "dc",
            "curved=1;dashed=1;dashPattern=1 3;endArrow=diamond;",
            "d",
            "c",
        ),
        shape(
            "t",
            "rounded=1;opacity=45;strokeWidth=3;fillColor=#ffd43b;strokeColor=#1864ab;",
            128,
            24,
        ),
        shape(
            "s",
            &format!("shape=image;image=data:image/svg+xml,{LINES};"),
            60,
            88,
        ),
    ]
    .concat();
    wired_diagram().replace("</root>", &format!("{cells}</root>"))
}

/// All of a sharp picture, drawn anew.
fn sharp_pixels(h: &mut RosoomHarness, view: Viewport, picture: u32) -> Vec<u8> {
    let request = SceneRequest::RenderTile {
        page: 0,
        view,
        picture,
    };
    match h.send(Request::Scene(request), None) {
        (Reply::Frame(meta), Payload::Bytes(pixels)) => {
            h.release(meta.lease);
            pixels
        }
        (reply, _) => panic!("no picture: {reply:?}"),
    }
}

std::thread_local! {
    /// What the clock shows next, and how much later it is each time somebody looks at it.
    static CLOCK: std::cell::Cell<(u64, u64)> = const { std::cell::Cell::new((1_000, 0)) };
}

fn test_clock() -> u64 {
    CLOCK.with(|clock| {
        let (now, step) = clock.get();
        clock.set((now + step, step));
        now
    })
}

/// A step of a drag may take 150 ms, and what an edit changed 500 ms. The last canvas may be
/// begun just then. After that all of it is drawn again, and what changes next is drawn into that.
#[test]
fn what_takes_too_long_in_a_sharp_picture_is_given_up_for_a_new_one() {
    const VIEW: Viewport = Viewport {
        x: -40,
        y: -30,
        w: 1500,
        h: 1000,
        scale: 5 * Viewport::UNIT_SCALE,
        font_epoch: 1,
    };
    /// On how many canvases it draws, or `None` for all of it.
    fn redraw(h: &mut RosoomHarness, base: u32, trial: Option<SceneOp>, step: u64) -> Option<u64> {
        let ask = Redraw {
            page: 0,
            view: VIEW,
            base,
            picture: base + 1,
            trial: trial.map(|op| Box::new(SceneTrial::Edit(op))),
        };
        CLOCK.set((1_000, step));
        let answer = h.send(Request::Scene(SceneRequest::Redraw(Box::new(ask))), None);
        CLOCK.set((1_000, 0));
        let Reply::Scene(SceneReply::Redrawn(redrawn)) = answer.0 else {
            panic!("{:?}", answer.0);
        };
        let Redrawn { frame, areas } = redrawn?;
        h.release(frame.expect("something changed").lease);
        Some(canvases(&areas, h.dispatcher.limits().max_surface_px).len() as u64)
    }
    for (is_drag, limit) in [(true, 150), (false, 500)] {
        // A shape with a connector, which is changed or only dragged.
        let begin = || {
            let mut h = open_to_edit(&wired_diagram());
            h.dispatcher.set_clock(test_clock);
            let op = SceneOp::Move {
                target: SceneTarget::Node {
                    page: 0,
                    node: h.inspect().pages[0].nodes[0].id,
                },
                delta: SceneDelta::new(12.0, 30.0).unwrap(),
            };
            sharp_pixels(&mut h, VIEW, 1);
            if is_drag {
                return (h, Some(op));
            }
            assert!(matches!(h.apply(1, op), Reply::Applied { .. }));
            (h, None)
        };
        let (mut h, trial) = begin();
        let count = redraw(&mut h, 1, trial, 0).expect("it takes no time");
        assert!(count > 0);

        // It looks once at the start and once before each canvas.
        let (mut h, trial) = begin();
        let step = limit / count;
        assert_eq!(redraw(&mut h, 1, trial, step), Some(count), "{limit}");
        let (mut h, trial) = begin();
        assert_eq!(redraw(&mut h, 1, trial.clone(), step + 1), None, "{limit}");
        // It has nothing to go on from until there is a new one.
        assert_eq!(redraw(&mut h, 1, trial, 0), None, "{limit}");
        sharp_pixels(&mut h, VIEW, 2);
        let back = SceneOp::Rotate {
            target: SceneTarget::Node {
                page: 0,
                node: h.inspect().pages[0].nodes[0].id,
            },
            angle: SceneAngle::new(20.0).unwrap(),
        };
        assert!(redraw(&mut h, 2, Some(back), 0).is_some(), "{limit}");
    }
}

/// A picture with every pixel of a large screen gets only what changes: edits, their undo and
/// the steps of a drag. After each it is the one that is drawn anew, to the last pixel, also
/// when some of them never got on screen.
///
/// Only in a picture made of pixels a few may be one level of 255 aside. The engine works out
/// their colors from where they are on the canvas, which is another one for each area, with
/// numbers of 24 bits. Gradients are rounded in the same way; there are none here. So is a hatch
/// where its squares do not fall on whole pixels, which is so in the next test only.
/// Its own test, `every_paint_goes_on_in_the_next_picture`, allows as much for all of them.
#[test]
fn a_sharp_picture_with_its_changes_is_the_one_drawn_anew() {
    changes_are_drawn_as_anew(1500, 1000, 5 * Viewport::UNIT_SCALE);
}

/// The same zoomed to 125 %: an edge at a whole unit can be between two pixels. The hatch in place
/// of the picture that is not shown is smoothed then, so some of its pixels may be one level
/// aside too. That is all: solid colors, edges, words and lines are the same here as well.
///
/// More pixels are one level aside here than at a whole scale. The picture of pixels has 18.75
/// pixels of the screen to each of its own, and its colors go in even steps. Then about 2,000
/// pixels are less than a thousandth of a level from the middle of two, or just on it, and the last
/// bit decides. With 15 to each, as in the test above, none is that close.
/// Working it out with the same 32 bits for each place of the two in these steps, and for canvases
/// from every corner, gives at most 3.1 % of the picture and 0.35 % of the hatch.
#[test]
fn a_sharp_picture_with_its_changes_is_the_one_drawn_anew_between_whole_scales() {
    changes_are_drawn_as_anew(1800, 1200, 25 * Viewport::UNIT_SCALE / 4);
}

fn changes_are_drawn_as_anew(w: u32, h: u32, scale: u32) {
    let view = Viewport {
        x: -40,
        y: -30,
        w,
        h,
        scale,
        font_epoch: 1,
    };
    let to_unit = scale as f32 / Viewport::UNIT_SCALE as f32;
    let anew = |h: &mut RosoomHarness, picture: u32| sharp_pixels(h, view, picture);
    // One is drawn into, and the other makes a new picture of the same each time.
    let mut h = open_to_edit(&varied_diagram());
    let mut other = open_to_edit(&varied_diagram());
    let ids: Vec<u64> = h.inspect().pages[0].nodes.iter().map(|n| n.id).collect();
    // The last one stays where it is, and others are drawn over and beside it.
    assert_eq!(ids.len(), 8);
    let mut screen = anew(&mut h, 1);
    assert!(anew(&mut other, 1) == screen);
    let (mut base, mut number, mut id) = (1, 1, 0);
    let (mut drawn_into, mut left_out, mut shared, mut fewest) = (0, 0, 0, u32::MAX);
    let mut seed = 0x2545_f491_u32;
    let mut any = |below: u32| {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed % below
    };
    let mut undoable = 0;
    // Of all steps, so that one run tells everything.
    let (mut steps, mut faults) = (Vec::new(), Vec::new());
    for step in 0..60 {
        let target = SceneTarget::Node {
            page: 0,
            node: ids[any(7) as usize],
        };
        let mut by = || any(41) as f32 - 20.0;
        let (x, y) = (by(), by());
        let op = match any(6) {
            0 | 1 if undoable > 0 => SceneOp::Undo,
            2 => SceneOp::Rotate {
                target,
                angle: SceneAngle::new(any(90) as f32).unwrap(),
            },
            3 => SceneOp::Resize {
                target,
                bounds: SceneRect::new(60.0 + x, 60.0 + y, 90.0 + x, 50.0 + y).unwrap(),
            },
            _ => SceneOp::Move {
                target,
                delta: SceneDelta::new(x, y).unwrap(),
            },
        };
        let is_undo = op == SceneOp::Undo;
        let is_trial = !is_undo && any(2) == 0;
        let mut apply = |h: &mut RosoomHarness, op: SceneOp| {
            id += 1;
            matches!(h.apply(id, op), Reply::Applied { .. })
        };
        // An edit that changes nothing is refused in both.
        let made = apply(&mut other, op.clone());
        if !is_trial {
            assert_eq!(apply(&mut h, op.clone()), made, "{step}: {op:?}");
        }
        if !made {
            continue;
        }
        number += 1;
        let expected = anew(&mut other, number);
        let summary = other.inspect();
        let place_of = |id: u64| {
            let node = summary.pages[0].nodes.iter().find(|n| n.id == id);
            node.map(|n| (n.bounds, n.angle.degrees())).unwrap()
        };
        // The picture of pixels, and the hatch if it is smoothed: which part of each may be one
        // level aside.
        let smooth = if scale.is_multiple_of(Viewport::UNIT_SCALE) {
            vec![(place_of(ids[3]), 0.001)]
        } else {
            vec![(place_of(ids[3]), 0.04), (place_of(ids[4]), 0.005)]
        };
        if is_trial {
            assert!(apply(&mut other, SceneOp::Undo));
        } else if is_undo {
            undoable -= 1;
        } else {
            undoable += 1;
        }
        let ask = Redraw {
            page: 0,
            view,
            base,
            picture: number,
            trial: is_trial.then(|| Box::new(SceneTrial::Edit(op.clone()))),
        };
        let answer = h.send(Request::Scene(SceneRequest::Redraw(Box::new(ask))), None);
        let Reply::Scene(SceneReply::Redrawn(redrawn)) = answer.0 else {
            panic!("{step}: {:?}", answer.0);
        };
        let lease = redrawn.as_ref().and_then(|of| of.frame.as_ref());
        if let Some(lease) = lease.map(|frame| frame.lease) {
            h.release(lease);
        }
        let Some(Redrawn { frame, areas }) = redrawn else {
            // Nearly all of it has changed.
            screen = anew(&mut h, number);
            base = number;
            if !is_trial && screen != expected {
                faults.push(format!("{step}: {op:?}: drawn anew it is another one"));
            }
            continue;
        };
        // The page was too late for some of them.
        if any(4) == 0 {
            left_out += 1;
            continue;
        }
        if let (Some(frame), Payload::Bytes(pixels)) = (frame, &answer.1) {
            assert!(!frame.partial);
            for area in &areas {
                assert!(area.fits((view.w, view.h), (frame.w, frame.h)));
                for row in 0..area.h {
                    let at = |wide: u32, x: u32, y: u32| {
                        let start = ((y + row) * wide + x) as usize * 4;
                        start..start + area.w as usize * 4
                    };
                    screen[at(view.w, area.x, area.y)]
                        .copy_from_slice(&pixels[at(frame.w, area.from.0, area.from.1)]);
                }
            }
            fewest = fewest.min(areas.iter().map(|area| area.w * area.h).sum());
            let most = h.dispatcher.limits().max_surface_px;
            shared += u32::from(canvases(&areas, most).len() < areas.len());
        }
        base = number;
        drawn_into += 1;
        let is_in = |(place, angle): (SceneRect, f32), x: u32, y: u32| {
            let unit = |at: u32, from: i32| (at as f32 + 0.5 + from as f32) / to_unit;
            let (w, h) = (place.w() / 2.0, place.h() / 2.0);
            let x = unit(x, view.x) - place.x() - w;
            let y = unit(y, view.y) - place.y() - h;
            let (sin, cos) = angle.to_radians().sin_cos();
            // Turned back, and with the pixels its edges go through.
            (x * cos + y * sin).abs() < w + 0.3 && (y * cos - x * sin).abs() < h + 0.3
        };
        let (mut rounded, mut others, mut largest) = (vec![0u32; smooth.len()], Vec::new(), 0);
        assert_eq!(screen.len(), expected.len());
        let row = view.w as usize * 4;
        let rows = screen.chunks_exact(row).zip(expected.chunks_exact(row));
        for (y, (is, anew)) in (0u32..).zip(rows).filter(|(_, (is, anew))| is != anew) {
            let pixels = is.as_chunks::<4>().0.iter().zip(anew.as_chunks::<4>().0);
            for (x, (is, anew)) in (0u32..).zip(pixels).filter(|(_, (is, anew))| is != anew) {
                let levels = is.iter().zip(anew).map(|(a, b)| a.abs_diff(*b)).max();
                let levels = levels.unwrap_or(0);
                largest = largest.max(levels);
                let place = smooth.iter().position(|(place, _)| is_in(*place, x, y));
                if let Some(place) = place.filter(|_| levels <= 1) {
                    rounded[place] += 1;
                    continue;
                }
                let is_drawn = areas
                    .iter()
                    .any(|a| (a.x..a.x + a.w).contains(&x) && (a.y..a.y + a.h).contains(&y));
                others.push((x, y, *is, *anew, is_drawn));
            }
        }
        if !others.is_empty() {
            faults.push(format!(
                "{step}: {op:?} in {areas:?}: {} pixels differ where none may, or by more than one \
                 level; left, top, the color on screen and anew, and if it is in an area: {:?}",
                others.len(),
                &others[..others.len().min(24)]
            ));
        }
        for (((place, _), part), rounded) in smooth.iter().zip(&rounded) {
            let most = place.w() * place.h() * to_unit * to_unit * part;
            if *rounded as f32 > most {
                faults.push(format!(
                    "{step}: {op:?}: {rounded} pixels one level aside in {place:?}, more than {most}"
                ));
            }
        }
        steps.push(format!(
            "{step}: {rounded:?} one level aside where that may be, {} others, by {largest} at most",
            others.len()
        ));
    }
    assert!(
        faults.is_empty(),
        "{}\nAll steps:\n{}",
        faults.join("\n"),
        steps.join("\n")
    );
    assert!(drawn_into > 25 && left_out > 3, "{drawn_into} {left_out}");
    // In some of them several areas shared a canvas.
    assert!(shared > 3, "{shared} of {drawn_into}");
    assert!(fewest < view.w * view.h / 4, "{fewest}");

    // A picture it does not know is drawn anew, and so is one with another page before it.
    let ask = |base| {
        Request::Scene(SceneRequest::Redraw(Box::new(Redraw {
            page: 0,
            view,
            base,
            picture: number + 1,
            trial: None,
        })))
    };
    assert_eq!(
        h.send(ask(number + 7), None).0,
        Reply::Scene(SceneReply::Redrawn(None))
    );
    anew(&mut h, number);
    page_pixels(&mut h);
    assert_eq!(
        h.send(ask(number), None).0,
        Reply::Scene(SceneReply::Redrawn(None))
    );
}

#[test]
fn open_drawing_exports_are_editable_but_standalone_svg_is_a_preview() {
    use maktab_wasm::dispatch::EngineSession;
    let mut session = RosoomSession::default();
    for format in [LocalFormat::Odg, LocalFormat::Fodg, LocalFormat::Svg] {
        session.create_as(format, false).unwrap();
        let bytes = session.export(format).unwrap();
        if format == LocalFormat::Odg {
            assert_eq!(maktab_protocol::web::odf_format(&bytes), Some(format));
            let parts = support::unzip(&bytes);
            assert_eq!(parts["mimetype"], format.mime_type().as_bytes());
            assert!(parts.contains_key("content.xml"));
            assert!(parts.contains_key("META-INF/manifest.xml"));
            assert!(parts.contains_key("Rosoom/diagram.drawio"));
            assert!(parts.contains_key("Rosoom/check"));
        }
        let opened = session.open(format, &bytes).unwrap();
        assert!(opened.editable);
        assert_eq!(session.export(format).unwrap(), bytes);
    }
    let picture = br#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="80"><rect width="50" height="40"/></svg>"#;
    assert!(!session.open(LocalFormat::Svg, picture).unwrap().editable);
    assert_eq!(
        session.export(LocalFormat::Svg).unwrap().as_slice(),
        picture
    );
}

#[test]
fn both_open_drawing_encodings_keep_rotated_labels_editable() {
    use maktab_wasm::dispatch::EngineSession;
    let xml = model(
        r#"<mxCell id="a" value="دوران &amp; turn" style="rotation=30;" vertex="1" parent="1"><mxGeometry x="80" y="90" width="120" height="50" as="geometry"/></mxCell>"#,
    );
    let mut original = RosoomSession::default();
    assert!(
        original
            .open(LocalFormat::Drawio, xml.as_bytes())
            .unwrap()
            .editable
    );
    for format in [LocalFormat::Odg, LocalFormat::Fodg] {
        let bytes = original.export(format).unwrap();
        let mut reopened = RosoomSession::default();
        assert!(reopened.open(format, &bytes).unwrap().editable);
        let SceneReply::Diagram(summary) = reopened.scene_inspect().unwrap() else {
            panic!("expected an editable diagram");
        };
        let shape = &summary.pages[0].nodes[0];
        assert_eq!(shape.label, "دوران & turn");
        assert_eq!(shape.angle, SceneAngle::new(30.0).unwrap());
        assert_eq!(
            shape.bounds,
            SceneRect::new(80.0, 90.0, 120.0, 50.0).unwrap()
        );
        assert!(!shape.locked);
    }
}

#[test]
fn editable_visio_exports_reopen_with_their_labels_and_original_bytes() {
    let format = LocalFormat::Vsdx;
    assert_eq!(format.extension(), "vsdx");
    assert_eq!(
        LocalFormat::from_mime("application/vnd.ms-visio.drawing.main+xml"),
        Some(format)
    );
    let mut h = RosoomHarness::ready();
    assert!(matches!(
        h.send(Request::New { rtl: false }, None).0,
        Reply::Opened(_)
    ));
    assert!(matches!(
        h.apply(
            1,
            SceneOp::AddNode {
                page: 0,
                kind: DiagramNodeKind::RoundedRect,
                bounds: SceneRect::new(40.0, 50.0, 150.0, 60.0).unwrap(),
                label: "Review".into(),
                rtl: None,
            },
        ),
        Reply::Applied { .. }
    ));
    let Payload::Bytes(bytes) = h.send(Request::Export(format), None).1 else {
        panic!("expected Visio bytes");
    };
    assert!(bytes.starts_with(b"PK\x03\x04"));
    let mut reopened = RosoomHarness::ready();
    let open = Request::Open {
        format,
        len: bytes.len() as u32,
    };
    assert!(matches!(
        reopened.send(open, Some(&bytes)).0,
        Reply::Opened(meta) if meta.editable
    ));
    assert_eq!(reopened.inspect().pages[0].nodes[0].label, "Review");
    assert!(matches!(
        reopened.send(Request::Export(format), None).1,
        Payload::Bytes(copy) if copy == bytes
    ));
}
