//! The life of requests: joined, replaced, cancelled, and never lost.

mod support;

use maktab_mobile::session::{MobileEvent, Viewport};
use maktab_mobile::tiles::TileKey;
use maktab_mobile::{EngineKind, MobileError, TrimLevel};
use maktab_protocol::mobile::MAX_COMPLETIONS;
use std::time::{Duration, Instant};
use support::{draw, settled, take, Host};

fn tile(col: u32, row: u32) -> TileKey {
    TileKey {
        surface: 0,
        zoom_milli: 2_000,
        col,
        row,
    }
}

fn view(generation: u64, x: u32) -> Viewport {
    Viewport {
        surface: 0,
        zoom_milli: 2_000,
        x,
        y: 0,
        width: 600,
        height: 600,
        generation,
        prefetch: true,
        held: Vec::new(),
    }
}

#[test]
fn an_older_view_is_stale_and_none_of_its_tiles_arrive() {
    let host = Host::new(true);
    let session = host.sample(EngineKind::Wathaeq, false);
    settled(&session);
    session.request_viewport(view(5, 0)).unwrap();
    session.request_viewport(view(6, 300)).unwrap();
    assert_eq!(
        session.request_viewport(view(5, 0)).unwrap_err(),
        MobileError::Stale
    );
    assert_eq!(
        session.request_tile(tile(0, 0), 4, 0).unwrap_err(),
        MobileError::Stale
    );
    let plan = session.request_viewport(view(7, 300)).unwrap();
    let mut missing: Vec<TileKey> = plan.tiles.iter().map(|tile| tile.tile).collect();
    let until = Instant::now() + Duration::from_secs(60);
    while !missing.is_empty() {
        assert!(Instant::now() < until);
        for event in session.poll_events(16, 1_000).unwrap() {
            if let MobileEvent::TileReady {
                tile,
                generation,
                ticket,
                ..
            } = event
            {
                assert_eq!(generation, 7);
                let at = missing.iter().position(|key| *key == tile);
                missing.swap_remove(at.expect("each tile comes once"));
                take(session.id(), ticket);
            }
        }
    }
    assert!(session.poll_events(16, 50).unwrap().is_empty());
}

#[test]
fn a_host_that_does_not_poll_stops_the_worker() {
    let host = Host::new(true);
    let session = host.sample(EngineKind::Rosoom, true);
    let info = settled(&session);
    let mut asked = 0;
    for zoom in 0..30 {
        let key = TileKey {
            surface: 0,
            zoom_milli: 1_000.min(info.surfaces[0].max_zoom_milli) - zoom,
            col: 0,
            row: 0,
        };
        asked += u32::from(session.request_tile(key, 1, zoom).is_ok());
    }
    assert_eq!(asked, 30);
    std::thread::sleep(Duration::from_millis(1_500));
    let first = session.poll_events(64, 0).unwrap();
    assert!(first.len() <= MAX_COMPLETIONS);
    let mut seen = first.len() as u32;
    let until = Instant::now() + Duration::from_secs(60);
    while seen < asked {
        assert!(Instant::now() < until, "{seen} of {asked}");
        seen += session.poll_events(64, 1_000).unwrap().len() as u32;
    }
}

#[test]
fn equal_requests_share_a_job_and_a_cancelled_one_is_silent() {
    let host = Host::new(true);
    let session = host.sample(EngineKind::Wathaeq, true);
    settled(&session);
    // Something to do, so that the others wait.
    let mut missing: Vec<u64> = (0..3)
        .map(|col| session.request_tile(tile(col, 3), 1, 0).unwrap())
        .collect();
    let one = session.request_tile(tile(1, 1), 1, 9).unwrap();
    let two = session.request_tile(tile(1, 1), 1, 9).unwrap();
    let cancelled = session.request_tile(tile(2, 1), 1, 10).unwrap();
    let silent = session.cancel_job(cancelled);
    assert_eq!(one, two);
    missing.push(one);
    if !silent {
        // The worker had it already.
        missing.push(cancelled);
    }
    let until = Instant::now() + Duration::from_secs(60);
    while !missing.is_empty() {
        assert!(Instant::now() < until, "{missing:?}");
        for event in session.poll_events(16, 1_000).unwrap() {
            if let MobileEvent::TileReady { job_id, .. } = event {
                let at = missing.iter().position(|job| *job == job_id);
                missing.swap_remove(at.expect("only what was asked for, and once"));
            }
        }
    }
    assert!(session.poll_events(16, 50).unwrap().is_empty());
    assert!(!session.cancel_job(cancelled));
}

#[test]
fn wrong_requests_are_told_apart() {
    let host = Host::new(true);
    let session = host.sample(EngineKind::Shara2e7, false);
    settled(&session);
    let ask = |key| session.request_tile(key, 1, 0).unwrap_err();
    let good = tile(0, 0);
    assert_eq!(
        ask(TileKey {
            surface: 999,
            ..good
        }),
        MobileError::Stale
    );
    assert_eq!(ask(TileKey { col: 999, ..good }), MobileError::Unsupported);
    assert_eq!(
        ask(TileKey {
            zoom_milli: 1,
            ..good
        }),
        MobileError::Unsupported
    );
    assert_eq!(
        ask(TileKey {
            zoom_milli: 1_000_000,
            ..good
        }),
        MobileError::BudgetExceeded
    );
    session.close();
    assert_eq!(ask(good), MobileError::Stale);
    assert_eq!(session.poll_events(1, 0).unwrap_err(), MobileError::Stale);
    assert!(session.export_document().is_err());
}

#[test]
fn closing_ends_a_wait_and_a_render_at_once() {
    let host = Host::new(false);
    let session = host.sample(EngineKind::Nosos, true);
    session.request_viewport(view(1, 0)).unwrap();
    std::thread::scope(|scope| {
        let waiting = scope.spawn(|| {
            // Ends with an error, not after its thousand milliseconds for ever.
            while session.poll_events(16, 1_000).is_ok() {}
        });
        std::thread::sleep(Duration::from_millis(30));
        session.close();
        waiting.join().unwrap();
    });
    assert_eq!(host.runtime.budget().model_bytes, 0);
    assert_eq!(host.runtime.budget().tile_bytes, 0);
}

#[test]
fn trimmed_memory_comes_back_as_the_same_picture() {
    let host = Host::new(true);
    let session = host.sample(EngineKind::Jadawel, false);
    settled(&session);
    let before = draw(&session, 0, 1_000, (0, 0, 500, 500), 1);
    assert!(host.runtime.budget().tile_bytes > 0);
    host.runtime.trim_memory(TrimLevel::Critical);
    assert_eq!(host.runtime.budget().tile_bytes, 0);
    let after = draw(&session, 0, 1_000, (0, 0, 500, 500), 2);
    assert!(before.rgba == after.rgba);
}

#[test]
fn requests_from_many_threads_leave_nothing_behind() {
    let host = Host::new(true);
    let session = host.sample(EngineKind::Rosoom, false);
    settled(&session);
    std::thread::scope(|scope| {
        for thread in 0..4u32 {
            let session = &session;
            scope.spawn(move || {
                for step in 0..60u32 {
                    let generation = u64::from(step);
                    let _plan = session.request_viewport(view(generation, (thread * step) % 400));
                    for event in session.poll_events(4, 5).unwrap() {
                        if let MobileEvent::TileReady { ticket, .. } = event {
                            if step % 2 == 0 {
                                maktab_mobile::pixels::mk_discard_v1(session.id(), ticket);
                            } else {
                                take_if_current(session.id(), ticket);
                            }
                        }
                    }
                }
            });
        }
    });
    session.close();
    assert_eq!(host.runtime.budget().tile_bytes, 0);
}

/// Another thread may have moved the view on, but a ticket that was polled stays good.
fn take_if_current(session: u64, ticket: u64) {
    let picture = take(session, ticket);
    assert!(picture.width <= 256 && picture.height <= 256);
}
