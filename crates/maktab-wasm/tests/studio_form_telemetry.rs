//! What forms and redaction leave in the log: never a field, a value or the text.
//! The only test in its binary: see `support/panel_log.rs`.
#![cfg(all(feature = "wathaeq", not(target_arch = "wasm32")))]

#[path = "support/panel.rs"]
mod panel;
#[path = "support/panel_log.rs"]
mod panel_log;
#[path = "support/pdf_fixtures.rs"]
mod pdf_fixtures;
mod support;

use maktab_protocol::web::pdf::SlotRect;
use maktab_protocol::web::studio::{StudioAsk, StudioEdit, StudioView};
use maktab_protocol::web::{LocalFormat, WebEngine};
use maktab_wasm::dispatch::EngineSession;
use maktab_wasm::wathaeq::WathaeqSession;
use panel::Worker;
use panel_log::{count, logged, step_ms};
use pdf_fixtures::{ascii_text_ops, build_flate_pdf, PageSpec};
use support::base_pack;

const MARKS: [&str; 5] = [
    "SECRET_FIELD_81",
    "SECRET_ANSWER_82",
    "SECRET_LINE_83",
    "إجابة سرية",
    "BaseFont",
];

fn form() -> Vec<u8> {
    let field = "<< /Type /Annot /Subtype /Widget /FT /Tx /T (SECRET_FIELD_81) \
                 /Rect [20 700 220 720] >>";
    let font = "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>";
    let page = PageSpec {
        extra_dict: "/Annots [61 0 R]",
        extra_resources: "",
        content: ascii_text_ops(20.0, 400.0, 14.0, "SECRET_LINE_83"),
        inherit_media_box: false,
    };
    let objects = [(60, font.into()), (61, field.into())];
    let catalog = "/AcroForm << /Fields [61 0 R] /DA (/Helv 0 Tf 0 g) \
                   /DR << /Font << /Helv 60 0 R >> >> >>";
    build_flate_pdf(&[page], "", &objects, catalog, "")
}

#[test]
fn a_filled_form_is_logged_without_its_answers() {
    let bytes = form();
    let events = logged("wathaeq", &MARKS, || {
        let mut worker = Worker::new(WebEngine::Wathaeq, WathaeqSession::new(), &base_pack())
            .open(LocalFormat::Pdf, &bytes);
        worker.dispatcher.set_clock(step_ms);
        worker.ask(StudioAsk::Form).expect("the form");
        let check = StudioAsk::Check {
            field: 0,
            draft: 1,
            text: "إجابة سرية".into(),
        };
        worker.ask(check).expect("a reason");
        let fill = |field, text: &str| StudioEdit::FieldText {
            field,
            text: text.into(),
        };
        worker.edit(fill(0, "SECRET_ANSWER_82")).expect("filled");
        assert!(worker.edit(fill(0, "إجابة سرية")).is_err());
        assert!(worker.edit(fill(9, "SECRET_ANSWER_82")).is_err());
        let file = worker.dispatcher.document().pdf_inspect();
        let page = file.expect("a file").pages[0].slot;
        let Ok(StudioView::Form(form)) = worker.ask(StudioAsk::Form) else {
            panic!("no form");
        };
        let redact = StudioEdit::Redact {
            stamp: form.stamp,
            areas: vec![(page, SlotRect::from_unit_f64(0.0, 0.45, 1.0, 0.52))],
        };
        worker.edit(redact).expect("redacted");
    });
    assert_eq!(count(&events, "studio.ask", "ok"), 3);
    assert_eq!(count(&events, "studio.edit", "ok"), 2);
    assert_eq!(count(&events, "studio.edit", "failed"), 2);
}
