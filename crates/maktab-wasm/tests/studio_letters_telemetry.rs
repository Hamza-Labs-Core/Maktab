//! What mail merge leaves in the log: never a name, an address or the letter.
//! The only test in its binary: see `support/panel_log.rs`.
#![cfg(all(feature = "nosos", not(target_arch = "wasm32")))]

#[path = "support/panel.rs"]
mod panel;
#[path = "support/panel_log.rs"]
mod panel_log;
#[path = "support/real_fonts.rs"]
mod real_fonts;
mod support;

use maktab_protocol::web::frame::{Command, Reply, Request, TextEdit};
use maktab_protocol::web::studio::StudioAsk;
use maktab_protocol::web::{LocalFormat, WebEngine};
use maktab_wasm::nosos::NososAdapter;
use panel::Worker;
use panel_log::{count, logged, step_ms};

const SECRETS: [&str; 6] = [
    "SECRET_PERSON_41",
    "سارة",
    "SECRET_CITY_42",
    "SECRET_COLUMN_43",
    "SECRET_LETTER_44",
    "MERGEFIELD",
];

#[test]
fn a_mail_merge_is_logged_without_the_people_in_it() {
    let events = logged("nosos", &SECRETS, || {
        let adapter = NososAdapter::new(step_ms);
        let mut worker = Worker::new(WebEngine::Nosos, adapter, &real_fonts::pack());
        worker.dispatcher.set_clock(step_ms);
        let create = Request::Create {
            format: LocalFormat::Docx,
            rtl: false,
        };
        assert!(matches!(worker.send(create, None).0, Reply::Opened(_)));
        let text = TextEdit {
            block: 0,
            start: 0,
            end: 0,
            text: "SECRET_LETTER_44 ⟦MERGEFIELD SECRET_COLUMN_43⟧".into(),
        };
        worker.apply(Command::Text(text)).expect("some text");
        let list = "SECRET_COLUMN_43,City\nSECRET_PERSON_41 سارة,SECRET_CITY_42\n";
        let give = StudioAsk::Recipients {
            tabs: false,
            len: list.len() as u32,
        };
        worker
            .ask_with(give, Some(list.as_bytes()))
            .expect("a list");
        let person = |index| StudioAsk::Recipient {
            index,
            arabic: false,
        };
        worker.ask(person(0)).expect("somebody");
        assert!(worker.ask(person(9)).is_err());
        let letters = StudioAsk::Letters {
            first: 0,
            count: 1,
            arabic: false,
        };
        let (reply, _) = worker.send(Request::Studio(letters), None);
        assert!(matches!(reply, Reply::Bytes { .. }));
    });
    assert_eq!(count(&events, "studio.ask", "ok"), 3);
    assert_eq!(count(&events, "studio.ask", "failed"), 1);
    let refused = events.iter().find(|event| event["outcome"] == "failed");
    assert_eq!(refused.expect("the refused one")["code"], "conflict");
}
