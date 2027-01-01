//! Mail merge in the Nosos worker (`--features nosos`).
//!
//! The engine links no font, so these tests install the real Base pack faces, like
//! `nosos.rs`. The letters and the people in them are made up here.
#![cfg(all(feature = "nosos", not(target_arch = "wasm32")))]

#[path = "support/package.rs"]
mod package;
#[path = "support/panel.rs"]
mod panel;
#[path = "support/real_fonts.rs"]
mod real_fonts;
mod support;

use maktab_protocol::web::frame::{Command, DocEdit, Reply, Request, TextEdit};
use maktab_protocol::web::studio::{StudioAsk, StudioView};
use maktab_protocol::web::{LocalFormat, WebEngine, WebErrorCode};
use maktab_wasm::dispatch::Payload;
use maktab_wasm::nosos::NososAdapter;
use package::{docx_parts, W};
use panel::Worker;
use std::collections::BTreeMap;
use support::unzip;

type Letter = Worker<NososAdapter>;

const LIST: &str = "Name,City\nسارة,الرياض\n,\n\"Ahmed, Ali\",Cairo & Giza\n";

fn clock() -> u64 {
    0
}

fn worker() -> Letter {
    let adapter = NososAdapter::new(clock);
    Worker::new(WebEngine::Nosos, adapter, &real_fonts::pack())
}

fn type_in(worker: &mut Letter, text: &str) {
    let edit = TextEdit {
        block: 0,
        start: 0,
        end: 0,
        text: text.into(),
    };
    worker.apply(Command::Text(edit)).expect("some text");
}

/// A new letter with a field for the name and one for the city.
fn letter() -> Letter {
    let mut worker = worker();
    let create = Request::Create {
        format: LocalFormat::Docx,
        rtl: false,
    };
    assert!(matches!(worker.send(create, None).0, Reply::Opened(_)));
    type_in(
        &mut worker,
        "Dear ⟦MERGEFIELD Name⟧ of ⟦MERGEFIELD City⟧, hello ⟦MERGEFIELD Name⟧.",
    );
    worker
}

fn give(worker: &mut Letter, list: &str, tabs: bool) -> Result<StudioView, WebErrorCode> {
    let ask = StudioAsk::Recipients {
        tabs,
        len: list.len() as u32,
    };
    worker.ask_with(ask, Some(list.as_bytes()))
}

fn person(worker: &mut Letter, index: u32) -> Result<Vec<String>, WebErrorCode> {
    let ask = StudioAsk::Recipient {
        index,
        arabic: false,
    };
    worker.ask(ask).map(|view| match view {
        StudioView::Recipient { index: at, values } if at == index => values,
        other => panic!("another answer: {other:?}"),
    })
}

/// The parts of the file with the letters.
fn letter_parts(
    worker: &mut Letter,
    first: u32,
    count: u32,
) -> Result<BTreeMap<String, String>, WebErrorCode> {
    let ask = StudioAsk::Letters {
        first,
        count,
        arabic: false,
    };
    match worker.send(Request::Studio(ask), None) {
        (Reply::Bytes { len }, Payload::Bytes(bytes)) => {
            assert_eq!(len as usize, bytes.len());
            let parts = unzip(&bytes).into_iter();
            Ok(parts
                .map(|(name, data)| (name, String::from_utf8(data).expect("its text")))
                .collect())
        }
        (Reply::Failed { code, .. }, _) => Err(code),
        (other, _) => panic!("another answer: {other:?}"),
    }
}

fn letters(worker: &mut Letter, first: u32, count: u32) -> Result<String, WebErrorCode> {
    let mut parts = letter_parts(worker, first, count)?;
    Ok(parts.remove("word/document.xml").expect("the text"))
}

/// A letter that Word made: its text has fields for the city and, in a table, for the area,
/// and its headers and its footer have Word's own fields.
fn letter_with_headers() -> Letter {
    let simple = |name: &str| {
        format!(
            "<w:p><w:fldSimple w:instr=\" MERGEFIELD {name} \"><w:r><w:t>\u{ab}{name}\u{bb}</w:t>\
             </w:r></w:fldSimple></w:p>"
        )
    };
    let mark = |kind: &str| format!("<w:r><w:fldChar w:fldCharType=\"{kind}\"/></w:r>");
    let code =
        |text: &str| format!("<w:r><w:instrText xml:space=\"preserve\">{text}</w:instrText></w:r>");
    let number = format!(
        "<w:p>{}{}{}{}<w:r><w:t>\u{ab}Number\u{bb}</w:t></w:r>{}</w:p>",
        mark("begin"),
        code(" MERGE"),
        code("FIELD Number "),
        mark("separate"),
        mark("end")
    );
    let part = |path: &'static str, kind: &'static str, tag: &str, inner: String| {
        let content = match kind {
            "header" => "application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml",
            _ => "application/vnd.openxmlformats-officedocument.wordprocessingml.footer+xml",
        };
        let xml = format!("<w:{tag} xmlns:w=\"{W}\">{inner}</w:{tag}>");
        (path, kind, content, xml.into_bytes())
    };
    let parts = [
        // The field for the city has the name of the same column, written in another way.
        part(
            "header1.xml",
            "header",
            "hdr",
            simple("Name") + &simple("CITY"),
        ),
        part("header2.xml", "header", "hdr", simple("Branch")),
        part("footer1.xml", "footer", "ftr", number),
    ];
    let text = |words: &str| format!("<w:p><w:r><w:t>{words}</w:t></w:r></w:p>");
    let body = format!(
        "{}<w:tbl><w:tblPr/><w:tblGrid><w:gridCol w:w=\"4000\"/></w:tblGrid><w:tr><w:tc><w:tcPr>\
         <w:tcW w:w=\"4000\" w:type=\"dxa\"/></w:tcPr>{}</w:tc></w:tr></w:tbl>{}<w:sectPr>\
         <w:headerReference w:type=\"default\" r:id=\"rId7\"/>\
         <w:headerReference w:type=\"first\" r:id=\"rId8\"/>\
         <w:footerReference w:type=\"default\" r:id=\"rId9\"/>\
         <w:pgSz w:w=\"12240\" w:h=\"15840\"/><w:titlePg/></w:sectPr>",
        text("To ⟦MERGEFIELD City⟧"),
        text("In ⟦MERGEFIELD Area⟧"),
        text("Yours"),
    );
    worker().open(LocalFormat::Docx, &docx_parts(&body, &parts))
}

fn used(worker: &mut Letter) -> Vec<String> {
    match worker.ask(StudioAsk::Merge) {
        Ok(StudioView::Merge { used, .. }) => used,
        other => panic!("another answer: {other:?}"),
    }
}

#[test]
fn the_fields_of_headers_and_footers_come_after_those_of_the_text() {
    let mut worker = letter_with_headers();
    let found = ["City", "Area", "Branch", "Name", "Number"];
    assert_eq!(used(&mut worker), found);

    // They stay with the letter while its text changes, and are still there once each.
    type_in(&mut worker, "⟦MERGEFIELD Number⟧ ⟦MERGEFIELD Title⟧ ");
    assert_eq!(
        used(&mut worker),
        ["Number", "Title", "City", "Area", "Branch", "Name"]
    );
    worker
        .apply(Command::Doc(DocEdit::Undo))
        .expect("a step back");
    assert_eq!(used(&mut worker), found);

    let saved = worker.export(LocalFormat::Docx);
    let mut again = self::worker().open(LocalFormat::Docx, &saved);
    assert_eq!(used(&mut again), found);
}

#[test]
fn a_list_needs_the_columns_of_headers_and_footers() {
    let mut worker = letter_with_headers();
    let list = "City,Area,Branch,Number\nCairo,Giza,West,17\n";
    let view = give(&mut worker, list, false).expect("a list");
    let StudioView::Merge { columns, used, .. } = view else {
        panic!("another answer: {view:?}");
    };
    // The page does not offer to write letters while the list lacks one of these.
    let missing: Vec<_> = used
        .iter()
        .filter(|key| !columns.iter().any(|name| name.eq_ignore_ascii_case(key)))
        .collect();
    assert_eq!(missing, ["Name"]);
    assert_eq!(letters(&mut worker, 0, 1), Err(WebErrorCode::Conflict));

    let list = "Name,City,Area,Branch,Number\nسارة,الرياض,العليا,North,17\n\
                Ali,Cairo,Giza,West,23\n";
    give(&mut worker, list, false).expect("a list");
    let parts = letter_parts(&mut worker, 0, 2).expect("two letters");
    assert!(parts.values().all(|xml| !xml.contains("MERGEFIELD")));
    let aside = |words: &str| {
        let parts = parts.iter();
        parts
            .filter(|(name, _)| name.starts_with("word/header") || name.starts_with("word/footer"))
            .filter(|(_, xml)| xml.contains(words))
            .count()
    };
    for words in ["سارة", "North", "17", "Ali", "West", "23"] {
        assert_eq!(aside(words), 1, "{words}");
    }
    let text = &parts["word/document.xml"];
    for words in ["الرياض", "العليا", "Cairo", "Giza"] {
        assert!(text.contains(words), "{words}");
    }
}

#[test]
fn the_fields_of_a_letter_are_found_once_each() {
    let mut worker = letter();
    let expected = StudioView::Merge {
        columns: Vec::new(),
        rows: 0,
        used: vec!["Name".into(), "City".into()],
    };
    assert_eq!(worker.ask(StudioAsk::Merge), Ok(expected));
}

#[test]
fn a_list_is_read_and_its_people_are_shown() {
    let mut worker = letter();
    assert_eq!(person(&mut worker, 0), Err(WebErrorCode::Conflict));
    let view = give(&mut worker, LIST, false).expect("a list");
    let expected = StudioView::Merge {
        columns: vec!["Name".into(), "City".into()],
        // The empty line is nobody.
        rows: 2,
        used: vec!["Name".into(), "City".into()],
    };
    assert_eq!(view, expected);
    assert_eq!(
        person(&mut worker, 0),
        Ok(vec!["سارة".into(), "الرياض".into()])
    );
    assert_eq!(
        person(&mut worker, 1),
        Ok(vec!["Ahmed, Ali".into(), "Cairo & Giza".into()])
    );
    assert_eq!(person(&mut worker, 2), Err(WebErrorCode::Conflict));

    // Columns can also stand between tabs, and the new list takes the place of the old.
    give(&mut worker, "Name\tCity\nHuda\tDubai\n", true).expect("a list");
    assert_eq!(
        person(&mut worker, 0),
        Ok(vec!["Huda".into(), "Dubai".into()])
    );
    assert_eq!(person(&mut worker, 1), Err(WebErrorCode::Conflict));
}

#[test]
fn everybody_gets_a_letter_and_the_open_one_stays() {
    let mut worker = letter();
    give(&mut worker, LIST, false).expect("a list");
    let before = worker.export(LocalFormat::Docx);
    let rev = worker.dispatcher.rev();

    let all = letters(&mut worker, 0, 2).expect("two letters");
    assert_eq!(all.matches("سارة").count(), 2);
    assert_eq!(all.matches("Ahmed, Ali").count(), 2);
    assert!(all.contains("Cairo &amp; Giza"));
    assert!(!all.contains("MERGEFIELD"));

    let second = letters(&mut worker, 1, 1).expect("one letter");
    assert!(second.contains("Ahmed, Ali") && !second.contains("سارة"));
    // More than there are is all that there are.
    let rest = letters(&mut worker, 1, 1000).expect("the rest");
    assert_eq!(rest, second);
    assert_eq!(letters(&mut worker, 2, 1), Err(WebErrorCode::Conflict));

    assert_eq!(worker.dispatcher.rev(), rev);
    assert_eq!(worker.export(LocalFormat::Docx), before);
}

#[test]
fn a_letter_with_a_field_that_the_list_has_not_is_not_written() {
    let mut worker = letter();
    give(&mut worker, "Name\nHuda\n", false).expect("a list");
    assert_eq!(letters(&mut worker, 0, 1), Err(WebErrorCode::Conflict));

    // The field is a part of the text, so an undo takes it out again.
    worker
        .apply(Command::Doc(DocEdit::Undo))
        .expect("a step back");
    let Ok(StudioView::Merge { used, columns, .. }) = worker.ask(StudioAsk::Merge) else {
        panic!("no fields");
    };
    assert!(used.is_empty());
    assert_eq!(columns, ["Name"]);
    assert!(letters(&mut worker, 0, 1).is_err(), "there are no fields");
}

/// The fields are Word's own in the file, so the letter can be opened and sent later.
#[test]
fn a_saved_letter_is_merged_again() {
    let mut worker = letter();
    let saved = worker.export(LocalFormat::Docx);
    let parts = unzip(&saved);
    let text = String::from_utf8_lossy(&parts["word/document.xml"]).into_owned();
    assert!(text.contains("fldSimple"));

    let mut again = self::worker().open(LocalFormat::Docx, &saved);
    assert!(matches!(
        again.ask(StudioAsk::Merge),
        Ok(StudioView::Merge { rows: 0, .. })
    ));
    give(&mut again, LIST, false).expect("a list");
    let first = letters(&mut again, 0, 1).expect("a letter");
    assert!(first.contains("سارة") && first.contains("الرياض"));
}

#[test]
fn the_list_goes_with_the_letter() {
    let mut worker = letter();
    give(&mut worker, LIST, false).expect("a list");
    assert_eq!(worker.send(Request::Close, None).0, Reply::Closed);
    // A closed document ends the talk with the page, and the next one begins it again.
    worker.hello(WebEngine::Nosos);
    assert!(worker.ask(StudioAsk::Merge).is_err());
    let create = Request::Create {
        format: LocalFormat::Docx,
        rtl: true,
    };
    assert!(matches!(worker.send(create, None).0, Reply::Opened(_)));
    assert_eq!(person(&mut worker, 0), Err(WebErrorCode::Conflict));
}
