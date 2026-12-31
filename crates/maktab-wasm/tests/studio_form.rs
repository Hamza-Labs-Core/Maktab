//! Forms, cropping, adding pages and redaction in the Wathaeq worker
//! (`--features wathaeq`).
#![cfg(all(feature = "wathaeq", not(target_arch = "wasm32")))]

#[path = "support/panel.rs"]
mod panel;
#[path = "support/pdf_fixtures.rs"]
mod pdf_fixtures;
mod support;

use maktab_protocol::web::frame::{Command, PdfEdit};
use maktab_protocol::web::pdf::{PageSlotId, PageSummary, SlotRect};
use maktab_protocol::web::studio::{
    FieldFault, FieldKind, FieldView, FormView, StudioAsk, StudioEdit, StudioView,
};
use maktab_protocol::web::{LocalFormat, WebEngine, WebErrorCode};
use maktab_wasm::dispatch::EngineSession;
use maktab_wasm::wathaeq::WathaeqSession;
use panel::Worker;
use pdf_fixtures::{ascii_text_ops, build_flate_pdf, PageSpec};
use support::base_pack;

type Pdf = Worker<WathaeqSession>;

fn worker(bytes: &[u8]) -> Pdf {
    Worker::new(WebEngine::Wathaeq, WathaeqSession::new(), &base_pack())
        .open(LocalFormat::Pdf, bytes)
}

fn page(content: String, extra_dict: &str) -> PageSpec<'_> {
    PageSpec {
        extra_dict,
        extra_resources: "",
        content,
        inherit_media_box: false,
    }
}

fn plain(texts: &[&str]) -> Vec<u8> {
    let pages: Vec<PageSpec<'_>> = texts
        .iter()
        .map(|text| page(ascii_text_ops(50.0, 700.0, 14.0, text), ""))
        .collect();
    build_flate_pdf(&pages, "", &[], "", "")
}

/// One page with a field of every kind. Object 60 is the font.
fn form() -> Vec<u8> {
    let widget = |rest: &str| format!("<< /Type /Annot /Subtype /Widget {rest} >>").into_bytes();
    let ticks = "/AP << /N << /Ja 60 0 R /Off 60 0 R >> >>";
    let objects = [
        (
            60,
            b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"
                .to_vec(),
        ),
        (
            61,
            widget("/FT /Tx /T (name) /TU (Full name) /Ff 2 /Rect [20 700 220 720]"),
        ),
        (
            62,
            widget(
                "/FT /Tx /T (when) /Rect [20 670 220 690] \
                 /AA << /F << /S /JavaScript /JS (AFDate_FormatEx\\(\"dd/mm/yyyy\"\\);) >> >>",
            ),
        ),
        (
            63,
            widget(&format!(
                "/FT /Btn /T (agree) /Rect [20 640 34 654] /AS /Off {ticks}"
            )),
        ),
        (
            64,
            widget(
                "/FT /Ch /Ff 131072 /T (city) /V (dxb) /Rect [20 610 220 630] \
                 /Opt [[(dxb) (Dubai)] [(cai) (Cairo)]]",
            ),
        ),
        (
            65,
            widget(
                "/FT /Ch /Ff 2097152 /T (days) /Rect [20 540 120 600] \
                 /Opt [(Sunday) (Monday) (Tuesday)]",
            ),
        ),
        (
            66,
            widget("/FT /Tx /Ff 1 /T (locked) /V (fixed) /Rect [240 700 380 720]"),
        ),
        (
            67,
            widget("/FT /Tx /MaxLen 3 /T (code) /Rect [240 670 380 690]"),
        ),
    ];
    let refs = "[61 0 R 62 0 R 63 0 R 64 0 R 65 0 R 66 0 R 67 0 R]";
    let first = format!("/Annots {refs}");
    let pages = [page(ascii_text_ops(20.0, 750.0, 14.0, "Request"), &first)];
    let catalog = format!(
        "/AcroForm << /Fields {refs} /DA (/Helv 0 Tf 0 g) /DR << /Font << /Helv 60 0 R >> >> >>"
    );
    build_flate_pdf(&pages, "", &objects, &catalog, "")
}

fn fields(worker: &mut Pdf) -> FormView {
    match worker.ask(StudioAsk::Form) {
        Ok(StudioView::Form(form)) => form,
        other => panic!("no form: {other:?}"),
    }
}

/// What the form shows, without the pages it is on. Those of another file are others.
fn answers(worker: &mut Pdf) -> FormView {
    FormView {
        stamp: 0,
        ..fields(worker)
    }
}

/// The number and the state of the field with this name.
fn field(worker: &mut Pdf, label: &str) -> (u16, FieldView) {
    let form = fields(worker);
    let at = form.fields.iter().position(|field| field.label == label);
    let at = at.unwrap_or_else(|| panic!("no field {label}"));
    (at as u16, form.fields[at].clone())
}

fn type_in(worker: &mut Pdf, label: &str, text: &str) -> Result<(), WebErrorCode> {
    let edit = StudioEdit::FieldText {
        field: field(worker, label).0,
        text: text.into(),
    };
    worker.edit(edit).map(|_| ())
}

fn fault(worker: &mut Pdf, label: &str, text: &str) -> Option<FieldFault> {
    let number = field(worker, label).0;
    let named = 70_000 + u32::from(number);
    let ask = StudioAsk::Check {
        field: number,
        draft: named,
        text: text.into(),
    };
    match worker.ask(ask) {
        Ok(StudioView::Checked {
            field,
            draft,
            fault,
        }) => {
            assert_eq!((field, draft), (number, named), "the text it is about");
            fault
        }
        other => panic!("not checked: {other:?}"),
    }
}

fn pages(worker: &Pdf) -> Vec<PageSummary> {
    let file = worker.dispatcher.document().pdf_inspect();
    file.expect("a file").pages
}

fn slots(worker: &Pdf) -> Vec<PageSlotId> {
    pages(worker).iter().map(|page| page.slot).collect()
}

fn turn(worker: &mut Pdf, edit: PdfEdit) {
    worker.apply(Command::Pdf(edit)).expect("a step");
}

/// Remove these areas, which were marked on the pages as they are now.
fn redact(worker: &mut Pdf, areas: Vec<(PageSlotId, SlotRect)>) -> Result<(), WebErrorCode> {
    let stamp = fields(worker).stamp;
    let edit = StudioEdit::Redact { stamp, areas };
    worker.edit(edit).map(|_| ())
}

/// The line of text that [`plain`] writes, from one side of the page to the other.
fn line() -> SlotRect {
    SlotRect::from_unit_f64(0.0, 0.08, 1.0, 0.14)
}

/// The words of every page of a saved file.
fn words(bytes: &[u8]) -> Vec<String> {
    let limits = wathaeq_core::Limits::standalone();
    let file = wathaeq_core::Document::open(bytes.to_vec(), limits).expect("a PDF");
    (0..file.page_count())
        .map(|page| file.page_text(page).expect("its text").text.clone())
        .collect()
}

#[test]
fn every_field_is_listed_with_what_it_asks_for() {
    let mut worker = worker(&form());
    let form = fields(&mut worker);
    assert_eq!(form.fields.len(), 7);
    assert_eq!(
        (form.missing, form.more, form.adobe_only),
        (1, false, false)
    );

    let (_, name) = field(&mut worker, "Full name");
    assert_eq!((name.kind, name.page), (FieldKind::Text, Some(0)));
    assert!(name.required && !name.read_only && name.is_empty());
    let (_, agree) = field(&mut worker, "agree");
    assert_eq!((agree.kind, agree.on), (FieldKind::CheckBox, None));
    assert_eq!(agree.options.len(), 1);
    let (_, city) = field(&mut worker, "city");
    assert_eq!((city.kind, city.text.as_str()), (FieldKind::Combo, "Dubai"));
    assert_eq!(city.options, ["Dubai", "Cairo"]);
    let (_, days) = field(&mut worker, "days");
    assert_eq!((days.kind, days.multiple), (FieldKind::List, true));
    assert!(field(&mut worker, "locked").1.read_only);
}

#[test]
fn a_filled_form_is_saved_and_opened_again() {
    let bytes = form();
    let mut worker = worker(&bytes);
    type_in(&mut worker, "Full name", "Sara Ahmed").expect("a name");
    type_in(&mut worker, "city", "Cairo").expect("a city");
    let agree = StudioEdit::FieldMark {
        field: field(&mut worker, "agree").0,
        button: Some(0),
    };
    worker.edit(agree).expect("a tick");
    let days = StudioEdit::FieldItems {
        field: field(&mut worker, "days").0,
        items: vec![0, 2],
    };
    worker.edit(days).expect("two days");
    let filled = fields(&mut worker);
    assert_eq!(filled.missing, 0);

    let saved = worker.export(LocalFormat::Pdf);
    assert!(saved.starts_with(&bytes), "the original stays at the front");
    let mut again = self::worker(&saved);
    assert_eq!(answers(&mut again), answers(&mut worker));
    assert_eq!(field(&mut again, "Full name").1.text, "Sara Ahmed");
    assert_eq!(field(&mut again, "agree").1.on, Some(0));
    assert_eq!(field(&mut again, "days").1.items, [0, 2]);

    let mut replayed = worker.is_replayed_by(self::worker(&bytes));
    assert_eq!(fields(&mut replayed), filled);
}

#[test]
fn undo_and_redo_go_through_the_fields_one_by_one() {
    let mut worker = worker(&form());
    let empty = fields(&mut worker);
    type_in(&mut worker, "Full name", "Sara").expect("a name");
    let named = fields(&mut worker);
    type_in(&mut worker, "city", "Cairo").expect("a city");
    let moved = fields(&mut worker);

    turn(&mut worker, PdfEdit::Undo);
    assert_eq!(fields(&mut worker), named);
    turn(&mut worker, PdfEdit::Undo);
    assert_eq!(fields(&mut worker), empty);
    assert!(worker.apply(Command::Pdf(PdfEdit::Undo)).is_err());
    turn(&mut worker, PdfEdit::Redo);
    turn(&mut worker, PdfEdit::Redo);
    assert_eq!(fields(&mut worker), moved);

    // Something else in between, and there is nothing to do again.
    turn(&mut worker, PdfEdit::Undo);
    type_in(&mut worker, "Full name", "Huda").expect("another name");
    assert!(worker.apply(Command::Pdf(PdfEdit::Redo)).is_err());
}

#[test]
fn what_a_field_does_not_take_is_said_before_and_refused_after() {
    let mut worker = worker(&form());
    let before = fields(&mut worker);
    assert_eq!(fault(&mut worker, "when", "5-3-2027"), None);
    assert_eq!(fault(&mut worker, "when", "soon"), Some(FieldFault::Date));
    assert_eq!(
        fault(&mut worker, "code", "1234"),
        Some(FieldFault::TooLong)
    );
    // The file has no Arabic letters, and this worker has none to put into it.
    assert_eq!(
        fault(&mut worker, "Full name", "سارة"),
        Some(FieldFault::Letter)
    );

    assert!(type_in(&mut worker, "when", "soon").is_err());
    assert!(type_in(&mut worker, "Full name", "سارة").is_err());
    assert_eq!(
        type_in(&mut worker, "code", "1234"),
        Err(WebErrorCode::Limit)
    );
    assert_eq!(
        type_in(&mut worker, "locked", "x"),
        Err(WebErrorCode::Permission)
    );
    assert_eq!(
        type_in(&mut worker, "agree", "x"),
        Err(WebErrorCode::Conflict)
    );
    let (days, agree) = (field(&mut worker, "days").0, field(&mut worker, "agree").0);
    let refused = [
        StudioEdit::FieldItems {
            field: days,
            items: vec![3],
        },
        StudioEdit::FieldMark {
            field: agree,
            button: Some(1),
        },
        StudioEdit::FieldText {
            field: 99,
            text: "x".into(),
        },
    ];
    for edit in refused {
        assert_eq!(worker.edit(edit), Err(WebErrorCode::Conflict));
    }
    assert_eq!(fields(&mut worker), before);
    assert!(worker.apply(Command::Pdf(PdfEdit::Undo)).is_err());
}

#[test]
fn a_form_is_cleared_in_one_step() {
    let mut worker = worker(&form());
    let empty = fields(&mut worker);
    assert_eq!(
        type_in(&mut worker, "Full name", ""),
        Err(WebErrorCode::Unchanged)
    );
    type_in(&mut worker, "Full name", "Sara").expect("a name");
    type_in(&mut worker, "code", "12").expect("a code");
    let filled = fields(&mut worker);
    worker.edit(StudioEdit::FormClear).expect("cleared");
    let cleared = fields(&mut worker);
    assert_eq!(cleared.missing, empty.missing);
    assert!(field(&mut worker, "Full name").1.is_empty());
    assert!(field(&mut worker, "code").1.is_empty());
    turn(&mut worker, PdfEdit::Undo);
    assert_eq!(fields(&mut worker), filled);
}

#[test]
fn chosen_pages_are_cropped_and_keep_their_identity() {
    let mut worker = worker(&plain(&["One", "Two"]));
    let before = pages(&worker);
    let crop = StudioEdit::PagesCrop {
        pages: vec![before[1].slot],
        edges: [100, 0, 150, 250],
    };
    worker.edit(crop.clone()).expect("cropped");
    let after = pages(&worker);
    assert_eq!(slots(&worker), [before[0].slot, before[1].slot]);
    assert_eq!(after[0].crop.width_pt(), 612.0);
    let near = |a: f32, b: f32| (a - b).abs() < 0.5;
    assert!(near(after[1].crop.width_pt() as f32, 612.0 * 0.75));
    assert!(near(after[1].crop.height_pt() as f32, 792.0 * 0.75));

    turn(&mut worker, PdfEdit::Undo);
    assert_eq!(pages(&worker), before);
    turn(&mut worker, PdfEdit::Redo);
    assert_eq!(pages(&worker), after);

    let unknown = StudioEdit::PagesCrop {
        pages: vec![PageSlotId([0xEE; 16])],
        edges: [100, 0, 0, 0],
    };
    assert_eq!(worker.edit(unknown), Err(WebErrorCode::Conflict));
}

#[test]
fn another_pdf_comes_in_parts_and_goes_after_the_last_page() {
    let mut worker = worker(&plain(&["One"]));
    let old = slots(&worker)[0];
    let added = plain(&["Two", "Three"]);
    let (head, tail) = added.split_at(added.len() / 2);
    let part = |first, last, bytes: &[u8]| StudioEdit::PagesAppend {
        first,
        last,
        bytes: bytes.to_vec(),
    };
    worker
        .edit(part(true, false, head))
        .expect("the first part");
    assert_eq!(pages(&worker).len(), 1, "nothing is added yet");
    worker.edit(part(false, true, tail)).expect("the last part");
    let ids = slots(&worker);
    assert_eq!((ids.len(), ids[0]), (3, old));
    assert!(ids[1] != ids[2] && ids[1] != old && ids[2] != old);

    // The same file again has pages of its own.
    worker.edit(part(true, true, &added)).expect("once more");
    let all = slots(&worker);
    assert_eq!(all.len(), 5);
    assert!(!all[3..].iter().any(|id| ids.contains(id)));
    let words = words(&worker.export(LocalFormat::Pdf));
    for (page, expected) in words.iter().zip(["One", "Two", "Three", "Two", "Three"]) {
        assert!(page.contains(expected), "{page}");
    }

    turn(&mut worker, PdfEdit::Undo);
    assert_eq!(slots(&worker), ids);
    turn(&mut worker, PdfEdit::Redo);
    assert_eq!(slots(&worker), all);
    let replayed = worker.is_replayed_by(self::worker(&plain(&["One"])));
    assert_eq!(slots(&replayed), all);
}

#[test]
fn a_file_that_is_no_pdf_adds_nothing() {
    let mut worker = worker(&plain(&["One"]));
    let before = slots(&worker);
    let part = |first, bytes: &[u8]| StudioEdit::PagesAppend {
        first,
        last: true,
        bytes: bytes.to_vec(),
    };
    assert_eq!(
        worker.edit(part(false, b"the end")),
        Err(WebErrorCode::Limit),
        "the first part is missing"
    );
    assert!(worker.edit(part(true, b"not a PDF")).is_err());
    assert_eq!(slots(&worker), before);
    assert!(worker.apply(Command::Pdf(PdfEdit::Undo)).is_err());
}

#[test]
fn what_is_redacted_is_gone_from_the_file() {
    let content = format!(
        "{} {}",
        ascii_text_ops(50.0, 700.0, 14.0, "CONFIDENTIAL"),
        ascii_text_ops(50.0, 300.0, 14.0, "Public")
    );
    let bytes = build_flate_pdf(&[page(content, "")], "", &[], "", "");
    let mut worker = worker(&bytes);
    let slot = slots(&worker)[0];
    redact(&mut worker, vec![(slot, line())]).expect("redacted");
    assert_eq!(slots(&worker), [slot]);

    let saved = worker.export(LocalFormat::Pdf);
    assert!(!saved.starts_with(&bytes), "the old text is not kept below");
    let text = words(&saved).remove(0);
    assert!(text.contains("Public") && !text.contains("CONFIDENTIAL"));

    turn(&mut worker, PdfEdit::Undo);
    let text = words(&worker.export(LocalFormat::Pdf)).remove(0);
    assert!(text.contains("CONFIDENTIAL"));
}

#[test]
fn areas_on_several_pages_are_removed_in_one_step() {
    let bytes = plain(&["FIRSTNAME", "Public", "LASTNAME"]);
    let mut worker = worker(&bytes);
    let ids = slots(&worker);
    let rev = worker.dispatcher.rev();
    let areas = vec![(ids[2], line()), (ids[0], line())];
    redact(&mut worker, areas).expect("redacted");
    assert_eq!(worker.dispatcher.rev(), rev + 1);
    assert_eq!(slots(&worker), ids);
    let text = words(&worker.export(LocalFormat::Pdf));
    assert!(!text[0].contains("FIRSTNAME") && !text[2].contains("LASTNAME"));
    assert!(text[1].contains("Public"));

    // So one step back brings all of it back.
    turn(&mut worker, PdfEdit::Undo);
    let text = words(&worker.export(LocalFormat::Pdf));
    assert!(text[0].contains("FIRSTNAME") && text[2].contains("LASTNAME"));
    assert!(worker.apply(Command::Pdf(PdfEdit::Undo)).is_err());
    turn(&mut worker, PdfEdit::Redo);
    let text = words(&worker.export(LocalFormat::Pdf));
    assert!(!text[0].contains("FIRSTNAME") && !text[2].contains("LASTNAME"));
}

/// Nobody is left with a file that lost the marked text on some of its pages only.
#[test]
fn one_page_that_cannot_be_cleaned_keeps_all_of_them_as_they_are() {
    // The second page draws something that is no drawing, so nobody can say what is there.
    let odd = PageSpec {
        extra_dict: "",
        extra_resources: "/XObject << /X0 3 0 R >>",
        content: format!("{} /X0 Do", ascii_text_ops(50.0, 700.0, 14.0, "LASTNAME")),
        inherit_media_box: false,
    };
    let first = page(ascii_text_ops(50.0, 700.0, 14.0, "FIRSTNAME"), "");
    let bytes = build_flate_pdf(&[first, odd], "", &[], "", "");
    let mut worker = worker(&bytes);
    let ids = slots(&worker);
    let before = pages(&worker);
    let both = vec![(ids[0], line()), (ids[1], line())];
    assert!(redact(&mut worker, both).is_err());
    assert_eq!(pages(&worker), before);
    assert_eq!(worker.export(LocalFormat::Pdf), bytes);
    assert!(worker.apply(Command::Pdf(PdfEdit::Undo)).is_err());
    // A page that is not there keeps the others as they are too.
    let gone = vec![(ids[0], line()), (PageSlotId([0xEE; 16]), line())];
    assert_eq!(redact(&mut worker, gone), Err(WebErrorCode::Conflict));
    assert_eq!(worker.export(LocalFormat::Pdf), bytes);
    // The first page alone can be cleaned.
    redact(&mut worker, vec![(ids[0], line())]).expect("redacted");
}

#[test]
fn areas_that_were_marked_before_a_crop_are_refused_after_it() {
    let mut worker = worker(&plain(&["FIRSTNAME", "Public"]));
    let ids = slots(&worker);
    let marked = |stamp| StudioEdit::Redact {
        stamp,
        areas: vec![(ids[0], line())],
    };
    let whole = fields(&mut worker).stamp;
    let crop = StudioEdit::PagesCrop {
        pages: vec![ids[0]],
        edges: [0, 200, 0, 0],
    };
    worker.edit(crop).expect("cropped");
    let cropped = fields(&mut worker).stamp;
    assert_ne!(whole, cropped);
    assert_eq!(worker.edit(marked(whole)), Err(WebErrorCode::Conflict));
    // The same area is another place again when the crop is taken back.
    turn(&mut worker, PdfEdit::Undo);
    assert_eq!(fields(&mut worker).stamp, whole);
    assert_eq!(worker.edit(marked(cropped)), Err(WebErrorCode::Conflict));
    turn(&mut worker, PdfEdit::Redo);
    assert_eq!(fields(&mut worker).stamp, cropped);
    turn(&mut worker, PdfEdit::Undo);

    // Turning a page moves nothing on it, and neither does another order.
    turn(&mut worker, PdfEdit::Rotate(vec![ids[1]], 90));
    turn(&mut worker, PdfEdit::Reorder(vec![ids[1], ids[0]]));
    assert_eq!(fields(&mut worker).stamp, whole);
    worker.edit(marked(whole)).expect("redacted");
    let text = words(&worker.export(LocalFormat::Pdf));
    assert!(text[0].contains("Public") && !text[1].contains("FIRSTNAME"));
}

/// A step that was taken back can be done again until something else is really changed.
#[test]
fn a_refused_change_keeps_what_can_be_done_again() {
    let mut worker = worker(&form());
    let slot = slots(&worker)[0];
    turn(&mut worker, PdfEdit::Rotate(vec![slot], 90));
    turn(&mut worker, PdfEdit::Undo);
    assert!(type_in(&mut worker, "when", "soon").is_err());
    assert_eq!(
        type_in(&mut worker, "Full name", ""),
        Err(WebErrorCode::Unchanged)
    );
    turn(&mut worker, PdfEdit::Redo);
    assert_eq!(pages(&worker)[0].effective_rotation(), 90);

    turn(&mut worker, PdfEdit::Undo);
    type_in(&mut worker, "Full name", "Sara").expect("a name");
    assert!(worker.apply(Command::Pdf(PdfEdit::Redo)).is_err());
    assert_eq!(field(&mut worker, "Full name").1.text, "Sara");
    turn(&mut worker, PdfEdit::Undo);
    assert!(field(&mut worker, "Full name").1.is_empty());
}

/// Steps in the page list and steps that write the file anew are undone in their order.
#[test]
fn both_kinds_of_steps_are_undone_in_order() {
    let mut worker = worker(&plain(&["One", "Two"]));
    let ids = slots(&worker);
    turn(&mut worker, PdfEdit::Reorder(vec![ids[1], ids[0]]));
    let crop = StudioEdit::PagesCrop {
        pages: vec![ids[0]],
        edges: [200, 0, 0, 0],
    };
    worker.edit(crop).expect("cropped");
    turn(&mut worker, PdfEdit::Rotate(vec![ids[1]], 90));
    let last = pages(&worker);
    assert_eq!(slots(&worker), [ids[1], ids[0]]);
    assert_eq!(last[0].effective_rotation(), 90);
    let text = words(&worker.export(LocalFormat::Pdf));
    assert!(text[0].contains("Two") && text[1].contains("One"));

    turn(&mut worker, PdfEdit::Undo);
    assert_eq!(pages(&worker)[0].effective_rotation(), 0);
    turn(&mut worker, PdfEdit::Undo);
    assert_eq!(pages(&worker)[1].crop.width_pt(), 612.0);
    assert_eq!(slots(&worker), [ids[1], ids[0]]);
    turn(&mut worker, PdfEdit::Undo);
    assert_eq!(slots(&worker), ids);

    for _ in 0..3 {
        turn(&mut worker, PdfEdit::Redo);
    }
    let again: Vec<PageSlotId> = slots(&worker);
    assert_eq!(again, [ids[1], ids[0]]);
    assert_eq!(pages(&worker)[0].effective_rotation(), 90);
}
