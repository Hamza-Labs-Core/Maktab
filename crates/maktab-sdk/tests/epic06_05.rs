use maktab_collab::diff::{compare, Entry, Projection};
use maktab_protocol::{drive::VersionId, history::*};
use maktab_sdk::history::Review;
use uuid::Uuid;
fn block(id: u128, text: &str) -> Entry {
    Entry {
        locator: Locator {
            entity: Uuid::from_u128(id),
            address: None,
        },
        parent: None,
        value: Some(text.into()),
        formula: None,
        format: None,
        structure: None,
        unavailable: false,
        author: None,
    }
}
fn projection(entries: Vec<Entry>) -> Projection {
    Projection {
        entries,
        incomplete: false,
    }
}
#[test]
fn logical_arabic_moves_and_formula_changes_survive_mode_switch() {
    let pair = Pair {
        base: VersionId(Uuid::from_u128(1)),
        target: VersionId(Uuid::from_u128(3)),
    };
    let cell = |expr: &str| {
        let mut e = block(4, "2.00");
        e.locator.address = Some("B7".into());
        e.formula = Some(expr.into());
        e
    };
    let a = projection(vec![block(1, "إدارة"), block(2, "x"), cell("=1+1")]);
    let b = projection(vec![
        block(2, "x"),
        block(1, "إِدارة"),
        cell("=2"),
        block(5, "x"),
    ]);
    let report = compare(pair, &a, &b, 100);
    assert_eq!(report.hunks.len(), 4);
    assert!(report.hunks.iter().any(|h| h.kind == Kind::Formula));
    assert!(report.hunks.iter().any(|h| h.kind == Kind::Move));
    assert!(compare(pair, &a, &b, 1).incomplete);
    assert!(compare(
        Pair {
            base: pair.target,
            target: pair.base
        },
        &b,
        &a,
        100
    )
    .hunks
    .iter()
    .any(|h| h.kind == Kind::Delete));
    assert!(compare(
        Pair {
            base: pair.base,
            target: pair.base
        },
        &a,
        &a,
        100
    )
    .hunks
    .is_empty());
    let mut review = Review::new(Page {
        comparison: Uuid::from_u128(9),
        pair,
        total: 4,
        incomplete: false,
        hunks: report.hunks,
        next: None,
    });
    review.filter(Some(Kind::Replace));
    let id = review.selected().unwrap().id;
    review.mode = Mode::Inline;
    assert_eq!(review.selected().unwrap().id, id);
    assert_eq!(review.selected().unwrap().after.as_deref(), Some("إِدارة"));
    review.invalidate();
    assert!(review.selected().is_none());
    assert_eq!(review.summary(true), "المقارنة غير متاحة");
    assert_eq!(review.summary(false), "Comparison unavailable");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn owner_copy_preserves_local_edits_and_refuses_a_stale_preview() {
    use maktab_crypto::sha256;
    use maktab_protocol::{
        drive::{DocEpoch, ItemId, Revision},
        shared_document::{Download, Seal, SharingError},
    };
    use maktab_sdk::history::update_owner_copy;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("document");
    let backup = dir.path().join("recovery");
    std::fs::write(&path, b"unsent").unwrap();
    let item = ItemId(Uuid::from_u128(10));
    let head = Head {
        head: VersionId(Uuid::from_u128(4)),
        parent: Some(VersionId(Uuid::from_u128(3))),
        restored_from: Some(VersionId(Uuid::from_u128(1))),
        doc_epoch: DocEpoch(1),
        revision: Revision(5),
    };
    let download = Download {
        bytes: b"restored".to_vec(),
        seal: Seal {
            room: None,
            item,
            version: head.head,
            revision: 5,
            digest: sha256(b"restored"),
        },
    };
    let apply = |digest| update_owner_copy(item, &head, &download, &path, &backup, digest);
    assert_eq!(apply(sha256(b"stale")), Err(SharingError::Changed));
    assert!(!backup.exists());
    apply(sha256(b"unsent")).unwrap();
    assert_eq!(std::fs::read(path).unwrap(), b"restored");
    assert_eq!(std::fs::read(backup).unwrap(), b"unsent");
}
