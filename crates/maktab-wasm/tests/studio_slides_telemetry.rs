//! What slide masters leave in the log: never the name of an object.
//! The only test in its binary: see `support/panel_log.rs`.
#![cfg(all(feature = "shara2e7", not(target_arch = "wasm32")))]

#[path = "support/panel.rs"]
mod panel;
#[path = "support/panel_log.rs"]
mod panel_log;
mod support;

use maktab_protocol::web::studio::{DesignKind, DesignShape, StudioAsk, StudioEdit};
use maktab_protocol::web::WebEngine;
use maktab_wasm::shara2e7::Shara2e7Session;
use panel::Worker;
use panel_log::{count, logged, step_ms};
use support::drawn_base_pack;

const SECRETS: [&str; 3] = ["SECRET_SHAPE_61", "شكل سري", "0D7377"];

#[test]
fn a_changed_master_is_logged_without_what_is_on_it() {
    let events = logged("shara2e7", &SECRETS, || {
        let session = Shara2e7Session::default();
        let mut worker = Worker::new(WebEngine::Shara2e7, session, &drawn_base_pack()).blank(true);
        worker.dispatcher.set_clock(step_ms);
        worker.ask(StudioAsk::Designs).expect("the masters");
        let put = |design| StudioEdit::DesignPut {
            design,
            shape: DesignShape {
                id: 0,
                kind: DesignKind::Ellipse,
                name: "SECRET_SHAPE_61 شكل سري".into(),
                bounds: [10, 10, 200, 100],
                color: Some([0x0D, 0x73, 0x77]),
                points: 18,
                rtl: true,
            },
        };
        worker.edit(put(0)).expect("an object");
        assert!(worker.edit(put(500)).is_err());
    });
    assert_eq!(count(&events, "studio.ask", "ok"), 1);
    assert_eq!(count(&events, "studio.edit", "ok"), 1);
    assert_eq!(count(&events, "studio.edit", "failed"), 1);
}
