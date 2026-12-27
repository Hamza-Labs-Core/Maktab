#![cfg(feature = "cloud")]
use maktab_slint::geometry::*;
#[test]
fn queued_motion_loses_to_local_input() {
    for reason in [
        Stop::Wheel,
        Stop::Pan,
        Stop::Zoom,
        Stop::Edit,
        Stop::Escape,
        Stop::Expired,
        Stop::Disconnected,
        Stop::Permission,
        Stop::Missing,
    ] {
        let mut f = Follow::default();
        let ticket = f.start(12, 100);
        assert!(f.accepts(ticket, 99));
        f.stop(reason);
        f.start(12, 200);
        assert!(!f.accepts(ticket, 99));
        assert!(!f.accepts(ticket, 200));
    }
}
#[test]
fn frozen_rtl_panes_clip_independently() {
    let pane = |clip, scroll| Transform {
        size: [100., 100.],
        scroll,
        zoom: 1.,
        device_scale: 1.,
        quarter_turns: 0,
        reverse_axis: true,
        clip,
        version: 1,
    };
    let panes = [
        pane([75., 0., 100., 100.], [0., 0.]),
        pane([0., 0., 75., 100.], [10., 0.]),
    ];
    assert_eq!(
        project_panes(&panes, [0., 0., 0.5, 0.5], 1),
        vec![[75., 0., 100., 50.], [40., 0., 75., 50.]]
    );
}
#[test]
fn rotation_scale_axis_and_clip() {
    let mut t = Transform {
        size: [200., 100.],
        scroll: [10., 0.],
        zoom: 2.,
        device_scale: 2.,
        quarter_turns: 1,
        reverse_axis: false,
        clip: [0., 0., 50., 80.],
        version: 7,
    };
    let r = [0.25, 0.25, 0.5, 0.5];
    assert_eq!(t.project(r, 7), Some([40., 50., 50., 80.]));
    t.reverse_axis = true;
    assert_eq!(t.project(r, 7), None);
    assert_eq!(t.project(r, 6), None);
    assert_eq!(t.project([f32::NAN; 4], 7), None);
    let mut budget = GhostBudget::default();
    assert_eq!((0..1000).filter(|&ms| budget.sample(ms)).count(), 17);
}

#[test]
fn missing_target_stops_without_echo() {
    struct Canvas(Vec<PeerId>);
    impl GeometryPort for Canvas {
        fn project(&self, _: StableAnchor) -> AnchorGeometry {
            AnchorGeometry::Orphaned
        }
        fn navigate(&mut self, _: Viewport, origin: PeerId) -> FollowResult {
            self.0.push(origin);
            FollowResult::Missing
        }
    }
    let mut canvas = Canvas(vec![]);
    let mut follow = Follow::default();
    let ticket = follow.start(42, 100);
    follow.heartbeat(ticket, 90, 200);
    let frame = || Viewport {
        target: 1,
        zoom: 1.,
        scroll: [0., 0.],
    };
    assert!(matches!(
        follow.navigate(ticket, 130, frame(), &mut canvas),
        FollowResult::Missing
    ));
    assert!(matches!(
        follow.navigate(ticket, 140, frame(), &mut canvas),
        FollowResult::Ignored
    ));
    assert_eq!(canvas.0, [42]);
}
