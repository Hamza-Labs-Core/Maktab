//! Pure-Rust unit tests for S01-06 scene transforms, port resolution, pointer gestures
//! (move, resize, rotate, port-to-port connect), grid & object snapping, keyboard nudge,
//! stable IDs, deleted target orphaning, and simplified/flattened save guards.
#![cfg(not(target_arch = "wasm32"))]

use maktab_protocol::web::scene::{
    DeckSummary, DiagramNodeKind, DiagramNodeSummary, DiagramPageSummary, DiagramSummary, PortRef,
    SceneAngle, SceneOp, ScenePoint, ScenePort, SceneRect, SceneTarget, SlideDetail,
    SlideShapeSummary, SlideSummary,
};
use maktab_protocol::web::{LocalFormat, WebErrorCode};
use maktab_web::rosoom::outline::{build_outline, nudge_node, resize_node_by, rotate_node_by};
use maktab_web::rosoom::tools::{
    build_connect_op, can_export_single_page_svg, hit_test_page_node, nearest_port,
    resolve_port_anchor,
};
use maktab_web::rosoom::RosoomEditorState;
use maktab_web::scene::{
    arrow_nudge_delta, hit_test_rotated_rect, snap_point, snap_rect_to_objects_and_grid,
    snap_value, validate_page_bounds, Gesture, ResizeHandle, SceneTransform, SnapGuide,
};
use maktab_web::shara2e7::slides::{
    delete_slide_if_allowed, hit_test_slide_shape, move_slide_earlier, move_slide_later,
    nudge_shape, resize_shape_by, rotate_shape_by, toggle_slide_hidden,
};
use maktab_web::shara2e7::Shara2e7EditorState;

fn sample_page() -> DiagramPageSummary {
    DiagramPageSummary {
        index: 0,
        name: "Page 1".to_owned(),
        width_bits: 800.0_f32.to_bits(),
        height_bits: 600.0_f32.to_bits(),
        nodes: vec![
            DiagramNodeSummary {
                id: 101,
                kind: DiagramNodeKind::Rectangle,
                bounds: SceneRect::new(100.0, 100.0, 120.0, 60.0).unwrap(),
                angle: SceneAngle::new(0.0).unwrap(),
                label: "مُدْخَل A".to_owned(),
                rtl: Some(true),
                locked: false,
            },
            DiagramNodeSummary {
                id: 102,
                kind: DiagramNodeKind::Diamond,
                bounds: SceneRect::new(300.0, 100.0, 100.0, 100.0).unwrap(),
                angle: SceneAngle::new(90.0).unwrap(),
                label: "Gateway".to_owned(),
                rtl: Some(false),
                locked: false,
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
        partial: false,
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
    gesture
        .update(ScenePoint::new(148.0, 122.0).unwrap(), 10.0)
        .unwrap();
    assert_eq!(gesture.ghost_delta(), (50.0, 20.0));

    // Revision mismatch rejects commit with Conflict instead of applying stale drag.
    assert_eq!(gesture.finish(4), Err(WebErrorCode::Conflict));

    // Matching revision produces exactly one Move SceneOp.
    let op = gesture.finish(3).unwrap().unwrap();
    assert!(
        matches!(op, SceneOp::Move { target: t, delta } if t == target && (delta.dx() - 50.0).abs() < 1e-3 && (delta.dy() - 20.0).abs() < 1e-3)
    );

    // Rosoom state: move, resize handle, rotate handle, port-to-port connector drag, cancel, restart.
    let mut state = RosoomEditorState {
        snap_grid: 10.0,
        ..Default::default()
    };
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
        .update_drag(ScenePoint::new(260.0, 190.0).unwrap())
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
        .update_drag(ScenePoint::new(220.0, 130.0).unwrap())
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
        .update_drag(ScenePoint::new(350.0, 150.0).unwrap())
        .unwrap();
    let connect_op = state.finish_drag().unwrap().unwrap();
    assert!(matches!(
        connect_op,
        SceneOp::Connect { from, to, .. } if from.node == 101 && to.node == 102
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
    state.on_worker_restarted();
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
        true,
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
            true,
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
        }],
    };

    let mut state = Shara2e7EditorState::default();
    state.on_summary(deck.clone());
    // Text editing is refused until full untruncated slide detail is loaded.
    assert!(!state.can_edit_slide_text());
    state.on_slide_detail(slide11_detail.clone());
    assert!(state.can_edit_slide_text());
    assert_eq!(
        hit_test_slide_shape(&slide11_detail, ScenePoint::new(100.0, 80.0).unwrap()),
        Some(201)
    );

    // Pointer move, resize, and rotate gestures on Shara2e7 shapes emit SceneOps.
    state
        .begin_drag(11, 201, ScenePoint::new(100.0, 80.0).unwrap(), Some(1))
        .unwrap();
    state
        .update_drag(ScenePoint::new(150.0, 110.0).unwrap())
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
        .update_drag(ScenePoint::new(480.0, 170.0).unwrap())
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
        .update_drag(ScenePoint::new(320.0, 90.0).unwrap())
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
    state.on_slide_detail_failed(WebErrorCode::Limit);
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
