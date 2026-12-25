//! Pure-Rust unit tests for S01-06 scene transforms, port resolution, pointer gestures
//! (move, resize, rotate, port-to-port connect), grid & object snapping, keyboard nudge,
//! stable IDs, deleted target orphaning, and simplified/flattened save guards.
#![cfg(not(target_arch = "wasm32"))]

use maktab_protocol::web::line::LineRoute;
use maktab_protocol::web::look::{DiagramLook, FontName, Letters, Look, LookChange};
use maktab_protocol::web::scene::{
    DeckSummary, DiagramEdgeSummary, DiagramNodeKind, DiagramNodeSummary, DiagramPageSummary,
    DiagramSummary, PortRef, SceneAngle, SceneDelta, SceneOp, ScenePoint, ScenePort, SceneRect,
    SceneTarget, SceneTrial, SlideDetail, SlideShapeKind, SlideShapeSummary, SlideSummary,
    TextPlace, TextSide, TextStyle, TypeJoin, TypedText,
};
use maktab_protocol::web::{LocalFormat, WebErrorCode};
use maktab_web::commands::StepKey;
use maktab_web::rosoom::outline::{build_outline, nudge_node, resize_node_by, rotate_node_by};
use maktab_web::rosoom::tools::{
    build_connect_op, can_export_single_page_svg, hit_test_page_edge, hit_test_page_node,
    nearest_port, resolve_port_anchor,
};
use maktab_web::rosoom::RosoomEditorState;
use maktab_web::scene::{
    acts_on_selected, arrow_nudge_delta, count_other_edits, follow_in_field, hit_test_diagonal,
    hit_test_rotated_rect, in_field, snap_point, snap_rect_to_objects_and_grid, snap_value,
    validate_page_bounds, DragInput, Gesture, ResizeHandle, SceneTransform, SnapGuide, Steps,
    TextDraft, DRAG_THRESHOLD_PX, MAX_SCENE_ZOOM, MIN_SCENE_ZOOM,
};
use maktab_web::shara2e7::slides::{
    delete_slide_if_allowed, hit_test_slide_shape, move_slide_earlier, move_slide_later,
    nudge_shape, resize_shape_by, rotate_shape_by, toggle_slide_hidden,
};
use maktab_web::shara2e7::Shara2e7EditorState;

/// A pointer move with the 10 px grid and no keys held.
const GRID: DragInput = DragInput {
    shift: false,
    alt: false,
    ctrl: false,
    grid: 10.0,
    threshold: 0.0,
};
const SHIFT: DragInput = DragInput {
    shift: true,
    ..GRID
};
const ALT: DragInput = DragInput { alt: true, ..GRID };

fn pt(x: f32, y: f32) -> ScenePoint {
    ScenePoint::new(x, y).unwrap()
}

fn sample_page() -> DiagramPageSummary {
    DiagramPageSummary {
        index: 0,
        name: "Page 1".to_owned(),
        width_bits: 800.0_f32.to_bits(),
        height_bits: 600.0_f32.to_bits(),
        hides_a_label: false,
        nodes: vec![
            DiagramNodeSummary {
                id: 101,
                kind: DiagramNodeKind::Rectangle,
                mute: false,
                bounds: SceneRect::new(100.0, 100.0, 120.0, 60.0).unwrap(),
                angle: SceneAngle::new(0.0).unwrap(),
                label: "مُدْخَل A".to_owned(),
                rtl: Some(true),
                locked: false,
                look: DiagramLook::default(),
            },
            DiagramNodeSummary {
                id: 102,
                kind: DiagramNodeKind::Diamond,
                mute: false,
                bounds: SceneRect::new(300.0, 100.0, 100.0, 100.0).unwrap(),
                angle: SceneAngle::new(90.0).unwrap(),
                label: "Gateway".to_owned(),
                rtl: Some(false),
                locked: false,
                look: DiagramLook::default(),
            },
        ],
        edges: Vec::new(),
    }
}

fn sample_diagram(rev: u32, simplified: bool) -> DiagramSummary {
    DiagramSummary {
        rev,
        format: LocalFormat::Drawio,
        editable: true,
        dirty: rev > 0,
        too_large: false,
        partial: false,
        view_only: Default::default(),
        import_simplified: simplified,
        can_undo: rev > 0,
        can_redo: false,
        pages: vec![sample_page()],
    }
}

#[test]
fn css_to_page_inverse_transform_roundtrips_under_zoom_and_pan() {
    let mut tf = SceneTransform {
        zoom: 1.75,
        pan_x: -42.5,
        pan_y: 88.25,
        origin_x: 120.0,
        origin_y: 48.0,
    };
    let page = ScenePoint::new(213.4, 319.6).unwrap();
    let screen = tf.page_to_screen(page).unwrap();
    let roundtrip = tf.screen_to_page(screen).unwrap();
    assert!((roundtrip.x() - page.x()).abs() < 1e-3);
    assert!((roundtrip.y() - page.y()).abs() < 1e-3);

    // Reject non-finite zoom or pan.
    assert_eq!(tf.set_zoom(f32::NAN), Err(WebErrorCode::BadFrame));
    assert_eq!(tf.pan_by(f32::INFINITY, 0.0), Err(WebErrorCode::BadFrame));
}

#[test]
fn rotated_port_anchors_and_hit_tests_match_geometry() {
    let page = sample_page();
    let rotated = &page.nodes[1]; // (300, 100, 100x100) rotated 90 deg CW around (350, 150)

    // North of unrotated box is (350, 100); rotated 90 deg CW around (350, 150) -> (400, 150) (visual East).
    let north_rot = resolve_port_anchor(rotated, ScenePort::North).unwrap();
    assert!((north_rot.x() - 400.0).abs() < 1e-2);
    assert!((north_rot.y() - 150.0).abs() < 1e-2);

    // Nearest port to (402, 150) on that rotated node must be ScenePort::North.
    assert_eq!(
        nearest_port(rotated, ScenePoint::new(402.0, 150.0).unwrap()),
        ScenePort::North
    );

    // Hit test on an elongated 90-degree rotated rectangle distinguishes inside vs outside.
    let bar = SceneRect::new(100.0, 100.0, 200.0, 40.0).unwrap(); // center (200, 120)
                                                                  // After 90 deg rotation, extents are x in [180, 220], y in [20, 220].
    assert!(hit_test_rotated_rect(
        ScenePoint::new(200.0, 40.0).unwrap(),
        bar,
        90.0
    ));
    assert!(!hit_test_rotated_rect(
        ScenePoint::new(120.0, 120.0).unwrap(),
        bar,
        90.0
    ));
    assert_eq!(
        hit_test_page_node(&page, ScenePoint::new(150.0, 120.0).unwrap()),
        Some(101)
    );
}

#[test]
fn snap_object_alignment_grid_nudge_and_bounds_guard_coordinates() {
    assert!((snap_value(27.0, 10.0) - 30.0).abs() < 1e-4);
    assert!((snap_value(27.0, 0.0) - 27.0).abs() < 1e-4);
    let snapped = snap_point(ScenePoint::new(14.0, 26.0).unwrap(), 10.0).unwrap();
    assert!((snapped.x() - 10.0).abs() < 1e-4);
    assert!((snapped.y() - 30.0).abs() < 1e-4);

    // Object snapping aligns left/top edges to peer objects and emits SnapGuides.
    let peer = SceneRect::new(300.0, 100.0, 100.0, 100.0).unwrap();
    let (sx, sy, guides) =
        snap_rect_to_objects_and_grid(297.0, 103.0, 80.0, 60.0, &[peer], 10.0, 8.0);
    assert!((sx - 300.0).abs() < 1e-3);
    assert!((sy - 100.0).abs() < 1e-3);
    assert!(guides.contains(&SnapGuide::Vertical(300.0)));
    assert!(guides.contains(&SnapGuide::Horizontal(100.0)));

    // Arrow key nudge: 10px default, 40px with Shift.
    assert_eq!(arrow_nudge_delta("ArrowRight", false), Some((10.0, 0.0)));
    assert_eq!(arrow_nudge_delta("ArrowRight", true), Some((40.0, 0.0)));
    assert_eq!(arrow_nudge_delta("ArrowUp", false), Some((0.0, -10.0)));
    assert_eq!(arrow_nudge_delta("ArrowDown", true), Some((0.0, 40.0)));
    assert_eq!(arrow_nudge_delta("KeyA", false), None);
    // In a diagram a step of the grid, and five with Shift, as in the app.
    let mut grid = RosoomEditorState::default();
    assert_eq!(grid.arrow_delta("ArrowLeft", false), Some((-10.0, 0.0)));
    assert_eq!(grid.arrow_delta("ArrowDown", true), Some((0.0, 50.0)));
    grid.snap_grid = 4.0;
    assert_eq!(grid.arrow_delta("ArrowUp", true), Some((0.0, -20.0)));
    assert_eq!(grid.arrow_delta("KeyA", true), None);

    assert!(validate_page_bounds(
        SceneRect::new(10.0, 10.0, 100.0, 50.0).unwrap(),
        800.0,
        600.0
    )
    .is_ok());
    assert_eq!(
        validate_page_bounds(
            SceneRect::new(5000.0, 10.0, 100.0, 50.0).unwrap(),
            800.0,
            600.0
        ),
        Err(WebErrorCode::Limit)
    );
}

#[test]
fn pointer_drag_resize_rotate_and_port_connect_gestures_commit_single_revision_bound_ops() {
    let target = SceneTarget::Node { page: 0, node: 101 };
    let mut gesture = Gesture::begin(target, ScenePoint::new(100.0, 100.0).unwrap(), 3, Some(7));
    gesture.drag(pt(148.0, 122.0), GRID, &[]).unwrap();
    assert_eq!(gesture.ghost_delta(), (50.0, 20.0));

    // Revision mismatch rejects commit with Conflict instead of applying stale drag.
    assert_eq!(gesture.finish(4), Err(WebErrorCode::Conflict));

    // Matching revision produces exactly one Move SceneOp.
    let op = gesture.finish(3).unwrap().unwrap();
    assert!(
        matches!(op, SceneOp::Move { target: t, delta } if t == target && (delta.dx() - 50.0).abs() < 1e-3 && (delta.dy() - 20.0).abs() < 1e-3)
    );

    // Rosoom state: move, resize handle, rotate handle, port-to-port connector drag, cancel, restart.
    let mut state = RosoomEditorState::default();
    assert_eq!(state.snap_grid, 10.0);
    state.on_summary(sample_diagram(3, false));

    // Resize handle drag -> Resize SceneOp.
    state
        .begin_resize(
            target,
            ResizeHandle::Se,
            ScenePoint::new(220.0, 160.0).unwrap(),
            Some(8),
        )
        .unwrap();
    state
        .update_drag(ScenePoint::new(260.0, 190.0).unwrap(), GRID)
        .unwrap();
    let resize_op = state.finish_drag().unwrap().unwrap();
    assert!(
        matches!(resize_op, SceneOp::Resize { target: t, bounds } if t == target && bounds.w() > 140.0 && bounds.h() > 75.0)
    );

    // Rotate handle drag -> Rotate SceneOp.
    state
        .begin_rotate(target, ScenePoint::new(160.0, 70.0).unwrap(), Some(9))
        .unwrap();
    state
        .update_drag(ScenePoint::new(220.0, 130.0).unwrap(), GRID)
        .unwrap();
    let rotate_op = state.finish_drag().unwrap().unwrap();
    assert!(
        matches!(rotate_op, SceneOp::Rotate { target: t, angle } if t == target && angle.degrees() > 0.0)
    );

    // Port-to-port connector drag from node 101 East to node 102 -> Connect SceneOp.
    state
        .begin_connect_drag(
            PortRef {
                page: 0,
                node: 101,
                port: ScenePort::East,
            },
            ScenePoint::new(220.0, 130.0).unwrap(),
            Some(10),
        )
        .unwrap();
    state
        .update_drag(ScenePoint::new(350.0, 150.0).unwrap(), GRID)
        .unwrap();
    let connect_op = state.finish_drag().unwrap().unwrap();
    assert!(matches!(
        connect_op,
        SceneOp::Connect { from, to, route: LineRoute::Curved, .. }
            if from.node == 101 && matches!(to.port, ScenePort::Near { at, .. } if at == pt(350.0, 150.0))
    ));

    // Cancel clears ghost without emitting any edit.
    state
        .begin_drag(target, ScenePoint::new(100.0, 100.0).unwrap(), Some(7))
        .unwrap();
    assert!(state.gesture.is_some());
    state.cancel_drag();
    assert!(state.gesture.is_none());
    assert_eq!(state.finish_drag(), Ok(None));

    // Worker restart drops any in-flight local drag ghost cleanly.
    state
        .begin_drag(target, ScenePoint::new(100.0, 100.0).unwrap(), Some(7))
        .unwrap();
    state.on_worker_restarted(true);
    assert!(state.gesture.is_none());
    assert!(state.worker_restarted_notice);
}

#[test]
fn rosoom_outline_stable_ids_deleted_targets_and_simplified_overwrite_guard() {
    let mut state = RosoomEditorState::default();
    state.on_summary(sample_diagram(1, true));
    assert!(state.is_simplified());
    assert!(
        !state.can_overwrite_original(),
        "simplified diagram imports must never silently overwrite the original"
    );
    assert!(can_export_single_page_svg(state.summary.as_ref().unwrap()));

    let page = state.active_page_summary().unwrap();
    let outline = build_outline(page);
    assert_eq!(outline.len(), 2);
    assert_eq!(outline[0].id, 101);
    assert!(outline[0].rtl);
    assert_eq!(outline[1].id, 102);
    assert!(!outline[1].rtl);

    // Keyboard manipulation helpers and connect validation.
    assert!(nudge_node(page, 101, 10.0, 0.0).is_ok());
    assert!(resize_node_by(page, 101, 20.0, 10.0).is_ok());
    assert!(rotate_node_by(page, 101, 15.0).is_ok());
    assert_eq!(
        nudge_node(page, 999, 10.0, 0.0),
        Err(WebErrorCode::Conflict)
    );

    assert!(build_connect_op(
        page,
        PortRef {
            page: 0,
            node: 101,
            port: ScenePort::East,
        },
        PortRef {
            page: 0,
            node: 102,
            port: ScenePort::West,
        },
        "رابط".to_owned(),
    )
    .is_ok());
    assert_eq!(
        build_connect_op(
            page,
            PortRef {
                page: 0,
                node: 101,
                port: ScenePort::East,
            },
            PortRef {
                page: 0,
                node: 999,
                port: ScenePort::West,
            },
            String::new(),
        ),
        Err(WebErrorCode::Conflict)
    );

    // Deleting the selected node orphans selection instead of retargeting another node.
    state.select(Some(SceneTarget::Node { page: 0, node: 101 }));
    let mut next_sum = sample_diagram(2, false);
    next_sum.pages[0].nodes.retain(|n| n.id != 101);
    state.on_summary(next_sum);
    assert_eq!(state.selected, None);
    assert!(state.can_overwrite_original());
}

#[test]
fn shara2e7_paged_detail_pointer_gestures_and_flattened_overwrite_guard() {
    let deck = DeckSummary {
        rev: 2,
        format: LocalFormat::Pptx,
        editing: true,
        dirty: true,
        flattened: true,
        truncated: false,
        simplified_conversion: false,
        can_undo: true,
        can_redo: false,
        width_bits: 960.0_f32.to_bits(),
        height_bits: 540.0_f32.to_bits(),
        slides: vec![
            SlideSummary {
                id: 11,
                index: 0,
                hidden: false,
                rtl: true,
                title: "المقدمة".to_owned(),
                has_notes: true,
                shape_count: 1,
            },
            SlideSummary {
                id: 22,
                index: 1,
                hidden: true,
                rtl: false,
                title: "Backup".to_owned(),
                has_notes: false,
                shape_count: 0,
            },
        ],
    };
    let slide11_detail = SlideDetail {
        id: 11,
        index: 0,
        hidden: false,
        rtl: true,
        title: "المقدمة".to_owned(),
        notes: "ملاحظة سرية".to_owned(),
        shapes: vec![SlideShapeSummary {
            id: 201,
            bounds: SceneRect::new(40.0, 40.0, 400.0, 100.0).unwrap(),
            angle: SceneAngle::new(0.0).unwrap(),
            text: "عنوان".to_owned(),
            rtl: true,
            editable: true,
            line: None,
            look: None,
            name: None,
        }],
    };

    let mut state = Shara2e7EditorState::default();
    state.on_summary(deck.clone());
    // Text editing is refused until full untruncated slide detail is loaded.
    assert!(!state.can_edit_slide_text());
    state.on_slide_detail(slide11_detail.clone(), 2);
    assert!(state.can_edit_slide_text());
    assert_eq!(
        hit_test_slide_shape(&slide11_detail, pt(100.0, 80.0), 12.0),
        Some(201)
    );

    // Pointer move, resize, and rotate gestures on Shara2e7 shapes emit SceneOps.
    state
        .begin_drag(11, 201, ScenePoint::new(100.0, 80.0).unwrap(), Some(1))
        .unwrap();
    state
        .update_drag(ScenePoint::new(150.0, 110.0).unwrap(), GRID)
        .unwrap();
    let move_op = state.finish_drag().unwrap().unwrap();
    assert!(matches!(
        move_op,
        SceneOp::Move {
            target: SceneTarget::Shape {
                slide: 11,
                shape: 201
            },
            ..
        }
    ));

    state
        .begin_resize(
            11,
            201,
            ResizeHandle::Se,
            ScenePoint::new(440.0, 140.0).unwrap(),
            Some(2),
        )
        .unwrap();
    state
        .update_drag(ScenePoint::new(480.0, 170.0).unwrap(), GRID)
        .unwrap();
    let resize_op = state.finish_drag().unwrap().unwrap();
    assert!(matches!(
        resize_op,
        SceneOp::Resize {
            target: SceneTarget::Shape {
                slide: 11,
                shape: 201
            },
            bounds
        } if bounds.w() > 420.0 && bounds.h() > 115.0
    ));

    state
        .begin_rotate(11, 201, ScenePoint::new(240.0, 20.0).unwrap(), Some(3))
        .unwrap();
    state
        .update_drag(ScenePoint::new(320.0, 90.0).unwrap(), GRID)
        .unwrap();
    let rotate_op = state.finish_drag().unwrap().unwrap();
    assert!(matches!(
        rotate_op,
        SceneOp::Rotate {
            target: SceneTarget::Shape {
                slide: 11,
                shape: 201
            },
            angle
        } if angle.degrees() > 0.0
    ));

    // Limit error on detail load blocks writeback so clipped text is never saved.
    assert!(state.on_slide_detail_failed(11, WebErrorCode::Limit));
    assert!(!state.can_edit_slide_text());

    assert!(state.select_slide(22));
    assert_eq!(state.active_slide, Some(22));
    assert!(state.needs_separate_copy_warning());
    assert!(
        !state.can_overwrite_original(),
        "flattened decks must never silently overwrite the original"
    );

    // Reordering keeps active_slide pinned to SlideId 22.
    let mut reordered = deck.clone();
    reordered.slides.swap(0, 1);
    reordered.slides[0].index = 0;
    reordered.slides[1].index = 1;
    state.on_summary(reordered);
    assert_eq!(state.active_slide, Some(22));

    // Slide & shape keyboard ops respect bounds and missing targets.
    assert!(move_slide_earlier(&deck, 11).is_none());
    assert!(matches!(
        move_slide_later(&deck, 11),
        Some(SceneOp::MoveSlide {
            slide: 11,
            to_index: 1
        })
    ));
    assert!(matches!(
        toggle_slide_hidden(&deck, 22),
        Some(SceneOp::SetSlideHidden {
            slide: 22,
            hidden: false
        })
    ));
    assert!(delete_slide_if_allowed(&deck, 22).is_some());
    assert!(nudge_shape(&slide11_detail, 201, 10.0, -5.0).is_ok());
    assert!(resize_shape_by(&slide11_detail, 201, 20.0, 10.0).is_ok());
    assert!(rotate_shape_by(&slide11_detail, 201, 15.0).is_ok());
    assert_eq!(
        nudge_shape(&slide11_detail, 999, 10.0, 0.0),
        Err(WebErrorCode::Conflict)
    );
}

const NODE: SceneTarget = SceneTarget::Node { page: 0, node: 101 };

#[test]
fn a_group_without_a_label_is_moved_but_has_nothing_to_type_in() {
    let mut st = RosoomEditorState::default();
    let mut summary = sample_diagram(1, false);
    summary.pages[0].nodes[0].mute = true;
    st.on_summary(summary);
    st.select(Some(NODE));
    assert!(st.can_move_selected());
    assert_eq!(st.text_target(), None);
    let other = SceneTarget::Node { page: 0, node: 102 };
    st.select(Some(other));
    assert_eq!(st.text_target(), Some(other));

    // Together with a shape that has a label, in both orders: nothing to type in, and only
    // that shape gets what is for its text. Both get what is for shapes.
    let mut summary = lettered(1);
    summary.pages[0].nodes[0].mute = true;
    summary.pages[0].nodes[0].look.letters = None;
    summary.pages[0].nodes[1].kind = DiagramNodeKind::Rectangle;
    for [first, second] in [[NODE, other], [other, NODE]] {
        let mut st = RosoomEditorState::default();
        st.on_summary(summary.clone());
        st.select(Some(first));
        st.toggle(second);
        assert_eq!(st.all_selected(), [first, second]);
        assert_eq!(st.text_target(), None);
        assert!(st.take_text_edits().is_empty());
        let change = LookChange::Color([9; 3]);
        assert_eq!(
            st.format_objects(&st.all_selected(), change.clone()),
            Some(SceneOp::Format {
                target: other,
                change
            })
        );
        let change = LookChange::Fill(Some([9; 3]));
        assert_eq!(
            st.format_objects(&st.all_selected(), change.clone()),
            Some(SceneOp::FormatAll {
                targets: vec![first, second],
                change
            })
        );
        // Without the second one, the first is as it was alone.
        st.toggle(second);
        assert_eq!(st.text_target(), (first == other).then_some(other));
    }
}

#[test]
fn why_a_diagram_is_view_only_and_a_hidden_label_are_told() {
    let mut st = RosoomEditorState::default();
    let mut summary = sample_diagram(0, false);
    st.on_summary(summary.clone());
    assert_eq!(st.why_view_only(false), None);
    assert!(!st.hides_a_label());
    summary.pages[0].hides_a_label = true;
    summary.editable = false;
    summary.view_only = ["Why.".to_owned(), "لماذا.".to_owned()];
    st.on_summary(summary.clone());
    assert_eq!(st.why_view_only(false), Some("Why."));
    assert_eq!(st.why_view_only(true), Some("لماذا."));
    assert!(st.hides_a_label());
    // Its size has a message of its own.
    summary.too_large = true;
    st.on_summary(summary);
    assert_eq!(st.why_view_only(false), None);
}

#[test]
fn the_frame_of_a_node_gives_way_to_what_else_is_there() {
    let node = |id, x, y, w, h, deg| DiagramNodeSummary {
        id,
        bounds: SceneRect::new(x, y, w, h).unwrap(),
        angle: SceneAngle::new(deg).unwrap(),
        ..sample_page().nodes[0].clone()
    };
    let mut summary = sample_diagram(1, false);
    let page = &mut summary.pages[0];
    page.nodes = vec![
        node(1, 100.0, 60.0, 120.0, 40.0, 0.0),
        node(101, 100.0, 100.0, 120.0, 60.0, 0.0),
        node(3, 110.0, 140.0, 40.0, 40.0, 0.0),
    ];
    page.edges = vec![DiagramEdgeSummary {
        id: 7,
        from: None,
        to: None,
        points: vec![pt(220.0, 130.0), pt(400.0, 130.0)],
        label: String::new(),
        rtl: None,
        orthogonal: true,
        look: DiagramLook::default(),
    }];
    let mut state = RosoomEditorState::default();
    state.on_summary(summary);
    state.select(Some(NODE));
    let at = |state: &RosoomEditorState, x, y| state.target_at(pt(x, y), 12.0, true);
    let of = |node| Some(SceneTarget::Node { page: 0, node });
    assert_eq!(at(&state, 200.0, 97.0), of(1), "one that touches it");
    assert_eq!(
        at(&state, 200.0, 103.0),
        of(101),
        "its own side of the border"
    );
    assert_eq!(at(&state, 130.0, 157.0), of(3), "one on top, inside");
    assert_eq!(at(&state, 130.0, 163.0), of(3), "one on top, outside");
    let line = Some(SceneTarget::Edge { page: 0, edge: 7 });
    assert_eq!(at(&state, 225.0, 138.0), line);
    assert_eq!(at(&state, 225.0, 110.0), of(101), "nothing else is there");
    assert_eq!(state.target_at(pt(225.0, 110.0), 12.0, false), None);

    // While its text is typed, its own side of the border is its own.
    state.label.open(false);
    assert_eq!(at(&state, 130.0, 157.0), of(101));
    assert_eq!(at(&state, 130.0, 163.0), of(3));
    assert_eq!(at(&state, 200.0, 97.0), of(1));

    // The card it lies on gives way, but not to what is below the card. A connector on
    // the card still wins, and so does a card that does not surround it or lies in front.
    let mut summary = state.summary.clone().unwrap();
    let text = node(101, 100.0, 100.0, 120.0, 60.0, 30.0);
    let mut card = node(5, 60.0, 40.0, 300.0, 180.0, 0.0);
    let below = node(1, 60.0, 40.0, 60.0, 200.0, 0.0);
    summary.pages[0].nodes = vec![below.clone(), card.clone(), text.clone()];
    let mut on_card = RosoomEditorState::default();
    on_card.on_summary(summary.clone());
    on_card.select(Some(NODE));
    assert_eq!(
        at(&on_card, 100.0, 145.0),
        of(101),
        "on the card, over the one below"
    );
    assert_eq!(at(&on_card, 228.0, 138.0), line);
    assert_eq!(on_card.target_at(pt(100.0, 145.0), 12.0, false), of(5));
    on_card.label.open(false);
    assert_eq!(at(&on_card, 100.0, 145.0), of(101));
    on_card.label.close();
    summary.rev = 2;
    summary.pages[0].nodes = vec![below.clone(), text.clone(), card.clone()];
    on_card.on_summary(summary.clone());
    assert_eq!(at(&on_card, 100.0, 145.0), of(5), "in front");
    card.bounds = SceneRect::new(60.0, 40.0, 100.0, 180.0).unwrap();
    summary.rev = 3;
    summary.pages[0].nodes = vec![below, card, text];
    on_card.on_summary(summary);
    assert_eq!(at(&on_card, 100.0, 145.0), of(5), "only partly under it");

    // A connector is pressed, not dragged.
    let edge = SceneTarget::Edge { page: 0, edge: 7 };
    state.begin_drag(edge, pt(300.0, 130.0), Some(1)).unwrap();
    assert_eq!(state.selected, line);
    state.update_drag(pt(350.0, 170.0), GRID).unwrap();
    assert_eq!(state.finish_drag().unwrap(), None);

    // Turned by a quarter it is 60 wide and 120 high around (160, 130).
    let mut summary = state.summary.clone().unwrap();
    summary.pages[0].nodes = vec![
        node(1, 190.0, 80.0, 60.0, 30.0, 0.0),
        node(101, 100.0, 100.0, 120.0, 60.0, 90.0),
    ];
    let mut state = RosoomEditorState::default();
    state.on_summary(summary);
    state.select(Some(NODE));
    assert_eq!(at(&state, 187.0, 90.0), of(101));
    assert_eq!(at(&state, 193.0, 90.0), of(1));
    assert_eq!(at(&state, 160.0, 66.0), of(101));
}

#[test]
fn the_frame_of_a_shape_gives_way_to_what_else_is_there() {
    let mut slide = detail(11, ["a", "b"], "n");
    let shape = |i: u64, x, y, w, h, deg| SlideShapeSummary {
        id: 1100 + i,
        bounds: SceneRect::new(x, y, w, h).unwrap(),
        angle: SceneAngle::new(deg).unwrap(),
        ..slide.shapes[0].clone()
    };
    slide.shapes = vec![
        shape(1, 100.0, 60.0, 120.0, 40.0, 0.0),
        shape(0, 100.0, 100.0, 120.0, 60.0, 0.0),
        shape(2, 110.0, 140.0, 40.0, 40.0, 0.0),
        // Turned by a quarter, this one is 20 wide and 80 high around (240, 130).
        shape(3, 200.0, 120.0, 80.0, 20.0, 90.0),
    ];
    let mut state = Shara2e7EditorState::default();
    state.on_summary(deck(1));
    state.on_slide_detail(slide, 1);
    state.select_shape(Some(1100));
    let at = |state: &Shara2e7EditorState, x, y| state.target_at(pt(x, y), 12.0, true);
    assert_eq!(at(&state, 200.0, 97.0), Some((11, 1101)));
    assert_eq!(at(&state, 200.0, 103.0), Some((11, 1100)));
    assert_eq!(at(&state, 130.0, 157.0), Some((11, 1102)));
    assert_eq!(at(&state, 130.0, 163.0), Some((11, 1102)));
    assert_eq!(at(&state, 232.0, 95.0), Some((11, 1103)));
    assert_eq!(at(&state, 225.0, 130.0), Some((11, 1100)));
    assert_eq!(state.target_at(pt(225.0, 130.0), 12.0, false), None);
    state.shape_text.open(false);
    assert_eq!(at(&state, 130.0, 157.0), Some((11, 1100)));
    assert_eq!(at(&state, 130.0, 163.0), Some((11, 1102)));

    // The card it lies on gives way, unless it only surrounds a part of it.
    for (width, taken) in [(300.0, 1100), (100.0, 1105)] {
        let mut slide = detail(11, ["a", "b"], "n");
        let first = slide.shapes[0].clone();
        slide.shapes[0].id = 1105;
        slide.shapes[0].bounds = SceneRect::new(60.0, 40.0, width, 180.0).unwrap();
        slide.shapes[1] = SlideShapeSummary {
            bounds: SceneRect::new(100.0, 100.0, 120.0, 60.0).unwrap(),
            angle: SceneAngle::new(30.0).unwrap(),
            ..first
        };
        let mut state = Shara2e7EditorState::default();
        state.on_summary(deck(1));
        state.on_slide_detail(slide, 1);
        state.select_shape(Some(1100));
        assert_eq!(at(&state, 100.0, 145.0), Some((11, taken)));
        assert_eq!(
            state.target_at(pt(100.0, 145.0), 12.0, false),
            Some((11, 1105))
        );
        state.shape_text.open(false);
        assert_eq!(at(&state, 100.0, 145.0), Some((11, taken)));
    }
}

#[test]
fn a_line_on_a_slide_is_taken_near_the_line_and_not_in_its_box() {
    let bounds = SceneRect::new(100.0, 100.0, 200.0, 100.0).unwrap();
    for (deg, rises, on, off) in [
        (0.0, false, [(200.0, 150.0), (120.0, 112.0)], (120.0, 190.0)),
        (0.0, true, [(200.0, 150.0), (120.0, 188.0)], (120.0, 110.0)),
        // Turned by a quarter, the box is 100 wide and 200 high around (200, 150).
        (90.0, false, [(200.0, 150.0), (240.0, 70.0)], (160.0, 70.0)),
        (90.0, true, [(200.0, 150.0), (160.0, 70.0)], (240.0, 70.0)),
    ] {
        for (x, y) in on {
            assert!(
                hit_test_diagonal(pt(x, y), (bounds, deg), rises, 4.0),
                "{deg} {rises} {x}"
            );
        }
        let (x, y) = off;
        assert!(
            !hit_test_diagonal(pt(x, y), (bounds, deg), rises, 12.0),
            "{deg} {rises} {x}"
        );
    }

    // A line over a text: only the line itself is in the way of it.
    let mut slide = detail(11, ["under", "line"], "n");
    slide.shapes[0].bounds = SceneRect::new(220.0, 100.0, 80.0, 30.0).unwrap();
    slide.shapes[1].bounds = bounds;
    slide.shapes[1].line = Some(false);
    let (under, line) = (slide.shapes[0].id, slide.shapes[1].id);
    let at = |x, y| hit_test_slide_shape(&slide, pt(x, y), 12.0);
    assert_eq!(at(280.0, 110.0), Some(under));
    assert_eq!(at(180.0, 140.0), Some(line));
    assert_eq!(at(120.0, 190.0), None, "in the box, far from the line");
    // Beside the line it is still taken, but not from the edge of what it ends at.
    assert_eq!(at(180.0, 150.0), Some(line));
    slide.shapes[0].bounds = SceneRect::new(170.0, 146.0, 80.0, 30.0).unwrap();
    assert_eq!(
        hit_test_slide_shape(&slide, pt(180.0, 150.0), 12.0),
        Some(under)
    );
}

#[test]
fn a_drag_finds_a_box_that_grew_with_its_text() {
    let shape = SceneRect::new(100.0, 100.0, 200.0, 40.0).unwrap();
    let grown = |y: f32| SceneRect::new(100.0, y, 200.0, 90.0).unwrap();
    let start = pt(110.0, 101.0);
    let shift = Gesture::begin_move(NODE, shape, start, 1, None);
    let size = Gesture::begin_resize(NODE, (shape, 0.0), ResizeHandle::E, start, 1, None);
    let turn = Gesture::begin_rotate(NODE, pt(200.0, 120.0), 0.0, start, 1, None);
    for gesture in [&shift, &size, &turn] {
        // The text stands at the top, in the middle or at the bottom of the box.
        for y in [100.0, 75.0, 50.0] {
            assert!(gesture.finds(grown(y), 0.0), "the side at {y} stayed");
        }
    }
    // Somebody moved it, so the drag began somewhere else.
    let moved = SceneRect::new(130.0, 110.0, 200.0, 40.0).unwrap();
    assert!(!shift.finds(moved, 0.0) && !size.finds(moved, 0.0));
    assert!(!size.finds(shape, 20.0) && !turn.finds(shape, 20.0));
    // Turned, the side it stands at is what stays, not its corner before the turn.
    // Its top is on the right now, at 220, and it grew by 50 to the left.
    let to_the_left = SceneRect::new(75.0, 75.0, 200.0, 90.0).unwrap();
    assert!(shift.finds(to_the_left, 90.0));
    assert!(!shift.finds(to_the_left, 0.0));
}

/// Drag `handle` of a box at (100, 100) sized 200 x 100, turned by `angle`.
fn resized(handle: ResizeHandle, angle: f32, delta: (f32, f32), input: DragInput) -> [f32; 4] {
    let shape = SceneRect::new(100.0, 100.0, 200.0, 100.0).unwrap();
    let mut g = Gesture::begin_resize(NODE, (shape, angle), handle, pt(0.0, 0.0), 1, None);
    g.drag(pt(delta.0, delta.1), input, &[]).unwrap();
    let r = g.ghost_rect().unwrap();
    [r.x(), r.y(), r.w(), r.h()]
}

fn close(got: [f32; 4], want: [f32; 4]) {
    assert!(
        got.iter().zip(want).all(|(a, b)| (a - b).abs() < 0.01),
        "{got:?} is not {want:?}"
    );
}

#[test]
fn each_of_the_eight_handles_moves_its_own_edges_and_keeps_the_opposite_ones() {
    let delta = (20.0, 10.0);
    for (handle, want) in [
        (ResizeHandle::Nw, [120.0, 110.0, 180.0, 90.0]),
        (ResizeHandle::N, [100.0, 110.0, 200.0, 90.0]),
        (ResizeHandle::Ne, [100.0, 110.0, 220.0, 90.0]),
        (ResizeHandle::E, [100.0, 100.0, 220.0, 100.0]),
        (ResizeHandle::Se, [100.0, 100.0, 220.0, 110.0]),
        (ResizeHandle::S, [100.0, 100.0, 200.0, 110.0]),
        (ResizeHandle::Sw, [120.0, 100.0, 180.0, 110.0]),
        (ResizeHandle::W, [120.0, 100.0, 180.0, 100.0]),
    ] {
        close(resized(handle, 0.0, delta, GRID), want);
    }
    assert_eq!(ResizeHandle::ALL.len(), 8);

    // Dragging an edge past the other one stops at the smallest size.
    close(
        resized(ResizeHandle::Nw, 0.0, (900.0, 900.0), GRID),
        [276.0, 176.0, 24.0, 24.0],
    );
}

#[test]
fn shift_keeps_proportions_and_alt_turns_snapping_off() {
    // The box is 2:1 and stays 2:1 from a corner, with the opposite corner in place.
    close(
        resized(ResizeHandle::Se, 0.0, (100.0, 0.0), SHIFT),
        [100.0, 100.0, 300.0, 150.0],
    );
    close(
        resized(ResizeHandle::Nw, 0.0, (100.0, 0.0), SHIFT),
        [200.0, 150.0, 100.0, 50.0],
    );
    // A side handle changes one side, with or without Shift.
    close(
        resized(ResizeHandle::E, 0.0, (100.0, 40.0), SHIFT),
        [100.0, 100.0, 300.0, 100.0],
    );
    // The grid rounds 3 and 7 away; Alt keeps them.
    close(
        resized(ResizeHandle::Se, 0.0, (3.0, 7.0), GRID),
        [100.0, 100.0, 200.0, 110.0],
    );
    close(
        resized(ResizeHandle::Se, 0.0, (3.0, 7.0), ALT),
        [100.0, 100.0, 203.0, 107.0],
    );

    let shape = SceneRect::new(100.0, 100.0, 120.0, 60.0).unwrap();
    let peer = SceneRect::new(300.0, 400.0, 50.0, 50.0).unwrap();
    let moved = |to: ScenePoint, input| {
        let mut g = Gesture::begin_move(NODE, shape, pt(0.0, 0.0), 1, None);
        let guides = g.drag(to, input, &[peer]).unwrap();
        (g.ghost_delta(), guides)
    };
    // 197 px right puts the left edge 3 px before the other shape: it lines up.
    let (delta, guides) = moved(pt(197.0, 12.0), GRID);
    assert_eq!(delta, (200.0, 10.0));
    assert_eq!(guides, [SnapGuide::Vertical(300.0)]);
    let (delta, guides) = moved(pt(197.0, 12.0), ALT);
    assert_eq!(delta, (197.0, 12.0));
    assert!(guides.is_empty());
    // Shift moves along the longer axis only.
    assert_eq!(moved(pt(197.0, 12.0), SHIFT).0, (200.0, 0.0));
    assert_eq!(moved(pt(12.0, -53.0), SHIFT).0, (0.0, -50.0));
}

#[test]
fn a_turned_shape_resizes_along_its_own_sides() {
    // Turned a quarter clockwise, the east handle points down the page.
    let got = resized(ResizeHandle::E, 90.0, (0.0, 40.0), GRID);
    close(got, [80.0, 120.0, 240.0, 100.0]);
    // The west side, at the top of the page, has not moved: centre minus half the width.
    let top = |r: [f32; 4]| r[1] + r[3] * 0.5 - r[2] * 0.5;
    assert!((top(got) - top([100.0, 100.0, 200.0, 100.0])).abs() < 0.01);
}

#[test]
fn shift_turns_in_fifteen_degree_steps() {
    let turn = |input| {
        // From straight above the centre, about 40 degrees clockwise.
        let mut g = Gesture::begin_rotate(NODE, pt(0.0, 0.0), 0.0, pt(0.0, -100.0), 1, None);
        let rad = 40.0_f32.to_radians();
        g.drag(pt(100.0 * rad.sin(), -100.0 * rad.cos()), input, &[])
            .unwrap();
        g.ghost_angle_deg().unwrap()
    };
    assert!((turn(GRID) - 40.0).abs() < 0.01);
    assert!((turn(SHIFT) - 45.0).abs() < 0.01);
}

#[test]
fn a_shaky_click_changes_nothing_and_only_one_pointer_is_followed() {
    let held = DragInput {
        threshold: DRAG_THRESHOLD_PX,
        ..GRID
    };
    // A shape off the grid would jump onto it without the threshold.
    let shape = SceneRect::new(103.0, 104.0, 120.0, 60.0).unwrap();
    let mut g = Gesture::begin_move(NODE, shape, pt(150.0, 130.0), 1, Some(7));
    g.drag(pt(152.0, 132.0), held, &[]).unwrap();
    assert!(!g.started);
    assert_eq!(g.ghost_rect(), None);
    assert_eq!(g.finish(1), Ok(None));
    // Past the threshold it is a drag, also when the pointer comes back near the start.
    g.drag(pt(170.0, 130.0), held, &[]).unwrap();
    assert!(g.started);
    g.drag(pt(152.0, 132.0), held, &[]).unwrap();
    assert!(g.ghost_rect().is_some());

    assert!(g.follows(7));
    assert!(!g.follows(8), "a second finger does not move the shape");
}

#[test]
fn a_locked_node_can_be_selected_but_not_changed() {
    let mut state = RosoomEditorState::default();
    let mut sum = sample_diagram(1, false);
    sum.pages[0].nodes[0].locked = true;
    state.on_summary(sum);
    let at = pt(110.0, 110.0);
    assert!(state.begin_drag(NODE, at, None).is_err());
    assert_eq!(state.selected, Some(NODE));
    assert!(state.begin_rotate(NODE, at, None).is_err());
    assert!(state.begin_resize(NODE, ResizeHandle::W, at, None).is_err());
    assert!(state.gesture.is_none() && !state.can_move_selected());
}

/// The change `op` carries.
fn typed(op: &SceneOp) -> &TypedText {
    match op {
        SceneOp::Type(edit) => edit,
        other => panic!("expected typed text, got {other:?}"),
    }
}

/// Send what is waiting in `draft` as text of [`NODE`]: what the engine makes of `now`.
fn sent_text(draft: &mut TextDraft, now: &str, rev: u32) -> Option<String> {
    let op = draft.commit(TextPlace::On(NODE), rev)?;
    Some(typed(&op).apply(now).unwrap())
}

#[test]
fn a_text_box_keeps_typing_and_follows_undo() {
    let mut draft = TextDraft::default();
    draft.load("one");
    assert_eq!(
        sent_text(&mut draft, "one", 2),
        None,
        "nothing typed, nothing sent"
    );
    draft.text = "two".into();
    // A reply about another edit does not touch what is being typed.
    draft.sync("one", 1);
    assert_eq!(draft.text, "two");
    assert_eq!(sent_text(&mut draft, "one", 2).as_deref(), Some("two"));
    assert_eq!(sent_text(&mut draft, "two", 2), None, "sent once");
    // A reply from before the edit still has the old text; the edit's own has the new.
    draft.sync("one", 1);
    assert_eq!(draft.text, "two");
    draft.sync("two", 2);
    // Undo puts the old text back into the box.
    draft.sync("one", 3);
    assert_eq!(draft.text, "one");
    assert!(!draft.is_unsaved());

    draft.text = "three".into();
    assert!(sent_text(&mut draft, "one", 4).is_some());
    draft.refused("one");
    assert!(draft.is_unsaved(), "a refused edit stays in the box");
    assert_eq!(draft.text, "three");
}

/// `|` is the caret. The field shows `old`, and the document made the other text of it.
fn caret_follows(old: &str, new: &str) {
    let place = |text: &str| text.split('|').next().unwrap().encode_utf16().count() as u32;
    let bare = |text: &str| text.replace('|', "");
    let to = follow_in_field(&bare(old), &bare(new), place(old));
    assert_eq!(to, place(new), "{old:?} -> {new:?}");
}

#[test]
fn the_caret_stays_with_its_letters_when_a_list_gets_other_marks() {
    for [one, two, three] in [["One", "Two", "Three"], ["واحد", "اثنان", "ثلاثة 🎉"]]
    {
        // What was left of a bullet is gone.
        caret_follows(
            &format!("• {one}\n•|{two}\n• {three}"),
            &format!("• {one}\n|{two}\n• {three}"),
        );
        // Other numbers, also longer ones, with the caret before, in and after the row.
        for (was, is) in [(3, 2), (10, 9), (9, 10)] {
            caret_follows(
                &format!("1. {one}|\n{was}. {three}"),
                &format!("1. {one}|\n{is}. {three}"),
            );
            caret_follows(
                &format!("1. {one}\n|{was}. {three}"),
                &format!("1. {one}\n|{is}. {three}"),
            );
            caret_follows(
                &format!("1. {one}\n{was}. |{three}\n{two}"),
                &format!("1. {one}\n{is}. |{three}\n{two}"),
            );
            caret_follows(
                &format!("1. {one}\n{was}. {three}|\n{two}"),
                &format!("1. {one}\n{is}. {three}|\n{two}"),
            );
        }
    }
    caret_follows("🎉|a", "🎉|a");
    caret_follows("one|", "|");
    // The row is gone: the caret is at the end.
    caret_follows("a\nb\nc|", "x\ny|");
}

#[test]
fn letters_typed_before_a_list_got_its_numbers_go_on_in_the_new_text() {
    let (asked, kept) = ("1. One\n3. Three\n4. Four", "1. One\n2. Three\n3. Four");
    let start = |composing: bool| {
        let mut draft = TextDraft::default();
        draft.load("1. One\n2. Two\n3. Three\n4. Four");
        draft.open(false);
        draft.typed(asked.into());
        assert!(draft.commit(TextPlace::On(NODE), 2).is_some());
        draft.composing = composing;
        draft
    };
    // Nothing more was typed: the field shows what the document has.
    let mut draft = start(false);
    draft.sync(kept, 2);
    assert_eq!(draft.text, kept);
    assert!(!draft.is_unsaved());

    // More was typed: it is all there is left to send, and the new numbers stay.
    let more = "1. One\n3. Three!\n4. Four";
    let mut draft = start(false);
    draft.typed(more.into());
    draft.sync(kept, 2);
    assert_eq!(draft.text, "1. One\n2. Three!\n3. Four");
    let op = draft.commit(TextPlace::On(NODE), 3).unwrap();
    assert_eq!(typed(&op).text, "!");
    assert_eq!(
        typed(&op).join,
        TypeJoin::Step,
        "not a run: the text is another"
    );
    assert_eq!(typed(&op).apply(kept).unwrap(), draft.text);

    // A word being composed is left alone, and is put in the new text when it is done.
    let mut draft = start(true);
    draft.typed(more.into());
    draft.sync(kept, 2);
    assert_eq!(draft.text, more, "the input method has the field");
    assert!(draft.is_busy() && !draft.is_waiting());
    draft.typed("1. One\n3. Threeم\n4. Four".into());
    draft.composing = false;
    draft.typed("1. One\n3. Threeمر\n4. Four".into());
    assert_eq!(draft.text, "1. One\n2. Threeمر\n3. Four");
    assert!(draft.is_waiting());

    // A composition that was given up leaves the text of the document.
    let mut draft = start(true);
    draft.sync(kept, 2);
    draft.composing = false;
    draft.typed(asked.into());
    assert_eq!(draft.text, kept);
    assert!(!draft.is_unsaved());

    // Sent in the middle of a word, as Save does: the field has all of it.
    let mut draft = start(true);
    draft.typed(more.into());
    draft.sync(kept, 2);
    let op = draft.commit(TextPlace::On(NODE), 3).unwrap();
    assert_eq!(typed(&op).apply(kept).unwrap(), more);
    draft.sync("1. One\n2. Three!\n3. Four", 3);
    draft.composing = false;
    draft.typed(more.into());
    assert_eq!(draft.text, "1. One\n2. Three!\n3. Four");

    // With other rows nobody knows where the letters belong: they stay as typed.
    let mut draft = start(false);
    draft.typed(more.into());
    draft.sync("Other", 2);
    assert_eq!(draft.text, more);
}

#[test]
fn one_visit_to_a_text_is_one_undo_step_that_carries_only_what_changed() {
    let mut draft = TextDraft::default();
    draft.load("The plan");
    let send = |draft: &mut TextDraft, rev| {
        let op = draft.commit(TextPlace::On(NODE), rev).unwrap();
        typed(&op).clone()
    };
    draft.open(false);
    draft.typed("The plan!".into());
    let first = send(&mut draft, 2);
    assert_eq!((first.start, first.end, first.text.as_str()), (8, 8, "!"));
    assert_eq!(
        first.join,
        TypeJoin::New,
        "the first letter starts an undo step"
    );
    assert_eq!(first.rtl, None, "an old text keeps its direction");
    draft.typed("The plan!?".into());
    let second = send(&mut draft, 3);
    assert_eq!(second.text, "?");
    assert_eq!(second.join, TypeJoin::Run, "the next one belongs to it");

    // Coming back later is a new step.
    draft.close();
    draft.open(false);
    draft.typed("The plan".into());
    assert_eq!(send(&mut draft, 4).join, TypeJoin::New);

    // A change at another place belongs to the visit, but not to the run before it.
    draft.typed("My plan".into());
    assert_eq!(send(&mut draft, 5).join, TypeJoin::Step);
}

#[test]
fn a_text_written_anew_takes_the_direction_of_its_letters() {
    let style = |rtl| {
        let mut style = TextStyle::new(
            NODE,
            SceneRect::new(0.0, 0.0, 100.0, 40.0).unwrap(),
            SceneAngle::new(0.0).unwrap(),
            12.0,
        )
        .unwrap();
        style.rtl = rtl;
        style
    };
    let mut draft = TextDraft::default();
    draft.load("Start");
    draft.open(false);
    draft.style = Some(style(false));
    // Arabic added to an English text leaves it where it is.
    draft.typed("Start البداية".into());
    assert!(!draft.is_rtl());
    // All of it selected and typed over: it is an Arabic text now.
    draft.typed("ب".into());
    assert!(draft.is_rtl());
    let op = draft.commit(TextPlace::On(NODE), 2).unwrap();
    assert_eq!(typed(&op).rtl, Some(true));

    // The same with the first key pressed on a selected shape.
    draft.load("البداية");
    draft.open(true);
    draft.style = Some(style(true));
    draft.typed("S".into());
    assert!(!draft.is_rtl());
    // Digits alone say nothing about the direction.
    draft.typed("7".into());
    assert!(draft.is_rtl());
}

/// Entered again, a text shows at once where it is known to be, and never where it was.
#[test]
fn a_text_entered_again_is_not_shown_with_an_old_look() {
    let style = |target| {
        let bounds = SceneRect::new(0.0, 0.0, 100.0, 40.0).unwrap();
        TextStyle::new(target, bounds, SceneAngle::new(0.0).unwrap(), 12.0).unwrap()
    };
    let moved = |target| SceneOp::Move {
        target,
        delta: SceneDelta::new(10.0, 0.0).unwrap(),
    };
    let word = |target| {
        SceneOp::Type(TypedText {
            place: TextPlace::On(target),
            base: 0,
            start: 0,
            end: 0,
            text: "a".into(),
            rtl: None,
            join: TypeJoin::New,
            steps: 1,
        })
    };

    let mut state = RosoomEditorState::default();
    state.on_summary(sample_diagram(1, false));
    state.select(Some(NODE));
    let known = Some(style(NODE));
    let again = |state: &mut RosoomEditorState| {
        state.label.close();
        state.label.open(false);
        state.label.style
    };
    state.label.open(false);
    state.label.is_drawn(style(NODE), true);
    assert_eq!(again(&mut state), known, "nothing was changed");
    state.sent(word(NODE));
    assert_eq!(again(&mut state), known, "typing moves no label");
    assert!(state.sent_edits().only_type(), "an answer now is not old");
    state.sent(moved(NODE));
    state.sent(word(NODE));
    assert!(!state.sent_edits().only_type(), "one now can be");
    for op in [moved(NODE), moved(OTHER_NODE), SceneOp::Undo, SceneOp::Redo] {
        state.sent(op.clone());
        assert_eq!(state.label.style, known, "an open text stays in sight");
        state.label.open(false);
        assert_eq!(state.label.style, known, "a click in it changes nothing");
        assert_eq!(again(&mut state), None, "after {op:?}");
        // This answer was given before the document had the change.
        state.label.is_drawn(style(NODE), false);
        assert_eq!(again(&mut state), None, "an old answer after {op:?}");
        state.label.is_drawn(style(NODE), true);
        assert_eq!(again(&mut state), known, "answered after {op:?}");
    }

    // A refused text that comes back is entered again too, unless it was never left.
    for left in [true, false] {
        let mut draft = TextDraft::default();
        draft.load("one");
        draft.open(false);
        draft.is_drawn(style(NODE), true);
        draft.typed("two".into());
        draft.can_look_otherwise();
        if left {
            draft.close();
        }
        draft.put_back("two".into(), "one", true);
        assert!(draft.open && draft.is_rejected());
        assert_eq!(draft.style, known.filter(|_| !left));
    }

    // On a slide typing can give the box another size.
    let mut state = typing_in_a_shape("one");
    let target = state.text_target().unwrap();
    for op in [word(target), moved(target), SceneOp::Undo] {
        state.shape_text.is_drawn(style(target), true);
        state.shape_text.close();
        state.shape_text.open(false);
        assert_eq!(state.shape_text.style, Some(style(target)));
        state.sent(op.clone());
        state.shape_text.close();
        state.shape_text.open(false);
        assert_eq!(state.shape_text.style, None, "after {op:?}");
    }
}

#[test]
fn a_word_being_composed_and_a_refused_text_wait() {
    let mut draft = TextDraft::default();
    draft.load("");
    draft.open(false);
    draft.composing = true;
    draft.typed("مر".into());
    assert!(draft.is_unsaved(), "it counts as a change at once");
    assert!(!draft.is_waiting(), "but it is not sent half written");
    draft.composing = false;
    draft.typed("مرحبا".into());
    assert!(draft.is_waiting());

    assert!(draft.commit(TextPlace::On(NODE), 2).is_some());
    draft.refused("");
    assert_eq!(draft.text, "مرحبا");
    assert!(!draft.is_waiting(), "the same text is not sent again");
    draft.typed("مرح".into());
    assert!(draft.is_waiting(), "a changed one is");

    let place = TextPlace::On(NODE);
    draft.typed("x".repeat(place.max_bytes() + 1));
    assert!(draft.hold_if_long(place));
    assert!(draft.is_unsaved() && !draft.is_waiting());
    draft.typed("short".into());
    assert!(!draft.hold_if_long(place));
}

#[test]
fn typing_is_sent_one_edit_at_a_time() {
    let mut state = RosoomEditorState::default();
    state.on_summary(sample_diagram(1, false));
    state.select(Some(NODE));
    let old = state.label.text.clone();
    state.label.open(false);
    state.label.typed(format!("{old}1"));
    assert!(state.text_is_due() && state.has_unsaved_work());
    for op in state.take_text_edits() {
        state.sent(op);
    }
    state.label.typed(format!("{old}12"));
    state.label.typed(format!("{old}123"));
    assert!(!state.text_is_due(), "the first edit is still on its way");
    let mut next = sample_diagram(2, false);
    next.pages[0].nodes[0].label = format!("{old}1");
    state.on_summary(next);
    assert_eq!(state.label.text, format!("{old}123"), "typing goes on");
    assert!(state.label.open && state.text_is_due());
    let ops = state.take_text_edits();
    assert_eq!(ops.len(), 1, "everything typed meanwhile is one edit");
    assert_eq!(
        typed(&ops[0]).apply(&format!("{old}1")).unwrap(),
        format!("{old}123")
    );
}

#[test]
fn a_connector_is_found_near_its_line() {
    let mut page = sample_page();
    page.edges.push(DiagramEdgeSummary {
        id: 7,
        from: None,
        to: None,
        points: vec![pt(0.0, 0.0), pt(100.0, 0.0), pt(100.0, 80.0)],
        label: String::new(),
        rtl: None,
        orthogonal: true,
        look: DiagramLook::default(),
    });
    assert_eq!(hit_test_page_edge(&page, pt(50.0, 9.0), 12.0), Some(7));
    assert_eq!(hit_test_page_edge(&page, pt(110.0, 60.0), 12.0), Some(7));
    assert_eq!(hit_test_page_edge(&page, pt(50.0, 30.0), 12.0), None);
    assert_eq!(hit_test_page_edge(&page, pt(-20.0, 0.0), 12.0), None);
}

#[test]
fn a_new_look_in_a_diagram_shows_at_once_and_only_where_it_can_be() {
    let plain = DiagramLook {
        fill: Some([1; 3]),
        outline: Some([2; 3]),
        width: 150,
        ..DiagramLook::default()
    };
    let mut summary = sample_diagram(1, false);
    let page = &mut summary.pages[0];
    page.nodes[0].look = plain;
    page.nodes[1].kind = DiagramNodeKind::TextBox;
    page.nodes[1].look.letters = lettered(1).pages[0].nodes[1].look.letters;
    page.edges = vec![DiagramEdgeSummary {
        id: 7,
        from: None,
        to: None,
        points: vec![pt(0.0, 0.0), pt(100.0, 0.0)],
        label: String::new(),
        rtl: None,
        orthogonal: true,
        look: DiagramLook {
            fill: None,
            ..plain
        },
    }];
    let mut state = RosoomEditorState::default();
    state.on_summary(summary.clone());
    let edge = SceneTarget::Edge { page: 0, edge: 7 };
    let text_box = SceneTarget::Node { page: 0, node: 102 };
    assert_eq!(state.selected_look(), None);
    state.select(Some(NODE));
    let look = |state: &RosoomEditorState| state.selected_look().expect("a look").1;
    assert_eq!(look(&state), plain);

    // Typing, a choice, typing: two steps of typing, and the text stays open.
    state.label.open(false);
    let mut joins = Vec::new();
    for (text, change) in [
        ("ab", Some(LookChange::Fill(Some([9; 3])))),
        ("abc", None),
        ("abcd", None),
    ] {
        state.label.typed(text.into());
        for op in state.take_text_edits() {
            joins.push(typed(&op).join);
            state.sent(op);
        }
        if let Some(change) = change {
            let op = state.format_object(NODE, change).expect("a change");
            state.sent(op);
        }
    }
    assert_eq!(joins, [TypeJoin::New, TypeJoin::New, TypeJoin::Run]);
    assert!(state.label.open);
    assert_eq!(look(&state).fill, Some([9; 3]));
    // The same again is no edit, and neither is what it cannot have.
    for change in [
        LookChange::Fill(Some([9; 3])),
        LookChange::Dashed(true),
        LookChange::Bold(true),
        LookChange::Color([5; 3]),
        LookChange::AutoColor,
        LookChange::LineWidth(0),
    ] {
        let op = state.format_object(NODE, change.clone());
        assert_eq!(op, None, "{change:?}");
    }
    assert!(state
        .format_object(text_box, LookChange::Fill(None))
        .is_none());
    assert!(state
        .format_object(text_box, LookChange::Color([5; 3]))
        .is_some());
    assert!(state.format_object(edge, LookChange::Fill(None)).is_none());

    // One for the connector shows there, and a refusal brings the old looks back.
    let dashed = state
        .format_object(edge, LookChange::Dashed(true))
        .expect("a change");
    state.sent(dashed.clone());
    state.edits_refused(vec![dashed], WebErrorCode::Unsupported);
    assert_eq!(look(&state), plain);
    state.select(Some(edge));
    assert!(!look(&state).dashed);

    // One Undo at a time: whether there is another step, its answer tells. A press that
    // comes before waits for it, and a key that is held down does not count.
    let (undo, redo) = (StepKey::Undo, StepKey::Redo);
    let asks = |state: &mut RosoomEditorState, key, on, repeats| {
        state.sent_edits().asks_step(key, on, repeats)
    };
    let next = |state: &mut RosoomEditorState, on| state.sent_edits().next_step(on);
    assert!(!asks(&mut state, undo, false, false), "nothing to undo");
    assert!(asks(&mut state, undo, true, false));
    state.sent(SceneOp::Undo);
    assert!(!asks(&mut state, undo, true, false));
    assert!(!asks(&mut state, undo, true, true));
    assert!(!asks(&mut state, redo, false, false));
    assert_eq!(next(&mut state, [true, true]), None);
    summary.rev = 8;
    state.on_summary(summary.clone());
    assert_eq!(next(&mut state, [true, true]), Some(undo));
    assert_eq!(next(&mut state, [true, true]), Some(redo));
    assert_eq!(next(&mut state, [true, true]), None);

    // With no other step, the ones in line are forgotten.
    state.sent(SceneOp::Undo);
    assert!(!asks(&mut state, undo, true, false));
    assert!(!asks(&mut state, redo, true, false));
    summary.rev = 9;
    state.on_summary(summary.clone());
    assert_eq!(next(&mut state, [false, true]), None);
    assert_eq!(next(&mut state, [true, true]), None);

    // The very first edit is on its way: its Undo waits for it. A later edit is not what an
    // Undo before it was for, and a refusal ends the line too.
    let paint = |state: &RosoomEditorState, tone| {
        state
            .format_object(NODE, LookChange::Fill(Some([tone; 3])))
            .expect("a change")
    };
    let op = paint(&state, 21);
    state.sent(op);
    assert!(!asks(&mut state, undo, false, false));
    assert_eq!(next(&mut state, [false, false]), None);
    summary.rev = 10;
    state.on_summary(summary.clone());
    assert_eq!(next(&mut state, [true, false]), Some(undo));
    state.sent(SceneOp::Undo);
    assert!(!asks(&mut state, undo, true, false));
    let op = paint(&state, 22);
    state.sent(op);
    summary.rev = 12;
    state.on_summary(summary.clone());
    assert_eq!(next(&mut state, [true, true]), None);
    state.sent(SceneOp::Undo);
    assert!(!asks(&mut state, undo, true, false));
    state.refused();
    assert_eq!(next(&mut state, [true, true]), None);

    // Locked, or only to be viewed: nothing.
    summary.rev = 13;
    summary.pages[0].edges[0].look.locked = true;
    state.on_summary(summary.clone());
    assert!(state
        .format_object(edge, LookChange::Dashed(true))
        .is_none());
    summary.pages[0].edges[0].look.locked = false;
    summary.editable = false;
    state.on_summary(summary);
    assert!(state
        .format_object(edge, LookChange::Dashed(true))
        .is_none());
}

/// Two shapes with labels, and a connector whose label has no side.
fn lettered(rev: u32) -> DiagramSummary {
    let label = Letters {
        font: Some(FontName::new("Georgia")),
        size: 120,
        sizes: false,
        bold: Some(false),
        italic: Some(true),
        underline: Some(false),
        side: Some(TextSide::Center),
    };
    let look = DiagramLook {
        outline: Some([2; 3]),
        width: 100,
        letters: Some(label),
        ..DiagramLook::default()
    };
    let mut summary = sample_diagram(rev, false);
    let page = &mut summary.pages[0];
    page.nodes[0].look = look;
    page.nodes[1].look = look.with(&LookChange::Bold(true));
    page.edges = vec![DiagramEdgeSummary {
        id: 7,
        from: None,
        to: None,
        points: vec![pt(0.0, 0.0), pt(100.0, 0.0)],
        label: "flow".into(),
        rtl: None,
        orthogonal: true,
        look: DiagramLook {
            letters: Some(Letters {
                side: None,
                ..label
            }),
            ..look
        },
    }];
    summary
}

#[test]
fn several_objects_of_a_diagram_get_one_look_together() {
    const OTHER: SceneTarget = SceneTarget::Node { page: 0, node: 102 };
    const EDGE: SceneTarget = SceneTarget::Edge { page: 0, edge: 7 };
    let mut state = RosoomEditorState::default();
    state.on_summary(lettered(1));
    state.select(Some(NODE));
    state.toggle(OTHER);
    state.toggle(EDGE);
    assert_eq!(state.all_selected(), [NODE, OTHER, EDGE]);
    assert_eq!(state.selected, Some(EDGE));
    assert_eq!(state.label.text, "flow");
    // With several there is no text to type in, and nothing to move.
    assert!(state.text_target().is_none() && !state.can_move_selected());

    // Bold for all, as one of them is not. Then it goes off again.
    let bold = state.style_letters("b").expect("a change");
    let wanted = SceneOp::FormatAll {
        targets: vec![NODE, EDGE],
        change: LookChange::Bold(true),
    };
    assert_eq!(bold, wanted, "one is bold already");
    assert!(acts_on_selected(&bold));
    state.sent(bold);
    let bolds = |state: &RosoomEditorState| {
        let looks = state.looks().into_iter();
        looks
            .map(|(_, look)| look.letters.and_then(|all| all.bold))
            .collect::<Vec<_>>()
    };
    assert_eq!(bolds(&state), [Some(true); 3]);
    let off = state.style_letters("b").expect("a change");
    assert!(matches!(&off, SceneOp::FormatAll { targets, change }
        if targets.len() == 3 && *change == LookChange::Bold(false)));
    state.edits_refused(vec![off], WebErrorCode::Unsupported);
    assert_eq!(bolds(&state), [Some(false), Some(true), Some(false)]);

    // A side is only for those that can have one.
    let all = state.all_selected();
    let side = state.format_objects(&all, LookChange::Side(TextSide::Right));
    assert!(matches!(side, Some(SceneOp::FormatAll { targets, .. }) if targets == [NODE, OTHER]));
    let one = state.format_objects(&all, LookChange::Fill(Some([1; 3])));
    assert!(matches!(one, Some(SceneOp::FormatAll { targets, .. }) if targets.len() == 2));

    // Out again, one by one. The one before it is then the one whose text is there.
    state.toggle(EDGE);
    assert_eq!(state.selected, Some(OTHER));
    assert_eq!(state.label.text, "Gateway");
    state.toggle(NODE);
    assert_eq!(state.all_selected(), [OTHER]);
    assert_eq!(state.text_target(), Some(OTHER));
    state.toggle(OTHER);
    assert!(state.all_selected().is_empty());

    // An object that goes leaves the others selected. A plain choice is of one object.
    for target in [NODE, EDGE, OTHER] {
        state.toggle(target);
    }
    let mut next = lettered(2);
    next.pages[0].nodes.truncate(1);
    state.on_summary(next);
    assert_eq!(state.all_selected(), [NODE, EDGE]);
    assert_eq!(state.label.text, "flow");
    state.select(Some(EDGE));
    assert_eq!(state.all_selected(), [EDGE]);
}

#[test]
fn a_press_that_adds_an_object_is_still_a_drag_when_it_moves() {
    const OTHER: SceneTarget = SceneTarget::Node { page: 0, node: 102 };
    let start = pt(340.0, 140.0);
    let mut state = RosoomEditorState::default();
    state.on_summary(sample_diagram(1, false));
    state.select(Some(NODE));
    state.begin_toggle(OTHER, start, Some(1));
    assert_eq!(
        state.selected,
        Some(NODE),
        "nothing changes before the release"
    );
    assert_eq!(state.finish_drag(), Ok(None));
    assert_eq!(state.all_selected(), [NODE, OTHER]);
    // Taken away by the browser, the press does nothing.
    state.begin_toggle(NODE, pt(110.0, 110.0), Some(1));
    state.cancel_drag();
    assert_eq!(state.finish_drag(), Ok(None));
    assert_eq!(state.all_selected(), [NODE, OTHER]);

    let moves = DragInput {
        threshold: 3.0,
        ..GRID
    };
    state.begin_toggle(OTHER, start, Some(1));
    state.update_drag(pt(341.0, 140.0), moves).unwrap();
    assert!(state.has_several());
    state.update_drag(pt(400.0, 140.0), moves).unwrap();
    assert_eq!(state.all_selected(), [OTHER]);
    let op = state.finish_drag();
    assert!(
        matches!(op, Ok(Some(SceneOp::Move { target, .. })) if target == OTHER),
        "{op:?}"
    );
}

#[test]
fn leaving_a_diagram_item_saves_its_label() {
    let mut state = RosoomEditorState::default();
    state.on_summary(sample_diagram(1, false));
    state.select(Some(NODE));
    assert!(state.take_text_edits().is_empty());
    state.label.text = "خطوة".into();
    // A press on the canvas sends the typed label first, then takes hold of the node.
    let label = state.take_text_edits();
    assert_eq!(label.len(), 1);
    assert_eq!(typed(&label[0]).place, TextPlace::On(NODE));
    assert_eq!(typed(&label[0]).apply("مُدْخَل A").unwrap(), "خطوة");
    for op in label {
        state.sent(op);
    }
    state.begin_drag(NODE, pt(110.0, 110.0), Some(1)).unwrap();
    assert_eq!(state.label.text, "خطوة");
    // The label edit moves the revision. The drag that followed it still counts.
    state.update_drag(pt(160.0, 110.0), GRID).unwrap();
    let mut next = sample_diagram(2, false);
    next.pages[0].nodes[0].label = "خطوة".into();
    state.on_summary(next);
    assert!(matches!(
        state.finish_drag(),
        Ok(Some(SceneOp::Move { .. }))
    ));

    // Undo shows the old label again.
    state.on_summary(sample_diagram(3, false));
    assert_eq!(state.label.text, "مُدْخَل A");
}

fn deck(rev: u32) -> DeckSummary {
    let slide = |id, index| SlideSummary {
        id,
        index,
        hidden: false,
        rtl: false,
        title: String::new(),
        has_notes: false,
        shape_count: 2,
    };
    DeckSummary {
        rev,
        format: LocalFormat::Pptx,
        editing: true,
        dirty: false,
        flattened: false,
        truncated: false,
        simplified_conversion: false,
        can_undo: false,
        can_redo: false,
        width_bits: 960.0_f32.to_bits(),
        height_bits: 540.0_f32.to_bits(),
        slides: vec![slide(11, 0), slide(22, 1)],
    }
}

fn detail(id: u64, texts: [&str; 2], notes: &str) -> SlideDetail {
    let shape = |i: usize| SlideShapeSummary {
        id: id * 100 + i as u64,
        bounds: SceneRect::new(40.0, 40.0, 400.0, 100.0).unwrap(),
        angle: SceneAngle::new(0.0).unwrap(),
        text: texts[i].to_owned(),
        rtl: false,
        editable: true,
        line: None,
        look: None,
        name: None,
    };
    SlideDetail {
        id,
        index: 0,
        hidden: false,
        rtl: false,
        title: String::new(),
        notes: notes.to_owned(),
        shapes: vec![shape(0), shape(1)],
    }
}

/// A choice shows in the buttons and lists before the deck has it, a second one starts from
/// there, and a refusal brings the old look back. Typing after it is its own undo step.
#[test]
fn a_new_look_shows_at_once_and_ends_the_undo_step_of_the_typing() {
    let plain = Look {
        font: Some(String::new()),
        arabic_font: Some(String::new()),
        size: 200,
        sizes: true,
        bold: Some(false),
        italic: None,
        underline: Some(false),
        color: Some([0; 3]),
        side: Some(TextSide::Left),
        fill: None,
        fill_kind: None,
        outline: None,
        outline_width: 0,
        connector: false,
    };
    let mut state = Shara2e7EditorState::default();
    state.on_summary(deck(1));
    let mut slide = detail(11, ["a", "b"], "n");
    slide.shapes[0].look = Some(plain.clone());
    state.on_slide_detail(slide, 1);
    let target = |shape| SceneTarget::Shape { slide: 11, shape };
    assert_eq!(state.selected_look(), None);
    state.select_shape(Some(1101));
    assert_eq!(state.selected_look(), None, "a picture has no look");
    assert!(state.style_letters("b").is_none());
    state.select_shape(Some(1100));
    assert_eq!(state.selected_look(), Some(&plain));

    // Typed twice: one undo step. Then a choice, and the next letter starts another.
    state.shape_text.open(false);
    let mut joins = Vec::new();
    for (text, change) in [
        ("ab", None),
        ("abc", Some(LookChange::Size(300))),
        ("abcd", None),
        ("abcde", None),
    ] {
        state.shape_text.typed(text.into());
        for op in state.take_text_edits() {
            joins.push(typed(&op).join);
            state.sent(op);
        }
        if let Some(change) = change {
            let op = state.format_shape(target(1100), change).expect("a change");
            state.sent(op);
        }
    }
    assert_eq!(
        joins,
        [TypeJoin::New, TypeJoin::Run, TypeJoin::New, TypeJoin::Run]
    );

    let bold = state.style_letters("b").expect("a change");
    state.sent(bold.clone());
    let look = state.selected_look().expect("a look");
    assert_eq!((look.size, look.sizes, look.bold), (300, false, Some(true)));
    // The same again changes nothing, and is no edit.
    assert_eq!(
        state.format_shape(target(1100), LookChange::Bold(true)),
        None
    );
    assert_eq!(state.format_shape(target(1100), LookChange::Size(1)), None);
    // A value that was begun for another shape goes there.
    let other = state.format_shape(target(1101), LookChange::Bold(true));
    assert!(matches!(other, Some(SceneOp::Format { target: t, .. }) if t == target(1101)));

    let again = state.edits_refused(vec![bold], WebErrorCode::Unsupported);
    assert!(again.is_empty());
    assert_eq!(state.selected_look(), Some(&plain));

    // The smallest text cannot get smaller, but the rest of a text in several sizes can.
    let step = state.format_shape(target(1100), LookChange::SizeStep(true));
    state.sent(step.expect("a change"));
    let look = state.selected_look().expect("a look");
    assert_eq!((look.size, look.sizes), (220, true));
    for (size, sizes, changes) in [(40, true, true), (40, false, false), (60, false, true)] {
        let look = Look {
            size,
            sizes,
            ..plain.clone()
        };
        assert_eq!(look.changes_with(&LookChange::SizeStep(false)), changes);
    }
}

#[test]
fn leaving_a_slide_or_a_shape_saves_its_text_and_notes() {
    let mut state = Shara2e7EditorState::default();
    state.on_summary(deck(1));
    state.on_slide_detail(detail(11, ["a", "b"], "n"), 1);
    assert_eq!(state.selected_shape, None);
    state.select_shape(Some(1100));
    assert_eq!(state.selected_shape, Some(1100));
    state.shape_text.text = "typed".into();
    state.notes.text = "said".into();
    let ops = state.take_text_edits();
    assert_eq!(ops.len(), 2);
    let shape = SceneTarget::Shape {
        slide: 11,
        shape: 1100,
    };
    assert_eq!(typed(&ops[0]).place, TextPlace::On(shape));
    assert_eq!(typed(&ops[0]).apply("a").unwrap(), "typed");
    assert_eq!(typed(&ops[1]).place, TextPlace::Notes(11));
    assert_eq!(typed(&ops[1]).apply("n").unwrap(), "said");
    assert!(state.take_text_edits().is_empty(), "sent once");
    state.select_shape(Some(1101));
    assert_eq!(state.shape_text.text, "b");
    assert_eq!(state.notes.text, "said");

    // Both edits arrive. Then Undo takes the notes back and the box shows it.
    state.on_summary(deck(3));
    state.on_slide_detail(detail(11, ["typed", "b"], "said"), 3);
    assert_eq!(state.notes.text, "said");
    state.on_summary(deck(4));
    state.on_slide_detail(detail(11, ["typed", "b"], "n"), 4);
    assert_eq!(state.notes.text, "n");

    // Refused text stays in the box and is offered again.
    state.notes.text = "long".into();
    assert_eq!(state.take_text_edits().len(), 1);
    state.text_edits_refused();
    assert_eq!(state.notes.text, "long");
    assert_eq!(state.take_text_edits().len(), 1);
}

#[test]
fn a_late_too_large_answer_for_another_slide_changes_nothing() {
    let mut state = Shara2e7EditorState::default();
    state.on_summary(deck(1));
    assert!(state.select_slide(22));
    state.on_slide_detail(detail(22, ["a", "b"], ""), 1);
    assert!(!state.on_slide_detail_failed(11, WebErrorCode::Limit));
    assert!(state.can_edit_slide_text());
    assert!(state.on_slide_detail_failed(22, WebErrorCode::Limit));
    assert!(!state.can_edit_slide_text());
    // The other slide is still editable.
    state.select_slide(11);
    state.on_slide_detail(detail(11, ["a", "b"], ""), 1);
    assert!(state.can_edit_slide_text());
}

#[test]
fn a_document_whose_tools_cannot_load_is_read_only_until_they_do() {
    let mut diagram = RosoomEditorState::default();
    diagram.on_summary(sample_diagram(1, false));
    diagram.inspect_failed = Some(WebErrorCode::Limit);
    assert!(!diagram.can_edit());
    diagram.on_summary(sample_diagram(2, false));
    assert!(diagram.can_edit());

    let mut slides = Shara2e7EditorState::default();
    slides.on_summary(deck(1));
    slides.inspect_failed = Some(WebErrorCode::Limit);
    assert!(!slides.is_editing_mode());
    slides.on_summary(deck(2));
    assert!(slides.is_editing_mode());

    // Shapes the list leaves out are announced.
    slides.on_slide_detail(detail(11, ["a", "b"], ""), 2);
    assert!(!slides.has_unlisted_shapes());
    let mut more = deck(3);
    more.slides[0].shape_count = 3;
    slides.on_summary(more);
    assert!(slides.has_unlisted_shapes());
}

#[test]
fn editing_starts_without_selecting_a_shape() {
    let mut state = Shara2e7EditorState::default();
    state.on_summary(deck(1));
    let mut viewing = detail(11, ["a", "b"], "n");
    viewing.shapes.clear();
    state.on_slide_detail(viewing, 1);
    assert_eq!(state.selected_shape, None);
    state.on_slide_detail(detail(11, ["a", "b"], "n"), 1);
    assert_eq!(state.selected_shape, None);
    state.select_shape(Some(1100));
    assert_eq!(state.selected_shape, Some(1100));
    assert_eq!(state.shape_text.text, "a");
    // Cleared by hand, it stays cleared.
    state.select_shape(None);
    state.on_slide_detail(detail(11, ["a", "b"], "n"), 1);
    assert_eq!(state.selected_shape, None);
}

#[test]
fn a_diagram_edit_or_typed_label_is_unsaved_until_saved_as_a_diagram() {
    let mut state = RosoomEditorState::default();
    state.on_summary(sample_diagram(0, false));
    assert!(!state.has_unsaved_work());
    state.on_summary(sample_diagram(1, false));
    assert!(state.has_unsaved_work(), "an edit");
    state.saved_rev = 1;
    assert!(!state.has_unsaved_work(), "saved as a diagram");
    state.select(Some(NODE));
    state.label.text = "typed".into();
    assert!(state.has_unsaved_work(), "typed, not yet sent");
}

#[test]
fn undo_that_removes_the_node_being_typed_in_says_the_text_was_discarded() {
    let mut state = RosoomEditorState::default();
    state.on_summary(sample_diagram(1, false));
    state.select(Some(NODE));
    // Typed after the Undo was sent, before its answer came back.
    state.label.text = "lost".into();
    let mut gone = sample_diagram(2, false);
    gone.pages[0].nodes.remove(0);
    state.on_summary(gone);
    assert_eq!(state.selected, None);
    assert!(state.text_discarded);

    // Nothing typed: nothing to say.
    let mut quiet = RosoomEditorState::default();
    quiet.on_summary(sample_diagram(1, false));
    quiet.select(Some(NODE));
    let mut gone = sample_diagram(2, false);
    gone.pages[0].nodes.remove(0);
    quiet.on_summary(gone);
    assert!(!quiet.text_discarded);
}

#[test]
fn a_deck_edit_or_typed_text_is_unsaved_until_saved_as_a_presentation() {
    let mut state = Shara2e7EditorState::default();
    state.on_summary(deck(0));
    state.on_slide_detail(detail(11, ["a", "b"], "n"), 0);
    assert!(!state.has_unsaved_work());
    let mut edited = deck(1);
    edited.dirty = true;
    state.on_summary(edited.clone());
    assert!(state.has_unsaved_work(), "an edit");
    state.saved_rev = 1;
    assert!(!state.has_unsaved_work(), "saved as a presentation");
    state.notes.text = "said".into();
    assert!(state.has_unsaved_work(), "notes typed, not yet sent");
}

#[test]
fn undo_that_removes_the_shape_being_typed_in_says_the_text_was_discarded() {
    let mut state = Shara2e7EditorState::default();
    state.on_summary(deck(1));
    state.on_slide_detail(detail(11, ["a", "b"], "n"), 1);
    state.select_shape(Some(1101));
    state.shape_text.text = "lost".into();
    let mut gone = detail(11, ["a", "b"], "n");
    gone.shapes.pop();
    state.on_summary(deck(2));
    state.on_slide_detail(gone, 2);
    assert_ne!(state.selected_shape, Some(1101));
    assert!(state.text_discarded);

    // A whole slide removed with notes typed for it.
    let mut state = Shara2e7EditorState::default();
    state.on_summary(deck(1));
    state.on_slide_detail(detail(11, ["a", "b"], "n"), 1);
    state.notes.text = "lost".into();
    let mut gone = deck(2);
    gone.slides.remove(0);
    state.on_summary(gone);
    assert!(state.text_discarded);
}

#[test]
fn ctrl_resizes_from_the_centre_which_stays_put() {
    let ctrl = DragInput { ctrl: true, ..GRID };
    // The box is centred on (200, 150). Each handle grows both opposite sides alike.
    for (handle, want) in [
        (ResizeHandle::E, [80.0, 100.0, 240.0, 100.0]),
        (ResizeHandle::W, [120.0, 100.0, 160.0, 100.0]),
        (ResizeHandle::S, [100.0, 90.0, 200.0, 120.0]),
        (ResizeHandle::Se, [80.0, 90.0, 240.0, 120.0]),
    ] {
        let got = resized(handle, 0.0, (20.0, 10.0), ctrl);
        close(got, want);
        assert!((got[0] + got[2] / 2.0 - 200.0).abs() < 0.01, "{handle:?}");
        assert!((got[1] + got[3] / 2.0 - 150.0).abs() < 0.01, "{handle:?}");
    }
    // With Shift too, the proportions stay and so does the centre.
    let both = DragInput {
        ctrl: true,
        shift: true,
        ..GRID
    };
    let got = resized(ResizeHandle::Se, 0.0, (20.0, 10.0), both);
    assert!((got[2] / got[3] - 2.0).abs() < 0.01, "{got:?}");
    assert!((got[0] + got[2] / 2.0 - 200.0).abs() < 0.01);
}

#[test]
fn zooming_keeps_the_point_under_the_pointer_and_fit_shows_the_whole_page() {
    let mut t = SceneTransform::default();
    let at = pt(300.0, 200.0);
    let before = t.screen_to_page(at).unwrap();
    t.zoom_at(2.0, at).unwrap();
    assert!((t.zoom - 2.0).abs() < 1e-6);
    let after = t.screen_to_page(at).unwrap();
    assert!((before.x() - after.x()).abs() < 0.01 && (before.y() - after.y()).abs() < 0.01);
    // Zoom stays within its bounds.
    t.zoom_at(1000.0, at).unwrap();
    assert!((t.zoom - MAX_SCENE_ZOOM).abs() < 1e-6);
    t.zoom_at(1e-6, at).unwrap();
    assert!((t.zoom - MIN_SCENE_ZOOM).abs() < 1e-6);

    // An 800 x 600 page in a 400 x 400 view: fitted by width and centred.
    t.fit(800.0, 600.0, 400.0, 400.0);
    let corner = t.page_to_screen(pt(0.0, 0.0)).unwrap();
    let far = t.page_to_screen(pt(800.0, 600.0)).unwrap();
    assert!(corner.x() >= 15.9 && far.x() <= 384.1, "{corner:?} {far:?}");
    assert!(((corner.y() + far.y()) / 2.0 - 200.0).abs() < 0.01);
}

#[test]
fn a_second_drag_made_before_the_first_is_confirmed_builds_on_it() {
    let mut state = RosoomEditorState::default();
    state.on_summary(sample_diagram(1, false));
    state.begin_drag(NODE, pt(110.0, 110.0), Some(1)).unwrap();
    state.update_drag(pt(160.0, 110.0), GRID).unwrap();
    let first = state.finish_drag().unwrap().expect("a move");
    state.sent(first);
    assert!(state.has_unsaved_work(), "sent and not yet confirmed");
    // The node is shown where it was dropped before the document answers.
    let x = |st: &RosoomEditorState| st.active_page_summary().unwrap().nodes[0].bounds.x();
    assert!((x(&state) - 150.0).abs() < 0.01, "{}", x(&state));

    // The second drag starts from there and is not dropped.
    state.begin_drag(NODE, pt(170.0, 110.0), Some(1)).unwrap();
    state.update_drag(pt(170.0, 160.0), GRID).unwrap();
    let second = state.finish_drag().unwrap().expect("a second move");
    state.sent(second);

    // The first arrives: the second is still shown on top of it.
    let mut one = sample_diagram(2, false);
    one.pages[0].nodes[0].bounds = SceneRect::new(150.0, 100.0, 120.0, 60.0).unwrap();
    state.on_summary(one);
    let node = state.active_page_summary().unwrap().nodes[0].bounds;
    assert!(
        (node.x() - 150.0).abs() < 0.01 && (node.y() - 150.0).abs() < 0.01,
        "{node:?}"
    );

    // A refusal drops what was on its way and immediately restores confirmed geometry.
    state.refused();
    let node = state.active_page_summary().unwrap().nodes[0].bounds;
    assert!(
        (node.x() - 150.0).abs() < 0.01 && (node.y() - 100.0).abs() < 0.01,
        "{node:?}"
    );
    state.on_summary(sample_diagram(2, false));
    let node = state.active_page_summary().unwrap().nodes[0].bounds;
    assert!((node.x() - 100.0).abs() < 0.01, "{node:?}");
}

#[test]
fn another_page_is_shown_from_its_corner_with_nothing_selected() {
    let mut state = RosoomEditorState::default();
    let mut two = sample_diagram(1, false);
    let mut second = sample_page();
    second.index = 1;
    second.name = "Page 2".into();
    two.pages.push(second);
    state.on_summary(two);
    state.select(Some(NODE));
    state.transform.zoom_at(2.0, pt(100.0, 100.0)).unwrap();
    state.show_page(1);
    assert_eq!(state.active_page, 1);
    assert_eq!(state.selected, None);
    assert_eq!((state.transform.pan_x, state.transform.pan_y), (0.0, 0.0));
    assert!((state.transform.zoom - 2.0).abs() < 1e-6, "the zoom stays");
    assert_eq!(state.active_page_summary().unwrap().index, 1);
}

#[test]
fn refused_scene_edits_restore_confirmed_geometry_without_a_new_summary() {
    // Rosoom: optimistic Move + Resize + Rotate, then refused() without calling on_summary.
    let mut rosoom = RosoomEditorState::default();
    let orig = sample_diagram(1, false);
    let orig_node = orig.pages[0].nodes[0].clone();
    rosoom.on_summary(orig);
    rosoom.sent(SceneOp::Move {
        target: NODE,
        delta: SceneDelta::new(50.0, 25.0).unwrap(),
    });
    rosoom.sent(SceneOp::Resize {
        target: NODE,
        bounds: SceneRect::new(150.0, 125.0, 260.0, 140.0).unwrap(),
    });
    rosoom.sent(SceneOp::Rotate {
        target: NODE,
        angle: SceneAngle::new(45.0).unwrap(),
    });
    let optimistic = &rosoom.active_page_summary().unwrap().nodes[0];
    assert!((optimistic.bounds.w() - 260.0).abs() < 0.01);
    assert!((optimistic.angle.degrees() - 45.0).abs() < 0.01);

    rosoom.refused();
    let restored = &rosoom.active_page_summary().unwrap().nodes[0];
    assert_eq!(restored.bounds, orig_node.bounds);
    assert_eq!(restored.angle, orig_node.angle);

    // Worker restart also restores confirmed geometry when optimistic ops become drafts.
    rosoom.sent(SceneOp::Move {
        target: NODE,
        delta: SceneDelta::new(30.0, 10.0).unwrap(),
    });
    rosoom.on_worker_restarted(true);
    assert_eq!(
        rosoom.active_page_summary().unwrap().nodes[0].bounds,
        orig_node.bounds
    );

    // Shara2e7: optimistic Move + Resize + Rotate, then refused() without calling on_slide_detail.
    let mut slides = Shara2e7EditorState::default();
    slides.on_summary(deck(1));
    let orig_detail = detail(11, ["a", "b"], "n");
    let orig_shape = orig_detail.shapes[0].clone();
    slides.on_slide_detail(orig_detail, 1);
    let target = SceneTarget::Shape {
        slide: 11,
        shape: 1100,
    };
    slides.sent(SceneOp::Move {
        target,
        delta: SceneDelta::new(40.0, 20.0).unwrap(),
    });
    slides.sent(SceneOp::Resize {
        target,
        bounds: SceneRect::new(80.0, 60.0, 500.0, 180.0).unwrap(),
    });
    slides.sent(SceneOp::Rotate {
        target,
        angle: SceneAngle::new(30.0).unwrap(),
    });
    let optimistic = &slides.active_slide_detail().unwrap().shapes[0];
    assert!((optimistic.bounds.w() - 500.0).abs() < 0.01);
    assert!((optimistic.angle.degrees() - 30.0).abs() < 0.01);

    slides.refused();
    let restored = &slides.active_slide_detail().unwrap().shapes[0];
    assert_eq!(restored.bounds, orig_shape.bounds);
    assert_eq!(restored.angle, orig_shape.angle);

    // Worker restart also restores confirmed slide geometry.
    slides.sent(SceneOp::Move {
        target,
        delta: SceneDelta::new(25.0, 0.0).unwrap(),
    });
    slides.on_worker_restarted(1000, true);
    assert_eq!(
        slides.active_slide_detail().unwrap().shapes[0].bounds,
        orig_shape.bounds
    );
}

#[test]
fn back_to_back_slide_drags_do_not_double_apply_when_slide_detail_leads_deck_summary() {
    let mut state = Shara2e7EditorState::default();
    state.on_summary(deck(1));
    let mut d1 = detail(11, ["a", "b"], "n");
    d1.shapes[0].bounds = SceneRect::new(100.0, 40.0, 400.0, 100.0).unwrap();
    state.on_slide_detail(d1, 1);

    let target = SceneTarget::Shape {
        slide: 11,
        shape: 1100,
    };
    let shape_x = |st: &Shara2e7EditorState| st.active_slide_detail().unwrap().shapes[0].bounds.x();

    // Drag 1 (+40 -> target rev 2) and Drag 2 (+30 -> target rev 3), queued back-to-back.
    state.sent(SceneOp::Move {
        target,
        delta: SceneDelta::new(40.0, 0.0).unwrap(),
    });
    assert!((shape_x(&state) - 140.0).abs() < 0.01);
    state.sent(SceneOp::Move {
        target,
        delta: SceneDelta::new(30.0, 0.0).unwrap(),
    });
    assert!((shape_x(&state) - 170.0).abs() < 0.01);

    // DeckSummary(rev=2) arrives first: Move +40 is confirmed, Move +30 remains in sent.
    state.on_summary(deck(2));
    assert!((shape_x(&state) - 170.0).abs() < 0.01);

    // SlideDetail(rev=3, x=170) arrives BEFORE DeckSummary(rev=3): must NOT re-apply Move +30.
    let mut d3 = detail(11, ["a", "b"], "n");
    d3.shapes[0].bounds = SceneRect::new(170.0, 40.0, 400.0, 100.0).unwrap();
    state.on_slide_detail(d3.clone(), 3);
    assert!(
        (shape_x(&state) - 170.0).abs() < 0.01,
        "got {}, must not double-apply second drag to 200",
        shape_x(&state)
    );

    // DeckSummary(rev=3) arrives: x stays 170 and sent queue is empty.
    state.on_summary(deck(3));
    assert!((shape_x(&state) - 170.0).abs() < 0.01);
    assert!(!state.has_unsaved_work());

    // A stale SlideDetail with detail_rev < confirmed_rev is ignored.
    let mut stale = detail(11, ["stale", "b"], "old");
    stale.shapes[0].bounds = SceneRect::new(100.0, 40.0, 400.0, 100.0).unwrap();
    state.on_slide_detail(stale, 1);
    assert!((shape_x(&state) - 170.0).abs() < 0.01);
    assert_eq!(state.active_slide_detail().unwrap().notes, "n");

    // A newer unconfirmed edit (rev 4) IS applied on top of a rev-3 SlideDetail.
    state.sent(SceneOp::Move {
        target,
        delta: SceneDelta::new(20.0, 0.0).unwrap(),
    });
    state.on_slide_detail(d3, 3);
    assert!((shape_x(&state) - 190.0).abs() < 0.01);
}

#[test]
fn switching_diagram_page_keeps_current_page_and_unsaved_label_when_save_fails() {
    let mut state = RosoomEditorState::default();
    let mut two = sample_diagram(1, false);
    let mut second = sample_page();
    second.index = 1;
    second.name = "Page 2".into();
    two.pages.push(second);
    state.on_summary(two);
    state.select(Some(NODE));
    state.label.text = "unsaved label".into();

    // Simulate save_scene_text() failing (e.g. length limit or pending drafts).
    assert_eq!(state.take_text_edits().len(), 1);
    state.text_edits_refused();
    assert!(!state.show_page_if_saved(1, false));
    assert_eq!(state.active_page, 0);
    assert_eq!(state.selected, Some(NODE));
    assert_eq!(state.label.text, "unsaved label");
    assert!(state.label.is_unsaved());

    // Once saving succeeds (no pending label edit), switching page proceeds cleanly.
    assert!(state.show_page_if_saved(1, true));
    assert_eq!(state.active_page, 1);
    assert_eq!(state.selected, None);
    assert_eq!((state.transform.pan_x, state.transform.pan_y), (0.0, 0.0));
}

#[test]
fn switching_diagram_page_defers_until_async_label_confirmation_and_keeps_draft_on_refusal() {
    let mut state = RosoomEditorState::default();
    let make_two = |rev: u32, label: &str| {
        let mut two = sample_diagram(rev, false);
        two.pages[0].nodes[0].label = label.into();
        let mut second = sample_page();
        second.index = 1;
        second.name = "Page 2".into();
        two.pages.push(second);
        two
    };
    state.on_summary(make_two(1, "Start"));
    state.select(Some(NODE));
    state.label.text = "over budget label".into();

    // Enqueue succeeds synchronously (e.g. under 4096 bytes) while worker check is async.
    let ops = state.take_text_edits();
    assert_eq!(ops.len(), 1);
    state.sent(ops.into_iter().next().unwrap());

    // Page switch (from tab click or ArrowRight/ArrowLeft) is deferred until confirmation.
    assert!(!state.show_page_if_saved(1, true));
    assert_eq!(state.active_page, 0);
    assert_eq!(state.selected, Some(NODE));

    // Delayed worker rejection cancels the deferred switch and preserves the unsaved draft.
    state.refused();
    assert_eq!(state.active_page, 0);
    assert_eq!(state.selected, Some(NODE));
    assert_eq!(state.label.text, "over budget label");
    assert!(state.label.is_unsaved());

    // A later summary at rev 1 must NOT trigger the cancelled page switch.
    state.on_summary(make_two(1, "Start"));
    assert_eq!(state.active_page, 0);
    assert_eq!(state.selected, Some(NODE));
    assert_eq!(state.label.text, "over budget label");

    // Re-submit a valid label and request page 1 again: once rev 2 confirms, page 1 opens.
    state.label.text = "short label".into();
    let ops = state.take_text_edits();
    assert_eq!(ops.len(), 1);
    state.sent(ops.into_iter().next().unwrap());
    assert!(!state.show_page_if_saved(1, true));
    assert_eq!(state.active_page, 0);

    state.on_summary(make_two(2, "short label"));
    assert_eq!(state.active_page, 1);
    assert_eq!(state.selected, None);
    assert_eq!((state.transform.pan_x, state.transform.pan_y), (0.0, 0.0));

    // If the worker restarts mid-label-save and the user discards the interrupted edit
    // (leaving rev unchanged), subsequent page switches must not stay blocked.
    state.show_page(0);
    state.select(Some(NODE));
    state.label.text = "interrupted label".into();
    let ops = state.take_text_edits();
    assert_eq!(ops.len(), 1);
    state.sent(ops.into_iter().next().unwrap());
    assert!(!state.show_page_if_saved(1, true));
    state.on_worker_restarted(true);
    assert!(state.show_page_if_saved(1, true));
    assert_eq!(state.active_page, 1);
}

#[test]
fn pinching_keeps_the_page_point_under_the_moving_midpoint() {
    let mut t = SceneTransform {
        zoom: 1.5,
        pan_x: 40.0,
        pan_y: 25.0,
        origin_x: 0.0,
        origin_y: 0.0,
    };
    let from = pt(100.0, 80.0);
    let to = pt(160.0, 120.0);
    let page_before = t.screen_to_page(from).unwrap();
    t.pinch(2.0, from, to).unwrap();
    assert!((t.zoom - 3.0).abs() < 1e-6);
    let page_after = t.screen_to_page(to).unwrap();
    assert!(
        (page_before.x() - page_after.x()).abs() < 1e-3
            && (page_before.y() - page_after.y()).abs() < 1e-3,
        "focal point drifted: before={page_before:?} after={page_after:?}"
    );
}

#[test]
fn a_shape_too_narrow_for_a_letter_gets_a_field_that_shows_the_text() {
    use maktab_web::scene::field_box;
    let field = |(x, y, w, h), deg, size| {
        let rect = SceneRect::new(x, y, w, h).unwrap();
        let (left, top, width) = field_box(rect, deg, 10.0, 20.0, size);
        [left, top, width].map(f32::round)
    };
    let page = (960.0, 540.0);
    // Room for a letter between the margins: the field is the shape.
    let wide = (100.0, 5.0, 60.0, 100.0);
    assert_eq!(field(wide, 0.0, page), [100.0, 5.0, 60.0]);
    assert_eq!(field(wide, 90.0, page), [100.0, 5.0, 60.0]);
    // A thin bar in the middle: the field is centred on it.
    let bar = |x| (x, 200.0, 10.0, 100.0);
    assert_eq!(field(bar(500.0), 0.0, page), [435.0, 200.0, 140.0]);
    assert_eq!(field(bar(500.0), 90.0, page), [435.0, 200.0, 140.0]);
    // At either edge of the page it stays on the page.
    assert_eq!(field(bar(0.0), 0.0, page), [0.0, 200.0, 140.0]);
    assert_eq!(field(bar(950.0), 0.0, page), [820.0, 200.0, 140.0]);
    // Letters larger than the page start at its edge.
    assert_eq!(field(bar(5.0), 0.0, (100.0, 540.0))[0], 0.0);

    // Turned on its side, the line runs up and down: 70 to either side of the middle. It
    // stays on the page at the top and the bottom, and may be close to the left edge.
    let low = |x, y| (x, y, 10.0, 40.0);
    for deg in [90.0, -90.0, 270.0] {
        assert_eq!(field(low(400.0, 5.0), deg, page), [335.0, 50.0, 140.0]);
        assert_eq!(field(low(400.0, 495.0), deg, page), [335.0, 450.0, 140.0]);
        assert_eq!(field(low(5.0, 200.0), deg, page), [-60.0, 200.0, 140.0]);
    }
}

/// Send what is typed in `state`, as the shell does.
macro_rules! send_typed {
    ($state:expr) => {{
        let ops = $state.take_text_edits();
        for op in &ops {
            $state.sent(op.clone());
        }
        ops
    }};
}

const OTHER_NODE: SceneTarget = SceneTarget::Node { page: 0, node: 102 };

/// A saved diagram with `text` typed in the first node.
fn typing_in_a_node(text: &str) -> RosoomEditorState {
    let mut state = RosoomEditorState::default();
    state.on_summary(sample_diagram(1, false));
    state.saved_rev = 1;
    state.select(Some(NODE));
    state.label.open(false);
    state.label.typed(text.into());
    state
}

/// A saved deck with `text` typed in the first shape of the first slide.
fn typing_in_a_shape(text: &str) -> Shara2e7EditorState {
    let mut state = Shara2e7EditorState::default();
    state.on_summary(deck(1));
    state.saved_rev = 1;
    state.on_slide_detail(detail(11, ["a", "b"], "n"), 1);
    state.select_shape(Some(1100));
    state.shape_text.open(false);
    state.shape_text.typed(text.into());
    state
}

#[test]
fn a_label_refused_after_it_was_left_comes_back_until_it_is_changed_or_dropped() {
    let mut state = typing_in_a_node("too much");
    let old = sample_page().nodes[0].label.clone();
    let mut ops = send_typed!(state);
    // Another node is selected, and typed in, before the document has answered.
    state.select(Some(OTHER_NODE));
    state.label.open(false);
    state.label.typed("Gateway 2".into());
    ops.extend(send_typed!(state));
    assert_eq!(ops.len(), 2);

    let again = state.edits_refused(ops, WebErrorCode::Limit);
    assert_eq!(again.len(), 1, "the other text is sent again");
    assert_eq!(typed(&again[0]).place, TextPlace::On(OTHER_NODE));
    for op in again {
        state.sent(op);
    }
    assert_eq!(state.unsaved(), "typed");
    // The caret is in the other text: it stays there, and so does what is typed next.
    assert!(state.has_text_to_bring_back() && !state.can_bring_back());
    assert!(!state.bring_back());
    state.label.typed("Gateway 25".into());
    assert_eq!(state.selected, Some(OTHER_NODE));
    assert!(!state.bring_back());
    state.label.typed("Gateway 2".into());
    // It leaves, and the refused text comes back. Not while something is dragged.
    state.label.close();
    state
        .begin_drag(OTHER_NODE, pt(0.0, 0.0), None)
        .expect("a node can be dragged");
    assert!(!state.can_bring_back());
    state.gesture = None;
    assert!(state.can_bring_back() && state.bring_back());
    assert!(!state.can_bring_back(), "once");
    assert_eq!(state.selected, Some(NODE));
    assert_eq!(state.label.text, "too much");
    assert!(state.label.open, "it is in sight");
    assert!(state.has_rejected_text());
    assert!(!state.text_is_due(), "the same text is not sent again");
    state.label.close();
    assert!(state.label.open, "also when the caret is somewhere else");
    // The other text arrives. The refused one stays.
    let mut next = sample_diagram(2, false);
    next.pages[0].nodes[1].label = "Gateway 2".into();
    state.on_summary(next.clone());
    state.saved_rev = 2;
    assert_eq!(state.unsaved(), "typed");
    assert_eq!(state.label.text, "too much");

    // Undo drops it.
    let mut dropped = state.clone();
    assert!(dropped.take_back_text());
    assert_eq!(dropped.label.text, old);
    assert!(!dropped.has_unsaved_work() && !dropped.label.open);
    assert!(!dropped.take_back_text(), "once");
    dropped.select(Some(OTHER_NODE));
    assert_eq!(dropped.label.text, "Gateway 2");

    // A shorter text is taken.
    state.label.typed("fits".into());
    assert!(!state.has_rejected_text() && state.text_is_due());
    let ops = send_typed!(state);
    assert_eq!(typed(&ops[0]).apply(&old).unwrap(), "fits");
    next.rev = 3;
    next.pages[0].nodes[0].label = "fits".into();
    state.on_summary(next);
    state.saved_rev = 3;
    assert!(!state.has_unsaved_work());
}

#[test]
fn a_refused_text_that_was_changed_since_is_sent_as_it_is_now() {
    let mut state = typing_in_a_node("too much");
    let ops = send_typed!(state);
    state.label.typed("fits".into());
    assert!(state.edits_refused(ops, WebErrorCode::Limit).is_empty());
    assert!(!state.has_rejected_text());
    assert!(state.text_is_due());
    let ops = send_typed!(state);
    let old = sample_page().nodes[0].label.clone();
    assert_eq!(typed(&ops[0]).apply(&old).unwrap(), "fits");
    // Refused because the document has moved on, it is kept but not called too long.
    assert!(state.edits_refused(ops, WebErrorCode::Conflict).is_empty());
    assert!(!state.has_rejected_text() && !state.text_is_due());
    assert_eq!(
        (state.label.text.as_str(), state.unsaved()),
        ("fits", "typed")
    );
}

#[test]
fn a_text_refused_after_its_shape_or_slide_was_left_comes_back() {
    // Another shape of the same slide.
    let mut state = typing_in_a_shape("too much");
    let ops = send_typed!(state);
    state.select_shape(Some(1101));
    assert!(state.edits_refused(ops, WebErrorCode::Limit).is_empty());
    assert_eq!(state.unsaved(), "typed");
    assert!(state.bring_back());
    assert_eq!(state.selected_shape, Some(1100));
    assert_eq!(state.shape_text.text, "too much");
    assert!(state.shape_text.open && state.has_rejected_text());
    assert!(state.take_back_text());
    assert_eq!(state.shape_text.text, "a");
    assert!(!state.has_unsaved_work());

    // Another slide, which is on the screen by now. The first one has to be loaded again.
    let mut state = typing_in_a_shape("too much");
    let ops = send_typed!(state);
    assert!(state.select_slide(22));
    state.on_slide_detail(detail(22, ["c", "d"], ""), 1);
    assert!(state.edits_refused(ops, WebErrorCode::Limit).is_empty());
    assert!(state.bring_back());
    assert_eq!(state.active_slide, Some(11));
    assert_eq!(state.unsaved(), "typed", "while the slide is loaded too");
    state.on_slide_detail(detail(11, ["a", "b"], "n"), 1);
    assert_eq!(state.selected_shape, Some(1100));
    assert_eq!(state.shape_text.text, "too much");
    assert!(state.has_rejected_text());

    // Notes come back in the same way.
    let mut state = typing_in_a_shape("a");
    state.notes.typed("too much".into());
    let ops = send_typed!(state);
    assert!(state.select_slide(22));
    state.on_slide_detail(detail(22, ["c", "d"], "other"), 1);
    assert_eq!(state.notes.text, "other");
    assert!(state.edits_refused(ops, WebErrorCode::Limit).is_empty());
    assert!(state.bring_back());
    state.on_slide_detail(detail(11, ["a", "b"], "n"), 1);
    assert_eq!(state.notes.text, "too much");
    assert!(state.has_rejected_text());
}

#[test]
fn a_refused_text_does_not_take_the_caret_out_of_another_text_on_a_slide() {
    let mut state = typing_in_a_shape("too much");
    let ops = send_typed!(state);
    state.select_shape(Some(1101));
    state.shape_text.open(false);
    assert!(state.edits_refused(ops, WebErrorCode::Limit).is_empty());
    assert_eq!(state.unsaved(), "typed", "a save has to wait at once");
    assert!(state.has_text_to_bring_back() && !state.can_bring_back());
    assert!(!state.bring_back());
    // Nor does the news of the slide move it.
    state.on_slide_detail(detail(11, ["a", "b"], "n"), 1);
    assert_eq!(state.selected_shape, Some(1101));
    assert!(state.shape_text.open);

    // The same while the caret is in the notes, before anything is typed there.
    state.shape_text.close();
    state.in_notes = true;
    assert!(!state.can_bring_back() && !state.bring_back());
    state.on_slide_detail(detail(11, ["a", "b"], "n"), 1);
    assert_eq!(state.selected_shape, Some(1101));
    state.in_notes = false;
    assert!(state.can_bring_back() && state.bring_back());
    assert_eq!(state.selected_shape, Some(1100));
    assert_eq!(state.shape_text.text, "too much");
    assert!(state.shape_text.open && state.has_rejected_text());

    // A text of another slide waits, without asking again, until that slide is here.
    let mut state = typing_in_a_shape("too much");
    let ops = send_typed!(state);
    assert!(state.select_slide(22));
    state.on_slide_detail(detail(22, ["c", "d"], ""), 1);
    state.edits_refused(ops, WebErrorCode::Limit);
    assert!(state.can_bring_back() && state.bring_back());
    assert!(!state.can_bring_back(), "the slide is on its way");
    state.on_slide_detail(detail(11, ["a", "b"], "n"), 1);
    assert!(!state.has_text_to_bring_back() && state.has_rejected_text());
}

#[test]
fn a_selection_that_moved_by_itself_waits_until_the_user_chooses_something() {
    // A node: refused as it is, and only dropped behind an Undo.
    for undo in [false, true] {
        let mut state = typing_in_a_node("too much");
        let mut ops = send_typed!(state);
        if undo {
            state.sent(SceneOp::Undo);
            ops.insert(0, SceneOp::DeleteTarget { target: OTHER_NODE });
            ops.insert(1, SceneOp::Undo);
        }
        state.select(Some(OTHER_NODE));
        state.edits_refused(ops, WebErrorCode::Limit);
        assert!(!state.came_back(), "nothing has moved yet");
        assert!(state.bring_back());
        assert_eq!(state.selected, Some(NODE));
        assert_eq!(state.has_rejected_text(), !undo);
        assert!(state.came_back());
        // What the document says does not end it. A choice does, also of the same node.
        state.on_summary(sample_diagram(1, false));
        assert!(state.came_back());
        let mut pressed = state.clone();
        pressed.begin_drag(NODE, pt(0.0, 0.0), None).unwrap();
        assert!(!pressed.came_back());
        let mut listed = state.clone();
        listed.select(Some(NODE));
        assert!(!listed.came_back());
        state.chosen();
        assert!(!state.came_back());
        assert_eq!(state.label.text, "too much");
    }

    // A shape of the same slide.
    let mut state = typing_in_a_shape("too much");
    let ops = send_typed!(state);
    state.select_shape(Some(1101));
    state.edits_refused(ops, WebErrorCode::Limit);
    assert!(!state.came_back());
    assert!(state.bring_back() && state.came_back());
    let mut pressed = state.clone();
    pressed.select_shape(Some(1100));
    assert!(!pressed.came_back());
    state.select_slide(11);
    assert!(!state.came_back());

    // Another slide: from the jump on, and still when the slide has arrived.
    let mut state = typing_in_a_shape("too much");
    let ops = send_typed!(state);
    assert!(state.select_slide(22));
    state.on_slide_detail(detail(22, ["c", "d"], ""), 1);
    state.edits_refused(ops, WebErrorCode::Limit);
    assert!(state.bring_back() && state.came_back());
    state.on_slide_detail(detail(11, ["a", "b"], "n"), 1);
    assert_eq!(state.selected_shape, Some(1100));
    assert!(state.came_back());

    // Notes come back without a change of what is selected.
    let mut state = typing_in_a_shape("a");
    state.notes.typed("too much".into());
    let ops = send_typed!(state);
    state.shape_text.close();
    state.edits_refused(ops, WebErrorCode::Limit);
    assert!(state.notes.is_rejected() && !state.came_back());
}

#[test]
fn a_drag_counts_although_its_text_changes_meanwhile() {
    // Late letters of the same text, and a refusal of it, leave the shape where it is.
    for refused in [false, true] {
        let mut state = typing_in_a_node("one");
        let ops = send_typed!(state);
        state.begin_drag(NODE, pt(110.0, 110.0), Some(1)).unwrap();
        state.update_drag(pt(160.0, 110.0), GRID).unwrap();
        if refused {
            state.edits_refused(ops, WebErrorCode::Limit);
        } else {
            state.label.typed("one more".into());
            send_typed!(state);
        }
        assert!(matches!(
            state.finish_drag(),
            Ok(Some(SceneOp::Move { target: NODE, .. }))
        ));
        assert_eq!(state.has_rejected_text(), refused);

        let mut state = typing_in_a_shape("one");
        let ops = send_typed!(state);
        state
            .begin_resize(11, 1100, ResizeHandle::Se, pt(440.0, 140.0), Some(1))
            .unwrap();
        state.update_drag(pt(500.0, 180.0), GRID).unwrap();
        if refused {
            state.edits_refused(ops, WebErrorCode::Limit);
        } else {
            state.shape_text.typed("one more".into());
            send_typed!(state);
        }
        assert!(matches!(
            state.finish_drag(),
            Ok(Some(SceneOp::Resize { .. }))
        ));
    }

    // A shape that something else has moved meanwhile stays there.
    let mut state = typing_in_a_node("one");
    state.begin_drag(NODE, pt(110.0, 110.0), Some(1)).unwrap();
    state.update_drag(pt(160.0, 110.0), GRID).unwrap();
    let mut next = sample_diagram(2, false);
    next.pages[0].nodes[0].bounds = SceneRect::new(300.0, 100.0, 120.0, 60.0).unwrap();
    state.on_summary(next);
    assert_eq!(state.finish_drag(), Err(WebErrorCode::Conflict));
}

#[test]
fn choosing_the_page_that_is_shown_is_a_choice() {
    let mut state = typing_in_a_node("too much");
    let ops = send_typed!(state);
    state.select(Some(OTHER_NODE));
    state.edits_refused(ops, WebErrorCode::Limit);
    assert!(state.bring_back() && state.came_back());
    assert!(state.show_page_if_saved(0, true));
    assert!(!state.came_back());
}

#[test]
fn only_edits_of_what_is_there_wait_for_a_choice() {
    let [add, shift, remove] = other_edits();
    assert!(acts_on_selected(&shift) && acts_on_selected(&remove));
    assert!(acts_on_selected(&SceneOp::DeleteTarget { target: NODE }));
    for op in [add, SceneOp::Undo, SceneOp::Redo] {
        assert!(!acts_on_selected(&op));
    }
}

#[test]
fn a_waiting_text_is_named_by_its_first_line_and_its_slide() {
    let mut state = typing_in_a_shape("\n  first line \nsecond");
    let ops = send_typed!(state);
    state.select_shape(Some(1101));
    state.shape_text.open(false);
    assert!(state.waiting_texts().is_empty());
    state.edits_refused(ops, WebErrorCode::Limit);
    let texts = state.waiting_texts();
    assert_eq!(texts.len(), 1);
    assert_eq!(texts[0].name, "first line");
    assert_eq!(texts[0].slide, Some(1));
    assert!(texts[0].refused && !texts[0].stuck);

    // A long name is cut between letters.
    let mut state = typing_in_a_node(&"ص".repeat(50));
    let ops = send_typed!(state);
    state.select(Some(OTHER_NODE));
    state.edits_refused(ops, WebErrorCode::Limit);
    let texts = state.waiting_texts();
    assert_eq!(texts[0].name, "ص".repeat(40) + "…");
    assert_eq!(texts[0].slide, None);
}

#[test]
fn a_text_whose_slide_cannot_be_loaded_does_not_take_the_user_back_to_it() {
    let mut state = typing_in_a_shape("too much");
    let ops = send_typed!(state);
    assert!(state.select_slide(22));
    state.on_slide_detail(detail(22, ["c", "d"], ""), 1);
    state.edits_refused(ops, WebErrorCode::Limit);
    assert!(state.bring_back());
    state.in_notes = true;
    assert!(state.on_slide_detail_failed(11, WebErrorCode::Limit));
    assert!(!state.in_notes, "the notes are turned off");
    assert!(state.waiting_texts()[0].stuck);
    assert!(!state.can_bring_back());
    assert_eq!(state.unsaved(), "typed", "it is not forgotten");

    // Another slide can be chosen, and stays.
    assert!(state.select_slide(22));
    state.on_slide_detail(detail(22, ["c", "d"], ""), 1);
    assert!(!state.can_bring_back() && !state.bring_back());
    assert_eq!(state.active_slide, Some(22));

    // It is given up only when the user says so.
    let mut dropped = state.clone();
    let named = dropped.stuck_texts();
    assert_eq!(named.len(), 1);
    dropped.drop_stuck_texts(&[]);
    assert_eq!(dropped.stuck_texts(), named, "nobody was asked about it");
    dropped.drop_stuck_texts(&named);
    // Its slide could be loaded in the meantime.
    let mut loaded = state.clone();
    assert!(loaded.select_slide(11));
    loaded.in_notes = true;
    loaded.on_slide_detail(detail(11, ["a", "b"], "n"), 1);
    loaded.drop_stuck_texts(&named);
    assert!(loaded.has_text_to_bring_back());
    assert!(!dropped.has_text_to_bring_back() && !dropped.has_unsaved_work());

    // Once the slide can be loaded, the text is there again.
    assert!(state.select_slide(11));
    state.on_slide_detail(detail(11, ["a", "b"], "n"), 1);
    assert_eq!(state.shape_text.text, "too much");
    assert!(state.has_rejected_text() && !state.has_text_to_bring_back());

    // A text that can come back is not given up.
    let mut state = typing_in_a_shape("too much");
    let ops = send_typed!(state);
    state.select_shape(None);
    state.edits_refused(ops, WebErrorCode::Limit);
    assert!(state.stuck_texts().is_empty());
    state.drop_stuck_texts(&named);
    assert!(state.can_bring_back());
}

#[test]
fn a_text_dropped_with_a_refused_one_waits_for_the_slide_as_it_is_now() {
    let mut state = typing_in_a_shape("one");
    send_typed!(state);
    // The deck has "one", but the slide with it is still on its way.
    state.on_summary(deck(2));
    let mut ops = vec![SceneOp::DeleteSlide { slide: 22 }, SceneOp::Undo];
    for op in &ops {
        state.sent(op.clone());
    }
    state.shape_text.typed("one two".into());
    ops.extend(send_typed!(state));
    assert!(state.edits_refused(ops, WebErrorCode::Conflict).is_empty());
    assert_eq!(state.shape_text.text, "one two");
    assert!(!state.text_is_due(), "not against the old slide");
    state.on_slide_detail(detail(11, ["one", "b"], "n"), 2);
    assert!(state.text_is_due());
    let ops = send_typed!(state);
    assert_eq!(typed(&ops[0]).apply("one").unwrap(), "one two");
}

/// Another node, a move and a removal, as they are sent.
fn other_edits() -> [SceneOp; 3] {
    let bounds = SceneRect::new(10.0, 10.0, 80.0, 40.0).unwrap();
    [
        SceneOp::AddSlideShape {
            slide: 11,
            kind: SlideShapeKind::TextBox,
            bounds,
            text: String::new(),
            rtl: false,
        },
        SceneOp::Move {
            target: OTHER_NODE,
            delta: SceneDelta::new(5.0, 0.0).unwrap(),
        },
        SceneOp::DeleteSlide { slide: 22 },
    ]
}

#[test]
fn what_was_done_after_a_refused_text_goes_on_without_it() {
    // Refused text, other text, a new shape and more, then more of the other text.
    let mut state = typing_in_a_node("too much");
    let mut ops = send_typed!(state);
    state.select(Some(OTHER_NODE));
    state.label.open(false);
    state.label.typed("one".into());
    ops.extend(send_typed!(state));
    for op in other_edits() {
        state.sent(op.clone());
        ops.push(op);
    }
    state.label.typed("one two".into());
    ops.extend(send_typed!(state));
    assert_eq!(ops.len(), 6);

    let again = state.edits_refused(ops.clone(), WebErrorCode::Limit);
    assert_eq!(again, ops[1..], "all of it, in order");
    assert_eq!(count_other_edits(&again), 3);
    for op in again {
        state.sent(op);
    }
    assert_eq!(state.label.text, "one two");
    assert!(!state.label.is_unsaved());
    // The box follows the document only when all of that has arrived.
    let mut next = sample_diagram(5, false);
    next.pages[0].nodes[1].label = "one".into();
    state.on_summary(next.clone());
    assert_eq!(state.label.text, "one two");
    next.rev = 6;
    next.pages[0].nodes[1].label = "one two".into();
    state.on_summary(next);
    assert_eq!(state.label.text, "one two");
    assert!(!state.label.is_unsaved() && !state.text_discarded);
}

#[test]
fn no_text_goes_back_silently_when_only_a_part_of_it_can_go_on() {
    // An edit that is not a text is refused, then typing, a new shape and more typing.
    // After a refused text the same happens at an Undo.
    let old = sample_page().nodes[1].label.clone();
    let start = |refused: SceneOp, between: SceneOp| {
        let mut state = RosoomEditorState::default();
        state.on_summary(sample_diagram(1, false));
        let mut ops = vec![refused.clone()];
        state.sent(refused);
        state.select(Some(OTHER_NODE));
        state.label.open(false);
        state.label.typed("one".into());
        ops.extend(send_typed!(state));
        state.sent(between.clone());
        ops.push(between);
        state.label.typed("one two".into());
        ops.extend(send_typed!(state));
        assert_eq!(ops.len(), 4);
        (state, ops)
    };
    let mut typing = typing_in_a_node("too much");
    let refused_text = send_typed!(typing).remove(0);
    let [add, shift, _] = other_edits();
    for (refused, between, code) in [
        (shift, add, WebErrorCode::Conflict),
        (refused_text, SceneOp::Undo, WebErrorCode::Limit),
    ] {
        // The caret is still in the text: all of it is there, and is sent anew.
        let (mut state, ops) = start(refused.clone(), between.clone());
        assert!(state.edits_refused(ops, code).is_empty());
        assert_eq!(state.label.text, "one two");
        assert!(state.text_is_due());
        let ops = send_typed!(state);
        assert_eq!(typed(&ops[0]).apply(&old).unwrap(), "one two");

        // The caret has left it: it comes back, and is sent anew.
        let (mut state, ops) = start(refused, between);
        state.select(None);
        assert!(state.edits_refused(ops, code).is_empty());
        assert!(state.has_unsaved_work() && !state.text_discarded);
        assert!(state.bring_back());
        assert_eq!(state.selected, Some(OTHER_NODE));
        assert_eq!(state.label.text, "one two");
        assert!(!state.has_rejected_text() && state.text_is_due());
        let ops = send_typed!(state);
        assert_eq!(typed(&ops[0]).apply(&old).unwrap(), "one two");
    }

    // The same on a slide.
    let mut state = typing_in_a_shape("one");
    let mut ops = vec![SceneOp::DeleteSlide { slide: 22 }];
    ops.extend(send_typed!(state));
    ops.push(SceneOp::Undo);
    state.shape_text.typed("one two".into());
    ops.extend(send_typed!(state));
    assert!(state.edits_refused(ops, WebErrorCode::Conflict).is_empty());
    assert_eq!(state.shape_text.text, "one two");
    assert!(state.text_is_due());
}

#[test]
fn entering_and_leaving_a_text_keeps_the_line_breaks_of_its_file() {
    // A text field turns every kind of line break into its own.
    for (file, field) in [("a\rb", "a\nb"), ("a\r\nb\r", "a\nb\n")] {
        assert_eq!(in_field(file), field);
        let mut draft = TextDraft::default();
        draft.load(file);
        draft.open(false);
        draft.typed(field.into());
        assert!(!draft.is_unsaved() && !draft.is_waiting());
        assert_eq!(draft.text, file);
        assert!(sent_text(&mut draft, file, 1).is_none());
        // What is typed is still an edit.
        draft.typed(format!("{field}c"));
        assert!(draft.is_unsaved());
        assert_eq!(
            sent_text(&mut draft, file, 1).as_deref(),
            Some(format!("{field}c").as_str())
        );
    }
}

#[test]
fn text_a_fault_held_back_is_unsaved_until_it_is_recovered_or_discarded() {
    let mut diagram = typing_in_a_node("typed");
    let old = sample_page().nodes[0].label.clone();
    assert_eq!(send_typed!(diagram).len(), 1);
    let mut resent = diagram.clone();
    diagram.on_worker_restarted(true);
    assert_eq!(diagram.unsaved(), "sent");
    // The new worker has the document from before the text.
    diagram.on_summary(sample_diagram(1, false));
    assert_eq!(diagram.unsaved(), "sent");
    assert_eq!(diagram.label.text, "typed", "what was typed stays in sight");
    let mut discarded = diagram.clone();
    discarded.edits_discarded();
    assert!(!discarded.has_unsaved_work());
    assert_eq!(discarded.label.text, old);
    let mut next = sample_diagram(2, false);
    next.pages[0].nodes[0].label = "typed".into();
    diagram.on_summary(next.clone());
    diagram.saved_rev = 2;
    assert!(!diagram.has_unsaved_work(), "recovered and saved");

    // Text that is sent again by itself is on its way all the time.
    resent.on_worker_restarted(false);
    resent.on_summary(sample_diagram(1, false));
    assert_eq!(resent.unsaved(), "sent");
    resent.on_summary(next);
    resent.saved_rev = 2;
    assert!(!resent.has_unsaved_work());

    let mut slides = typing_in_a_shape("typed");
    assert_eq!(send_typed!(slides).len(), 1);
    slides.on_worker_restarted(1000, true);
    slides.on_summary(deck(1));
    slides.on_slide_detail(detail(11, ["a", "b"], "n"), 1);
    assert_eq!(slides.unsaved(), "sent");
    assert_eq!(slides.shape_text.text, "typed");
    let mut discarded = slides.clone();
    discarded.edits_discarded();
    assert!(!discarded.has_unsaved_work());
    assert_eq!(discarded.shape_text.text, "a");
    slides.on_summary(deck(2));
    slides.on_slide_detail(detail(11, ["typed", "b"], "n"), 2);
    assert!(!slides.has_unsaved_work());
}

/// An edit or a Redo that makes the document too large is answered too: Undo leads back,
/// as often as it is needed, and the revisions go on.
#[test]
fn undo_goes_on_when_a_document_has_outgrown_the_editor() {
    fn check<S: Steps>(
        mut state: S,
        edit: SceneOp,
        sent: fn(&mut S, SceneOp),
        fails: fn(&mut S),
        fits: fn(&mut S, u32),
        rev: fn(&S) -> u32,
    ) {
        let (undo, redo) = (StepKey::Undo, StepKey::Redo);
        let asks = |state: &mut S, key, on| state.sent_edits().asks_step(key, on, false);
        let start = rev(&state);
        // Edit, too large, Undo, Redo, too large, Undo.
        sent(&mut state, edit.clone());
        fails(&mut state);
        assert!(asks(&mut state, undo, true));
        sent(&mut state, SceneOp::Undo);
        assert_eq!(rev(&state), start + 2);
        assert!(!asks(&mut state, undo, true), "this one is on its way");
        fits(&mut state, start + 2);
        assert_eq!(state.sent_edits().next_step([false, true]), None);
        assert!(asks(&mut state, redo, true));
        sent(&mut state, SceneOp::Redo);
        fails(&mut state);
        assert!(asks(&mut state, undo, true));
        sent(&mut state, SceneOp::Undo);
        assert_eq!(rev(&state), start + 4);
        fits(&mut state, start + 4);

        // Two edits, and still too large after the first Undo. What waited is forgotten.
        for _ in 0..2 {
            sent(&mut state, edit.clone());
            fails(&mut state);
        }
        assert!(asks(&mut state, undo, true));
        sent(&mut state, SceneOp::Undo);
        assert!(!asks(&mut state, undo, true));
        fails(&mut state);
        assert_eq!(state.sent_edits().next_step([true, false]), None);
        assert!(asks(&mut state, undo, true));
        sent(&mut state, SceneOp::Undo);
        assert_eq!(rev(&state), start + 8);
        fits(&mut state, start + 8);
        assert!(state.sent_edits().is_empty());

        // After a refusal the revisions start lower again, and steps wait as before.
        sent(&mut state, edit.clone());
        fails(&mut state);
        state.sent_edits().clear();
        sent(&mut state, SceneOp::Undo);
        assert!(!asks(&mut state, undo, true));

        // Typing is not what the Undo in line was for.
        state.sent_edits().forget_steps();
        fits(&mut state, start + 9);
        assert_eq!(state.sent_edits().next_step([true, true]), None);
    }

    let mut diagram = RosoomEditorState::default();
    diagram.on_summary(sample_diagram(1, false));
    check(
        diagram,
        SceneOp::DeleteTarget { target: NODE },
        |st, op| st.sent(op),
        |st| st.on_inspect_failed(WebErrorCode::Limit),
        |st, rev| st.on_summary(sample_diagram(rev, false)),
        RosoomEditorState::expected_rev,
    );
    let mut slides = Shara2e7EditorState::default();
    slides.on_summary(deck(1));
    check(
        slides,
        SceneOp::DeleteTarget {
            target: SceneTarget::Shape {
                slide: 11,
                shape: 1100,
            },
        },
        |st, op| st.sent(op),
        |st| st.on_inspect_failed(WebErrorCode::Limit),
        |st, rev| st.on_summary(deck(rev)),
        Shara2e7EditorState::expected_rev,
    );
}

#[test]
fn the_field_closes_when_editing_is_switched_off_and_what_was_typed_still_counts() {
    let mut failed = typing_in_a_node("typed");
    failed.on_inspect_failed(WebErrorCode::Limit);
    assert!(!failed.label.open);
    assert_eq!(failed.unsaved(), "typed");
    // Nobody can send it from here, so leaving it says that it is gone.
    failed.select(None);
    assert!(failed.text_discarded);

    let mut read_only = typing_in_a_node("typed");
    let mut summary = sample_diagram(1, false);
    summary.editable = false;
    read_only.on_summary(summary);
    assert!(!read_only.label.open);
    assert_eq!(read_only.unsaved(), "typed");

    let mut failed = typing_in_a_shape("typed");
    failed.on_inspect_failed(WebErrorCode::Limit);
    assert!(!failed.shape_text.open);
    assert_eq!(failed.unsaved(), "typed");

    let mut too_large = typing_in_a_shape("typed");
    assert!(too_large.on_slide_detail_failed(11, WebErrorCode::Limit));
    assert!(!too_large.shape_text.open);
    assert_eq!(too_large.unsaved(), "typed");

    let mut viewing = typing_in_a_shape("typed");
    let mut summary = deck(1);
    summary.editing = false;
    viewing.on_summary(summary);
    assert!(!viewing.shape_text.open);
    assert_eq!(viewing.unsaved(), "typed");
}

/// While something is dragged, the diagram is asked for with the edit that letting go
/// would make, and with nothing before the drag starts or after it ends.
#[test]
fn a_drag_is_tried_as_the_edit_it_will_make() {
    let mut state = RosoomEditorState::default();
    state.on_summary(sample_diagram(1, false));
    let begin = |state: &mut RosoomEditorState, what: usize| match what {
        0 => state.begin_drag(NODE, pt(110.0, 110.0), Some(1)),
        1 => state.begin_resize(NODE, ResizeHandle::Se, pt(220.0, 160.0), Some(1)),
        _ => state.begin_rotate(NODE, pt(160.0, 70.0), Some(1)),
    };
    for what in 0..3 {
        state.select(Some(NODE));
        begin(&mut state, what).unwrap();
        assert_eq!(state.trial(), None, "a press is no drag");
        state.update_drag(pt(250.0, 230.0), GRID).unwrap();
        let trial = state.trial();
        let op = state.finish_drag().unwrap().expect("an edit");
        assert_eq!(trial, Some(SceneTrial::Edit(op)));
        assert_eq!(state.trial(), None);

        begin(&mut state, what).unwrap();
        state.update_drag(pt(250.0, 230.0), GRID).unwrap();
        state.cancel_drag();
        assert_eq!(state.trial(), None);
    }

    let from = PortRef {
        page: 0,
        node: 101,
        port: ScenePort::East,
    };
    state
        .begin_connect_drag(from, pt(220.0, 130.0), Some(1))
        .unwrap();
    // Whether a shape is there, and which of its points, the worker finds out.
    let mut last = None;
    for at in [pt(260.0, 400.0), pt(350.0, 150.0)] {
        state.update_drag(at, GRID).unwrap();
        last = state.trial();
        let to = PortRef {
            port: ScenePort::Near { at, reach: 640 },
            ..from
        };
        let route = LineRoute::Curved;
        let label = String::new();
        let op = SceneOp::Connect {
            from,
            to,
            route,
            label,
        };
        assert_eq!(last, Some(SceneTrial::Edit(op)));
    }
    let op = state.finish_drag().unwrap().expect("a connector");
    assert_eq!(last, Some(SceneTrial::Edit(op)));
}

/// A canvas with more pixels than one picture may have is drawn a little softer. Its height
/// alone was halved before: everything was stretched, and the lower half was not there.
#[test]
fn a_canvas_too_large_for_one_picture_keeps_its_shape() {
    use maktab_web::compositor::{surface_size, MAX_SURFACE_PX};
    assert_eq!(surface_size((1200, 800), 1.0), (1200, 800, 1.0));
    assert_eq!(surface_size((1001, 701), 1.5), (1502, 1052, 1.5));
    assert_eq!(surface_size((0, 0), 2.0), (0, 0, 2.0));
    for (css, screen) in [
        ((3400, 1900), 1.0),
        ((1700, 950), 2.0),
        ((7600, 4100), 1.0),
        ((3800, 2050), 2.0),
        ((1900, 1025), 4.0),
    ] {
        let (w, h, ratio) = surface_size(css, screen);
        assert!(w * h <= MAX_SURFACE_PX && w * h > MAX_SURFACE_PX / 100 * 99);
        assert!(ratio < screen);
        for (px, css) in [(w, css.0), (h, css.1)] {
            assert!((f64::from(px) - f64::from(css) * ratio).abs() <= 1.0);
        }
    }
}

/// What one picture leaves of the pixels of a 4K and an 8K screen, and that a diagram that
/// rests has all of them.
#[test]
fn a_diagram_that_rests_has_every_pixel_of_a_large_screen() {
    use maktab_protocol::web::frame::Viewport;
    use maktab_web::compositor::{
        plan_grid, sharp_size, surface_size, to_whole, whole_step, MAX_SHARP_PX, MAX_SURFACE_PX,
        SMALL_SHARP_PX,
    };
    for (screen, all, share) in [(2.0, (3840, 2160), 0.711), (4.0, (7680, 4320), 0.356)] {
        let (w, _, usual) = surface_size((1920, 1080), screen);
        assert!((f64::from(w) / f64::from(all.0) - share).abs() < 0.001);
        let room = [0.0, 0.0, 1920.0, 1080.0];
        let sharp = sharp_size(room, screen, usual, MAX_SHARP_PX).unwrap();
        assert_eq!((sharp.w, sharp.h, sharp.ratio), (all.0, all.1, screen));
        // A browser that refuses so many gets fewer, or keeps the usual picture.
        let less = sharp_size(room, screen, usual, SMALL_SHARP_PX).unwrap();
        assert!(less.w * less.h <= SMALL_SHARP_PX && less.ratio > usual);
        assert_eq!(sharp_size(room, screen, usual, 0), None);

        let view = Viewport {
            x: -7,
            y: 13,
            w: all.0,
            h: all.1,
            scale: 1,
            font_epoch: 0,
        };
        let tiles = plan_grid(view);
        assert!(tiles.iter().all(|t| t.w * t.h <= MAX_SURFACE_PX / 2));
        let covered: u32 = tiles.iter().map(|t| t.w * t.h).sum();
        assert_eq!(covered, all.0 * all.1);
        // Each one starts where its neighbours end, or at an edge of the whole.
        for t in &tiles {
            let ends = |at: i32, from: i32, end: &dyn Fn(&Viewport) -> i32| {
                at == from || tiles.iter().any(|other| end(other) == at)
            };
            assert!(ends(t.x, view.x, &|o| o.x + o.w as i32));
            assert!(ends(t.y, view.y, &|o| o.y + o.h as i32));
        }
    }
    // Where a pixel of CSS and one of the screen start together, there is nothing to correct.
    for (screen, step) in [
        (1.0, 1.0),
        (2.0, 1.0),
        (4.0, 1.0),
        (1.5, 2.0),
        (4.0 / 3.0, 3.0),
        (1.25, 4.0),
        (1.1, 1.0),
    ] {
        assert_eq!(whole_step(screen), step, "{screen}");
        for at in [0.0, 142.125, 143.5, 144.0, 230.4] {
            let start = at + to_whole(at, step);
            assert!(start >= at && start < at + step);
            assert!((start / step - (start / step).round()).abs() < 1e-9);
            if screen == 1.1 {
                continue;
            }
            let room = [start, start, 2000.0 * step, 1500.0 * step];
            let size = sharp_size(room, screen, 0.5, u32::MAX).unwrap();
            assert!(size.inset.0.max(size.inset.1) < 1e-6);
            let sides = [size.w, size.h].map(f64::from);
            assert!((sides[0] - room[2] * screen).abs() < 1e-6);
            assert!((sides[1] - room[3] * screen).abs() < 1e-6);
        }
    }
    // Only whole pixels of the screen, or the canvas would not fit in its place.
    let sharp = |room, screen, usual| sharp_size(room, screen, usual, MAX_SHARP_PX);
    let at = |room, screen, usual| {
        let size = sharp(room, screen, usual).unwrap();
        assert_eq!(size.ratio, screen);
        let near = |inset: f64| (inset * 1000.0).round() / 1000.0;
        (size.w, size.h, near(size.inset.0), near(size.inset.1))
    };
    assert_eq!(
        at([0.0, 0.0, 2500.0, 1800.0], 1.1, 0.9),
        (2750, 1980, 0.0, 0.0)
    );
    assert_eq!(
        at([0.0, 0.0, 2000.9, 1200.3], 1.5, 1.2),
        (3001, 1800, 0.0, 0.0)
    );
    // It starts at a whole one too: at 151.5 and 300.6 of the screen, up to 3151.5 and 2100.6.
    assert_eq!(
        at([101.0, 200.4, 2000.0, 1200.0], 1.5, 1.2),
        (2999, 1799, 0.5, 0.4)
    );
    // Where the usual picture has them all, there is no other.
    assert_eq!(sharp([0.0, 0.0, 1200.0, 800.0], 2.0, 2.0), None);
    assert_eq!(sharp([0.0, 0.0, 1200.0, 800.0], 0.5, 1.0), None);
    assert_eq!(sharp([0.0, 0.0, 0.0, 800.0], 2.0, 1.0), None);
    // More than an 8K screen has is not drawn.
    let size = sharp([10.3, 20.7, 3000.0, 2000.0], 4.0, 0.8).unwrap();
    assert!(size.w * size.h <= MAX_SHARP_PX && size.ratio < 4.0);
}
