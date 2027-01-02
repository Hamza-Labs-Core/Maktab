//! Arabic editing: exact positions, one transaction for one commit, and nothing lost.

mod support;

use jadawel_core::write::write_xlsx;
use jadawel_core::{parse_bytes, Cell, CellValue, SecurityLimits, Sheet, SourceFormat, Workbook};
use maktab_mobile::ink::{InkFitter, InkSample, InkStroke};
use maktab_mobile::runtime::{check_text_boundary, text_change};
use maktab_mobile::session::{EditRequest, MobileEvent};
use maktab_mobile::text_window::{BoundaryCheck, EditBlock, EditTarget};
use maktab_mobile::{DocumentSource, EngineKind, MobileError, MobileRuntime, MobileSession};
use support::{config, draw, settled, Host};

const SAMPLE: &str = "ب\u{64e}😀A";

fn replace(block: &EditBlock, revision: u64, start: u32, end: u32, text: &str) -> EditRequest {
    EditRequest {
        target: block.target,
        base_revision: revision,
        start_utf16: start,
        end_utf16: end,
        text: text.into(),
        ime: true,
    }
}

fn length(text: &str) -> u32 {
    text.encode_utf16().count() as u32
}

/// The first paragraph with a sentence in it.
fn paragraph(session: &MobileSession) -> EditBlock {
    let blocks = session.edit_blocks(0, 50).unwrap();
    blocks
        .into_iter()
        .find(|block| length(&block.text) > 20)
        .unwrap()
}

#[test]
fn the_vector_of_the_design_is_kept_across_the_bridge() {
    let at = |utf16| check_text_boundary(SAMPLE.into(), utf16);
    assert_eq!(at(1), BoundaryCheck::GraphemeSplit);
    assert_eq!(at(3), BoundaryCheck::SurrogateSplit);
    assert_eq!(at(5), BoundaryCheck::Valid { utf8: 9 });
    let change = text_change("سلام".into(), "سلامٌ".into()).unwrap();
    // The mark belongs to the last letter, so the letter is replaced with it.
    assert_eq!((change.start_utf16, change.end_utf16), (3, 4));
}

#[test]
fn an_arabic_paragraph_is_edited_only_between_letters() {
    let host = Host::new(true);
    let session = host.sample(EngineKind::Nosos, true);
    assert!(settled(&session).editable);
    let block = paragraph(&session);
    assert!(block.rtl);
    let all = length(&block.text);
    let receipt = session
        .apply_edit(replace(&block, 0, 0, all, SAMPLE))
        .unwrap();
    assert_eq!(receipt.block.text, SAMPLE);
    assert_eq!((receipt.revision, receipt.caret_utf16), (1, 5));
    assert_eq!(receipt.save.outbox, 1);
    assert_eq!(receipt.save.label_ar, "حُفظ على الجهاز");
    let block = receipt.block;
    for (start, end) in [(3, 3), (1, 1), (0, 3), (1, 2), (2, 1)] {
        assert_eq!(
            session
                .apply_edit(replace(&block, 1, start, end, "x"))
                .unwrap_err(),
            MobileError::Unsupported,
            "{start}..{end}"
        );
    }
    // Seen by the host before the first edit.
    assert_eq!(
        session
            .apply_edit(replace(&block, 0, 0, 0, "x"))
            .unwrap_err(),
        MobileError::Stale
    );
    assert_eq!(
        session
            .apply_edit(replace(&block, 1, 0, 60, "x"))
            .unwrap_err(),
        MobileError::Stale
    );
    // A line end would make two paragraphs.
    assert_eq!(
        session
            .apply_edit(replace(&block, 1, 0, 0, "a\nb"))
            .unwrap_err(),
        MobileError::Unsupported
    );
    let receipt = session.apply_edit(replace(&block, 1, 2, 4, "سلام")).unwrap();
    assert_eq!(receipt.block.text, "ب\u{64e}سلامA");
    assert_eq!(receipt.caret_utf16, 6);
    assert_eq!(receipt.save.outbox, 2);
}

#[test]
fn an_edit_changes_the_picture_and_survives_a_restart() {
    let host = Host::new(true);
    let engine = EngineKind::Nosos;
    let session = host.sample(engine, true);
    settled(&session);
    let before = draw(&session, 0, 1_000, (0, 0, 595, 800), 1);
    let block = paragraph(&session);
    session
        .apply_edit(replace(&block, 0, 0, length(&block.text), "نص جديد"))
        .unwrap();
    let changed = session.poll_events(16, 1_000).unwrap();
    assert!(changed.iter().any(|event| matches!(
        event,
        MobileEvent::DocumentChanged {
            revision: 1,
            redraw: true,
            ..
        }
    )));
    settled(&session);
    let after = draw(&session, 0, 1_000, (0, 0, 595, 800), 2);
    assert!(before.rgba != after.rgba);
    session.close();
    drop(session);
    let host = host.restart();
    let session = host.sample(engine, true);
    settled(&session);
    assert_eq!(session.edit_block(block.target).unwrap().text, "نص جديد");
    assert_eq!(session.save_report().unwrap().unwrap().outbox, 1);
    let again = draw(&session, 0, 1_000, (0, 0, 595, 800), 1);
    assert!(after.rgba == again.rgba);
    // The other language is another document.
    let other = host.sample(engine, false);
    assert!(other.save_report().unwrap().is_none());
    // The exported copy has the edit and opens again.
    let copy = session.export_document().unwrap();
    let reopened = host.open_staged(&copy.id).unwrap();
    assert!(reopened
        .edit_blocks(0, 200)
        .unwrap()
        .iter()
        .any(|block| block.text == "نص جديد"));
}

#[test]
fn a_cell_takes_numbers_formulas_and_arabic() {
    let host = Host::new(true);
    let session = host.sample(EngineKind::Jadawel, true);
    let cell = |row, col| EditTarget::Cell { sheet: 0, row, col };
    let mut revision = 0;
    for (target, text, rtl) in [
        (cell(200, 1), "17", false),
        (cell(201, 1), "25", false),
        (cell(202, 1), "=B201+B202", false),
        (cell(203, 1), "مجموع الربع ٣", true),
    ] {
        let block = session.edit_block(target).unwrap();
        assert_eq!(block.text, "");
        let receipt = session
            .apply_edit(replace(&block, revision, 0, 0, text))
            .unwrap();
        revision = receipt.revision;
        assert_eq!(receipt.block.text, text);
        assert_eq!(receipt.block.rtl, rtl, "{text}");
    }
    assert_eq!(session.save_report().unwrap().unwrap().outbox, 4);
    session.close();
    drop(session);
    let host = host.restart();
    let session = host.sample(EngineKind::Jadawel, true);
    let restored = session.edit_block(cell(202, 1)).unwrap();
    assert_eq!(restored.text, "=B201+B202");
}

const ARABIC_FORMULA: &str = "\"مجموع\"&\" الربع\"";

/// `A1` and `A2` hide their formulas once the sheet is protected, `A3` does not. `A4` is a value.
fn hidden_formulas(protected: bool, rtl: bool) -> Vec<u8> {
    let mut workbook = Workbook::new("W", SourceFormat::Xlsx);
    let mut style = workbook.styles[0].clone();
    style.hidden_formula = true;
    let hidden = workbook.add_style(style);
    let mut sheet = Sheet::new("S");
    sheet.protected = protected;
    sheet.right_to_left = rtl;
    let number = CellValue::Number(10.0);
    for (row, value, formula, style_id) in [
        (0, number.clone(), Some("5*2"), hidden),
        (
            1,
            CellValue::Text("مجموع الربع".into()),
            Some(ARABIC_FORMULA),
            hidden,
        ),
        (2, number, Some("5*2"), 0),
        (3, CellValue::Number(7.0), None, hidden),
    ] {
        sheet.set_cell(
            row,
            0,
            Cell {
                value,
                formula: formula.map(Into::into),
                style_id,
                ..Default::default()
            },
        );
    }
    workbook.sheets.push(sheet);
    write_xlsx(&workbook).unwrap()
}

#[test]
fn a_protected_sheet_gives_the_result_of_a_hidden_formula_and_never_its_text() {
    let host = Host::new(true);
    for rtl in [false, true] {
        let staged = host.stage(&hidden_formulas(true, rtl));
        let session = host.open_staged(&staged).unwrap();
        settled(&session);
        let shown = [
            ("10", false),
            ("مجموع الربع", true),
            ("=5*2", false),
            ("7", false),
        ];
        // The list and each cell alone say the same.
        let blocks = session.edit_blocks(0, 50).unwrap();
        assert_eq!(blocks.len(), shown.len());
        for (row, (block, (text, to_left))) in blocks.iter().zip(shown).enumerate() {
            let target = EditTarget::Cell {
                sheet: 0,
                row: row as u32,
                col: 0,
            };
            assert_eq!(block.target, target);
            assert_eq!((block.text.as_str(), block.rtl), (text, to_left));
            assert_eq!(&session.edit_block(target).unwrap(), block);
        }

        // Neither the result that is shown nor anything else takes the place of a formula.
        for block in &blocks {
            let all = length(&block.text);
            for (start, text) in [(0, ""), (0, "42"), (all, "0")] {
                assert_eq!(
                    session
                        .apply_edit(replace(block, 0, start, all, text))
                        .unwrap_err(),
                    MobileError::Unsupported
                );
            }
            // Typing what is there already changes nothing.
            let same = session
                .apply_edit(replace(block, 0, 0, all, &block.text))
                .unwrap();
            assert_eq!((same.revision, &same.block), (0, block));
        }
        assert_eq!(session.edit_blocks(0, 50).unwrap(), blocks);
        assert!(session
            .save_report()
            .unwrap()
            .is_none_or(|report| report.outbox == 0));

        // The exported copy still has the formulas, and still hides them.
        let copy = session.export_document().unwrap();
        let book = parse_bytes(
            &host.staged(&copy.id),
            Some("copy.xlsx"),
            &SecurityLimits::default(),
        )
        .unwrap();
        let sheet = &book.sheets[0];
        assert!(sheet.protected);
        assert_eq!(sheet.right_to_left, rtl);
        for (row, formula, hides) in [
            (0, "5*2", true),
            (1, ARABIC_FORMULA, true),
            (2, "5*2", false),
        ] {
            let cell = sheet.get_cell(row, 0).unwrap();
            assert_eq!(cell.formula.as_deref(), Some(formula));
            assert_eq!(sheet.hides_formula(&book, cell), hides);
        }
        session.close();
        drop(session);
        let reopened = host.open_staged(&copy.id).unwrap();
        assert_eq!(reopened.edit_blocks(0, 50).unwrap(), blocks);
    }
}

#[test]
fn a_formula_that_would_be_hidden_is_edited_while_nothing_protects_the_sheet() {
    let host = Host::new(true);
    let staged = host.stage(&hidden_formulas(false, true));
    let session = host.open_staged(&staged).unwrap();
    settled(&session);
    let blocks = session.edit_blocks(0, 50).unwrap();
    let texts: Vec<&str> = blocks.iter().map(|block| block.text.as_str()).collect();
    let arabic = format!("={ARABIC_FORMULA}");
    assert_eq!(texts, ["=5*2", &arabic, "=5*2", "7"]);
    let receipt = session
        .apply_edit(replace(&blocks[0], 0, 0, length("=5*2"), "=20/2"))
        .unwrap();
    assert_eq!(receipt.block.text, "=20/2");
    assert_eq!(session.edit_block(blocks[0].target).unwrap().text, "=20/2");
    assert_eq!(session.edit_blocks(1, 50).unwrap(), blocks[1..]);
}

/// A protected sheet whose `A1` is a percentage and whose `A2` is an empty text, both of hidden
/// formulas; the formula of `A3` is not hidden. Then a sheet that nothing protects, with a value
/// and a formula of it, which has the hidden style.
fn hidden_formulas_beside_an_open_sheet(rtl: bool) -> Vec<u8> {
    let mut workbook = Workbook::new("W", SourceFormat::Xlsx);
    let mut style = workbook.styles[0].clone();
    // `0%`
    style.num_fmt_id = 9;
    style.num_fmt_code = None;
    let percent = workbook.add_style(style.clone());
    style.hidden_formula = true;
    let hidden_percent = workbook.add_style(style.clone());
    style.num_fmt_id = 0;
    let hidden = workbook.add_style(style);
    let cell = |value, formula: Option<&str>, style_id| Cell {
        value,
        formula: formula.map(Into::into),
        style_id,
        ..Default::default()
    };
    let quarter = CellValue::Number(0.25);
    let mut locked = Sheet::new("Locked");
    locked.protected = true;
    locked.right_to_left = rtl;
    locked.set_cell(0, 0, cell(quarter.clone(), Some("1/4"), hidden_percent));
    locked.set_cell(1, 0, cell(CellValue::Text("".into()), Some("\"\""), hidden));
    locked.set_cell(2, 0, cell(quarter, Some("1/4"), percent));
    let mut open = Sheet::new("Open");
    open.set_cell(0, 0, cell(CellValue::Number(7.0), None, 0));
    open.set_cell(1, 0, cell(CellValue::Number(28.0), Some("A1*4"), hidden));
    workbook.sheets.extend([locked, open]);
    write_xlsx(&workbook).unwrap()
}

#[test]
fn an_edit_beside_a_protected_sheet_is_exported_with_its_hidden_formulas() {
    let host = Host::new(true);
    let at = |sheet, row| EditTarget::Cell { sheet, row, col: 0 };
    for rtl in [false, true] {
        let original = hidden_formulas_beside_an_open_sheet(rtl);
        let staged = host.stage(&original);
        let session = host.open_staged(&staged).unwrap();
        settled(&session);
        let check = |session: &MobileSession, typed: &str| {
            // The percentage is there as the sheet shows it. The empty result is not in the list.
            let blocks = session.edit_blocks(0, 50).unwrap();
            let listed: Vec<_> = blocks
                .iter()
                .map(|block| (block.target, block.text.as_str(), block.rtl))
                .collect();
            assert_eq!(
                listed,
                [
                    (at(0, 0), "25%", false),
                    (at(0, 2), "=1/4", false),
                    (at(1, 0), typed, false),
                    (at(1, 1), "=A1*4", false),
                ]
            );
            for block in &blocks {
                assert_eq!(&session.edit_block(block.target).unwrap(), block);
            }
            // Asked for alone it is blank, and has the direction of its sheet.
            let blank = session.edit_block(at(0, 1)).unwrap();
            assert_eq!(
                (blank.target, blank.text.as_str(), blank.rtl),
                (at(0, 1), "", rtl)
            );
            [blocks[0].clone(), blank]
        };
        for block in check(&session, "7") {
            assert_eq!(
                session
                    .apply_edit(replace(&block, 0, 0, length(&block.text), "42"))
                    .unwrap_err(),
                MobileError::Unsupported
            );
        }
        // Nothing has changed, so the file leaves as it came.
        let same = session.export_document().unwrap();
        assert!(host.staged(&same.id) == original);

        let seven = session.edit_block(at(1, 0)).unwrap();
        let receipt = session.apply_edit(replace(&seven, 0, 0, 1, "9")).unwrap();
        assert_eq!((receipt.revision, receipt.block.text.as_str()), (1, "9"));
        check(&session, "9");

        // Now the workbook is written anew.
        let copy = session.export_document().unwrap();
        let bytes = host.staged(&copy.id);
        assert!(bytes != original);
        let book = parse_bytes(&bytes, Some("copy.xlsx"), &SecurityLimits::default()).unwrap();
        let [locked, open] = &book.sheets[..] else {
            panic!("{} sheets", book.sheets.len());
        };
        assert_eq!((locked.protected, locked.right_to_left), (true, rtl));
        assert!(!open.protected);
        for (row, formula, shown, hides) in [
            (0, "1/4", "25%", true),
            (1, "\"\"", "", true),
            (2, "1/4", "25%", false),
        ] {
            let cell = locked.get_cell(row, 0).unwrap();
            assert_eq!(cell.formula.as_deref(), Some(formula));
            assert_eq!(book.format_cell_value(&cell.value, cell.style_id), shown);
            assert_eq!(locked.hides_formula(&book, cell), hides);
        }
        let typed = open.get_cell(0, 0).unwrap();
        assert_eq!(
            (&typed.value, &typed.formula),
            (&CellValue::Number(9.0), &None)
        );
        let product = open.get_cell(1, 0).unwrap();
        assert_eq!(product.formula.as_deref(), Some("A1*4"));
        assert_eq!(product.value, CellValue::Number(36.0));
        assert!(!open.hides_formula(&book, product));

        session.close();
        drop(session);
        let reopened = host.open_staged(&copy.id).unwrap();
        settled(&reopened);
        check(&reopened, "9");
    }
}

#[test]
fn nothing_can_be_changed_without_the_device_key() {
    let folder = tempfile::tempdir().unwrap();
    let mut config = config(folder.path(), true);
    config.device_key = None;
    let runtime = MobileRuntime::new(config).unwrap();
    let source = DocumentSource::Sample {
        engine: EngineKind::Nosos,
        arabic: false,
    };
    let session = runtime.open_document(source, None).unwrap();
    assert!(!session.info().editable);
    let block = paragraph(&session);
    assert_eq!(
        session
            .apply_edit(replace(&block, 0, 0, 0, "x"))
            .unwrap_err(),
        MobileError::KeyLocked
    );
    // And the refused edit is not on the screen either.
    assert_eq!(session.edit_block(block.target).unwrap(), block);
}

#[test]
fn the_journal_on_disk_shows_no_text() {
    let host = Host::new(true);
    let session = host.sample(EngineKind::Nosos, true);
    let block = paragraph(&session);
    let secret = "سر المهنة CANARY";
    session
        .apply_edit(replace(&block, 0, 0, 0, secret))
        .unwrap();
    session.close();
    drop(session);
    let folder = host.folder.path().join("state").join("journals");
    let mut files = 0;
    for entry in std::fs::read_dir(folder).unwrap() {
        let raw = std::fs::read(entry.unwrap().path()).unwrap();
        for part in [secret.as_bytes(), b"CANARY"] {
            assert!(!raw.windows(part.len()).any(|window| window == part));
        }
        files += 1;
    }
    assert!(files > 0);
}

fn stroke(from: (f32, f32), to: (f32, f32)) -> InkStroke {
    let fitter = InkFitter::new(0.25, 2.0, 0x7c3aed).unwrap();
    let samples = (0..=20u16)
        .map(|step| {
            let t = f32::from(step) / 20.0;
            InkSample {
                x: from.0 + (to.0 - from.0) * t,
                y: from.1 + (to.1 - from.1) * t + (t * 9.0).sin() * 6.0,
                pressure: 0.3 + 0.5 * t,
                tilt: 0.2,
                timestamp_ms: u64::from(step) * 4,
            }
        })
        .collect();
    fitter.append(samples).unwrap();
    fitter.finish().unwrap()
}

#[test]
fn ink_is_committed_once_undone_by_number_and_leaves_with_the_pdf() {
    let host = Host::new(true);
    let session = host.sample(EngineKind::Wathaeq, false);
    settled(&session);
    let before = draw(&session, 0, 1_000, (0, 0, 595, 842), 1);
    let (first, second) = (
        "6f1c0f5e-9f0e-4b53-8f0a-111111111111",
        "6f1c0f5e-9f0e-4b53-8f0a-222222222222",
    );
    let line = stroke((100.0, 400.0), (320.0, 430.0));
    for _ in 0..2 {
        let report = session
            .commit_ink_stroke(0, first.into(), line.clone())
            .unwrap();
        assert_eq!(report.outbox, 1);
    }
    session
        .commit_ink_stroke(0, second.into(), stroke((50.0, 60.0), (90.0, 70.0)))
        .unwrap();
    session.undo_ink_stroke(second.into()).unwrap();
    assert_eq!(
        session.undo_ink_stroke(second.into()).unwrap_err(),
        MobileError::Stale
    );
    session.close();
    drop(session);
    let host = host.restart();
    let session = host.sample(EngineKind::Wathaeq, false);
    let kept = session.ink_strokes(0).unwrap();
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].id, first);
    assert_eq!(kept[0].stroke.curves.len(), line.curves.len());
    let copy = session.export_document().unwrap();
    assert_eq!(copy.ink_left_out, 0);
    let original = maktab_mobile::demo::bytes(EngineKind::Wathaeq, false);
    // Added behind the file, so a signature over it can still be checked.
    assert!(host.staged(&copy.id).starts_with(original));
    let signed = host.open_staged(&copy.id).unwrap();
    let after = draw(&signed, 0, 1_000, (0, 0, 595, 842), 1);
    let violet = |rgba: &[u8]| {
        rgba.as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[2] > 180 && p[1] < 120 && p[0] > 80 && p[0] < 180)
            .count()
    };
    assert!(violet(&after.rgba) > violet(&before.rgba) + 100);
}

#[test]
fn a_socket_opens_only_to_the_home_region() {
    let host = Host::new(true);
    let session = host.sample(EngineKind::Nosos, true);
    assert_eq!(host.runtime.document_host(), "me.maktab.hamzalabs.dev");
    for other in [
        "eu.maktab.hamzalabs.dev",
        "maktab.hamzalabs.dev",
        "me.maktab.hamzalabs.dev.example",
        "ME.maktab.hamzalabs.dev",
        "",
    ] {
        assert!(!host.runtime.is_document_host(other.into()));
        assert!(session.sync_connect(other.into(), 1).is_err());
    }
    let hello = session
        .sync_connect("me.maktab.hamzalabs.dev".into(), 1)
        .unwrap();
    assert!(hello.len() > 36);
    session.sync_disconnect().unwrap();
}

#[test]
fn two_accounts_can_edit_the_same_shared_source_offline() {
    let host = Host::new(true);
    let open = |actor: &str| {
        host.runtime.select_account(Some(actor.into())).unwrap();
        host.runtime
            .open_document(
                DocumentSource::Sample {
                    engine: EngineKind::Nosos,
                    arabic: false,
                },
                Some("03112334-0000-4000-8000-d28d968f8044".into()),
            )
            .unwrap()
    };
    let first = "cc046623-02cd-4df7-af42-264a5a74aa50";
    let second = "97738c8c-a247-4130-882b-44d7e12b1878";
    for (actor, text) in [(first, "one"), (second, "two")] {
        let session = open(actor);
        let block = paragraph(&session);
        assert!(!block.text.starts_with("one "));
        session
            .apply_edit(replace(&block, 0, 0, 0, &format!("{text} ")))
            .unwrap();
        session.close();
    }
    let session = open(first);
    assert!(paragraph(&session).text.starts_with("one "));
    host.runtime.select_account(None).unwrap();
    assert_eq!(
        session
            .sync_connect(host.runtime.document_host(), 1)
            .unwrap_err(),
        MobileError::PermissionLost
    );
}
