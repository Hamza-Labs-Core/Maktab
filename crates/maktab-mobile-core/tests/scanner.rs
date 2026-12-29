//! Ten photographs in one PDF: complete, upright, without a trace of who, where and when.

mod support;

use image::codecs::jpeg::JpegEncoder;
use image::{ExtendedColorType, ImageEncoder};
use maktab_mobile::scanner::{placement, sanitize_jpeg, ScanWriter};
use maktab_mobile::{EngineKind, MobileError};
use std::io::Cursor;
use support::{draw, settled, Host};

const RED: [u8; 3] = [220, 30, 30];
const GREEN: [u8; 3] = [30, 160, 60];
const BLUE: [u8; 3] = [30, 60, 210];
const YELLOW: [u8; 3] = [230, 200, 40];

/// A picture whose four quarters tell which way is up, with everything a phone adds to it.
fn photo(width: u32, height: u32, orientation: u8) -> Vec<u8> {
    let mut rgb = Vec::new();
    for y in 0..height {
        for x in 0..width {
            rgb.extend(match (y < height / 2, x < width / 2) {
                (true, true) => RED,
                (true, false) => GREEN,
                (false, true) => BLUE,
                (false, false) => YELLOW,
            });
        }
    }
    let mut plain = Vec::new();
    JpegEncoder::new_with_quality(&mut plain, 90)
        .write_image(&rgb, width, height, ExtendedColorType::Rgb8)
        .unwrap();
    let mut exif = b"Exif\0\0MM\0*\0\0\0\x08\0\x02".to_vec();
    exif.extend([0x01, 0x12, 0, 3, 0, 0, 0, 1, 0, orientation, 0, 0]);
    // A camera name: tag, ASCII, 4 bytes in place.
    exif.extend([0x01, 0x0f, 0, 2, 0, 0, 0, 4]);
    exif.extend(b"CAM\0\0\0\0\0");
    exif.extend(b"GPS 24.7136,46.6753 CANARY");
    let mut jpeg = plain[..2].to_vec();
    for (marker, body) in [(0xe1, exif.as_slice()), (0xfe, b"CANARY comment")] {
        jpeg.extend([0xff, marker]);
        jpeg.extend((body.len() as u16 + 2).to_be_bytes());
        jpeg.extend(body);
    }
    jpeg.extend(&plain[2..]);
    // Some cameras put a second picture behind the first.
    jpeg.extend(b"CANARY preview");
    jpeg
}

fn holds(bytes: &[u8], part: &[u8]) -> bool {
    bytes.windows(part.len()).any(|window| window == part)
}

#[test]
fn only_what_decodes_the_picture_is_kept() {
    let jpeg = photo(64, 48, 6);
    let mut clean = Vec::new();
    let info = sanitize_jpeg(&jpeg[..], jpeg.len() as u64, &mut clean).unwrap();
    assert_eq!((info.width, info.height, info.orientation), (64, 48, 6));
    for trace in [&b"CANARY"[..], b"Exif", b"GPS", b"CAM"] {
        assert!(holds(&jpeg, trace));
        assert!(!holds(&clean, trace));
    }
    let load = |bytes: &[u8]| {
        image::load_from_memory_with_format(bytes, image::ImageFormat::Jpeg)
            .unwrap()
            .to_rgb8()
    };
    assert_eq!(load(&clean), load(&photo(64, 48, 1)));
}

#[test]
fn damaged_pictures_are_refused_and_the_scan_goes_on() {
    let folder = tempfile::tempdir().unwrap();
    let mut scan = ScanWriter::begin(folder.path()).unwrap();
    let good = photo(64, 48, 1);
    let append = |scan: &mut ScanWriter, bytes: &[u8]| {
        scan.append(Cursor::new(bytes.to_vec()), bytes.len() as u64)
    };
    append(&mut scan, &good).unwrap();
    for cut in [0, 1, 2, 3, 40, 200, good.len() / 2] {
        assert!(append(&mut scan, &good[..cut]).is_err(), "{cut}");
    }
    let mut wrong = good.clone();
    wrong[0] = 0;
    assert_eq!(append(&mut scan, &wrong), Err(MobileError::Unsupported));
    // A header that claims more pixels than any camera has.
    let frame = good
        .windows(2)
        .position(|pair| pair == [0xff, 0xc0])
        .unwrap();
    let mut huge = good.clone();
    huge[frame + 5..frame + 9].fill(0xff);
    assert_eq!(append(&mut scan, &huge), Err(MobileError::BudgetExceeded));
    append(&mut scan, &good).unwrap();
    assert_eq!(scan.page_count(), 2);
    let target = folder.path().join("done");
    scan.finish(&target).unwrap();
    let pdf = std::fs::read(&target).unwrap();
    assert!(holds(&pdf, b"/Count 2"));
    assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 1);
}

#[test]
fn a_scan_that_is_given_up_leaves_nothing() {
    let folder = tempfile::tempdir().unwrap();
    let mut scan = ScanWriter::begin(folder.path()).unwrap();
    let page = photo(32, 32, 1);
    let length = page.len() as u64;
    scan.append(Cursor::new(page), length).unwrap();
    assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 1);
    drop(scan);
    assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 0);
    let empty = ScanWriter::begin(folder.path()).unwrap();
    assert!(empty.finish(&folder.path().join("done")).is_err());
    assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 0);
}

#[test]
fn a_finished_scan_never_replaces_a_file() {
    let folder = tempfile::tempdir().unwrap();
    let target = folder.path().join("done");
    std::fs::write(&target, b"already here").unwrap();
    let mut scan = ScanWriter::begin(folder.path()).unwrap();
    let page = photo(32, 32, 1);
    let length = page.len() as u64;
    scan.append(Cursor::new(page), length).unwrap();
    assert_eq!(scan.finish(&target), Err(MobileError::Stale));
    assert_eq!(std::fs::read(&target).unwrap(), b"already here");
}

/// The unit square must land inside the page, whatever the orientation.
#[test]
fn every_placement_fills_its_page() {
    for orientation in 1..=8 {
        let ([w, h], m) = placement(400, 300, orientation);
        assert_eq!(w > h, orientation < 5);
        let corners = [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)]
            .map(|(x, y)| (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5]));
        for (x, y) in [(0.0, 0.0), (w, 0.0), (0.0, h), (w, h)] {
            assert!(
                corners
                    .iter()
                    .any(|(a, b)| (a - x).abs() < 1e-6 && (b - y).abs() < 1e-6),
                "{orientation}"
            );
        }
    }
}

/// Undo what the camera did, for a check without the code under test: the colours that must
/// be at the top left, top right, bottom left and bottom right.
fn upright(orientation: u8) -> [[u8; 3]; 4] {
    match orientation {
        1 => [RED, GREEN, BLUE, YELLOW],
        2 => [GREEN, RED, YELLOW, BLUE],
        3 => [YELLOW, BLUE, GREEN, RED],
        4 => [BLUE, YELLOW, RED, GREEN],
        5 => [RED, BLUE, GREEN, YELLOW],
        6 => [BLUE, RED, YELLOW, GREEN],
        7 => [YELLOW, GREEN, BLUE, RED],
        _ => [GREEN, YELLOW, RED, BLUE],
    }
}

#[test]
fn ten_pages_come_out_in_order_and_the_right_way_up() {
    let host = Host::new(true);
    let orientations = [1, 2, 3, 4, 5, 6, 7, 8, 6, 1];
    let staged: Vec<String> = orientations
        .iter()
        .map(|orientation| host.stage(&photo(160, 120, *orientation)))
        .collect();
    let scan = host.runtime.export_camera_pdf(staged).unwrap();
    let pdf = host.staged(&scan.id);
    assert_eq!(pdf.len() as u64, scan.bytes);
    assert!(!holds(&pdf, b"CANARY") && !holds(&pdf, b"Exif"));
    assert!(!host.runtime.budget().scanner);
    let session = host.open_staged(&scan.id).unwrap();
    let info = settled(&session);
    assert_eq!(info.engine, EngineKind::Wathaeq);
    assert_eq!(info.surfaces.len(), orientations.len());
    for (page, orientation) in orientations.into_iter().enumerate() {
        let picture = draw(&session, page as u32, 250, (0, 0, 400, 400), 1);
        assert_eq!(picture.width > picture.height, orientation < 5);
        let (w, h) = (picture.width, picture.height);
        let quarters = [
            (w / 4, h / 4),
            (3 * w / 4, h / 4),
            (w / 4, 3 * h / 4),
            (3 * w / 4, 3 * h / 4),
        ];
        for ((x, y), expected) in quarters.into_iter().zip(upright(orientation)) {
            let pixel = picture.pixel(x, y);
            assert!(
                pixel.iter().zip(expected).all(|(a, b)| a.abs_diff(b) < 24),
                "page {page}: {pixel:?} is not {expected:?}"
            );
        }
    }
}

#[test]
fn a_scan_waits_for_the_viewer_and_gives_the_memory_back() {
    let host = Host::new(true);
    let session = host.sample(EngineKind::Rosoom, false);
    settled(&session);
    draw(&session, 0, 1_000, (0, 0, 300, 300), 1);
    let scan = host.runtime.begin_scan().unwrap();
    assert!(host.runtime.budget().scanner);
    assert_eq!(host.runtime.budget().tile_bytes, 0);
    let id = host.stage(&photo(64, 48, 6));
    let page = scan.append_page(id).unwrap();
    assert_eq!((page.number, page.width, page.height), (1, 48, 64));
    scan.cancel();
    assert_eq!(scan.finish().unwrap_err(), MobileError::Stale);
    assert!(!host.runtime.budget().scanner);
    draw(&session, 0, 1_000, (0, 0, 300, 300), 2);
}
