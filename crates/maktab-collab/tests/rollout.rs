#![deny(unsafe_code)]
use maktab_collab::adapters::{nosos::*, rosoom::*, shara2e7::*, Block};

#[test]
fn text_layout_and_authority() {
    let point = Endpoint {
        sticky: 7,
        affinity: Affinity::Trailing,
    };
    assert_eq!(
        point.resolve(3, 4, false, |_| Some(2)),
        Err(Block::Conflict)
    );
    assert_eq!(point.resolve(4, 4, true, |_| Some(2)), Err(Block::Conflict));
    assert_eq!(point.resolve(4, 4, false, |_| None), Err(Block::Orphaned));
    assert_eq!(
        point.resolve(4, 4, false, |_| Some(2)),
        Ok((2, Affinity::Trailing))
    );
    let mut changes = Suggestions::default();
    for (id, kind) in [(1, Kind::Insert), (2, Kind::Delete), (3, Kind::Format)] {
        changes
            .propose(
                Role::Commenter,
                Proposal {
                    id,
                    thread: 1,
                    author: 2,
                    kind,
                },
            )
            .unwrap();
    }
    assert!(changes
        .review(Role::Commenter, &[1], Decision::Accept)
        .is_err());
    assert!(changes
        .review(Role::Editor, &[1, 4], Decision::Reject)
        .is_err());
    assert_eq!(
        changes
            .review(Role::Owner, &[1, 2], Decision::Reject)
            .unwrap()
            .len(),
        2
    );
    assert!(changes.review(Role::Editor, &[3], Decision::Accept).is_ok());
    assert!(docx_guard(true, true).is_err());
    assert!(docx_guard(true, false).is_err());
}

#[test]
fn audience_uses_only_pinned_local_navigation() {
    for surface in [Surface::Viewer, Surface::Preview] {
        let mut output = Audience::new(surface, 8, 1);
        assert_eq!(output.render(|revision, slide| (revision, slide)), (8, 1));
        output.local_slide(2);
        assert_eq!(output.render(|revision, slide| (revision, slide)), (8, 2));
        output.present(9, 3);
        assert_eq!(output.render(|revision, slide| (revision, slide)), (9, 3));
    }
    assert!(SlideAnchor::new(1, 2, [f32::NAN, 0.]).is_err());
}
#[test]
fn invalid_draft_is_atomic_and_routes_follow_nodes() {
    let mut d = Diagram::default();
    d.commit(
        1,
        &[
            Edit::Node(1, [0., 0.]),
            Edit::Node(2, [4., 4.]),
            Edit::Edge(3, 1, 2),
        ],
    )
    .unwrap();
    assert!(d
        .commit(1, &[Edit::Node(1, [9., 9.]), Edit::Edge(4, 2, 5)])
        .is_err());
    assert_eq!(d.route(1, 3).unwrap()[0], [0., 0.]);
    d.commit(1, &[Edit::Node(1, [1., 2.])]).unwrap();
    assert_eq!(d.route(1, 3).unwrap()[0], [1., 2.]);
    d.commit(1, &[Edit::RemoveNode(2)]).unwrap();
    assert_eq!(d.route(1, 3), Err(Block::Orphaned));
    assert_eq!(d.route(2, 3), Err(Block::Orphaned));
}
