//! Caret stops between UTF-16 code units and UTF-8 bytes (`S01-03`).
//!
//! Covers the story's example offsets, round trips over every legal stop, bounded
//! windows, whole-cluster edits and seeded sweeps over corrupt offsets.

use maktab_protocol::web::patch::{Affinity, Selection, TextPoint};
use maktab_protocol::web::text::{Boundary, DomRange, Target, TextWindow, MAX_WINDOW_TEXT_BYTES};
use maktab_protocol::web::WebErrorCode;
use maktab_web::graphemes::{
    ceil_boundary, decode_utf16, diff_edit, floor_boundary, is_boundary, stops, window,
    GraphemeIndex, Snap,
};
use maktab_web::selection::InputBridge;

const BA: &str = "\u{628}";
const KASRA: &str = "\u{650}";
const FAMILY: &str = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}";
/// "Muhammadun" with every vowel mark.
const VOWELLED: &str = "\u{645}\u{64F}\u{62D}\u{64E}\u{645}\u{651}\u{64E}\u{62F}\u{64C}";

fn pairs(text: &str) -> Vec<(u32, u32)> {
    stops(text)
        .into_iter()
        .map(|stop| (stop.utf16, stop.utf8))
        .collect()
}

fn caret(block: u32, byte: u32) -> Selection {
    let point = TextPoint {
        block,
        byte,
        affinity: Affinity::Downstream,
    };
    Selection {
        anchor: point,
        focus: point,
    }
}

fn whole(text: &str, block: u32) -> TextWindow {
    window(text, Target::Body { block }, 1, 0, caret(block, 0))
}

/// xorshift64*: deterministic, so a failure reproduces from the seed alone.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn text(&mut self, max_parts: usize) -> String {
        const PARTS: [&str; 14] = [
            "a",
            "Z",
            " ",
            "\u{628}",
            "\u{644}",
            "\u{627}",
            "\u{650}",
            "\u{651}",
            "\u{661}",
            "\u{60C}",
            "\u{1F600}",
            "\u{200D}",
            "\r\n",
            "\u{1F1F8}",
        ];
        (0..self.below(max_parts + 1))
            .map(|_| PARTS[self.below(PARTS.len())])
            .collect()
    }
}

#[test]
fn the_story_example_and_each_named_cluster_kind_have_exact_stops() {
    assert_eq!(
        pairs(&format!("{BA}{KASRA}\u{1F600}A")),
        [(0, 0), (2, 4), (4, 8), (5, 9)]
    );
    assert_eq!(pairs(""), [(0, 0)]);
    // A letter keeps every mark that follows it, shadda and vowel together.
    assert_eq!(pairs(VOWELLED), [(0, 0), (2, 4), (4, 8), (7, 14), (9, 18)]);
    // Lam-alef is one ligature on screen but two letters to the caret.
    assert_eq!(pairs("\u{644}\u{627}"), [(0, 0), (1, 2), (2, 4)]);
    // A family joined by ZWJ is one unit of eight code units.
    assert_eq!(pairs(FAMILY), [(0, 0), (8, 18)]);
    // Arabic comma and question mark stand alone.
    assert_eq!(
        pairs("\u{623}\u{60C}\u{628}\u{61F}"),
        [(0, 0), (1, 2), (2, 4), (3, 6), (4, 8)]
    );
    // CRLF from an imported file is one stop, never two.
    assert_eq!(pairs("a\r\nb"), [(0, 0), (1, 1), (3, 3), (4, 4)]);
    // A surrogate pair is one stop of two code units.
    assert_eq!(pairs("\u{1F600}"), [(0, 0), (2, 4)]);
}

#[test]
fn ill_formed_utf16_is_refused_before_conversion() {
    assert_eq!(decode_utf16(&[0xD83D, 0xDE00]).unwrap(), "\u{1F600}");
    assert_eq!(decode_utf16(&[]).unwrap(), "");
    for bad in [
        &[0xD83D][..],
        &[0xDE00][..],
        &[0xDE00, 0xD83D][..],
        &[0x0041, 0xD83D, 0x0042][..],
    ] {
        assert_eq!(decode_utf16(bad), Err(WebErrorCode::BadFrame));
    }
}

#[test]
fn every_legal_stop_round_trips_and_offsets_inside_a_cluster_snap() {
    for text in [
        "",
        "plain",
        VOWELLED,
        FAMILY,
        "a\r\nb",
        "\u{644}\u{627}",
        "\u{645}\u{64F}\u{62D}\u{64E}\u{645}\u{651}\u{64E}\u{62F}\u{64C} ABC \u{661}\u{662}3 \u{1F600}",
    ] {
        let index = GraphemeIndex::new(text);
        let terminal = index.terminal();
        assert_eq!(terminal.utf8 as usize, text.len());
        assert_eq!(terminal.utf16 as usize, text.encode_utf16().count());
        for stop in index.stops() {
            assert_eq!(index.utf8_of(stop.utf16), Some(stop.utf8));
            assert_eq!(index.utf16_of(stop.utf8), Some(stop.utf16));
            assert!(is_boundary(text, stop.utf8 as usize));
        }
        for utf16 in 0..terminal.utf16 + 4 {
            let back = index.snap_utf16(utf16, Snap::Back);
            let forward = index.snap_utf16(utf16, Snap::Forward);
            assert!(index.stops().contains(&back) && index.stops().contains(&forward));
            if utf16 <= terminal.utf16 {
                assert!(back.utf16 <= utf16 && utf16 <= forward.utf16);
                // Exactly a stop, or strictly inside one cluster.
                assert_eq!(index.utf8_of(utf16).is_some(), back == forward);
            } else {
                assert_eq!((back, forward), (terminal, terminal));
            }
        }
        for utf8 in 0..terminal.utf8 + 4 {
            let back = index.snap_utf8(utf8, Snap::Back);
            let forward = index.snap_utf8(utf8, Snap::Forward);
            assert!(back.utf8 <= utf8.min(terminal.utf8));
            assert!(forward.utf8 >= utf8.min(terminal.utf8));
            assert_eq!(
                floor_boundary(text, utf8 as usize),
                back.utf8 as usize,
                "floor"
            );
            assert_eq!(
                ceil_boundary(text, utf8 as usize),
                forward.utf8 as usize,
                "ceil"
            );
        }
    }
}

#[test]
fn deleting_removes_one_whole_cluster() {
    let text = format!("{BA}{KASRA}\u{1F600}A");
    let index = GraphemeIndex::new(&text);
    assert_eq!(index.cluster_before(9), Some(8..9));
    assert_eq!(index.cluster_before(8), Some(4..8));
    // A caret reported inside the emoji deletes the letter with its mark.
    assert_eq!(index.cluster_before(6), Some(0..4));
    assert_eq!(index.cluster_before(4), Some(0..4));
    assert_eq!(index.cluster_before(0), None);
    assert_eq!(index.cluster_after(0), Some(0..4));
    assert_eq!(index.cluster_after(4), Some(4..8));
    assert_eq!(index.cluster_after(9), None);
    assert_eq!(GraphemeIndex::new("").cluster_before(0), None);
}

#[test]
fn a_kasra_after_a_letter_replaces_the_cluster_and_keeps_its_base() {
    // At the end of a word: the last letter is replaced by letter plus mark.
    let old = "\u{643}\u{62A}\u{628}";
    let new = format!("{old}{KASRA}");
    let edit = diff_edit(old, &new, 2).unwrap();
    assert_eq!((edit.block, edit.start, edit.end), (2, 4, 6));
    assert_eq!(edit.text, format!("{BA}{KASRA}"));

    // In the middle of a word.
    let edit = diff_edit("\u{628}\u{62A}", "\u{628}\u{650}\u{62A}", 0).unwrap();
    assert_eq!((edit.start, edit.end), (0, 2));
    assert_eq!(edit.text, "\u{628}\u{650}");

    // Removing the mark again also replaces the whole cluster.
    let edit = diff_edit("\u{628}\u{650}\u{62A}", "\u{628}\u{62A}", 0).unwrap();
    assert_eq!((edit.start, edit.end, edit.text.as_str()), (0, 4, BA));

    // Text that differs between clusters stays a minimal edit.
    let edit = diff_edit("hello world", "hello brave world", 0).unwrap();
    assert_eq!((edit.start, edit.end, edit.text.as_str()), (6, 6, "brave "));
    // A line ending is one cluster: changing CRLF to LF replaces both characters.
    let edit = diff_edit("a\r\nb", "a\nb", 0).unwrap();
    assert_eq!((edit.start, edit.end, edit.text.as_str()), (1, 3, "\n"));
    assert_eq!(diff_edit("same", "same", 0), None);
}

#[test]
fn a_window_is_cut_on_stops_of_the_whole_paragraph() {
    let short = whole(VOWELLED, 7);
    assert_eq!(short.start_byte, 0);
    assert_eq!(short.text, VOWELLED);
    assert_eq!(short.target, Target::Body { block: 7 });
    short.validate().unwrap();

    // 40 KiB of letter-plus-mark clusters, four bytes each.
    let paragraph = format!("{BA}{KASRA}").repeat(10 * 1024);
    for focus in [
        0,
        1,
        20_001,
        20_002,
        paragraph.len() - 1,
        paragraph.len(),
        usize::MAX,
    ] {
        let cut = window(&paragraph, Target::Body { block: 0 }, 3, focus, caret(0, 0));
        cut.validate().unwrap();
        assert!(cut.text.len() <= MAX_WINDOW_TEXT_BYTES);
        assert!(!cut.text.is_empty());
        assert_eq!(cut.start_byte % 4, 0);
        assert_eq!(cut.text.len() % 4, 0);
        for stop in &cut.stops {
            assert!(is_boundary(
                &paragraph,
                (cut.start_byte + stop.utf8) as usize
            ));
        }
        let focus = focus.min(paragraph.len());
        assert!(cut.start_byte as usize <= focus);
    }
}

#[test]
fn a_window_with_wrong_stops_is_rejected() {
    let good = whole("a\u{1F600}", 0);
    good.validate().unwrap();
    let with = |stops: Vec<Boundary>| TextWindow {
        stops,
        ..good.clone()
    };
    let stop = |utf16, utf8| Boundary { utf16, utf8 };
    for bad in [
        vec![],
        vec![stop(0, 0)],
        vec![stop(0, 0), stop(1, 1)],
        vec![stop(1, 1), stop(3, 5)],
        // Inside the emoji.
        vec![stop(0, 0), stop(1, 1), stop(2, 3), stop(3, 5)],
        // Wrong UTF-16 count.
        vec![stop(0, 0), stop(1, 1), stop(2, 5)],
        // Not ascending.
        vec![stop(0, 0), stop(1, 1), stop(1, 1), stop(3, 5)],
    ] {
        assert_eq!(with(bad).validate(), Err(WebErrorCode::BadFrame));
    }
    let oversized = TextWindow {
        text: "a".repeat(MAX_WINDOW_TEXT_BYTES + 1),
        ..good
    };
    assert_eq!(oversized.validate(), Err(WebErrorCode::Limit));
}

#[test]
fn selections_keep_anchor_and_focus_apart_and_in_order() {
    let text = format!("{BA}{KASRA}\u{1F600}A");
    let view = whole(&text, 4);
    // Forward and backward ranges over the same clusters differ only in direction.
    let forward = view.from_dom(0, 4, false).unwrap();
    let backward = view.from_dom(0, 4, true).unwrap();
    assert_eq!((forward.anchor.byte, forward.focus.byte), (0, 8));
    assert_eq!((backward.anchor.byte, backward.focus.byte), (8, 0));
    assert_eq!(forward.anchor.block, 4);
    assert_eq!(
        view.to_dom(backward).unwrap(),
        DomRange {
            start: 0,
            end: 4,
            backward: true
        }
    );
    // Offsets inside clusters grow outward to whole clusters.
    let inside = view.from_dom(1, 3, false).unwrap();
    assert_eq!((inside.anchor.byte, inside.focus.byte), (0, 8));
    // A collapsed caret inside a cluster rests before it.
    let collapsed = view.from_dom(3, 3, true).unwrap();
    assert_eq!(collapsed.anchor, collapsed.focus);
    assert_eq!(collapsed.focus.byte, 4);

    // A caret the engine reports inside a cluster follows its affinity.
    let point = |byte, affinity| TextPoint {
        block: 4,
        byte,
        affinity,
    };
    let at = |affinity| {
        let caret = point(6, affinity);
        view.to_dom(Selection {
            anchor: caret,
            focus: caret,
        })
        .unwrap()
    };
    assert_eq!(at(Affinity::Upstream).start, 2);
    assert_eq!(at(Affinity::Downstream).start, 4);
}

#[test]
fn stale_or_corrupt_selections_are_controlled_errors() {
    let paragraph = format!("{BA}{KASRA}").repeat(10 * 1024);
    let view = window(
        &paragraph,
        Target::Body { block: 2 },
        1,
        20_000,
        caret(2, 0),
    );
    assert!(view.start_byte > 0);
    let terminal = GraphemeIndex::of_window(&view).unwrap().terminal();
    assert_eq!(view.from_dom(3, 2, false), Err(WebErrorCode::Conflict));
    assert_eq!(
        view.from_dom(0, terminal.utf16 + 1, false),
        Err(WebErrorCode::Conflict)
    );
    assert_eq!(
        view.from_dom(u32::MAX, u32::MAX, true),
        Err(WebErrorCode::Conflict)
    );
    // Bytes are reported from the start of the paragraph, not of the window.
    let first = view.from_dom(0, 0, false).unwrap();
    assert_eq!(first.focus.byte, view.start_byte);

    let point = |block, byte| TextPoint {
        block,
        byte,
        affinity: Affinity::Downstream,
    };
    let both = |p: TextPoint| Selection {
        anchor: p,
        focus: p,
    };
    // Another paragraph, before the window and past its end.
    for stale in [
        point(3, view.start_byte),
        point(2, view.start_byte - 1),
        point(2, view.start_byte + terminal.utf8 + 1),
        point(2, u32::MAX),
    ] {
        assert_eq!(view.to_dom(both(stale)), Err(WebErrorCode::Conflict));
    }
    assert!(view.to_dom(both(point(2, view.start_byte))).is_ok());
}

#[test]
fn seeded_texts_round_trip_through_stops_windows_selections_and_edits() {
    let mut rng = Rng(0x5EED_0103_0000_0001);
    for _ in 0..3_000 {
        let text = rng.text(12);
        let all = stops(&text);
        // Stops are exactly the caret positions of the text.
        for at in 0..=text.len() {
            let stop = all.iter().any(|stop| stop.utf8 as usize == at);
            assert_eq!(is_boundary(&text, at), stop, "{text:?} at {at}");
        }
        let view = whole(&text, 1);
        view.validate().unwrap();
        assert_eq!(view.stops, all);

        // Every pair of stops survives the DOM and back, in both directions.
        let (i, j) = (rng.below(all.len()), rng.below(all.len()));
        let (low, high) = (all[i.min(j)], all[i.max(j)]);
        let backward = rng.below(2) == 1;
        let logical = view.from_dom(low.utf16, high.utf16, backward).unwrap();
        assert_eq!(
            (
                logical.anchor.byte.min(logical.focus.byte),
                logical.anchor.byte.max(logical.focus.byte)
            ),
            (low.utf8, high.utf8)
        );
        assert_eq!(
            view.to_dom(logical).unwrap(),
            DomRange {
                start: low.utf16,
                end: high.utf16,
                backward: backward && low != high,
            }
        );

        // Arbitrary offsets never panic and never leave the text.
        let (a, b) = (rng.next() as u32 % 64, rng.next() as u32 % 64);
        if let Ok(selection) = view.from_dom(a.min(b), a.max(b), backward) {
            for point in [selection.anchor, selection.focus] {
                assert!(is_boundary(&text, point.byte as usize));
            }
        }

        // The difference to another text is one edit between stops of both.
        let other = rng.text(12);
        match diff_edit(&text, &other, 0) {
            None => assert_eq!(text, other),
            Some(edit) => {
                let (start, end) = (edit.start as usize, edit.end as usize);
                assert!(start <= end && end <= text.len());
                assert!(is_boundary(&text, start) && is_boundary(&text, end));
                assert!(is_boundary(&other, start));
                assert!(is_boundary(&other, start + edit.text.len()));
                let mut applied = text.clone();
                applied.replace_range(start..end, &edit.text);
                assert_eq!(applied, other);
            }
        }
    }
}

#[test]
fn a_window_adopts_only_the_stops_of_its_own_text() {
    let mut view = window("ab", Target::Body { block: 0 }, 1, 0, caret(0, 0));
    assert!(GraphemeIndex::of_window(&view).is_ok());
    // Well formed on their own, but coarser than the text: "ab" is two clusters.
    view.stops.remove(1);
    view.validate().unwrap();
    assert_eq!(
        GraphemeIndex::of_window(&view).err(),
        Some(WebErrorCode::BadFrame)
    );
}

#[test]
fn a_cluster_longer_than_a_window_is_kept_whole_and_never_empty() {
    // One letter with ten thousand marks: a single cluster of 20 KiB.
    let cluster = format!("{BA}{}", KASRA.to_string().repeat(10_000));
    assert!(cluster.len() > MAX_WINDOW_TEXT_BYTES);
    let paragraph = format!("{}{cluster}{}", "x".repeat(100), "y".repeat(100));
    for focus in [101, 10_000, 100 + cluster.len() - 1] {
        let cut = window(&paragraph, Target::Body { block: 0 }, 1, focus, caret(0, 0));
        assert!(!cut.text.is_empty(), "focus {focus}");
        assert!(cut.text.contains(&cluster), "focus {focus}");
        assert!(is_boundary(&paragraph, cut.start_byte as usize));
        assert!(is_boundary(
            &paragraph,
            cut.start_byte as usize + cut.text.len()
        ));
    }
}
