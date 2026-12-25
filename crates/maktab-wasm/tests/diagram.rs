//! Rosoom worker integration tests (`--features rosoom`, S01-06).

#[path = "support/shell.rs"]
mod shell;
mod support;

use maktab_protocol::web::frame::{
    release_tag, Command, Envelope, Op, Reply, Request, Viewport, Window, PROTOCOL_VERSION,
    WEB_RELEASE,
};
use maktab_protocol::web::look::{DiagramLook, LookChange};
use maktab_protocol::web::scene::{
    text_sum, DiagramNodeKind, DiagramSummary, PortRef, SceneAngle, SceneDelta, SceneOp,
    ScenePoint, ScenePort, SceneRect, SceneReply, SceneRequest, SceneTarget, TextPlace, TextStand,
    TypeJoin, TypedText,
};
use maktab_protocol::web::{LocalFormat, WebEngine, WebErrorCode};
use maktab_wasm::dispatch::{Dispatcher, Inbound, Payload};
use maktab_wasm::rosoom::RosoomSession;
use maktab_web::recovery::DocSource;
use maktab_web::rosoom::RosoomEditorState;
use maktab_web::scene::TextDraft;
use maktab_web::supervisor::{HostAction, WorkerSupervisor};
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
                orthogonal: true,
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
        }),
        None,
    )
    .0
}

#[test]
fn a_diagram_too_large_to_edit_opens_for_viewing_and_keeps_its_bytes() {
    // More label text than the editor holds, but a viewer can still draw it whole.
    let long = "x".repeat(1_700);
    let cells: String = (0..80).map(|i| cell(i, &long)).collect();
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
    let mut big: String = (0..5_200).map(|i| cell(i, "b")).collect();
    for i in 0..400 {
        big.push_str(&edge(i, i, i + 1));
    }
    big.push_str(&edge(9_999, 0, 5_100));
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
    let mut cells: String = (0..5_200).map(|i| cell(i, "b")).collect();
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
            orthogonal: false,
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
    fn news(&mut self, news: HostAction, _: &mut WorkerSupervisor) -> Vec<HostAction> {
        match news {
            HostAction::SceneDiagram(summary) => self.on_summary(summary),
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
    ] {
        let before = now.clone();
        now[at] = now[at].with(&change);
        if at == 2 {
            // The label of a connector has the colour of its line.
            now[2].color = now[2].outline.expect("a line");
        }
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
        // The same once more is no step of its own: one Undo takes the first one back.
        assert_eq!(step(&mut h, &mut again, op), on, "{change:?}");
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
        "strokecolor=#0050c0;strokewidth=4.25;",
        "fontcolor=#a00020;",
        "strokecolor=#108030;strokewidth=3;",
        "dashed=1;",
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
        LookChange::Bold(true),
        LookChange::Size(200),
        LookChange::Font("Arial".into()),
        LookChange::Dashed(true),
    ] {
        refused(&mut h, node(&page), change, WebErrorCode::Unsupported);
    }
    for change in [
        LookChange::Fill(Some([1; 3])),
        LookChange::Color([1; 3]),
        LookChange::Outline(None),
    ] {
        refused(&mut h, edge, change, WebErrorCode::Unsupported);
    }
    let gone = SceneTarget::Node {
        page: 0,
        node: u64::MAX,
    };
    refused(&mut h, gone, LookChange::Fill(None), WebErrorCode::Conflict);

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
    refused(
        &mut h,
        target,
        LookChange::Fill(None),
        WebErrorCode::Permission,
    );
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
