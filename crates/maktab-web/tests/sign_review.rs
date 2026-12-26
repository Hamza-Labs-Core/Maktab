use maktab_protocol::sign::{
    commands::{Consent, Locale},
    fields::*,
};
use maktab_web::sign::{
    review::Signer,
    studio::{Edit, Studio},
};
use uuid::Uuid;
fn id(n: u128) -> Uuid {
    Uuid::from_u128(n)
}
fn field() -> Field {
    Field {
        id: id(1),
        page_slot: id(2),
        role: id(3),
        rect_ppm: Rect([0, 0, 10000, 10000]),
        kind: Kind::Signature,
        required: true,
        visible_if: None,
        required_if: None,
    }
}
#[test]
fn keyboard_and_undo_are_atomic() {
    let mut s = Studio::default();
    let edit = |s: &mut Studio, op| s.edit(id(1), op, &[id(2)], &[id(3)], 100, true);
    edit(&mut s, Edit::Add(field())).unwrap();
    edit(&mut s, Edit::Move(199, 0)).unwrap();
    assert_eq!(s.fields()[0].rect_ppm.0[0], 200);
    assert!(edit(&mut s, Edit::Move(-300, 0)).is_err());
    assert!(s.undo());
    assert_eq!(s.fields()[0].rect_ppm, field().rect_ppm);
    edit(&mut s, Edit::Resize(100, 200)).unwrap();
    edit(
        &mut s,
        Edit::Duplicate(id(9), Rect([0, 20000, 10000, 10000])),
    )
    .unwrap();
    edit(&mut s, Edit::Delete).unwrap();
    assert_eq!(s.fields()[0].id, id(9));
}
#[test]
fn bilingual_review_requires_live_confirmation() {
    for locale in [Locale::En, Locale::Ar] {
        let mut signer = Signer::new(id(3), vec![field()], locale, [1; 32]);
        let html = signer.html("<script>", "terms", true).unwrap();
        assert!(html.contains(if locale == Locale::Ar {
            "ابدأ"
        } else {
            "Start"
        }));
        assert!(html.contains("role=\"alert\"") && !html.contains("<script>"));
        assert_eq!(signer.next_required(), Ok(Some(id(1))));
        let c = Consent {
            locale,
            version: 4,
            terms: [2; 32],
            reviewed: [1; 32],
            fields: [3; 32],
            evidence: None,
        };
        assert!(signer.show_preview(c).is_err());
        signer.answer(id(1), Value::Text("مُ١2".into())).unwrap();
        assert_eq!(signer.next_required(), Ok(None));
        signer.show_preview(c).unwrap();
        assert!(signer.authorize(true).is_none());
        signer.show_preview(c).unwrap();
        signer.agree(true);
        assert!(signer.authorize(false).is_none());
        assert!(signer.authorize(true).is_none());
        signer.show_preview(c).unwrap();
        signer.agree(true);
        assert!(signer.authorize(true) == Some(c));
        assert!(signer.authorize(true).is_none());
        signer.show_preview(c).unwrap();
        signer.agree(true);
        signer.revision([9; 32]);
        assert!(signer.authorize(true).is_none());
        assert!(signer.show_preview(c).is_err());
    }
}

#[test]
fn arabic_panels_do_not_reverse_physical_arrows() {
    use maktab_protocol::sign::geometry::Viewport;
    let mut studio = Studio::default();
    let view = Viewport {
        crop: [0., 0., 500., 1000.],
        rotation: 0,
        zoom: 1.,
        device_scale: 2.,
        user_unit: 1.,
        scroll: [0., 0.],
    };
    for op in [
        Edit::Add(field()),
        Studio::keyboard("ArrowRight", false, false, 10000).unwrap(),
    ] {
        studio.edit(id(1), op, &[id(2)], &[id(3)], 1, true).unwrap();
    }
    assert!(Studio::keyboard("Delete", false, true, 1).is_none());
    let html = studio.page(id(2), view, &[id(3)], None, true).unwrap();
    assert!(html.contains("المستلم 1") && html.contains("left:5px"));
    assert!(!studio
        .page(id(2), view, &[id(3)], Some(id(8)), false)
        .unwrap()
        .contains("<button"));
}
