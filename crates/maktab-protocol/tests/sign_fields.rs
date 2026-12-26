use maktab_protocol::sign::fields::*;
use uuid::Uuid;
fn id(n: u128) -> Uuid {
    Uuid::from_u128(n)
}
fn field(n: u32, kind: Kind) -> Field {
    Field {
        id: id(n.into()),
        role: id(10),
        page_slot: id(8),
        kind,
        rect_ppm: Rect([n * 10000, 0, 10000, 10000]),
        required: true,
        visible_if: None,
        required_if: None,
    }
}
fn check(plan: &[Field]) -> Result<(), Issue> {
    validate(plan, &[id(8)], &[id(10), id(11)], true)
}
#[test]
fn invalid_geometry_slots_and_rules() {
    let a = field(1, Kind::Checkbox);
    let mut b = field(2, Kind::Signature);
    assert!(check(&[a.clone(), b.clone()]).is_ok());
    b.rect_ppm = Rect([u32::MAX, 0, 3, 4]);
    assert_eq!(check(&[b.clone()]), Err(Issue::Invalid));
    b.rect_ppm = a.rect_ppm;
    assert_eq!(check(&[a.clone(), b]), Err(Issue::Overlap));
    assert!(validate(std::slice::from_ref(&a), &[], &[id(10)], true).is_err());
    let mut b = field(2, Kind::Title);
    b.visible_if = Some(Condition(a.id, Value::Checked(true)));
    assert_eq!(check(&[b.clone(), a.clone()]), Err(Issue::Dependency));
    b.role = id(11);
    assert_eq!(check(&[a, b]), Err(Issue::Dependency));
}
#[test]
fn hidden_answers_are_not_manifest_values() {
    let mut a = field(1, Kind::Checkbox);
    a.required = false;
    let mut b = field(2, Kind::Stamp);
    b.visible_if = Some(Condition(a.id, Value::Checked(true)));
    let plan = [a, b];
    let mut answers = Answers::from([
        (id(1), Value::Checked(false)),
        (id(2), Value::Text("CANARY".into())),
    ]);
    let result = evaluate(&plan, id(10), &answers, &Answers::new()).unwrap();
    assert!(!result.values.contains_key(&id(2)));
    answers.insert(id(1), Value::Checked(true));
    assert_eq!(
        evaluate(&plan, id(10), &answers, &Answers::new())
            .unwrap()
            .values
            .len(),
        2
    );
    assert!(evaluate(&plan, id(11), &answers, &Answers::new()).is_err());
}
#[test]
fn managed_values_and_checked_sums() {
    let plan = [
        field(1, Kind::Amount),
        field(2, Kind::Amount),
        field(3, Kind::Sum(id(1), id(2))),
        field(
            4,
            Kind::Payment {
                minor: 500,
                currency: *b"SAR",
            },
        ),
        field(5, Kind::Attachment),
        field(6, Kind::DateSigned),
    ];
    check(&plan).unwrap();
    assert!(validate(&plan, &[id(8)], &[id(10)], false).is_err());
    let mut input = Answers::from([(id(1), Value::Minor(i64::MAX)), (id(2), Value::Minor(1))]);
    assert!(matches!(
        evaluate(&plan, id(10), &input, &Answers::new()),
        Err(Issue::Overflow)
    ));
    input.insert(id(1), Value::Minor(4));
    let review = evaluate(&plan, id(10), &input, &Answers::new()).unwrap();
    assert_eq!(review.missing, vec![id(4), id(5), id(6)]);
    assert!(review.values.get(&id(3)) == Some(&Value::Minor(5)));
    for n in 3..=6 {
        input.insert(id(n), Value::Verified([1; 32]));
        assert!(matches!(
            evaluate(&plan, id(10), &input, &Answers::new()),
            Err(Issue::Forbidden)
        ));
        input.remove(&id(n));
    }
}
#[test]
fn labels_graphemes_and_options() {
    for kind in [
        Kind::Signature,
        Kind::Initials,
        Kind::FullName,
        Kind::Title,
        Kind::Stamp,
        Kind::Text { limit: 3 },
    ] {
        assert!(kind.accepts(&Value::Text("مُ١2".into())));
        assert!(!kind.accepts(&Value::Text(" ".into())));
    }
    assert!(!Kind::Text { limit: 1 }.accepts(&Value::Text("ab".into())));
    for k in [Kind::Dropdown(vec![id(1)]), Kind::Radio(vec![id(1)])] {
        assert!(k.accepts(&Value::Choice(id(1))));
        assert!(!k.accepts(&Value::Choice(id(2))));
    }
}
