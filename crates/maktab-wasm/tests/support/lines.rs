//! The ends and bends of a connector, moved in the real engine and by the page around it.

use super::*;
use maktab_protocol::web::line::{LineEnd, LinePart, LineParts, NEAR_PARTS};
use maktab_web::rosoom::line::{LineHandle, LineKey};

/// A name, the style in the file and the bends.
type LineKind = (&'static str, &'static str, &'static [(i32, i32)]);

/// Every way a connector can run, with bends made by hand and without.
const LINES: [LineKind; 9] = [
    ("straight", "html=1;", &[]),
    ("straight, bent", "html=1;", &[(120, 100), (170, 110)]),
    ("rounded", "rounded=1;html=1;", &[(120, 100), (170, 110)]),
    ("curved", "curved=1;html=1;", &[]),
    (
        "curved, bent",
        "curved=1;html=1;",
        &[(120, 100), (170, 110)],
    ),
    (
        "square",
        "edgeStyle=orthogonalEdgeStyle;rounded=0;html=1;",
        &[],
    ),
    (
        "square, bent",
        "edgeStyle=orthogonalEdgeStyle;rounded=0;html=1;",
        &[(130, 40), (130, 100), (240, 100)],
    ),
    (
        "square and rounded",
        "edgeStyle=orthogonalEdgeStyle;rounded=1;html=1;",
        &[(130, 40), (130, 100), (240, 100)],
    ),
    (
        "from a point",
        "exitX=1;exitY=0.5;exitDx=0;exitDy=0;entryX=0.5;entryY=1;entryDx=0;entryDy=0;html=1;",
        &[(150, 90)],
    ),
];

fn shape(id: &str, x: i32, y: i32) -> String {
    format!(
        r#"<mxCell id="{id}" value="{id} نص" style="rounded=0;html=1;" vertex="1" parent="1"><mxGeometry x="{x}" y="{y}" width="80" height="40" as="geometry"/></mxCell>"#
    )
}

/// Three shapes and a connector between the first two.
fn one_line(style: &str, bends: &[(i32, i32)]) -> String {
    let bends: String = bends
        .iter()
        .map(|(x, y)| format!(r#"<mxPoint x="{x}" y="{y}"/>"#))
        .collect();
    let bends = if bends.is_empty() {
        bends
    } else {
        format!(r#"<Array as="points">{bends}</Array>"#)
    };
    let line = format!(
        r#"<mxCell id="l" value="" style="{style}" edge="1" source="a" target="b" parent="1"><mxGeometry relative="1" as="geometry">{bends}</mxGeometry></mxCell>"#
    );
    let cells = [
        shape("a", 10, 20),
        shape("b", 200, 20),
        shape("c", 60, 180),
        line,
    ];
    format!(
        r#"<mxfile><diagram name="Lines">{}</diagram></mxfile>"#,
        model(&cells.concat())
    )
}

fn line_parts(h: &mut RosoomHarness) -> LineParts {
    let edge = h.inspect().pages[0].edges[0].id;
    match h
        .send(
            Request::Scene(SceneRequest::LineParts { page: 0, edge }),
            None,
        )
        .0
    {
        Reply::Scene(SceneReply::LineParts(Some(parts))) => *parts,
        other => panic!("the connector is not told: {other:?}"),
    }
}

fn is_near(a: ScenePoint, b: ScenePoint) -> bool {
    (a.x() - b.x()).abs() < 0.02 && (a.y() - b.y()).abs() < 0.02
}

/// The same line, apart from the numbers the shapes have in this session.
fn assert_same_line(a: &LineParts, b: &LineParts, what: &str) {
    let places = |line: &LineParts| {
        let grips = line.grips.iter().map(|(_, at)| *at);
        let ends = line.ends.iter().map(|end| end.at);
        ends.chain(line.path.iter().copied())
            .chain(grips)
            .collect::<Vec<_>>()
    };
    let kinds = |line: &LineParts| {
        let grips: Vec<_> = line.grips.iter().map(|(part, _)| *part).collect();
        let ends = line.ends.map(|end| (end.node.is_some(), end.fixed));
        (line.spans.clone(), grips, ends, line.curved)
    };
    assert_eq!(kinds(a), kinds(b), "{what}");
    let (a, b) = (places(a), places(b));
    assert!(
        a.iter().zip(&b).all(|(a, b)| is_near(*a, *b)),
        "{what}: {a:?} and {b:?}"
    );
}

fn fingerprint(reply: Reply, what: &str) -> [u8; 32] {
    match reply {
        Reply::Applied { patch, .. } => patch.fingerprint,
        other => panic!("{what}: expected an applied edit, got {other:?}"),
    }
}

/// Everything the handles of `line` can do.
fn changes(line: &LineParts) -> Vec<(String, SceneOp)> {
    let target = SceneTarget::Edge {
        page: line.page,
        edge: line.edge,
    };
    let mut out = Vec::new();
    for (part, at) in &line.grips {
        out.push((
            format!("{part:?} moved"),
            SceneOp::Bend {
                target,
                part: *part,
                to: ScenePoint::new(at.x() + 16.0, at.y() + 24.0).unwrap(),
                near: 0,
                level: false,
            },
        ));
    }
    let last = line.shapes.last().expect("the third shape");
    for start in [true, false] {
        let free = LineEnd::Free(ScenePoint::new(150.0, 220.0).unwrap());
        let floating = LineEnd::On {
            node: last.to,
            at: None,
        };
        let fixed = LineEnd::On {
            node: last.to,
            at: Some(last.points[1].0),
        };
        for to in [free, floating, fixed] {
            out.push((
                format!("end {start} to {to:?}"),
                SceneOp::SetEnd { target, start, to },
            ));
        }
    }
    out
}

/// Each change of each kind of connector is drawn while it is dragged as it is after it, is
/// one undo step, comes back the same from the log, and is the same in the saved file.
#[test]
fn every_change_of_every_connector_is_as_it_was_drawn_and_is_saved() {
    for (kind, style, bends) in LINES {
        let xml = one_line(style, bends);
        let mut h = open_to_edit(&xml);
        // The log of edits, given to a new worker.
        let mut again = open_to_edit(&xml);
        let first = line_parts(&mut h);
        assert_eq!(first.spans.len() + 1, first.path.len(), "{kind}");
        assert!(!first.grips.is_empty(), "{kind}");
        let rest = page_pixels(&mut h);
        let mut id = 0;
        let mut both = |h: &mut RosoomHarness, op: &SceneOp, what: &str| {
            id += 1;
            let state = fingerprint(h.apply(id, op.clone()), what);
            assert_eq!(fingerprint(again.apply(id, op.clone()), what), state);
            state
        };
        for (what, op) in changes(&first) {
            let what = format!("{kind}: {what}");
            let rev = h.dispatcher.rev();
            let tried = tried_pixels(&mut h, rev, SceneTrial::Edit(op.clone())).expect(&what);
            assert!(tried != rest, "{what}: it is seen");
            assert!(page_pixels(&mut h) == rest, "{what}: nothing is changed");
            let on = both(&mut h, &op, &what);
            assert!(page_pixels(&mut h) == tried, "{what}: it is what was shown");
            let now = line_parts(&mut h);

            let (_, saved) = h.send(Request::Export(LocalFormat::Drawio), None);
            let Payload::Bytes(saved) = saved else {
                panic!("{what}: no file");
            };
            let saved = String::from_utf8(saved).unwrap();
            let mut opened = open_to_edit(&saved);
            assert_same_line(&line_parts(&mut opened), &now, &format!("{what}: {saved}"));
            assert!(page_pixels(&mut opened) == tried, "{what}: opened again");

            both(&mut h, &SceneOp::Undo, &what);
            assert_eq!(line_parts(&mut h), first, "{what}: one step");
            assert!(page_pixels(&mut h) == rest, "{what}: undone");
            assert_eq!(both(&mut h, &SceneOp::Redo, &what), on, "{what}");
            assert!(page_pixels(&mut h) == tried, "{what}: done again");
            both(&mut h, &SceneOp::Undo, &what);
        }
    }
}

/// A bend can be taken out, and the middle of a part that has none cannot.
#[test]
fn a_bend_is_taken_out_in_one_step() {
    for (kind, style, bends) in LINES {
        let mut h = open_to_edit(&one_line(style, bends));
        let first = line_parts(&mut h);
        let target = SceneTarget::Edge {
            page: 0,
            edge: first.edge,
        };
        let mut id = 0;
        for (part, _) in &first.grips {
            if !matches!(part, LinePart::Bend(_)) {
                continue;
            }
            id += 2;
            let out = SceneOp::RemoveBend {
                target,
                part: *part,
            };
            fingerprint(h.apply(id, out), kind);
            assert_eq!(
                line_parts(&mut h).path.len(),
                first.path.len() - 1,
                "{kind}"
            );
            fingerprint(h.apply(id + 1, SceneOp::Undo), kind);
            assert_eq!(line_parts(&mut h), first, "{kind}");
        }
    }
}

/// A connector that is not there, or that is locked, has no handles.
#[test]
fn a_locked_connector_has_nothing_to_take_hold_of() {
    let xml = one_line("html=1;locked=1;", &[]);
    let mut h = open_to_edit(&xml);
    let edge = h.inspect().pages[0].edges[0].id;
    for (page, edge) in [(0, edge), (0, 9_999), (7, edge)] {
        let ask = Request::Scene(SceneRequest::LineParts { page, edge });
        let reply = h.send(ask, None).0;
        assert!(
            matches!(reply, Reply::Scene(SceneReply::LineParts(None))),
            "{reply:?}"
        );
    }
}

fn open_shell(xml: &str) -> DiagramShell {
    let source = DocSource::Bytes {
        format: LocalFormat::Drawio,
        bytes: xml.as_bytes().into(),
    };
    DiagramShell::open(WebEngine::Rosoom, RosoomEditorState::default(), source)
}

/// Select the first connector, as the page does.
fn select_line(shell: &mut DiagramShell) -> SceneTarget {
    let page = shell.editor.active_page_summary().expect("the page");
    let target = SceneTarget::Edge {
        page: page.index,
        edge: page.edges[0].id,
    };
    shell.editor.select(Some(target));
    let actions = shell.sup.scene_line(shell.editor.line_target());
    shell.perform(actions);
    assert!(shell.editor.line_rev().is_some(), "the handles are there");
    target
}

fn at(x: f32, y: f32) -> ScenePoint {
    ScenePoint::new(x, y).unwrap()
}

/// Where the handle in the hand is shown is where the bend is afterwards, by the same rule
/// for every neighbour, with and without Shift.
#[test]
fn a_dragged_handle_is_shown_where_the_bend_will_be() {
    for (kind, style, bends) in LINES {
        let mut shell = open_shell(&one_line(style, bends));
        select_line(&mut shell);
        let parts = shell.editor.line().expect("its parts").grips.clone();
        for (part, from) in parts {
            for (dx, dy, shift) in [
                (16.0, 24.0, false),
                (3.0, 30.0, false),
                (30.0, 1.0, false),
                (14.0, 40.0, true),
            ] {
                let what = format!("{kind}: {part:?} by {dx}, {dy}, {shift}");
                shell
                    .editor
                    .begin_line(LineHandle::Part(part), from, None)
                    .unwrap();
                let input = DragInput {
                    shift,
                    alt: false,
                    ctrl: false,
                    grid: 0.0,
                    threshold: 0.0,
                };
                let to = at(from.x() + dx, from.y() + dy);
                shell.editor.update_drag(to, input).unwrap();
                show_drag(&mut shell);
                let marks = shell.editor.line_marks();
                let held = marks.iter().find(|mark| !mark.away).copied();
                let before = shell.editor.line().unwrap().clone();
                let_go_of_it(&mut shell);
                let now = shell.editor.line().expect("its parts");
                let is_bend = |part: &LinePart| matches!(part, LinePart::Bend(_));
                match held {
                    Some(mark) => assert!(
                        now.grips
                            .iter()
                            .any(|(part, at)| is_bend(part) && is_near(*at, mark.at))
                            // The one part of an elbow moves along the line.
                            || now.path.iter().any(|at| is_near(*at, mark.at)),
                        "{what}: {:?} in {now:?}",
                        mark.at
                    ),
                    None => assert!(
                        matches!(part, LinePart::Segment { .. })
                            || now.path.len() <= before.path.len(),
                        "{what}: {now:?}"
                    ),
                }
                // What changed nothing is no step.
                if *now != before {
                    shell.edit(SceneOp::Undo);
                }
            }
        }
    }
}

/// An end that is dragged marks the shape it would go to and the point it would be fixed
/// to, goes there when it is let go, and is there again after the worker broke.
#[test]
fn a_dragged_end_goes_where_it_is_marked_and_survives_a_broken_worker() {
    let mut shell = open_shell(&one_line("html=1;", &[]));
    select_line(&mut shell);
    let end = LineHandle::End { start: false };
    let from = shell.editor.line().unwrap().ends[1].at;
    let c = shell.editor.active_page_summary().unwrap().nodes[2].clone();
    shell.editor.begin_line(end, from, None).unwrap();
    show_drag(&mut shell);
    assert_eq!(shell.editor.trial(), None, "a press is no drag");

    drag_to(&mut shell, 180.0, 150.0);
    assert_eq!(shell.editor.line_goal(), None, "nothing is there");
    let marks = shell.editor.line_marks();
    let held = marks.iter().find(|mark| mark.handle == end).unwrap();
    assert!((held.look, held.away) == ("free", false) && is_near(held.at, at(180.0, 150.0)));

    // On the shape, then near the middle of its right side.
    drag_to(&mut shell, 100.0, 200.0);
    let goal = shell.editor.line_goal().expect("the shape is marked");
    assert_eq!((goal.bounds, goal.hot), (c.bounds, None));
    drag_to(&mut shell, 143.0, 203.0);
    let goal = shell.editor.line_goal().expect("the shape is marked");
    let hot = goal.points[goal.hot.expect("a point")];
    assert!(is_near(hot, at(140.0, 200.0)), "{hot:?}");
    let shown = shell.screens.last().unwrap().clone();

    // The shape at the other end is no place for it.
    drag_to(&mut shell, 50.0, 40.0);
    assert!(shell.editor.line_goal().is_none() && shell.editor.trial().is_none());

    drag_to(&mut shell, 143.0, 203.0);
    let_go_of_it(&mut shell);
    assert!(*shell.screens.last().unwrap() == shown);
    assert_eq!((shell.sup.rev(), shell.sup.journal().len()), (1, 1));
    let landed = shell.editor.line().unwrap().clone();
    assert_eq!(landed.ends[1].node, Some(c.id));
    assert!(landed.ends[1].fixed && is_near(landed.ends[1].at, hot));

    shell.break_worker();
    assert_eq!(shell.sup.rev(), 1);
    assert_eq!(shell.editor.line(), Some(&landed), "the log has it");
    assert!(*shell.screens.last().unwrap() == shown);
}

/// All of it from the keyboard, also when the keys are faster than the worker.
#[test]
fn the_keys_move_ends_and_bends_and_none_is_lost() {
    let mut shell = open_shell(&one_line("html=1;", &[(120, 100)]));
    select_line(&mut shell);
    let press = |shell: &mut DiagramShell, key| {
        if let Some(op) = shell.editor.line_key(key) {
            shell.edit(op);
        }
    };
    let bend = |shell: &DiagramShell| {
        let line = shell.editor.line().unwrap();
        line.grips
            .iter()
            .find(|(part, _)| matches!(part, LinePart::Bend(_)))
            .map(|(_, at)| *at)
    };
    shell.editor.focus_line(LineHandle::Part(LinePart::Bend(0)));
    press(&mut shell, LineKey::Move(10.0, 0.0));
    assert!(is_near(bend(&shell).unwrap(), at(130.0, 100.0)));
    // Four more before the answer to the first of them.
    shell.hold = true;
    for _ in 0..4 {
        press(&mut shell, LineKey::Move(0.0, 10.0));
    }
    shell.let_go();
    assert!(is_near(bend(&shell).unwrap(), at(130.0, 140.0)));
    press(&mut shell, LineKey::Remove);
    assert_eq!(bend(&shell), None);
    shell.edit(SceneOp::Undo);
    assert!(is_near(bend(&shell).unwrap(), at(130.0, 140.0)));

    // The end goes to the only other shape, around its points, and off it.
    let end = |shell: &DiagramShell| shell.editor.line().unwrap().ends[1];
    let c = shell.editor.active_page_summary().unwrap().nodes[2].id;
    shell.editor.focus_line(LineHandle::End { start: false });
    let next = LineKey::Shape {
        back: false,
        rtl: false,
    };
    press(&mut shell, next);
    assert_eq!((end(&shell).node, end(&shell).fixed), (Some(c), false));
    press(&mut shell, LineKey::Point { back: false });
    let on = end(&shell);
    assert!(on.node == Some(c) && on.fixed);
    press(&mut shell, LineKey::Point { back: true });
    assert!(!end(&shell).fixed);
    press(&mut shell, LineKey::Point { back: true });
    assert!(end(&shell).fixed && !is_near(end(&shell).at, on.at));
    let was = end(&shell).at;
    press(&mut shell, LineKey::Move(20.0, 10.0));
    assert_eq!(end(&shell).node, None);
    assert!(is_near(end(&shell).at, at(was.x() + 20.0, was.y() + 10.0)));
}

/// Another edit on its way says nothing about a drag that is given up: the picture of its
/// last place, asked for before, is not shown.
#[test]
fn a_drag_given_up_beside_another_edit_is_not_shown() {
    let mut shell = open_shell(&wired_diagram());
    let nodes = &shell.editor.active_page_summary().unwrap().nodes;
    let [a, c] = [0, 2].map(|i| SceneTarget::Node {
        page: 0,
        node: nodes[i].id,
    });
    let press = |shell: &mut DiagramShell| {
        shell.editor.begin_drag(a, at(40.0, 40.0), None).unwrap();
        show_drag(shell);
    };
    let named = SceneOp::Label {
        target: c,
        text: "Other".into(),
        rtl: None,
    };
    // What must not be seen, without the other edit and with it.
    let mut wrong = Vec::new();
    for edit in [false, true] {
        if edit {
            shell.edit(named.clone());
        }
        press(&mut shell);
        drag_to(&mut shell, 60.0, 130.0);
        wrong.push(shell.screens.last().unwrap().clone());
        shell.editor.cancel_drag();
        show_drag(&mut shell);
    }
    shell.edit(SceneOp::Undo);

    press(&mut shell);
    drag_to(&mut shell, 50.0, 80.0);
    shell.hold = true;
    drag_to(&mut shell, 60.0, 130.0);
    shell.edit(named);
    let drawn = shell.screens.len();
    shell.editor.cancel_drag();
    show_drag(&mut shell);
    shell.let_go();
    let seen = &shell.screens[drawn..];
    assert!(!seen.is_empty(), "the other edit is drawn");
    assert!(seen.iter().all(|screen| !wrong.contains(screen)));
}

/// A group with a shape in it, a container with a title and a shape in it, on a dark page.
fn nested_diagram() -> String {
    let inner = |id: &str, parent: &str| {
        format!(
            r#"<mxCell id="{id}" value="{id} نص" style="rounded=1;html=1;" vertex="1" parent="{parent}"><mxGeometry x="10" y="30" width="70" height="30" as="geometry"/></mxCell>"#
        )
    };
    let cells = [
        r#"<mxCell id="g" value="" style="group" vertex="1" connectable="0" parent="1"><mxGeometry x="10" y="10" width="100" height="80" as="geometry"/></mxCell>"#.to_owned(),
        inner("a", "g"),
        r#"<mxCell id="s" value="Lane" style="swimlane;startSize=20;html=1;" vertex="1" parent="1"><mxGeometry x="200" y="20" width="120" height="90" as="geometry"/></mxCell>"#.to_owned(),
        inner("b", "s"),
        r#"<mxCell id="l" value="" style="curved=1;html=1;" edge="1" source="a" target="b" parent="1"><mxGeometry relative="1" as="geometry"/></mxCell>"#.to_owned(),
    ];
    let model =
        model(&cells.concat()).replacen("<mxGraphModel", "<mxGraphModel background=\"#1C1F24\"", 1);
    format!(r#"<mxfile><diagram name="Nested">{model}</diagram></mxfile>"#)
}

/// What is inside a group or a container goes along, and so do its connectors, on a dark
/// page as on a light one.
#[test]
fn a_dragged_group_or_container_takes_its_content_along() {
    let mut h = open_to_edit(&nested_diagram());
    let nodes = h.inspect().pages[0].nodes.clone();
    assert!(nodes.len() >= 4, "{nodes:?}");
    let rest = page_pixels(&mut h);
    let mut id = 0;
    for node in &nodes {
        let target = SceneTarget::Node {
            page: 0,
            node: node.id,
        };
        let b = node.bounds;
        for op in [
            SceneOp::Move {
                target,
                delta: SceneDelta::new(20.0, 70.0).unwrap(),
            },
            SceneOp::Resize {
                target,
                bounds: SceneRect::new(b.x(), b.y(), b.w() + 40.0, b.h() + 30.0).unwrap(),
            },
        ] {
            let what = format!("{} {}", op.action_name(), node.label);
            let rev = h.dispatcher.rev();
            let tried = tried_pixels(&mut h, rev, SceneTrial::Edit(op.clone())).expect(&what);
            assert!(page_pixels(&mut h) == rest, "{what}: nothing is changed");
            id += 2;
            fingerprint(h.apply(id, op), &what);
            assert!(page_pixels(&mut h) == tried, "{what}: it is what was shown");
            // A group has no look of its own.
            assert!(node.label.is_empty() || tried != rest, "{what}: it is seen");
            fingerprint(h.apply(id + 1, SceneOp::Undo), &what);
        }
    }
}

/// The page is scrolled and zoomed, something else is undone and written, and the file is
/// saved, all while a shape is held. It stays in the hand, and what is let go is what was seen.
#[test]
fn a_drag_outlives_zoom_scroll_undo_typing_and_a_save() {
    let mut shell = open_shell(&wired_diagram());
    let nodes = &shell.editor.active_page_summary().unwrap().nodes;
    let [a, b, c] = [0, 1, 2].map(|i| SceneTarget::Node {
        page: 0,
        node: nodes[i].id,
    });
    shell.edit(SceneOp::Move {
        target: b,
        delta: SceneDelta::new(0.0, 60.0).unwrap(),
    });
    shell.editor.begin_drag(a, at(40.0, 40.0), None).unwrap();
    drag_to(&mut shell, 60.0, 130.0);
    let held = shell.editor.trial();
    assert!(held.is_some());
    let mut before = shell.screens.last().unwrap().clone();
    let mut is_drawn_anew = |shell: &DiagramShell, what: &str| {
        let now = shell.screens.last().unwrap().clone();
        assert!(now != before, "{what} is seen");
        assert_eq!(shell.editor.trial(), held, "{what}: it is still held");
        before = now;
    };

    let scale = Viewport::UNIT_SCALE;
    for (what, x, y, scale) in [
        ("scrolling", 30, 20, scale),
        ("zooming", 30, 80, scale + scale / 2),
    ] {
        let actions = shell.sup.set_viewport(Viewport {
            x,
            y,
            w: 320,
            h: 240,
            scale,
            font_epoch: 0,
        });
        shell.perform(actions);
        is_drawn_anew(&shell, what);
    }
    shell.edit(SceneOp::Undo);
    show_drag(&mut shell);
    is_drawn_anew(&shell, "undo");
    shell.edit(SceneOp::Label {
        target: c,
        text: "مكتوب".into(),
        rtl: None,
    });
    show_drag(&mut shell);
    is_drawn_anew(&shell, "typing");

    let rev = shell.sup.rev();
    let actions = shell.sup.export_when_idle(LocalFormat::Drawio).unwrap();
    shell.perform(actions);
    assert_eq!(shell.saved, [LocalFormat::Drawio]);
    assert_eq!(shell.sup.rev(), rev, "the file has nothing of the drag");
    assert_eq!(shell.editor.trial(), held);

    let shown = shell.screens.last().unwrap().clone();
    let_go_of_it(&mut shell);
    assert_eq!(shell.sup.rev(), rev + 1);
    assert!(*shell.screens.last().unwrap() == shown);
}

/// Another page is shown while something is held: the drag is over, and nothing of it is on
/// either page.
#[test]
fn a_drag_ends_with_its_page() {
    let page = |name: &str, x: i32| {
        format!(
            r#"<diagram name="{name}">{}</diagram>"#,
            model(&shape(name, x, 40))
        )
    };
    let xml = format!("<mxfile>{}{}</mxfile>", page("one", 20), page("two", 150));
    let mut shell = open_shell(&xml);
    let show = |shell: &mut DiagramShell, index| {
        let actions = shell.sup.set_scene_page(index);
        shell.perform(actions);
        shell.screens.last().unwrap().clone()
    };
    let first = shell.screens.last().unwrap().clone();
    let second = show(&mut shell, 1);
    assert!(show(&mut shell, 0) == first && first != second);

    let node = shell.editor.active_page_summary().unwrap().nodes[0].id;
    let target = SceneTarget::Node { page: 0, node };
    shell
        .editor
        .begin_drag(target, at(40.0, 60.0), None)
        .unwrap();
    drag_to(&mut shell, 80.0, 130.0);
    shell.hold = true;
    drag_to(&mut shell, 90.0, 140.0);
    let drawn = shell.screens.len();
    shell.editor.show_page(1);
    assert_eq!(
        shell.editor.trial(),
        None,
        "nothing is held on another page"
    );
    show_drag(&mut shell);
    let actions = shell.sup.set_scene_page(1);
    shell.perform(actions);
    shell.let_go();
    assert!(shell.screens[drawn..].iter().all(|seen| *seen == second));
    assert!(shell.editor.finish_drag().unwrap().is_none());
    assert_eq!(shell.sup.rev(), 0);
    assert!(show(&mut shell, 0) == first);
}

/// A new connector that has not reached a shape is the one it becomes there, with a free
/// end: the same line, look and arrow.
#[test]
fn an_unfinished_connector_is_the_finished_one_with_a_free_end() {
    let mut h = open_to_edit(&wired_diagram());
    let page = &h.inspect().pages[0];
    let ids: Vec<u64> = page.nodes.iter().map(|n| n.id).collect();
    let before: Vec<u64> = page.edges.iter().map(|e| e.id).collect();
    let port = |i: usize, port| PortRef {
        page: 0,
        node: ids[i],
        port,
    };
    let from = port(2, ScenePort::East);
    let to = at(300.0, 120.0);
    let rev = h.dispatcher.rev();
    let open = tried_pixels(&mut h, rev, SceneTrial::Line { from, to }).unwrap();
    let done = SceneOp::Connect {
        from,
        to: port(1, ScenePort::South),
        route: LineRoute::Curved,
        label: String::new(),
    };
    fingerprint(h.apply(1, done), "connect");
    let edges = h.inspect().pages[0].edges.clone();
    let new = edges.iter().find(|e| !before.contains(&e.id)).unwrap().id;
    let free = SceneOp::SetEnd {
        target: SceneTarget::Edge { page: 0, edge: new },
        start: false,
        to: LineEnd::Free(to),
    };
    fingerprint(h.apply(2, free), "free");
    assert!(page_pixels(&mut h) == open);
}

fn contrast(a: &[u8], b: &[u8]) -> f32 {
    let light = |c: &[u8]| {
        let part = |v: u8| {
            let v = f32::from(v) / 255.0;
            if v <= 0.040_45 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * part(c[0]) + 0.7152 * part(c[1]) + 0.0722 * part(c[2]) + 0.05
    };
    light(a).max(light(b)) / light(a).min(light(b))
}

/// A new connector is the curve that the app draws, and around its shape when it comes back
/// to it. On a dark page it is clear against the page while it is drawn and after it.
#[test]
fn a_new_connector_is_a_curve_that_is_clear_on_a_dark_page() {
    for dark in [true, false] {
        let mut xml = one_line("curved=1;html=1;strokeColor=#06B6D4;", &[]);
        if dark {
            let page = "<mxGraphModel background=\"#1C1F24\"";
            xml = xml.replacen("<mxGraphModel", page, 1);
        }
        let mut h = open_to_edit(&xml);
        let ids: Vec<u64> = h.inspect().pages[0].nodes.iter().map(|n| n.id).collect();
        let port = |i: usize, port| PortRef {
            page: 0,
            node: ids[i],
            port,
        };
        let new = |from, to| SceneOp::Connect {
            from,
            to,
            route: LineRoute::between(from, to),
            label: String::new(),
        };
        let from = port(2, ScenePort::East);
        let rest = page_pixels(&mut h);
        let is_clear = |now: &[u8], what: &str| {
            let changed = now.chunks(4).zip(rest.chunks(4)).filter(|(a, b)| a != b);
            let clear = changed.filter(|(a, b)| contrast(a, b) >= 3.0).count();
            assert!(!dark || clear > 60, "{what}: {clear} clear pixels");
        };
        let to = at(330.0, 120.0);
        let rev = h.dispatcher.rev();
        let open = tried_pixels(&mut h, rev, SceneTrial::Line { from, to }).unwrap();
        is_clear(&open, "in the hand");

        let curve = new(from, port(1, ScenePort::South));
        let around = new(port(1, ScenePort::North), port(1, ScenePort::East));
        for (id, op, curved) in [(1, curve, true), (3, around, false)] {
            let what = format!("dark {dark}, curved {curved}");
            let rev = h.dispatcher.rev();
            let tried = tried_pixels(&mut h, rev, SceneTrial::Edit(op.clone())).expect(&what);
            fingerprint(h.apply(id, op), &what);
            assert!(page_pixels(&mut h) == tried, "{what}: it is what was shown");
            is_clear(&tried, &what);
            let made = h.inspect().pages[0].edges.last().unwrap().clone();
            let bright = curved || dark;
            assert_eq!(made.look.outline == Some([6, 182, 212]), bright, "{what}");
            assert_eq!(made.orthogonal, !curved, "{what}");
            let request = Request::Scene(SceneRequest::LineParts {
                page: 0,
                edge: made.id,
            });
            let Reply::Scene(SceneReply::LineParts(Some(parts))) = h.send(request, None).0 else {
                panic!("{what}: the connector is not told");
            };
            assert_eq!(parts.curved, curved, "{what}");

            let (_, Payload::Bytes(saved)) = h.send(Request::Export(LocalFormat::Drawio), None)
            else {
                panic!("{what}: no file");
            };
            let mut opened = open_to_edit(&String::from_utf8(saved).unwrap());
            assert!(page_pixels(&mut opened) == tried, "{what}: opened again");
            fingerprint(h.apply(id + 1, SceneOp::Undo), &what);
            assert!(page_pixels(&mut h) == rest, "{what}: one step");
        }
    }
}

/// `near` keeps parts of a unit, so a bend settles in the page exactly where it does here.
#[test]
fn a_bend_near_its_neighbours_goes_away() {
    let mut h = open_to_edit(&one_line("html=1;", &[(120, 45)]));
    let line = line_parts(&mut h);
    let target = SceneTarget::Edge {
        page: 0,
        edge: line.edge,
    };
    let bend = |y: f32, near: f32| SceneOp::Bend {
        target,
        part: LinePart::Bend(0),
        to: at(130.0, y),
        near: (near * NEAR_PARTS) as u32,
        level: false,
    };
    fingerprint(h.apply(1, bend(43.0, 6.0)), "near");
    assert_eq!(line_parts(&mut h).path.len(), 2);
    fingerprint(h.apply(2, SceneOp::Undo), "undo");
    fingerprint(h.apply(3, bend(60.0, 6.0)), "far");
    assert_eq!(line_parts(&mut h).path.len(), 3);
}
