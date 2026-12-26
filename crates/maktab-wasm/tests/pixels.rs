//! Pixel conversion, frame credits and leases, and agreement between the bitmap and
//! copied straight RGBA8 paths.

mod support;

use maktab_protocol::web::frame::{
    Command, Envelope, FrameMeta, Op, PixelMode, Reply, Request, TextEdit, Viewport,
};
use maktab_protocol::web::pack::PackId;
use maktab_protocol::web::{WebEngine, WebErrorCode};
use maktab_wasm::dispatch::Payload;
use maktab_wasm::pixels::{
    checked_len, composite_over, into_straight_rgba8, to_straight_rgba8, unpremultiply, Surface,
};
use support::{base_pack, Harness};

const MAX_PX: u32 = 4 << 20;

fn surface(w: u32, h: u32, stride: u32, premultiplied: bool, data: Vec<u8>) -> Surface {
    Surface {
        w,
        h,
        stride,
        premultiplied,
        partial: false,
        data,
    }
}

fn paint(x: i32, y: i32, w: u32, h: u32, scale: u32) -> Request {
    Request::Paint(Viewport {
        x,
        y,
        w,
        h,
        scale,
        font_epoch: 1,
    })
}

fn insert(id: u8, text: &str) -> Request {
    Request::Apply(Op {
        id: [id; 16],
        command: Command::Text(TextEdit {
            block: 0,
            start: 0,
            end: 0,
            text: text.into(),
        }),
    })
}

fn frame(worker: &mut Harness, request: Request) -> (FrameMeta, Vec<u8>) {
    match worker.try_send(request, None) {
        Some((Reply::Frame(meta), Payload::Bytes(bytes))) => (meta, bytes),
        other => panic!("expected a straight RGBA8 frame, got {other:?}"),
    }
}

fn pixel(bytes: &[u8], w: u32, x: u32, y: u32) -> [u8; 4] {
    let at = ((y * w + x) * 4) as usize;
    bytes[at..at + 4].try_into().unwrap()
}

#[test]
fn opaque_translucent_and_alpha_zero_colours_convert_once() {
    assert_eq!(unpremultiply(0, 0), 0);
    assert_eq!(unpremultiply(200, 0), 0);
    for channel in [0u8, 1, 127, 254, 255] {
        assert_eq!(unpremultiply(channel, 255), channel);
    }
    assert_eq!(unpremultiply(64, 128), 128);
    assert_eq!(unpremultiply(128, 128), 255);
    assert_eq!(unpremultiply(1, 2), 128);
    // An invalid premultiplied channel above its alpha clamps instead of wrapping.
    assert_eq!(unpremultiply(200, 128), 255);
    assert_eq!(unpremultiply(255, 1), 255);

    let premultiplied = surface(
        3,
        1,
        12,
        true,
        vec![64, 0, 128, 128, 9, 9, 9, 0, 10, 20, 30, 255],
    );
    assert_eq!(
        to_straight_rgba8(&premultiplied, MAX_PX).unwrap(),
        [128, 0, 255, 128, 0, 0, 0, 0, 10, 20, 30, 255]
    );
    // Straight input skips the conversion but still zeroes colour under alpha zero.
    let straight = surface(
        3,
        1,
        12,
        false,
        vec![64, 0, 128, 128, 9, 9, 9, 0, 10, 20, 30, 255],
    );
    assert_eq!(
        to_straight_rgba8(&straight, MAX_PX).unwrap(),
        [64, 0, 128, 128, 0, 0, 0, 0, 10, 20, 30, 255]
    );
}

/// Every color channel with every alpha, and every geometry the other one is tested with.
#[test]
fn without_a_second_buffer_the_pixels_are_the_same() {
    let all: Vec<u8> = (0..=255u8)
        .flat_map(|alpha| (0..=255u8).flat_map(move |c| [c, c ^ 0x5A, 255 - c, alpha]))
        .collect();
    for premultiplied in [true, false] {
        let mut of = vec![surface(256, 256, 1024, premultiplied, all.clone())];
        for (w, h, stride, len) in [
            (1, 2, 8, 12),
            (2, 2, 8, 16),
            (2, 2, 8, 20),
            (2, 2, 7, 16),
            (2, 2, 8, 15),
            (2, 2, 12, 19),
            (2, 2, 12, 20),
            (0, 4, 16, 16),
            (4, 0, 16, 16),
            (65_536, 65_536, 16, 16),
        ] {
            of.push(surface(
                w,
                h,
                stride,
                premultiplied,
                all[3 * 1024..][..len].to_vec(),
            ));
        }
        for one in of {
            let expected = to_straight_rgba8(&one, MAX_PX);
            let what = (one.w, one.h, one.stride, one.data.len());
            assert!(into_straight_rgba8(one, MAX_PX) == expected, "{what:?}");
        }
    }
}

#[test]
fn stride_padding_is_dropped_and_bad_geometry_is_refused() {
    // Two rows of one pixel with four bytes of padding after the first row.
    let padded = surface(
        1,
        2,
        8,
        false,
        vec![1, 2, 3, 255, 0xEE, 0xEE, 0xEE, 0xEE, 4, 5, 6, 255],
    );
    assert_eq!(
        to_straight_rgba8(&padded, MAX_PX).unwrap(),
        [1, 2, 3, 255, 4, 5, 6, 255]
    );

    let opaque = |w, h, stride, len| surface(w, h, stride, false, vec![255; len]);
    assert_eq!(
        to_straight_rgba8(&opaque(2, 2, 7, 16), MAX_PX),
        Err(WebErrorCode::BadFrame)
    );
    assert_eq!(
        to_straight_rgba8(&opaque(2, 2, 8, 15), MAX_PX),
        Err(WebErrorCode::BadFrame)
    );
    assert_eq!(
        to_straight_rgba8(&opaque(2, 2, 12, 19), MAX_PX),
        Err(WebErrorCode::BadFrame)
    );
    assert!(to_straight_rgba8(&opaque(2, 2, 12, 20), MAX_PX).is_ok());
    for (w, h) in [(0, 4), (4, 0), (65_536, 65_536), (40_000, 40_000)] {
        assert_eq!(checked_len(w, h, MAX_PX), Err(WebErrorCode::Limit));
        assert_eq!(
            to_straight_rgba8(&opaque(w, h, 16, 16), MAX_PX),
            Err(WebErrorCode::Limit)
        );
    }
    assert_eq!(checked_len(2048, 2048, MAX_PX), Ok(16 << 20));
    assert_eq!(checked_len(2048, 2049, MAX_PX), Err(WebErrorCode::Limit));
    assert_eq!(checked_len(3, 2, 5), Err(WebErrorCode::Limit));
    assert_eq!(checked_len(3, 2, 6), Ok(24));
}

/// A bitmap stores premultiplied 8-bit colour and is drawn source-over. The fallback
/// puts straight colour directly. Over any opaque backdrop the two agree within one
/// channel value for every colour and alpha.
#[test]
fn bitmap_and_fallback_paths_agree_within_one_channel_value() {
    for backdrop in [0u8, 37, 255] {
        for alpha in 0..=255u32 {
            for channel in 0..=255u32 {
                let straight = [channel as u8, channel as u8, channel as u8, alpha as u8];
                let fallback = composite_over(&straight, [backdrop; 3])[0];
                let stored = (channel * alpha + 127) / 255;
                let bitmap = (stored * 255 + u32::from(backdrop) * (255 - alpha) + 127) / 255;
                assert!(
                    (i32::from(fallback) - bitmap as i32).abs() <= 1,
                    "channel {channel} alpha {alpha} over {backdrop}: {fallback} vs {bitmap}"
                );
            }
        }
    }
}

#[test]
fn the_same_frame_crosses_as_a_bitmap_or_as_copied_rgba() {
    let mut bitmap = Harness::new(WebEngine::Nosos);
    bitmap.dispatcher.set_bitmap_capable(true);
    let Reply::Ready(caps) = bitmap.hello(WebEngine::Nosos, true) else {
        panic!("handshake failed");
    };
    assert_eq!(caps.pixel, PixelMode::Bitmap);
    assert_eq!(bitmap.install(&base_pack()), Reply::Installed(PackId::Base));
    bitmap.send(Request::New { rtl: false }, None);
    bitmap.send(insert(1, "abc\nعربي"), None);

    let mut fallback = Harness::ready(WebEngine::Nosos);
    fallback.send(insert(1, "abc\nعربي"), None);

    let request = paint(0, 0, 816, 64, Viewport::UNIT_SCALE);
    let (meta, copied) = frame(&mut fallback, request.clone());
    assert_eq!(meta.mode, PixelMode::StraightRgba8);
    assert_eq!((meta.w, meta.h, meta.stride), (816, 64, 3264));
    assert_eq!(copied.len(), 816 * 64 * 4);

    let header = bitmap.envelope(request).encode().unwrap();
    let out = bitmap
        .dispatcher
        .handle(&header, maktab_wasm::dispatch::Inbound::None)
        .unwrap();
    let reply = Envelope::<Reply>::decode(&out.header).unwrap();
    let Reply::Frame(bitmap_meta) = reply.body else {
        panic!("no frame");
    };
    assert_eq!(bitmap_meta.mode, PixelMode::Bitmap);
    let Payload::Pixels { rgba, w, h } = &out.payload else {
        panic!("bitmap frames carry pixels for the worker canvas");
    };
    assert_eq!((*w, *h), (816, 64));
    // Both paths start from identical straight pixels.
    assert_eq!(rgba, &copied);
    let opaque_a = composite_over(rgba, [255; 3]);
    let opaque_b = composite_over(&copied, [255; 3]);
    assert!(opaque_a
        .iter()
        .zip(&opaque_b)
        .all(|(a, b)| a.abs_diff(*b) <= 1));

    // A live transfer failure resends the same frame, same lease, as copied RGBA8,
    // and the session stays on the fallback path.
    let lease = bitmap_meta.lease;
    let downgraded = bitmap.dispatcher.downgrade(out);
    let reply = Envelope::<Reply>::decode(&downgraded.header).unwrap();
    let Reply::Frame(meta) = reply.body else {
        panic!("no frame");
    };
    assert_eq!((meta.lease, meta.mode), (lease, PixelMode::StraightRgba8));
    assert_eq!(downgraded.payload, Payload::Bytes(copied));
    assert_eq!(bitmap.dispatcher.live_leases(), 1);
    assert_eq!(bitmap.try_send(Request::Release(lease), None), None);
    let (meta, _) = frame(&mut bitmap, paint(0, 0, 32, 32, Viewport::UNIT_SCALE));
    assert_eq!(meta.mode, PixelMode::StraightRgba8);
}

#[test]
fn text_direction_scale_and_scroll_place_ink_where_expected() {
    let white = [255, 255, 255, 255];
    let ink = [32, 32, 48, 255];
    let mut worker = Harness::ready(WebEngine::Nosos);
    worker.send(insert(1, "abc\nعربي"), None);

    let (_, bytes) = frame(&mut worker, paint(0, 0, 816, 64, Viewport::UNIT_SCALE));
    worker.try_send(Request::Release(1), None);
    // "abc" is three 8 px advances from the left margin.
    assert_eq!(pixel(&bytes, 816, 10, 15), ink);
    assert_eq!(pixel(&bytes, 816, 31, 15), ink);
    assert_eq!(pixel(&bytes, 816, 32, 15), white);
    assert_eq!(pixel(&bytes, 816, 700, 15), white);
    // The Arabic line is four 9 px advances ending at the right margin.
    assert_eq!(pixel(&bytes, 816, 800, 40), ink);
    assert_eq!(pixel(&bytes, 816, 772, 40), ink);
    assert_eq!(pixel(&bytes, 816, 771, 40), white);
    assert_eq!(pixel(&bytes, 816, 10, 40), white);
    // The translucent accent strip converts back to within one of its straight colour.
    let strip = pixel(&bytes, 816, 400, 1);
    for (got, want) in strip.iter().zip([37u8, 99, 235, 128]) {
        assert!(got.abs_diff(want) <= 1, "{strip:?}");
    }

    // Twice the scale doubles every device edge.
    let (_, doubled) = frame(&mut worker, paint(0, 0, 128, 64, 2 * Viewport::UNIT_SCALE));
    worker.try_send(Request::Release(2), None);
    assert_eq!(pixel(&doubled, 128, 20, 30), ink);
    assert_eq!(pixel(&doubled, 128, 63, 30), ink);
    assert_eq!(pixel(&doubled, 128, 64, 30), white);
    assert_eq!(pixel(&doubled, 128, 15, 30), white);

    // Scrolling by one line brings the second line to the first line's rows.
    let (meta, scrolled) = frame(&mut worker, paint(752, 24, 64, 32, Viewport::UNIT_SCALE));
    assert_eq!((meta.x, meta.y), (752, 24));
    assert_eq!(pixel(&scrolled, 64, 30, 15), ink);
    assert_eq!(pixel(&scrolled, 64, 10, 15), white);

    // Painting is deterministic.
    worker.try_send(Request::Release(3), None);
    let (_, again) = frame(&mut worker, paint(752, 24, 64, 32, Viewport::UNIT_SCALE));
    assert_eq!(scrolled, again);
}

#[test]
fn wathaeq_straight_output_skips_the_conversion() {
    let mut worker = Harness::ready(WebEngine::Wathaeq);
    let (_, bytes) = frame(&mut worker, paint(0, 0, 32, 16, Viewport::UNIT_SCALE));
    assert_eq!(pixel(&bytes, 32, 5, 1), [220, 38, 38, 128]);
    assert_eq!(pixel(&bytes, 32, 5, 8), [255, 255, 255, 255]);
}

#[test]
fn two_frame_credits_are_enforced_and_every_lease_returns_once() {
    let mut worker = Harness::ready(WebEngine::Jadawel);
    let view = paint(0, 0, 16, 16, Viewport::UNIT_SCALE);
    let (first, _) = frame(&mut worker, view.clone());
    let (second, _) = frame(&mut worker, view.clone());
    assert_ne!(first.lease, second.lease);
    assert_eq!(worker.dispatcher.live_leases(), 2);

    // No third frame until a lease comes back. The refusal is retryable.
    assert_eq!(
        worker.send(view.clone(), None),
        Reply::Failed {
            code: WebErrorCode::Conflict,
            retryable: true
        }
    );
    assert_eq!(worker.dispatcher.live_leases(), 2);
    assert_eq!(worker.try_send(Request::Release(first.lease), None), None);
    assert_eq!(worker.dispatcher.live_leases(), 1);
    // The same lease cannot be returned twice.
    assert_eq!(
        worker.send(Request::Release(first.lease), None),
        Reply::Failed {
            code: WebErrorCode::BadFrame,
            retryable: false
        }
    );
    assert_eq!(worker.dispatcher.live_leases(), 1);
    let (third, _) = frame(&mut worker, view);
    assert_ne!(third.lease, second.lease);

    // A surface above 4 MP is refused before anything is allocated.
    assert_eq!(
        worker.send(paint(0, 0, 2048, 2049, Viewport::UNIT_SCALE), None),
        Reply::Failed {
            code: WebErrorCode::Limit,
            retryable: false
        }
    );
    assert_eq!(worker.dispatcher.live_leases(), 2);
}

#[test]
fn no_frame_leaks_after_one_thousand_view_changes() {
    let mut worker = Harness::ready(WebEngine::Rosoom);
    let mut leases = std::collections::BTreeSet::new();
    for step in 0..1_000u32 {
        worker.view = step;
        let scale = Viewport::UNIT_SCALE + (step % 7) * 4096;
        let (meta, bytes) = frame(
            &mut worker,
            paint(
                step as i32 % 97,
                step as i32,
                24 + step % 9,
                16 + step % 5,
                scale,
            ),
        );
        assert_eq!(bytes.len() as u32, meta.stride * meta.h);
        assert!(leases.insert(meta.lease), "lease {} reused", meta.lease);
        assert!(worker.dispatcher.live_leases() <= 2);
        assert_eq!(worker.try_send(Request::Release(meta.lease), None), None);
        assert_eq!(worker.dispatcher.live_leases(), 0);
    }
    assert_eq!(leases.len(), 1_000);
}
