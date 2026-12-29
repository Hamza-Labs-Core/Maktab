//! Unit tests for Wathaeq PDF bounded region tiling, invertible transforms,
//! seam-free tile stitching, preflight limits, link sanitization, ObjStm/XRef streams
//! and Arabic search via upstream `wathaeq-core` + `wathaeq-render`.
#![cfg(not(target_arch = "wasm32"))]

#[path = "support/pdf_fixtures.rs"]
mod pdf_fixtures;
mod support;

use maktab_protocol::web::pdf::{
    sanitize_safe_external_link, CropKey, LinkKind, PartialReason, PdfSearchQuery, RegionPx,
    TILE_SIZE_PX,
};
use maktab_protocol::web::{LocalFormat, WebErrorCode};
use maktab_wasm::dispatch::EngineSession;
use maktab_wasm::wathaeq::tiles::{
    render_whole_page_reference, PageTransform, RegionRenderer, RenderOptions,
    WathaeqRegionRenderer,
};
use maktab_wasm::wathaeq::{web_wathaeq_limits, WathaeqSession};
use pdf_fixtures::{
    ascii_text_ops, build_flate_pdf, build_objstm_xrefstm_pdf, unicode_text_ops, PageSpec,
};
use std::sync::atomic::{AtomicBool, Ordering};
use wathaeq_core::Document;

#[test]
fn inverse_transforms_round_trip_across_crops_fractional_zoom_rotations_and_dpr() {
    let crops = [
        CropKey::from_points(0.0, 0.0, 612.0, 792.0).unwrap(),
        CropKey::from_points(36.0, 72.0, 648.0, 864.0).unwrap(),
        CropKey::from_points(-42.5, -18.25, 357.5, 581.75).unwrap(),
        CropKey::from_points(12.75, 24.5, 212.75, 324.5).unwrap(),
    ];
    let zooms = [0.5f64, 0.75, 1.0, 1.25, 1.3333, 2.5, 3.75];
    let dprs = [1.0f64, 2.0, 3.0];
    let rotations = [0u16, 90, 180, 270];

    for crop in crops {
        for &init_rot in &rotations {
            for &org_rot in &rotations {
                for &view_rot in &rotations {
                    for &zoom in &zooms {
                        for &dpr in &dprs {
                            let tr =
                                PageTransform::new(crop, init_rot, org_rot, view_rot, zoom * dpr)
                                    .unwrap();
                            assert_eq!(tr.total_rotation, (init_rot + org_rot + view_rot) % 360);
                            for &(fx, fy) in &[
                                (0.0, 0.0),
                                (1.0, 1.0),
                                (0.25, 0.75),
                                (0.618, 0.382),
                                (0.99, 0.01),
                            ] {
                                let px = crop.x0_pt() + fx * crop.width_pt();
                                let py = crop.y0_pt() + fy * crop.height_pt();
                                let (dx, dy) = tr.pdf_to_device(px, py);
                                let (rx, ry) = tr.device_to_pdf(dx, dy);
                                assert!(
                                    (rx - px).abs() < 1e-6 && (ry - py).abs() < 1e-6,
                                    "round-trip mismatch for rot={} scale={}",
                                    tr.total_rotation,
                                    tr.scale
                                );
                            }
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn stitched_tiles_match_whole_page_reference_across_flate_pdf_and_rotations() {
    let content = format!(
        "0.1 0.3 0.8 rg 36 48 180 90 re f 0.9 0.2 0.1 RG 2 w 60 160 140 70 re S {}",
        ascii_text_ops(50.0, 260.0, 16.0, "Seam Check")
    );
    let pdf_bytes = build_flate_pdf(
        &[PageSpec {
            extra_dict: "/MediaBox [0 0 320 400] /CropBox [20 30 300 370] /Rotate 90",
            extra_resources: "",
            content,
            inherit_media_box: true,
        }],
        "",
        &[],
        "",
        "",
    );
    let doc = Document::open(pdf_bytes, web_wathaeq_limits()).unwrap();
    let renderer = WathaeqRegionRenderer;
    let cancel = AtomicBool::new(false);

    for organizer_rotation in [0u16, 90, 180, 270] {
        for view_rotation in [0u16, 90] {
            let options = RenderOptions {
                organizer_rotation,
                view_rotation,
                ..RenderOptions::default()
            };
            let scale = 1.5f32;
            let reference = render_whole_page_reference(&doc, 0, scale, options).unwrap();
            let mut stitched = vec![0u8; reference.rgba.len()];
            let tile_step = 128u32;

            let mut top = 0u32;
            while top < reference.height {
                let h = tile_step.min(reference.height - top);
                let mut left = 0u32;
                while left < reference.width {
                    let w = tile_step.min(reference.width - left);
                    let tile = renderer
                        .render_region_checked(
                            &doc,
                            0,
                            scale,
                            options,
                            RegionPx {
                                left,
                                top,
                                width: w,
                                height: h,
                                bleed: 1,
                            },
                            &cancel,
                        )
                        .unwrap();
                    assert_eq!((tile.width, tile.height), (w, h));
                    let dst_stride = reference.width as usize * 4;
                    let src_stride = tile.stride as usize;
                    for row in 0..h as usize {
                        let dst = (top as usize + row) * dst_stride + left as usize * 4;
                        let src = row * src_stride;
                        stitched[dst..dst + src_stride]
                            .copy_from_slice(&tile.rgba[src..src + src_stride]);
                    }
                    left += w;
                }
                top += h;
            }
            let max_diff = stitched
                .iter()
                .zip(reference.rgba.iter())
                .map(|(&a, &b)| a.abs_diff(b))
                .max()
                .unwrap_or(0);
            assert!(
                max_diff <= 1,
                "stitched seam mismatch (max_diff={max_diff}) at org={organizer_rotation} view={view_rotation}"
            );
        }
    }
}

#[test]
fn thirty_two_megapixel_page_renders_bounded_512px_tiles_without_full_surface() {
    // 8000 x 4000 = 32,000,000 pixels (32 MP) at 1x zoom.
    let pdf_bytes = build_flate_pdf(
        &[PageSpec {
            extra_dict: "/MediaBox [0 0 8000 4000]",
            extra_resources: "",
            content: "0.2 0.5 0.3 rg 100 100 7800 3800 re f".to_owned(),
            inherit_media_box: true,
        }],
        "",
        &[],
        "",
        "",
    );
    let doc = Document::open(pdf_bytes, web_wathaeq_limits()).unwrap();
    let renderer = WathaeqRegionRenderer;
    let cancel = AtomicBool::new(false);

    let max_tile_scratch = (TILE_SIZE_PX as usize + 2) * (TILE_SIZE_PX as usize + 2) * 4;
    for &(left, top) in &[(0, 0), (3584, 1536), (7680, 3584)] {
        let tile = renderer
            .render_region_checked(
                &doc,
                0,
                1.0,
                RenderOptions::default(),
                RegionPx {
                    left,
                    top,
                    width: TILE_SIZE_PX,
                    height: TILE_SIZE_PX,
                    bleed: 1,
                },
                &cancel,
            )
            .unwrap();
        assert!(tile.width <= TILE_SIZE_PX && tile.height <= TILE_SIZE_PX);
        assert!(
            tile.scratch_alloc_bytes <= max_tile_scratch,
            "tile scratch {} exceeded 512px+bleed ceiling {}",
            tile.scratch_alloc_bytes,
            max_tile_scratch
        );
        assert_eq!(tile.rgba.len(), (tile.width * tile.height * 4) as usize);
    }

    // Whole-page reference helper rejects > 1 MP pages outright.
    assert_eq!(
        render_whole_page_reference(&doc, 0, 1.0, RenderOptions::default()),
        Err(WebErrorCode::Limit)
    );
}

/// Idle stand-ins can make room for later pages. Copies being drawn count towards
/// the 64 MiB total, and no one copy can take more than half of that.
#[test]
fn copies_of_pages_with_too_large_pictures_stay_within_64_mib() {
    use maktab_protocol::web::frame::Viewport;
    use maktab_protocol::web::pdf::{PdfTileRequest, TileKey};
    use maktab_protocol::web::WebEngine;

    const PAGES: usize = 12;
    const SIDE: usize = 2_800;
    let limits = web_wathaeq_limits();
    assert_eq!(limits.max_stand_in_bytes, 64 * 1024 * 1024);
    let room = limits.max_stand_in_bytes / (SIDE * SIDE);
    assert_eq!(room, 8);

    let image = |side: usize, data: &[u8]| {
        let mut object = format!(
            "<< /Type /XObject /Subtype /Image /Width {side} /Height {side} /ColorSpace /DeviceGray /BitsPerComponent 8 /Length {} >>\nstream\n",
            data.len()
        )
        .into_bytes();
        object.extend_from_slice(data);
        object.extend_from_slice(b"\nendstream");
        object
    };
    let page = || PageSpec {
        extra_dict: "",
        extra_resources: "/XObject << /Im0 60 0 R /Im1 61 0 R >>",
        content: "0.9 0.1 0.1 rg 0 0 612 792 re f q 100 0 0 100 0 692 cm /Im0 Do Q \
                  q 1 0 0 1 300 300 cm /Im1 Do Q"
            .to_owned(),
        inherit_media_box: false,
    };
    let mut pages: Vec<_> = (0..PAGES).map(|_| page()).collect();
    // The last page would keep five distinct, individually valid image streams.
    // One giant stream would hit the 16 MiB stream cap before the copy budget.
    let bytes = SIDE * SIDE;
    assert!(bytes < limits.max_stream_bytes && bytes < limits.max_image_pixels);
    assert!(5 * bytes > limits.max_stand_in_bytes / 2);
    assert!(5 * bytes < limits.max_total_decompressed_bytes);
    let mut large = page();
    large.extra_resources =
        "/XObject << /Im0 60 0 R /Im1 61 0 R /Im2 62 0 R /Im3 63 0 R /Im4 64 0 R /Im5 65 0 R >>";
    large
        .content
        .push_str(" q 1 0 0 1 310 300 cm /Im2 Do /Im3 Do /Im4 Do /Im5 Do Q");
    pages.push(large);
    let mut images = vec![(60, image(60_000, b"1234"))];
    for id in 61..=65 {
        images.push((id, image(SIDE, &vec![id as u8; bytes])));
    }
    let pdf = build_flate_pdf(&pages, "", &images, "", "");
    drop(images);

    let mut sess = WathaeqSession::new();
    sess.open(LocalFormat::Pdf, &pdf).unwrap();
    let summary = sess.pdf_inspect().unwrap();
    assert!(summary.partial_reasons.contains(&PartialReason::ImageLimit));
    let fonts = maktab_wasm::fonts::FontStore::new();
    let surface_limits = maktab_wasm::limits::Limits::for_engine(WebEngine::Wathaeq);
    assert_eq!(summary.pages.len(), PAGES + 1);
    // On a second pass, even the pages evicted on the first pass draw again.
    for _ in 0..2 {
        let mut drawn = Vec::new();
        for page in &summary.pages {
            let request = PdfTileRequest {
                key: TileKey {
                    slot: page.slot,
                    rev: 0,
                    scale_q: Viewport::UNIT_SCALE,
                    rotation: page.effective_rotation(),
                    crop: page.crop,
                    x: 0,
                    y: 0,
                    options: 0,
                    font_epoch: 1,
                },
                region: RegionPx {
                    left: 0,
                    top: 0,
                    width: 128,
                    height: 128,
                    bleed: 1,
                },
                view_rotation: 0,
                canvas_x: 0,
                canvas_y: 0,
                thumbnail: false,
            };
            let tile = sess
                .pdf_render_tile(&request, &surface_limits, &fonts)
                .unwrap();
            assert!(tile.partial);
            let at = |x: usize, y: usize| {
                let i = y * tile.stride as usize + x * 4;
                [tile.data[i], tile.data[i + 1], tile.data[i + 2]]
            };
            let (picture, paper) = (at(50, 50), at(120, 120));
            if paper == [255; 3] {
                assert_eq!(picture, paper, "nothing of the page is there");
                drawn.push(false);
            } else {
                assert!(paper[0] > 200 && paper[1] < 60, "{paper:?}");
                assert!(picture.iter().all(|c| c.abs_diff(0xD6) < 4), "{picture:?}");
                drawn.push(true);
            }
        }
        assert_eq!(drawn[..PAGES], [true; PAGES]);
        assert!(!drawn[PAGES], "an oversized copy must leave the tile white");
    }
    for i in 0..=PAGES {
        let reasons = sess.pdf_page_meta(i as u32).unwrap().partial_reasons;
        assert!(reasons.contains(&PartialReason::ImageLimit), "page {i}");
    }
    drop(sess);

    // Rendering sequentially alone would also pass with an unbounded cache.
    // Pin eight copies, then release them and check which one makes room.
    use std::sync::Arc;
    let doc = Document::open(pdf, limits).unwrap();
    let cancel = AtomicBool::new(false);
    let copy = |i: usize| {
        let raw = &doc.raw_pdf().pages()[i];
        let report = wathaeq_core::preflight_page(raw, limits, Some(&cancel)).unwrap();
        assert_eq!(report.refused_images.len(), 1, "only Im0 is oversized");
        doc.without_refused_images(i, &report, &cancel).unwrap()
    };
    assert!(copy(PAGES).is_none(), "even with the whole cache free");
    let held: Vec<_> = (0..room).map(|i| copy(i).unwrap()).collect();
    assert!(copy(room).is_none(), "no idle copies to evict");
    let recent = Arc::downgrade(&held[0]);
    let oldest = Arc::downgrade(&held[1]);
    assert!(Arc::ptr_eq(&held[0], &copy(0).unwrap()));
    drop(held);
    assert!(copy(room).is_some());
    assert!(recent.upgrade().is_some());
    assert!(oldest.upgrade().is_none());
}

#[test]
fn region_renderer_rejects_checked_overflow_oversized_tiles_and_respects_cancel() {
    let pdf_bytes = build_flate_pdf(
        &[PageSpec {
            extra_dict: "",
            extra_resources: "",
            content: "0 0 100 100 re f".to_owned(),
            inherit_media_box: false,
        }],
        "",
        &[],
        "",
        "",
    );
    let doc = Document::open(pdf_bytes, web_wathaeq_limits()).unwrap();
    let renderer = WathaeqRegionRenderer;
    let cancel = AtomicBool::new(false);

    for bad in [
        RegionPx {
            left: 0,
            top: 0,
            width: 0,
            height: 64,
            bleed: 0,
        },
        RegionPx {
            left: 0,
            top: 0,
            width: 513,
            height: 64,
            bleed: 0,
        },
        RegionPx {
            left: 0,
            top: 0,
            width: 64,
            height: 64,
            bleed: 2,
        },
        RegionPx {
            left: u32::MAX,
            top: 0,
            width: 64,
            height: 64,
            bleed: 1,
        },
        RegionPx {
            left: 9999,
            top: 0,
            width: 64,
            height: 64,
            bleed: 0,
        },
    ] {
        assert_eq!(
            renderer.render_region_checked(&doc, 0, 1.0, RenderOptions::default(), bad, &cancel),
            Err(WebErrorCode::Limit)
        );
    }

    cancel.store(true, Ordering::Relaxed);
    assert_eq!(
        renderer.render_region_checked(
            &doc,
            0,
            1.0,
            RenderOptions::default(),
            RegionPx {
                left: 0,
                top: 0,
                width: 64,
                height: 64,
                bleed: 1,
            },
            &cancel,
        ),
        Err(WebErrorCode::Cancelled)
    );
}

#[test]
fn preflight_halts_recursive_forms_bounds_oversized_scans_and_sanitizes_links() {
    // Object 60: recursive Form XObject calling itself -> RecursionLimit without overflowing.
    // Object 61: 10000 x 10000 = 100 MP Image XObject -> ImageLimit.
    // Object 62: valid 2x2 RGB Image XObject for scanned image-only page.
    let extra: Vec<(u32, Vec<u8>)> = vec![
        (
            60,
            b"<< /Type /XObject /Subtype /Form /BBox [0 0 100 100] /Resources << /XObject << /Fm0 60 0 R >> >> /Length 8 >>\nstream\n/Fm0 Do \nendstream".to_vec(),
        ),
        (
            61,
            b"<< /Type /XObject /Subtype /Image /Width 10000 /Height 10000 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Length 4 >>\nstream\n1234\nendstream".to_vec(),
        ),
        (
            62,
            b"<< /Type /XObject /Subtype /Image /Width 2 /Height 2 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Length 12 >>\nstream\n\x10\x20\x30\x40\x50\x60\x70\x80\x90\xA0\xB0\xC0\nendstream".to_vec(),
        ),
        (
            63,
            b"<< /Type /Annot /Subtype /Link /Rect [20 20 120 40] /A << /S /URI /URI (https://example.org/docs) >> >>".to_vec(),
        ),
        (
            64,
            b"<< /Type /Annot /Subtype /Link /Rect [20 45 120 65] /A << /S /URI /URI (mailto:review@hamzalabs.dev?subject=Contract&attach=/etc/passwd&bcc=evil@example.org&body=leak) >> >>".to_vec(),
        ),
        (
            65,
            b"<< /Type /Annot /Subtype /Link /Rect [20 70 120 90] /A << /S /JavaScript /JS (app.alert(1)) >> >>".to_vec(),
        ),
        (
            66,
            b"<< /Type /Annot /Subtype /Link /Rect [20 95 120 115] /A << /S /Launch /F (cmd.exe) >> >>".to_vec(),
        ),
        (
            67,
            b"<< /Type /Annot /Subtype /Link /Rect [20 120 120 140] /A << /S /URI /URI (javascript:alert(1)) >> >>".to_vec(),
        ),
    ];
    let pdf_bytes = build_flate_pdf(
        &[
            PageSpec {
                extra_dict: "/Annots [63 0 R 64 0 R 65 0 R 66 0 R 67 0 R]",
                extra_resources: "/XObject << /Im0 61 0 R >>",
                content: format!(
                    "/Im0 Do {}",
                    ascii_text_ops(40.0, 700.0, 12.0, "Readable text")
                ),
                inherit_media_box: false,
            },
            PageSpec {
                extra_dict: "",
                extra_resources: "/XObject << /Fm0 60 0 R >>",
                content: "/Fm0 Do".to_owned(),
                inherit_media_box: false,
            },
            PageSpec {
                extra_dict: "",
                extra_resources: "/XObject << /Im1 62 0 R >>",
                content: "q 400 0 0 400 50 100 cm /Im1 Do Q".to_owned(),
                inherit_media_box: false,
            },
        ],
        "",
        &extra,
        "",
        "",
    );

    let mut sess = WathaeqSession::new();
    sess.open(LocalFormat::Pdf, &pdf_bytes).unwrap();
    let summary = sess.pdf_inspect().unwrap();
    assert!(summary.partial_reasons.contains(&PartialReason::ImageLimit));
    assert!(summary.pages[0]
        .partial_reasons
        .contains(&PartialReason::ImageLimit));
    assert!(!summary.pages[0].image_only);
    assert!(summary.pages[2].image_only);

    // Page 0 text remains extractable despite oversized image on page 0.
    let fonts = maktab_wasm::fonts::FontStore::new();
    let patch = sess
        .describe(
            maktab_protocol::web::frame::Window { start: 0, len: 4 },
            &fonts,
        )
        .unwrap();
    assert!(patch.upserts[0].text.contains("Readable text"));

    // Page 1 recursive Form XObject reports RecursionLimit after lazy preflight / describe.
    let summary_after = sess.pdf_inspect().unwrap();
    assert!(summary_after.pages[1]
        .partial_reasons
        .contains(&PartialReason::RecursionLimit));

    // Link classification and mailto query stripping.
    assert_eq!(summary.links.len(), 5);
    assert_eq!(summary.links[0].kind, LinkKind::SafeExternal);
    assert_eq!(summary.links[0].target, "https://example.org/docs");
    assert_eq!(summary.links[1].kind, LinkKind::SafeExternal);
    assert_eq!(
        summary.links[1].target,
        "mailto:review@hamzalabs.dev?subject=Contract"
    );
    assert_eq!(summary.links[2].kind, LinkKind::BlockedAction);
    assert!(summary.links[2].target.is_empty());
    assert_eq!(summary.links[3].kind, LinkKind::BlockedAction);
    assert_eq!(summary.links[4].kind, LinkKind::BlockedAction);

    // Direct mailto sanitization checks: allow ONLY `subject`, strip attach/bcc/body/cc/fragment.
    assert_eq!(
        sanitize_safe_external_link(
            "mailto:ops@hamzalabs.dev?bcc=x@y.org&subject=Hello%20World&attach=/secret&body=hi#frag"
        ),
        Some("mailto:ops@hamzalabs.dev?subject=Hello%20World".to_owned())
    );
    assert_eq!(
        sanitize_safe_external_link("mailto:ops@hamzalabs.dev?attach=/etc/passwd&body=hi"),
        Some("mailto:ops@hamzalabs.dev".to_owned())
    );
    assert_eq!(
        sanitize_safe_external_link("mailto:ops@hamzalabs.dev?subject=a%0Abcc:evil@x.org"),
        None
    );
    assert_eq!(
        sanitize_safe_external_link("https://user@evil.example"),
        None
    );
    assert_eq!(sanitize_safe_external_link("http://insecure.example"), None);
    assert_eq!(sanitize_safe_external_link("javascript:void(0)"), None);
    assert_eq!(sanitize_safe_external_link("file:///etc/passwd"), None);
}

#[test]
fn arabic_search_folds_presentation_forms_diacritics_taa_marbuta_and_hamza_with_rotated_boxes() {
    // Includes Arabic Presentation Forms-B (`\u{FE8D}\u{FEDF}\u{FECC}\u{FED8}\u{FEAA}` -> العقد),
    // vocalized `الْعَقْد`, `ة` (`الإدارة`), `ؤ` (`مؤسسة`), and `ئ` (`مسؤول` / `رئيس`).
    let text =
        "هذا الْعَقْد الموقّع و \u{FE8D}\u{FEDF}\u{FECC}\u{FED8}\u{FEAA} الثاني في الإِدَارَةِ و مُؤَسَّسَة رَئِيس";
    let pdf_bytes = build_flate_pdf(
        &[PageSpec {
            extra_dict: "/Rotate 90",
            extra_resources: "",
            content: unicode_text_ops(80.0, 650.0, 16.0, text),
            inherit_media_box: false,
        }],
        "",
        &[],
        "",
        "",
    );

    let mut sess = WathaeqSession::new();
    sess.open(LocalFormat::Pdf, &pdf_bytes).unwrap();

    // Matches both vocalized `الْعَقْد` and presentation-form `العقد`.
    let results = sess
        .pdf_search(&PdfSearchQuery {
            query: "العقد".into(),
            max_matches: 10,
            ignore_diacritics: true,
        })
        .unwrap();
    assert!(!results.capped);
    assert_eq!(results.matches.len(), 2);
    assert!(!results.matches[0].rects.is_empty());
    let (rx0, ry0, rx1, ry1) = results.matches[0].rects[0].rotated_unit(90);
    assert!(rx1 > rx0 && ry1 > ry0);

    // ة/ه folding (`الاداره` matches `الإِدَارَةِ`).
    let taa = sess
        .pdf_search(&PdfSearchQuery {
            query: "الاداره".into(),
            max_matches: 10,
            ignore_diacritics: true,
        })
        .unwrap();
    assert_eq!(taa.matches.len(), 1);

    // ؤ/و folding (`موسسه` matches `مُؤَسَّسَة`).
    let waw_hamza = sess
        .pdf_search(&PdfSearchQuery {
            query: "موسسه".into(),
            max_matches: 10,
            ignore_diacritics: true,
        })
        .unwrap();
    assert_eq!(waw_hamza.matches.len(), 1);

    // ئ/ي folding (`رييس` matches `رَئِيس`).
    let yaa_hamza = sess
        .pdf_search(&PdfSearchQuery {
            query: "رييس".into(),
            max_matches: 10,
            ignore_diacritics: true,
        })
        .unwrap();
    assert_eq!(yaa_hamza.matches.len(), 1);

    // Capped search sets `capped = true`.
    let capped = sess
        .pdf_search(&PdfSearchQuery {
            query: "العقد".into(),
            max_matches: 1,
            ignore_diacritics: true,
        })
        .unwrap();
    assert!(capped.capped);
    assert_eq!(capped.matches.len(), 1);
}

#[test]
fn objstm_and_xref_stream_pdf_opens_renders_and_reads_page_labels() {
    let content = format!(
        "0.2 0.4 0.7 rg 40 40 200 120 re f {}",
        ascii_text_ops(60.0, 680.0, 14.0, "Object Stream Content")
    );
    let pdf_bytes = build_objstm_xrefstm_pdf(&content, false);
    let mut sess = WathaeqSession::new();
    sess.open(LocalFormat::Pdf, &pdf_bytes).unwrap();
    let summary = sess.pdf_inspect().unwrap();
    assert_eq!(summary.pages.len(), 1);
    assert_eq!(summary.pages[0].label, "S-1");

    let hits = sess
        .pdf_search(&PdfSearchQuery {
            query: "Object Stream".into(),
            max_matches: 5,
            ignore_diacritics: true,
        })
        .unwrap();
    assert_eq!(hits.matches.len(), 1);
}

#[test]
fn session_cancel_token_cancels_preflight_tile_paint_and_search_without_poisoning_cache() {
    use maktab_protocol::web::frame::Viewport;
    use maktab_protocol::web::pdf::{PdfTileRequest, TileKey};
    use maktab_protocol::web::WebEngine;
    use maktab_wasm::fonts::FontStore;
    use maktab_wasm::limits::Limits;

    let pdf_bytes = build_flate_pdf(
        &[
            PageSpec {
                extra_dict: "",
                extra_resources: "",
                content: ascii_text_ops(40.0, 700.0, 14.0, "Cancel Page 1"),
                inherit_media_box: false,
            },
            PageSpec {
                extra_dict: "",
                extra_resources: "",
                content: ascii_text_ops(40.0, 700.0, 14.0, "Cancel Page 2"),
                inherit_media_box: false,
            },
        ],
        "",
        &[],
        "",
        "",
    );

    let mut sess = WathaeqSession::new();
    sess.open(LocalFormat::Pdf, &pdf_bytes).unwrap();
    let summary = sess.pdf_inspect().unwrap();
    let page2 = &summary.pages[1];
    let fonts = FontStore::new();
    let limits = Limits::for_engine(WebEngine::Wathaeq);
    let tile_req = PdfTileRequest {
        key: TileKey {
            slot: page2.slot,
            rev: 0,
            scale_q: Viewport::UNIT_SCALE,
            rotation: page2.initial_rotation,
            crop: page2.crop,
            x: 0,
            y: 0,
            options: 0,
            font_epoch: 1,
        },
        region: RegionPx {
            left: 0,
            top: 0,
            width: 128,
            height: 128,
            bleed: 1,
        },
        view_rotation: 0,
        canvas_x: 0,
        canvas_y: 0,
        thumbnail: false,
    };

    // Flipping the session cancel token cancels search, paint, preflight and tile rendering.
    let cancel = sess.cancel_token();
    cancel.store(true, Ordering::SeqCst);

    assert_eq!(
        sess.pdf_search(&PdfSearchQuery {
            query: "Cancel".into(),
            max_matches: 10,
            ignore_diacritics: true,
        }),
        Err(WebErrorCode::Cancelled)
    );
    assert_eq!(
        sess.paint(
            Viewport {
                x: 0,
                y: 0,
                w: 128,
                h: 128,
                scale: Viewport::UNIT_SCALE,
                font_epoch: 1,
            },
            &limits,
            &fonts
        ),
        Err(WebErrorCode::Cancelled)
    );
    assert_eq!(
        sess.pdf_render_tile(&tile_req, &limits, &fonts),
        Err(WebErrorCode::Cancelled)
    );

    // Clearing the cancel token allows page 2 preflight and tile render to succeed (no cache poison).
    cancel.store(false, Ordering::SeqCst);
    let surface = sess.pdf_render_tile(&tile_req, &limits, &fonts).unwrap();
    assert_eq!((surface.w, surface.h), (128, 128));
    let hits = sess
        .pdf_search(&PdfSearchQuery {
            query: "Cancel Page 2".into(),
            max_matches: 5,
            ignore_diacritics: true,
        })
        .unwrap();
    assert_eq!(hits.matches.len(), 1);
}

#[test]
fn cancelled_preflight_never_reports_not_partial_and_dispatcher_clears_stale_cancel() {
    use maktab_protocol::web::frame::{
        release_tag, Envelope, Reply, Request, Window, PROTOCOL_VERSION, WEB_RELEASE,
    };
    use maktab_protocol::web::pack::PackId;
    use maktab_protocol::web::patch::PatchStatus;
    use maktab_protocol::web::pdf::{PdfReply, PdfRequest};
    use maktab_protocol::web::WebEngine;
    use maktab_wasm::dispatch::{Dispatcher, Inbound};
    use maktab_wasm::fonts::FontStore;
    use support::base_pack;

    // Recursive Form XObject on page 1 -> preflight MUST report RecursionLimit, never empty.
    let extra: Vec<(u32, Vec<u8>)> = vec![(
        60,
        b"<< /Type /XObject /Subtype /Form /BBox [0 0 100 100] /Resources << /XObject << /Fm0 60 0 R >> >> /Length 8 >>\nstream\n/Fm0 Do \nendstream".to_vec(),
    )];
    let pdf_bytes = build_flate_pdf(
        &[
            PageSpec {
                extra_dict: "",
                extra_resources: "",
                content: ascii_text_ops(40.0, 700.0, 12.0, "Clean page 0"),
                inherit_media_box: false,
            },
            PageSpec {
                extra_dict: "",
                extra_resources: "/XObject << /Fm0 60 0 R >>",
                content: "/Fm0 Do".to_owned(),
                inherit_media_box: false,
            },
        ],
        "",
        &extra,
        "",
        "",
    );

    // 1. Direct session: a set cancel token propagates Cancelled instead of reporting not-partial.
    let mut sess = WathaeqSession::new();
    sess.open(LocalFormat::Pdf, &pdf_bytes).unwrap();
    let cancel = sess.cancel_token();
    let fonts = FontStore::new();
    cancel.store(true, Ordering::SeqCst);
    assert_eq!(sess.pdf_page_meta(1), Err(WebErrorCode::Cancelled));
    assert_eq!(
        sess.describe(Window { start: 1, len: 1 }, &fonts),
        Err(WebErrorCode::Cancelled)
    );
    cancel.store(false, Ordering::SeqCst);
    let page1 = sess.pdf_page_meta(1).unwrap();
    assert!(page1
        .partial_reasons
        .contains(&PartialReason::RecursionLimit));

    // 2. Dispatcher: a prior Request::Cancel never leaks into a subsequent PageMeta or Describe.
    let mut dispatcher = Dispatcher::new(
        WebEngine::Wathaeq,
        release_tag(WEB_RELEASE),
        WathaeqSession::new(),
    );
    let session = *b"CANCEL-RESET-016";
    let mut seq = 0u32;
    let mut send = |body: Request, payload: Option<&[u8]>| -> Option<Reply> {
        seq += 1;
        let header = Envelope {
            v: PROTOCOL_VERSION,
            session,
            generation: 1,
            request: seq,
            rev: 0,
            view: 1,
            body,
        }
        .encode()
        .unwrap();
        let inbound = payload.map_or(Inbound::None, Inbound::Bytes);
        let out = dispatcher.handle(&header, inbound)?;
        Some(Envelope::<Reply>::decode(&out.header).unwrap().body)
    };
    assert!(matches!(
        send(
            Request::Hello {
                engine: WebEngine::Wathaeq,
                release: release_tag(WEB_RELEASE),
                bitmap: false,
            },
            None
        ),
        Some(Reply::Ready(_))
    ));
    let pack = base_pack();
    assert_eq!(
        send(Request::Install(pack.key), Some(&pack.compressed)),
        Some(Reply::Installed(PackId::Base))
    );
    assert!(matches!(
        send(
            Request::Open {
                format: LocalFormat::Pdf,
                len: pdf_bytes.len() as u32,
            },
            Some(&pdf_bytes)
        ),
        Some(Reply::Opened(_))
    ));
    // Simulate a dangling Cancel sent when all tiles were cache hits.
    assert_eq!(send(Request::Cancel(99), None), None);
    let Some(Reply::Pdf(PdfReply::PageMeta { index, page })) =
        send(Request::Pdf(PdfRequest::PageMeta { index: 1 }), None)
    else {
        panic!("expected PageMeta reply after Cancel");
    };
    assert_eq!(index, 1);
    assert!(page
        .partial_reasons
        .contains(&PartialReason::RecursionLimit));

    assert_eq!(send(Request::Cancel(100), None), None);
    let Some(Reply::Semantics(patch)) = send(Request::Describe(Window { start: 1, len: 1 }), None)
    else {
        panic!("expected Semantics reply after Cancel");
    };
    assert_eq!(patch.status, PatchStatus::Partial);
}
