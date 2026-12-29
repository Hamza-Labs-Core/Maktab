//! Pixel ABI v1 as a host sees it: layout, single use of tickets, life of leases.

// Only to call the exported functions as C does.
#![allow(unsafe_code)]

mod support;

use maktab_mobile::budget::MemoryGovernor;
use maktab_mobile::pixels::{
    copy_rows, mk_acquire_v1, mk_discard_v1, mk_release_v1, premultiply, premultiply_channel,
    MkPixelsV1, PixelSlab, MK_BAD_ARGUMENT, MK_OK, MK_STALE, MK_UNKNOWN_LEASE,
};
use maktab_mobile::session::{MobileEvent, Viewport};
use maktab_mobile::{EngineKind, MobileError, MobileSession};
use maktab_protocol::mobile::{MemoryPool, MemoryProfile};
use std::mem::offset_of;
use std::sync::atomic::{AtomicUsize, Ordering};
use support::Host;

/// A ticket for the first tile of an open document.
fn ticket(session: &MobileSession, generation: u64) -> u64 {
    session
        .request_viewport(Viewport {
            surface: 0,
            zoom_milli: 500,
            x: 0,
            y: 0,
            width: 8,
            height: 8,
            generation,
            prefetch: false,
            held: Vec::new(),
        })
        .unwrap();
    loop {
        for event in session.poll_events(16, 1_000).unwrap() {
            if let MobileEvent::TileReady { ticket, .. } = event {
                return ticket;
            }
        }
    }
}

fn acquire(session: u64, ticket: u64) -> (i32, MkPixelsV1) {
    let mut out = MkPixelsV1::empty();
    // SAFETY: `out` is a live, writable descriptor that nothing else uses.
    let code = unsafe { mk_acquire_v1(session, ticket, &mut out) };
    (code, out)
}

#[test]
fn the_descriptor_is_laid_out_as_in_the_header() {
    assert_eq!(offset_of!(MkPixelsV1, version), 0);
    assert_eq!(offset_of!(MkPixelsV1, struct_size), 4);
    assert_eq!(offset_of!(MkPixelsV1, width), 8);
    assert_eq!(offset_of!(MkPixelsV1, height), 12);
    assert_eq!(offset_of!(MkPixelsV1, stride_bytes), 16);
    assert_eq!(offset_of!(MkPixelsV1, format), 20);
    assert_eq!(offset_of!(MkPixelsV1, byte_len), 24);
    assert_eq!(offset_of!(MkPixelsV1, lease_id), 32);
    assert_eq!(offset_of!(MkPixelsV1, data), 40);
    #[cfg(target_pointer_width = "64")]
    assert_eq!(size_of::<MkPixelsV1>(), 48);
    let header = include_str!("../include/mk_pixels.h");
    for name in [
        "mk_acquire_v1",
        "mk_discard_v1",
        "mk_release_v1",
        "MkPixelsV1",
    ] {
        assert!(header.contains(name), "{name}");
    }
}

#[test]
fn a_ticket_works_once_and_only_for_its_session() {
    let host = Host::new(true);
    let session = host.sample(EngineKind::Wathaeq, false);
    let ticket = ticket(&session, 1);
    assert_eq!(acquire(session.id() + 1000, ticket).0, MK_STALE);
    let (code, pixels) = acquire(session.id(), ticket);
    assert_eq!(code, MK_OK);
    assert_eq!((pixels.version, pixels.format), (1, 1));
    assert!(!pixels.data.is_null());
    let (code, again) = acquire(session.id(), ticket);
    assert_eq!(code, MK_STALE);
    assert!(again.data.is_null() && again.lease_id == 0);
    assert_eq!(mk_discard_v1(session.id(), ticket), MK_STALE);
    assert_eq!(mk_release_v1(pixels.lease_id), MK_OK);
    assert_eq!(mk_release_v1(pixels.lease_id), MK_UNKNOWN_LEASE);
}

#[test]
fn another_abi_version_is_refused_without_spending_the_ticket() {
    let host = Host::new(true);
    let session = host.sample(EngineKind::Wathaeq, false);
    let ticket = ticket(&session, 1);
    let mut out = MkPixelsV1::empty();
    out.version = 2;
    // SAFETY: as in `acquire`.
    let code = unsafe { mk_acquire_v1(session.id(), ticket, &mut out) };
    assert_eq!(code, MK_BAD_ARGUMENT);
    out = MkPixelsV1::empty();
    out.struct_size -= 8;
    // SAFETY: as in `acquire`.
    let code = unsafe { mk_acquire_v1(session.id(), ticket, &mut out) };
    assert_eq!(code, MK_BAD_ARGUMENT);
    // SAFETY: a null pointer is allowed and refused.
    let code = unsafe { mk_acquire_v1(session.id(), ticket, std::ptr::null_mut()) };
    assert_eq!(code, MK_BAD_ARGUMENT);
    assert_eq!(mk_discard_v1(session.id(), ticket), MK_OK);
}

#[test]
fn pixels_outlive_their_session_until_they_are_released() {
    let host = Host::new(true);
    let session = host.sample(EngineKind::Wathaeq, true);
    let first = ticket(&session, 1);
    let (_, pixels) = acquire(session.id(), first);
    let waiting = ticket(&session, 2);
    let id = session.id();
    session.close();
    session.close();
    assert_eq!(acquire(id, waiting).0, MK_STALE);
    // SAFETY: the lease is not released yet, so the core keeps these bytes alive.
    let bytes = unsafe { std::slice::from_raw_parts(pixels.data, pixels.byte_len as usize) };
    assert!(bytes.as_chunks::<4>().0.iter().all(|pixel| pixel[3] == 255));
    assert!(host.runtime.budget().tile_bytes >= pixels.byte_len);
    assert_eq!(mk_release_v1(pixels.lease_id), MK_OK);
    assert_eq!(host.runtime.budget().tile_bytes, 0);
}

#[test]
fn only_one_of_many_threads_gets_a_ticket() {
    let host = Host::new(true);
    let session = host.sample(EngineKind::Rosoom, false);
    for generation in 1..=20 {
        let ticket = ticket(&session, generation);
        let (won, released) = (AtomicUsize::new(0), AtomicUsize::new(0));
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    let (code, pixels) = acquire(session.id(), ticket);
                    if code == MK_OK {
                        won.fetch_add(1, Ordering::Relaxed);
                        // Two threads end the same lease. One of them does.
                        let lease = pixels.lease_id;
                        std::thread::scope(|scope| {
                            for _ in 0..2 {
                                scope.spawn(|| {
                                    if mk_release_v1(lease) == MK_OK {
                                        released.fetch_add(1, Ordering::Relaxed);
                                    }
                                });
                            }
                        });
                    }
                });
            }
        });
        assert_eq!(won.into_inner(), 1);
        assert_eq!(released.into_inner(), 1);
    }
}

#[test]
fn premultiplying_rounds_once_and_clears_what_is_invisible() {
    for alpha in 0..=255u8 {
        for channel in 0..=255u8 {
            let exact = (u32::from(channel) * u32::from(alpha) + 127) / 255;
            assert_eq!(u32::from(premultiply_channel(channel, alpha)), exact);
            assert!(premultiply_channel(channel, alpha) <= alpha);
        }
    }
    let mut pixels = [200, 100, 50, 0, 200, 100, 50, 128, 200, 100, 50, 255];
    premultiply(&mut pixels);
    assert_eq!(pixels, [0, 0, 0, 0, 100, 50, 25, 128, 200, 100, 50, 255]);
}

#[test]
fn rows_go_into_a_wider_bitmap_and_its_padding_is_cleared() {
    let source: Vec<u8> = (1..=16).collect();
    let mut target = [0xee; 12 * 2];
    copy_rows(&source, 8, 8, 2, &mut target, 12).unwrap();
    assert_eq!(target[..12], [1, 2, 3, 4, 5, 6, 7, 8, 0, 0, 0, 0]);
    assert_eq!(target[12..], [9, 10, 11, 12, 13, 14, 15, 16, 0, 0, 0, 0]);
    for (stride, rows) in [(4, 2), (12, 3)] {
        let refused = copy_rows(&source, 8, 8, rows, &mut target, stride);
        assert_eq!(refused, Err(MobileError::Unsupported));
    }
}

#[test]
fn a_slab_needs_a_permit_of_its_size() {
    let governor = MemoryGovernor::new(MemoryProfile::Viewer);
    let small = governor.reserve(MemoryPool::Tiles, 15).unwrap();
    assert!(PixelSlab::seal(vec![0; 16], 2, 2, small).is_err());
    let right = governor.reserve(MemoryPool::Tiles, 16).unwrap();
    let slab = PixelSlab::seal(vec![0; 16], 2, 2, right).unwrap();
    assert_eq!(governor.used(MemoryPool::Tiles), 16);
    drop(slab);
    assert_eq!(governor.used(MemoryPool::Tiles), 0);
}
