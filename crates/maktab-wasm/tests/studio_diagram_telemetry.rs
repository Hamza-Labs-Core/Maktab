//! What layers and pools leave in the log: never their names.
//! The only test in its binary: see `support/panel_log.rs`.
#![cfg(all(feature = "rosoom", not(target_arch = "wasm32")))]

#[path = "support/panel.rs"]
mod panel;
#[path = "support/panel_log.rs"]
mod panel_log;
mod support;

use maktab_protocol::web::studio::{Arrange, StudioAsk, StudioEdit};
use maktab_protocol::web::WebEngine;
use maktab_wasm::rosoom::RosoomSession;
use panel::Worker;
use panel_log::{count, logged, step_ms};
use support::drawn_base_pack;

const SECRETS: [&str; 4] = [
    "SECRET_LAYER_71",
    "SECRET_POOL_72",
    "SECRET_LANE_73",
    "مسار سري",
];

#[test]
fn a_changed_diagram_is_logged_without_its_names() {
    let events = logged("rosoom", &SECRETS, || {
        let session = RosoomSession::default();
        let mut worker = Worker::new(WebEngine::Rosoom, session, &drawn_base_pack()).blank(false);
        worker.dispatcher.set_clock(step_ms);
        let layer = StudioEdit::LayerAdd {
            page: 0,
            name: "SECRET_LAYER_71".into(),
        };
        worker.edit(layer).expect("a layer");
        let pool = StudioEdit::PoolInsert {
            page: 0,
            x: 0,
            y: 0,
            title: "SECRET_POOL_72".into(),
            lanes: vec!["SECRET_LANE_73".into(), "مسار سري".into()],
            down: true,
            rtl: false,
        };
        worker.edit(pool).expect("a pool");
        worker
            .ask(StudioAsk::Layers { page: 0 })
            .expect("the layers");
        let nowhere = StudioEdit::Arrange {
            page: 9,
            by: Arrange::Tree,
        };
        assert!(worker.edit(nowhere).is_err());
        assert!(worker.ask(StudioAsk::Layers { page: 9 }).is_err());
    });
    assert_eq!(count(&events, "studio.edit", "ok"), 2);
    assert_eq!(count(&events, "studio.edit", "failed"), 1);
    assert_eq!(count(&events, "studio.ask", "ok"), 1);
    assert_eq!(count(&events, "studio.ask", "failed"), 1);
}
