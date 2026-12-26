use maktab_protocol::{
    drive::{ItemId, VersionId},
    export::{Destination, ExportError, SharePdf},
    OperationId, WorkspaceId,
};
use maktab_sdk::export::*;
use std::sync::atomic::AtomicBool;
use uuid::Uuid;
const FONT: &[u8] = include_bytes!("../../maktab-collab/tests/fonts/NotoNaskhArabic.ttf");
const V: VersionId = VersionId(Uuid::from_u128(1));
fn page(text: &str) -> Page {
    Page {
        width: 612,
        height: 792,
        objects: vec![Paint::Text(Line {
            x: 24.,
            baseline: 60.,
            size: 16,
            width: 550.,
            text: text.into(),
        })],
    }
}
fn save(projection: Projection) -> Result<Vec<u8>, ExportError> {
    save_to_device(
        &FrozenVersion {
            version: V,
            projection,
        },
        V,
        FONT,
        &AtomicBool::new(false),
    )
}
#[test]
fn all_four_reviewed_projections_are_repeatable_and_searchable() {
    let line = "العقد ١٢٣ ABC 42";
    let projections = || {
        [
            Projection::Nosos {
                pages: vec![page(line)],
                truncated: false,
            },
            Projection::Jadawel {
                headers: vec!["العقد".into(), "Total".into()],
                rows: vec![
                    (true, vec!["hidden".into()]),
                    (false, vec!["١٢٣".into(), "42".into()]),
                ],
                rtl: true,
            },
            Projection::Shara2e7 {
                slides: vec![(true, page("hidden")), (false, page(line))],
            },
            Projection::Rosoom {
                canvases: vec![(false, {
                    let mut p = page(line);
                    p.objects.push(Paint::Connector {
                        from: (10., 20.),
                        to: (30., 70.),
                    });
                    p
                })],
            },
        ]
    };
    for (a, b) in projections().into_iter().zip(projections()) {
        let pdf = save(a).unwrap();
        assert!(pdf.starts_with(b"%PDF-"));
        assert!(pdf == save(b).unwrap());
        assert!(pdf.windows(11).any(|v| v == b"/ActualText"));
    }
}
#[test]
fn refuse_partial_unreviewed_missing_or_over_budget() {
    let input = FrozenVersion {
        version: V,
        projection: Projection::Nosos {
            pages: vec![page("canary")],
            truncated: false,
        },
    };
    assert_eq!(
        save_to_device(&input, V, FONT, &AtomicBool::new(true)),
        Err(ExportError::Cancelled)
    );
    assert_eq!(
        save_to_device(&input, V, b"bad", &AtomicBool::new(false)),
        Err(ExportError::Unsupported)
    );
    assert_eq!(
        save_to_device(
            &input,
            VersionId(Uuid::nil()),
            FONT,
            &AtomicBool::new(false)
        ),
        Err(ExportError::Conflict)
    );
    for projection in [
        Projection::Nosos {
            pages: vec![page("canary")],
            truncated: true,
        },
        Projection::Nosos {
            pages: vec![page("\u{10ffff}")],
            truncated: false,
        },
        Projection::Rosoom {
            canvases: vec![(
                false,
                Page {
                    width: 100,
                    height: 100,
                    objects: vec![Paint::Unsupported],
                },
            )],
        },
        Projection::Shara2e7 {
            slides: vec![(true, page("hidden"))],
        },
    ] {
        assert_eq!(save(projection), Err(ExportError::Unsupported));
    }
    assert_eq!(
        save(Projection::Jadawel {
            headers: vec![String::new(); 33],
            rows: vec![],
            rtl: false
        }),
        Err(ExportError::Limit)
    );
}
#[test]
fn only_explicit_shares_build_a_regional_request() {
    for destination in [Destination::Drive, Destination::Wathaeq, Destination::Sign] {
        let (en, ar) = destination.labels();
        assert!(en.is_ascii() && !ar.is_ascii());
        let share = SharePdf {
            destination,
            folder: ItemId(Uuid::from_u128(2)),
            reviewed_version: V,
        };
        let op = OperationId(Uuid::from_u128(3));
        let request = share_request(
            WorkspaceId(Uuid::from_u128(4)),
            ItemId(Uuid::from_u128(5)),
            V,
            op,
            share,
        )
        .unwrap();
        assert!(request
            .path
            .ends_with(&format!("/versions/{}/pdf-exports", V.0)));
        assert_eq!(request.idempotency_key, op);
        assert_eq!(request.body, share);
    }
}
