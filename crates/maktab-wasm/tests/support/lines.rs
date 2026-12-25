//! The ends and bends of a connector, moved in the real engine and by the page around it.

use super::*;
use maktab_protocol::web::line::{
    LineAct, LineAsk, LineEnd, LineHandle, LineLook, LinePart, NEAR_PARTS, PIXEL_PARTS,
};
use maktab_wasm::rosoom_line::{LineEndPlace, LineParts};
use maktab_web::rosoom::keys::HeldKey;
use maktab_web::rosoom::outline::nudge_node;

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
    let parts = h.dispatcher.document().line_parts(0, edge);
    parts.expect("the connector is told")
}

fn is_near(a: ScenePoint, b: ScenePoint) -> bool {
    (a.x() - b.x()).abs() < 0.02 && (a.y() - b.y()).abs() < 0.02
}

/// How two lines differ, apart from the numbers the shapes have in this session.
fn other_line(a: &LineParts, b: &LineParts) -> Option<String> {
    let places = |line: &LineParts| {
        let grips = line.grips.iter().map(|(_, at)| *at);
        let ends = line.ends.iter().map(|end| end.at);
        ends.chain(line.path.iter().copied())
            .chain(grips)
            .collect::<Vec<_>>()
    };
    let kinds = |line: &LineParts| {
        let grips: Vec<_> = line.grips.iter().map(|(part, _)| *part).collect();
        (line.spans.clone(), grips, kept_ends(line), line.curved)
    };
    if kinds(a) != kinds(b) {
        return Some(format!("{:?} and {:?}", kinds(a), kinds(b)));
    }
    let (a, b) = (places(a), places(b));
    let same = a.len() == b.len() && a.iter().zip(&b).all(|(a, b)| is_near(*a, *b));
    (!same).then(|| format!("{a:?} and {b:?}"))
}

fn kept_ends(line: &LineParts) -> [(bool, bool); 2] {
    line.ends.map(|end| (end.node.is_some(), end.fixed))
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
/// one undo step, comes back the same from the log, and is the same in the saved file. All
/// that differs is told at once.
#[test]
fn every_change_of_every_connector_is_as_it_was_drawn_and_is_saved() {
    let mut wrong = Vec::new();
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

            let saved = exported(&mut h);
            let mut opened = open_to_edit(&saved);
            let read = line_parts(&mut opened);
            // Where a line meets a shape that it is not fixed to follows from its way.
            let is_far = |(a, b): (&LineEndPlace, &LineEndPlace)| {
                (a.fixed || a.node.is_none()) && !is_near(a.at, b.at)
            };
            if kept_ends(&read) != kept_ends(&now)
                || read.curved != now.curved
                || read.ends.iter().zip(&now.ends).any(is_far)
            {
                wrong.push(format!("{what}: {:?} and {:?}", read.ends, now.ends));
            }
            if let Some(other) = other_line(&read, &now) {
                wrong.push(format!("{what}: {other} in {saved}"));
            }
            if page_pixels(&mut opened) != tried {
                wrong.push(format!("{what}: it looks different in {saved}"));
            }

            both(&mut h, &SceneOp::Undo, &what);
            assert_eq!(line_parts(&mut h), first, "{what}: one step");
            assert!(page_pixels(&mut h) == rest, "{what}: undone");
            assert_eq!(both(&mut h, &SceneOp::Redo, &what), on, "{what}");
            assert!(page_pixels(&mut h) == tried, "{what}: done again");
            both(&mut h, &SceneOp::Undo, &what);
        }
    }
    assert!(wrong.is_empty(), "opened again: {}", wrong.join("\n"));
}

fn exported(h: &mut RosoomHarness) -> String {
    let (_, saved) = h.send(Request::Export(LocalFormat::Drawio), None);
    let Payload::Bytes(saved) = saved else {
        panic!("no file");
    };
    String::from_utf8(saved).unwrap()
}

/// A curve without bends finds its way by itself. After its file was saved and opened again
/// it still does: it goes along with its shape as it would have without that.
#[test]
fn a_saved_curve_still_finds_its_own_way() {
    let mut h = open_to_edit(&one_line("curved=1;html=1;", &[]));
    let edge = line_parts(&mut h).edge;
    let end = SceneOp::SetEnd {
        target: SceneTarget::Edge { page: 0, edge },
        start: false,
        to: LineEnd::Free(ScenePoint::new(150.0, 220.0).unwrap()),
    };
    fingerprint(h.apply(1, end), "the end is let go");
    for round in 0..2 {
        let what = format!("round {round}");
        let mut opened = open_to_edit(&exported(&mut h));
        let move_first = |h: &mut RosoomHarness| {
            let before = line_parts(h);
            let node = h.inspect().pages[0].nodes[0].id;
            let moved = SceneOp::Move {
                target: SceneTarget::Node { page: 0, node },
                delta: SceneDelta::new(30.0, 60.0).unwrap(),
            };
            fingerprint(h.apply(2 + round, moved), &what);
            let now = line_parts(h);
            assert!(now.drawn != before.drawn, "{what}: it went along");
            now
        };
        let (here, there) = (move_first(&mut h), move_first(&mut opened));
        let bends = there.grips.iter();
        let bends = bends.filter(|(part, _)| matches!(part, LinePart::Bend(_)));
        assert_eq!(bends.count(), 0, "{what}: {:?}", there.grips);
        assert_eq!(other_line(&here, &there), None, "{what}");
        let mut drawn = here.drawn.iter().zip(&there.drawn);
        assert_eq!(here.drawn.len(), there.drawn.len(), "{what}");
        assert!(drawn.all(|(a, b)| is_near(*a, *b)), "{what}: the same way");
        assert!(page_pixels(&mut h) == page_pixels(&mut opened), "{what}");
        h = opened;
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

const fn ask(page: u32, edge: u64) -> LineAsk {
    LineAsk {
        page,
        edge,
        pixel: PIXEL_PARTS as u32,
        focus: None,
        drag: None,
    }
}

/// A connector that is not there, or that is locked, has no handles.
#[test]
fn a_locked_connector_has_nothing_to_take_hold_of() {
    let xml = one_line("html=1;locked=1;", &[]);
    let mut h = open_to_edit(&xml);
    let edge = h.inspect().pages[0].edges[0].id;
    for (page, edge) in [(0, edge), (0, 9_999), (7, edge)] {
        let ask = Request::Scene(SceneRequest::Line(ask(page, edge)));
        let reply = h.send(ask, None).0;
        assert!(
            matches!(reply, Reply::Scene(SceneReply::Line(None))),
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
    show_drag(shell);
    assert!(shell.editor.line_rev().is_some(), "the handles are there");
    target
}

/// The selected connector as the worker has it.
fn parts(shell: &DiagramShell) -> LineParts {
    let (page, edge) = shell.editor.line_target().expect("a connector");
    let parts = shell.document().line_parts(page, edge);
    parts.expect("its parts")
}

/// The place of a handle among those that are shown.
fn mark_of(shell: &DiagramShell, handle: LineHandle) -> Option<usize> {
    let mut marks = shell.editor.line_marks().iter();
    marks.position(|mark| mark.handle == handle)
}

/// Drag what is at `from` to `to`, and let go of it there.
fn drag_line(
    shell: &mut DiagramShell,
    handle: Option<LineHandle>,
    from: ScenePoint,
    to: (f32, f32),
) {
    let index = handle.map(|handle| mark_of(shell, handle).expect("it is shown"));
    shell.editor.begin_line(index, from, None).unwrap();
    show_drag(shell);
    drag_to(shell, to.0, to.1);
    let_go_of_it(shell);
}

/// How often the document was changed, and what the log has.
fn done(shell: &DiagramShell) -> (u32, usize) {
    (shell.sup.rev(), shell.sup.journal().len())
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
        for (part, from) in parts(&shell).grips {
            for (dx, dy, shift) in [
                (16.0, 24.0, false),
                (3.0, 30.0, false),
                (30.0, 1.0, false),
                (14.0, 40.0, true),
            ] {
                let what = format!("{kind}: {part:?} by {dx}, {dy}, {shift}");
                // One without room for a handle is held by the line itself.
                let index = mark_of(&shell, LineHandle::Part(part));
                shell.editor.begin_line(index, from, None).unwrap();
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
                let shown = shell.screens.last().unwrap().clone();
                let (before, was) = (parts(&shell), done(&shell));
                let_go_of_it(&mut shell);
                assert!(*shell.screens.last().unwrap() == shown, "{what}: as shown");
                let now = parts(&shell);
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
                if now == before {
                    assert_eq!(done(&shell), was, "{what}: nothing was done");
                } else {
                    assert_eq!(done(&shell), (was.0 + 1, was.1 + 1), "{what}");
                    shell.edit(SceneOp::Undo);
                }
                assert_eq!(parts(&shell), before, "{what}");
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
    let rest = shell.screens.last().unwrap().clone();
    let from = parts(&shell).ends[1].at;
    let c = shell.editor.active_page_summary().unwrap().nodes[2].clone();
    let goal = |shell: &DiagramShell| shell.editor.line().unwrap().goal.clone();
    let press = |shell: &mut DiagramShell| {
        let end = mark_of(shell, LineHandle::End);
        shell.editor.begin_line(end, from, None).unwrap();
        show_drag(shell);
    };
    press(&mut shell);
    assert_eq!(shell.editor.trial(), None, "a press is no drag");

    drag_to(&mut shell, 180.0, 150.0);
    assert_eq!(goal(&shell), None, "nothing is there");
    let held = shell.editor.line_marks()[mark_of(&shell, LineHandle::End).unwrap()];
    assert!((held.look, held.away) == (LineLook::Free, false));
    assert!(is_near(held.at, at(180.0, 150.0)));

    // On the shape, then near the middle of its right side.
    drag_to(&mut shell, 100.0, 200.0);
    let on = goal(&shell).expect("the shape is marked");
    assert_eq!((on.bounds, on.hot), (c.bounds, None));
    drag_to(&mut shell, 143.0, 203.0);
    let on = goal(&shell).expect("the shape is marked");
    let hot = on.points[usize::from(on.hot.expect("a point"))];
    assert!(is_near(hot, at(140.0, 200.0)), "{hot:?}");
    let shown = shell.screens.last().unwrap().clone();

    // The shape at the other end is no place for it: let go there it stays where it was.
    drag_to(&mut shell, 50.0, 40.0);
    assert_eq!(goal(&shell), None);
    assert!(*shell.screens.last().unwrap() == rest);
    let_go_of_it(&mut shell);
    assert_eq!(done(&shell), (0, 0));

    press(&mut shell);
    drag_to(&mut shell, 143.0, 203.0);
    let_go_of_it(&mut shell);
    assert!(*shell.screens.last().unwrap() == shown);
    assert_eq!(done(&shell), (1, 1));
    let landed = parts(&shell);
    assert_eq!(landed.ends[1].node, Some(c.id));
    assert!(landed.ends[1].fixed && is_near(landed.ends[1].at, hot));

    let marks = shell.editor.line_marks().to_vec();
    shell.break_worker();
    show_drag(&mut shell);
    assert_eq!(shell.sup.rev(), 1);
    assert_eq!(parts(&shell), landed, "the log has it");
    assert_eq!(shell.editor.line_marks(), marks);
    assert!(*shell.screens.last().unwrap() == shown);
}

/// A key on the handle that has the focus.
fn key(shell: &mut DiagramShell, act: LineAct) {
    let op = shell.editor.line_key(act).expect("a handle has the focus");
    shell.edit(op);
    show_drag(shell);
}

fn focus(shell: &mut DiagramShell, handle: LineHandle) {
    let index = mark_of(shell, handle).expect("it is shown");
    shell.editor.focus_line(index);
    show_drag(shell);
}

fn by(dx: f32, dy: f32) -> LineAct {
    LineAct::Move(SceneDelta::new(dx, dy).unwrap())
}

fn bend(shell: &DiagramShell) -> Option<ScenePoint> {
    let line = parts(shell);
    let mut grips = line.grips.iter();
    grips
        .find(|(part, _)| matches!(part, LinePart::Bend(_)))
        .map(|(_, at)| *at)
}

/// All of it from the keyboard, also when the keys are faster than the worker.
#[test]
fn the_keys_move_ends_and_bends_and_none_is_lost() {
    let mut shell = open_shell(&one_line("html=1;", &[(120, 100)]));
    select_line(&mut shell);
    focus(&mut shell, LineHandle::Part(LinePart::Bend(0)));
    key(&mut shell, by(10.0, 0.0));
    assert!(is_near(bend(&shell).unwrap(), at(130.0, 100.0)));
    // Four more before the answer to the first of them.
    shell.hold = true;
    for _ in 0..4 {
        key(&mut shell, by(0.0, 10.0));
    }
    shell.let_go();
    assert!(is_near(bend(&shell).unwrap(), at(130.0, 140.0)));
    key(&mut shell, LineAct::Remove);
    assert_eq!(bend(&shell), None);
    // As in the app nothing of the line is selected then, so one more takes nothing out.
    assert_eq!(shell.editor.line_focus(), None);
    assert_eq!(shell.editor.line_key(LineAct::Remove), None);
    shell.edit(SceneOp::Undo);
    assert!(is_near(bend(&shell).unwrap(), at(130.0, 140.0)));

    // A middle that becomes a bend is still what the keys move.
    show_drag(&mut shell);
    focus(&mut shell, LineHandle::Part(LinePart::Leg(0)));
    let was = shell.editor.line_marks()[shell.editor.line_focus().unwrap()].at;
    shell.hold = true;
    for _ in 0..3 {
        key(&mut shell, by(0.0, 10.0));
    }
    shell.let_go();
    let now = shell.editor.line_marks()[shell.editor.line_focus().unwrap()];
    assert_eq!(now.look, LineLook::Bend);
    assert!(is_near(now.at, at(was.x(), was.y() + 30.0)), "{now:?}");
    assert_eq!(parts(&shell).path.len(), 4, "one bend more");

    // The end goes to the only other shape, around its points, and off it.
    let end = |shell: &DiagramShell| parts(shell).ends[1];
    let c = shell.editor.active_page_summary().unwrap().nodes[2].id;
    focus(&mut shell, LineHandle::End);
    let next = LineAct::Shape {
        back: false,
        rtl: false,
    };
    key(&mut shell, next);
    assert_eq!((end(&shell).node, end(&shell).fixed), (Some(c), false));
    key(&mut shell, LineAct::Point { back: false });
    let on = end(&shell);
    assert!(on.node == Some(c) && on.fixed);
    key(&mut shell, LineAct::Point { back: true });
    assert!(!end(&shell).fixed);
    key(&mut shell, LineAct::Point { back: true });
    assert!(end(&shell).fixed && !is_near(end(&shell).at, on.at));
    let was = end(&shell).at;
    key(&mut shell, by(20.0, 10.0));
    assert_eq!(end(&shell).node, None);
    assert!(is_near(end(&shell).at, at(was.x() + 20.0, was.y() + 10.0)));
}

/// An arrow key, and what the page remembers of it.
#[derive(Default)]
struct Keys {
    held: HeldKey,
    now: f64,
}

impl Keys {
    /// The key goes down, or repeats, so many milliseconds after the last time.
    fn send(&mut self, shell: &mut DiagramShell, key: &str, repeats: bool, ms: f64, op: SceneOp) {
        self.now += ms;
        self.held.hear(key);
        let op = self.held.press(key, repeats, self.now, op);
        shell.edit(op);
        show_drag(shell);
    }

    /// The key is held down: it moves what is selected so many times, to the right.
    fn hold(&mut self, shell: &mut DiagramShell, moves: usize) {
        for i in 0..moves {
            let op = to_the_right(shell);
            let ms = if i == 1 { 500.0 } else { 33.0 };
            self.send(shell, "ArrowRight", i > 0, ms, op);
        }
    }

    /// It is still down, and goes on after so many milliseconds.
    fn go_on(&mut self, shell: &mut DiagramShell, ms: f64) {
        for ms in [ms, 33.0, 33.0] {
            let op = to_the_right(shell);
            self.send(shell, "ArrowRight", true, ms, op);
        }
    }
}

/// What the page makes of the right arrow.
fn to_the_right(shell: &DiagramShell) -> SceneOp {
    let editor = &shell.editor;
    if let Some(SceneTarget::Node { node, .. }) = editor.selected {
        let page = editor.active_page_summary().unwrap();
        return nudge_node(page, node, 10.0, 0.0).unwrap();
    }
    let handle = editor.line_key(by(10.0, 0.0));
    let line = || editor.nudge_line(10.0, 0.0);
    handle.or_else(line).expect("something is selected")
}

fn select_third(shell: &mut DiagramShell) {
    let node = shell.editor.active_page_summary().unwrap().nodes[2].id;
    shell
        .editor
        .select(Some(SceneTarget::Node { page: 0, node }));
    show_drag(shell);
}

/// Take back all there is. How many steps it was.
fn undo_all(shell: &mut DiagramShell) -> usize {
    let mut steps = 0;
    while shell.editor.summary.as_ref().unwrap().can_undo {
        shell.edit(SceneOp::Undo);
        steps += 1;
    }
    steps
}

/// A held arrow key is one undo step for whatever it moves, however long it is held, also
/// when it is faster than the worker, and when the worker breaks on the way.
#[test]
fn a_held_arrow_key_is_one_step_whatever_it_moves() {
    type Select = fn(&mut DiagramShell);
    let selections: [(&str, Select); 5] = [
        ("a shape", select_third),
        ("a connector", |shell| {
            select_line(shell);
        }),
        ("a bend", |shell| {
            select_line(shell);
            focus(shell, BEND(0));
        }),
        ("a middle that becomes a bend", |shell| {
            select_line(shell);
            focus(shell, LEG(0));
        }),
        ("an end", |shell| {
            select_line(shell);
            focus(shell, LineHandle::End);
        }),
    ];
    for (what, select) in selections {
        let mut shell = open_shell(&one_line("html=1;", &[(120, 100)]));
        let state = |shell: &DiagramShell| shell.document().fingerprint();
        let before = state(&shell);
        select(&mut shell);
        let mut keys = Keys::default();
        keys.hold(&mut shell, 20);
        shell.break_worker();
        show_drag(&mut shell);
        shell.hold = true;
        keys.go_on(&mut shell, 33.0);
        shell.let_go();
        show_drag(&mut shell);
        assert_eq!(done(&shell), (23, 23), "{what}: none is lost");
        let after = state(&shell);
        assert!(after != before, "{what}");
        shell.edit(SceneOp::Undo);
        assert!(state(&shell) == before, "{what}: one step");
        assert_eq!(undo_all(&mut shell), 0, "{what}");
        shell.edit(SceneOp::Redo);
        assert!(state(&shell) == after, "{what}: done again");
        // The log gives a new worker the same steps.
        shell.break_worker();
        assert!(state(&shell) == after, "{what}");
        assert_eq!(undo_all(&mut shell), 1, "{what}");
        assert!(state(&shell) == before, "{what}");
    }
}

/// What happens while the key is held, and how many undo steps there are after it went on.
#[test]
fn what_ends_the_step_of_a_held_arrow_key() {
    type Meanwhile = fn(&mut DiagramShell, &mut Keys);
    let cases: [(&str, f64, usize, Meanwhile); 13] = [
        ("nothing", 33.0, 1, |_, _| {}),
        ("a pause of three seconds", 3_000.0, 1, |_, _| {}),
        ("a longer pause", 3_001.0, 2, |_, _| {}),
        ("Shift", 33.0, 1, |_, keys| keys.held.hear("Shift")),
        ("the file is saved", 33.0, 1, |shell, _| save(shell)),
        // A press, another window or another tab: the page hears of them.
        ("a click", 33.0, 2, |_, keys| keys.held.let_go()),
        ("Tab", 33.0, 2, |_, keys| keys.held.hear("Tab")),
        ("the same key again", 33.0, 2, |shell, keys| {
            let op = to_the_right(shell);
            keys.send(shell, "ArrowRight", false, 33.0, op);
        }),
        ("another arrow key", 33.0, 3, |shell, keys| {
            let op = to_the_right(shell);
            keys.send(shell, "ArrowDown", true, 33.0, op);
        }),
        // The rest the engine finds out by itself.
        ("another edit", 33.0, 3, |shell, _| {
            let op = name_third(shell, "New");
            shell.edit(op);
        }),
        ("another edit, taken back", 33.0, 2, |shell, _| {
            let op = name_third(shell, "New");
            shell.edit(op);
            shell.edit(SceneOp::Undo);
        }),
        ("undone and done again", 33.0, 2, |shell, _| {
            shell.edit(SceneOp::Undo);
            shell.edit(SceneOp::Redo);
        }),
        ("a command that changes nothing", 33.0, 2, |shell, _| {
            // The connector is attached at both ends and has no bends.
            let edge = shell.editor.active_page_summary().unwrap().edges[0].id;
            let rev = shell.sup.rev();
            shell.edit(SceneOp::Move {
                target: SceneTarget::Edge { page: 0, edge },
                delta: SceneDelta::new(10.0, 0.0).unwrap(),
            });
            assert_eq!(shell.sup.rev(), rev);
        }),
    ];
    let x = |shell: &DiagramShell| {
        let page = shell.editor.active_page_summary().unwrap();
        page.nodes[2].bounds.x()
    };
    for (what, ms, steps, meanwhile) in cases {
        let mut shell = open_shell(&one_line("html=1;", &[]));
        select_third(&mut shell);
        let start = x(&shell);
        let mut keys = Keys::default();
        keys.hold(&mut shell, 3);
        meanwhile(&mut shell, &mut keys);
        keys.go_on(&mut shell, ms);
        assert!(x(&shell) >= start + 60.0, "{what}: every move is there");
        assert_eq!(undo_all(&mut shell), steps, "{what}");
        assert_eq!(x(&shell), start, "{what}");
    }

    // Undo takes back all of it although the key is still down, which then starts anew.
    let mut shell = open_shell(&one_line("html=1;", &[]));
    select_third(&mut shell);
    let start = x(&shell);
    let mut keys = Keys::default();
    keys.hold(&mut shell, 5);
    shell.edit(SceneOp::Undo);
    assert_eq!(x(&shell), start);
    keys.go_on(&mut shell, 33.0);
    assert_eq!(x(&shell), start + 30.0);
    assert_eq!(undo_all(&mut shell), 1);
    assert_eq!(x(&shell), start);
}

const SQUARE: LineKind = (
    "square",
    "edgeStyle=orthogonalEdgeStyle;rounded=0;html=1;",
    &[(130, 40), (130, 100), (240, 100)],
);

/// The text of the third shape.
fn third(shell: &DiagramShell) -> String {
    let page = shell.editor.active_page_summary().unwrap();
    page.nodes[2].label.clone()
}

fn name_third(shell: &DiagramShell, text: &str) -> SceneOp {
    let node = shell.editor.active_page_summary().unwrap().nodes[2].id;
    SceneOp::Label {
        target: SceneTarget::Node { page: 0, node },
        text: text.into(),
        rtl: None,
    }
}

fn save(shell: &mut DiagramShell) {
    let actions = shell.sup.export_when_idle(LocalFormat::Drawio).unwrap();
    shell.perform(actions);
}

/// A drag or a key that changes nothing is no edit: what was saved is still saved, and Undo
/// takes back the edit before it.
#[test]
fn what_changes_nothing_is_no_edit() {
    let level = |part: &LinePart| matches!(part, LinePart::Segment { upright: false, .. });
    let mut shell = open_shell(&one_line(SQUARE.1, SQUARE.2));
    let first = third(&shell);
    shell.edit(name_third(&shell, "Before"));
    save(&mut shell);
    shell.editor.saved_rev = shell.sup.rev();
    select_line(&mut shell);
    let (was, before) = (done(&shell), parts(&shell));
    let rest = shell.screens.last().unwrap().clone();
    let still_saved = |shell: &DiagramShell, what: &str| {
        assert_eq!(done(shell), was, "{what}");
        assert_eq!(parts(shell), before, "{what}");
        assert_eq!(shell.editor.expected_rev(), was.0, "{what}");
        assert!(
            !shell.editor.has_unsaved_work(),
            "{what}: it is still saved"
        );
        assert!(*shell.screens.last().unwrap() == rest, "{what}");
        assert_eq!(shell.editor.line_rev(), Some(was.0), "{what}");
    };
    // A level part goes up and down only.
    let grips = before.grips.iter();
    let (part, from) = *grips.clone().find(|(part, _)| level(part)).unwrap();
    let sideways = (from.x() + 25.0, from.y());
    drag_line(&mut shell, None, from, sideways);
    still_saved(&shell, "a level part sideways");
    // An end let go on the shape it is on already.
    let end = before.ends[1].at;
    drag_line(&mut shell, Some(LineHandle::End), end, (240.0, 40.0));
    still_saved(&shell, "an end where it was");
    if mark_of(&shell, LineHandle::Part(part)).is_some() {
        focus(&mut shell, LineHandle::Part(part));
        key(&mut shell, by(10.0, 0.0));
        still_saved(&shell, "a level part sideways with a key");
    }
    shell.edit(SceneOp::Undo);
    assert_eq!(third(&shell), first, "Undo takes the edit before");

    // Attached at both ends and without bends, the arrows cannot move it.
    let mut shell = open_shell(&one_line("html=1;", &[]));
    shell.edit(name_third(&shell, "Before"));
    select_line(&mut shell);
    let was = done(&shell);
    let op = shell.editor.nudge_line(10.0, 0.0).unwrap();
    shell.edit(op);
    assert_eq!(done(&shell), was);
    shell.edit(SceneOp::Undo);
    assert_eq!(third(&shell), first);

    // Attached to nothing, the whole of it is dragged, and the grid takes a small drag away.
    let mut shell = open_shell(&wired_diagram());
    let first = third(&shell);
    shell.edit(name_third(&shell, "Before"));
    let edge = shell.editor.active_page_summary().unwrap().edges[1].id;
    let line = SceneTarget::Edge { page: 0, edge };
    shell.editor.select(Some(line));
    show_drag(&mut shell);
    let (was, before) = (done(&shell), parts(&shell));
    assert!(before.ends.iter().all(|end| end.node.is_none()));
    let drag = |shell: &mut DiagramShell, dx: f32, dy: f32| {
        shell
            .editor
            .begin_line(None, at(150.0, 35.0), None)
            .unwrap();
        let input = DragInput {
            shift: false,
            alt: false,
            ctrl: false,
            grid: 10.0,
            threshold: 0.0,
        };
        let to = at(150.0 + dx, 35.0 + dy);
        shell.editor.update_drag(to, input).unwrap();
        show_drag(shell);
        let_go_of_it(shell);
    };
    drag(&mut shell, 4.0, -3.0);
    assert_eq!((done(&shell), parts(&shell)), (was, before.clone()));
    drag(&mut shell, 14.0, -3.0);
    assert_eq!(done(&shell), (was.0 + 1, was.1 + 1));
    let went = parts(&shell).ends[1].at.x() - before.ends[1].at.x();
    assert!((went - 10.0).abs() < 0.02, "{went}");
    shell.edit(SceneOp::Undo);
    shell.edit(SceneOp::Undo);
    assert_eq!(third(&shell), first, "Undo takes the edit before");
}

fn bends(shell: &DiagramShell) -> Vec<ScenePoint> {
    let line = parts(shell);
    let bends = line.grips.iter();
    bends
        .filter(|(part, _)| matches!(part, LinePart::Bend(_)))
        .map(|(_, at)| *at)
        .collect()
}

/// The handle with the focus.
fn focused(shell: &DiagramShell) -> Option<LineHandle> {
    let index = shell.editor.line_focus()?;
    Some(shell.editor.line_marks()[index].handle)
}

const LEG: fn(u32) -> LineHandle = |i| LineHandle::Part(LinePart::Leg(i));
const BEND: fn(u32) -> LineHandle = |i| LineHandle::Part(LinePart::Bend(i));

/// The keys go on to the next part before the first answer. What was moved before it moves
/// that part too, or gives it another number, and it is still that part they move.
#[test]
fn keys_ahead_of_the_worker_move_the_part_they_are_on() {
    // A bend, then the middle behind it, whose place changes with the bend.
    let mut shell = open_shell(&one_line("html=1;", &[(120, 100)]));
    select_line(&mut shell);
    let leg = shell.editor.line_marks()[mark_of(&shell, LEG(1)).unwrap()].at;
    focus(&mut shell, BEND(0));
    shell.hold = true;
    key(&mut shell, by(0.0, 10.0));
    focus(&mut shell, LEG(1));
    key(&mut shell, by(0.0, 10.0));
    // The same key again goes on with the bend it has made.
    key(&mut shell, by(0.0, 10.0));
    shell.let_go();
    show_drag(&mut shell);
    assert_eq!(done(&shell), (3, 3));
    let now = bends(&shell);
    assert_eq!(now.len(), 2, "a new bend is made: {now:?}");
    assert!(is_near(now[0], at(120.0, 110.0)), "{now:?}");
    assert!((now[1].x() - leg.x()).abs() < 10.0 && now[1].y() > leg.y() + 20.0);
    assert_eq!(focused(&shell), Some(BEND(1)));

    // A middle, then the bend behind it, which has another number once the middle is a bend.
    let mut shell = open_shell(&one_line("html=1;", &[(120, 100)]));
    select_line(&mut shell);
    let leg = shell.editor.line_marks()[mark_of(&shell, LEG(0)).unwrap()].at;
    focus(&mut shell, LEG(0));
    shell.hold = true;
    key(&mut shell, by(0.0, 10.0));
    focus(&mut shell, BEND(0));
    key(&mut shell, by(10.0, 0.0));
    shell.let_go();
    show_drag(&mut shell);
    let now = bends(&shell);
    assert_eq!(now.len(), 2, "{now:?}");
    assert!(is_near(now[0], at(leg.x(), leg.y() + 10.0)), "{now:?}");
    assert!(is_near(now[1], at(130.0, 100.0)), "{now:?}");
    assert_eq!(focused(&shell), Some(BEND(1)));
}

/// Several edits have no answer yet, and the keys go back to a part that was moved before the
/// last of them. A middle made into a bend stays that bend, and no third one is made.
#[test]
fn keys_that_come_back_to_a_part_still_move_that_part() {
    let mut shell = open_shell(&one_line("html=1;", &[(120, 100)]));
    select_line(&mut shell);
    let leg = shell.editor.line_marks()[mark_of(&shell, LEG(0)).unwrap()].at;
    shell.hold = true;
    for _ in 0..2 {
        focus(&mut shell, LEG(0));
        key(&mut shell, by(0.0, 10.0));
        focus(&mut shell, BEND(0));
        key(&mut shell, by(10.0, 0.0));
    }
    shell.let_go();
    show_drag(&mut shell);
    assert_eq!(done(&shell), (4, 4));
    let now = bends(&shell);
    assert_eq!(now.len(), 2, "{now:?}");
    assert!(is_near(now[0], at(leg.x(), leg.y() + 20.0)), "{now:?}");
    assert!(is_near(now[1], at(140.0, 100.0)), "{now:?}");
    assert_eq!(focused(&shell), Some(BEND(1)));
    // What was called so before is no part of it any more once the page knows them all.
    focus(&mut shell, BEND(0));
    key(&mut shell, by(0.0, 10.0));
    let now = bends(&shell);
    assert!(is_near(now[0], at(leg.x(), leg.y() + 30.0)), "{now:?}");
    assert!(is_near(now[1], at(140.0, 100.0)), "{now:?}");
}

/// The page has the answer to all that was done before. What a bend was called then says
/// nothing about the bend that has that name and place now.
#[test]
fn answered_edits_say_nothing_about_what_is_there_now() {
    let there = at(120.0, 100.0);
    // Up and down again: the bend is where it was at first.
    let mut moved = open_shell(&one_line("html=1;", &[(120, 100)]));
    select_line(&mut moved);
    focus(&mut moved, BEND(0));
    key(&mut moved, by(0.0, -50.0));
    key(&mut moved, by(0.0, 50.0));
    // Taken out, and another one made at exactly that place.
    let mut made = open_shell(&one_line("html=1;", &[(120, 100)]));
    select_line(&mut made);
    focus(&mut made, BEND(0));
    key(&mut made, LineAct::Remove);
    let middle = made.editor.line_marks()[mark_of(&made, LEG(0)).unwrap()].at;
    drag_line(&mut made, Some(LEG(0)), middle, (there.x(), there.y()));

    for mut shell in [moved, made] {
        assert_eq!(bends(&shell), [there]);
        let before = done(&shell).1;
        let leg = shell.editor.line_marks()[mark_of(&shell, LEG(0)).unwrap()].at;
        focus(&mut shell, LEG(0));
        shell.hold = true;
        key(&mut shell, by(0.0, 10.0));
        focus(&mut shell, BEND(0));
        key(&mut shell, by(10.0, 0.0));
        shell.let_go();
        show_drag(&mut shell);
        let now = bends(&shell);
        assert_eq!(now.len(), 2, "{now:?}");
        assert!(is_near(now[0], at(leg.x(), leg.y() + 10.0)), "{now:?}");
        assert!(is_near(now[1], at(130.0, 100.0)), "{now:?}");
        assert_eq!(done(&shell).1, before + 2, "neither was dropped");
        assert_eq!(focused(&shell), Some(BEND(1)));
    }
}

/// A bend is taken out, and the page still shows it. What is sent for it then goes to no
/// other bend.
#[test]
fn a_key_for_a_bend_that_is_gone_moves_no_other() {
    let mut shell = open_shell(&one_line("html=1;", &[(90, 100), (120, 140)]));
    select_line(&mut shell);
    let was = bends(&shell);
    assert_eq!(was.len(), 2);
    shell.hold = true;
    focus(&mut shell, BEND(0));
    key(&mut shell, LineAct::Remove);
    focus(&mut shell, BEND(0));
    key(&mut shell, by(0.0, 10.0));
    focus(&mut shell, BEND(1));
    key(&mut shell, by(10.0, 0.0));
    shell.let_go();
    show_drag(&mut shell);
    let now = bends(&shell);
    assert_eq!(now.len(), 1, "{now:?}");
    assert!(
        is_near(now[0], at(was[1].x() + 10.0, was[1].y())),
        "{now:?}"
    );
    assert_eq!(done(&shell).1, 2, "the key in between was no edit");
}

/// Undo moves the middle that has the focus along with the bend beside it. The focus stays.
#[test]
fn undo_leaves_the_focus_on_its_part() {
    let mut shell = open_shell(&one_line("html=1;", &[(120, 100)]));
    select_line(&mut shell);
    focus(&mut shell, BEND(0));
    key(&mut shell, by(0.0, 20.0));
    focus(&mut shell, LEG(1));
    let was = parts(&shell);
    shell.edit(SceneOp::Undo);
    show_drag(&mut shell);
    assert_ne!(parts(&shell), was);
    assert_eq!(focused(&shell), Some(LEG(1)));
    key(&mut shell, by(0.0, 10.0));
    let now = bends(&shell);
    assert!(
        now.len() == 2 && is_near(now[0], at(120.0, 100.0)),
        "{now:?}"
    );
}

/// Undo while a middle is dragged: the drag goes on with that middle, and what is let go is
/// what was seen.
#[test]
fn a_dragged_middle_stays_in_the_hand_through_undo() {
    let mut shell = open_shell(&one_line("html=1;", &[(120, 100)]));
    select_line(&mut shell);
    focus(&mut shell, BEND(0));
    key(&mut shell, by(0.0, 20.0));
    let index = mark_of(&shell, LEG(1)).unwrap();
    let from = shell.editor.line_marks()[index].at;
    shell.editor.begin_line(Some(index), from, None).unwrap();
    let to = (from.x() + 5.0, from.y() + 40.0);
    drag_to(&mut shell, to.0, to.1);
    shell.edit(SceneOp::Undo);
    show_drag(&mut shell);
    let marks = shell.editor.line_marks().iter();
    let held: Vec<_> = marks.filter(|mark| !mark.away).collect();
    assert_eq!(held.len(), 1);
    assert_eq!(held[0].handle, LEG(1));
    assert!(is_near(held[0].at, at(to.0, to.1)));
    let shown = shell.screens.last().unwrap().clone();
    let_go_of_it(&mut shell);
    assert!(*shell.screens.last().unwrap() == shown, "as it was shown");
    let now = bends(&shell);
    assert_eq!(now.len(), 2, "{now:?}");
    assert!(is_near(now[0], at(120.0, 100.0)), "the bend is back");
    assert!(is_near(now[1], at(to.0, to.1)), "{now:?}");
    shell.edit(SceneOp::Undo);
    assert_eq!(bends(&shell).len(), 1, "one step");
}

/// What cannot be turned, and the row of a table made wider, which is always as wide as the
/// table: no edit either, and it is shown as it is.
#[test]
fn what_stays_as_it_is_leaves_nothing_to_undo() {
    let mut cells = table_cells();
    cells.push(r#"<mxCell id="g" value="" style="group" vertex="1" connectable="0" parent="1"><mxGeometry x="10" y="10" width="100" height="60" as="geometry"/></mxCell><mxCell id="in" value="In" style="html=1;" vertex="1" parent="g"><mxGeometry x="10" y="10" width="60" height="30" as="geometry"/></mxCell>"#.to_owned());
    cells.push(r#"<mxCell id="k" value="Pod" style="shape=mxgraph.kubernetes.icon2;prIcon=pod;html=1;" vertex="1" parent="1"><mxGeometry x="200" y="130" width="50" height="48" as="geometry"/></mxCell>"#.to_owned());
    let mut shell = open_shell(&table_diagram(&cells));
    let nodes = shell.editor.active_page_summary().unwrap().nodes.clone();
    let find = |label: &str| {
        let node = nodes.iter().find(|node| node.label == label);
        let node = node.unwrap_or_else(|| panic!("{label} is listed"));
        let target = SceneTarget::Node {
            page: 0,
            node: node.id,
        };
        (target, node.bounds)
    };
    let turn = |target| SceneOp::Rotate {
        target,
        angle: SceneAngle::new(30.0).unwrap(),
    };
    let (shape, _) = find("In");
    let (row, b) = find("q");
    let ops = [
        ("a table", turn(find("t").0)),
        ("a group", turn(find("").0)),
        ("a logo", turn(find("Pod").0)),
        (
            "a row sideways",
            SceneOp::Resize {
                target: row,
                bounds: SceneRect::new(b.x(), b.y(), b.w() + 40.0, b.h()).unwrap(),
            },
        ),
    ];
    let named = |text: &str| SceneOp::Label {
        target: shape,
        text: text.into(),
        rtl: None,
    };
    shell.edit(named("Before"));
    let (was, before) = (
        done(&shell),
        shell.editor.active_page_summary().unwrap().clone(),
    );
    for (what, op) in ops {
        shell.edit(op);
        assert_eq!(done(&shell), was, "{what}");
        let now = shell.editor.active_page_summary().unwrap();
        assert_eq!(*now, before, "{what}: it is shown as it is");
        assert_eq!(shell.editor.expected_rev(), was.0, "{what}");
    }
    // What does change is an edit as before.
    shell.edit(turn(shape));
    assert_eq!(done(&shell), (was.0 + 1, was.1 + 1));
    shell.edit(SceneOp::Undo);
    shell.edit(SceneOp::Undo);
    let page = shell.editor.active_page_summary().unwrap();
    assert!(page.nodes.iter().any(|node| node.label == "In"));
}

/// What was done after an edit that changes nothing, and a save that waited for all of it,
/// go on when it is answered. The log can be replayed.
#[test]
fn edits_and_a_save_go_on_behind_an_edit_that_changes_nothing() {
    let mut shell = open_shell(&one_line(SQUARE.1, SQUARE.2));
    select_line(&mut shell);
    let end = parts(&shell).ends[1].at;
    shell.hold = true;
    drag_line(&mut shell, Some(LineHandle::End), end, (240.0, 40.0));
    shell.edit(name_third(&shell, "After"));
    save(&mut shell);
    assert!(shell.saved.is_empty());
    shell.let_go();
    show_drag(&mut shell);
    assert_eq!(shell.saved, [LocalFormat::Drawio]);
    assert_eq!((done(&shell), third(&shell)), ((1, 1), "After".to_owned()));
    assert_eq!(shell.editor.expected_rev(), 1);
    assert_eq!(shell.editor.line_rev(), Some(1));
    shell.break_worker();
    assert_eq!((done(&shell), third(&shell)), ((1, 1), "After".to_owned()));
}

/// The hand is faster than the worker: a drag that starts before the last one is answered
/// goes on from where that one ends.
#[test]
fn a_second_quick_drag_is_not_lost() {
    for bent in [true, false] {
        let bends: &[(i32, i32)] = if bent { &[(120, 100)] } else { &[] };
        let mut shell = open_shell(&one_line("html=1;", bends));
        select_line(&mut shell);
        let part = if bent {
            LinePart::Bend(0)
        } else {
            LinePart::Leg(0)
        };
        let handle = LineHandle::Part(part);
        let from = shell.editor.line_marks()[mark_of(&shell, handle).unwrap()].at;
        let index = mark_of(&shell, handle);
        shell.editor.begin_line(index, from, None).unwrap();
        drag_to(&mut shell, 130.0, 120.0);
        shell.hold = true;
        let_go_of_it(&mut shell);
        // It is still called what it was, and stands where it was let go.
        assert!(is_near(
            shell.editor.line_marks()[index.unwrap()].at,
            at(130.0, 120.0)
        ));
        shell
            .editor
            .begin_line(index, at(130.0, 120.0), None)
            .unwrap();
        drag_to(&mut shell, 160.0, 150.0);
        let_go_of_it(&mut shell);
        shell.let_go();
        show_drag(&mut shell);
        assert_eq!(done(&shell), (2, 2), "bent: {bent}");
        assert!(is_near(bend(&shell).unwrap(), at(160.0, 150.0)));
        assert_eq!(parts(&shell).path.len(), 3, "it is one bend");
        shell.edit(SceneOp::Undo);
        assert!(is_near(bend(&shell).unwrap(), at(130.0, 120.0)));
    }
}

/// Another connector or none is selected and then this one again: its handles come anew, and
/// what is pressed before they are there is what is there now.
#[test]
fn no_drag_starts_from_old_places() {
    let mut shell = open_shell(&one_line("html=1;", &[(120, 100)]));
    let line = select_line(&mut shell);
    shell.hold = true;
    shell.editor.select(None);
    show_drag(&mut shell);
    shell.edit(SceneOp::Bend {
        target: line,
        part: LinePart::Bend(0),
        to: at(150.0, 200.0),
        near: 0,
        level: false,
    });
    shell.editor.select(Some(line));
    show_drag(&mut shell);
    assert!(shell.editor.line_marks().is_empty() && shell.editor.line_rev().is_none());
    // The bend is not here any more. There is nothing to hold.
    drag_line(&mut shell, None, at(120.0, 100.0), (60.0, 100.0));
    shell.let_go();
    show_drag(&mut shell);
    assert_eq!(done(&shell), (1, 1));
    assert!(is_near(bend(&shell).unwrap(), at(150.0, 200.0)));
    let mark =
        shell.editor.line_marks()[mark_of(&shell, LineHandle::Part(LinePart::Bend(0))).unwrap()];
    assert!(is_near(mark.at, at(150.0, 200.0)));
}

/// Under its words the line is not held, as in the app, and there is no handle.
#[test]
fn holding_a_label_does_not_bend_the_line() {
    let xml = one_line("html=1;", &[]).replace(r#"id="l" value="""#, r#"id="l" value="Words""#);
    let mut shell = open_shell(&xml);
    select_line(&mut shell);
    let label = shell.editor.line().unwrap().labels[0];
    let middle = at(label.x() + label.w() * 0.5, label.y() + label.h() * 0.5);
    let legs = shell.editor.line_marks().iter();
    assert_eq!(legs.filter(|mark| mark.look == LineLook::Leg).count(), 0);
    let rest = shell.screens.last().unwrap().clone();
    let target = shell.editor.selected.unwrap();
    shell.editor.begin_drag(target, middle, None).unwrap();
    drag_to(&mut shell, middle.x(), middle.y() + 60.0);
    assert!(*shell.screens.last().unwrap() == rest);
    let_go_of_it(&mut shell);
    assert_eq!(done(&shell), (0, 0));
    // Beside the words it is the line.
    drag_line(&mut shell, None, at(112.0, 40.0), (112.0, 90.0));
    assert_eq!((done(&shell), parts(&shell).path.len()), ((1, 1), 3));
}

/// Four shapes, the last beside the third, and one more on top of it when it is locked.
fn crowded(locked: bool) -> String {
    let more = shape("d", 150, 180);
    let top = shape("e", 60, 180).replace("rounded=0;", "rounded=0;locked=1;");
    let top = if locked { top } else { String::new() };
    one_line("html=1;", &[]).replace("<mxCell id=\"l\"", &format!("{more}{top}<mxCell id=\"l\""))
}

/// Between two shapes an end goes to the nearer one, and what is locked hides what is below.
#[test]
fn an_end_goes_to_the_nearest_shape_and_not_through_a_locked_one() {
    let mut shell = open_shell(&crowded(false));
    select_line(&mut shell);
    let nodes = shell.editor.active_page_summary().unwrap().nodes.clone();
    let end = parts(&shell).ends[1].at;
    // The gap is from 140 to 150.
    for (x, node) in [(142.0, 2), (148.0, 3)] {
        let id = nodes[node].id;
        drag_line(&mut shell, Some(LineHandle::End), end, (x, 188.0));
        assert_eq!(parts(&shell).ends[1].node, Some(id), "at {x}");
        shell.edit(SceneOp::Undo);
        show_drag(&mut shell);
    }

    let mut shell = open_shell(&crowded(true));
    select_line(&mut shell);
    drag_line(&mut shell, Some(LineHandle::End), end, (100.0, 200.0));
    let now = parts(&shell).ends[1];
    assert!(now.node.is_none() && is_near(now.at, at(100.0, 200.0)));
    let from = (1, ScenePort::South, (240.0, 60.0));
    assert!(draw(&mut shell, from, (100.0, 200.0)).is_none());
}

/// Enter goes from shape to shape as they are read, and leaves out the one at the other end.
#[test]
fn an_end_goes_from_shape_to_shape_in_reading_order() {
    let mut shell = open_shell(&crowded(false));
    select_line(&mut shell);
    let nodes = shell.editor.active_page_summary().unwrap().nodes.clone();
    focus(&mut shell, LineHandle::End);
    for (back, rtl, order) in [
        (false, false, [2, 3, 1]),
        (true, false, [3, 2, 1]),
        (false, true, [3, 2, 1]),
    ] {
        for i in order {
            let id = nodes[i].id;
            key(&mut shell, LineAct::Shape { back, rtl });
            assert_eq!(parts(&shell).ends[1].node, Some(id), "{back} {rtl} {i}");
        }
    }
}

/// The handles stand in the order of the line. When it is small the middles give way, but
/// not to the one that is in use.
#[test]
fn handles_give_way_when_the_line_is_small() {
    let mut shell = open_shell(&one_line("html=1;", &[(120, 100)]));
    select_line(&mut shell);
    let handles = |shell: &DiagramShell| {
        let marks = shell.editor.line_marks().iter();
        marks.map(|mark| mark.handle).collect::<Vec<_>>()
    };
    let part = LineHandle::Part;
    let (start, end, bend) = (LineHandle::Start, LineHandle::End, part(LinePart::Bend(0)));
    let legs = [0, 1].map(|i| part(LinePart::Leg(i)));
    assert_eq!(handles(&shell), [start, legs[0], bend, legs[1], end]);
    shell.editor.transform.zoom = 0.2;
    show_drag(&mut shell);
    assert_eq!(handles(&shell), [start, bend, end]);
    shell.editor.transform.zoom = 1.0;
    show_drag(&mut shell);
    focus(&mut shell, legs[1]);
    shell.editor.transform.zoom = 0.2;
    show_drag(&mut shell);
    assert_eq!(handles(&shell), [start, bend, legs[1], end]);
    assert_eq!(shell.editor.line_focus(), Some(2));
}

/// Draw a connector from a shape to a place. What is there after it is what was shown.
fn draw(
    shell: &mut DiagramShell,
    (from, port, start): (usize, ScenePort, (f32, f32)),
    (x, y): (f32, f32),
) -> Option<LineParts> {
    let page = shell.editor.active_page_summary().unwrap();
    let from = PortRef {
        page: 0,
        node: page.nodes[from].id,
        port,
    };
    let rest = shell.screens.last().unwrap().clone();
    let was = done(shell);
    let start = at(start.0, start.1);
    shell.editor.begin_connect_drag(from, start, None).unwrap();
    drag_to(shell, x, y);
    let shown = shell.screens.last().unwrap().clone();
    assert!(shown != rest, "it follows the pointer");
    let_go_of_it(shell);
    let now = shell.screens.last().unwrap();
    if done(shell) == was {
        assert!(*now == rest, "nothing stays of it");
        return None;
    }
    assert_eq!(done(shell), (was.0 + 1, was.1 + 1));
    assert!(*now == shown, "it is what was shown");
    let made = shell.editor.active_page_summary().unwrap().edges.last();
    shell.document().line_parts(0, made.unwrap().id)
}

/// A new connector is made as in the app: a curve that finds its way, attached anywhere on a
/// shape or fixed to the point that is near, around its own shape, and in the look that was
/// chosen last. Where nothing is, nothing is made.
#[test]
fn a_new_connector_is_made_as_in_the_app() {
    let mut shell = open_shell(&one_line("html=1;", &[]));
    let ids: Vec<u64> = {
        let page = shell.editor.active_page_summary().unwrap();
        page.nodes.iter().map(|node| node.id).collect()
    };
    let from = (1, ScenePort::South, (240.0, 60.0));
    let line = draw(&mut shell, from, (100.0, 200.0)).expect("on the shape");
    assert_eq!(
        (line.ends[1].node, line.ends[1].fixed),
        (Some(ids[2]), false)
    );
    assert!(line.curved && line.ends[0].fixed);
    let line = draw(&mut shell, from, (143.0, 203.0)).expect("near its point");
    assert!(line.ends[1].fixed && is_near(line.ends[1].at, at(140.0, 200.0)));
    let line = draw(&mut shell, from, (278.0, 42.0)).expect("another point of its shape");
    assert_eq!(line.ends.map(|end| end.node), [Some(ids[1]); 2]);
    assert!(!line.curved);
    for nowhere in [(300.0, 200.0), (240.0, 40.0)] {
        assert!(draw(&mut shell, from, nowhere).is_none(), "{nowhere:?}");
    }

    // The look chosen last, in the picture and after it.
    let look = |shell: &DiagramShell, i: usize| {
        let page = shell.editor.active_page_summary().unwrap();
        page.edges[i].look.outline
    };
    let usual = look(&shell, 1);
    let red = Some([200, 10, 20]);
    assert_ne!(usual, red);
    let first = shell.editor.active_page_summary().unwrap().edges[0].id;
    shell.edit(SceneOp::Format {
        target: SceneTarget::Edge {
            page: 0,
            edge: first,
        },
        change: LookChange::Outline(red),
    });
    draw(&mut shell, from, (100.0, 200.0)).expect("on the shape");
    let last = shell.editor.active_page_summary().unwrap().edges.len() - 1;
    assert_eq!((look(&shell, 1), look(&shell, last)), (usual, red));
    // It is the same when the log is replayed.
    let shown = shell.screens.last().unwrap().clone();
    shell.break_worker();
    assert_eq!(look(&shell, last), red);
    assert!(*shell.screens.last().unwrap() == shown);
}

/// A shape and a table of two rows.
fn table_cells() -> Vec<String> {
    let cell = |id: &str, style: &str, parent: &str, [x, y, w, h]: [i32; 4]| {
        format!(
            r#"<mxCell id="{id}" value="{id}" style="{style}html=1;" vertex="1" parent="{parent}"><mxGeometry x="{x}" y="{y}" width="{w}" height="{h}" as="geometry"/></mxCell>"#
        )
    };
    let table = "shape=table;startSize=0;container=1;collapsible=0;childLayout=tableLayout;";
    let row = "shape=tableRow;horizontal=0;startSize=0;swimlaneHead=0;swimlaneBody=0;fillColor=none;collapsible=0;dropTarget=0;points=[[0,0.5],[1,0.5]];portConstraint=eastwest;";
    let part = "shape=partialRectangle;connectable=0;";
    vec![
        shape("a", 10, 150),
        cell("t", table, "1", [150, 20, 160, 80]),
        cell("r", row, "t", [0, 0, 160, 40]),
        cell("r1", part, "r", [0, 0, 80, 40]),
        cell("r2", part, "r", [80, 0, 80, 40]),
        cell("q", row, "t", [0, 40, 160, 40]),
        cell("q1", part, "q", [0, 0, 80, 40]),
        cell("q2", part, "q", [80, 0, 80, 40]),
    ]
}

fn table_diagram(cells: &[String]) -> String {
    format!(
        r#"<mxfile><diagram name="Table">{}</diagram></mxfile>"#,
        model(&cells.concat())
    )
}

/// A connector goes to the row of a table, wherever in it it is let go.
#[test]
fn a_new_connector_goes_to_the_row_of_a_table() {
    let mut shell = open_shell(&table_diagram(&table_cells()));
    let nodes = shell.editor.active_page_summary().unwrap().nodes.clone();
    let row = nodes.iter().find(|node| node.label == "q").expect("a row");
    let from = (0, ScenePort::North, (50.0, 150.0));
    let line = draw(&mut shell, from, (270.0, 80.0)).expect("in its second cell");
    assert_eq!(line.ends[1].node, Some(row.id));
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

/// The handles of a connector between a shape in a group and one in a container, on a dark
/// page, scrolled and at another size, are where its parts are, and move them.
#[test]
fn the_handles_work_inside_groups_and_containers_at_every_size() {
    for (zoom, x, y) in [(1.0, 0, 0), (2.0, 90, 40), (0.5, 0, 0)] {
        let what = format!("{zoom}, {x}, {y}");
        let mut shell = open_shell(&nested_diagram());
        let actions = shell.sup.set_viewport(Viewport {
            x,
            y,
            w: 320,
            h: 240,
            scale: (zoom * Viewport::UNIT_SCALE as f32) as u32,
            font_epoch: 0,
        });
        shell.perform(actions);
        shell.editor.transform.zoom = zoom;
        (shell.editor.transform.pan_x, shell.editor.transform.pan_y) = (x as f32, y as f32);
        select_line(&mut shell);
        let first = parts(&shell);
        let marks = shell.editor.line_marks().to_vec();
        assert!(is_near(marks[0].at, first.ends[0].at), "{what}");
        assert!(
            is_near(marks[marks.len() - 1].at, first.ends[1].at),
            "{what}"
        );
        assert!(marks[0].node.is_some() && marks[0].node != marks[marks.len() - 1].node);

        // A bend.
        let leg = marks.iter().find(|mark| mark.look == LineLook::Leg);
        let leg = *leg.expect("the line is long enough");
        let to = (leg.at.x() + 10.0, leg.at.y() + 40.0);
        shell
            .editor
            .begin_line(mark_of(&shell, leg.handle), leg.at, None)
            .unwrap();
        drag_to(&mut shell, to.0, to.1);
        let shown = shell.screens.last().unwrap().clone();
        let_go_of_it(&mut shell);
        assert!(*shell.screens.last().unwrap() == shown, "{what}: as shown");
        assert!(is_near(bend(&shell).unwrap(), at(to.0, to.1)), "{what}");
        shell.edit(SceneOp::Undo);
        assert_eq!(parts(&shell), first, "{what}");
        show_drag(&mut shell);

        // The end, from the shape in the container to the container.
        let nodes = shell.editor.active_page_summary().unwrap().nodes.clone();
        let lane = nodes.iter().find(|node| node.label == "Lane").unwrap();
        let end = first.ends[1].at;
        drag_line(&mut shell, Some(LineHandle::End), end, (305.0, 85.0));
        assert_eq!(parts(&shell).ends[1].node, Some(lane.id), "{what}");
        assert_eq!(done(&shell).0, 3, "{what}");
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
            let parts = h.dispatcher.document().line_parts(0, made.id);
            assert_eq!(parts.expect(&what).curved, curved, "{what}");

            let (_, Payload::Bytes(saved)) = h.send(Request::Export(LocalFormat::Drawio), None)
            else {
                panic!("{what}: no file");
            };
            let saved = String::from_utf8(saved).unwrap();
            assert!(curved || saved.contains("rounded=1"), "{what}: {saved}");
            let mut opened = open_to_edit(&saved);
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
