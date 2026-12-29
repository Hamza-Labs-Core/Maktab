//! Real tiles of all five engines, in both languages, from the documents inside the app.

mod support;

use maktab_mobile::session::MobileEvent;
use maktab_mobile::{EngineKind, FailureCode, MobileError};
use maktab_protocol::mobile::{HOST_CEILING_BYTES, MIB};
use support::{draw, settled, Host, Picture};

/// Part of a page that has content in every sample, across several tiles of both sizes.
const VIEW: (u32, u32, u32, u32) = (0, 0, 1_100, 1_100);

/// Pixels in which two pictures differ by more than `tolerance`.
fn differing(one: &Picture, two: &Picture, tolerance: u8) -> usize {
    assert_eq!((one.width, one.height), (two.width, two.height));
    one.rgba
        .as_chunks::<4>()
        .0
        .iter()
        .zip(two.rgba.as_chunks::<4>().0)
        .filter(|(a, b)| a.iter().zip(*b).any(|(a, b)| a.abs_diff(*b) > tolerance))
        .count()
}

/// Large and small tiles have their edges in different places. If a letter or a line were cut,
/// moved or drawn twice at an edge, the two pictures would not be the same.
fn no_seams(engine: EngineKind, arabic: bool, tolerance: u8, allowed: usize) {
    let mut pictures = Vec::new();
    for low_memory in [false, true] {
        let host = Host::new(low_memory);
        let session = host.sample(engine, arabic);
        let info = settled(&session);
        assert_eq!(info.engine, engine);
        assert!(!info.partial, "{engine:?} left something out");
        // A zoom that puts tile edges between whole units.
        let zoom = 1_375.min(info.surfaces[0].max_zoom_milli);
        let picture = draw(&session, 0, zoom, VIEW, 1);
        assert!(picture.ink() > 2_000, "{engine:?} is almost empty");
        assert!(picture
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .all(|pixel| pixel[3] == 255));
        let report = host.runtime.budget();
        assert!(report.peak_bytes <= HOST_CEILING_BYTES);
        assert!(report.tile_bytes <= 32 * MIB);
        assert_eq!(report.scratch_bytes, 0);
        pictures.push(picture);
    }
    let different = differing(&pictures[0], &pictures[1], tolerance);
    assert!(
        different <= allowed,
        "{engine:?} arabic={arabic}: {different} pixels differ"
    );
}

#[test]
fn pdf_tiles_have_no_seams() {
    no_seams(EngineKind::Wathaeq, false, 2, 0);
    no_seams(EngineKind::Wathaeq, true, 2, 0);
}

#[test]
fn word_tiles_have_no_seams() {
    no_seams(EngineKind::Nosos, false, 8, 40);
    no_seams(EngineKind::Nosos, true, 8, 40);
}

#[test]
fn sheet_tiles_have_no_seams() {
    no_seams(EngineKind::Jadawel, false, 8, 40);
    no_seams(EngineKind::Jadawel, true, 8, 40);
}

#[test]
fn slide_tiles_have_no_seams() {
    no_seams(EngineKind::Shara2e7, false, 8, 40);
    no_seams(EngineKind::Shara2e7, true, 8, 40);
}

#[test]
fn diagram_tiles_have_no_seams() {
    no_seams(EngineKind::Rosoom, false, 8, 40);
    no_seams(EngineKind::Rosoom, true, 8, 40);
}

#[test]
fn every_surface_of_every_sample_can_be_drawn_small() {
    let host = Host::new(true);
    for engine in EngineKind::ALL {
        for arabic in [false, true] {
            let session = host.sample(engine, arabic);
            let info = settled(&session);
            for (surface, known) in info.surfaces.iter().enumerate() {
                let zoom = 100;
                assert!(known.max_zoom_milli >= 1_000);
                let picture = draw(&session, surface as u32, zoom, (0, 0, 200, 200), 1);
                assert!(picture.width > 0 && picture.height > 0);
            }
            session.close();
        }
    }
    assert_eq!(host.runtime.budget().tile_bytes, 0);
    assert_eq!(host.runtime.budget().model_bytes, 0);
}

#[test]
fn an_arabic_sheet_starts_at_its_physical_right() {
    let host = Host::new(true);
    let session = host.sample(EngineKind::Jadawel, true);
    let info = settled(&session);
    assert!(info.surfaces[0].rtl && info.surfaces[0].sheet);
}

#[test]
fn other_files_are_refused_by_their_content() {
    let host = Host::new(true);
    for bytes in [&b"hello"[..], b"%PDF-1.7 and nothing else", b"PK\x03\x04"] {
        let id = host.stage(bytes);
        assert_eq!(host.open_staged(&id).unwrap_err(), MobileError::Unsupported);
    }
    assert_eq!(
        host.open_staged("nothing-is-called-this").unwrap_err(),
        MobileError::PermissionLost
    );
    assert_eq!(
        host.open_staged("../state/journals").unwrap_err(),
        MobileError::Unsupported
    );
    assert_eq!(host.runtime.budget().model_bytes, 0);
}

#[test]
fn an_unchanged_document_is_exported_byte_for_byte() {
    let host = Host::new(true);
    for engine in EngineKind::ALL {
        let original = maktab_mobile::demo::bytes(engine, true);
        let session = host.open_staged(&host.stage(original)).unwrap();
        let copy = session.export_document().unwrap();
        assert_eq!(host.staged(&copy.id), original);
        assert_eq!(copy.bytes, original.len() as u64);
    }
}

/// Tiles that a screen never gives back must not take the memory of the process.
#[test]
fn a_host_that_keeps_its_tiles_is_refused_more() {
    let host = Host::new(false);
    let session = host.sample(EngineKind::Rosoom, false);
    let info = settled(&session);
    let mut refused = false;
    let mut held = 0;
    for zoom in (1_000..=info.surfaces[0].max_zoom_milli.min(4_000)).step_by(37) {
        let Ok(_job) = session.request_tile(
            maktab_mobile::tiles::TileKey {
                surface: 0,
                zoom_milli: zoom,
                col: 0,
                row: 0,
            },
            1,
            0,
        ) else {
            continue;
        };
        match session.poll_events(1, 1_000).unwrap().first() {
            // The ticket is neither used nor given back.
            Some(MobileEvent::TileReady { .. }) => held += 1,
            Some(MobileEvent::TileFailed { error, .. }) => {
                assert_eq!(*error, FailureCode::BudgetExceeded);
                refused = true;
                break;
            }
            _ => {}
        }
    }
    assert!(refused, "{held} tiles are held");
    assert!(host.runtime.budget().peak_bytes <= HOST_CEILING_BYTES);
}
