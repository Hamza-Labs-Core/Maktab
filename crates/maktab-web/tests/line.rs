//! The handles of a selected connector on the page: what is asked of the worker, what a press,
//! a drag and a key send, and what each handle is called. What the worker makes of it is
//! tested with the engine, in `maktab-wasm/tests/support/lines.rs`.
#![cfg(not(target_arch = "wasm32"))]

use maktab_protocol::web::line::{
    LineAct, LineHandle, LineHold, LineLook, LineMark, LineMove, LinePart, LineView, NEAR_PARTS,
};
use maktab_protocol::web::look::DiagramLook;
use maktab_protocol::web::scene::{
    Arrow, DiagramEdgeSummary, DiagramNodeKind, DiagramNodeSummary, DiagramPageSummary,
    DiagramSummary, KeyPress, SceneAngle, SceneDelta, SceneOp, ScenePoint, SceneRect, SceneTarget,
    SceneTrial,
};
use maktab_protocol::web::{LocalFormat, WebErrorCode};
use maktab_web::locale::{Locale, LocaleStrings};
use maktab_web::rosoom::keys::HeldKey;
use maktab_web::rosoom::RosoomEditorState;
use maktab_web::scene::DragInput;

const LINE: SceneTarget = SceneTarget::Edge { page: 0, edge: 9 };
const FREE: DragInput = DragInput {
    shift: false,
    alt: true,
    ctrl: false,
    grid: 0.0,
    threshold: 0.0,
};

fn pt(x: f32, y: f32) -> ScenePoint {
    ScenePoint::new(x, y).unwrap()
}

fn node(id: u64, label: &str, x: f32, y: f32) -> DiagramNodeSummary {
    DiagramNodeSummary {
        id,
        kind: DiagramNodeKind::Rectangle,
        mute: false,
        bounds: SceneRect::new(x, y, 80.0, 60.0).unwrap(),
        angle: SceneAngle::new(0.0).unwrap(),
        label: label.to_owned(),
        rtl: None,
        locked: false,
        look: DiagramLook::default(),
    }
}

/// Two shapes with a connector that has one bend, and a third shape under its first part.
fn diagram(rev: u32) -> DiagramSummary {
    DiagramSummary {
        rev,
        format: LocalFormat::Drawio,
        editable: true,
        dirty: rev > 0,
        too_large: false,
        partial: false,
        view_only: Default::default(),
        import_simplified: false,
        can_undo: rev > 0,
        can_redo: false,
        pages: vec![DiagramPageSummary {
            index: 0,
            name: "Page".to_owned(),
            width_bits: 800.0_f32.to_bits(),
            height_bits: 600.0_f32.to_bits(),
            hides_a_label: false,
            nodes: vec![
                node(1, "بداية {shape}", 0.0, 0.0),
                node(2, "", 400.0, 0.0),
                node(3, "Third", 100.0, 60.0),
            ],
            edges: vec![DiagramEdgeSummary {
                id: 9,
                from: None,
                to: None,
                points: vec![pt(80.0, 30.0), pt(240.0, 190.0), pt(400.0, 30.0)],
                label: String::new(),
                rtl: None,
                orthogonal: false,
                look: DiagramLook::default(),
            }],
        }],
    }
}

fn mark(handle: LineHandle, x: f32, y: f32, look: LineLook) -> LineMark {
    LineMark {
        handle,
        at: pt(x, y),
        look,
        away: false,
        node: None,
        point: [0, 0],
    }
}

/// What the worker tells about the connector.
fn view(focus: Option<u32>) -> LineView {
    let part = |part, x, y, look| mark(LineHandle::Part(part), x, y, look);
    let end = |handle, x, node, point| LineMark {
        node: Some(node),
        point,
        ..mark(handle, x, 30.0, LineLook::Attached)
    };
    LineView {
        page: 0,
        edge: 9,
        marks: vec![
            end(LineHandle::Start, 80.0, 1, [3, 4]),
            part(LinePart::Leg(0), 160.0, 110.0, LineLook::Leg),
            part(LinePart::Bend(0), 240.0, 190.0, LineLook::Bend),
            part(LinePart::Leg(1), 320.0, 110.0, LineLook::Leg),
            end(LineHandle::End, 400.0, 2, [0, 4]),
        ],
        focus,
        goal: None,
        labels: vec![SceneRect::new(290.0, 130.0, 40.0, 20.0).unwrap()],
    }
}

fn selected() -> RosoomEditorState {
    let mut state = RosoomEditorState::default();
    state.on_summary(diagram(1));
    state.select(Some(LINE));
    assert_eq!(state.line_target(), Some((0, 9)));
    assert!(state.line_marks().is_empty(), "nothing is known yet");
    state.on_line(1, Some(Box::new(view(None))), true);
    state
}

fn hold(index: usize) -> LineHold {
    let mark = view(None).marks[index];
    LineHold {
        handle: Some(mark.handle),
        at: mark.at,
        rev: 1,
    }
}

fn dragged(hold: LineHold, to: ScenePoint) -> LineMove {
    LineMove {
        page: 0,
        edge: 9,
        hold,
        pixel: 65_536,
        act: LineAct::Drag {
            to,
            grid: 0,
            level: false,
            loose: true,
        },
    }
}

#[test]
fn the_handles_are_there_while_the_connector_alone_is_selected_and_its_text_is_shut() {
    let mut state = selected();
    assert_eq!(state.line_marks(), view(None).marks);
    state.label.open(false);
    assert!(state.line_marks().is_empty());
    state.label.close();
    assert_eq!(state.line_marks().len(), 5);
    state.toggle(SceneTarget::Node { page: 0, node: 3 });
    assert!(state.line_target().is_none() && state.line_marks().is_empty());

    // Selected again nothing of before is used: the shapes may have been moved since.
    let mut state = selected();
    state.select(None);
    assert_eq!(state.line_ask(), None);
    state.select(Some(LINE));
    assert!(state.line_marks().is_empty());
    let ask = state.line_ask().expect("it is asked for");
    assert_eq!((ask.edge, ask.focus, ask.drag), (9, None, None));
}

#[test]
fn a_press_on_the_selected_line_takes_what_is_there_over_a_shape_too() {
    let mut state = selected();
    let on_shape = pt(130.0, 81.0);
    assert_eq!(state.target_at(on_shape, 12.0, false), Some(LINE));
    let beside = SceneTarget::Node { page: 0, node: 3 };
    assert_eq!(state.target_at(pt(150.0, 80.0), 12.0, false), Some(beside));
    // Its words are its own, away from the line too.
    assert_eq!(state.target_at(pt(325.0, 145.0), 1.0, false), Some(LINE));
    assert_eq!(state.line_handle_near(pt(83.0, 34.0), 10.0), Some(0));
    assert_eq!(state.line_handle_near(pt(100.0, 60.0), 10.0), None);

    state.begin_drag(LINE, on_shape, None).unwrap();
    assert_eq!(state.trial(), None, "a press is no drag");
    assert_eq!(state.line_ask().unwrap().drag, None);
    let to = pt(140.0, 150.0);
    state.update_drag(to, FREE).unwrap();
    let there = LineHold {
        handle: None,
        at: on_shape,
        rev: 1,
    };
    let op = SceneOp::Line(dragged(there, to));
    assert_eq!(state.trial(), Some(SceneTrial::Edit(op.clone())));
    assert_eq!(state.line_ask().unwrap().drag, Some(dragged(there, to)));
    // The worker says where the handle is, and it stays there until the document has it.
    let mut shown = view(Some(1));
    shown.marks[1] = LineMark {
        at: to,
        look: LineLook::Bend,
        ..shown.marks[1]
    };
    state.on_line(1, Some(Box::new(shown.clone())), true);
    assert_eq!(state.finish_drag(), Ok(Some(op.clone())));
    state.sent(op);
    assert_eq!(state.line_marks(), shown.marks);
    assert_eq!(state.line_rev(), None);

    // Another drag does not wait for that, and is not lost: it holds what is there then.
    state.begin_line(Some(1), to, None).unwrap();
    let on = pt(150.0, 170.0);
    state.update_drag(on, FREE).unwrap();
    let again = LineHold {
        handle: Some(LineHandle::Part(LinePart::Leg(0))),
        at: to,
        rev: 1,
    };
    assert_eq!(
        state.finish_drag(),
        Ok(Some(SceneOp::Line(dragged(again, on))))
    );

    // The first press on a connector that is not selected only selects it.
    let mut other = selected();
    other.select(None);
    other.begin_drag(LINE, on_shape, None).unwrap();
    other.update_drag(to, FREE).unwrap();
    assert_eq!((other.trial(), other.selected), (None, Some(LINE)));
}

#[test]
fn what_pulls_at_a_drag_goes_along_with_it() {
    let mut state = selected();
    state.transform.zoom = 2.0;
    state.begin_line(Some(2), pt(240.0, 190.0), None).unwrap();
    let input = DragInput {
        shift: true,
        alt: false,
        ctrl: false,
        grid: 10.0,
        threshold: 0.0,
    };
    let to = pt(250.0, 200.0);
    state.update_drag(to, input).unwrap();
    let drag = state.line_ask().unwrap().drag.expect("a drag");
    assert_eq!(drag.pixel, 32_768, "half a unit of the page");
    let act = LineAct::Drag {
        to,
        grid: (10.0 * NEAR_PARTS) as u32,
        level: true,
        loose: false,
    };
    assert_eq!(drag.act, act);
}

#[test]
fn escape_or_a_refusal_ends_what_is_asked_for() {
    let mut state = selected();
    let end = pt(400.0, 30.0);
    let begin = |state: &mut RosoomEditorState| {
        state.begin_line(Some(4), end, Some(3)).unwrap();
        state.update_drag(pt(300.0, 200.0), FREE).unwrap();
        assert!(state.line_ask().unwrap().drag.is_some());
    };
    begin(&mut state);
    state.cancel_drag();
    let ask = state.line_ask().unwrap();
    assert_eq!((ask.drag, ask.focus), (None, Some(hold(4))));

    begin(&mut state);
    let op = state.finish_drag().unwrap().expect("an edit");
    state.sent(op.clone());
    state.edits_refused(vec![op], WebErrorCode::Unsupported);
    assert_eq!(state.line_ask().unwrap().drag, None);
    assert_eq!(state.expected_rev(), 1);
}

/// An edit that changes nothing leaves nothing behind: not unsaved, and the ones after it
/// arrive under the number they have then.
#[test]
fn an_edit_that_changes_nothing_is_forgotten() {
    let mut state = selected();
    state.saved_rev = 1;
    let node = SceneTarget::Node { page: 0, node: 3 };
    let delta = SceneDelta::new(10.0, 0.0).unwrap();
    let nothing = state.nudge_line(10.0, 0.0).expect("the worker decides");
    assert_eq!(
        nothing,
        SceneOp::Move {
            target: LINE,
            delta
        }
    );
    state.sent(nothing);
    assert_eq!(state.unsaved(), "sent");
    state.edit_unchanged(2);
    assert_eq!((state.unsaved(), state.expected_rev()), ("", 1));

    state.sent(state.nudge_line(10.0, 0.0).unwrap());
    state.select(Some(node));
    let at = pt(110.0, 70.0);
    state.begin_drag(node, at, None).unwrap();
    state.update_drag(pt(150.0, 90.0), FREE).unwrap();
    state.edit_unchanged(2);
    let op = state.finish_drag().unwrap().expect("the drag goes on");
    state.sent(op);
    assert_eq!((state.unsaved(), state.expected_rev()), ("sent", 2));
    state.on_summary(diagram(2));
    assert_eq!(state.unsaved(), "edit");
}

/// The page says which arrow key it is and when, and that it repeats only if nothing else
/// happened since. What is moved is shown at once, as with any other edit.
#[test]
fn an_arrow_key_repeats_until_something_else_happens() {
    let mut state = selected();
    let node = SceneTarget::Node { page: 0, node: 3 };
    let moves = SceneOp::Move {
        target: node,
        delta: SceneDelta::new(10.0, 0.0).unwrap(),
    };
    let mut held = HeldKey::default();
    let mut press = |held: &mut HeldKey, name: &str, repeats| {
        let op = held.press(name, repeats, 1_234.5, moves.clone());
        let SceneOp::Press { key, moves: deed } = &op else {
            panic!("{op:?}")
        };
        assert_eq!((&**deed, key.at), (&moves, 1_234));
        let KeyPress { arrow, repeats, .. } = *key;
        state.sent(op);
        (arrow, repeats)
    };
    // One that was held before the page heard of it.
    assert_eq!(press(&mut held, "ArrowLeft", true), (Arrow::Left, false));
    assert_eq!(press(&mut held, "ArrowLeft", true), (Arrow::Left, true));
    assert_eq!(press(&mut held, "ArrowLeft", false), (Arrow::Left, false));
    for (name, arrow) in [
        ("ArrowRight", Arrow::Right),
        ("ArrowUp", Arrow::Up),
        ("ArrowDown", Arrow::Down),
    ] {
        held.hear(name);
        held.hear("Shift");
        assert_eq!(press(&mut held, name, true), (arrow, true));
        held.hear("PageDown");
        assert_eq!(press(&mut held, name, true), (arrow, false));
        held.let_go();
        assert_eq!(press(&mut held, name, true), (arrow, false));
    }
    let page = state.active_page_summary().unwrap();
    let shown = page.nodes.iter().find(|n| n.id == 3).unwrap().bounds.x();
    let before = selected();
    let page = before.active_page_summary().unwrap();
    let was = page.nodes.iter().find(|n| n.id == 3).unwrap().bounds.x();
    assert_eq!(shown, was + 120.0, "all twelve are shown");
    // Only an arrow key moves something.
    assert_eq!(held.press("Enter", false, 0.0, moves.clone()), moves);
}

#[test]
fn the_focus_goes_where_the_worker_says_and_a_key_names_what_it_had() {
    let mut state = selected();
    let down = LineAct::Move(SceneDelta::new(0.0, 10.0).unwrap());
    assert_eq!(state.line_key(down), None, "nothing has the focus");
    state.focus_line(1);
    assert_eq!(state.line_focus(), Some(1));
    let op = state.line_key(down).expect("an edit");
    let SceneOp::Line(sent) = op.clone() else {
        panic!("{op:?}")
    };
    assert_eq!((sent.hold, sent.act), (hold(1), down));
    state.sent(op);

    // Until the answer another key is about the same one, whatever it is called by then.
    let old = Some(Box::new(view(Some(3))));
    state.on_line(1, old, true);
    assert_eq!(state.line_ask().unwrap().focus, Some(hold(1)));
    state.on_summary(diagram(2));
    state.on_line(2, Some(Box::new(view(Some(2)))), true);
    assert_eq!(state.line_focus(), Some(2));
    // What it holds is what the document said last, and it says when that was.
    let Some(SceneOp::Line(next)) = state.line_key(down) else {
        panic!("an edit");
    };
    assert_eq!(next.hold, LineHold { rev: 2, ..hold(2) });
    // An answer to an earlier question says nothing about the focus of now.
    state.focus_line(4);
    state.on_line(2, Some(Box::new(view(Some(2)))), false);
    assert_eq!(state.line_focus(), Some(4));

    state.begin_line(Some(0), pt(80.0, 30.0), None).unwrap();
    assert_eq!(state.line_key(down), None, "something is dragged");
}

/// After a deletion nothing has the focus. The answer to what was asked before it still names
/// a handle, and that one does not get it.
#[test]
fn a_late_answer_after_a_deletion_gives_nothing_the_focus() {
    let mut state = selected();
    state.focus_line(1);
    let op = state.line_key(LineAct::Remove).expect("an edit");
    state.sent(op);
    assert!(!state.holds_line_focus());
    state.on_summary(diagram(2));
    state.on_line(2, Some(Box::new(view(Some(2)))), true);
    assert_eq!(state.line_focus(), None);
    assert!(!state.holds_line_focus());
    assert_eq!(state.line_key(LineAct::Remove), None);
    // It can have the focus again.
    state.focus_line(2);
    assert_eq!(state.line_focus(), Some(2));
}

/// A handle that gets the focus is seen: the page goes along, and only then.
#[test]
fn the_page_moves_to_a_handle_that_is_out_of_sight() {
    let mut state = selected();
    assert!(
        !state.show_line_focus(300.0, 150.0),
        "nothing has the focus"
    );
    state.focus_line(0);
    assert!(!state.show_line_focus(300.0, 150.0));
    for (index, zoom) in [(2, 1.0), (4, 2.0), (0, 0.5), (0, 3.0)] {
        state.transform.zoom = zoom;
        state.focus_line(index);
        state.show_line_focus(300.0, 150.0);
        let (at, t) = (state.line_marks()[index].at, state.transform);
        let (x, y) = ((at.x() - t.pan_x) * zoom, (at.y() - t.pan_y) * zoom);
        assert!(
            (23.9..=276.1).contains(&x) && (23.9..=126.1).contains(&y),
            "{x}, {y}"
        );
        assert!(!state.show_line_focus(300.0, 150.0), "it is there already");
    }
}

#[test]
fn every_handle_has_a_name_in_both_languages() {
    let state = selected();
    let en = LocaleStrings::load(Locale::En);
    let ar = LocaleStrings::load(Locale::Ar);
    let named = |s: &LocaleStrings| -> Vec<String> {
        let marks = state.line_marks().iter();
        marks.map(|mark| state.line_name(mark, s)).collect()
    };
    assert_eq!(
        named(&en),
        [
            // The words of a shape are never taken for a part of the sentence.
            "Start of the connector, attached to بداية {shape}, point 3 of 4",
            "Middle of part 1",
            "Bend 1",
            "Middle of part 2",
            "End of the connector, attached to a shape without text",
        ]
    );
    assert_eq!(
        named(&ar),
        [
            "بداية الموصل، متصلة بـ بداية {shape}، النقطة 3 من 4",
            "وسط الجزء 1",
            "الانحناءة 1",
            "وسط الجزء 2",
            "نهاية الموصل، متصلة بـ شكل بلا نص",
        ]
    );
    let free = mark(LineHandle::End, 1.0, 2.0, LineLook::Free);
    for (s, end) in [(&en, &en.line_end), (&ar, &ar.line_end)] {
        assert_eq!(state.line_name(&free, s), s.line_free.replace("{end}", end));
        assert!(["{name}", "{x}", "{y}"]
            .iter()
            .all(|part| s.line_place.contains(part)));
    }
}
