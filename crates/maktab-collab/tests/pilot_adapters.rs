#![deny(unsafe_code)]
use maktab_collab::adapters::{jadawel::*, wathaeq::*, Block, Original};

#[test]
fn concurrent_axes_conflicts_views_and_undo() {
    let mut replicas = Vec::new();
    for order in [[1, 2], [2, 1]] {
        let mut sheet = Sheet::new(9, vec![10, 20], vec![30, 40], 4).unwrap();
        let a = sheet.anchor(0, 0).unwrap();
        let b = sheet.anchor(1, 1).unwrap();
        sheet.merges.push(Range(a, b));
        sheet.arrays.push(Range(a, b));
        for peer in order {
            sheet
                .candidate(
                    b,
                    0,
                    peer,
                    Formula {
                        peer,
                        expression: format!("canary-{peer}"),
                        references: vec![Range(a, b)],
                    },
                )
                .unwrap();
        }
        sheet.rebind(vec![11, 10, 20], vec![30, 31, 40]).unwrap();
        assert_eq!(sheet.project(b), Location::Visible(2, 2));
        sheet.personal.hidden_rows.insert(10);
        assert_eq!(sheet.project(a), Location::Hidden);
        assert!(sheet.named.is_empty());
        sheet.share_view(1);
        sheet.personal.hidden_rows.clear();
        assert!(sheet.named[&1].hidden_rows.contains(&10));
        sheet.protect(1, vec![Range(a, a)]).unwrap();
        assert_eq!(sheet.undo(b, 0, 1, 1), Err(Block::Recovery));
        assert_eq!(sheet.undo(a, 1, 1, 1), Err(Block::Protected));
        assert_eq!(sheet.undo(b, 1, 1, 2), Err(Block::Protected));
        sheet.rebind(vec![11, 20], vec![30, 31, 40]).unwrap();
        assert_eq!(sheet.project(a), Location::Orphaned);
        sheet.protect(2, vec![]).unwrap();
        replicas.push((sheet, b));
    }
    assert!(replicas[0].0.alternatives(replicas[0].1) == replicas[1].0.alternatives(replicas[1].1));
    let (sheet, b) = &mut replicas[0];
    assert_eq!(sheet.alternatives(*b).unwrap().len(), 2);
    sheet.undo(*b, 2, 1, 1).unwrap();
    assert_eq!(sheet.alternatives(*b).unwrap()[&2].peer, 2);
    let replacement = Formula {
        peer: 2,
        expression: "canary".into(),
        references: vec![],
    };
    assert_eq!(
        sheet.resolve(*b, 2, &[1, 2].into(), 3, replacement.clone()),
        Err(Block::Conflict)
    );
    sheet
        .resolve(*b, 2, &[2].into(), 3, replacement.clone())
        .unwrap();
    sheet.candidate(*b, 2, 2, replacement).unwrap();
    assert_eq!(sheet.alternatives(*b).unwrap().len(), 1);
    assert!(Sheet::new(1, vec![], vec![], 500001).is_err());
}
#[test]
fn repeated_rotated_cropped_occurrences() {
    let original = Original::new(b"signed revision".to_vec());
    let mut pages = Pages::default();
    pages
        .insert(Page {
            slot: 8,
            source: 1,
            crop: [10., 20., 110., 220.],
            turns: 1,
        })
        .unwrap();
    pages.copy(8, 9).unwrap();
    let anchor = pages
        .capture(0, [10., 20., 410., 220.], [110., 70., 210., 120.], Some(42))
        .unwrap();
    pages.move_to(8, 1).unwrap();
    assert_eq!(
        pages.project(&anchor),
        Ok(Some((1, [0.25, 0.25, 0.5, 0.5])))
    );
    pages.transform(8, [10., 20., 110., 70.], 0).unwrap();
    assert_eq!(pages.project(&anchor), Ok(None));
    pages.remove(8).unwrap();
    assert_eq!(pages.copy(9, 8), Err(Block::Invalid));
    assert_eq!(pages.project(&anchor), Err(Block::Orphaned));
    assert_eq!(
        tile_bytes([0., 0., 10., 10.], [0., 0., 10., 10.], 400),
        Ok(400)
    );
    assert!(tile_bytes([0., 0., 10., 10.], [0., 0., 10., 10.], 399).is_err());
    assert_eq!(original.unchanged(false).unwrap(), b"signed revision");
    assert!(original.unchanged(true).is_err());
}
