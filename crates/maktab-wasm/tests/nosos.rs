//! The Nosos engine behind the worker session (`S01-03`).
//!
//! Built only with the `nosos` feature. The engine links no font, so these tests
//! install the real Base pack faces: CI points `MAKTAB_BASE_FONTS_DIR` at the pinned
//! `nosos-text` fonts. Every document here is synthetic and built in the test.
#![cfg(all(feature = "nosos", not(target_arch = "wasm32")))]

#[path = "support/package.rs"]
mod package;
mod support;

use maktab_protocol::web::frame::{
    marks, paragraphs_tag, release_tag, Caret, CaretAsk, CaretRequest, CaretView, CellAt, Command,
    DocEdit, Envelope, FormatPatch, MarkRun, Meta, Motion, Op, ParagraphFormat, Point, Reply,
    Request, SpanChange, SpanEdit, TextEdit, Trail, Typed, Unit, Viewport, Window,
    MAX_PARAGRAPH_BYTES, PROTOCOL_VERSION, WEB_RELEASE,
};
use maktab_protocol::web::pack::{FaceFamily, PackId};
use maktab_protocol::web::patch::{Affinity, Patch, PatchStatus, Role, Selection, TextPoint};
use maktab_protocol::web::{LocalFormat, WebEngine, WebErrorCode};
use maktab_wasm::dispatch::{Dispatcher, EngineSession, Inbound, Payload};
use maktab_wasm::fonts::{sha256, FontStore};
use maktab_wasm::limits::Limits;
use maktab_wasm::nosos::NososAdapter;
use maktab_wasm::pixels::Surface;
use maktab_web::recovery::DocSource;
use maktab_web::supervisor::{Arrived, EngineStatus, Fault, HostAction, Stage, WorkerSupervisor};
use package::{crc32, docx_parts, zip_with, Related, W};
use std::collections::VecDeque;
use std::path::Path;
use std::sync::OnceLock;
use support::{face, pack, unzip, BuiltPack};

const SENTINEL: &str = "TOP_SECRET_DOCUMENT_BODY_VAULT_KEY_XYZ";
/// "Muhammadun ABC 123" with Arabic-Indic digits and an emoji, as the story types it.
const MIXED: &str =
    "\u{645}\u{64F}\u{62D}\u{64E}\u{645}\u{651}\u{64E}\u{62F}\u{64C} ABC \u{661}\u{662}3 \u{1F600}";

fn clock() -> u64 {
    0
}

/// The real Base pack faces.
fn base() -> BuiltPack {
    let dir = std::env::var_os("MAKTAB_BASE_FONTS_DIR")
        .expect("set MAKTAB_BASE_FONTS_DIR to the pinned nosos-text fonts");
    let read = |name: &str| {
        std::fs::read(Path::new(&dir).join(name)).unwrap_or_else(|_| panic!("missing {name}"))
    };
    pack(
        PackId::Base,
        1,
        &[
            face(FaceFamily::Carlito, read("Carlito-Regular.ttf")),
            face(FaceFamily::NotoNaskhArabic, read("NotoNaskhArabic.ttf")),
            face(FaceFamily::NososSymbols, read("NososSymbols.ttf")),
        ],
    )
}

/// The same, installed the way the worker installs a pack.
fn fonts() -> FontStore {
    let built = base();
    let mut store = FontStore::new();
    store.install(&built.key, &built.compressed).unwrap();
    store
}

/// A DOCX package around the given body XML.
fn docx(body: &str) -> Vec<u8> {
    docx_with(body, &[])
}

/// A DOCX package around the given body XML, with further parts.
fn docx_with(body: &str, extra: &[(&str, &[u8])]) -> Vec<u8> {
    let document = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
         <w:document xmlns:w=\"{W}\"><w:body>{body}</w:body></w:document>"
    );
    let types = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
        <Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\
        <Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\
        <Default Extension=\"xml\" ContentType=\"application/xml\"/>\
        <Override PartName=\"/word/document.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml\"/>\
        </Types>";
    let rels = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
        <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
        <Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"word/document.xml\"/>\
        </Relationships>";
    let mut entries: Vec<(&str, &[u8])> = vec![
        ("[Content_Types].xml", types.as_bytes()),
        ("_rels/.rels", rels.as_bytes()),
        ("word/document.xml", document.as_bytes()),
    ];
    entries.extend_from_slice(extra);
    zip_with(&entries, None)
}

/// A PNG that declares its size and carries no usable pixels. A reader that checks
/// the size first never decodes it.
fn png_declaring(width: u32, height: u32) -> Vec<u8> {
    fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let mut body = kind.to_vec();
        body.extend_from_slice(data);
        out.extend_from_slice(&body);
        out.extend_from_slice(&crc32(&body).to_be_bytes());
    }
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut header = Vec::new();
    header.extend_from_slice(&width.to_be_bytes());
    header.extend_from_slice(&height.to_be_bytes());
    // Eight bits, truecolour, no interlace.
    header.extend_from_slice(&[8, 2, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &header);
    chunk(
        &mut out,
        b"IDAT",
        &[0x78, 0x01, 0x03, 0x00, 0x00, 0x00, 0x00, 0x01],
    );
    chunk(&mut out, b"IEND", &[]);
    out
}

/// One paragraph of text and one inline picture wider than the renderer decodes.
fn oversized_picture() -> Vec<u8> {
    let drawing = "<w:p><w:r><w:drawing>\
        <wp:inline xmlns:wp=\"http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing\">\
        <wp:extent cx=\"914400\" cy=\"914400\"/>\
        <a:graphic xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\">\
        <a:graphicData uri=\"http://schemas.openxmlformats.org/drawingml/2006/picture\">\
        <pic:pic xmlns:pic=\"http://schemas.openxmlformats.org/drawingml/2006/picture\">\
        <pic:blipFill><a:blip r:embed=\"rId5\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\"/></pic:blipFill>\
        </pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>";
    let rels = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
        <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
        <Relationship Id=\"rId5\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/image\" Target=\"media/image1.png\"/>\
        </Relationships>";
    docx_with(
        &format!("{}{drawing}", paragraph("Text above a picture", false)),
        &[
            ("word/_rels/document.xml.rels", rels.as_bytes()),
            ("word/media/image1.png", png_declaring(8193, 1).as_slice()),
        ],
    )
}

fn paragraph(text: &str, rtl: bool) -> String {
    let (ppr, rpr) = if rtl {
        ("<w:pPr><w:bidi/></w:pPr>", "<w:rPr><w:rtl/></w:rPr>")
    } else {
        ("", "")
    };
    format!("<w:p>{ppr}<w:r>{rpr}<w:t xml:space=\"preserve\">{text}</w:t></w:r></w:p>")
}

/// Two pages: an Arabic paragraph, a Latin one, then enough lines to pass one page.
fn two_pages() -> Vec<u8> {
    let mut body = paragraph(MIXED, true);
    body.push_str(&paragraph("Second paragraph in English.", false));
    for index in 0..70 {
        body.push_str(&paragraph(&format!("Line {index}"), false));
    }
    docx(&body)
}

fn opened(bytes: &[u8]) -> (NososAdapter, FontStore) {
    let mut adapter = NososAdapter::new(clock);
    adapter.open(LocalFormat::Docx, bytes).unwrap();
    (adapter, fonts())
}

fn replace(id: u8, block: u32, start: u32, end: u32, text: &str) -> Op {
    Op {
        id: [id; 16],
        command: Command::Text(TextEdit {
            block,
            start,
            end,
            text: text.to_owned(),
        }),
    }
}

fn view(y: i32, scale: u32) -> Viewport {
    Viewport {
        x: 0,
        y,
        w: 400,
        h: 300,
        scale: scale * Viewport::UNIT_SCALE,
        font_epoch: 0,
    }
}

fn all(count: u32) -> Window {
    Window {
        start: 0,
        len: count,
    }
}

#[test]
fn a_two_page_docx_opens_editable_with_paragraph_semantics_in_reading_order() {
    let bytes = two_pages();
    let mut adapter = NososAdapter::new(clock);
    let meta = adapter.open(LocalFormat::Docx, &bytes).unwrap();
    assert_eq!(meta.format, LocalFormat::Docx);
    assert_eq!(meta.blocks, 72);
    assert!(meta.editable);
    assert_eq!(Some(meta.fingerprint), adapter.fingerprint());
    let fonts = fonts();
    assert!(adapter.page_count(&fonts).unwrap() >= 2);

    let patch = adapter.describe(all(256), &fonts).unwrap();
    assert_eq!(patch.status, PatchStatus::Complete);
    assert_eq!(patch.upserts.len(), 72);
    assert_eq!(patch.upserts[0].text, MIXED);
    assert!(patch.upserts[0].rtl);
    assert_eq!(patch.upserts[0].role, Role::Paragraph);
    assert_eq!(patch.upserts[1].text, "Second paragraph in English.");
    assert!(!patch.upserts[1].rtl);
    let ids: Vec<u64> = patch.upserts.iter().map(|node| node.id).collect();
    assert_eq!(ids, (0..72).collect::<Vec<u64>>());

    // A bounded window says that more follows.
    let first = adapter
        .describe(Window { start: 0, len: 10 }, &fonts)
        .unwrap();
    assert_eq!(first.upserts.len(), 10);
    assert_eq!(first.status, PatchStatus::Partial);
    let tail = adapter
        .describe(Window { start: 70, len: 10 }, &fonts)
        .unwrap();
    assert_eq!(tail.upserts.len(), 2);
    assert_eq!(tail.status, PatchStatus::Complete);
}

/// A sign no other face has is drawn as itself. Without the face for signs every one
/// of them is the same empty box.
#[test]
fn signs_outside_the_text_faces_are_drawn_from_the_face_for_signs() {
    let limits = Limits::for_engine(WebEngine::Nosos);
    let painted = |text: &str| {
        let (mut adapter, fonts) = opened(&docx(&paragraph(text, false)));
        adapter.paint(view(0, 1), &limits, &fonts).unwrap()
    };
    assert_ne!(painted("\u{2208}"), painted("\u{2209}"));
    assert_ne!(painted("\u{21D2}"), painted("\u{21D4}"));
}

#[test]
fn pages_are_rasterized_at_both_pixel_ratios_with_ink_from_the_installed_faces() {
    let (mut adapter, fonts) = opened(&two_pages());
    let limits = Limits::for_engine(WebEngine::Nosos);
    for scale in [1, 2] {
        let surface = adapter.paint(view(0, scale), &limits, &fonts).unwrap();
        assert_eq!((surface.w, surface.h, surface.stride), (400, 300, 1600));
        assert_eq!(surface.data.len(), 400 * 300 * 4);
        assert!(!surface.partial);
        let pixels: Vec<[u8; 4]> = surface.data.as_chunks::<4>().0.to_vec();
        // Opaque everywhere, white paper, and dark glyph ink somewhere on it.
        assert!(pixels.iter().all(|px| px[3] == 255));
        assert!(pixels.contains(&[255, 255, 255, 255]));
        assert!(pixels
            .iter()
            .any(|px| px[0] < 96 && px[1] < 96 && px[2] < 96));
    }
    // The same request paints the same pixels.
    let again = adapter.paint(view(0, 1), &limits, &fonts).unwrap();
    assert_eq!(again, adapter.paint(view(0, 1), &limits, &fonts).unwrap());
    // A kept page raster is never shown for another scroll position, another scale
    // or an edited document: each of those paints what a fresh session paints.
    let fresh = |y: i32, scale: u32, edited: bool| {
        let (mut other, fonts) = opened(&two_pages());
        if edited {
            other
                .apply(&replace(9, 1, 0, 0, "Edited "), &fonts)
                .unwrap();
        }
        other.paint(view(y, scale), &limits, &fonts).unwrap()
    };
    for (y, scale) in [(40, 1), (0, 2), (40, 1), (0, 1)] {
        let painted = adapter.paint(view(y, scale), &limits, &fonts).unwrap();
        assert_eq!(painted, fresh(y, scale, false), "y {y} scale {scale}");
    }
    adapter
        .apply(&replace(9, 1, 0, 0, "Edited "), &fonts)
        .unwrap();
    let edited = adapter.paint(view(0, 1), &limits, &fonts).unwrap();
    assert_ne!(edited, again);
    assert_eq!(edited, fresh(0, 1, true));
    assert!(adapter.undo());
    assert_eq!(adapter.paint(view(0, 1), &limits, &fonts).unwrap(), again);
    // Between two pages the workspace shows, and the second page follows it.
    let tall = Viewport {
        x: 0,
        y: 1000,
        w: 200,
        h: 400,
        scale: Viewport::UNIT_SCALE,
        font_epoch: 0,
    };
    let seam = adapter.paint(tall, &limits, &fonts).unwrap();
    let seam = seam.data.as_chunks::<4>().0;
    assert!(seam.contains(&[229, 231, 235, 255]));
    assert!(seam.contains(&[255, 255, 255, 255]));
    // An empty or oversized surface is refused before anything is allocated.
    let empty = Viewport { w: 0, ..view(0, 1) };
    assert_eq!(
        adapter.paint(empty, &limits, &fonts).err(),
        Some(WebErrorCode::Limit)
    );
    let huge = Viewport {
        w: 4096,
        h: 4096,
        ..view(0, 1)
    };
    assert_eq!(
        adapter.paint(huge, &limits, &fonts).err(),
        Some(WebErrorCode::Limit)
    );
}

#[test]
fn a_hit_lands_on_a_grapheme_stop_of_a_body_paragraph() {
    let (adapter, fonts) = opened(&two_pages());
    let text = adapter.paragraph_text(0).unwrap();
    let english = adapter.paragraph_text(1).unwrap();
    // Sweep across the first line. Every caret is a legal stop of a body paragraph.
    let mut bytes = std::collections::BTreeSet::new();
    for x in (0..816).step_by(4) {
        let hit = adapter.hit(Point { x, y: 80 }, &fonts).unwrap();
        assert_eq!(hit.anchor, hit.focus);
        let byte = hit.focus.byte as usize;
        match hit.focus.block {
            0 => {
                assert!(text.is_char_boundary(byte));
                // Never between a letter and its marks: bytes 2, 6, 10, 12 and 16.
                assert!(
                    ![2, 6, 10, 12, 16].contains(&byte),
                    "split a cluster at {byte}"
                );
                bytes.insert(byte);
            }
            1 => assert!(english.is_char_boundary(byte)),
            block => panic!("the first line belongs to no later block, got {block}"),
        }
    }
    // The sweep crossed the Arabic word, the Latin letters and the digits.
    assert!(bytes.len() > 4, "{bytes:?}");
    // Far below the last line of the last page still resolves to body text.
    let last = adapter
        .hit(
            Point {
                x: 100,
                y: 1_000_000,
            },
            &fonts,
        )
        .unwrap();
    assert!(last.focus.block >= 1);
}

#[test]
fn one_operation_is_one_edit_one_undo_step_and_one_cluster() {
    let (mut adapter, fonts) = opened(&two_pages());
    let before = adapter.fingerprint().unwrap();
    let english = adapter.paragraph_text(1).unwrap();

    // Replace a word in the English paragraph.
    let patch = adapter
        .apply(&replace(1, 1, 0, 6, "Edited"), &fonts)
        .unwrap();
    assert_eq!(patch.status, PatchStatus::Complete);
    assert_eq!(patch.focus, Some(1));
    assert_eq!(patch.upserts.len(), 1);
    assert_eq!(patch.upserts[0].text, "Edited paragraph in English.");
    assert_eq!(Some(patch.fingerprint), adapter.fingerprint());
    assert_ne!(patch.fingerprint, before);

    // A kasra goes in as a replacement of its whole cluster: the letter is kept.
    let arabic = adapter.paragraph_text(0).unwrap();
    // The last letter of the word, dal with its tanwin, is bytes 14..18.
    let cluster = &arabic[14..18];
    let with_kasra = format!("{cluster}\u{650}");
    adapter
        .apply(&replace(2, 0, 14, 18, &with_kasra), &fonts)
        .unwrap();
    let marked = adapter.paragraph_text(0).unwrap();
    assert_eq!(&marked[..14], &arabic[..14]);
    assert!(marked[14..].starts_with(&with_kasra));
    assert_eq!(marked.len(), arabic.len() + 2);

    // One undo per operation, in reverse order, back to the opened state.
    assert!(adapter.undo());
    assert_eq!(adapter.paragraph_text(0).unwrap(), arabic);
    assert_eq!(
        adapter.paragraph_text(1).unwrap(),
        "Edited paragraph in English."
    );
    assert!(adapter.undo());
    assert_eq!(adapter.paragraph_text(1).unwrap(), english);
    assert_eq!(adapter.fingerprint(), Some(before));
    assert!(!adapter.undo());
    assert!(adapter.redo());
    assert_eq!(
        adapter.paragraph_text(1).unwrap(),
        "Edited paragraph in English."
    );
}

#[test]
fn a_line_ending_splits_the_paragraph_and_the_patch_says_later_blocks_moved() {
    let (mut adapter, fonts) = opened(&two_pages());
    let patch = adapter
        .apply(&replace(1, 1, 6, 6, " one\r\ntwo"), &fonts)
        .unwrap();
    assert_eq!(adapter.block_count(), 73);
    assert_eq!(patch.status, PatchStatus::Partial);
    assert_eq!(patch.focus, Some(2));
    let texts: Vec<&str> = patch
        .upserts
        .iter()
        .map(|node| node.text.as_str())
        .collect();
    assert_eq!(texts, ["Second one", "two paragraph in English."]);
    assert_eq!(adapter.paragraph_text(3).unwrap(), "Line 0");
    // The split is one step.
    assert!(adapter.undo());
    assert_eq!(adapter.block_count(), 72);
}

#[test]
fn offsets_inside_a_cluster_and_stale_targets_are_refused_without_a_change() {
    let (mut adapter, fonts) = opened(&two_pages());
    let before = adapter.fingerprint().unwrap();
    let refused = |adapter: &mut NososAdapter, op: Op| adapter.apply(&op, &fonts).err();
    // Between a letter and its vowel mark, at either end of the range.
    assert_eq!(
        refused(&mut adapter, replace(1, 0, 2, 2, "x")),
        Some(WebErrorCode::Conflict)
    );
    assert_eq!(
        refused(&mut adapter, replace(2, 0, 0, 2, "")),
        Some(WebErrorCode::Conflict)
    );
    // Inside a character, backward, past the end and in a block that is not there.
    for (block, start, end) in [(0, 1, 1), (0, 8, 4), (1, 0, 10_000), (500, 0, 0)] {
        assert_eq!(
            refused(&mut adapter, replace(3, block, start, end, "x")),
            Some(WebErrorCode::Conflict)
        );
    }
    // Controls a paragraph cannot carry, and more text than one edit may insert.
    for text in ["a\u{0}b", "a\u{C}b", "a\u{1B}b", "a\u{FFFF}b"] {
        assert_eq!(
            refused(&mut adapter, replace(4, 1, 0, 0, text)),
            Some(WebErrorCode::Conflict)
        );
    }
    let oversized = "a".repeat(128 * 1024 + 1);
    assert_eq!(
        refused(&mut adapter, replace(5, 1, 0, 0, &oversized)),
        Some(WebErrorCode::Limit)
    );
    assert_eq!(adapter.fingerprint(), Some(before));
    assert!(!adapter.undo());
}

#[test]
fn pasted_markup_stays_inert_text_through_save_and_reopen() {
    let (mut adapter, fonts) = opened(&two_pages());
    let markup = "<w:t>&amp;</w:t><script>alert(1)</script> ]]> \"q\"";
    adapter.apply(&replace(1, 1, 0, 0, markup), &fonts).unwrap();
    let saved = adapter.export(LocalFormat::Docx).unwrap();
    let mut reopened = NososAdapter::new(clock);
    let meta = reopened.open(LocalFormat::Docx, &saved).unwrap();
    assert!(meta.editable);
    assert_eq!(meta.blocks, 72);
    assert_eq!(
        reopened.paragraph_text(1).unwrap(),
        format!("{markup}Second paragraph in English.")
    );
    assert_eq!(reopened.paragraph_text(0).unwrap(), MIXED);
    for block in 0..72 {
        assert_eq!(
            reopened.paragraph_text(block),
            adapter.paragraph_text(block)
        );
    }
}

#[test]
fn an_untouched_file_exports_its_original_bytes_and_other_formats_are_refused() {
    let bytes = two_pages();
    let (mut adapter, fonts) = opened(&bytes);
    assert_eq!(adapter.export(LocalFormat::Docx).unwrap(), bytes);
    // A conversion is never a silent save.
    for format in [LocalFormat::Odt, LocalFormat::PlainText, LocalFormat::Pdf] {
        assert_eq!(adapter.export(format), Err(WebErrorCode::UnsafeExport));
    }
    // An edit taken back leaves the file untouched again.
    adapter.apply(&replace(1, 1, 0, 0, "x"), &fonts).unwrap();
    assert_ne!(adapter.export(LocalFormat::Docx).unwrap(), bytes);
    assert!(adapter.undo());
    assert_eq!(adapter.export(LocalFormat::Docx).unwrap(), bytes);
}

#[test]
fn tracked_changes_are_edited_around_and_never_flattened() {
    let body = format!(
        "{}<w:p><w:r><w:t>kept </w:t></w:r>\
         <w:ins w:id=\"1\" w:author=\"a\" w:date=\"2026-01-01T00:00:00Z\"><w:r><w:t>inserted</w:t></w:r></w:ins>\
         <w:del w:id=\"2\" w:author=\"a\" w:date=\"2026-01-01T00:00:00Z\"><w:r><w:delText>deleted</w:delText></w:r></w:del>\
         </w:p>",
        paragraph("First", false)
    );
    let bytes = docx(&body);
    // Every run of the second paragraph, with the tracked change it belongs to.
    let changes = |bytes: &[u8]| {
        let doc = nosos_core::parse(bytes).unwrap();
        assert!(doc.has_revisions);
        let Some(nosos_core::Block::Paragraph(paragraph)) = doc.blocks.get(1) else {
            panic!("the second block is a paragraph")
        };
        paragraph
            .runs
            .iter()
            .map(|run| (run.text.clone(), run.format.change.clone()))
            .collect::<Vec<_>>()
    };
    let before = changes(&bytes);
    assert!(before.contains(&("inserted".into(), Some(nosos_core::Change::Insertion))));
    assert!(before.contains(&("deleted".into(), Some(nosos_core::Change::Deletion))));

    let mut adapter = NososAdapter::new(clock);
    assert!(adapter.open(LocalFormat::Docx, &bytes).unwrap().editable);
    // Until something changes the export is the file as it came.
    assert_eq!(adapter.export(LocalFormat::Docx).unwrap(), bytes);
    let fonts = fonts();
    adapter.apply(&replace(1, 0, 0, 0, "x"), &fonts).unwrap();
    let saved = adapter.export(LocalFormat::Docx).unwrap();
    let mut reopened = NososAdapter::new(clock);
    assert!(reopened.open(LocalFormat::Docx, &saved).unwrap().editable);
    assert_eq!(reopened.paragraph_text(0).unwrap(), "xFirst");
    assert_eq!(changes(&saved), before);
}

/// A DOCX package with one related part, as Word writes it.
fn docx_related(body: &str, related: Option<&Related>) -> Vec<u8> {
    docx_parts(body, related.map(std::slice::from_ref).unwrap_or_default())
}

/// A drawing of the picture `rId7`, in the line or floating on the page.
fn drawing(floating: bool) -> String {
    let (tag, place) = if floating {
        (
            "wp:anchor",
            "<wp:positionH relativeFrom=\"page\"><wp:posOffset>914400</wp:posOffset></wp:positionH>\
             <wp:positionV relativeFrom=\"page\"><wp:posOffset>914400</wp:posOffset></wp:positionV>",
        )
    } else {
        ("wp:inline", "")
    };
    format!(
        "<w:r><w:drawing><{tag} \
         xmlns:wp=\"http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing\">\
         {place}<wp:extent cx=\"914400\" cy=\"914400\"/>\
         <a:graphic xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\">\
         <a:graphicData uri=\"http://schemas.openxmlformats.org/drawingml/2006/picture\">\
         <pic:pic xmlns:pic=\"http://schemas.openxmlformats.org/drawingml/2006/picture\">\
         <pic:blipFill><a:blip r:embed=\"rId7\"/></pic:blipFill>\
         </pic:pic></a:graphicData></a:graphic></{tag}></w:drawing></w:r>"
    )
}

#[test]
fn text_typed_beside_what_the_page_only_shows_is_saved_and_all_of_it_stays() {
    let mark = "w:author=\"a\" w:date=\"2026-01-01T00:00:00Z\"";
    let story = |root: &str, inside: &str| {
        format!("<w:{root} xmlns:w=\"{W}\">{inside}</w:{root}>").into_bytes()
    };
    let words = |name: &str| format!("<w:p><w:r><w:t>Words of the {name}</w:t></w:r></w:p>");
    let picture = || {
        (
            "media/image1.png",
            "image",
            "image/png",
            png_declaring(8, 8),
        )
    };
    let main = "application/vnd.openxmlformats-officedocument.wordprocessingml.";
    let content = |name: &str| -> &'static str { format!("{main}{name}+xml").leak() };
    let section = |tag: &str| {
        format!(
            "<w:sectPr><w:{tag}Reference w:type=\"default\" r:id=\"rId7\"/>\
             <w:pgSz w:w=\"12240\" w:h=\"15840\"/></w:sectPr>"
        )
    };
    // What stands right after the word "Text", what follows the paragraph, the part it
    // refers to, and what must still be in the body afterwards, word for word.
    let insertion = format!("<w:ins w:id=\"1\" {mark}><w:r><w:t>inserted</w:t></w:r></w:ins>");
    let deletion =
        format!("<w:del w:id=\"2\" {mark}><w:r><w:delText>deleted</w:delText></w:r></w:del>");
    let comment = "<w:r><w:commentReference w:id=\"1\"/></w:r>".to_owned();
    let footnote = "<w:r><w:footnoteReference w:id=\"1\"/></w:r>".to_owned();
    let endnote = "<w:r><w:endnoteReference w:id=\"1\"/></w:r>".to_owned();
    let kinds: Vec<(&str, String, String, Option<Related>)> = vec![
        ("a tracked insertion", insertion, String::new(), None),
        ("a tracked deletion", deletion, String::new(), None),
        ("a picture", drawing(false), String::new(), Some(picture())),
        (
            "a floating picture",
            drawing(true),
            String::new(),
            Some(picture()),
        ),
        (
            "a header",
            String::new(),
            section("header"),
            Some((
                "header1.xml",
                "header",
                content("header"),
                story("hdr", &words("header")),
            )),
        ),
        (
            "a footer",
            String::new(),
            section("footer"),
            Some((
                "footer1.xml",
                "footer",
                content("footer"),
                story("ftr", &words("footer")),
            )),
        ),
        (
            "a footnote",
            footnote,
            String::new(),
            Some((
                "footnotes.xml",
                "footnotes",
                content("footnotes"),
                story(
                    "footnotes",
                    &format!("<w:footnote w:id=\"1\">{}</w:footnote>", words("footnote")),
                ),
            )),
        ),
        (
            "an endnote",
            endnote,
            String::new(),
            Some((
                "endnotes.xml",
                "endnotes",
                content("endnotes"),
                story(
                    "endnotes",
                    &format!("<w:endnote w:id=\"1\">{}</w:endnote>", words("endnote")),
                ),
            )),
        ),
        (
            "a comment",
            comment,
            String::new(),
            Some((
                "comments.xml",
                "comments",
                content("comments"),
                story(
                    "comments",
                    &format!(
                        "<w:comment w:id=\"1\" {mark}>{}</w:comment>",
                        words("comment")
                    ),
                ),
            )),
        ),
    ];
    let fonts = fonts();
    for (name, inside, after, related) in &kinds {
        let body = format!(
            "<w:p><w:r><w:t>Text</w:t></w:r>{inside}<w:r><w:t>Tail</w:t></w:r></w:p>{after}"
        );
        let bytes = docx_related(&body, related.as_ref());
        let mut adapter = NososAdapter::new(clock);
        let meta = adapter.open(LocalFormat::Docx, &bytes).unwrap();
        assert!(meta.editable, "{name}");
        // Typed right beside it, and at the end of the paragraph.
        adapter
            .apply(&replace(1, 0, 4, 4, "BESIDE"), &fonts)
            .unwrap();
        let end = adapter.paragraph_text(0).unwrap().len() as u32;
        adapter
            .apply(&replace(2, 0, end, end, "END"), &fonts)
            .unwrap();
        let saved = adapter
            .export(LocalFormat::Docx)
            .unwrap_or_else(|code| panic!("{name}: {code:?}"));

        let (old, new) = (unzip(&bytes), unzip(&saved));
        let xml = String::from_utf8(new["word/document.xml"].clone()).unwrap();
        assert!(
            xml.contains("BESIDE") && xml.contains("END"),
            "{name}: {xml}"
        );
        assert!(xml.contains(inside.as_str()), "{name}: {xml}");
        assert!(xml.contains(after.as_str()), "{name}: {xml}");
        // Every other part is the same, byte for byte, and none is gone.
        for (part, data) in &old {
            if part != "word/document.xml" {
                assert_eq!(new.get(part), Some(data), "{name}: {part}");
            }
        }
        // It opens again for editing, with the text.
        let mut reopened = NososAdapter::new(clock);
        assert!(
            reopened.open(LocalFormat::Docx, &saved).unwrap().editable,
            "{name}"
        );
        assert_eq!(
            reopened.paragraph_text(0),
            adapter.paragraph_text(0),
            "{name}"
        );
    }
}

#[test]
fn an_odt_opens_in_reading_mode_and_keeps_its_bytes() {
    let content = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
        <office:document-content xmlns:office=\"urn:oasis:names:tc:opendocument:xmlns:office:1.0\" \
        xmlns:text=\"urn:oasis:names:tc:opendocument:xmlns:text:1.0\">\
        <office:body><office:text><text:p>First</text:p><text:p>Second</text:p></office:text>\
        </office:body></office:document-content>";
    let bytes = zip_with(
        &[
            (
                "mimetype",
                b"application/vnd.oasis.opendocument.text".as_slice(),
            ),
            ("content.xml", content.as_bytes()),
        ],
        None,
    );
    let mut adapter = NososAdapter::new(clock);
    let meta = adapter.open(LocalFormat::Odt, &bytes).unwrap();
    assert!(!meta.editable);
    let fonts = fonts();
    let before = adapter.fingerprint();
    assert_eq!(
        adapter.apply(&replace(1, 0, 0, 0, "x"), &fonts).err(),
        Some(WebErrorCode::Unsupported)
    );
    assert_eq!(adapter.fingerprint(), before);
    // It still reads and paints, and it says that it is read only.
    let patch = adapter.describe(all(256), &fonts).unwrap();
    assert_eq!(patch.status, PatchStatus::ReadOnly);
    assert_eq!(patch.upserts[0].text, "First");
    // A window that stops before the last block is still of a read-only document.
    assert!(adapter.block_count() > 1);
    let first = adapter
        .describe(Window { start: 0, len: 1 }, &fonts)
        .unwrap();
    assert_eq!(
        (first.upserts.len(), first.status),
        (1, PatchStatus::ReadOnly)
    );
    let limits = Limits::for_engine(WebEngine::Nosos);
    assert!(adapter.paint(view(0, 1), &limits, &fonts).is_ok());
    // The only export is the file as it came.
    assert_eq!(adapter.export(LocalFormat::Odt).unwrap(), bytes);
}

#[test]
fn a_floating_picture_and_a_table_are_not_edited_as_body_text() {
    // A table: its cells are described as cells and refuse a body edit.
    let table = "<w:tbl><w:tr>\
        <w:tc><w:p><w:r><w:t>A1</w:t></w:r></w:p></w:tc>\
        <w:tc><w:p><w:r><w:t>B1</w:t></w:r></w:p></w:tc>\
        </w:tr></w:tbl>";
    let bytes = docx(&format!(
        "{}{table}{}",
        paragraph("Before", false),
        paragraph("After", false)
    ));
    let (mut adapter, fonts) = opened(&bytes);
    let patch = adapter.describe(all(256), &fonts).unwrap();
    let cells: Vec<&str> = patch
        .upserts
        .iter()
        .filter(|node| node.role == Role::Cell)
        .map(|node| node.text.as_str())
        .collect();
    assert_eq!(cells, ["A1", "B1"]);
    let table_block = (0..adapter.block_count() as u32)
        .find(|block| adapter.paragraph_text(*block).is_none())
        .expect("the table is a block");
    assert_eq!(
        adapter
            .apply(&replace(1, table_block, 0, 0, "x"), &fonts)
            .err(),
        Some(WebErrorCode::Unsupported)
    );

    // A floating picture has no body offset: the document is read only.
    let anchored = "<w:p><w:r><w:drawing>\
        <wp:anchor xmlns:wp=\"http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing\">\
        <wp:extent cx=\"914400\" cy=\"914400\"/>\
        <a:graphic xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\">\
        <a:graphicData uri=\"http://schemas.openxmlformats.org/drawingml/2006/picture\">\
        <pic:pic xmlns:pic=\"http://schemas.openxmlformats.org/drawingml/2006/picture\">\
        <pic:blipFill><a:blip r:embed=\"rId9\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\"/></pic:blipFill>\
        </pic:pic></a:graphicData></a:graphic></wp:anchor></w:drawing></w:r></w:p>";
    let bytes = docx(&format!("{}{anchored}", paragraph("Text", false)));
    let mut adapter = NososAdapter::new(clock);
    match adapter.open(LocalFormat::Docx, &bytes) {
        // Either the picture is read and the document is read only, or it is refused.
        Ok(meta) => {
            if !meta.editable {
                assert_eq!(
                    adapter.apply(&replace(1, 0, 0, 0, "x"), &fonts).err(),
                    Some(WebErrorCode::Unsupported)
                );
            }
            assert_eq!(adapter.export(LocalFormat::Docx).unwrap(), bytes);
        }
        Err(code) => assert!(matches!(
            code,
            WebErrorCode::Unsupported | WebErrorCode::Limit
        )),
    }
}

#[test]
fn hostile_packages_are_controlled_errors() {
    let mut adapter = NososAdapter::new(clock);
    let refused = |adapter: &mut NososAdapter, bytes: &[u8]| {
        let code = adapter.open(LocalFormat::Docx, bytes).err();
        // Nothing stays open after a refusal.
        assert_eq!(adapter.fingerprint(), None);
        assert_eq!(adapter.block_count(), 0);
        code
    };
    // Not a package, an empty one, and one without a document part.
    for bytes in [
        &b"PK\x03\x04 not a zip"[..],
        &[][..],
        &zip_with(&[("word/other.xml", b"<a/>".as_slice())], None)[..],
    ] {
        assert_eq!(
            refused(&mut adapter, bytes),
            Some(WebErrorCode::Unsupported)
        );
    }
    // An entry that declares a gigabyte for a few stored bytes.
    let bomb = zip_with(&[("word/document.xml", b"<a/>".as_slice())], Some(1 << 30));
    assert!(matches!(
        refused(&mut adapter, &bomb),
        Some(WebErrorCode::Limit | WebErrorCode::Unsupported)
    ));
    // A DTD, which could carry an entity expansion.
    let dtd = zip_with(
        &[(
            "word/document.xml",
            b"<?xml version=\"1.0\"?><!DOCTYPE a [<!ENTITY x \"y\">]><a>&x;</a>".as_slice(),
        )],
        None,
    );
    assert!(refused(&mut adapter, &dtd).is_some());
    // The wrong root element.
    let wrong = zip_with(
        &[("word/document.xml", b"<html><body/></html>".as_slice())],
        None,
    );
    assert_eq!(
        refused(&mut adapter, &wrong),
        Some(WebErrorCode::Unsupported)
    );
    // More bytes than the engine admits.
    let oversized = vec![0u8; 32 * 1024 * 1024 + 1];
    assert_eq!(refused(&mut adapter, &oversized), Some(WebErrorCode::Limit));
    // One element with ten thousand attributes, and one nested a hundred deep. The
    // reader stops at its own bounds, long before the work grows with the input.
    let namespace = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
    let attributes: String = (0..10_000).map(|n| format!(" a{n}=\"1\"")).collect();
    let wide = format!("<w:document xmlns:w=\"{namespace}\"><w:body{attributes}/></w:document>");
    let deep = format!(
        "<w:document xmlns:w=\"{namespace}\"><w:body>{}{}</w:body></w:document>",
        "<w:p>".repeat(100),
        "</w:p>".repeat(100)
    );
    for document in [wide, deep] {
        let started = std::time::Instant::now();
        let package = zip_with(&[("word/document.xml", document.as_bytes())], None);
        assert_eq!(refused(&mut adapter, &package), Some(WebErrorCode::Limit));
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
    }
}

#[test]
fn an_oversized_paragraph_is_refused_as_a_limit_and_leaves_the_text_alone() {
    let (mut adapter, fonts) = opened(&two_pages());
    let chunk = "a".repeat(100 * 1024);
    adapter.apply(&replace(1, 1, 0, 0, &chunk), &fonts).unwrap();
    let before = adapter.fingerprint();
    // A second 100 KiB would pass the 128 KiB paragraph limit.
    assert_eq!(
        adapter.apply(&replace(2, 1, 0, 0, &chunk), &fonts).err(),
        Some(WebErrorCode::Limit)
    );
    assert_eq!(adapter.fingerprint(), before);
    // Its node text is cut between clusters and the patch says so.
    let patch = adapter
        .describe(Window { start: 1, len: 1 }, &fonts)
        .unwrap();
    assert_eq!(patch.status, PatchStatus::Partial);
    assert_eq!(patch.upserts[0].text.len(), 4096);
}

#[test]
fn plain_text_and_new_documents_keep_the_single_block_session() {
    let fonts = fonts();
    let mut adapter = NososAdapter::new(clock);
    let meta = adapter
        .open(LocalFormat::PlainText, "one\ntwo".as_bytes())
        .unwrap();
    assert_eq!((meta.format, meta.blocks), (LocalFormat::PlainText, 1));
    adapter.apply(&replace(1, 0, 3, 3, "!"), &fonts).unwrap();
    assert_eq!(
        adapter.export(LocalFormat::PlainText).unwrap(),
        b"one!\ntwo"
    );
    // Opening a DOCX replaces it, and closing drops both.
    adapter.open(LocalFormat::Docx, &two_pages()).unwrap();
    assert_eq!(adapter.block_count(), 72);
    adapter.close();
    assert_eq!(adapter.fingerprint(), None);
    let meta = adapter.create(true).unwrap();
    assert!(meta.rtl && meta.editable);
    assert_eq!(adapter.block_count(), 0);
    // Another engine's format is not this worker's.
    assert_eq!(
        adapter.open(LocalFormat::Pdf, b"%PDF-1.7").err(),
        Some(WebErrorCode::Unsupported)
    );
}

#[test]
fn the_same_edits_replay_to_the_same_fingerprint_and_export() {
    let ops = [
        replace(1, 1, 0, 6, "Edited"),
        replace(2, 0, 14, 18, "\u{62F}\u{64C}\u{650}"),
        replace(3, 5, 0, 0, "new\nline"),
        replace(4, 2, 4, 4, SENTINEL),
    ];
    let run = || {
        let (mut adapter, fonts) = opened(&two_pages());
        for op in &ops {
            adapter.apply(op, &fonts).unwrap();
        }
        let saved = adapter.export(LocalFormat::Docx).unwrap();
        let mut reopened = NososAdapter::new(clock);
        reopened.open(LocalFormat::Docx, &saved).unwrap();
        (
            adapter.fingerprint().unwrap(),
            reopened.fingerprint().unwrap(),
            reopened.paragraph_text(2),
        )
    };
    let (first, second) = (run(), run());
    assert_eq!(first, second);
    assert_eq!(first.2, Some(format!("Line{SENTINEL} 0")));
}

#[test]
fn a_picture_the_renderer_leaves_out_makes_the_frame_partial() {
    let bytes = oversized_picture();
    let mut adapter = NososAdapter::new(clock);
    let meta = adapter.open(LocalFormat::Docx, &bytes).unwrap();
    // The picture stays in the file as it is, so the text around it is edited.
    assert!(meta.editable);
    let fonts = fonts();
    let limits = Limits::for_engine(WebEngine::Nosos);
    let surface = adapter.paint(view(0, 1), &limits, &fonts).unwrap();
    assert!(surface.partial);
    // The text around it is still drawn and read.
    assert!(surface
        .data
        .as_chunks::<4>()
        .0
        .iter()
        .any(|px| px[0] < 96 && px[1] < 96 && px[2] < 96));
    let patch = adapter.describe(all(256), &fonts).unwrap();
    assert_eq!(patch.status, PatchStatus::Complete);
    assert_eq!(patch.upserts[0].text, "Text above a picture");
    assert_eq!(adapter.export(LocalFormat::Docx).unwrap(), bytes);
    // An edit keeps it.
    adapter.apply(&replace(1, 0, 0, 0, "x"), &fonts).unwrap();
    let saved = adapter.export(LocalFormat::Docx).unwrap();
    let kept = nosos_core::parse(&saved).unwrap();
    let pictures = kept
        .blocks
        .iter()
        .filter_map(|block| match block {
            nosos_core::Block::Paragraph(paragraph) => Some(&paragraph.runs),
            _ => None,
        })
        .flatten()
        .filter_map(|run| run.picture.as_ref()?.data.as_deref())
        .collect::<Vec<_>>();
    assert_eq!(pictures, [png_declaring(8193, 1).as_slice()]);
    // A whole document paints whole.
    let (mut whole, fonts) = opened(&two_pages());
    assert!(!whole.paint(view(0, 1), &limits, &fonts).unwrap().partial);
}

fn doc(id: u8, edit: DocEdit) -> Op {
    Op {
        id: [id; 16],
        command: Command::Doc(edit),
    }
}

fn caret_at(adapter: &NososAdapter, fonts: &FontStore, block: u32, byte: u32) -> Caret {
    adapter
        .locate(
            TextPoint {
                block,
                byte,
                affinity: Affinity::Downstream,
            },
            fonts,
        )
        .unwrap()
}

const BOLD: FormatPatch = FormatPatch {
    bold: Some(true),
    italic: None,
    underline: None,
};

#[test]
fn paragraphs_split_join_and_format_as_one_undo_step_each() {
    let (mut adapter, fonts) = opened(&two_pages());
    let before = adapter.fingerprint().unwrap();
    let english = adapter.paragraph_text(1).unwrap();

    // Enter in the middle: the rest becomes the next paragraph.
    let patch = adapter
        .apply(
            &doc(
                1,
                DocEdit::Split {
                    block: 1,
                    offset: 6,
                },
            ),
            &fonts,
        )
        .unwrap();
    assert_eq!(adapter.block_count(), 73);
    assert_eq!(patch.status, PatchStatus::Partial);
    assert_eq!(patch.focus, Some(2));
    assert_eq!(adapter.paragraph_text(1).unwrap(), "Second");
    assert_eq!(adapter.paragraph_text(2).unwrap(), " paragraph in English.");
    assert_eq!(adapter.paragraph_text(3).unwrap(), "Line 0");

    // Backspace at its start joins it back.
    let patch = adapter
        .apply(&doc(2, DocEdit::MergePrevious { block: 2 }), &fonts)
        .unwrap();
    assert_eq!(adapter.block_count(), 72);
    assert_eq!(patch.status, PatchStatus::Partial);
    assert_eq!(patch.focus, Some(1));
    assert_eq!(patch.removed, [72]);
    assert_eq!(adapter.paragraph_text(1).unwrap(), english);

    // Bold changes the document and not its text or its paragraph count.
    let joined = adapter.fingerprint().unwrap();
    let patch = adapter
        .apply(
            &doc(
                3,
                DocEdit::Format {
                    block: 1,
                    start: 0,
                    end: 6,
                    patch: BOLD,
                },
            ),
            &fonts,
        )
        .unwrap();
    assert_eq!(patch.status, PatchStatus::Complete);
    assert_eq!(patch.upserts.len(), 1);
    assert_eq!(patch.upserts[0].text, english);
    assert_ne!(adapter.fingerprint().unwrap(), joined);
    let bold = adapter.export(LocalFormat::Docx).unwrap();
    let mut reopened = NososAdapter::new(clock);
    assert!(reopened.open(LocalFormat::Docx, &bold).unwrap().editable);
    assert_eq!(reopened.paragraph_text(1).unwrap(), english);

    // Three steps back is the opened document, and a fourth is refused.
    for id in 4..7 {
        let patch = adapter.apply(&doc(id, DocEdit::Undo), &fonts).unwrap();
        assert_eq!(patch.status, PatchStatus::Partial);
    }
    assert_eq!(adapter.fingerprint(), Some(before));
    assert_eq!(adapter.export(LocalFormat::Docx).unwrap(), two_pages());
    assert_eq!(
        adapter.apply(&doc(7, DocEdit::Undo), &fonts).err(),
        Some(WebErrorCode::Conflict)
    );
    adapter.apply(&doc(8, DocEdit::Redo), &fonts).unwrap();
    assert_eq!(adapter.block_count(), 73);
    adapter.apply(&doc(9, DocEdit::Undo), &fonts).unwrap();

    // Inside a cluster, past the end, on no paragraph or with nothing before it:
    // refused, and the document is as it was.
    for edit in [
        DocEdit::Split {
            block: 0,
            offset: 2,
        },
        DocEdit::Split {
            block: 1,
            offset: 999,
        },
        DocEdit::Split {
            block: 500,
            offset: 0,
        },
        DocEdit::MergePrevious { block: 0 },
        DocEdit::MergePrevious { block: 500 },
        DocEdit::Format {
            block: 0,
            start: 0,
            end: 2,
            patch: BOLD,
        },
        DocEdit::Format {
            block: 1,
            start: 4,
            end: 2,
            patch: BOLD,
        },
    ] {
        assert!(adapter.apply(&doc(10, edit), &fonts).is_err(), "{edit:?}");
        assert_eq!(adapter.fingerprint(), Some(before), "{edit:?}");
        assert_eq!(adapter.block_count(), 72);
    }
}

#[test]
fn a_caret_comes_with_its_paragraph_and_sits_inside_it() {
    let (adapter, fonts) = opened(&two_pages());
    let start = caret_at(&adapter, &fonts, 0, 0);
    assert!(start.rtl);
    assert_eq!(start.text, MIXED);
    assert_eq!((start.point.byte, start.blocks), (0, 72));
    let [left, top, width, height] = start.bounds;
    assert!(left >= 0 && top >= 0 && width > 0 && height > 0);
    assert!(left + width <= 816, "{:?}", start.bounds);
    let inside = |caret: &Caret| {
        let [x, y, w, h] = caret.caret;
        assert_eq!(w, 1);
        assert!(h > 0 && h <= caret.bounds[3]);
        assert!(x >= caret.bounds[0] - 1 && x <= caret.bounds[0] + caret.bounds[2] + 1);
        assert!(y >= caret.bounds[1] && y + h <= caret.bounds[1] + caret.bounds[3]);
    };
    inside(&start);

    // A byte between a letter and its mark rests before the cluster. One past the
    // end is the end.
    assert_eq!(caret_at(&adapter, &fonts, 0, 2).point.byte, 0);
    let end = caret_at(&adapter, &fonts, 0, u32::MAX);
    assert_eq!(end.point.byte as usize, MIXED.len());
    inside(&end);
    assert_ne!(end.caret[0], start.caret[0]);

    // The English paragraph is below it and runs left to right.
    let english = caret_at(&adapter, &fonts, 1, 0);
    assert!(!english.rtl);
    assert_eq!(english.text, "Second paragraph in English.");
    assert!(english.bounds[1] >= top + height);
    let later = caret_at(&adapter, &fonts, 1, 6);
    assert!(later.caret[0] > english.caret[0]);
    inside(&later);

    // A paragraph on the second page is below the first page.
    let far = caret_at(&adapter, &fonts, 71, 0);
    assert!(far.bounds[1] > 1056, "{:?}", far.bounds);
    // Where the pointer finds a paragraph, the caret is placed in the same one.
    let hit = adapter
        .hit(
            Point {
                x: later.caret[0],
                y: later.caret[1] + 2,
            },
            &fonts,
        )
        .unwrap();
    assert_eq!((hit.focus.block, hit.focus.byte), (1, 6));

    // No paragraph there, and nothing in a document that is only read.
    assert!(adapter
        .locate(
            TextPoint {
                block: 500,
                byte: 0,
                affinity: Affinity::Downstream
            },
            &fonts
        )
        .is_err());
    let mut plain = NososAdapter::new(clock);
    plain.open(LocalFormat::PlainText, b"text").unwrap();
    assert_eq!(
        plain
            .locate(
                TextPoint {
                    block: 0,
                    byte: 0,
                    affinity: Affinity::Downstream
                },
                &fonts
            )
            .err(),
        Some(WebErrorCode::Unsupported)
    );
}

#[test]
fn a_new_document_is_a_docx_from_its_first_keystroke() {
    let fonts = fonts();
    let mut adapter = NososAdapter::new(clock);
    let meta = adapter.create_as(LocalFormat::Docx, true).unwrap();
    assert_eq!((meta.format, meta.blocks), (LocalFormat::Docx, 1));
    assert!(meta.rtl && meta.editable);

    // It can be saved before anything is typed, and typed in straight away.
    let empty = adapter.export(LocalFormat::Docx).unwrap();
    assert!(empty.starts_with(b"PK"));
    let caret = caret_at(&adapter, &fonts, 0, 0);
    assert!(caret.rtl && caret.text.is_empty());
    assert!(caret.bounds[3] > 0 && caret.caret[3] > 0);

    adapter.apply(&replace(1, 0, 0, 0, MIXED), &fonts).unwrap();
    adapter
        .apply(
            &doc(
                2,
                DocEdit::Split {
                    block: 0,
                    offset: MIXED.len() as u32,
                },
            ),
            &fonts,
        )
        .unwrap();
    adapter.apply(&replace(3, 1, 0, 0, "Two"), &fonts).unwrap();
    let saved = adapter.export(LocalFormat::Docx).unwrap();
    assert_ne!(saved, empty);

    let mut reopened = NososAdapter::new(clock);
    let meta = reopened.open(LocalFormat::Docx, &saved).unwrap();
    assert!(meta.editable);
    assert_eq!(meta.blocks, 2);
    assert_eq!(reopened.paragraph_text(0).unwrap(), MIXED);
    assert_eq!(reopened.paragraph_text(1).unwrap(), "Two");

    // Undoing everything leaves an empty document that still saves as one.
    for id in 4..7 {
        adapter.apply(&doc(id, DocEdit::Undo), &fonts).unwrap();
    }
    assert_eq!(adapter.block_count(), 1);
    assert!(adapter
        .export(LocalFormat::Docx)
        .unwrap()
        .starts_with(b"PK"));

    // Only DOCX is written back, so only DOCX starts blank.
    for format in [LocalFormat::Odt, LocalFormat::PlainText, LocalFormat::Pdf] {
        assert_eq!(
            adapter.create_as(format, false).err(),
            Some(WebErrorCode::Unsupported)
        );
    }
}

/// Caret stops of the mixed line: byte offset and x, in document pixels.
///
/// Since Nosos 0.1.64 the Arabic letters are drawn a little smaller here, at 0.915 of
/// their size, so that they fit the line of the font the file asks for, as in Word. The
/// Latin letters are as they were.
const GOLDEN_CARETS: &[(u32, i32)] = &[
    (0, 744),
    (4, 737),
    (8, 728),
    (14, 722),
    (18, 715),
    (19, 684),
    (20, 694),
    (21, 702),
    (22, 684),
    (23, 660),
    (25, 666),
    (27, 673),
    (28, 660),
    (29, 656),
    (33, 648),
];
/// Dark pixels of the mixed line at pixel ratio 1 and 2.
const GOLDEN_INK: (usize, usize) = (132, 682);

/// Dark pixels inside `bounds` scaled by `scale`, the first row that has any ink, and the
/// picture in characters, to see what is wrong when a check of it fails.
fn ink(
    adapter: &mut NososAdapter,
    fonts: &FontStore,
    bounds: [i32; 4],
    scale: u32,
) -> (usize, u32, String) {
    let limits = Limits::for_engine(WebEngine::Nosos);
    let view = Viewport {
        x: 0,
        y: 0,
        w: 816 * scale,
        h: 200 * scale,
        scale: scale * Viewport::UNIT_SCALE,
        font_epoch: 0,
    };
    let surface = adapter.paint(view, &limits, fonts).unwrap();
    assert!(!surface.partial);
    let pixels = surface.data.as_chunks::<4>().0;
    let scale = scale as i32;
    let (mut count, mut first) = (0, u32::MAX);
    let mut picture = String::new();
    for y in (bounds[1] - 6) * scale..(bounds[1] + bounds[3] + 6) * scale {
        for x in bounds[0] * scale..(bounds[0] + bounds[2]) * scale {
            let px = pixels[(y as u32 * surface.w + x as u32) as usize];
            let dark = px[0] < 96 && px[1] < 96 && px[2] < 96;
            picture.push(match px[0] {
                _ if dark => '#',
                0..160 => '+',
                160..240 => '.',
                _ => ' ',
            });
            if (bounds[1] * scale..(bounds[1] + bounds[3]) * scale).contains(&y) {
                count += usize::from(dark);
                // Where the ink starts is where anything at all is drawn. A thin mark over
                // a letter is only grey at one ratio, so the first dark row is a different
                // part of the letter there. How much is dark is counted beside it.
                if px[0] < 240 {
                    first = first.min(y as u32);
                }
            }
        }
        picture.push('\n');
    }
    (count, first, picture)
}

/// The desktop app shows the pages of `nosos-core` as `nosos-render` draws them. The web
/// shows the same pages, pixel for pixel, at both pixel ratios.
#[test]
fn a_page_is_the_picture_the_engine_draws_by_itself() {
    let bytes = two_pages();
    let (mut adapter, fonts) = opened(&bytes);
    let limits = Limits::for_engine(WebEngine::Nosos);
    for scale in [1, 2] {
        let view = Viewport {
            x: 0,
            y: 0,
            w: 816 * scale,
            h: 1056 * scale,
            scale: scale * Viewport::UNIT_SCALE,
            font_epoch: 0,
        };
        let surface = adapter.paint(view, &limits, &fonts).unwrap();
        let session = nosos_core::edit::EditSession::open(&bytes).unwrap();
        let (pages, _) = nosos_core::layout_for_editing(session.document()).unwrap();
        let drawn = nosos_render::render_checked(
            &pages[0],
            scale as f32 * 96.0 / 72.0,
            &std::sync::atomic::AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(
            (drawn.pixmap.width(), drawn.pixmap.height()),
            (surface.w, surface.h)
        );
        assert!(drawn.pixmap.data() == surface.data, "at scale {scale}");
    }
}

#[test]
fn the_mixed_line_matches_its_golden_clusters_at_both_pixel_ratios() {
    let (mut adapter, fonts) = opened(&two_pages());
    // Every caret stop of the line: letters keep their marks, the emoji is one stop.
    let stops = [0u32, 4, 8, 14, 18, 19, 20, 21, 22, 23, 25, 27, 28, 29, 33];
    let carets: Vec<(u32, i32)> = stops
        .iter()
        .map(|byte| {
            let caret = caret_at(&adapter, &fonts, 0, *byte);
            assert_eq!(caret.point.byte, *byte, "not a stop");
            (*byte, caret.caret[0])
        })
        .collect();
    let x = |byte: u32| carets.iter().find(|stop| stop.0 == byte).unwrap().1;

    // The Arabic word is shaped right to left, one stop per letter with its marks.
    for pair in carets[..5].windows(2) {
        assert!(pair[0].1 > pair[1].1, "{carets:?}");
    }
    // The Latin letters inside it run left to right.
    assert!(x(19) < x(20) && x(20) < x(21), "{carets:?}");
    // Where the two directions meet, the caret has two places, one per side.
    let upstream = adapter
        .locate(
            TextPoint {
                block: 0,
                byte: 19,
                affinity: Affinity::Upstream,
            },
            &fonts,
        )
        .unwrap();
    assert_ne!(upstream.caret[0], x(19), "{carets:?}");
    // Every stop is on the one line, so they share a baseline.
    let line = caret_at(&adapter, &fonts, 0, 0);
    for byte in stops {
        let caret = caret_at(&adapter, &fonts, 0, byte);
        assert_eq!(
            (caret.caret[1], caret.caret[3]),
            (line.caret[1], line.caret[3])
        );
        assert_eq!(caret.bounds, line.bounds);
    }

    // Twice the pixel ratio is the same line at twice the size: the ink starts on the
    // same row, several times as much of it (thin strokes that are only grey at one
    // ratio are solid at two), and carets do not move.
    let (ink1, top1, small) = ink(&mut adapter, &fonts, line.bounds, 1);
    let (ink2, top2, large) = ink(&mut adapter, &fonts, line.bounds, 2);
    let seen = format!(
        "ink {ink1} {ink2}, from {top1} {top2}, in {:?}, carets {carets:?}\n{small}\n{large}",
        line.bounds
    );
    assert!(ink1 > 50, "{seen}");
    assert!(ink2 > ink1 * 3 && ink2 < ink1 * 8, "{seen}");
    // A row of the small picture is two rows of the large one, so the ink starts in one
    // of those two. That is closer than the three rows the first dark row was held to.
    assert!((top1 * 2..=top1 * 2 + 1).contains(&top2), "{seen}");
    assert_eq!(caret_at(&adapter, &fonts, 0, 14).caret[0], x(14));

    assert_eq!(
        (carets.as_slice(), (ink1, ink2)),
        (GOLDEN_CARETS, GOLDEN_INK),
        "caret stops and ink: {seen}"
    );
}

fn typed(id: u8, block: u32, at: u32, text: &str) -> Op {
    typed_with(id, block, at, text, true, FormatPatch::default())
}

fn typed_with(id: u8, block: u32, at: u32, text: &str, join: bool, format: FormatPatch) -> Op {
    Op {
        id: [id; 16],
        command: Command::Type(Typed {
            edit: TextEdit {
                block,
                start: at,
                end: at,
                text: text.to_owned(),
            },
            join,
            format,
        }),
    }
}

#[test]
fn text_typed_with_bold_switched_on_is_bold_and_one_undo_step() {
    let (mut adapter, fonts) = opened(&two_pages());
    let english = adapter.paragraph_text(1).unwrap();
    let end = english.len() as u32;
    let bold = FormatPatch {
        bold: Some(true),
        italic: None,
        underline: None,
    };
    adapter
        .apply(&typed_with(1, 1, end, "a", false, bold), &fonts)
        .unwrap();
    adapter
        .apply(&typed_with(2, 1, end + 1, "b", true, bold), &fonts)
        .unwrap();
    assert_eq!(adapter.paragraph_text(1).unwrap(), format!("{english}ab"));
    assert_eq!(
        caret_at(&adapter, &fonts, 1, 0).runs,
        [
            MarkRun { end, marks: 0 },
            MarkRun {
                end: end + 2,
                marks: marks::BOLD,
            },
        ]
    );
    // Switching bold off makes what follows plain again.
    let plain = FormatPatch {
        bold: Some(false),
        ..bold
    };
    adapter
        .apply(&typed_with(3, 1, end + 2, "c", false, plain), &fonts)
        .unwrap();
    assert_eq!(
        caret_at(&adapter, &fonts, 1, 0).runs,
        [
            MarkRun { end, marks: 0 },
            MarkRun {
                end: end + 2,
                marks: marks::BOLD,
            },
            MarkRun {
                end: end + 3,
                marks: 0,
            },
        ]
    );
    adapter.apply(&doc(4, DocEdit::Undo), &fonts).unwrap();
    assert_eq!(adapter.paragraph_text(1).unwrap(), format!("{english}ab"));
    // The bold run was typed as one step.
    adapter.apply(&doc(5, DocEdit::Undo), &fonts).unwrap();
    assert_eq!(adapter.paragraph_text(1).unwrap(), english);
}

#[test]
fn a_typing_run_is_one_undo_step_and_anything_else_breaks_it() {
    let (mut adapter, fonts) = opened(&two_pages());
    let english = adapter.paragraph_text(1).unwrap();

    // The first character starts the run; the shell says the next ones continue it.
    adapter.apply(&replace(1, 1, 0, 0, "a"), &fonts).unwrap();
    adapter.apply(&typed(2, 1, 1, "b"), &fonts).unwrap();
    adapter.apply(&typed(3, 1, 2, "c"), &fonts).unwrap();
    assert_eq!(adapter.paragraph_text(1).unwrap(), format!("abc{english}"));
    adapter.apply(&doc(4, DocEdit::Undo), &fonts).unwrap();
    assert_eq!(adapter.paragraph_text(1).unwrap(), english);
    adapter.apply(&doc(5, DocEdit::Redo), &fonts).unwrap();
    assert_eq!(adapter.paragraph_text(1).unwrap(), format!("abc{english}"));

    // A plain text edit always starts a new step, even right after the run.
    adapter.apply(&replace(6, 1, 3, 3, "d"), &fonts).unwrap();
    adapter.apply(&doc(7, DocEdit::Undo), &fonts).unwrap();
    assert_eq!(adapter.paragraph_text(1).unwrap(), format!("abc{english}"));

    // Typing somewhere else does not join the run, whatever the shell says.
    adapter.apply(&replace(8, 1, 0, 0, "x"), &fonts).unwrap();
    adapter.apply(&typed(9, 1, 5, "y"), &fonts).unwrap();
    adapter.apply(&doc(10, DocEdit::Undo), &fonts).unwrap();
    assert_eq!(adapter.paragraph_text(1).unwrap(), format!("xabc{english}"));

    // Neither does a format in between.
    adapter.apply(&replace(11, 1, 0, 0, "p"), &fonts).unwrap();
    adapter
        .apply(
            &doc(
                12,
                DocEdit::Format {
                    block: 1,
                    start: 0,
                    end: 1,
                    patch: BOLD,
                },
            ),
            &fonts,
        )
        .unwrap();
    adapter.apply(&typed(13, 1, 1, "q"), &fonts).unwrap();
    adapter.apply(&doc(14, DocEdit::Undo), &fonts).unwrap();
    assert_eq!(
        adapter.paragraph_text(1).unwrap(),
        format!("pxabc{english}")
    );

    // A typed line ending is a new paragraph, never part of a run.
    let blocks = adapter.block_count();
    adapter.apply(&typed(15, 1, 1, "\n"), &fonts).unwrap();
    assert_eq!(adapter.block_count(), blocks + 1);
}

#[test]
fn a_caret_says_how_its_paragraph_is_formatted() {
    let (mut adapter, fonts) = opened(&two_pages());
    let english = adapter.paragraph_text(1).unwrap();
    let plain = caret_at(&adapter, &fonts, 1, 0);
    assert_eq!(plain.list, None);
    assert_eq!(
        plain.runs,
        [MarkRun {
            end: english.len() as u32,
            marks: 0,
        }]
    );
    adapter
        .apply(
            &doc(
                1,
                DocEdit::Format {
                    block: 1,
                    start: 0,
                    end: 6,
                    patch: FormatPatch {
                        bold: Some(true),
                        italic: None,
                        underline: Some(true),
                    },
                },
            ),
            &fonts,
        )
        .unwrap();
    assert_eq!(
        caret_at(&adapter, &fonts, 1, 0).runs,
        [
            MarkRun {
                end: 6,
                marks: marks::BOLD | marks::UNDERLINE,
            },
            MarkRun {
                end: english.len() as u32,
                marks: 0,
            },
        ]
    );
    // Arabic keeps its own bold.
    adapter
        .apply(
            &doc(
                2,
                DocEdit::Format {
                    block: 0,
                    start: 0,
                    end: MIXED.len() as u32,
                    patch: BOLD,
                },
            ),
            &fonts,
        )
        .unwrap();
    let arabic = caret_at(&adapter, &fonts, 0, 0);
    assert!(arabic.runs.iter().all(|run| run.marks & marks::BOLD != 0));
}

/// Bold taken away is written where the style of the paragraph would bring it back, for
/// Latin letters and for Arabic ones, and not where the text is plain by itself.
#[test]
fn bold_taken_away_stays_away_in_a_bold_style() {
    let styles = format!(
        "<w:styles xmlns:w=\"{W}\"><w:style w:type=\"paragraph\" w:styleId=\"Strong1\">\
         <w:name w:val=\"Strong1\"/><w:rPr><w:b/><w:bCs/><w:i/><w:iCs/></w:rPr></w:style></w:styles>"
    );
    let styled =
        "<w:p><w:pPr><w:pStyle w:val=\"Strong1\"/></w:pPr><w:r><w:t>Latin</w:t></w:r></w:p>";
    let related: Related = (
        "styles.xml",
        "styles",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml",
        styles.into_bytes(),
    );
    let body = format!("{styled}{}", paragraph("Plain", false));
    let (mut adapter, fonts) = opened(&docx_related(&body, Some(&related)));
    let both = marks::BOLD | marks::ITALIC;
    assert_eq!(caret_at(&adapter, &fonts, 0, 0).runs[0].marks, both);
    for block in [0, 1] {
        let patch = FormatPatch {
            bold: Some(false),
            italic: Some(false),
            underline: Some(false),
        };
        let edit = DocEdit::Format {
            block,
            start: 0,
            end: 5,
            patch,
        };
        adapter.apply(&doc(block as u8 + 1, edit), &fonts).unwrap();
    }
    let saved = adapter.export(LocalFormat::Docx).unwrap();
    let xml = String::from_utf8(unzip(&saved)["word/document.xml"].clone()).unwrap();
    let (styled, plain) = xml.split_once("</w:p>").unwrap();
    for off in ["b", "bCs", "i", "iCs"] {
        assert!(styled.contains(&format!("<w:{off} w:val=\"0\"/>")), "{xml}");
    }
    assert!(
        !plain.contains("<w:b ") && !plain.contains("<w:b/>"),
        "{xml}"
    );
    let (adapter, fonts) = opened(&saved);
    for block in [0, 1] {
        assert_eq!(caret_at(&adapter, &fonts, block, 0).runs[0].marks, 0);
    }
}

fn list_item(text: &str, level: u8) -> String {
    format!(
        "<w:p><w:pPr><w:numPr><w:ilvl w:val=\"{level}\"/><w:numId w:val=\"1\"/></w:numPr></w:pPr>\
         <w:r><w:t xml:space=\"preserve\">{text}</w:t></w:r></w:p>"
    )
}

#[test]
fn a_list_item_changing_level_shows_its_new_number_and_renumbers_the_list_at_once() {
    let mut body = list_item("Alpha", 0);
    body.push_str(&list_item("Beta", 0));
    body.push_str(&list_item("Gamma", 0));
    body.push_str(&paragraph("After", false));
    let (mut adapter, fonts) = opened(&docx(&body));
    let texts = |adapter: &NososAdapter| {
        (0..3)
            .map(|block| adapter.paragraph_text(block).unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(texts(&adapter), ["1.  Alpha", "2.  Beta", "3.  Gamma"]);

    // Tab on the second item: it is the first of its level, and the third item
    // follows the first. Every item of the list is described again.
    let patch = adapter
        .apply(
            &doc(
                1,
                DocEdit::List {
                    block: 1,
                    level: Some(1),
                },
            ),
            &fonts,
        )
        .unwrap();
    assert_eq!(texts(&adapter), ["1.  Alpha", "1.  Beta", "2.  Gamma"]);
    assert_eq!(patch.upserts.len(), 3);
    let beta = caret_at(&adapter, &fonts, 1, 0);
    assert_eq!(beta.text, "1.  Beta");
    assert_eq!(beta.list, Some(1));
    // Shift+Tab puts it back, numbers and all.
    adapter
        .apply(
            &doc(
                2,
                DocEdit::List {
                    block: 1,
                    level: Some(0),
                },
            ),
            &fonts,
        )
        .unwrap();
    assert_eq!(texts(&adapter), ["1.  Alpha", "2.  Beta", "3.  Gamma"]);
    // Leaving the list renumbers the items after it.
    adapter
        .apply(
            &doc(
                3,
                DocEdit::List {
                    block: 0,
                    level: None,
                },
            ),
            &fonts,
        )
        .unwrap();
    assert_eq!(texts(&adapter), ["Alpha", "1.  Beta", "2.  Gamma"]);
    // One undo takes back the numbers with the change.
    adapter.apply(&doc(4, DocEdit::Undo), &fonts).unwrap();
    assert_eq!(texts(&adapter), ["1.  Alpha", "2.  Beta", "3.  Gamma"]);
}

#[test]
fn enter_in_a_list_item_starts_the_next_item_and_a_join_renumbers_as_in_word() {
    let mut body = list_item("AlphaX", 0);
    body.push_str(&list_item("Beta", 0));
    body.push_str(&paragraph("After", false));
    let (mut adapter, fonts) = opened(&docx(&body));
    let texts = |adapter: &NososAdapter| {
        (0..adapter.block_count() as u32)
            .map(|block| adapter.paragraph_text(block).unwrap())
            .collect::<Vec<_>>()
    };
    // Enter between "Alpha" and "X": X is the second item and Beta the third.
    let patch = adapter
        .apply(
            &doc(
                1,
                DocEdit::Split {
                    block: 0,
                    offset: "1.  Alpha".len() as u32,
                },
            ),
            &fonts,
        )
        .unwrap();
    assert_eq!(texts(&adapter), ["1.  Alpha", "2.  X", "3.  Beta", "After"]);
    // Blocks moved: the shell describes the document again.
    assert_eq!(patch.status, PatchStatus::Partial);
    assert_eq!(caret_at(&adapter, &fonts, 1, 0).list, Some(0));
    // Joining "X" to the item before keeps its text, not its marker.
    adapter
        .apply(&doc(2, DocEdit::MergePrevious { block: 1 }), &fonts)
        .unwrap();
    assert_eq!(texts(&adapter), ["1.  AlphaX", "2.  Beta", "After"]);
    adapter.apply(&doc(3, DocEdit::Undo), &fonts).unwrap();
    assert_eq!(texts(&adapter), ["1.  Alpha", "2.  X", "3.  Beta", "After"]);
}

#[test]
fn list_items_in_a_table_are_described_again_when_the_list_is_renumbered() {
    let mut body = list_item("A", 0);
    body.push_str(&list_item("B", 0));
    body.push_str("<w:tbl><w:tr><w:tc>");
    body.push_str(&list_item("Cell", 0));
    body.push_str("</w:tc></w:tr></w:tbl>");
    body.push_str(&paragraph("After", false));
    let (mut adapter, fonts) = opened(&docx(&body));
    let patch = adapter
        .apply(
            &doc(
                1,
                DocEdit::List {
                    block: 1,
                    level: Some(1),
                },
            ),
            &fonts,
        )
        .unwrap();
    assert!(
        patch
            .upserts
            .iter()
            .any(|node| node.role == Role::Cell && node.text == "2.  Cell"),
        "{:?}",
        patch.upserts
    );
}

#[test]
fn a_list_item_changes_level_and_leaves_its_list_as_one_undo_step_each() {
    let mut body = list_item("Item", 0);
    body.push_str(
        "<w:p><w:pPr><w:numPr><w:ilvl w:val=\"0\"/><w:numId w:val=\"1\"/></w:numPr></w:pPr></w:p>",
    );
    body.push_str(&paragraph("After", false));
    let (mut adapter, fonts) = opened(&docx(&body));

    let item = caret_at(&adapter, &fonts, 0, 0);
    assert_eq!(item.list, Some(0));
    assert!(item.text.ends_with("Item"), "{:?}", item.text);
    // The last stretch is the text the user wrote, not the marker.
    assert_eq!(item.runs.last().unwrap().marks & marks::MARKER, 0);
    // An empty item holds nothing but its marker.
    let empty = caret_at(&adapter, &fonts, 1, 0);
    assert_eq!(empty.list, Some(0));
    assert!(empty.runs.iter().all(|run| run.marks & marks::MARKER != 0));
    assert_eq!(caret_at(&adapter, &fonts, 2, 0).list, None);

    // Tab: one level deeper.
    adapter
        .apply(
            &doc(
                1,
                DocEdit::List {
                    block: 0,
                    level: Some(1),
                },
            ),
            &fonts,
        )
        .unwrap();
    assert_eq!(caret_at(&adapter, &fonts, 0, 0).list, Some(1));
    // Enter on the empty item: out of the list, with no marker left.
    adapter
        .apply(
            &doc(
                2,
                DocEdit::List {
                    block: 1,
                    level: None,
                },
            ),
            &fonts,
        )
        .unwrap();
    let left = caret_at(&adapter, &fonts, 1, 0);
    assert_eq!(left.list, None);
    assert_eq!(left.text, "");
    // One undo each.
    adapter.apply(&doc(3, DocEdit::Undo), &fonts).unwrap();
    assert_eq!(caret_at(&adapter, &fonts, 1, 0).list, Some(0));
    adapter.apply(&doc(4, DocEdit::Undo), &fonts).unwrap();
    assert_eq!(caret_at(&adapter, &fonts, 0, 0).list, Some(0));

    // A paragraph outside a list, the same level, or no paragraph: refused.
    let before = adapter.fingerprint();
    for edit in [
        DocEdit::List {
            block: 2,
            level: Some(1),
        },
        DocEdit::List {
            block: 2,
            level: None,
        },
        DocEdit::List {
            block: 0,
            level: Some(0),
        },
        DocEdit::List {
            block: 9,
            level: Some(1),
        },
    ] {
        assert!(adapter.apply(&doc(5, edit), &fonts).is_err(), "{edit:?}");
        assert_eq!(adapter.fingerprint(), before, "{edit:?}");
    }
}

/// The page, the caret and what is selected, driven as the shell does it.
struct Page {
    adapter: NososAdapter,
    fonts: FontStore,
    at: CaretView,
    ops: u32,
}

fn at(block: u32, byte: u32) -> TextPoint {
    TextPoint {
        block,
        byte,
        affinity: Affinity::Downstream,
    }
}

impl Page {
    fn new(body: &str) -> Self {
        let (adapter, fonts) = opened(&docx(body));
        Self::of(adapter, fonts)
    }

    fn of(mut adapter: NososAdapter, fonts: FontStore) -> Self {
        let start = Selection {
            anchor: at(0, 0),
            focus: at(0, 0),
        };
        let at = ask(&mut adapter, &fonts, None, CaretAsk::Show(start)).unwrap();
        Self {
            adapter,
            fonts,
            at,
            ops: 0,
        }
    }

    fn selection(&self) -> Selection {
        Selection {
            anchor: self.at.anchor,
            focus: self.at.caret.point,
        }
    }

    fn ask(&mut self, what: CaretAsk) -> &CaretView {
        let cell = self.at.cell;
        self.at = ask(&mut self.adapter, &self.fonts, cell, what).unwrap();
        &self.at
    }

    fn show(&mut self, cell: Option<CellAt>, anchor: (u32, u32), focus: (u32, u32)) {
        self.at.cell = cell;
        self.ask(CaretAsk::Show(Selection {
            anchor: at(anchor.0, anchor.1),
            focus: at(focus.0, focus.1),
        }));
    }

    fn go(&mut self, motion: Motion, extend: bool) -> (u32, u32) {
        let what = CaretAsk::Move {
            selection: self.selection(),
            motion,
            extend,
            trail: self.at.trail,
            page: 500,
        };
        let point = self.ask(what).caret.point;
        (point.block, point.byte)
    }

    fn press(&mut self, x: i32, y: i32, unit: Unit) -> (u32, u32) {
        let point = Point { x, y };
        let what = CaretAsk::Hit {
            point,
            unit,
            base: None,
        };
        let point = self.ask(what).caret.point;
        (point.block, point.byte)
    }

    fn apply(&mut self, command: Command) -> Result<(), WebErrorCode> {
        self.ops += 1;
        let op = Op {
            id: u128::from(self.ops).to_le_bytes(),
            command,
        };
        self.adapter.apply(&op, &self.fonts).map(|_| ())
    }

    fn span(&mut self, change: SpanChange) -> Result<(), WebErrorCode> {
        let selection = self.selection();
        let ends = [selection.anchor, selection.focus].map(|point| (point.block, point.byte));
        self.apply(Command::Span(SpanEdit {
            from: ends[0].min(ends[1]),
            to: ends[0].max(ends[1]),
            change,
        }))
    }

    fn text(&self, block: u32) -> String {
        self.adapter.paragraph_text(block).unwrap_or_default()
    }

    fn pixels(&mut self) -> Vec<u8> {
        let limits = Limits::for_engine(WebEngine::Nosos);
        let view = Viewport {
            w: 816,
            h: 700,
            ..view(0, 1)
        };
        let surface = self.adapter.paint(view, &limits, &self.fonts).unwrap();
        surface.data
    }
}

fn ask(
    adapter: &mut NososAdapter,
    fonts: &FontStore,
    cell: Option<CellAt>,
    ask: CaretAsk,
) -> Result<CaretView, WebErrorCode> {
    let request = CaretRequest {
        cell,
        band: [-10_000, 100_000],
        ask,
    };
    EngineSession::caret(adapter, &request, fonts)
}

/// Enough words for several lines.
fn long(word: &str) -> String {
    vec![word; 60].join(" ")
}

const ARABIC_WORD: &str = "\u{643}\u{62A}\u{627}\u{628}";

#[test]
fn a_press_anywhere_finds_the_nearest_place_of_the_nearest_line_and_makes_nothing() {
    for (rtl, word) in [(false, "River"), (true, ARABIC_WORD)] {
        // Four times as long as elsewhere: the Arabic word is so narrow that sixty of them
        // are three lines at most, and the second line has to be a full one here.
        let words = vec![word; 240].join(" ");
        let body = [
            paragraph(&words, rtl),
            paragraph("", rtl),
            paragraph(word, rtl),
        ]
        .concat();
        let mut page = Page::new(&body);
        let before = page.adapter.fingerprint();
        let end = words.len() as u32;
        let [left, top, width, height] = page.at.caret.bounds;
        let line = page.at.caret.caret[3];
        assert!(height > 3 * line, "several lines");
        // In the margins: the start and the end of the line beside it.
        let middle = top + line + line / 2;
        let (a, b) = (
            page.press(left - 60, middle, Unit::Letter),
            page.press(left + width + 60, middle, Unit::Letter),
        );
        let (start, finish) = if rtl { (b, a) } else { (a, b) };
        assert_eq!((start.0, finish.0), (0, 0));
        assert!(0 < start.1 && start.1 < finish.1 && finish.1 < end);
        page.show(None, start, start);
        let home = page.go(Motion::LineStart, false);
        assert_eq!(home, start, "the start of that line");
        // Beside the short last line, its end.
        let word_end = word.len() as u32;
        page.show(None, (2, word_end), (2, word_end));
        let [_, last_top, _, last_height] = page.at.caret.bounds;
        let beyond = if rtl { left + 2 } else { left + width - 2 };
        assert_eq!(
            page.press(beyond, last_top + 4, Unit::Letter),
            (2, word_end)
        );
        // Between paragraphs: a line, the nearer one. An empty one is a line too.
        page.show(None, (1, 0), (1, 0));
        let [_, empty_top, _, empty_height] = page.at.caret.bounds;
        assert_eq!(
            page.press(left + 200, empty_top + empty_height / 2, Unit::Letter),
            (1, 0)
        );
        assert_eq!(page.press(left + 200, top - 40, Unit::Letter).0, 0);
        // Under everything: the end of the text.
        for y in [last_top + last_height + 40, 900, 20_000] {
            assert_eq!(page.press(left + 5, y, Unit::Letter), (2, word_end));
        }
        assert_eq!(page.adapter.fingerprint(), before);
        assert_eq!(page.adapter.block_count(), 3);

        // Twice takes the word, three times the paragraph.
        page.press(left + width / 2, middle, Unit::Word);
        let selected = page.selection();
        let (from, to) = (selected.anchor.byte, selected.focus.byte);
        assert_eq!(words[from as usize..to as usize].trim_end(), word);
        // Also where the pointer is on the space behind it, as in Word. The desktop app
        // has no selection by word to go by.
        let gap = word.len() as u32;
        page.show(None, (0, gap), (0, gap));
        let one = page.at.caret.caret[0];
        page.show(None, (0, gap + 1), (0, gap + 1));
        let space = (one + page.at.caret.caret[0]) / 2;
        page.press(space, top + line / 2, Unit::Word);
        let selected = page.selection();
        assert_eq!((selected.anchor.byte, selected.focus.byte), (0, gap));
        page.press(left + width / 2, middle, Unit::Paragraph);
        assert_eq!(page.selection().anchor.byte, 0);
        assert_eq!(page.at.caret.point.byte, end);
        assert!(page.at.rects.len() > 3, "{:?}", page.at.rects);
    }
}

/// Where an edit does not do what the shell would expect, the engine says where the caret is
/// afterwards, and marks the text beforehand.
#[test]
fn the_caret_is_told_after_enter_in_a_form_field_and_after_a_deletion_the_engine_does_its_way() {
    let changed = |page: &mut Page, block, byte| {
        page.at.cell = None;
        let view = page.ask(CaretAsk::Changed(at(block, byte)));
        (view.caret.point.block, view.caret.point.byte)
    };
    let has = |page: &Page, mark: u8| page.at.caret.runs.iter().any(|run| run.marks & mark != 0);
    for (rtl, word) in [(false, "River"), (true, ARABIC_WORD)] {
        let run = |text: &str| format!("<w:r><w:t xml:space=\"preserve\">{text}</w:t></w:r>");
        let split = word.chars().next().unwrap().len_utf8() as u32;
        // A field of several lines gets one more, a field of one line stays as it is.
        for (kind, line) in [("<w:text w:multiLine=\"1\"/>", "\n"), ("<w:text/>", "")] {
            let field = format!(
                "<w:p>{}<w:sdt><w:sdtPr>{kind}</w:sdtPr><w:sdtContent>{}</w:sdtContent></w:sdt></w:p>",
                run("1 "),
                run(word)
            );
            let mut page = Page::new(&[field, paragraph(word, rtl)].concat());
            assert!(has(&page, marks::FIELD), "{kind}");
            let offset = 2 + split;
            page.apply(Command::Doc(DocEdit::Split { block: 0, offset }))
                .unwrap();
            let (head, tail) = word.split_at(split as usize);
            assert_eq!(page.text(0), format!("1 {head}{line}{tail}"), "{kind}");
            assert_eq!(page.adapter.block_count(), 2);
            let there = offset + line.len() as u32;
            assert_eq!(changed(&mut page, 1, 0), (0, there), "{kind}");
        }
    }
    for sample in &SAMPLES {
        for (name, guest, parts, _) in guests(sample) {
            let (taken, stays) = match name {
                // Text a review deleted already stays, and the caret goes before it.
                "tracked changes" => (sample.gone, true),
                "a footnote" => ("", false),
                _ => continue,
            };
            // Number from 10 so the footnote mark spans two digits ("10") and erasing one
            // trailing digit exercises whole-mark deletion and caret relocation.
            let bytes = if name == "a footnote" {
                let run =
                    |text: &str| format!("<w:r><w:t xml:space=\"preserve\">{text}</w:t></w:r>");
                let body = format!(
                    "<w:p>{}{guest}{}</w:p>{}<w:sectPr><w:footnotePr><w:numStart w:val=\"10\"/></w:footnotePr></w:sectPr>",
                    run(sample.before),
                    run(sample.after),
                    paragraph("Next", false)
                );
                docx_parts(&body, &parts)
            } else {
                hosting(sample, &guest, &parts)
            };
            let (adapter, fonts) = opened(&bytes);
            let whole = adapter.paragraph_text(0).unwrap();
            let before = if stays {
                find(&adapter, 0, taken).0
            } else {
                sample.before.len()
            };
            let after = find(&adapter, 0, sample.after).0;
            assert!(before + 1 < after, "{name}: more than one letter");
            let mut page = Page::of(adapter, fonts);
            assert!(has(&page, marks::OBJECT), "{name}");
            let last = whole[..after].chars().next_back().unwrap().len_utf8();
            page.apply(Command::Doc(DocEdit::Erase {
                block: 0,
                start: (after - last) as u32,
                end: after as u32,
            }))
            .unwrap();
            let (at, text) = if stays {
                (after - last, whole.clone())
            } else {
                (before, format!("{}{}", sample.before, sample.after))
            };
            assert_eq!(page.text(0), text, "{name}");
            // Asked with the place the shell has: a letter back.
            let told = changed(&mut page, 0, (after - last) as u32);
            assert_eq!(told, (0, at as u32), "{name}");
        }
    }
}

#[test]
fn text_typed_in_the_middle_of_a_paragraph_wraps_and_moves_what_is_below() {
    for (rtl, word) in [(false, "River"), (true, ARABIC_WORD)] {
        let words = long(word);
        let mut page = Page::new(&[paragraph(&words, rtl), paragraph(word, rtl)].concat());
        page.show(None, (1, 0), (1, 0));
        let below = page.at.caret.bounds[1];
        // At the end of the first line, one letter after another.
        page.show(None, (0, 0), (0, 0));
        let first = page.at.caret.caret;
        let (_, mut byte) = page.go(Motion::LineEnd, false);
        for letter in long(word).chars() {
            let mut buffer = [0; 4];
            let text = letter.encode_utf8(&mut buffer);
            page.apply(typed(0, 0, byte, text).command).unwrap();
            byte += text.len() as u32;
        }
        let point = TextPoint {
            affinity: Affinity::Upstream,
            ..at(0, byte)
        };
        page.ask(CaretAsk::Show(Selection {
            anchor: point,
            focus: point,
        }));
        let caret = page.at.caret.caret;
        assert!(caret[1] >= first[1] + 2 * first[3], "{caret:?} {first:?}");
        assert_eq!(page.text(0).len(), 2 * words.len());
        page.show(None, (1, 0), (1, 0));
        assert!(page.at.caret.bounds[1] >= below + 2 * first[3]);
        assert_eq!(page.adapter.block_count(), 2);
    }
}

#[test]
fn up_and_down_go_line_by_line_and_keep_the_column() {
    let body = [
        paragraph(&long("River"), false),
        paragraph("Up", false),
        paragraph(&long("Shed"), false),
    ]
    .concat();
    let mut page = Page::new(&body);
    page.show(None, (0, 40), (0, 40));
    let column = page.at.caret.caret[0];
    let mut tops = vec![page.at.caret.caret[1]];
    let mut stops = vec![page.at.caret.point];
    let (mut short, mut ends) = (0, 0);
    while page.go(Motion::Down, false) != (2, long("Shed").len() as u32) {
        let caret = page.at.caret.caret;
        assert!(caret[1] > *tops.last().unwrap(), "every press is one line");
        tops.push(caret[1]);
        stops.push(page.at.caret.point);
        if page.at.caret.point.block == 1 {
            // The short line has its end only. The column is kept past it.
            assert_eq!(page.at.caret.point.byte, 2);
            short += 1;
        } else if (caret[0] - column).abs() > 12 {
            // The last line of a paragraph can end before the column. The caret stands at
            // its end then, as in Word and in the desktop app.
            let end = page.text(page.at.caret.point.block).len() as u32;
            assert_eq!(page.at.caret.point.byte, end, "{caret:?} {column}");
            assert!(caret[0] < column);
            ends += 1;
        }
        assert!(tops.len() < 40);
    }
    assert_eq!(short, 1);
    assert!(
        ends <= 2,
        "only the last line of each long paragraph: {ends}"
    );
    assert!(stops.iter().any(|point| point.block == 2));
    // And back up the same way.
    let last = stops.pop().unwrap();
    page.show(None, (last.block, last.byte), (last.block, last.byte));
    for _ in 0..stops.len() {
        page.go(Motion::Up, false);
    }
    assert_eq!(page.at.caret.point.block, 0);
    assert_eq!(page.at.caret.caret[1], tops[0]);

    // The ends of the document, of a line, and a page at a time over two pages.
    let mut page = Page::new(&{
        let mut body = String::new();
        for index in 0..70 {
            body.push_str(&paragraph(&format!("Line {index}"), false));
        }
        body
    });
    assert_eq!(page.go(Motion::End, false), (69, 7));
    assert_eq!(page.go(Motion::LineStart, false), (69, 0));
    assert_eq!(page.go(Motion::LineEnd, false), (69, 7));
    assert_eq!(page.go(Motion::Start, false), (0, 0));
    let mut pages = 0;
    while page.go(Motion::PageDown, false).0 < 69 {
        pages += 1;
        assert!(pages < 10);
    }
    assert!(pages >= 2, "{pages}");
    // Shift takes everything on the way.
    page.go(Motion::Start, true);
    assert_eq!(page.at.anchor.block, 69);
    assert_eq!(page.at.caret.point, at(0, 0));
    page.ask(CaretAsk::All);
    assert_eq!((page.at.anchor.block, page.at.anchor.byte), (0, 0));
    assert_eq!(page.at.caret.point.block, 69);
}

#[test]
fn left_and_right_go_where_the_eye_expects_in_mixed_text() {
    let text = format!("{ARABIC_WORD} ABC {ARABIC_WORD}");
    for rtl in [true, false] {
        let mut page = Page::new(&paragraph(&text, rtl));
        page.go(Motion::LineRight, false);
        let mut walks = Vec::new();
        for (motion, side) in [(Motion::Left, -1), (Motion::Right, 1)] {
            let mut bytes = vec![page.at.caret.point.byte];
            let mut places = vec![page.at.caret.caret[0]];
            for _ in 0..text.chars().count() + 4 {
                page.go(motion, false);
                let (last, next) = (places[places.len() - 1], page.at.caret.caret[0]);
                assert!(
                    (next - last) * side >= 0,
                    "{motion:?}: {last}, {next}, rtl {rtl}"
                );
                places.push(next);
                bytes.push(page.at.caret.point.byte);
            }
            let end = if side < 0 {
                Motion::LineLeft
            } else {
                Motion::LineRight
            };
            let last = page.at.caret.caret[0];
            page.go(end, false);
            assert_eq!(page.at.caret.caret[0], last, "to the end, rtl {rtl}");
            places.sort_unstable();
            places.dedup();
            walks.push((bytes, places));
        }
        assert_eq!(
            walks[0].1, walks[1].1,
            "the same places both ways, rtl {rtl}"
        );
        // Where the direction changes, one place on the page is two in the text: the end
        // of one word and the start of the next. The caret has the one of the letter it
        // just passed, as in Word and in the desktop app, whose rule this is. So a way
        // passes one of the two, and both ways together pass every place there is.
        for (byte, _) in text.char_indices() {
            let byte = byte as u32;
            assert!(
                walks.iter().any(|(bytes, _)| bytes.contains(&byte)),
                "{byte} of {walks:?}, rtl {rtl}"
            );
        }
    }
}

#[test]
fn a_selection_over_paragraphs_is_changed_copied_and_taken_back_as_one() {
    let body = [
        paragraph("First line", false),
        paragraph(MIXED, true),
        paragraph("Third line", false),
        paragraph("After", false),
    ]
    .concat();
    let mut page = Page::new(&body);
    let before = page.adapter.fingerprint().unwrap();
    page.show(None, (0, 6), (2, 5));
    let selection = page.selection();
    let copied = page
        .adapter
        .copy_text(None, selection, &page.fonts)
        .unwrap();
    assert_eq!(copied, format!("line\n{MIXED}\nThird"));
    assert!(page.at.rects.len() >= 3);

    let bold = SpanChange::Format(BOLD);
    page.span(bold).unwrap();
    page.show(None, (0, 6), (2, 5));
    assert_eq!(page.at.marks & marks::BOLD, marks::BOLD);
    page.span(SpanChange::Clear).unwrap();
    page.show(None, (0, 6), (2, 5));
    assert_eq!(page.at.marks, 0);

    page.span(SpanChange::Replace("x\ny".to_owned())).unwrap();
    assert_eq!(page.adapter.block_count(), 3);
    assert_eq!(page.text(0), "First x");
    assert_eq!(page.text(1), "y line");
    assert_eq!(page.text(2), "After");
    page.apply(Command::Doc(DocEdit::Undo)).unwrap();
    assert_eq!(page.text(1), MIXED);
    page.apply(Command::Doc(DocEdit::Undo)).unwrap();
    page.apply(Command::Doc(DocEdit::Undo)).unwrap();
    assert_eq!(page.adapter.fingerprint(), Some(before));

    // Everything taken away leaves an empty document to type in.
    page.ask(CaretAsk::All);
    page.span(SpanChange::Replace(String::new())).unwrap();
    assert_eq!(
        (page.adapter.block_count(), page.text(0)),
        (1, String::new())
    );
}

fn table() -> String {
    let cell = |text: &str, rtl| format!("<w:tc>{}</w:tc>", paragraph(text, rtl));
    format!(
        "<w:tbl><w:tblGrid><w:gridCol w:w=\"4000\"/><w:gridCol w:w=\"4000\"/></w:tblGrid>\
         <w:tr>{}{}</w:tr><w:tr>{}{}</w:tr></w:tbl>",
        cell("River Shed", false),
        cell(ARABIC_WORD, true),
        cell("C1", false),
        cell("D1", false)
    )
}

#[test]
fn a_cell_takes_the_caret_text_and_tab_and_the_body_stays_as_it_was() {
    let body = [
        paragraph("Heading", false),
        table(),
        paragraph("After", false),
    ]
    .concat();
    let mut page = Page::new(&body);
    let before = page.adapter.fingerprint().unwrap();
    // Down from the heading goes into the table, and on through it.
    page.go(Motion::Down, false);
    let cell = |row, col| CellAt { block: 1, row, col };
    assert_eq!(page.at.cell, Some(cell(0, 0)));
    let [left, top, _, line] = page.at.caret.caret;
    page.go(Motion::Down, false);
    assert_eq!(page.at.cell, Some(cell(1, 0)));
    page.go(Motion::Down, false);
    assert_eq!((page.at.cell, page.at.caret.point.block), (None, 2));

    // A press in the first cell is in that cell, not in the heading above it.
    assert_eq!(
        page.press(left + 2000 / 15, top + line / 2, Unit::Letter),
        (0, 10)
    );
    assert_eq!(page.at.cell, Some(cell(0, 0)));
    assert_eq!(page.at.caret.text, "River Shed");
    let inside = |command| Command::Within(cell(0, 0), Box::new(command));
    page.apply(inside(typed(0, 0, 10, "s").command)).unwrap();
    page.show(Some(cell(0, 0)), (0, 11), (0, 11));
    assert_eq!(page.at.caret.text, "River Sheds");
    page.apply(inside(Command::Doc(DocEdit::Split {
        block: 0,
        offset: 5,
    })))
    .unwrap();
    page.show(Some(cell(0, 0)), (0, 0), (1, 3));
    assert_eq!(page.at.caret.blocks, 2);
    let selection = page.selection();
    let copied = page
        .adapter
        .copy_text(page.at.cell, selection, &page.fonts)
        .unwrap();
    assert_eq!(copied, "River\n Sh");
    page.apply(inside(Command::Span(SpanEdit {
        from: (0, 0),
        to: (1, 3),
        change: SpanChange::Replace("Pu".to_owned()),
    })))
    .unwrap();
    page.show(Some(cell(0, 0)), (0, 2), (0, 2));
    assert_eq!(page.at.caret.text, "Pueds");
    assert_eq!(
        (page.text(0), page.text(2)),
        ("Heading".into(), "After".into())
    );

    // It is in the file, and every step can be taken back.
    let saved = page.adapter.export(LocalFormat::Docx).unwrap();
    let kept = nosos_core::parse(&saved).unwrap();
    let nosos_core::Block::Table(rows) = &kept.blocks[1] else {
        panic!("the table is still there");
    };
    let text: String = rows[0][0].paragraphs[0]
        .runs
        .iter()
        .map(|run| &*run.text)
        .collect();
    assert_eq!(text, "Pueds");
    for _ in 0..3 {
        page.apply(Command::Doc(DocEdit::Undo)).unwrap();
    }
    assert_eq!(page.adapter.fingerprint(), Some(before));

    // Tab goes from cell to cell, back again, and stays in the last one.
    page.show(Some(cell(0, 0)), (0, 0), (0, 0));
    for (row, col) in [(0, 1), (1, 0), (1, 1), (1, 1)] {
        page.go(Motion::NextCell, false);
        assert_eq!(page.at.cell, Some(cell(row, col)));
    }
    page.apply(Command::Doc(DocEdit::AddRow { block: 1 }))
        .unwrap();
    page.go(Motion::NextCell, false);
    assert_eq!(page.at.cell, Some(cell(2, 0)));
    page.go(Motion::PreviousCell, false);
    assert_eq!(page.at.cell, Some(cell(1, 1)));

    // Text over the whole table is refused and nothing changes.
    page.show(None, (0, 2), (2, 1));
    let now = page.adapter.fingerprint();
    assert_eq!(
        page.span(SpanChange::Replace("x".to_owned())),
        Err(WebErrorCode::Unsupported)
    );
    assert_eq!(page.adapter.fingerprint(), now);
}

#[test]
fn an_unfinished_word_is_drawn_and_leaves_no_trace() {
    let body = [
        paragraph(MIXED, true),
        table(),
        paragraph("Third line", false),
    ]
    .concat();
    let mut page = Page::new(&body);
    let before = page.adapter.fingerprint();
    let clean = page.pixels();
    let places = [
        (None, (0, MIXED.len() as u32), (0, MIXED.len() as u32)),
        (None, (2, 2), (2, 5)),
        (
            Some(CellAt {
                block: 1,
                row: 0,
                col: 1,
            }),
            (0, 0),
            (0, 0),
        ),
    ];
    for (cell, anchor, focus) in places {
        page.show(cell, anchor, focus);
        let selection = page.selection();
        for text in ["\u{643}", ARABIC_WORD] {
            page.ask(CaretAsk::Compose {
                selection,
                text: text.to_owned(),
                caret: text.len() as u32,
            });
            assert!(page.pixels() != clean, "the word is on the page");
            assert_eq!(page.adapter.fingerprint(), before);
        }
        // Given up.
        page.at.cell = cell;
        page.ask(CaretAsk::Show(selection));
        assert!(page.pixels() == clean, "no trace is left");
        assert_eq!(page.adapter.fingerprint(), before);
        assert_eq!(
            page.apply(Command::Doc(DocEdit::Undo)),
            Err(WebErrorCode::Conflict)
        );
        // Saving in the middle of a word saves the document without it.
        page.ask(CaretAsk::Compose {
            selection,
            text: ARABIC_WORD.to_owned(),
            caret: 0,
        });
        assert_eq!(page.adapter.export(LocalFormat::Docx).unwrap(), docx(&body));
        page.at.cell = cell;
        page.ask(CaretAsk::Show(selection));
    }
}

#[test]
fn the_page_typed_letter_by_letter_is_the_page_opened_with_that_text() {
    for (rtl, text) in [
        (false, "A typed line".to_owned()),
        (true, long(ARABIC_WORD)),
    ] {
        let mut page = Page::new(&[paragraph("", rtl), paragraph("After", false)].concat());
        let mut byte = 0;
        for letter in text.chars() {
            let mut buffer = [0; 4];
            let letter = letter.encode_utf8(&mut buffer);
            page.apply(typed_with(0, 0, byte, letter, byte > 0, FormatPatch::default()).command)
                .unwrap();
            byte += letter.len() as u32;
            // The picture is drawn on the way, as it is for a person who types.
            if byte % 16 == 0 {
                page.pixels();
            }
        }
        let typed = page.pixels();
        let saved = page.adapter.export(LocalFormat::Docx).unwrap();
        let (adapter, fonts) = opened(&saved);
        page.adapter = adapter;
        page.fonts = fonts;
        assert!(page.pixels() == typed, "rtl {rtl}");
    }
}

#[test]
fn a_question_about_a_place_that_is_gone_is_refused() {
    let mut page = Page::new(&paragraph("Only", false));
    let nowhere = Selection {
        anchor: at(5, 0),
        focus: at(5, 0),
    };
    let missing = CellAt {
        block: 0,
        row: 0,
        col: 0,
    };
    for (cell, selection) in [(None, nowhere), (Some(missing), page.selection())] {
        assert!(ask(
            &mut page.adapter,
            &page.fonts,
            cell,
            CaretAsk::Show(selection)
        )
        .is_err());
    }
    assert_eq!(page.at.trail, Trail::default());

    // A table is there and has no paragraph of its own: the shell goes on behind it.
    let (mut adapter, fonts) = opened(&docx(&[table(), paragraph("After", false)].concat()));
    let mut show = |block| {
        let start = Selection {
            anchor: at(block, 0),
            focus: at(block, 0),
        };
        ask(&mut adapter, &fonts, None, CaretAsk::Show(start)).map(|view| view.caret.text)
    };
    assert_eq!(show(0), Err(WebErrorCode::Unsupported));
    assert_eq!(show(1), Ok("After".to_owned()));
    assert_eq!(show(2), Err(WebErrorCode::Conflict));
}
/// The main part of a saved file.
fn main_xml(bytes: &[u8]) -> String {
    String::from_utf8(unzip(bytes)["word/document.xml"].clone()).unwrap()
}

fn erase(id: u8, block: u32, start: usize, end: usize) -> Op {
    let (start, end) = (start as u32, end as u32);
    doc(id, DocEdit::Erase { block, start, end })
}

/// Bytes `start..end` of `wanted` in body paragraph `block`.
fn find(adapter: &NososAdapter, block: u32, wanted: &str) -> (usize, usize) {
    let text = adapter.paragraph_text(block).unwrap();
    let start = text
        .find(wanted)
        .unwrap_or_else(|| panic!("no {wanted:?} in {text:?}"));
    (start, start + wanted.len())
}

/// Every part except the document itself is the same, byte for byte, and none is gone.
fn same_parts(what: &str, before: &[u8], after: &[u8]) {
    let (before, after) = (unzip(before), unzip(after));
    let names = |parts: &std::collections::BTreeMap<String, Vec<u8>>| {
        parts.keys().cloned().collect::<Vec<_>>()
    };
    assert_eq!(names(&before), names(&after), "{what}");
    for (name, data) in &before {
        if name != "word/document.xml" {
            assert!(after[name] == *data, "{what}: {name} changed");
        }
    }
}

/// The text of a file by what tracked changes say of it: text that is just there, text
/// they inserted and text they deleted.
fn by_change(bytes: &[u8]) -> [String; 3] {
    let mut texts = <[String; 3]>::default();
    for block in &nosos_core::parse(bytes).unwrap().blocks {
        let nosos_core::Block::Paragraph(paragraph) = block else {
            continue;
        };
        for run in &paragraph.runs {
            let kind = match run.format.change {
                None | Some(nosos_core::Change::Comment) => 0,
                Some(nosos_core::Change::Insertion) => 1,
                Some(nosos_core::Change::Deletion) => 2,
            };
            texts[kind].push_str(&run.text);
        }
    }
    texts
}

/// Word's "Restrict editing" and a digital signature are kept: the file is read, no edit
/// is taken, and what is saved is the file as it came. The desktop app opens a restricted
/// file the same way.
#[test]
fn a_restricted_and_a_signed_file_are_only_read_and_say_why() {
    let body = paragraph("Agreed text", false);
    let settings = |protection: &str| -> Related {
        (
            "settings.xml",
            "settings",
            "application/vnd.openxmlformats-officedocument.wordprocessingml.settings+xml",
            format!("<w:settings xmlns:w=\"{W}\">{protection}</w:settings>").into_bytes(),
        )
    };
    let on = "<w:documentProtection w:edit=\"readOnly\" w:enforcement=\"1\"/>";
    let off = "<w:documentProtection w:edit=\"readOnly\" w:enforcement=\"0\"/>";
    let mut parts = unzip(&docx(&body));
    parts.insert(
        "_xmlsignatures/sig1.xml".into(),
        b"<Signature xmlns=\"http://www.w3.org/2000/09/xmldsig#\"/>".to_vec(),
    );
    let parts: Vec<(&str, &[u8])> = parts
        .iter()
        .map(|(name, data)| (name.as_str(), data.as_slice()))
        .collect();
    let signed = zip_with(&parts, None);
    for (bytes, reason) in [
        (signed, PatchStatus::Signed),
        (
            docx_related(&body, Some(&settings(on))),
            PatchStatus::Restricted,
        ),
    ] {
        let mut adapter = NososAdapter::new(clock);
        let fonts = fonts();
        assert!(!adapter.open(LocalFormat::Docx, &bytes).unwrap().editable);
        assert_eq!(adapter.describe(all(9), &fonts).unwrap().status, reason);
        assert_eq!(
            adapter.apply(&replace(1, 0, 0, 0, "x"), &fonts).err(),
            Some(WebErrorCode::Unsupported)
        );
        let heading = Command::Span(SpanEdit {
            from: (0, 0),
            to: (0, 0),
            change: SpanChange::Paragraph(ParagraphFormat::Heading1),
        });
        let op = Op {
            id: [2; 16],
            command: heading,
        };
        assert_eq!(
            adapter.apply(&op, &fonts).err(),
            Some(WebErrorCode::Unsupported)
        );
        assert_eq!(adapter.paragraph_text(0).unwrap(), "Agreed text");
        assert_eq!(adapter.export(LocalFormat::Docx).unwrap(), bytes);
    }
    // A restriction that is written down and switched off holds nobody back.
    let (mut adapter, fonts) = opened(&docx_related(&body, Some(&settings(off))));
    adapter.apply(&replace(1, 0, 0, 0, "x"), &fonts).unwrap();
}

/// A file whose root gives the prefix `w` to something else is a valid one. The engine
/// does not write into it. It says so, and the text and the original stay.
#[test]
fn a_file_the_writer_refuses_says_so_and_loses_nothing() {
    let mut parts = unzip(&docx(&paragraph("Written elsewhere", false)));
    let xml = String::from_utf8(parts["word/document.xml"].clone()).unwrap();
    let xml = xml
        .replace("<w:", "<x:")
        .replace("</w:", "</x:")
        .replace("xmlns:w=", "xmlns:w=\"urn:example:other\" xmlns:x=");
    parts.insert("word/document.xml".into(), xml.into_bytes());
    let parts: Vec<(&str, &[u8])> = parts
        .iter()
        .map(|(name, data)| (name.as_str(), data.as_slice()))
        .collect();
    let bytes = zip_with(&parts, None);
    let (mut adapter, fonts) = opened(&bytes);
    assert_eq!(adapter.export(LocalFormat::Docx).unwrap(), bytes);
    adapter
        .apply(&replace(1, 0, 0, 0, "New: "), &fonts)
        .unwrap();
    assert_eq!(
        adapter.export(LocalFormat::Docx),
        Err(WebErrorCode::UnsafeExport)
    );
    assert_eq!(adapter.paragraph_text(0).unwrap(), "New: Written elsewhere");
    adapter.apply(&doc(2, DocEdit::Undo), &fonts).unwrap();
    assert_eq!(adapter.export(LocalFormat::Docx).unwrap(), bytes);
}

/// Ctrl+Backspace takes words nobody selected. An old text box that stands between them
/// is not one of them, as in the desktop app.
#[test]
fn deleting_words_and_letters_leaves_the_text_box_between_them() {
    let shape = "<w:pict><v:shape xmlns:v=\"urn:schemas-microsoft-com:vml\" \
         style=\"width:100pt;height:50pt\"><v:textbox><w:txbxContent><w:p><w:r>\
         <w:t>In the box</w:t></w:r></w:p></w:txbxContent></v:textbox></v:shape></w:pict>";
    for (first, last) in [
        ("See", "below"),
        (
            "\u{627}\u{646}\u{638}\u{631}",
            "\u{623}\u{62F}\u{646}\u{627}\u{647}",
        ),
    ] {
        let run = |text: &str| format!("<w:r><w:t xml:space=\"preserve\">{text}</w:t></w:r>");
        let bytes = docx(&format!(
            "<w:p>{}<w:r>{shape}</w:r>{}</w:p>",
            run(&format!("{first} ")),
            run(&format!(" {last}"))
        ));
        // Back over the word before the caret, over one letter, and on over one.
        let whole = format!("{first}  ").len();
        for (start, end) in [(0, whole), (whole - 1, whole), (whole - 2, whole - 1)] {
            let (mut adapter, fonts) = opened(&bytes);
            let what = format!("{first}, {start}..{end}");
            let mut left = adapter.paragraph_text(0).unwrap();
            assert_eq!(left, format!("{first}  {last}"), "{what}");
            adapter.apply(&erase(1, 0, start, end), &fonts).unwrap();
            left.replace_range(start..end, "");
            assert_eq!(adapter.paragraph_text(0).unwrap(), left, "{what}");
            let saved = adapter.export(LocalFormat::Docx).unwrap();
            assert!(
                main_xml(&saved).contains(shape),
                "{what}: {}",
                main_xml(&saved)
            );
            let (reopened, _) = opened(&saved);
            assert_eq!(reopened.paragraph_text(0).unwrap(), left, "{what}");
            // One undo step, and the file is what it was.
            adapter.apply(&doc(2, DocEdit::Undo), &fonts).unwrap();
            assert_eq!(adapter.export(LocalFormat::Docx).unwrap(), bytes, "{what}");
        }
    }
    // A place inside a letter and a stretch past the end are refused.
    let (mut adapter, fonts) = opened(&two_pages());
    for (start, end) in [(0, 2), (0, 9999)] {
        assert_eq!(
            adapter.apply(&erase(1, 0, start, end), &fonts).err(),
            Some(WebErrorCode::Conflict)
        );
    }
}

#[test]
fn bold_taken_back_leaves_the_file_byte_for_byte() {
    let bytes = two_pages();
    let (mut adapter, fonts) = opened(&bytes);
    for block in [0, 1] {
        let end = adapter.paragraph_text(block).unwrap().len() as u32;
        let edit = DocEdit::Format {
            block,
            start: 0,
            end,
            patch: BOLD,
        };
        adapter.apply(&doc(1, edit), &fonts).unwrap();
        assert_ne!(adapter.export(LocalFormat::Docx).unwrap(), bytes);
        adapter.apply(&doc(2, DocEdit::Undo), &fonts).unwrap();
        assert_eq!(adapter.export(LocalFormat::Docx).unwrap(), bytes);
    }
}

/// Clear formatting on Arabic letters, which have switches of their own (`bCs`, `iCs`),
/// set on the letters or by the style of the paragraph.
#[test]
fn clearing_the_format_of_arabic_text_leaves_it_plain_and_right_to_left() {
    let styles = format!(
        "<w:styles xmlns:w=\"{W}\"><w:style w:type=\"paragraph\" w:styleId=\"Strong1\">\
         <w:name w:val=\"Strong1\"/><w:rPr><w:b/><w:bCs/><w:i/><w:iCs/></w:rPr></w:style></w:styles>"
    );
    let related: Related = (
        "styles.xml",
        "styles",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml",
        styles.into_bytes(),
    );
    let text = "\u{646}\u{635} \u{639}\u{631}\u{628}\u{64A}";
    let body = format!(
        "<w:p><w:pPr><w:bidi/></w:pPr><w:r><w:rPr><w:b/><w:bCs/><w:i/><w:iCs/><w:u w:val=\"single\"/>\
         <w:rtl/></w:rPr><w:t>{text}</w:t></w:r></w:p>\
         <w:p><w:pPr><w:pStyle w:val=\"Strong1\"/><w:bidi/></w:pPr><w:r><w:rPr><w:rtl/></w:rPr>\
         <w:t>{text}</w:t></w:r></w:p>"
    );
    let bytes = docx_related(&body, Some(&related));
    let (mut adapter, fonts) = opened(&bytes);
    for block in [0, 1] {
        let before = caret_at(&adapter, &fonts, block, 0);
        assert!(before.runs[0].marks & marks::BOLD != 0, "{:?}", before.runs);
        let edit = DocEdit::Format {
            block,
            start: 0,
            end: text.len() as u32,
            patch: FormatPatch {
                bold: Some(false),
                italic: Some(false),
                underline: Some(false),
            },
        };
        adapter.apply(&doc(block as u8 + 1, edit), &fonts).unwrap();
    }
    let saved = adapter.export(LocalFormat::Docx).unwrap();
    same_parts("cleared", &bytes, &saved);
    let xml = main_xml(&saved);
    assert_eq!(xml.matches("<w:rtl/>").count(), 2, "{xml}");
    assert_eq!(xml.matches("<w:bidi/>").count(), 2, "{xml}");
    let (reopened, fonts) = opened(&saved);
    for block in [0, 1] {
        let caret = caret_at(&reopened, &fonts, block, 0);
        assert_eq!(caret.text, text);
        assert!(caret.rtl);
        assert!(caret.runs.iter().all(|run| run.marks == 0), "{xml}");
    }
}

/// Text around and inside what a review, a note or a picture put in a paragraph.
struct Sample {
    before: &'static str,
    inside: &'static str,
    gone: &'static str,
    after: &'static str,
}

const SAMPLES: [Sample; 2] = [
    Sample {
        before: "First second",
        inside: "inserted",
        gone: "deleted",
        after: "third fourth",
    },
    Sample {
        before: "\u{627}\u{644}\u{623}\u{648}\u{644} \u{627}\u{644}\u{62B}\u{627}\u{646}\u{64A}",
        inside: "\u{645}\u{636}\u{627}\u{641}",
        gone: "\u{645}\u{62D}\u{630}\u{648}\u{641}",
        after:
            "\u{627}\u{644}\u{62B}\u{627}\u{644}\u{62B} \u{627}\u{644}\u{631}\u{627}\u{628}\u{639}",
    },
];

/// The byte after the second letter of `text`.
fn second(text: &str) -> usize {
    text.char_indices().nth(2).unwrap().0
}

/// See [`guests`].
type Guest = (&'static str, String, Vec<Related>, Vec<&'static str>);

/// Everything a paragraph can hold that the page only shows: its name, its markup, the
/// part it refers to and the marks that must be there once afterwards.
fn guests(sample: &Sample) -> Vec<Guest> {
    let mark = "w:author=\"a\" w:date=\"2026-01-01T00:00:00Z\"";
    let main = "application/vnd.openxmlformats-officedocument.wordprocessingml.";
    let story = |name: &'static str, item: &str| -> Related {
        let words = "<w:p><w:r><w:t>Words beside the text</w:t></w:r></w:p>";
        (
            format!("{name}.xml").leak(),
            name,
            format!("{main}{name}+xml").leak(),
            format!("<w:{name} xmlns:w=\"{W}\"><w:{item} w:id=\"1\">{words}</w:{item}></w:{name}>")
                .into_bytes(),
        )
    };
    let picture = || {
        (
            "media/image1.png",
            "image",
            "image/png",
            png_declaring(8, 8),
        )
    };
    let (inside, gone) = (sample.inside, sample.gone);
    vec![
        (
            "tracked changes",
            format!(
                "<w:ins w:id=\"1\" {mark}><w:r><w:t>{inside}</w:t></w:r></w:ins>\
                 <w:del w:id=\"2\" {mark}><w:r><w:delText>{gone}</w:delText></w:r></w:del>"
            ),
            vec![],
            vec![],
        ),
        (
            "a footnote",
            "<w:r><w:footnoteReference w:id=\"1\"/></w:r>".to_owned(),
            vec![story("footnotes", "footnote")],
            vec!["<w:footnoteReference "],
        ),
        (
            "a comment on a stretch of text",
            format!(
                "<w:commentRangeStart w:id=\"1\"/><w:r><w:t>{inside}</w:t></w:r>\
                 <w:commentRangeEnd w:id=\"1\"/><w:r><w:commentReference w:id=\"1\"/></w:r>"
            ),
            vec![story("comments", "comment")],
            vec![
                "<w:commentRangeStart ",
                "<w:commentRangeEnd ",
                "<w:commentReference ",
            ],
        ),
        (
            "a picture",
            drawing(false),
            vec![picture()],
            vec!["<w:drawing>"],
        ),
        (
            "a floating picture",
            drawing(true),
            vec![picture()],
            vec!["<w:drawing>"],
        ),
    ]
}

fn hosting(sample: &Sample, guest: &str, parts: &[Related]) -> Vec<u8> {
    let run = |text: &str| format!("<w:r><w:t xml:space=\"preserve\">{text}</w:t></w:r>");
    let body = format!(
        "<w:p>{}{guest}{}</w:p>{}",
        run(sample.before),
        run(sample.after),
        paragraph("Next", false)
    );
    docx_parts(&body, parts)
}

#[test]
fn text_typed_inside_inserted_and_inside_deleted_text_keeps_both_changes() {
    for sample in &SAMPLES {
        let (_, guest, parts, _) = guests(sample).swap_remove(0);
        let bytes = hosting(sample, &guest, &parts);
        let old = by_change(&bytes);
        assert_eq!(
            (old[1].as_str(), old[2].as_str()),
            (sample.inside, sample.gone)
        );
        for word in [sample.inside, sample.gone] {
            let (mut adapter, fonts) = opened(&bytes);
            let at = find(&adapter, 0, word).0 + second(word);
            adapter
                .apply(&replace(1, 0, at as u32, at as u32, "XY"), &fonts)
                .unwrap();
            let saved = adapter.export(LocalFormat::Docx).unwrap();
            let new = by_change(&saved);
            assert_eq!(new[1].replace("XY", ""), sample.inside, "in {word}");
            // Text typed into deleted text is new: it is not deleted with it.
            assert_eq!(new[2], sample.gone, "in {word}");
            assert_eq!(new.concat().matches("XY").count(), 1, "in {word}: {new:?}");
            assert_eq!(new[0].replace("XY", ""), old[0], "in {word}");
            let (reopened, _) = opened(&saved);
            assert_eq!(reopened.paragraph_text(0), adapter.paragraph_text(0));
        }
    }
}

/// A selection over a note mark, a comment or a picture goes with what is in it, as in
/// Word, and with nothing else. Text a review already deleted stays.
#[test]
fn deleting_a_selection_over_a_mark_takes_only_what_was_selected() {
    for sample in &SAMPLES {
        for (name, guest, parts, once) in guests(sample) {
            let what = format!("{name}, {}", sample.before);
            let bytes = hosting(sample, &guest, &parts);
            let (mut adapter, fonts) = opened(&bytes);
            let (head, from) = sample.before.split_once(' ').unwrap();
            let (to, tail) = sample.after.split_once(' ').unwrap();
            let start = find(&adapter, 0, from).0;
            let end = find(&adapter, 0, to).1;
            adapter
                .apply(&replace(1, 0, start as u32, end as u32, ""), &fonts)
                .unwrap();
            let kept = if name == "tracked changes" {
                sample.gone
            } else {
                ""
            };
            assert_eq!(
                adapter.paragraph_text(0).unwrap(),
                format!("{head} {kept} {tail}"),
                "{what}"
            );
            let saved = adapter.export(LocalFormat::Docx).unwrap();
            let (reopened, _) = opened(&saved);
            for block in [0, 1] {
                assert_eq!(
                    reopened.paragraph_text(block),
                    adapter.paragraph_text(block),
                    "{what}"
                );
            }
            assert_eq!(by_change(&saved)[2], kept, "{what}");
            // The mark was selected with the text and goes with it: a floating picture too,
            // and of a comment neither its ends nor what refers to it is left over.
            let xml = main_xml(&saved);
            for mark in &once {
                assert_eq!(xml.matches(mark).count(), 0, "{what}: {mark} in {xml}");
            }
            adapter.apply(&doc(2, DocEdit::Undo), &fonts).unwrap();
            assert_eq!(adapter.export(LocalFormat::Docx).unwrap(), bytes, "{what}");
        }
    }
}

#[test]
fn enter_join_and_bold_keep_what_stands_in_the_paragraph() {
    for sample in &SAMPLES {
        for (name, guest, parts, once) in guests(sample) {
            let bytes = hosting(sample, &guest, &parts);
            let old = by_change(&bytes);
            let (mut adapter, fonts) = opened(&bytes);
            let text = adapter.paragraph_text(0).unwrap();
            let check = |adapter: &NososAdapter, step: &str| {
                let what = format!("{step} beside {name}, {}", sample.before);
                let saved = adapter
                    .export(LocalFormat::Docx)
                    .unwrap_or_else(|code| panic!("{what}: {code:?}"));
                same_parts(&what, &bytes, &saved);
                let xml = main_xml(&saved);
                for mark in &once {
                    assert_eq!(xml.matches(mark).count(), 1, "{what}: {mark} in {xml}");
                }
                assert_eq!(by_change(&saved), old, "{what}");
                let (reopened, _) = opened(&saved);
                assert_eq!(reopened.block_count(), adapter.block_count(), "{what}");
                for block in 0..adapter.block_count() as u32 {
                    assert_eq!(
                        reopened.paragraph_text(block),
                        adapter.paragraph_text(block),
                        "{what}"
                    );
                }
            };
            // Before it, inside it when it has text, and after it.
            let mut places = vec![second(sample.before)];
            for word in [sample.inside, sample.gone] {
                if let Some(at) = text.find(word) {
                    places.push(at + second(word));
                }
            }
            places.push(text.len() - sample.after.len() + second(sample.after));
            for at in places {
                let split = DocEdit::Split {
                    block: 0,
                    offset: at as u32,
                };
                adapter.apply(&doc(1, split), &fonts).unwrap();
                assert_eq!(adapter.paragraph_text(0).unwrap(), text[..at]);
                assert_eq!(adapter.paragraph_text(1).unwrap(), text[at..]);
                check(&adapter, &format!("Enter at {at}"));
                adapter
                    .apply(&doc(2, DocEdit::MergePrevious { block: 1 }), &fonts)
                    .unwrap();
                assert_eq!(adapter.paragraph_text(0).unwrap(), text);
                check(&adapter, &format!("join at {at}"));
            }
            let bold = DocEdit::Format {
                block: 0,
                start: 0,
                end: text.len() as u32,
                patch: BOLD,
            };
            adapter.apply(&doc(3, bold), &fonts).unwrap();
            check(&adapter, "bold");
        }
    }
}

#[test]
fn headers_of_first_and_even_pages_stay_with_their_sections() {
    let main = "application/vnd.openxmlformats-officedocument.wordprocessingml.";
    let header = |path: &'static str, text: &str| -> Related {
        (
            path,
            "header",
            format!("{main}header+xml").leak(),
            format!("<w:hdr xmlns:w=\"{W}\"><w:p><w:r><w:t>{text}</w:t></w:r></w:p></w:hdr>")
                .into_bytes(),
        )
    };
    let parts = [
        header("header1.xml", "First page"),
        header("header2.xml", "Even pages"),
        header("header3.xml", "Other pages"),
        header(
            "header4.xml",
            "\u{627}\u{644}\u{642}\u{633}\u{645} \u{627}\u{644}\u{62B}\u{627}\u{646}\u{64A}",
        ),
        (
            "settings.xml",
            "settings",
            format!("{main}settings+xml").leak(),
            format!("<w:settings xmlns:w=\"{W}\"><w:evenAndOddHeaders/></w:settings>").into_bytes(),
        ),
    ];
    let page = "<w:pgSz w:w=\"12240\" w:h=\"15840\"/>";
    let one = format!(
        "<w:sectPr><w:headerReference w:type=\"first\" r:id=\"rId7\"/>\
         <w:headerReference w:type=\"even\" r:id=\"rId8\"/>\
         <w:headerReference w:type=\"default\" r:id=\"rId9\"/>{page}<w:titlePg/></w:sectPr>"
    );
    let two = format!(
        "<w:sectPr><w:headerReference w:type=\"default\" r:id=\"rId10\"/>{page}</w:sectPr>"
    );
    let body = format!(
        "{}<w:p><w:pPr>{one}</w:pPr><w:r><w:t>End of one</w:t></w:r></w:p>{}{two}",
        paragraph("Part one", false),
        paragraph("\u{627}\u{644}\u{62C}\u{632}\u{621}", true)
    );
    let bytes = docx_parts(&body, &parts);
    let (mut adapter, fonts) = opened(&bytes);
    let check = |adapter: &NososAdapter, what: &str| {
        let saved = adapter.export(LocalFormat::Docx).unwrap();
        same_parts(what, &bytes, &saved);
        let xml = main_xml(&saved);
        assert!(xml.contains(&one) && xml.contains(&two), "{what}: {xml}");
        assert!(xml.find(&one) < xml.find(&two), "{what}: {xml}");
        assert_eq!(xml.matches("<w:sectPr").count(), 2, "{what}: {xml}");
    };
    // Typed in each section, and in the paragraph that ends the first one.
    for block in 0..3 {
        adapter
            .apply(&replace(1, block, 0, 0, "New "), &fonts)
            .unwrap();
        check(&adapter, &format!("typed in {block}"));
    }
    // Enter in the last paragraph of a section: the section still ends once.
    for (block, offset) in [(1, 4), (0, 4)] {
        adapter
            .apply(&doc(2, DocEdit::Split { block, offset }), &fonts)
            .unwrap();
        check(&adapter, &format!("Enter in {block}"));
    }
}

#[test]
fn a_picture_in_a_table_stays_when_the_text_around_the_table_changes() {
    let table = format!(
        "<w:tbl><w:tblPr/><w:tblGrid><w:gridCol w:w=\"4000\"/></w:tblGrid><w:tr><w:tc><w:p>\
         <w:r><w:t>Beside</w:t></w:r>{}</w:p></w:tc></w:tr></w:tbl>",
        drawing(false)
    );
    for rtl in [false, true] {
        let word = if rtl { "\u{646}\u{635}" } else { "Text" };
        let body = format!("{}{table}{}", paragraph(word, rtl), paragraph(word, rtl));
        let related: Related = (
            "media/image1.png",
            "image",
            "image/png",
            png_declaring(8, 8),
        );
        let bytes = docx_related(&body, Some(&related));
        let (mut adapter, fonts) = opened(&bytes);
        let end = word.len() as u32;
        for block in [0, 2] {
            adapter
                .apply(&replace(1, block, end, end, " more"), &fonts)
                .unwrap();
            let bold = DocEdit::Format {
                block,
                start: 0,
                end,
                patch: BOLD,
            };
            adapter.apply(&doc(2, bold), &fonts).unwrap();
        }
        let split = DocEdit::Split {
            block: 0,
            offset: end,
        };
        adapter.apply(&doc(3, split), &fonts).unwrap();
        let saved = adapter.export(LocalFormat::Docx).unwrap();
        same_parts(word, &bytes, &saved);
        assert!(main_xml(&saved).contains(&table), "{}", main_xml(&saved));
        let (reopened, _) = opened(&saved);
        assert_eq!(reopened.paragraph_text(3).unwrap(), format!("{word} more"));
    }
}

/// Taking an edit back brings the caret to it, wherever it was in between, and so does
/// doing it again: the next letter is typed there and not in some other paragraph.
#[test]
fn the_caret_goes_to_what_is_taken_back_or_done_again() {
    for (rtl, word) in [(false, "River"), (true, ARABIC_WORD)] {
        let word_end = word.len() as u32;
        let paragraphs: String = (0..4).map(|_| paragraph(word, rtl)).collect();
        let mut page = Page::new(&[paragraphs, table(), paragraph("After", false)].concat());
        let far = at(5, 2);
        let place = |view: &CaretView| (view.cell, view.caret.point.block, view.caret.point.byte);
        let undo = Command::Doc(DocEdit::Undo);
        let redo = Command::Doc(DocEdit::Redo);
        let cell = CellAt {
            block: 4,
            row: 1,
            col: 0,
        };
        let erase = |start, end| {
            Command::Doc(DocEdit::Erase {
                block: 1,
                start,
                end,
            })
        };
        let first = word.chars().next().unwrap().len_utf8() as u32;
        // The edit, and where the caret is once it is taken back and once it is done again.
        let cases = [
            (
                typed(1, 1, word_end, "x").command,
                (None, 1, word_end),
                (None, 1, word_end + 1),
            ),
            (erase(0, first), (None, 1, first), (None, 1, 0)),
            (
                Command::Doc(DocEdit::Split {
                    block: 1,
                    offset: first,
                }),
                (None, 1, first),
                (None, 2, 0),
            ),
            (
                Command::Doc(DocEdit::MergePrevious { block: 2 }),
                (None, 2, 0),
                (None, 1, word_end),
            ),
            (
                Command::Span(SpanEdit {
                    from: (1, first),
                    to: (2, first),
                    change: SpanChange::Replace("y".to_owned()),
                }),
                (None, 2, first),
                (None, 1, first + 1),
            ),
            (
                Command::Span(SpanEdit {
                    from: (1, 0),
                    to: (2, first),
                    change: SpanChange::Format(BOLD),
                }),
                (None, 2, first),
                (None, 2, first),
            ),
            (
                Command::Within(
                    cell,
                    Box::new(typed_with(1, 0, 2, "z", false, FormatPatch::default()).command),
                ),
                (Some(cell), 0, 2),
                (Some(cell), 0, 3),
            ),
        ];
        let clean = page.adapter.fingerprint();
        for (edit, back, again) in cases {
            page.apply(edit.clone()).unwrap();
            // The caret goes elsewhere, to a paragraph that is there after every one of
            // these edits. The last one is not: it has another number once two are joined
            // or one is split, and to ask for a place that is gone is refused.
            page.show(None, (0, 0), (0, 0));
            page.apply(undo.clone()).unwrap();
            assert_eq!(page.adapter.fingerprint(), clean);
            page.at.cell = None;
            assert_eq!(
                place(page.ask(CaretAsk::Changed(far))),
                back,
                "undo {edit:?}"
            );
            assert_eq!(page.at.anchor, page.at.caret.point);
            page.apply(redo.clone()).unwrap();
            page.at.cell = None;
            assert_eq!(
                place(page.ask(CaretAsk::Changed(far))),
                again,
                "redo {edit:?}"
            );
            page.apply(undo.clone()).unwrap();
        }
        // A word typed is one step, and so is the way back over it.
        for (index, letter) in ["a", "b", "c"].into_iter().enumerate() {
            let at = word_end + index as u32;
            let mut edit = typed(1, 1, at, letter).command;
            if let Command::Type(typed) = &mut edit {
                typed.join = index > 0;
            }
            page.apply(edit).unwrap();
        }
        page.apply(typed_with(1, 0, 0, "q", false, FormatPatch::default()).command)
            .unwrap();
        page.apply(undo.clone()).unwrap();
        assert_eq!(place(page.ask(CaretAsk::Changed(far))), (None, 0, 0));
        page.apply(undo.clone()).unwrap();
        assert_eq!(place(page.ask(CaretAsk::Changed(far))), (None, 1, word_end));
        page.apply(redo).unwrap();
        assert_eq!(
            place(page.ask(CaretAsk::Changed(far))),
            (None, 1, word_end + 3)
        );
        page.apply(undo.clone()).unwrap();
        assert_eq!(page.adapter.fingerprint(), clean);

        // Where only the look changed, a caret that is there stays where it is.
        page.show(None, (1, 0), (1, word_end));
        page.span(SpanChange::Format(BOLD)).unwrap();
        page.apply(undo).unwrap();
        let here = place(page.ask(CaretAsk::Changed(at(1, first))));
        assert_eq!(here, (None, 1, first));
        // After any other edit the caret is where the shell says.
        page.apply(typed_with(1, 0, 0, "q", false, FormatPatch::default()).command)
            .unwrap();
        assert_eq!(place(page.ask(CaretAsk::Changed(far))), (None, 5, 2));
    }
}

/// Several paragraphs put in at the end of the last one, as a paste does.
#[test]
fn paragraphs_are_put_in_behind_the_end_of_the_text() {
    for (rtl, word) in [(false, "River"), (true, ARABIC_WORD)] {
        let texts: Vec<String> = (1..5).map(|index| format!("{word} {index}")).collect();
        let body: String = texts.iter().map(|text| paragraph(text, rtl)).collect();
        let mut page = Page::new(&body);
        page.show(None, (1, 0), (2, texts[2].len() as u32));
        let selection = page.selection();
        let copied = page
            .adapter
            .copy_text(None, selection, &page.fonts)
            .unwrap();
        assert_eq!(copied, format!("{}\n{}", texts[1], texts[2]));
        let end = texts[3].len() as u32;
        page.show(None, (3, end), (3, end));
        page.span(SpanChange::Replace(copied)).unwrap();
        assert_eq!(page.adapter.block_count(), 5);
        assert_eq!(page.text(3), format!("{}{}", texts[3], texts[1]));
        assert_eq!(page.text(4), texts[2]);
        page.apply(Command::Doc(DocEdit::Undo)).unwrap();
        assert_eq!(page.adapter.block_count(), 4);
        assert_eq!(page.text(3), texts[3]);
    }
}

/// Undo selects again what was selected, in its direction, also after typing went on. Redo
/// brings the caret, and the selection when only the look changed. As in the desktop app.
#[test]
fn undo_selects_again_what_the_edit_was_made_on() {
    for (rtl, word) in [(false, "River"), (true, ARABIC_WORD)] {
        let end = word.len() as u32;
        let paragraphs: String = (0..3).map(|_| paragraph(word, rtl)).collect();
        let mut page = Page::new(&[paragraphs, table(), paragraph("After", false)].concat());
        let undo = Command::Doc(DocEdit::Undo);
        let redo = Command::Doc(DocEdit::Redo);
        let ends = |view: &CaretView| {
            let place = |point: TextPoint| (point.block, point.byte);
            (view.cell, place(view.anchor), place(view.caret.point))
        };
        let far = at(4, 2);
        let over = |anchor, focus, edit| Command::Over(Selection { anchor, focus }, Box::new(edit));
        let cell = CellAt {
            block: 3,
            row: 1,
            col: 0,
        };
        let replaced = |text: &str| {
            Command::Span(SpanEdit {
                from: (0, 0),
                to: (1, end),
                change: SpanChange::Replace(text.to_owned()),
            })
        };
        let bold = Command::Span(SpanEdit {
            from: (0, 0),
            to: (1, end),
            change: SpanChange::Format(BOLD),
        });
        let in_cell = Command::Within(cell, Box::new(replace(1, 0, 0, 2, "z").command));
        let caret = |cell, block, byte| (cell, (block, byte), (block, byte));
        let cases = [
            (
                over(at(1, end), at(0, 0), replaced("x")),
                (None, (1, end), (0, 0)),
                caret(None, 0, 1),
            ),
            (
                over(at(0, 0), at(1, end), bold),
                (None, (0, 0), (1, end)),
                (None, (0, 0), (1, end)),
            ),
            (
                over(at(0, 0), at(0, 2), in_cell),
                (Some(cell), (0, 0), (0, 2)),
                caret(Some(cell), 0, 1),
            ),
        ];
        let clean = page.adapter.fingerprint();
        for (edit, back, again) in cases {
            page.apply(edit.clone()).unwrap();
            page.apply(undo.clone()).unwrap();
            assert_eq!(page.adapter.fingerprint(), clean);
            page.at.cell = None;
            assert_eq!(
                ends(page.ask(CaretAsk::Changed(far))),
                back,
                "undo {edit:?}"
            );
            assert!(!page.at.rects.is_empty(), "it is drawn: {edit:?}");
            page.apply(redo.clone()).unwrap();
            page.at.cell = None;
            assert_eq!(
                ends(page.ask(CaretAsk::Changed(far))),
                again,
                "redo {edit:?}"
            );
            page.apply(undo.clone()).unwrap();
        }
        // The word typed over a selection is one step with it or a step of its own: at its
        // last step back the selection is there.
        page.apply(over(
            at(0, 0),
            at(0, end),
            replace(1, 0, 0, end, "a").command,
        ))
        .unwrap();
        page.apply(typed(1, 0, 1, "b").command).unwrap();
        while page.adapter.fingerprint() != clean {
            page.apply(undo.clone()).unwrap();
        }
        assert_eq!(
            ends(page.ask(CaretAsk::Changed(far))),
            (None, (0, 0), (0, end))
        );
        // The same edit made at a caret says nothing of a selection any more.
        page.apply(replace(1, 0, 0, end, "a").command).unwrap();
        page.apply(undo).unwrap();
        assert_eq!(ends(page.ask(CaretAsk::Changed(far))), caret(None, 0, end));
    }
}

/// A word typed over a selection is one step with its first letter, which took the place of
/// the selection: one step back and what was there is selected again. In the body, over
/// several paragraphs and in a cell, also when only the rest of a word was replaced.
#[test]
fn a_word_typed_over_a_selection_is_one_step() {
    for (rtl, word) in [(false, "River"), (true, ARABIC_WORD)] {
        let end = word.len() as u32;
        let paragraphs: String = (0..3).map(|_| paragraph(word, rtl)).collect();
        let mut page = Page::new(&[paragraphs, table()].concat());
        let clean = page.adapter.fingerprint();
        let undo = Command::Doc(DocEdit::Undo);
        let redo = Command::Doc(DocEdit::Redo);
        let ends = |view: &CaretView| {
            let place = |point: TextPoint| (point.block, point.byte);
            (view.cell, place(view.anchor), place(view.caret.point))
        };
        let cell = CellAt {
            block: 3,
            row: 1,
            col: 0,
        };
        let within = |command| Command::Within(cell, Box::new(command));
        let first = word.chars().next().unwrap().len_utf8() as u32;
        let several = Command::Span(SpanEdit {
            from: (0, 0),
            to: (1, end),
            change: SpanChange::Replace("a".to_owned()),
        });
        let cases = [
            (replace(1, 0, 0, end, "a").command, (0, end), 1, None),
            (several, (1, end), 1, None),
            // It began with the letter that was there.
            (replace(1, 0, first, end, "").command, (0, end), first, None),
            (
                within(replace(1, 0, 0, 2, "a").command),
                (0, 2),
                1,
                Some(cell),
            ),
        ];
        for (edit, to, at_first, cell) in cases {
            // Letter by letter, or several that waited together.
            for letters in [vec!["b", "c", "d "], vec!["bcd "]] {
                let over = Selection {
                    anchor: at(0, 0),
                    focus: at(to.0, to.1),
                };
                page.apply(Command::Over(over, Box::new(edit.clone())))
                    .unwrap();
                let place = |command| {
                    if cell.is_some() {
                        within(command)
                    } else {
                        command
                    }
                };
                let mut byte = at_first;
                for text in letters {
                    page.apply(place(typed(1, 0, byte, text).command)).unwrap();
                    byte += text.len() as u32;
                }
                let word_done = page.adapter.fingerprint();
                // The next word is a step of its own.
                let next = typed_with(1, 0, byte, "e", false, FormatPatch::default());
                page.apply(place(next.command)).unwrap();
                page.apply(place(typed(1, 0, byte + 1, "f").command))
                    .unwrap();
                let both = page.adapter.fingerprint();

                page.apply(undo.clone()).unwrap();
                assert_eq!(page.adapter.fingerprint(), word_done, "{edit:?}");
                page.apply(undo.clone()).unwrap();
                assert_eq!(page.adapter.fingerprint(), clean, "{edit:?}");
                page.at.cell = None;
                let back = ends(page.ask(CaretAsk::Changed(at(2, 0))));
                assert_eq!(back, (cell, (0, 0), to), "{edit:?}");

                page.apply(redo.clone()).unwrap();
                assert_eq!(page.adapter.fingerprint(), word_done, "{edit:?}");
                page.at.cell = None;
                let again = ends(page.ask(CaretAsk::Changed(at(2, 0))));
                assert_eq!(again, (cell, (0, byte), (0, byte)), "{edit:?}");
                page.apply(redo.clone()).unwrap();
                assert_eq!(page.adapter.fingerprint(), both, "{edit:?}");
                page.apply(undo.clone()).unwrap();
                page.apply(undo.clone()).unwrap();
                assert_eq!(page.adapter.fingerprint(), clean, "{edit:?}");
            }
        }
        // Letters that do not go on with it, and letters after another edit, stay apart.
        let over = Selection {
            anchor: at(0, 0),
            focus: at(0, end),
        };
        page.apply(Command::Over(
            over,
            Box::new(replace(1, 0, 0, end, "a").command),
        ))
        .unwrap();
        let one = page.adapter.fingerprint();
        let apart = typed_with(1, 0, 1, "b", false, FormatPatch::default());
        page.apply(apart.command).unwrap();
        page.apply(undo.clone()).unwrap();
        assert_eq!(page.adapter.fingerprint(), one);
    }
}

/// The same in a list, over one item and over two: their numbers come and go with them.
#[test]
fn a_word_typed_over_list_items_is_one_step() {
    for word in ["River", ARABIC_WORD] {
        let body: String = (0..3).map(|_| list_item(word, 0)).collect();
        let mut page = Page::new(&body);
        let clean = page.adapter.fingerprint();
        let (first, second) = (page.text(0), page.text(1));
        assert!(first.len() > word.len(), "the number is in the text");
        let start = (first.len() - word.len()) as u32;
        for to in [(0, first.len() as u32), (1, second.len() as u32)] {
            let over = Selection {
                anchor: at(0, start),
                focus: at(to.0, to.1),
            };
            let edit = Command::Span(SpanEdit {
                from: (0, start),
                to,
                change: SpanChange::Replace("a".to_owned()),
            });
            page.apply(Command::Over(over, Box::new(edit))).unwrap();
            page.apply(typed(1, 0, start + 1, "bc").command).unwrap();
            let done = page.adapter.fingerprint();
            assert!(page.text(0).ends_with("abc"));
            page.apply(Command::Doc(DocEdit::Undo)).unwrap();
            assert_eq!(page.adapter.fingerprint(), clean);
            assert_eq!(
                (page.text(0), page.text(1)),
                (first.clone(), second.clone())
            );
            let back = page.ask(CaretAsk::Changed(at(2, 0)));
            assert_eq!((back.anchor.block, back.anchor.byte), (0, start));
            assert_eq!((back.caret.point.block, back.caret.point.byte), to);
            page.apply(Command::Doc(DocEdit::Redo)).unwrap();
            assert_eq!(page.adapter.fingerprint(), done);
            page.apply(Command::Doc(DocEdit::Undo)).unwrap();
        }
    }
}

/// A text longer than the engine takes at once comes in parts. It is there as a whole, also
/// behind the numbers of a list and in a cell, and one step takes it back.
#[test]
fn a_long_text_goes_in_part_by_part_as_one_step() {
    let more = |text: &str| {
        // Where the part before it ended the shell does not know.
        Command::Span(SpanEdit {
            from: (0, 0),
            to: (0, 0),
            change: SpanChange::More(text.to_owned()),
        })
    };
    let undo = Command::Doc(DocEdit::Undo);
    let big = "word ".repeat(20_000);
    for (rtl, word) in [(false, "River"), (true, ARABIC_WORD)] {
        let end = word.len() as u32;
        let mut page = Page::new(&[paragraph(word, rtl), paragraph("After", false)].concat());
        let clean = page.adapter.fingerprint();
        page.show(None, (0, end), (0, end));
        page.span(SpanChange::Replace(format!("{big}\n{word}")))
            .unwrap();
        page.apply(more(&format!(" one\n{big}"))).unwrap();
        page.apply(more("two\n")).unwrap();
        page.apply(more("three")).unwrap();
        assert_eq!(page.adapter.block_count(), 5);
        assert_eq!(page.text(0), format!("{word}{big}"));
        assert_eq!(page.text(1), format!("{word} one"));
        assert_eq!(page.text(2), format!("{big}two"));
        assert_eq!(page.text(3), "three");
        assert_eq!(page.text(4), "After");
        let whole = page.adapter.fingerprint();
        page.apply(undo.clone()).unwrap();
        assert_eq!(page.adapter.fingerprint(), clean);
        page.apply(Command::Doc(DocEdit::Redo)).unwrap();
        assert_eq!(page.adapter.fingerprint(), whole);

        // A part that is refused leaves the ones before it, and the caret is behind them.
        let full = "x".repeat(MAX_PARAGRAPH_BYTES);
        page.apply(more("!")).unwrap();
        assert_eq!(page.apply(more(&full)), Err(WebErrorCode::Limit));
        assert_eq!(page.text(3), "three!");
        let caret = page.ask(CaretAsk::Changed(at(0, 0))).caret.point;
        assert_eq!((caret.block, caret.byte), (3, 6));
    }

    let mut page = Page::new(&[list_item("Alpha", 0), list_item("Beta", 0)].concat());
    let clean = page.adapter.fingerprint();
    let end = page.text(0).len() as u32;
    page.show(None, (0, end), (0, end));
    page.span(SpanChange::Replace("\nOne\n".into())).unwrap();
    page.apply(more("Two")).unwrap();
    let texts: Vec<String> = (0..4).map(|block| page.text(block)).collect();
    assert_eq!(texts, ["1.  Alpha", "2.  One", "3.  Two", "4.  Beta"]);
    page.apply(undo.clone()).unwrap();
    assert_eq!(page.adapter.fingerprint(), clean);

    // The caret starts in the first paragraph: a table there has none of its own.
    let mut page = Page::new(&[paragraph("Before", false), table()].concat());
    let clean = page.adapter.fingerprint();
    let cell = CellAt {
        block: 1,
        row: 1,
        col: 0,
    };
    let within = |command| Command::Within(cell, Box::new(command));
    page.show(Some(cell), (0, 0), (0, 0));
    let first = Command::Span(SpanEdit {
        from: (0, 0),
        to: (0, 0),
        change: SpanChange::Replace("One\n".into()),
    });
    page.apply(within(first)).unwrap();
    page.apply(within(more("Two\nThree"))).unwrap();
    page.apply(within(more("!"))).unwrap();
    page.show(Some(cell), (1, 0), (1, 0));
    assert_eq!(page.at.caret.text, "Two");
    page.show(Some(cell), (2, 0), (2, 0));
    assert!(page.at.caret.text.starts_with("Three!"));
    page.apply(undo).unwrap();
    assert_eq!(page.adapter.fingerprint(), clean);
}

/// Tab over several list items: each goes a level deeper or back, what is no item stays,
/// the selection stays, and it is one step.
#[test]
fn several_list_items_change_level_as_one_step_and_stay_selected() {
    let mut page = Page::new(
        &[
            list_item("Alpha", 0),
            list_item("Beta", 0),
            paragraph("Between", false),
            list_item("Gamma", 1),
            list_item("Delta", 8),
            list_item("Last", 0),
        ]
        .concat(),
    );
    let levels = |page: &Page| -> Vec<Option<u8>> {
        (0..6)
            .map(|block| caret_at(&page.adapter, &page.fonts, block, 0).list)
            .collect()
    };
    let first = [Some(0), Some(0), None, Some(1), Some(8), Some(0)];
    assert_eq!(levels(&page), first);
    let clean = page.adapter.fingerprint();
    let undo = Command::Doc(DocEdit::Undo);
    for back in [false, true] {
        // From the middle of "Beta" to the middle of "Delta", or the other way.
        let ends = [(1, "ta"), (4, "lta")];
        let place = |page: &Page, (block, rest): (u32, &str)| {
            (block, (page.text(block).len() - rest.len()) as u32)
        };
        let shift = |page: &mut Page, deeper: bool| {
            let selection = page.selection();
            let key = |point: TextPoint| (point.block, point.byte);
            let (a, b) = (key(selection.anchor), key(selection.focus));
            let edit = SpanEdit {
                from: a.min(b),
                to: a.max(b),
                change: SpanChange::Shift(deeper),
            };
            page.apply(Command::Over(selection, Box::new(Command::Span(edit))))
                .unwrap();
            page.ask(CaretAsk::Changed(selection.focus));
        };
        let selected = |page: &Page| {
            let ends = ends.map(|end| place(page, end));
            let selection = page.selection();
            let is = [selection.anchor, selection.focus].map(|point| (point.block, point.byte));
            assert_eq!(is, if back { [ends[1], ends[0]] } else { ends });
        };
        let [from, to] = ends.map(|end| place(&page, end));
        if back {
            page.show(None, to, from);
        } else {
            page.show(None, from, to);
        }
        assert_ne!(
            page.at.marks & marks::MARKER,
            0,
            "the shell knows of the list"
        );
        shift(&mut page, true);
        assert_eq!(
            levels(&page),
            [Some(0), Some(1), None, Some(2), Some(8), Some(0)]
        );
        selected(&page);
        // The last item counts on from the first one now.
        assert!(page.text(5).starts_with("2."), "{}", page.text(5));
        page.apply(undo.clone()).unwrap();
        assert_eq!(page.adapter.fingerprint(), clean);
        page.ask(CaretAsk::Changed(at(5, 0)));
        selected(&page);
        page.apply(Command::Doc(DocEdit::Redo)).unwrap();
        page.ask(CaretAsk::Changed(at(5, 0)));
        selected(&page);
        shift(&mut page, false);
        assert_eq!(
            levels(&page),
            [Some(0), Some(0), None, Some(1), Some(7), Some(0)]
        );
        selected(&page);
        page.apply(undo.clone()).unwrap();
        page.apply(undo.clone()).unwrap();
        assert_eq!(page.adapter.fingerprint(), clean);
    }

    // Down to the start of a paragraph: that one is not meant.
    let start = (page.text(1).len() - "Beta".len()) as u32;
    page.show(None, (0, start), (1, start));
    page.span(SpanChange::Shift(true)).unwrap();
    assert_eq!(levels(&page)[..2], [Some(1), Some(0)]);
    page.apply(undo).unwrap();
    // As far back as it goes: nothing changes, and it stays selected.
    page.show(None, (0, start), (1, start + 1));
    let selection = page.selection();
    let edit = SpanEdit {
        from: (0, start),
        to: (1, start + 1),
        change: SpanChange::Shift(false),
    };
    page.apply(Command::Over(selection, Box::new(Command::Span(edit))))
        .unwrap();
    assert_eq!(page.adapter.fingerprint(), clean);
    page.ask(CaretAsk::Changed(selection.focus));
    assert_eq!(page.selection().anchor.block, 0);
    assert_eq!(page.selection().focus.block, 1);
}

/// A paragraph of several pages has a caret like any other, in the body and in a cell, and
/// takes the next letter where the text before it ended.
#[test]
fn a_very_long_paragraph_is_typed_in() {
    for (rtl, word) in [(false, "River"), (true, ARABIC_WORD)] {
        let long = format!("{word} ").repeat(100_000 / (word.len() + 1));
        let end = long.len() as u32;
        let letter = |block| {
            Command::Text(TextEdit {
                block,
                start: end,
                end,
                text: "x".into(),
            })
        };
        let mut page = Page::new(&[paragraph("", rtl), table()].concat());
        page.span(SpanChange::Replace(format!("{word}\n{long}")))
            .unwrap();
        let view = page.ask(CaretAsk::Changed(at(1, end)));
        assert_eq!((view.caret.point.block, view.caret.point.byte), (1, end));
        assert_eq!(view.caret.text, long);
        page.apply(letter(1)).unwrap();
        // The caret is seen where the text ends, many pages below its start.
        page.show(None, (1, 0), (1, 0));
        let top = page.at.caret.caret[1];
        page.show(None, (1, end + 1), (1, end + 1));
        assert_eq!(page.at.caret.text, format!("{long}x"));
        assert!(page.at.caret.caret[1] > top + 5_000);

        let cell = CellAt {
            block: 2,
            row: 1,
            col: 0,
        };
        let within = |command| Command::Within(cell, Box::new(command));
        page.apply(within(Command::Span(SpanEdit {
            from: (0, 0),
            to: (0, 0),
            change: SpanChange::Replace(format!("{word}\n{long}\n")),
        })))
        .unwrap();
        page.apply(within(letter(1))).unwrap();
        page.show(Some(cell), (1, 0), (1, 0));
        let top = page.at.caret.caret[1];
        page.show(Some(cell), (1, end + 1), (1, end + 1));
        assert_eq!(page.at.caret.text, format!("{long}x"));
        assert!(page.at.caret.caret[1] > top + 5_000);
    }
}

/// Several lines over a selection of list items end behind the number of the last new one,
/// wherever the shell takes the caret to be.
#[test]
fn a_text_over_list_items_says_where_it_ends() {
    let items = ["Alpha", "Beta", "Gamma"].map(|text| list_item(text, 0));
    let mut page = Page::new(&items.concat());
    let (start, end) = (page.text(0).len() as u32, page.text(2).len() as u32);
    // Made upwards: it ends in the first item.
    page.show(None, (2, end), (0, start));
    page.span(SpanChange::Replace("One\nTwo".into())).unwrap();
    assert_eq!(page.adapter.block_count(), 2);
    let text = page.text(1);
    assert!(text.ends_with("Two") && text.len() > 3, "{text}");
    let caret = page.ask(CaretAsk::Changed(at(1, 3))).caret.point;
    assert_eq!((caret.block, caret.byte as usize), (1, text.len()));
}

/// A paragraph that is there but cannot be laid out answers so, and not that it is gone: for
/// one that is gone the shell looks for another place, and types there. Keys lead out of it.
#[test]
fn a_paragraph_without_lines_is_not_taken_for_one_that_is_gone() {
    // The script changes at every word, more often than a paragraph may.
    let mixed = "\u{628} a ".repeat(100_000 / 5);
    let end = mixed.len() as u32;
    let cell = CellAt {
        block: 1,
        row: 0,
        col: 0,
    };
    let body = [paragraph("River", false), table()].concat();
    for cell in [None, Some(cell)] {
        let mut page = Page::new(&body);
        // Behind the first word of the body, or of the first cell.
        let edit = Command::Span(SpanEdit {
            from: (0, 5),
            to: (0, 5),
            change: SpanChange::Replace(format!("\n{mixed}\nAfter")),
        });
        page.apply(match cell {
            Some(cell) => Command::Within(cell, Box::new(edit)),
            None => edit,
        })
        .unwrap();
        let here = Selection {
            anchor: at(1, end),
            focus: at(1, end),
        };
        // The text that was put in ends behind the last word, which is drawn below the first.
        let first = Selection {
            anchor: at(0, 0),
            focus: at(0, 0),
        };
        let top = ask(&mut page.adapter, &page.fonts, cell, CaretAsk::Show(first)).unwrap();
        let what = CaretAsk::Changed(at(2, 5));
        let last = ask(&mut page.adapter, &page.fonts, cell, what)
            .unwrap()
            .caret;
        assert_eq!((last.point.block, last.point.byte), (2, 5));
        assert!(last.text.starts_with("After") && last.caret[1] > top.caret.caret[1]);
        // The paragraph between them has no line, also when it is what was put in last.
        let answer = ask(&mut page.adapter, &page.fonts, cell, CaretAsk::Show(here));
        assert_eq!(answer.err(), Some(WebErrorCode::Limit), "{cell:?}");
        let edit = Command::Span(SpanEdit {
            from: (2, 5),
            to: (2, 5),
            change: SpanChange::Replace(format!("\n{mixed}")),
        });
        page.apply(match cell {
            Some(cell) => Command::Within(cell, Box::new(edit)),
            None => edit,
        })
        .unwrap();
        let what = CaretAsk::Changed(at(3, end));
        let answer = ask(&mut page.adapter, &page.fonts, cell, what);
        assert_eq!(answer.err(), Some(WebErrorCode::Limit), "{cell:?}");
        for (motion, block) in [
            (Motion::Up, 0),
            (Motion::WordBack, 0),
            (Motion::Down, 2),
            (Motion::WordOn, 2),
        ] {
            let what = CaretAsk::Move {
                selection: here,
                motion,
                extend: false,
                trail: Trail::default(),
                page: 500,
            };
            let view = ask(&mut page.adapter, &page.fonts, cell, what).unwrap();
            assert_eq!((view.cell, view.caret.point.block), (cell, block));
        }
    }
}

/// Tab goes on from a paragraph without lines as from any other: only from the last cell does
/// it stay in the cell, which adds a row.
#[test]
fn tab_leaves_a_cell_from_a_paragraph_without_lines() {
    let mixed = "\u{628} a ".repeat(100_000 / 5);
    let cell = |row, col| CellAt { block: 1, row, col };
    let body = [paragraph("River", false), table()].concat();
    let mut page = Page::new(&body);
    let put = |page: &mut Page, at, text: &str| {
        let edit = Command::Span(SpanEdit {
            from: (0, 0),
            to: (0, 0),
            change: SpanChange::Replace(text.to_owned()),
        });
        page.apply(Command::Within(at, Box::new(edit))).unwrap();
    };
    let tab = |page: &mut Page, from, motion| {
        let here = Selection {
            anchor: at(0, 0),
            focus: at(0, 0),
        };
        let shown = ask(
            &mut page.adapter,
            &page.fonts,
            Some(from),
            CaretAsk::Show(here),
        );
        assert_eq!(shown.err(), Some(WebErrorCode::Limit));
        let what = CaretAsk::Move {
            selection: here,
            motion,
            extend: false,
            trail: Trail::default(),
            page: 500,
        };
        let view = ask(&mut page.adapter, &page.fonts, Some(from), what);
        view.map(|view| (view.cell.unwrap(), view.caret.point.block))
    };
    let next = Motion::NextCell;
    let back = Motion::PreviousCell;
    // Another paragraph follows in the same cell.
    let both = format!("{mixed}\nAfter ");
    put(&mut page, cell(0, 0), &both);
    assert_eq!(tab(&mut page, cell(0, 0), next), Ok((cell(0, 1), 0)));
    assert_eq!(tab(&mut page, cell(0, 0), back), Ok((cell(0, 0), 1)));
    put(&mut page, cell(1, 1), &both);
    assert_eq!(tab(&mut page, cell(1, 1), next), Ok((cell(1, 1), 1)));
    assert_eq!(tab(&mut page, cell(1, 1), back), Ok((cell(1, 0), 0)));
    page.apply(Command::Doc(DocEdit::AddRow { block: 1 }))
        .unwrap();
    assert_eq!(tab(&mut page, cell(1, 1), next), Ok((cell(2, 0), 0)));
    // The last cell has nothing else: the caret does not leave the table.
    put(&mut page, cell(2, 1), &mixed);
    assert!(tab(&mut page, cell(2, 1), next).is_err());
    assert_eq!(tab(&mut page, cell(2, 1), back), Ok((cell(2, 0), 0)));
}

/// The look of the text of a body paragraph in the saved file: size, colour and bold.
fn looks(page: &mut Page, block: usize) -> (String, Option<f32>, Option<[u8; 3]>, bool) {
    let saved = page.adapter.export(LocalFormat::Docx).unwrap();
    let doc = nosos_core::parse(&saved).unwrap();
    let nosos_core::Block::Paragraph(paragraph) = &doc.blocks[block] else {
        panic!("a paragraph");
    };
    let text = |run: &&nosos_core::Run| !run.format.generated_marker && !run.text.is_empty();
    let runs: Vec<_> = paragraph.runs.iter().filter(text).collect();
    let format = &runs[0].format;
    let same = |run: &&nosos_core::Run| {
        (run.format.size, run.format.color, run.format.bold)
            == (format.size, format.color, format.bold)
    };
    assert!(runs.iter().all(same), "one look");
    let words = runs.iter().map(|run| run.text.as_str()).collect();
    (words, format.size, format.color, format.bold)
}

fn type_word(page: &mut Page, block: u32, start: u32) {
    let letter = |start: u32, text: &str, join| {
        Command::Type(Typed {
            edit: TextEdit {
                block,
                start,
                end: start,
                text: text.to_owned(),
            },
            join,
            format: FormatPatch::default(),
        })
    };
    page.apply(letter(start, "N", false)).unwrap();
    page.apply(letter(start + 1, "ext", true)).unwrap();
}

/// Enter at the end of a paragraph goes on with the look of its text, as in Word and in the
/// desktop app, unless a style names another one.
#[test]
fn text_typed_after_enter_looks_like_the_text_before_it() {
    let look = "<w:rPr><w:color w:val=\"1F4E79\"/><w:sz w:val=\"36\"/></w:rPr>";
    let blue = (Some(18.0), Some([0x1F, 0x4E, 0x79]), false);
    let dressed = |ppr: &str| format!("<w:p>{ppr}<w:r>{look}<w:t>Quote</w:t></w:r></w:p>");
    let item = "<w:pPr><w:numPr><w:ilvl w:val=\"0\"/><w:numId w:val=\"1\"/></w:numPr></w:pPr>";
    for ppr in ["", item] {
        let mut page = Page::new(&dressed(ppr));
        let end = page.text(0).len() as u32;
        let enter = |block, offset| Command::Doc(DocEdit::Split { block, offset });
        page.apply(enter(0, end)).unwrap();
        let start = page.text(1).len() as u32;
        type_word(&mut page, 1, start);
        assert_eq!(
            looks(&mut page, 1),
            ("Next".to_owned(), blue.0, blue.1, blue.2)
        );
        // The word is one step to undo, however its letters came.
        page.apply(Command::Doc(DocEdit::Undo)).unwrap();
        assert_eq!(page.text(1).len() as u32, start);
    }

    // Two times Enter goes on with it too.
    let mut page = Page::new(&dressed(""));
    for (block, offset) in [(0, 5), (1, 0)] {
        page.apply(Command::Doc(DocEdit::Split { block, offset }))
            .unwrap();
    }
    type_word(&mut page, 2, 0);
    assert_eq!(looks(&mut page, 2).2, blue.1);

    // Elsewhere the text is as it is there.
    let body = [dressed(""), paragraph("", false)].concat();
    let mut page = Page::new(&body);
    page.apply(Command::Doc(DocEdit::Split {
        block: 0,
        offset: 5,
    }))
    .unwrap();
    type_word(&mut page, 2, 0);
    assert_eq!(looks(&mut page, 2).2, None);

    // A heading goes on with the style it names.
    let styles = format!(
        "<w:styles xmlns:w=\"{W}\"><w:style w:type=\"paragraph\" w:default=\"1\" w:styleId=\"Normal\">\
         <w:name w:val=\"Normal\"/></w:style><w:style w:type=\"paragraph\" w:styleId=\"Heading1\">\
         <w:name w:val=\"heading 1\"/><w:basedOn w:val=\"Normal\"/><w:next w:val=\"Normal\"/>\
         <w:pPr><w:outlineLvl w:val=\"0\"/></w:pPr><w:rPr><w:b/><w:sz w:val=\"36\"/></w:rPr></w:style></w:styles>"
    );
    let related: Related = (
        "styles.xml",
        "styles",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml",
        styles.into_bytes(),
    );
    let heading = "<w:pPr><w:pStyle w:val=\"Heading1\"/></w:pPr>";
    let (adapter, fonts) = opened(&docx_related(&dressed(heading), Some(&related)));
    let mut page = Page::of(adapter, fonts);
    page.apply(Command::Doc(DocEdit::Split {
        block: 0,
        offset: 5,
    }))
    .unwrap();
    type_word(&mut page, 1, 0);
    let (words, size, color, bold) = looks(&mut page, 1);
    assert_eq!((words.as_str(), color, bold), ("Next", None, false));
    assert_ne!(size, Some(18.0));
}

/// Beside a page that is a little narrower than the view there is no strip of the workspace.
#[test]
fn the_paper_goes_up_to_the_edge_of_a_view_made_for_a_wider_one() {
    const WORKSPACE: [u8; 4] = [229, 231, 235, 255];
    let mut page = Page::new(&paragraph("River", false));
    let limits = Limits::for_engine(WebEngine::Nosos);
    let mut row = |w: u32| {
        let view = Viewport {
            w,
            h: 8,
            ..view(0, 1)
        };
        let surface = page.adapter.paint(view, &limits, &page.fonts).unwrap();
        surface.data.as_chunks::<4>().0[..w as usize].to_vec()
    };
    let wide = row(1200);
    let paper = wide.iter().position(|pixel| *pixel == WORKSPACE).unwrap();
    assert_eq!(wide[0], [255; 4]);
    assert!(row(paper as u32 + 26)
        .iter()
        .all(|pixel| *pixel == [255; 4]));
    // A wider rest is the workspace, as before.
    assert_eq!(row(paper as u32 + 60)[paper], WORKSPACE);
}

/// Letters that went to the engine together are undone as when each goes alone: with the word
/// they belong to, and not with the text that took the place of a selection.
#[test]
fn letters_sent_together_are_undone_like_letters_sent_alone() {
    let letters = |start: u32, text: &str, join| {
        Command::Type(Typed {
            edit: TextEdit {
                block: 0,
                start,
                end: start,
                text: text.to_owned(),
            },
            join,
            format: FormatPatch::default(),
        })
    };
    let together = [letters(1, "bc", false), letters(3, "d", true)];
    let alone = [
        letters(1, "b", false),
        letters(2, "c", true),
        letters(3, "d", true),
    ];
    for sent in [together.to_vec(), alone.to_vec()] {
        let mut page = Page::new(&[paragraph("Old", false), paragraph("text", false)].concat());
        page.show(None, (0, 0), (1, 4));
        page.span(SpanChange::Replace("a".to_owned())).unwrap();
        for command in sent {
            page.apply(command).unwrap();
        }
        assert_eq!(page.text(0), "abcd");
        page.apply(Command::Doc(DocEdit::Undo)).unwrap();
        assert_eq!(page.text(0), "a");
        page.apply(Command::Doc(DocEdit::Undo)).unwrap();
        assert_eq!((page.text(0), page.text(1)), ("Old".into(), "text".into()));
        page.apply(Command::Doc(DocEdit::Redo)).unwrap();
        page.apply(Command::Doc(DocEdit::Redo)).unwrap();
        assert_eq!(page.text(0), "abcd");
    }
}

/// The shell fits a page to a phone by its width and by where its text starts and ends.
#[test]
fn a_document_says_how_wide_its_pages_and_their_text_are() {
    let across = |sections: &str| {
        let bytes = docx(&(paragraph("River", false) + sections));
        let mut adapter = NososAdapter::new(clock);
        adapter.open(LocalFormat::Docx, &bytes).unwrap().across
    };
    let section = |w: u32, h: u32, left: u32, right: u32| {
        format!(
            "<w:sectPr><w:pgSz w:w=\"{w}\" w:h=\"{h}\"/><w:pgMar w:top=\"1440\" \
             w:right=\"{right}\" w:bottom=\"1440\" w:left=\"{left}\" w:header=\"720\" \
             w:footer=\"720\" w:gutter=\"0\"/></w:sectPr>"
        )
    };
    assert_eq!(
        across(&section(12240, 15840, 1440, 1440)),
        [816, 96, 720, 816 * 1056]
    );
    assert_eq!(
        across(&section(11906, 16838, 1440, 720)),
        [794, 96, 746, 794 * 1123]
    );
    // Of two kinds of pages the wider one counts, and all of the text.
    let two = format!(
        "<w:p><w:pPr>{}</w:pPr></w:p>{}{}",
        section(12240, 15840, 720, 1440),
        paragraph("Lake", false),
        section(15840, 12240, 1440, 1440)
    );
    assert_eq!(across(&two), [1056, 48, 960, 816 * 1056]);
}

/// At a scale that is no whole number every page is drawn where the caret and a press are
/// told it is, and a view that starts aside shows the same page.
#[test]
fn pages_are_drawn_where_they_are_at_every_scale() {
    const WORKSPACE: [u8; 4] = [229, 231, 235, 255];
    let (mut adapter, fonts) = opened(&two_pages());
    let limits = Limits::for_engine(WebEngine::Nosos);
    for scale in [35_700, 40_011, 71_393, 115_000] {
        let exact = f64::from(scale) / f64::from(Viewport::UNIT_SCALE);
        // The second page starts under the first one and the gap.
        let top = (f64::from(1056 + 16) * exact).round() as i32;
        let view = |x: i32, y: i32| Viewport {
            x,
            y,
            w: 300,
            h: 200,
            scale,
            font_epoch: 0,
        };
        let surface = adapter.paint(view(0, top - 1), &limits, &fonts).unwrap();
        let rows = surface.data.as_chunks::<4>().0;
        assert_eq!(rows[..300], [WORKSPACE; 300], "above it at {scale}");
        assert_eq!(rows[300..600], [[255; 4]; 300], "its first line at {scale}");
        let whole = adapter.paint(view(0, 60), &limits, &fonts).unwrap();
        let aside = adapter.paint(view(40, 60), &limits, &fonts).unwrap();
        let (whole, aside) = (whole.data.as_chunks::<4>().0, aside.data.as_chunks::<4>().0);
        for row in 0..200 {
            let at = row * 300;
            assert!(
                whole[at + 40..at + 300] == aside[at..at + 260],
                "line {row} at {scale}"
            );
        }
    }
}

/// A phone draws a page that was made larger at the most the kept pages have room for. Every
/// paper is drawn then, and the next step of scrolling does not draw it again.
#[test]
fn large_papers_are_drawn_at_the_scale_a_phone_asks_for() {
    let limits = Limits::for_engine(WebEngine::Nosos);
    // Legal, Tabloid and A3, with the scale the shell takes for them, in 1/65536.
    for (w, h, scale) in [
        (12240, 20160, 181_000),
        (15840, 24480, 144_000),
        (16838, 23811, 141_000),
    ] {
        let sizes = format!("<w:sectPr><w:pgSz w:w=\"{w}\" w:h=\"{h}\"/></w:sectPr>");
        let (mut adapter, fonts) = opened(&docx(&(paragraph("River", false) + &sizes)));
        let view = Viewport {
            x: 0,
            y: 0,
            w: 1146,
            h: 1800,
            scale,
            font_epoch: 0,
        };
        let surface = adapter.paint(view, &limits, &fonts).unwrap();
        assert!(!surface.partial, "{w} by {h}");
        let pixels = surface.data.as_chunks::<4>().0;
        assert!(pixels.iter().all(|pixel| *pixel != [229, 231, 235, 255]));
        assert!(pixels.iter().any(|pixel| pixel[0] < 96), "{w} by {h}");
    }
}

#[test]
fn fresh_odt_round_trips_as_an_editable_package() {
    let mut adapter = NososAdapter::new(clock);
    assert!(adapter.create_as(LocalFormat::Odt, false).unwrap().editable);
    let bytes = adapter.export(LocalFormat::Odt).unwrap();
    assert!(bytes.starts_with(b"PK\x03\x04"));
    assert!(adapter.open(LocalFormat::Odt, &bytes).unwrap().editable);
}

impl Page {
    /// Set the selected paragraphs as the toolbar does, and ask where the selection is then.
    fn set(&mut self, format: ParagraphFormat) -> Result<(), WebErrorCode> {
        let selection = self.selection();
        let ends = [selection.anchor, selection.focus].map(|point| (point.block, point.byte));
        let edit = Command::Span(SpanEdit {
            from: ends[0].min(ends[1]),
            to: ends[0].max(ends[1]),
            change: SpanChange::Paragraph(format),
        });
        let edit = match self.at.cell {
            Some(cell) => Command::Within(cell, Box::new(edit)),
            None => edit,
        };
        let edit = if ends[0] == ends[1] {
            edit
        } else {
            Command::Over(selection, Box::new(edit))
        };
        self.apply(edit)?;
        self.ask(CaretAsk::Changed(selection.focus));
        Ok(())
    }

    fn has(&self, format: ParagraphFormat) -> Option<bool> {
        self.at
            .look
            .expect("paragraphs that can be set")
            .has(format)
    }

    /// The file as it is saved now, opened again.
    fn reopened(&mut self, format: LocalFormat) -> Self {
        let bytes = self.adapter.export(format).unwrap();
        let mut adapter = NososAdapter::new(clock);
        assert!(adapter.open(format, &bytes).unwrap().editable);
        Self::of(adapter, fonts())
    }
}

/// Headings, alignment, direction and lists over several paragraphs: each is one step to undo,
/// leaves the paragraph behind the selection alone and is there when the file is opened again.
#[test]
fn paragraphs_are_set_as_one_step_and_stay_set_in_the_file() {
    for (rtl, word) in [(false, "River"), (true, ARABIC_WORD)] {
        let body: String = (0..4).map(|_| paragraph(word, rtl)).collect();
        let mut page = Page::new(&body);
        for format in ParagraphFormat::ALL {
            page.show(None, (0, 0), (2, 2));
            if page.has(format) == Some(true) || format == ParagraphFormat::NoList {
                // It starts as plain text at its start, in its own direction.
                continue;
            }
            assert_eq!(page.has(format), Some(false), "{format:?}");
            let clean = page.adapter.fingerprint();
            page.set(format).unwrap();
            let done = page.adapter.fingerprint();
            assert_ne!(done, clean, "{format:?}");
            assert_eq!(page.has(format), Some(true), "{format:?}");
            let selection = page.selection();
            assert_eq!((selection.anchor.block, selection.focus.block), (0, 2));
            page.show(None, (3, 0), (3, 0));
            assert_eq!(page.has(format), Some(false), "{format:?} behind it");

            let mut again = page.reopened(LocalFormat::Docx);
            again.show(None, (0, 0), (2, 1000));
            assert_eq!(again.has(format), Some(true), "{format:?} opened again");
            assert!(again.text(2).ends_with(word));
            again.show(None, (3, 0), (3, 0));
            assert_eq!(again.has(format), Some(false), "{format:?} behind it");

            page.apply(Command::Doc(DocEdit::Undo)).unwrap();
            assert_eq!(page.adapter.fingerprint(), clean, "{format:?}");
            page.apply(Command::Doc(DocEdit::Redo)).unwrap();
            assert_eq!(page.adapter.fingerprint(), done, "{format:?}");
            page.apply(Command::Doc(DocEdit::Undo)).unwrap();
            assert_eq!(page.adapter.fingerprint(), clean, "{format:?}");
            assert_eq!(
                page.apply(Command::Doc(DocEdit::Undo)).err(),
                Some(WebErrorCode::Conflict),
                "{format:?} is one step"
            );
        }
    }
}

/// What only some of the selected paragraphs have is told apart from what all or none have.
/// A heading looks like one at once.
#[test]
fn a_selection_says_what_all_and_what_some_of_its_paragraphs_have() {
    use ParagraphFormat::{AlignCenter, Bullets, Heading1, Heading2, NoList, Normal, Numbers};
    let body: String = ["One", "Two", "Three"]
        .iter()
        .map(|text| paragraph(text, false))
        .collect();
    let mut page = Page::new(&body);
    let before = page.pixels();
    page.set(Heading1).unwrap();
    assert_ne!(page.pixels(), before);
    page.show(None, (0, 0), (2, 1));
    assert_eq!(page.has(Heading1), None);
    assert_eq!(page.has(Normal), None);
    assert_eq!(page.has(Heading2), Some(false));
    page.set(AlignCenter).unwrap();
    assert_eq!(page.has(AlignCenter), Some(true));
    assert_eq!(page.has(Heading1), None, "the headings stay");

    page.show(None, (0, 0), (1, 1));
    page.set(Bullets).unwrap();
    assert_eq!(page.has(Bullets), Some(true));
    page.show(None, (0, 0), (2, 1));
    assert_eq!(page.has(Bullets), None);
    page.set(Numbers).unwrap();
    assert_eq!(page.has(Numbers), Some(true));
    assert_eq!(page.has(Bullets), Some(false));
    assert!(page.text(2).starts_with('3'), "{}", page.text(2));
    page.set(NoList).unwrap();
    assert_eq!(page.has(Numbers), Some(false));
    assert_eq!(page.text(2), "Three");

    // Down to the start of a paragraph: that one is neither shown nor set.
    page.show(None, (0, 0), (1, 0));
    assert_eq!(page.has(Heading1), Some(true));
    page.set(Heading2).unwrap();
    page.show(None, (1, 0), (1, 0));
    assert_eq!(page.has(Normal), Some(true));
}

/// The start and the end of a line go with the text, also where the file says no direction,
/// and the caret runs the way a paragraph is told to.
#[test]
fn alignment_goes_with_the_text_and_the_caret_with_the_direction() {
    use ParagraphFormat::{AlignEnd, AlignStart, Ltr, Rtl};
    let mut page = Page::new(&[paragraph(ARABIC_WORD, false), paragraph("River", false)].concat());
    assert!(page.at.caret.rtl);
    assert_eq!(
        (page.has(Rtl), page.has(AlignStart)),
        (Some(true), Some(true))
    );
    page.set(AlignEnd).unwrap();
    assert_eq!(page.has(AlignEnd), Some(true));
    let end = page.at.caret.caret[0];
    assert!(end < 300, "the end of Arabic text is on the left: {end}");
    assert_eq!(page.reopened(LocalFormat::Docx).has(AlignEnd), Some(true));
    // To say the direction it has already moves nothing.
    page.set(Rtl).unwrap();
    assert_eq!(page.has(AlignEnd), Some(true));
    assert!((page.at.caret.caret[0] - end).abs() <= 1);
    page.set(Ltr).unwrap();
    assert!(!page.at.caret.rtl, "the input element follows");
    assert_eq!(
        (page.has(Ltr), page.has(AlignEnd)),
        (Some(true), Some(true))
    );
    assert!(page.at.caret.caret[0] > 400);
    let again = page.reopened(LocalFormat::Docx);
    assert!(!again.at.caret.rtl);
    assert_eq!(
        (again.has(Ltr), again.has(AlignEnd)),
        (Some(true), Some(true))
    );

    page.show(None, (1, 0), (1, 0));
    page.set(Rtl).unwrap();
    assert!(page.at.caret.rtl);
    assert_eq!(page.has(AlignStart), Some(true));
    assert!(page.at.caret.caret[0] > 400);
}

/// A whole table in the selection is refused and nothing is set. The text of a cell is set like
/// any other.
#[test]
fn a_whole_table_is_not_set_and_a_cell_is() {
    use ParagraphFormat::{AlignCenter, Bullets, Heading1, Rtl};
    let body = [
        paragraph("Before", false),
        table(),
        paragraph("After", false),
    ]
    .concat();
    let mut page = Page::new(&body);
    let clean = page.adapter.fingerprint();
    for format in ParagraphFormat::ALL {
        page.show(None, (0, 0), (2, 2));
        assert_eq!(page.at.look, None);
        assert_eq!(page.set(format).err(), Some(WebErrorCode::Unsupported));
        assert_eq!(page.adapter.fingerprint(), clean);
    }
    let cell = CellAt {
        block: 1,
        row: 0,
        col: 0,
    };
    for format in [Heading1, AlignCenter, Bullets, Rtl] {
        page.show(Some(cell), (0, 0), (0, 2));
        assert_eq!(page.has(format), Some(false), "{format:?}");
        page.set(format).unwrap();
        assert_eq!(page.at.cell, Some(cell));
        assert_eq!(page.has(format), Some(true), "{format:?}");
        let mut again = page.reopened(LocalFormat::Docx);
        again.show(Some(cell), (0, 0), (0, 0));
        assert_eq!(again.has(format), Some(true), "{format:?} opened again");
        page.apply(Command::Doc(DocEdit::Undo)).unwrap();
        assert_eq!(page.adapter.fingerprint(), clean, "{format:?}");
    }
}

/// In a document that records its changes, what the engine records is done and is a tracked
/// change in the file. What it cannot record is refused: nobody would see that it changed.
#[test]
fn a_document_that_tracks_changes_takes_only_what_is_recorded() {
    use ParagraphFormat::{AlignCenter, Bullets, Heading1, NoList, Normal, Numbers};
    let settings: Related = (
        "settings.xml",
        "settings",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.settings+xml",
        format!("<w:settings xmlns:w=\"{W}\"><w:trackRevisions/></w:settings>").into_bytes(),
    );
    let body = [paragraph("Agreed", false), table()].concat();
    let (adapter, fonts) = opened(&docx_related(&body, Some(&settings)));
    let mut page = Page::of(adapter, fonts);
    let clean = page.adapter.fingerprint();
    for format in [Normal, Heading1, Bullets, Numbers, NoList] {
        assert_eq!(page.set(format).err(), Some(WebErrorCode::Unsupported));
    }
    let cell = CellAt {
        block: 1,
        row: 0,
        col: 0,
    };
    page.show(Some(cell), (0, 0), (0, 0));
    assert_eq!(page.set(AlignCenter).err(), Some(WebErrorCode::Unsupported));
    assert_eq!(page.adapter.fingerprint(), clean);

    page.show(None, (0, 0), (0, 0));
    page.set(AlignCenter).unwrap();
    assert_eq!(page.has(AlignCenter), Some(true));
    let xml = main_xml(&page.adapter.export(LocalFormat::Docx).unwrap());
    assert!(xml.contains("w:pPrChange"), "{xml}");
    page.apply(Command::Doc(DocEdit::Undo)).unwrap();
    assert_eq!(page.adapter.fingerprint(), clean);
}

/// A worker that starts again does the same edits once more, and has to come to the same
/// state after each of them. One that is set differently is another state.
#[test]
fn set_paragraphs_replay_to_the_same_state_after_every_edit() {
    let body: String = (0..3).map(|_| paragraph(MIXED, true)).collect();
    let run = || {
        let (mut adapter, fonts) = opened(&docx(&body));
        let mut states = vec![adapter.fingerprint().unwrap()];
        let sets = ParagraphFormat::ALL.map(Some).into_iter();
        // Then back twice and on once.
        for (index, format) in sets.chain([None; 3]).enumerate() {
            let command = match format {
                Some(format) => Command::Span(SpanEdit {
                    from: (0, 0),
                    to: (1, adapter.paragraph_text(1).unwrap().len() as u32),
                    change: SpanChange::Paragraph(format),
                }),
                None if index + 1 < ParagraphFormat::ALL.len() + 3 => Command::Doc(DocEdit::Undo),
                None => Command::Doc(DocEdit::Redo),
            };
            let op = Op {
                id: [index as u8 + 1; 16],
                command,
            };
            let patch = adapter.apply(&op, &fonts).unwrap();
            assert_eq!(Some(patch.fingerprint), adapter.fingerprint());
            states.push(patch.fingerprint);
        }
        states
    };
    let states = run();
    assert_eq!(states, run());
    // Heading 1 and centered text read the same as plain text and are not the same.
    assert_ne!(states[2], states[1]);
    assert_ne!(states[6], states[5]);
}

/// An OpenDocument text takes all of it too, and has it when it is opened again.
#[test]
fn an_odt_keeps_headings_alignment_direction_and_lists() {
    use ParagraphFormat::{AlignEnd, Bullets, Heading2, Justify, Numbers, Rtl};
    let mut adapter = NososAdapter::new(clock);
    assert!(adapter.create_as(LocalFormat::Odt, false).unwrap().editable);
    let mut page = Page::of(adapter, fonts());
    let formats = [Heading2, AlignEnd, Justify, Rtl, Bullets, Numbers];
    let text = vec!["Word"; formats.len()].join("\n");
    page.span(SpanChange::Replace(text)).unwrap();
    for (block, format) in (0..).zip(formats) {
        page.show(None, (block, 0), (block, 0));
        assert_eq!(page.has(format), Some(false), "{format:?}");
        page.set(format).unwrap();
        assert_eq!(page.has(format), Some(true), "{format:?}");
    }
    let mut again = page.reopened(LocalFormat::Odt);
    for (block, format) in (0..).zip(formats) {
        again.show(None, (block, 0), (block, 0));
        assert_eq!(again.has(format), Some(true), "{format:?} opened again");
        assert!(again.text(block).ends_with("Word"));
    }
    // And is edited on.
    again.show(None, (0, 0), (0, 0));
    again.set(ParagraphFormat::Normal).unwrap();
    assert_eq!(
        again
            .reopened(LocalFormat::Odt)
            .has(ParagraphFormat::Normal),
        Some(true)
    );
}

impl Page {
    /// Do one edit, and give what the worker says about it.
    fn patch(&mut self, command: Command) -> Patch {
        self.ops += 1;
        let op = Op {
            id: u128::from(self.ops).to_le_bytes(),
            command,
        };
        self.adapter.apply(&op, &self.fonts).unwrap()
    }
}

/// Eight items of a list, then a table with `cell`, an item and another table with an item.
fn list_through_tables(cell: &str) -> Page {
    let table = |cell: &str| format!("<w:tbl><w:tr><w:tc>{cell}</w:tc></w:tr></w:tbl>");
    let mut body: String = (0..8).map(|_| list_item("Item", 0)).collect();
    body += &table(cell);
    body += &list_item("After", 0);
    body += &table(&list_item("Other", 0));
    body += &paragraph("End", false);
    let numbering: Related = (
        "numbering.xml",
        "numbering",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.numbering+xml",
        format!(
            "<w:numbering xmlns:w=\"{W}\"><w:abstractNum w:abstractNumId=\"0\"><w:lvl w:ilvl=\"0\">\
             <w:start w:val=\"1\"/><w:numFmt w:val=\"decimal\"/><w:lvlText w:val=\"%1.\"/></w:lvl>\
             </w:abstractNum><w:num w:numId=\"1\"><w:abstractNumId w:val=\"0\"/></w:num></w:numbering>"
        )
        .into_bytes(),
    );
    let (adapter, fonts) = opened(&docx_related(&body, Some(&numbering)));
    Page::of(adapter, fonts)
}

/// A list goes on from the page into a cell and out of it again. The caret is beside the number
/// the item has in the document, not the one it has in the cell by itself, and everything that
/// is numbered again is described.
#[test]
fn a_list_set_in_a_cell_counts_on_from_the_page_and_all_its_numbers_are_described() {
    let cell = CellAt {
        block: 8,
        row: 0,
        col: 0,
    };
    let numbers = |from, to| {
        Command::Span(SpanEdit {
            from,
            to,
            change: SpanChange::Paragraph(ParagraphFormat::Numbers),
        })
    };
    let content = [list_item("One", 0), paragraph("Two", false)].concat();
    let mut page = list_through_tables(&content);
    page.show(Some(cell), (1, 3), (1, 3));
    let clean = page.adapter.fingerprint();
    let patch = page.patch(Command::Within(cell, Box::new(numbers((1, 3), (1, 3)))));
    assert_eq!(patch.status, PatchStatus::Complete);
    let texts: Vec<&str> = patch
        .upserts
        .iter()
        .map(|node| node.text.as_str())
        .collect();
    assert_eq!(
        texts,
        ["9.  One\n10.  Two", "11.  After", "12.  Other"],
        "the cell, the page and the other table"
    );
    let caret = page.ask(CaretAsk::Changed(at(1, 3))).caret.clone();
    assert_eq!((caret.text.as_str(), caret.point.byte), ("10.  Two", 8));
    // Taken back, and done again.
    page.apply(Command::Doc(DocEdit::Undo)).unwrap();
    assert_eq!(page.adapter.fingerprint(), clean);
    let caret = page.ask(CaretAsk::Changed(caret.point)).caret.clone();
    assert_eq!((caret.text.as_str(), caret.point.byte), ("Two", 3));
    page.apply(Command::Doc(DocEdit::Redo)).unwrap();
    let caret = page.ask(CaretAsk::Changed(caret.point)).caret.clone();
    assert_eq!((caret.text.as_str(), caret.point.byte), ("10.  Two", 8));

    // What was selected still is, beside the numbers.
    let mut page = list_through_tables(&content);
    page.show(Some(cell), (1, 1), (1, 3));
    page.set(ParagraphFormat::Numbers).unwrap();
    assert_eq!((page.at.anchor.byte, page.at.caret.point.byte), (6, 8));

    // Text that makes another item leaves the caret at its end.
    let mut page = list_through_tables(&list_item("One", 0));
    let end = "9.  One".len() as u32;
    page.show(Some(cell), (0, end), (0, end));
    let more = Command::Span(SpanEdit {
        from: (0, end),
        to: (0, end),
        change: SpanChange::Replace("\nTwo".to_owned()),
    });
    let patch = page.patch(Command::Within(cell, Box::new(more)));
    assert_eq!(patch.status, PatchStatus::Complete);
    assert!(patch.upserts.iter().any(|node| node.text == "11.  After"));
    assert!(patch.upserts.iter().any(|node| node.text == "12.  Other"));
    let caret = &page.ask(CaretAsk::Changed(at(0, end))).caret;
    assert_eq!((caret.text.as_str(), caret.point.byte), ("10.  Two", 8));

    // Letters number nothing again: only the cell is described.
    let letter = Command::Text(TextEdit {
        block: 0,
        start: end,
        end,
        text: "x".to_owned(),
    });
    let patch = page.patch(Command::Within(cell, Box::new(letter)));
    assert_eq!(patch.upserts.len(), 1);
    assert_eq!(patch.upserts[0].text, "9.  Onex\n10.  Two");
}

/// A paragraph that says no direction has the one of its pages. The caret, the toolbar and what
/// is read aloud all say that one, on the page and in a cell.
#[test]
fn the_direction_of_the_pages_is_the_one_of_the_caret_and_of_the_toolbar() {
    use ParagraphFormat::{AlignStart, Ltr, Rtl};
    let pages = "<w:sectPr><w:bidi/></w:sectPr>";
    let mut page = Page::new(&(paragraph("River", false) + &table() + pages));
    let cell = CellAt {
        block: 1,
        row: 0,
        col: 0,
    };
    for place in [None, Some(cell)] {
        page.show(place, (0, 0), (0, 0));
        assert!(page.at.caret.rtl, "{place:?}");
        assert_eq!(
            [Rtl, Ltr, AlignStart].map(|format| page.has(format)),
            [Some(true), Some(false), Some(true)],
            "{place:?}"
        );
        page.set(Ltr).unwrap();
        assert!(!page.at.caret.rtl, "{place:?}");
        assert_eq!(page.has(Ltr), Some(true), "{place:?}");
        page.apply(Command::Doc(DocEdit::Undo)).unwrap();
    }
    let nodes = page.adapter.describe(all(256), &page.fonts).unwrap();
    assert!(nodes.upserts.iter().all(|node| node.rtl));

    // Each section has its own, and the last one none.
    let body = [
        "<w:p><w:pPr><w:sectPr><w:bidi/></w:sectPr></w:pPr><w:r><w:t>Inside</w:t></w:r></w:p>",
        &paragraph("Outside", false),
    ]
    .concat();
    let mut page = Page::new(&body);
    let nodes = page.adapter.describe(all(256), &page.fonts).unwrap();
    for (text, rtl) in [("Inside", true), ("Outside", false)] {
        let node = nodes.upserts.iter().find(|node| node.text == text).unwrap();
        assert_eq!(node.rtl, rtl, "{text}");
        page.show(None, (node.id as u32, 0), (node.id as u32, 0));
        assert_eq!(page.at.caret.rtl, rtl, "{text}");
        assert_eq!(page.has(Rtl), Some(rtl), "{text}");
    }
}

/// An OpenDocument text with this content, as another program writes it: no paragraph and no
/// page says a direction.
fn odt(content: &str) -> Vec<u8> {
    odt_with(content, true)
}

/// The same, also without the part that has the styles and the pages, which a file may leave
/// out.
fn odt_with(content: &str, has_styles: bool) -> Vec<u8> {
    const KIND: &str = "application/vnd.oasis.opendocument.text";
    let ns =
        |name: &str| format!("xmlns:{name}=\"urn:oasis:names:tc:opendocument:xmlns:{name}:1.0\"");
    let spaces = ["office", "text", "style", "table"].map(ns).join(" ");
    let entry = |path: &str, kind: &str| {
        format!(
            "<manifest:file-entry manifest:full-path=\"{path}\" manifest:media-type=\"{kind}\"/>"
        )
    };
    let manifest = format!(
        "<manifest:manifest {} manifest:version=\"1.3\">{}{}{}</manifest:manifest>",
        ns("manifest"),
        entry("/", KIND),
        entry("content.xml", "text/xml"),
        if has_styles {
            entry("styles.xml", "text/xml")
        } else {
            String::new()
        },
    );
    let styles = format!("<office:document-styles {spaces} office:version=\"1.3\"/>");
    let content = format!(
        "<office:document-content {spaces} office:version=\"1.3\"><office:body><office:text>\
         {content}</office:text></office:body></office:document-content>"
    );
    let mut entries = vec![
        ("mimetype", KIND.as_bytes()),
        ("META-INF/manifest.xml", manifest.as_bytes()),
        ("content.xml", content.as_bytes()),
    ];
    if has_styles {
        entries.push(("styles.xml", styles.as_bytes()));
    }
    zip_with(&entries, None)
}

fn opened_odt(content: &str) -> Page {
    opened_file(&odt(content))
}

fn opened_file(bytes: &[u8]) -> Page {
    let mut adapter = NososAdapter::new(clock);
    let meta = adapter.open(LocalFormat::Odt, bytes).unwrap();
    assert!(meta.editable);
    Page::of(adapter, fonts())
}

/// Arabic text that says no direction runs from right to left because of its letters. Once the
/// file is written anew it says so: for the paragraphs that were set, for the ones nobody
/// touched and for those in a table.
#[test]
fn arabic_text_in_an_odt_keeps_its_direction_and_its_side_when_it_is_saved() {
    use ParagraphFormat::{
        AlignCenter, AlignEnd, AlignStart, Bullets, Heading2, Justify, Ltr, Rtl,
    };
    let formats = [AlignEnd, AlignCenter, Justify, Heading2, Bullets];
    let line = format!("<text:p>{ARABIC_WORD}</text:p>");
    let table = format!(
        "<table:table table:name=\"T\"><table:table-column/><table:table-row>\
         <table:table-cell>{line}</table:table-cell></table:table-row></table:table>"
    );
    // One for each, one that is set to its end and back, one nobody touches, and an English one.
    let back = formats.len() as u32;
    let (untouched, english) = (back + 1, back + 2);
    let cell = CellAt {
        block: back + 3,
        row: 0,
        col: 0,
    };
    let content = [
        line.repeat(formats.len() + 2),
        "<text:p>River</text:p>".to_owned(),
        table,
        line.clone(),
    ]
    .concat();
    let mut page = opened_odt(&content);
    for (block, format) in (0..).zip(formats) {
        page.show(None, (block, 0), (block, 0));
        assert_eq!(page.has(Rtl), Some(true), "{format:?}");
        page.set(format).unwrap();
    }
    page.show(None, (back, 0), (back, 0));
    page.set(AlignEnd).unwrap();
    page.set(AlignStart).unwrap();
    page.show(Some(cell), (0, 0), (0, 0));
    page.set(AlignEnd).unwrap();

    let state = page.adapter.fingerprint();
    let mut again = page.reopened(LocalFormat::Odt);
    assert_eq!(page.adapter.fingerprint(), state, "saving changes nothing");
    let mut same = |place: Option<CellAt>, block: u32, format: ParagraphFormat| {
        page.show(place, (block, 0), (block, 0));
        again.show(place, (block, 0), (block, 0));
        for page in [&page, &again] {
            assert!(page.at.caret.rtl, "{format:?}");
            assert_eq!(page.has(Rtl), Some(true), "{format:?}");
            assert_eq!(page.has(format), Some(true), "{format:?}");
        }
        let [was, is] = [&page, &again].map(|page| page.at.caret.caret[0]);
        // How far a list is set in is not what this is about.
        let moved = format != Bullets && (was - is).abs() > 2;
        assert!(!moved, "{format:?} moved from {was} to {is}");
    };
    for (block, format) in (0..).zip(formats) {
        same(None, block, format);
    }
    same(None, back, AlignStart);
    same(None, untouched, AlignStart);
    same(Some(cell), 0, AlignEnd);
    again.show(None, (english, 0), (english, 0));
    assert_eq!(again.has(Ltr), Some(true));
}

/// Words typed into an OpenDocument text change only the words in its file. It says no more
/// about directions than before, and still reads the same.
#[test]
fn words_typed_into_an_odt_add_no_direction_to_its_file() {
    let line = format!("<text:p>{ARABIC_WORD}</text:p>");
    let mut page = opened_odt(&line.repeat(2));
    page.apply(replace(1, 0, 0, 0, ARABIC_WORD).command)
        .unwrap();
    let bytes = page.adapter.export(LocalFormat::Odt).unwrap();
    let xml = String::from_utf8(unzip(&bytes)["content.xml"].clone()).unwrap();
    assert!(xml.contains(&ARABIC_WORD.repeat(2)), "{xml}");
    assert!(!xml.contains("writing-mode"), "{xml}");
    let again = page.reopened(LocalFormat::Odt);
    assert!(again.at.caret.rtl);
    assert_eq!(again.has(ParagraphFormat::Rtl), Some(true));
}

/// Paragraphs that say no direction, and whether each runs from right to left. The first strong
/// character decides, which is not always a letter and not always the first one of the text.
fn by_letters() -> Vec<(String, bool)> {
    let word = ARABIC_WORD;
    vec![
        (format!("\u{200E}{word}"), false),
        ("\u{200F}River".to_owned(), true),
        (format!("12 (3) {word} River"), true),
        (format!("12 (3) River {word}"), false),
        ("12 (3)".to_owned(), false),
        // What is isolated does not decide for the text around it.
        (format!("\u{2067}{word}\u{2069} River"), false),
        (format!("\u{2066}River\u{2069} {word}"), true),
        ("\u{5D0}\u{5D1} River".to_owned(), true),
    ]
}

/// The direction the engine lays the first lines out in, one line for each paragraph.
fn laid_out(bytes: &[u8]) -> Vec<bool> {
    let doc = nosos_core::parse(bytes).unwrap();
    let mut layout = nosos_core::DocumentLayout::new(&doc, true).unwrap();
    layout.ensure_all(&doc).unwrap();
    let lines = layout.pages()[0].lines.iter();
    lines.map(|line| line.line.rtl).collect()
}

/// The caret, the toolbar and what is read aloud say the direction the lines are drawn in, also
/// where a mark and not a letter gives it, and where the first letters are hidden.
#[test]
fn a_paragraph_that_says_no_direction_has_the_one_its_lines_are_drawn_in() {
    use ParagraphFormat::{Ltr, Rtl};
    let mut cases = by_letters();
    let mut body: String = cases
        .iter()
        .map(|(text, _)| paragraph(text, false))
        .collect();
    let hidden = "<w:r><w:rPr><w:vanish/></w:rPr><w:t>River</w:t></w:r>";
    body += &format!("<w:p>{hidden}<w:r><w:t>{ARABIC_WORD}</w:t></w:r></w:p>");
    cases.push((format!("River{ARABIC_WORD}"), true));
    let bytes = docx(&body);
    let mut page = Page::new(&body);
    let laid = laid_out(&bytes);
    let nodes = page.adapter.describe(all(256), &page.fonts).unwrap();
    for (block, (text, rtl)) in (0..).zip(&cases) {
        let at = block as usize;
        assert_eq!(laid[at], *rtl, "the engine: {text:?}");
        assert_eq!(nodes.upserts[at].rtl, *rtl, "read aloud: {text:?}");
        page.show(None, (block, 0), (block, 0));
        assert_eq!(page.at.caret.rtl, *rtl, "the caret: {text:?}");
        assert_eq!(page.has(Rtl), Some(*rtl), "{text:?}");
        assert_eq!(page.has(Ltr), Some(!*rtl), "{text:?}");
    }
}

/// An OpenDocument text that is written anew still reads the way it was laid out.
#[test]
fn an_odt_written_anew_keeps_the_direction_its_marks_give() {
    let cases = by_letters();
    let mut content = "<text:p>Title</text:p>".to_owned();
    for (text, _) in &cases {
        content += &format!("<text:p>{text}</text:p>");
    }
    let mut page = opened_odt(&content);
    page.set(ParagraphFormat::Heading1).unwrap();
    let bytes = page.adapter.export(LocalFormat::Odt).unwrap();
    for (bytes, which) in [(odt(&content), "before"), (bytes, "after")] {
        let laid = laid_out(&bytes);
        for (at, (text, rtl)) in (1..).zip(&cases) {
            assert_eq!(laid[at], *rtl, "{which}: {text:?}");
        }
    }
    let mut again = page.reopened(LocalFormat::Odt);
    for (block, (text, rtl)) in (1..).zip(&cases) {
        again.show(None, (block, 0), (block, 0));
        assert_eq!(again.at.caret.rtl, *rtl, "{text:?}");
    }
}

/// A paragraph with two footnotes, an endnote and a comment. All but the second note are Arabic.
fn with_notes() -> String {
    let note = |class: &str, number: u32, text: &str| {
        format!(
            "<text:note text:note-class=\"{class}\"><text:note-citation>{number}\
             </text:note-citation><text:note-body><text:p>{text}</text:p></text:note-body>\
             </text:note>"
        )
    };
    [
        "<text:p>River",
        &note("footnote", 1, ARABIC_WORD),
        &note("footnote", 2, "Bank"),
        &note("endnote", 1, ARABIC_WORD),
        &format!("<office:annotation><text:p>{ARABIC_WORD}</text:p></office:annotation>"),
        "</text:p>",
    ]
    .concat()
}

/// The footnotes, the endnotes and the comments of a file: whether each is Arabic, and the
/// direction it says.
fn said(bytes: &[u8]) -> [Vec<(bool, Option<bool>)>; 3] {
    let doc = nosos_core::parse(bytes).unwrap();
    let of = |notes: &[nosos_core::Paragraph]| -> Vec<(bool, Option<bool>)> {
        let text = |note: &nosos_core::Paragraph| -> String {
            note.runs.iter().map(|run| run.text.as_str()).collect()
        };
        let notes = notes.iter();
        notes
            .map(|note| (text(note).contains(ARABIC_WORD), note.format.bidi))
            .collect()
    };
    [of(&doc.footnotes), of(&doc.endnotes), of(&doc.comments)]
}

/// Notes and comments are written with the text. Those that say no direction keep the one of
/// their letters when the file is written anew, and go on saying none when it is not.
#[test]
fn notes_and_comments_in_an_odt_keep_their_direction_when_it_is_saved() {
    let content = format!("<text:p>Title</text:p>{}", with_notes());
    let (arabic, english) = ((true, Some(true)), (false, Some(false)));

    let mut page = opened_odt(&content);
    let state = page.adapter.fingerprint();
    page.set(ParagraphFormat::Heading1).unwrap();
    let bytes = page.adapter.export(LocalFormat::Odt).unwrap();
    assert_eq!(
        said(&bytes),
        [vec![arabic, english], vec![arabic], vec![arabic]]
    );
    let told = said(&bytes);
    page.apply(Command::Doc(DocEdit::Undo)).unwrap();
    assert_eq!(page.adapter.fingerprint(), state, "saving changes nothing");

    // Only words change: so does only that in the file.
    page.apply(replace(1, 0, 0, 0, "A ").command).unwrap();
    let bytes = page.adapter.export(LocalFormat::Odt).unwrap();
    assert_eq!(
        said(&bytes),
        [
            vec![(true, None), (false, None)],
            vec![(true, None)],
            vec![(true, None)]
        ]
    );
    // Nothing else says one for them, so their letters do. And they stand there as before.
    assert_eq!(nosos_core::parse(&bytes).unwrap().section.rtl, None);
    let xml = String::from_utf8(unzip(&bytes)["content.xml"].clone()).unwrap();
    assert!(!xml.contains("writing-mode"), "{xml}");
    let line = format!("<text:p>{ARABIC_WORD}</text:p>");
    assert_eq!(
        xml.matches(&format!("{line}</text:note-body>")).count(),
        2,
        "{xml}"
    );
    assert!(
        xml.contains(&format!("{line}</office:annotation>")),
        "{xml}"
    );

    // The next edit of that file writes it anew, and they still run the same way.
    let mut again = opened_file(&bytes);
    assert_eq!(again.text(0), "A Title");
    again.set(ParagraphFormat::Heading1).unwrap();
    assert_eq!(said(&again.adapter.export(LocalFormat::Odt).unwrap()), told);
}

/// A file may come without the part that has its pages. The engine puts one in, and its pages
/// say that they run from left to right, also when it only changes the words of the text. Arabic
/// text that says no direction must not turn because of that: on the page, in a table, in a note
/// and in a comment, and after the next edit as well.
#[test]
fn words_typed_into_an_odt_without_page_styles_do_not_turn_its_arabic_text() {
    use ParagraphFormat::{AlignStart, Ltr, Rtl};
    let line = format!("<text:p>{ARABIC_WORD}</text:p>");
    let content = [
        "<text:p>Title</text:p>",
        &line,
        &format!(
            "<table:table table:name=\"T\"><table:table-column/><table:table-row>\
             <table:table-cell>{line}</table:table-cell></table:table-row></table:table>"
        ),
        &with_notes(),
    ]
    .concat();
    let cell = CellAt {
        block: 2,
        row: 0,
        col: 0,
    };
    let places = [
        (None, 0, false),
        (None, 1, true),
        (Some(cell), 0, true),
        (None, 3, false),
    ];
    let (arabic, english) = ((true, Some(true)), (false, Some(false)));
    let mut bytes = odt_with(&content, false);
    assert!(!unzip(&bytes).contains_key("styles.xml"));
    for round in ["first", "second"] {
        let mut page = opened_file(&bytes);
        let before = page.text(0);
        page.apply(replace(1, 0, 0, 0, "A ").command).unwrap();
        let state = page.adapter.fingerprint();
        bytes = page.adapter.export(LocalFormat::Odt).unwrap();
        assert_eq!(page.adapter.fingerprint(), state, "saving changes nothing");
        // The pages say it now: nothing can be left to the letters.
        assert!(unzip(&bytes).contains_key("styles.xml"));
        let saved = nosos_core::parse(&bytes).unwrap();
        assert_eq!(saved.section.rtl, Some(false));
        assert_eq!(
            said(&bytes),
            [vec![arabic, english], vec![arabic], vec![arabic]],
            "{round}"
        );
        let mut again = opened_file(&bytes);
        assert_eq!(again.text(0), format!("A {before}"));
        for (place, block, rtl) in places {
            for page in [&mut page, &mut again] {
                page.show(place, (block, 0), (block, 0));
                assert_eq!(page.at.caret.rtl, rtl, "{round}: {place:?} {block}");
                assert_eq!(page.has(Rtl), Some(rtl), "{round}: {place:?} {block}");
                assert_eq!(page.has(Ltr), Some(!rtl), "{round}: {place:?} {block}");
                assert_eq!(page.has(AlignStart), Some(true), "{round}: {place:?}");
            }
            // How wide a column is that says no width is not what this is about.
            let [was, is] = [&page, &again].map(|page| page.at.caret.caret[0]);
            let moved = place.is_none() && (was - is).abs() > 2;
            assert!(!moved, "{round}: moved from {was} to {is}");
        }
    }
}

/// The state of a document as every worker told it before paragraphs could be set. It is written
/// down here once more, as it was at commit `bd08da3c`, and not taken from the worker of now:
/// what a shell has from such a worker cannot change any more.
fn state_before_paragraphs(format: LocalFormat, doc: &nosos_core::Document) -> [u8; 32] {
    use nosos_core::{Block, Paragraph};
    fn paragraph(bytes: &mut Vec<u8>, paragraph: &Paragraph) {
        bytes.extend_from_slice(&(paragraph.runs.len() as u64).to_le_bytes());
        for run in &paragraph.runs {
            bytes.extend_from_slice(&(run.text.len() as u64).to_le_bytes());
            bytes.extend_from_slice(run.text.as_bytes());
            let format = &run.format;
            bytes.push(
                u8::from(format.bold)
                    | (u8::from(format.italic) << 1)
                    | (u8::from(format.underline) << 2)
                    | (u8::from(format.strike) << 3)
                    | (u8::from(format.rtl) << 4),
            );
            bytes.extend_from_slice(&format.size.unwrap_or(0.0).to_bits().to_le_bytes());
            bytes.extend_from_slice(&(format.font.len() as u64).to_le_bytes());
            bytes.extend_from_slice(format.font.as_bytes());
        }
    }
    let mut bytes = Vec::new();
    bytes.extend_from_slice(format.as_str().as_bytes());
    bytes.extend_from_slice(&(doc.blocks.len() as u64).to_le_bytes());
    for block in &doc.blocks {
        match block {
            Block::Paragraph(p) => {
                bytes.push(1);
                paragraph(&mut bytes, p);
            }
            Block::Table(rows) => {
                bytes.push(2);
                bytes.extend_from_slice(&(rows.len() as u64).to_le_bytes());
                for row in rows {
                    bytes.extend_from_slice(&(row.len() as u64).to_le_bytes());
                    for cell in row {
                        bytes.extend_from_slice(&(cell.paragraphs.len() as u64).to_le_bytes());
                        for p in &cell.paragraphs {
                            paragraph(&mut bytes, p);
                        }
                    }
                }
            }
            Block::Break => bytes.push(3),
        }
    }
    sha256(&bytes)
}

/// Which worker the page gets.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Made {
    Now,
    /// From before paragraphs could be set.
    Before,
    /// One of now with a fault: it makes another heading than it was told to.
    Wrong,
}

/// The real engine in one of these workers.
struct Engine {
    nosos: NososAdapter,
    made: Made,
    format: LocalFormat,
}

impl Engine {
    fn state(&self, now: [u8; 32]) -> [u8; 32] {
        match self.nosos.document() {
            Some(doc) if self.made == Made::Before => state_before_paragraphs(self.format, doc),
            _ => now,
        }
    }

    fn told(&self, mut patch: Patch) -> Patch {
        patch.fingerprint = self.state(patch.fingerprint);
        patch
    }
}

impl EngineSession for Engine {
    fn open(&mut self, format: LocalFormat, bytes: &[u8]) -> Result<Meta, WebErrorCode> {
        self.format = format;
        let mut meta = self.nosos.open(format, bytes)?;
        meta.fingerprint = self.state(meta.fingerprint);
        Ok(meta)
    }

    fn create(&mut self, rtl: bool) -> Result<Meta, WebErrorCode> {
        self.nosos.create(rtl)
    }

    fn apply(&mut self, op: &Op, fonts: &FontStore) -> Result<Patch, WebErrorCode> {
        let mut op = op.clone();
        if let Command::Span(SpanEdit {
            change: SpanChange::Paragraph(format),
            ..
        }) = &mut op.command
        {
            assert_ne!(self.made, Made::Before, "it cannot even read this");
            if self.made == Made::Wrong {
                *format = ParagraphFormat::Heading2;
            }
        }
        let patch = self.nosos.apply(&op, fonts)?;
        Ok(self.told(patch))
    }

    fn paint(
        &mut self,
        view: Viewport,
        limits: &Limits,
        fonts: &FontStore,
    ) -> Result<Surface, WebErrorCode> {
        self.nosos.paint(view, limits, fonts)
    }

    fn describe(&self, window: Window, fonts: &FontStore) -> Result<Patch, WebErrorCode> {
        let patch = self.nosos.describe(window, fonts)?;
        Ok(self.told(patch))
    }

    fn hit(&self, point: Point, fonts: &FontStore) -> Result<Selection, WebErrorCode> {
        self.nosos.hit(point, fonts)
    }

    fn export(&self, format: LocalFormat) -> Result<Vec<u8>, WebErrorCode> {
        self.nosos.export(format)
    }

    fn close(&mut self) {
        self.nosos.close();
    }
}

/// The shell's own supervisor with real documents behind it, and workers that break.
struct Tab {
    sup: WorkerSupervisor,
    /// The worker it gets next.
    next: Made,
    worker: Option<(u32, Made, Dispatcher<Engine>)>,
    fonts: &'static BuiltPack,
    stopped: Option<WebErrorCode>,
    /// Why edits were refused.
    refused: Vec<WebErrorCode>,
}

impl Tab {
    fn open(first: Made, format: LocalFormat, bytes: &[u8]) -> Self {
        static FONTS: OnceLock<BuiltPack> = OnceLock::new();
        let fonts = FONTS.get_or_init(base);
        let path = "/assets/worker.js".to_owned();
        let session = *b"SESSION-NONCE-16";
        let mut tab = Self {
            sup: WorkerSupervisor::new(WebEngine::Nosos, path, vec![fonts.key], session, false),
            next: first,
            worker: None,
            fonts,
            stopped: None,
            refused: Vec::new(),
        };
        let bytes = bytes.into();
        let actions = tab.sup.start(DocSource::Bytes { format, bytes });
        tab.run(actions);
        assert_eq!(tab.sup.stage(), Stage::Ready);
        tab
    }

    fn run(&mut self, actions: Vec<HostAction>) {
        let mut queue: VecDeque<HostAction> = actions.into();
        while let Some(action) = queue.pop_front() {
            match action {
                HostAction::Spawn { generation, .. } => {
                    let engine = Engine {
                        nosos: NososAdapter::new(clock),
                        made: self.next,
                        format: LocalFormat::Docx,
                    };
                    let worker =
                        Dispatcher::new(WebEngine::Nosos, release_tag(WEB_RELEASE), engine);
                    self.worker = Some((generation, self.next, worker));
                    queue.extend(self.sup.booted(generation));
                }
                HostAction::Terminate { .. } => self.worker = None,
                HostAction::LoadPack(id) => {
                    let bytes = self.fonts.compressed.clone().into();
                    queue.extend(self.sup.pack_loaded(id, bytes));
                }
                HostAction::Post {
                    generation,
                    header,
                    attachment,
                } => {
                    let Some((_, made, worker)) =
                        self.worker.as_mut().filter(|(of, ..)| *of == generation)
                    else {
                        continue;
                    };
                    let mut request = Envelope::<Request>::decode(&header).unwrap();
                    if let Request::Hello { release, .. } = &mut request.body {
                        // To one from before, this is a release like any other.
                        if *made == Made::Before && *release != release_tag(WEB_RELEASE) {
                            *release = release_tag("0.0.0");
                        }
                    }
                    let header = request.encode().unwrap();
                    let inbound = attachment.as_deref().map_or(Inbound::None, Inbound::Bytes);
                    let Some(out) = worker.handle(&header, inbound) else {
                        continue;
                    };
                    let arrived = match &out.payload {
                        Payload::None => Arrived::None,
                        Payload::Bytes(bytes) => Arrived::Bytes(bytes.len() as u32),
                        Payload::Pixels { .. } => Arrived::Bitmap,
                    };
                    queue.extend(self.sup.reply(generation, &out.header, arrived));
                }
                HostAction::EditRejected(code) => self.refused.push(code),
                HostAction::Status(EngineStatus::Stopped(code)) => self.stopped = Some(code),
                _ => {}
            }
        }
    }

    fn edit(&mut self, command: Command) {
        let rev = self.sup.rev();
        let what = format!("{command:?}");
        let actions = self.sup.edit(command).unwrap();
        self.run(actions);
        assert!(self.refused.is_empty(), "{what}: {:?}", self.refused);
        assert_eq!(self.sup.rev(), rev + 1, "{what}");
    }

    /// The worker refuses this edit, and the shell forgets it.
    fn refused(&mut self, command: Command, why: WebErrorCode) {
        let (rev, state) = (self.sup.rev(), self.sup.fingerprint());
        let what = format!("{command:?}");
        let actions = self.sup.edit(command).unwrap();
        self.run(actions);
        assert_eq!(std::mem::take(&mut self.refused), [why], "{what}");
        assert_eq!(self.sup.take_refused().len(), 1, "{what}");
        assert_eq!(self.sup.rev(), rev, "{what}");
        assert_eq!(self.sup.fingerprint(), state, "{what}");
    }

    /// The text of a paragraph and the sizes it has.
    fn sizes(&self, block: usize) -> (String, Vec<Option<f32>>) {
        let nosos_core::Block::Paragraph(paragraph) = &self.document().blocks[block] else {
            panic!("a paragraph");
        };
        let runs = paragraph.runs.iter().filter(|run| !run.text.is_empty());
        let (text, mut sizes): (String, Vec<_>) =
            runs.map(|run| (run.text.as_str(), run.format.size)).unzip();
        sizes.dedup();
        (text, sizes)
    }

    /// The worker breaks, and the page gets another one.
    fn change_worker(&mut self, next: Made) {
        self.next = next;
        let generation = self.sup.generation();
        let actions = self.sup.fault(generation, Fault::WorkerError);
        self.run(actions);
    }

    fn document(&self) -> &nosos_core::Document {
        let (_, _, worker) = self.worker.as_ref().expect("a worker");
        worker.document().nosos.document().expect("a document")
    }

    /// The text of every paragraph and how it is set.
    fn content(&self) -> Vec<String> {
        use nosos_core::{Block, Paragraph};
        let one = |paragraph: &Paragraph| {
            let set = &paragraph.format;
            let text: String = paragraph.runs.iter().map(|run| run.text.as_str()).collect();
            let look = (set.heading, &set.align, set.bidi, &set.list, set.level);
            format!("{text}: {look:?}")
        };
        let mut all = Vec::new();
        for block in &self.document().blocks {
            match block {
                Block::Paragraph(paragraph) => all.push(one(paragraph)),
                Block::Table(rows) => {
                    for cell in rows.iter().flatten() {
                        all.extend(cell.paragraphs.iter().map(one));
                    }
                }
                Block::Break => {}
            }
        }
        all
    }
}

/// Ordinary edits of a document whose first paragraphs are `Title` and [`ARABIC_WORD`], with a
/// table in `table`. The paragraphs have alignments and directions of their own, which nobody
/// touches.
fn ordinary_edits(table: u32) -> Vec<Command> {
    let cell = CellAt {
        block: table,
        row: 0,
        col: 0,
    };
    let bold = FormatPatch {
        bold: Some(true),
        ..FormatPatch::default()
    };
    vec![
        typed(1, 0, 5, "s").command,
        replace(1, 1, 0, 0, ARABIC_WORD).command,
        Command::Doc(DocEdit::Format {
            block: 0,
            start: 0,
            end: 5,
            patch: bold,
        }),
        Command::Within(cell, Box::new(typed(1, 0, 0, "x").command)),
        // Enter in the first paragraph: the new one is set as that one is.
        Command::Doc(DocEdit::Split {
            block: 0,
            offset: 3,
        }),
        Command::Doc(DocEdit::MergePrevious { block: 1 }),
        Command::Doc(DocEdit::Undo),
        Command::Doc(DocEdit::Undo),
        Command::Doc(DocEdit::Redo),
        Command::Span(SpanEdit {
            from: (0, 1),
            to: (1, 1),
            change: SpanChange::Replace("a\nb".to_owned()),
        }),
    ]
}

/// The documents of these tests, with the block their table is in.
fn documents() -> [(LocalFormat, Vec<u8>, u32); 2] {
    let centered = "<w:p><w:pPr><w:jc w:val=\"center\"/><w:outlineLvl w:val=\"0\"/></w:pPr>\
                    <w:r><w:t>Title</w:t></w:r></w:p>";
    let body = [
        centered.to_owned(),
        paragraph(ARABIC_WORD, true),
        list_item("Alpha", 0),
        list_item("Beta", 0),
        table(),
    ]
    .concat();
    let line = format!("<text:p>{ARABIC_WORD}</text:p>");
    let content = [
        "<text:h text:outline-level=\"1\">Title</text:h>",
        &line,
        &format!(
            "<table:table table:name=\"T\"><table:table-column/><table:table-row>\
             <table:table-cell>{line}</table:table-cell></table:table-row></table:table>"
        ),
    ]
    .concat();
    [
        (LocalFormat::Docx, docx(&body), 4),
        (LocalFormat::Odt, odt(&content), 2),
    ]
}

/// While no paragraph was set, this worker tells the same states as the ones from before, for
/// the file as it is opened and after every edit.
#[test]
fn states_without_set_paragraphs_are_the_ones_from_before() {
    for (format, bytes, table) in documents() {
        let mut adapter = NososAdapter::new(clock);
        assert!(adapter.open(format, &bytes).unwrap().editable);
        let mut page = Page::of(adapter, fonts());
        let same = |page: &Page, what: &str| {
            let doc = page.adapter.document().unwrap();
            let before = state_before_paragraphs(format, doc);
            assert_eq!(
                page.adapter.fingerprint(),
                Some(before),
                "{format:?} {what}"
            );
        };
        same(&page, "opened");
        let mut edits = ordinary_edits(table);
        if format == LocalFormat::Docx {
            let level = Some(1);
            edits.insert(0, Command::Doc(DocEdit::List { block: 3, level }));
        }
        for edit in edits {
            let what = format!("{edit:?}");
            page.apply(edit).unwrap();
            same(&page, &what);
        }
        let plain = page.adapter.fingerprint();

        // A paragraph that is set is another state, also where the text goes on after it.
        page.show(None, (0, 0), (0, 0));
        page.set(ParagraphFormat::Justify).unwrap();
        let set = page.adapter.fingerprint();
        let doc = page.adapter.document().unwrap();
        assert_ne!(set, Some(state_before_paragraphs(format, doc)));
        page.apply(typed(1, 0, 0, "z").command).unwrap();
        let doc = page.adapter.document().unwrap();
        let typed_on = page.adapter.fingerprint();
        assert_ne!(typed_on, Some(state_before_paragraphs(format, doc)));
        // Taken back it is the old one, and it goes on from there as it always did.
        page.apply(Command::Doc(DocEdit::Undo)).unwrap();
        assert_eq!(page.adapter.fingerprint(), set);
        page.apply(Command::Doc(DocEdit::Undo)).unwrap();
        assert_eq!(page.adapter.fingerprint(), plain);
        page.apply(Command::Doc(DocEdit::Redo)).unwrap();
        assert_eq!(page.adapter.fingerprint(), set);
        page.apply(Command::Doc(DocEdit::Undo)).unwrap();
        page.apply(typed(2, 0, 0, "y").command).unwrap();
        same(&page, "typed after the setting was taken back");
    }
}

/// The page is updated, or an older one is put back, while a document is open. Its edits were
/// told by one worker and are done once more by the other one, which has to come to the same
/// state after each of them. Then it goes on, and the change back works too.
#[test]
fn ordinary_edits_outlive_a_change_to_a_newer_or_an_older_worker() {
    for (format, bytes, table) in documents() {
        for (first, other) in [(Made::Before, Made::Now), (Made::Now, Made::Before)] {
            let mut tab = Tab::open(first, format, &bytes);
            assert_eq!(tab.sup.sets_paragraphs(), first == Made::Now);
            for edit in ordinary_edits(table) {
                tab.edit(edit);
            }
            for next in [other, first] {
                let (rev, state) = (tab.sup.rev(), tab.sup.fingerprint());
                let content = tab.content();
                let worker = tab.sup.generation();
                tab.change_worker(next);
                let what = format!("{format:?}, {first:?} first, to {next:?}");
                assert_eq!(tab.stopped, None, "{what}");
                assert_eq!(tab.sup.stage(), Stage::Ready, "{what}");
                assert!(tab.sup.generation() > worker, "{what}");
                assert_eq!(tab.sup.rev(), rev, "{what}");
                assert_eq!(tab.sup.fingerprint(), state, "{what}");
                assert_eq!(tab.content(), content, "{what}");
                assert_eq!(tab.sup.sets_paragraphs(), next == Made::Now, "{what}");
                tab.edit(typed(1, 0, 0, "q").command);
            }
        }
    }
}

/// Set paragraphs are brought back by a worker that sets them, and only when it sets them the
/// same. Typing goes on behind them here, so the last state is not the one of the setting.
#[test]
fn set_paragraphs_are_only_brought_back_as_they_were() {
    for (format, bytes, _) in documents() {
        for (next, stops) in [
            (Made::Now, None),
            (Made::Before, Some(WebErrorCode::BadVersion)),
            (Made::Wrong, Some(WebErrorCode::Conflict)),
        ] {
            let mut tab = Tab::open(Made::Now, format, &bytes);
            tab.edit(typed(1, 0, 5, "s").command);
            tab.edit(Command::Span(SpanEdit {
                from: (1, 0),
                to: (1, 0),
                change: SpanChange::Paragraph(ParagraphFormat::Heading3),
            }));
            tab.edit(typed(1, 0, 6, "!").command);
            let (state, content) = (tab.sup.fingerprint(), tab.content());
            tab.change_worker(next);
            let what = format!("{format:?} to {next:?}");
            assert_eq!(tab.stopped, stops, "{what}");
            assert_eq!(tab.sup.journal().len(), 3, "nothing is lost: {what}");
            if stops.is_none() {
                assert_eq!(tab.sup.stage(), Stage::Ready, "{what}");
                assert_eq!(tab.sup.fingerprint(), state, "{what}");
                assert_eq!(tab.content(), content, "{what}");
            } else {
                assert_ne!(tab.sup.stage(), Stage::Ready, "{what}");
            }
        }
    }
}

/// Text in 18 points, a table and an empty paragraph.
fn large_text_and_table() -> String {
    let large = "<w:p><w:r><w:rPr><w:sz w:val=\"36\"/></w:rPr><w:t>Quote</w:t></w:r></w:p>";
    [large, &table(), &paragraph("", false)].concat()
}

/// A heading for everything from the second paragraph over the table to the last one.
fn heading_over_table() -> Command {
    let over = Selection {
        anchor: at(1, 0),
        focus: at(3, 0),
    };
    let heading = Command::Span(SpanEdit {
        from: (1, 0),
        to: (3, 0),
        change: SpanChange::Paragraph(ParagraphFormat::Heading1),
    });
    Command::Over(over, Box::new(heading))
}

/// The shell does not keep an edit the worker refused, so the next worker never sees it. What
/// is typed after it has to come out as if it had not been there: with the look from before
/// Enter, and as one step to undo with the letters before it.
#[test]
fn typing_goes_on_after_a_refused_edit_and_outlives_its_worker() {
    let cell = CellAt {
        block: 2,
        row: 0,
        col: 0,
    };
    let refusals = [
        (heading_over_table(), WebErrorCode::Unsupported),
        (replace(1, 0, 99, 99, "x").command, WebErrorCode::Conflict),
        (
            Command::Within(cell, Box::new(typed(1, 0, 99, "x").command)),
            WebErrorCode::Conflict,
        ),
        // There is nothing to do again.
        (Command::Doc(DocEdit::Redo), WebErrorCode::Conflict),
    ];
    let file = docx(&large_text_and_table());
    let large = |text: &str| (text.to_owned(), vec![Some(18.0)]);
    for (refused, why) in refusals {
        let what = format!("{refused:?}");
        let mut tab = Tab::open(Made::Now, LocalFormat::Docx, &file);
        tab.edit(Command::Doc(DocEdit::Split {
            block: 0,
            offset: 5,
        }));
        tab.refused(refused.clone(), why);
        tab.edit(typed_with(1, 1, 0, "N", false, FormatPatch::default()).command);
        tab.refused(refused.clone(), why);
        tab.edit(typed(1, 1, 1, "ext").command);
        assert_eq!(tab.sizes(1), large("Next"), "{what}");
        tab.edit(Command::Doc(DocEdit::Undo));
        assert_eq!(tab.sizes(1).0, "", "one step: {what}");
        tab.edit(Command::Doc(DocEdit::Redo));

        // A word typed over a selection is one step with it, too.
        let over = Selection {
            anchor: at(0, 0),
            focus: at(0, 5),
        };
        let first = replace(1, 0, 0, 5, "W").command;
        tab.edit(Command::Over(over, Box::new(first)));
        tab.refused(refused, why);
        tab.edit(typed(1, 0, 1, "ord").command);
        assert_eq!(tab.sizes(0), large("Word"), "{what}");
        tab.edit(Command::Doc(DocEdit::Undo));
        assert_eq!(tab.sizes(0), large("Quote"), "one step: {what}");

        let (rev, state, content) = (tab.sup.rev(), tab.sup.fingerprint(), tab.content());
        tab.change_worker(Made::Now);
        assert_eq!(tab.stopped, None, "{what}");
        assert_eq!(tab.sup.stage(), Stage::Ready, "{what}");
        assert_eq!(tab.sup.rev(), rev, "{what}");
        assert_eq!(tab.sup.fingerprint(), state, "{what}");
        assert_eq!(tab.content(), content, "{what}");
        assert_eq!(tab.sizes(1), large("Next"), "{what}");
    }
}

/// A burst of letters in a paragraph of many runs, with characters of several code points and
/// letters of both directions: they come out as typed, are one step to undo and redo with the
/// word they go on with, and outlive their worker.
#[test]
fn a_burst_in_a_paragraph_of_many_runs_is_one_step_and_outlives_its_worker() {
    const RUNS: usize = 300;
    let part = "<w:r><w:rPr><w:sz w:val=\"36\"/></w:rPr><w:t>a</w:t></w:r>";
    let file = docx(&format!("<w:p>{}</w:p>", part.repeat(RUNS)));
    let old = "a".repeat(RUNS);
    let burst = "e\u{301}\u{1F469}\u{200D}\u{1F467}\u{645}\u{64F} b".repeat(10);
    assert!(burst.len() <= 256);
    let mut tab = Tab::open(Made::Now, LocalFormat::Docx, &file);
    let end = RUNS as u32;
    tab.edit(typed_with(1, 0, end, "N", false, FormatPatch::default()).command);
    tab.edit(typed(1, 0, end + 1, &burst).command);
    let whole = (format!("{old}N{burst}"), vec![Some(18.0)]);
    assert_eq!(tab.sizes(0), whole);
    let done = tab.sup.fingerprint();
    tab.edit(Command::Doc(DocEdit::Undo));
    assert_eq!(tab.sizes(0).0, old, "one step");
    tab.edit(Command::Doc(DocEdit::Redo));
    assert_eq!(tab.sup.fingerprint(), done);
    tab.change_worker(Made::Now);
    assert_eq!(tab.stopped, None);
    assert_eq!(tab.sup.stage(), Stage::Ready);
    assert_eq!(tab.sup.fingerprint(), done);
    assert_eq!(tab.sizes(0), whole);
}

/// A control that locks what is in it ends with a sign that the next one behind it can be
/// joined with to one character. Of two letters typed between them the first one does that, and
/// the place of the second is in the locked text then. Neither is put in, and the next worker,
/// which never sees them, comes to the same document.
#[test]
fn letters_refused_beside_locked_text_leave_nothing_and_outlive_their_worker() {
    let look = |size: u32, text: &str| {
        format!("<w:r><w:rPr><w:sz w:val=\"{size}\"/></w:rPr><w:t>{text}</w:t></w:r>")
    };
    let locked = format!(
        "<w:p><w:sdt><w:sdtPr><w:id w:val=\"7\"/><w:lock w:val=\"contentLocked\"/></w:sdtPr>\
         <w:sdtContent>{}</w:sdtContent></w:sdt>{}</w:p>",
        look(36, "a\u{1F469}"),
        look(24, "\u{1F467}")
    );
    let file = docx(&[locked, paragraph("Bank", false)].concat());
    let start = "a\u{1F469}\u{1F467}";
    let burst = || typed_with(1, 0, 5, "\u{200D}x", false, FormatPatch::default()).command;
    let undo = || Command::Doc(DocEdit::Undo);
    let redo = || Command::Doc(DocEdit::Redo);
    let live = |tab: &Tab| {
        let (_, _, worker) = tab.worker.as_ref().unwrap();
        let blocks = format!("{:?}", tab.document().blocks);
        (worker.document().nosos.fingerprint(), worker.rev(), blocks)
    };
    // Also once a paragraph was set, when more belongs to the state.
    for sets in [false, true] {
        let mut tab = Tab::open(Made::Now, LocalFormat::Docx, &file);
        // By itself the first letter is taken: it is the second one that is refused.
        tab.edit(typed_with(1, 0, 5, "\u{200D}", false, FormatPatch::default()).command);
        tab.edit(undo());
        if sets {
            tab.edit(Command::Span(SpanEdit {
                from: (1, 0),
                to: (1, 0),
                change: SpanChange::Paragraph(ParagraphFormat::Heading2),
            }));
        }
        tab.edit(typed_with(1, 1, 0, "N", false, FormatPatch::default()).command);
        tab.edit(undo());

        // There is something to do again, and a refusal leaves it there.
        let before = live(&tab);
        assert_eq!(before.0, Some(tab.sup.fingerprint()));
        tab.refused(burst(), WebErrorCode::Unsupported);
        assert_eq!(live(&tab), before);
        assert_eq!(
            tab.sizes(0),
            (start.to_owned(), vec![Some(18.0), Some(12.0)])
        );
        tab.edit(redo());

        // Typing goes on behind a refusal.
        let before = live(&tab);
        tab.refused(burst(), WebErrorCode::Unsupported);
        assert_eq!(live(&tab), before);
        tab.edit(typed(1, 1, 1, "ew").command);
        assert_eq!(tab.sizes(1).0, "NewBank");
        tab.edit(undo());
        assert_eq!(tab.sizes(1).0, "NBank");
        tab.edit(redo());

        let (rev, before) = (tab.sup.rev(), live(&tab));
        tab.change_worker(Made::Now);
        assert_eq!(tab.stopped, None);
        assert_eq!(tab.sup.stage(), Stage::Ready);
        assert_eq!(tab.sup.rev(), rev);
        assert_eq!(live(&tab).0, before.0);
        assert_eq!(tab.sup.fingerprint(), before.0.unwrap());
        assert_eq!(tab.sizes(0).0, start);
        assert_eq!(tab.sizes(1).0, "NewBank");
    }
}

/// Letters that came together can be several steps to undo: where changes are tracked, and
/// where a letter moves the place of the next one. Undo stops between them, and the state there
/// has in it how the paragraphs are set, just as after the same letters one by one. So it does
/// where the typing branches off from there, and the next worker comes to the same states.
#[test]
fn undo_within_a_burst_knows_how_the_paragraphs_are_set() {
    let settings: Related = (
        "settings.xml",
        "settings",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.settings+xml",
        format!("<w:settings xmlns:w=\"{W}\"><w:trackRevisions/></w:settings>").into_bytes(),
    );
    let tracked = docx_related(&paragraph("River", false), Some(&settings));
    let signs = docx(&paragraph("a\u{1F469}\u{1F467}", false));
    let letter =
        |at, text: &str, join| typed_with(1, 0, at, text, join, FormatPatch::default()).command;
    let cases = [
        (
            tracked,
            letter(0, "ab", false),
            [letter(0, "a", false), letter(1, "b", true)],
            "aRiver",
        ),
        // The first letter makes one character of both signs, and the second goes before it.
        (
            signs,
            letter(5, "\u{200D}x", false),
            [letter(5, "\u{200D}", false), letter(1, "x", true)],
            "a\u{1F469}\u{200D}\u{1F467}",
        ),
    ];
    let undo = || Command::Doc(DocEdit::Undo);
    let redo = || Command::Doc(DocEdit::Redo);
    let center = Command::Span(SpanEdit {
        from: (0, 0),
        to: (0, 0),
        change: SpanChange::Paragraph(ParagraphFormat::AlignCenter),
    });
    let before = |tab: &Tab| state_before_paragraphs(LocalFormat::Docx, tab.document());
    for (file, burst, letters, between) in cases {
        let mut together = Tab::open(Made::Now, LocalFormat::Docx, &file);
        let mut apart = Tab::open(Made::Now, LocalFormat::Docx, &file);
        let plain = together.sup.fingerprint();
        assert_eq!(plain, before(&together));
        for tab in [&mut together, &mut apart] {
            tab.edit(center.clone());
        }
        let centered = together.sup.fingerprint();
        assert_ne!(centered, before(&together));
        together.edit(burst);
        for letter in letters {
            apart.edit(letter);
        }
        let whole = together.sup.fingerprint();
        assert_eq!(whole, apart.sup.fingerprint());

        // Between the letters, and where something else is typed from there.
        for tab in [&mut together, &mut apart] {
            tab.edit(undo());
            assert_eq!(tab.sizes(0).0, between);
        }
        let middle = together.sup.fingerprint();
        assert_eq!(middle, apart.sup.fingerprint());
        assert_ne!(middle, before(&together));
        for tab in [&mut together, &mut apart] {
            tab.edit(redo());
            assert_eq!(tab.sup.fingerprint(), whole);
            tab.edit(undo());
            tab.change_worker(Made::Now);
            assert_eq!(tab.stopped, None, "{between}");
            assert_eq!(tab.sup.stage(), Stage::Ready, "{between}");
            assert_eq!(tab.sup.fingerprint(), middle);
            // The worker itself is there as well, and not only what the shell was told.
            let (_, _, worker) = tab.worker.as_ref().unwrap();
            assert_eq!(worker.document().nosos.fingerprint(), Some(middle));
            tab.edit(letter(0, "c", false));
            assert_ne!(tab.sup.fingerprint(), before(tab));
        }
        let branch = together.sup.fingerprint();
        assert_eq!(branch, apart.sup.fingerprint());

        for tab in [&mut together, &mut apart] {
            tab.change_worker(Made::Now);
            assert_eq!(tab.stopped, None, "{between}");
            assert_eq!(tab.sup.fingerprint(), branch);
            // All the way back it is the state from before, and the setting can be done again.
            for state in [middle, centered, plain] {
                tab.edit(undo());
                assert_eq!(tab.sup.fingerprint(), state, "{between}");
            }
            assert_eq!(plain, before(tab));
            for state in [centered, middle, branch] {
                tab.edit(redo());
                assert_eq!(tab.sup.fingerprint(), state, "{between}");
            }
            // What is typed before the setting, after it was taken back, is as it always was.
            for _ in 0..3 {
                tab.edit(undo());
            }
            tab.edit(letter(0, "de", false));
            assert_eq!(tab.sup.fingerprint(), before(tab), "{between}");
            tab.edit(undo());
            assert_eq!(tab.sup.fingerprint(), before(tab), "{between}");
        }
    }
}

/// The look from before Enter waits for text in the new paragraph, also past a refused edit.
/// It is not taken to another paragraph, and is gone once anything else was done.
#[test]
fn the_look_from_before_enter_is_kept_only_for_its_own_paragraph() {
    let split = Command::Doc(DocEdit::Split {
        block: 0,
        offset: 5,
    });
    let after_refusal = || {
        let mut page = Page::new(&large_text_and_table());
        page.apply(split.clone()).unwrap();
        let refused = page.apply(heading_over_table());
        assert_eq!(refused, Err(WebErrorCode::Unsupported));
        page
    };
    let mut page = after_refusal();
    type_word(&mut page, 1, 0);
    assert_eq!(looks(&mut page, 1).1, Some(18.0));

    // The caret went elsewhere.
    let mut page = after_refusal();
    page.show(None, (3, 0), (3, 0));
    type_word(&mut page, 3, 0);
    assert_ne!(looks(&mut page, 3).1, Some(18.0));
    type_word(&mut page, 1, 0);
    assert_ne!(looks(&mut page, 1).1, Some(18.0));

    // Another edit was made.
    let mut page = after_refusal();
    page.show(None, (0, 0), (0, 0));
    page.set(ParagraphFormat::AlignCenter).unwrap();
    type_word(&mut page, 1, 0);
    assert_ne!(looks(&mut page, 1).1, Some(18.0));
}

/// Two documents that differ only in the style a paragraph names. The workers from before did
/// not tell them apart, and where no paragraph was set that stays so. Once one was set they are
/// two states, as the toolbar sets styles.
#[test]
fn the_style_of_a_paragraph_is_a_part_of_the_state_once_paragraphs_are_set() {
    let style = |id: &str| {
        format!(
            "<w:style w:type=\"paragraph\" w:styleId=\"{id}\"><w:name w:val=\"{id}\"/>\
             <w:basedOn w:val=\"Normal\"/></w:style>"
        )
    };
    let styles = format!(
        "<w:styles xmlns:w=\"{W}\"><w:style w:type=\"paragraph\" w:default=\"1\" w:styleId=\"Normal\">\
         <w:name w:val=\"Normal\"/></w:style>{}{}</w:styles>",
        style("Calm"),
        style("Verse")
    );
    let related: Related = (
        "styles.xml",
        "styles",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml",
        styles.into_bytes(),
    );
    let states = ["Calm", "Verse"].map(|id| {
        let body = format!(
            "<w:p><w:pPr><w:pStyle w:val=\"{id}\"/></w:pPr><w:r><w:t>River</w:t></w:r></w:p>{}",
            paragraph("Bank", false)
        );
        let (adapter, fonts) = opened(&docx_related(&body, Some(&related)));
        let mut page = Page::of(adapter, fonts);
        page.apply(typed(1, 0, 0, "A").command).unwrap();
        let plain = page.adapter.fingerprint();
        page.show(None, (1, 0), (1, 0));
        page.set(ParagraphFormat::AlignCenter).unwrap();
        let doc = page.adapter.document().unwrap();
        let before = state_before_paragraphs(LocalFormat::Docx, doc);
        (plain, before, page.adapter.fingerprint())
    });
    let [calm, verse] = states;
    assert_eq!(calm.0, verse.0);
    assert_eq!(calm.1, verse.1);
    assert_ne!(calm.2, verse.2);
}

/// A shell from before paragraphs could be set says only its release. It gets every view byte
/// for byte as it always was, which is all it can read. One that asks gets the rest as well.
#[test]
fn only_a_shell_that_asks_is_told_what_paragraphs_are_set_to() {
    let plain = release_tag(WEB_RELEASE);
    let built = base();
    let file = docx(&paragraph("River", false));
    let view_for = |release: [u8; 32]| {
        let mut worker = Dispatcher::new(WebEngine::Nosos, plain, NososAdapter::new(clock));
        let mut request = 0;
        let mut send = |body: Request, bytes: Option<&[u8]>| {
            request += 1;
            let header = Envelope {
                v: PROTOCOL_VERSION,
                session: [7; 16],
                generation: 1,
                request,
                rev: 0,
                view: 0,
                body,
            }
            .encode()
            .unwrap();
            let bytes = bytes.map_or(Inbound::None, Inbound::Bytes);
            worker.handle(&header, bytes).unwrap().header
        };
        let hello = Request::Hello {
            engine: WebEngine::Nosos,
            release,
            bitmap: false,
        };
        let ready = Envelope::<Reply>::decode(&send(hello, None)).unwrap();
        let Reply::Ready(caps) = ready.body else {
            panic!("{ready:?}");
        };
        assert_eq!(caps.release, release, "both sides say the same");
        send(Request::Install(built.key), Some(&built.compressed));
        let open = Request::Open {
            format: LocalFormat::Docx,
            len: file.len() as u32,
        };
        send(open, Some(&file));
        send(
            Request::Caret(CaretRequest {
                cell: None,
                band: [0, 1000],
                ask: CaretAsk::Show(Selection {
                    anchor: at(0, 0),
                    focus: at(0, 0),
                }),
            }),
            None,
        )
    };
    let (old, new) = (view_for(plain), view_for(paragraphs_tag(plain)));
    let mut told = Envelope::<Reply>::decode(&new).unwrap();
    let Reply::View(view) = &mut told.body else {
        panic!("{told:?}");
    };
    assert!(view.look.take().is_some());
    assert_eq!(told.encode().unwrap(), old, "the same without it");
    assert_eq!(new.len(), old.len() + 4);
}
