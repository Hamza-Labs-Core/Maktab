//! The handles of a selected connector: which are shown, what a press takes hold of, what a
//! drag and a key send, and what each is called.
#![cfg(not(target_arch = "wasm32"))]

use maktab_protocol::web::line::{
    LineEnd, LineEndPlace, LinePart, LineParts, LinkPoint, LinkShape,
};
use maktab_protocol::web::look::DiagramLook;
use maktab_protocol::web::scene::{
    DiagramEdgeSummary, DiagramNodeKind, DiagramNodeSummary, DiagramPageSummary, DiagramSummary,
    SceneAngle, SceneDelta, SceneOp, ScenePoint, SceneRect, SceneTarget, SceneTrial,
};
use maktab_protocol::web::{LocalFormat, WebErrorCode};
use maktab_web::locale::{Locale, LocaleStrings};
use maktab_web::rosoom::line::{LineHandle, LineKey};
use maktab_web::rosoom::RosoomEditorState;
use maktab_web::scene::DragInput;

const LINE: SceneTarget = SceneTarget::Edge { page: 0, edge: 9 };
const START: LineHandle = LineHandle::End { start: true };
const END: LineHandle = LineHandle::End { start: false };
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

fn shape(id: u64, x: f32, y: f32) -> LinkShape {
    let point = |px: f32, py: f32| {
        let at = pt(x + px * 80.0, y + py * 60.0);
        (LinkPoint::new(px, py).unwrap(), at)
    };
    LinkShape {
        node: id,
        to: id,
        points: vec![
            point(0.5, 0.0),
            point(0.5, 1.0),
            point(1.0, 0.5),
            point(0.0, 0.5),
        ],
    }
}

fn parts() -> LineParts {
    let end = |at, node, fixed| LineEndPlace {
        at,
        node: Some(node),
        fixed,
    };
    LineParts {
        page: 0,
        edge: 9,
        ends: [end(pt(80.0, 30.0), 1, true), end(pt(400.0, 30.0), 2, false)],
        path: vec![pt(80.0, 30.0), pt(240.0, 190.0), pt(400.0, 30.0)],
        spans: vec![LinePart::Leg(0), LinePart::Leg(1)],
        grips: vec![
            (LinePart::Bend(0), pt(240.0, 190.0)),
            (LinePart::Leg(0), pt(160.0, 110.0)),
            (LinePart::Leg(1), pt(320.0, 110.0)),
        ],
        curved: false,
        shapes: vec![
            shape(1, 0.0, 0.0),
            shape(2, 400.0, 0.0),
            shape(3, 100.0, 60.0),
        ],
    }
}

fn selected() -> RosoomEditorState {
    let mut state = RosoomEditorState::default();
    state.on_summary(diagram(1));
    state.select(Some(LINE));
    assert_eq!(state.line_target(), Some((0, 9)));
    assert!(state.line_marks().is_empty(), "nothing is known yet");
    assert_eq!(state.on_line(1, Some(Box::new(parts()))), None);
    state
}

fn handles(state: &RosoomEditorState) -> Vec<LineHandle> {
    state.line_marks().iter().map(|mark| mark.handle).collect()
}

#[test]
fn the_handles_stand_in_the_order_of_the_line_and_give_way_when_it_is_small() {
    let part = LineHandle::Part;
    let mut state = selected();
    let all = [
        START,
        part(LinePart::Leg(0)),
        part(LinePart::Bend(0)),
        part(LinePart::Leg(1)),
        END,
    ];
    assert_eq!(handles(&state), all);
    let looks: Vec<_> = state.line_marks().iter().map(|mark| mark.look).collect();
    assert_eq!(looks, ["attached", "leg", "bend", "leg", "attached"]);
    // Too near to its neighbours only a bend is left.
    state.transform.zoom = 0.1;
    assert_eq!(handles(&state), [START, part(LinePart::Bend(0)), END]);
    // The one that is used stays.
    state.focus_line(part(LinePart::Leg(1)));
    assert_eq!(handles(&state).len(), 4);

    // While the text of the line is typed there are none, and with several objects neither.
    state.transform.zoom = 1.0;
    state.label.open(false);
    assert!(handles(&state).is_empty());
    state.label.close();
    assert_eq!(handles(&state), all);
    state.toggle(SceneTarget::Node { page: 0, node: 3 });
    assert!(state.line_target().is_none() && handles(&state).is_empty());
}

#[test]
fn a_press_on_the_selected_line_takes_the_nearest_part_over_a_shape_too() {
    let mut state = selected();
    let on_shape = pt(130.0, 81.0);
    assert_eq!(state.target_at(on_shape, 12.0, false), Some(LINE));
    let beside = SceneTarget::Node { page: 0, node: 3 };
    assert_eq!(state.target_at(pt(150.0, 80.0), 12.0, false), Some(beside));
    assert_eq!(state.line_handle_near(pt(83.0, 34.0), 10.0), Some(START));
    assert_eq!(state.line_handle_near(pt(100.0, 60.0), 10.0), None);

    state.begin_drag(LINE, on_shape, None).unwrap();
    assert_eq!(state.trial(), None, "a press is no drag");
    let to = pt(140.0, 150.0);
    state.update_drag(to, FREE).unwrap();
    let op = SceneOp::Bend {
        target: LINE,
        part: LinePart::Leg(0),
        to,
        near: 0,
        level: false,
    };
    assert_eq!(state.trial(), Some(SceneTrial::Edit(op.clone())));
    let marks = state.line_marks();
    let shown: Vec<_> = marks.iter().filter(|mark| !mark.away).collect();
    assert_eq!((shown.len(), shown[0].at, shown[0].look), (1, to, "bend"));
    assert_eq!(state.finish_drag(), Ok(Some(op.clone())));
    // It stays there until the document has it. Another drag waits for that.
    state.sent(op);
    assert_eq!(state.line_marks(), marks);
    assert_eq!(state.line_rev(), None);
    assert_eq!(state.begin_line(END, to, None), Err(WebErrorCode::Conflict));

    // The first press on a connector that is not selected only selects it.
    let mut other = selected();
    other.select(None);
    other.begin_drag(LINE, on_shape, None).unwrap();
    other.update_drag(to, FREE).unwrap();
    assert_eq!((other.trial(), other.selected), (None, Some(LINE)));
}

#[test]
fn escape_or_a_refusal_puts_the_handles_back() {
    let mut state = selected();
    let rest = state.line_marks();
    state.begin_line(END, pt(400.0, 30.0), Some(3)).unwrap();
    state.update_drag(pt(300.0, 200.0), FREE).unwrap();
    assert_ne!(state.line_marks(), rest);
    state.cancel_drag();
    assert_eq!(state.line_marks(), rest);

    state.begin_line(END, pt(400.0, 30.0), Some(3)).unwrap();
    state.update_drag(pt(300.0, 200.0), FREE).unwrap();
    let op = state.finish_drag().unwrap().expect("an edit");
    let free = LineEnd::Free(pt(300.0, 200.0));
    assert_eq!(
        op,
        SceneOp::SetEnd {
            target: LINE,
            start: false,
            to: free
        }
    );
    state.sent(op.clone());
    state.edits_refused(vec![op], WebErrorCode::Unsupported);
    assert_eq!(state.line_marks(), rest);

    // The line was changed from elsewhere: what is in the hand is no longer that part.
    state.begin_line(END, pt(400.0, 30.0), Some(3)).unwrap();
    state.update_drag(pt(300.0, 200.0), FREE).unwrap();
    let mut other = parts();
    other.path[1] = pt(240.0, 150.0);
    state.on_line(2, Some(Box::new(other)));
    assert!(state.gesture.is_none() && state.trial().is_none());
}

#[test]
fn an_end_let_go_where_it_was_sends_nothing() {
    let mut state = selected();
    for (handle, at) in [(START, pt(80.0, 30.0)), (END, pt(440.0, 30.0))] {
        state.begin_line(handle, at, None).unwrap();
        state.update_drag(at, FREE).unwrap();
        assert_eq!(state.finish_drag(), Ok(None), "{handle:?}");
    }
    // Neither does a press that moves nothing, nor an end on the shape of the other one.
    state.begin_line(END, pt(400.0, 30.0), None).unwrap();
    state.update_drag(pt(40.0, 30.0), FREE).unwrap();
    assert_eq!(state.finish_drag(), Ok(None));
    assert_eq!(handles(&state).len(), 5);
}

#[test]
fn the_arrow_keys_on_the_page_move_a_line_that_can_move() {
    let state = selected();
    let delta = SceneDelta::new(10.0, 0.0).unwrap();
    let target = LINE;
    assert_eq!(
        state.nudge_line(10.0, 0.0),
        Some(SceneOp::Move { target, delta })
    );
    // Between two shapes and without a bend there is nothing to move.
    let mut state = selected();
    let mut straight = parts();
    straight.path.remove(1);
    straight.spans.pop();
    straight.grips = vec![(LinePart::Leg(0), pt(240.0, 30.0))];
    state.on_line(1, Some(Box::new(straight)));
    assert_eq!(state.nudge_line(10.0, 0.0), None);
}

#[test]
fn shapes_are_walked_in_reading_order() {
    let next = |rtl, back| {
        let mut state = selected();
        // Its other end is on none, so every shape is a place for this one.
        let mut line = parts();
        line.ends[0].node = None;
        state.on_line(1, Some(Box::new(line)));
        state.focus_line(END);
        match state.line_key(LineKey::Shape { back, rtl }) {
            Some(SceneOp::SetEnd {
                to: LineEnd::On { node, at: None },
                start: false,
                ..
            }) => node,
            other => panic!("not a shape: {other:?}"),
        }
    };
    // In a row 1 and 2, and 3 below them. The end is on 2 now.
    assert_eq!((next(false, false), next(false, true)), (3, 1));
    assert_eq!((next(true, false), next(true, true)), (1, 3));
}

#[test]
fn every_handle_has_a_name_in_both_languages() {
    let state = selected();
    let en = LocaleStrings::load(Locale::En);
    let ar = LocaleStrings::load(Locale::Ar);
    let named = |s: &LocaleStrings| -> Vec<String> {
        handles(&state)
            .into_iter()
            .map(|handle| state.line_name(handle, s))
            .collect()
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
}
