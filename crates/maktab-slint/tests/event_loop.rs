#![cfg(feature = "fixtures")]
use maktab_slint::{bridge::Bridge, reducer::*};
use slint::ComponentHandle;
slint::slint! {
    #[edition = "1.19"]
    export component Shell inherits Window {}
}

#[test]
fn dropped_window_cancels_pending_work() {
    i_slint_backend_testing::init_integration_test_with_system_time();
    let window = Shell::new().unwrap();
    let bridge = Bridge::new(window.as_weak(), State::new(1, 1), |_, _, _| {
        panic!("disposed window")
    });
    bridge
        .push(UiEvent {
            account_gen: 1,
            instance: 1,
            seq: 1,
            patch: UiPatch::Status(1),
        })
        .unwrap();
    drop(window);
    slint::invoke_from_event_loop(|| slint::quit_event_loop().unwrap()).unwrap();
    slint::run_event_loop().unwrap();
    bridge.dispose();
    assert!(bridge
        .push(UiEvent {
            account_gen: 1,
            instance: 1,
            seq: 2,
            patch: UiPatch::Status(0)
        })
        .is_err());
}
