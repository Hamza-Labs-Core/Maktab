use maktab_collab::{
    adapters::live::{project, Anchor, Surface},
    semantic::{SemanticDoc, SemanticNode},
};
use maktab_protocol::collab::EntityId;
use uuid::Uuid;

#[test]
fn projection_contains_only_reachable_current_content() {
    let root = EntityId(Uuid::from_u128(1));
    let gone = EntityId(Uuid::from_u128(2));
    let mut doc = SemanticDoc::default();
    doc.nodes.insert(
        root,
        SemanticNode {
            id: root,
            parent: None,
            order: 0,
            node_kind: "paragraph".into(),
            attrs: Default::default(),
        },
    );
    doc.set_plain_text(root, "visible");
    doc.set_plain_text(gone, "removed");
    doc.metadata.insert("past".into(), "removed".into());
    doc.private_views.insert("cursor".into(), "removed".into());
    for surface in Surface::ALL {
        let wire = serde_json::to_string(&project(surface, &doc)).unwrap();
        assert!(wire.contains("visible"));
        assert!(!wire.contains("removed"));
        let mut anchor = Anchor {
            surface,
            target: root,
            start: 1,
            end: 5,
        };
        assert!(anchor.resolve(&doc).is_ok());
        anchor.target = gone;
        assert!(anchor.resolve(&doc).is_err());
    }
}
