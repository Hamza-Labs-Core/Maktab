//! No order of requests can take more than the ceiling.

use maktab_mobile::budget::{MemoryGovernor, Permit};
use maktab_mobile::scheduler::{Cancel, JobQueue, Wanted};
use maktab_mobile::tiles::{plan_viewport, tile_rect, PixelRect, TileKey, PREFETCH};
use maktab_mobile::MobileError;
use maktab_protocol::mobile::{
    MemoryPool, MemoryProfile, HOST_CEILING_BYTES, MAX_QUEUED_JOBS, MIB,
};

#[test]
fn many_threads_never_pass_the_ceiling() {
    let governor = MemoryGovernor::new(MemoryProfile::Viewer);
    std::thread::scope(|scope| {
        for seed in 0..8u64 {
            let governor = governor.clone();
            scope.spawn(move || {
                let pools = [
                    MemoryPool::Model,
                    MemoryPool::Tiles,
                    MemoryPool::Scratch,
                    MemoryPool::Io,
                ];
                let mut held: Vec<Permit> = Vec::new();
                let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
                for _ in 0..2_000 {
                    state ^= state << 13;
                    state ^= state >> 7;
                    state ^= state << 17;
                    let pool = pools[(state % 4) as usize];
                    match governor.reserve(pool, (state >> 8) % (6 * MIB)) {
                        Ok(permit) => held.push(permit),
                        Err(error) => assert_eq!(error, MobileError::BudgetExceeded),
                    }
                    if state % 3 == 0 && !held.is_empty() {
                        held.swap_remove((state >> 16) as usize % held.len());
                    }
                    assert!(governor.report().committed_bytes <= HOST_CEILING_BYTES);
                }
            });
        }
    });
    let report = governor.report();
    assert!(report.peak_bytes <= HOST_CEILING_BYTES - 16 * MIB);
    assert_eq!(
        report.model_bytes + report.tile_bytes + report.scratch_bytes,
        0
    );
}

#[test]
fn the_scanner_starts_only_after_the_viewer_has_left() {
    let governor = MemoryGovernor::new(MemoryProfile::Viewer);
    let tile = governor.reserve(MemoryPool::Tiles, MIB).unwrap();
    assert_eq!(
        governor.switch(MemoryProfile::Scanner),
        Err(MobileError::BudgetExceeded)
    );
    drop(tile);
    governor.switch(MemoryProfile::Scanner).unwrap();
    assert!(governor.reserve(MemoryPool::Tiles, 1).is_err());
    let frame = governor.reserve(MemoryPool::Scratch, 88 * MIB).unwrap();
    // The viewer has no room for a frame of the camera.
    assert!(governor.switch(MemoryProfile::Viewer).is_err());
    drop(frame);
    governor.switch(MemoryProfile::Viewer).unwrap();
}

#[test]
fn every_profile_adds_up_to_its_ceiling() {
    for profile in [
        MemoryProfile::Viewer,
        MemoryProfile::Scanner,
        MemoryProfile::ShareExtension,
    ] {
        let sum: u64 = MemoryPool::ALL
            .iter()
            .map(|pool| profile.pool_bytes(*pool))
            .sum();
        assert_eq!(sum, profile.ceiling_bytes());
    }
}

fn wanted(col: u32, priority: u32) -> Wanted {
    let key = TileKey {
        surface: 0,
        zoom_milli: 1_000,
        col,
        row: 0,
    };
    let size = (512 * 100, 512);
    Wanted {
        key,
        rect: tile_rect(size, 512, col, 0).unwrap(),
        size,
        generation: 1,
        priority,
    }
}

#[test]
fn the_queue_merges_equal_tiles_and_gives_up_the_least_useful() {
    let mut queue = JobQueue::default();
    let (first, _) = queue.push(wanted(0, 50)).unwrap();
    let (same, _) = queue.push(wanted(0, 10)).unwrap();
    assert_eq!(first, same);
    assert_eq!(queue.cancel(first), Cancel::Shared);
    assert_eq!(queue.cancel(first), Cancel::Removed);
    assert_eq!(queue.cancel(first), Cancel::Unknown);
    for col in 0..MAX_QUEUED_JOBS as u32 {
        queue.push(wanted(col, 100 + col)).unwrap();
    }
    assert_eq!(
        queue.push(wanted(90, 500)).unwrap_err(),
        MobileError::BudgetExceeded
    );
    let (_, out) = queue.push(wanted(91, 1)).unwrap();
    assert_eq!(out.unwrap().key.col, MAX_QUEUED_JOBS as u32 - 1);
    assert_eq!(queue.len(), MAX_QUEUED_JOBS);
    let order: Vec<u32> = std::iter::from_fn(|| queue.pop())
        .map(|job| job.priority)
        .collect();
    assert!(order.windows(2).all(|pair| pair[0] <= pair[1]));
    assert_eq!(order[0], 1);
}

#[test]
fn a_view_asks_for_its_centre_first_and_covers_itself() {
    let surface = (2_000, 3_000);
    let view = PixelRect {
        x: 300,
        y: 700,
        width: 1_080,
        height: 1_600,
    };
    let plan = plan_viewport(0, 1_000, surface, 512, view, true);
    let visible: Vec<_> = plan
        .iter()
        .filter(|tile| tile.priority < PREFETCH)
        .collect();
    for (x, y) in [
        (300, 700),
        (1_379, 700),
        (300, 2_299),
        (1_379, 2_299),
        (840, 1_500),
    ] {
        assert!(visible.iter().any(|tile| {
            (tile.rect.x..tile.rect.x + tile.rect.width).contains(&x)
                && (tile.rect.y..tile.rect.y + tile.rect.height).contains(&y)
        }));
    }
    let first = plan[0].rect;
    assert!((first.x..first.x + first.width).contains(&840));
    assert!((first.y..first.y + first.height).contains(&1_500));
    let ring = plan
        .iter()
        .position(|tile| tile.priority >= PREFETCH)
        .unwrap();
    assert!(plan[ring..].iter().all(|tile| tile.priority >= PREFETCH));
    assert!(plan
        .iter()
        .all(|tile| tile.rect.x + tile.rect.width <= 2_000
            && tile.rect.y + tile.rect.height <= 3_000));
}
