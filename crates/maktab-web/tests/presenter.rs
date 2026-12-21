//! Pure-Rust unit tests for S01-06 Shara2e7 presenter mode, hidden-slide filtering,
//! monotonic timer pause/resume, PowerPoint keyboard/clicker navigation, isolated
//! audience handshake and DTO privacy, inline fallback, popup-close vs worker-fault
//! telemetry, and port-nonce binding.
#![cfg(not(target_arch = "wasm32"))]

use maktab_protocol::web::frame::{FrameMeta, PixelMode};
use maktab_protocol::web::scene::{
    AudienceEvent, AudienceNavIntent, DeckSummary, PresentState, SceneFallbackReason, SlideSummary,
};
use maktab_protocol::web::{LocalFormat, WebErrorCode};
use maktab_web::locale::Locale;
use maktab_web::shara2e7::audience::{
    is_audience_fragment, verify_port_nonce, AudienceHandshake, AudienceReceiver, AUDIENCE_FRAGMENT,
};
use maktab_web::shara2e7::presenter::{
    format_elapsed_timer, handle_present_key, BlankMode, PresentKeyAction, PresentKeyDecoder,
    PresenterController,
};
use maktab_web::shara2e7::slides::visible_slide_sequence;

const SECRET_NOTE: &str = "SECRET_SPEAKER_NOTE_DO_NOT_LEAK_948271";

fn os_random_bytes_16() -> [u8; 16] {
    let mut bytes = [0u8; 16];
    getrandom::getrandom(&mut bytes).expect("OS CSPRNG must succeed in tests");
    bytes
}

fn deck_with_hidden_slide() -> DeckSummary {
    DeckSummary {
        rev: 5,
        format: LocalFormat::Pptx,
        editing: true,
        dirty: false,
        flattened: false,
        truncated: false,
        simplified_conversion: false,
        can_undo: false,
        can_redo: false,
        width_bits: 960.0_f32.to_bits(),
        height_bits: 540.0_f32.to_bits(),
        slides: vec![
            SlideSummary {
                id: 10,
                index: 0,
                hidden: false,
                rtl: true,
                title: "الشريحة الأولى".to_owned(),
                has_notes: true,
                shape_count: 1,
            },
            SlideSummary {
                id: 20,
                index: 1,
                hidden: true,
                rtl: false,
                title: "Hidden backup".to_owned(),
                has_notes: true,
                shape_count: 1,
            },
            SlideSummary {
                id: 30,
                index: 2,
                hidden: false,
                rtl: false,
                title: "Closing slide".to_owned(),
                has_notes: true,
                shape_count: 1,
            },
        ],
    }
}

#[test]
fn presenter_skips_hidden_slides_handles_last_slide_and_rejects_empty_sequence() {
    let deck = deck_with_hidden_slide();
    assert_eq!(visible_slide_sequence(&deck), vec![10, 30]);

    let mut ctrl = PresenterController::default();
    let first = ctrl.start(&deck, Some(10), 1_000).unwrap();
    assert_eq!(first, 10);
    assert_eq!(ctrl.state(), PresentState::Starting);
    assert!(ctrl.is_editing_locked());
    assert_eq!(ctrl.next_slide_id(), Some(30));

    ctrl.audience_connected(1_000);
    assert_eq!(ctrl.state(), PresentState::Live);

    // Advance skips hidden slide 20 straight to 30.
    assert_eq!(ctrl.next_slide(), Some(30));
    assert_eq!(ctrl.current_slide_id(), Some(30));
    assert!(ctrl.is_at_last_slide());
    assert_eq!(ctrl.next_slide_id(), None);

    // Advancing past last slide enters the end card and blanks the audience cleanly.
    assert_eq!(ctrl.next_slide(), None);
    assert!(ctrl.is_at_end_card());
    assert!(ctrl.is_blanked());

    // Going back leaves the end card back to slide 30, then back to 10.
    assert_eq!(ctrl.prev_slide(), Some(30));
    assert!(!ctrl.is_at_end_card());
    assert_eq!(ctrl.prev_slide(), Some(10));
    assert_eq!(ctrl.prev_slide(), None);

    // Home / End / number+Enter jump.
    assert_eq!(ctrl.last_slide(), Some(30));
    assert_eq!(ctrl.first_slide(), Some(10));
    assert_eq!(ctrl.jump_to_slide_number(2), Some(30));
    assert_eq!(ctrl.jump_to_slide_number(1), Some(10));
    assert_eq!(ctrl.jump_to_slide_number(99), Some(30));
    assert_eq!(ctrl.jump_to_slide_number(0), None);

    // Black and White screen toggles.
    assert_eq!(ctrl.toggle_blank(), Some(AudienceEvent::Blank));
    assert_eq!(ctrl.blank_mode(), BlankMode::Black);
    assert_eq!(ctrl.toggle_white(), Some(AudienceEvent::White));
    assert_eq!(ctrl.blank_mode(), BlankMode::White);
    assert_eq!(ctrl.toggle_white(), None);
    assert_eq!(ctrl.blank_mode(), BlankMode::None);

    // All-hidden deck cannot start presentation.
    let mut all_hidden = deck.clone();
    for s in &mut all_hidden.slides {
        s.hidden = true;
    }
    let mut blocked = PresenterController::default();
    assert_eq!(
        blocked.start(&all_hidden, None, 0),
        Err(WebErrorCode::Conflict)
    );
    assert_eq!(
        blocked.fallback_reason(),
        SceneFallbackReason::EmptySequence
    );
}

#[test]
fn presenter_timer_is_monotonic_across_pause_and_resume_and_formats_localized() {
    let deck = deck_with_hidden_slide();
    let mut ctrl = PresenterController::default();
    ctrl.start(&deck, None, 10_000).unwrap();
    ctrl.audience_connected(10_000);
    assert_eq!(ctrl.elapsed_ms(15_000), 5_000);

    ctrl.pause(15_000);
    assert_eq!(ctrl.state(), PresentState::Paused);
    assert_eq!(ctrl.elapsed_ms(30_000), 5_000);

    ctrl.resume(30_000);
    assert_eq!(ctrl.state(), PresentState::Live);
    assert_eq!(ctrl.elapsed_ms(37_000), 12_000);

    assert_eq!(format_elapsed_timer(Locale::En, 65_000), "01:05");
    assert_eq!(format_elapsed_timer(Locale::Ar, 65_000), "٠١:٠٥");
}

#[test]
fn presenter_powerpoint_keys_and_number_enter_jump_work_outside_ime() {
    assert_eq!(handle_present_key(" ", false), Some(PresentKeyAction::Next));
    assert_eq!(
        handle_present_key("PageDown", false),
        Some(PresentKeyAction::Next)
    );
    assert_eq!(
        handle_present_key("PageUp", false),
        Some(PresentKeyAction::Prev)
    );
    assert_eq!(
        handle_present_key("Backspace", false),
        Some(PresentKeyAction::Prev)
    );
    assert_eq!(
        handle_present_key("Home", false),
        Some(PresentKeyAction::First)
    );
    assert_eq!(
        handle_present_key("End", false),
        Some(PresentKeyAction::Last)
    );
    assert_eq!(
        handle_present_key("b", false),
        Some(PresentKeyAction::ToggleBlank)
    );
    assert_eq!(
        handle_present_key(".", false),
        Some(PresentKeyAction::ToggleBlank)
    );
    assert_eq!(
        handle_present_key("w", false),
        Some(PresentKeyAction::ToggleWhite)
    );
    assert_eq!(
        handle_present_key(",", false),
        Some(PresentKeyAction::ToggleWhite)
    );
    assert_eq!(
        handle_present_key("Escape", false),
        Some(PresentKeyAction::End)
    );

    // Number + Enter slide jump sequence.
    let mut dec = PresentKeyDecoder::default();
    assert_eq!(dec.on_key("1", false), None);
    assert_eq!(dec.on_key("2", false), None);
    assert_eq!(dec.on_key("Enter", false), Some(PresentKeyAction::Jump(12)));
    // Plain Enter without preceding digits advances to the next slide.
    assert_eq!(dec.on_key("Enter", false), Some(PresentKeyAction::Next));

    // IME composition suppresses all presenter shortcuts.
    assert_eq!(handle_present_key(" ", true), None);
    assert_eq!(handle_present_key("PageDown", true), None);
    assert_eq!(handle_present_key("Escape", true), None);
    assert_eq!(dec.on_key("2", true), None);
}

#[test]
fn presenter_worker_fault_and_popup_closed_record_distinct_reasons() {
    let deck = deck_with_hidden_slide();
    let mut ctrl = PresenterController::default();
    ctrl.start(&deck, Some(30), 2_000).unwrap();
    ctrl.audience_connected(2_000);

    // Popup close enters Recovering with PopupClosed (never WorkerTrap).
    ctrl.on_popup_closed(5_000);
    assert_eq!(ctrl.state(), PresentState::Recovering);
    assert_eq!(ctrl.fallback_reason(), SceneFallbackReason::PopupClosed);
    assert_ne!(ctrl.fallback_reason(), SceneFallbackReason::WorkerTrap);
    assert_eq!(ctrl.elapsed_ms(10_000), 3_000);
    assert_eq!(ctrl.resume_after_recovery(&deck, 10_000), Ok(30));

    // Worker trap freezes/blanks audience and moves into Recovering with WorkerTrap.
    assert_eq!(ctrl.on_worker_fault(12_000), AudienceEvent::Blank);
    assert_eq!(ctrl.state(), PresentState::Recovering);
    assert_eq!(ctrl.fallback_reason(), SceneFallbackReason::WorkerTrap);
    assert!(ctrl.is_blanked());
    assert_eq!(ctrl.elapsed_ms(20_000), 5_000);
    // Navigation does not auto-resume while recovering.
    assert_eq!(ctrl.next_slide(), None);

    // Wrong revision cannot resume.
    let mut wrong_rev = deck.clone();
    wrong_rev.rev = 99;
    assert_eq!(
        ctrl.resume_after_recovery(&wrong_rev, 20_000),
        Err(WebErrorCode::Conflict)
    );

    // Explicit Resume with verified revision restores slide 30 and restarts clock.
    assert_eq!(ctrl.resume_after_recovery(&deck, 20_000), Ok(30));
    assert_eq!(ctrl.state(), PresentState::Live);
    assert!(!ctrl.is_blanked());
    assert_eq!(ctrl.elapsed_ms(23_000), 8_000);

    // Clean exit emits End and unlocks editing.
    assert_eq!(ctrl.end(25_000), AudienceEvent::End);
    assert_eq!(ctrl.state(), PresentState::Editing);
    assert!(!ctrl.is_editing_locked());
}

#[test]
fn presenter_inline_fallback_records_popup_or_fullscreen_denial() {
    let deck = deck_with_hidden_slide();
    let mut ctrl = PresenterController::default();
    ctrl.start(&deck, None, 100).unwrap();
    ctrl.enter_inline_fallback(SceneFallbackReason::PopupDenied, 100);
    assert!(ctrl.is_inline_fallback());
    assert_eq!(ctrl.state(), PresentState::Live);
    assert_eq!(ctrl.fallback_reason(), SceneFallbackReason::PopupDenied);

    let mut fs_ctrl = PresenterController::default();
    fs_ctrl.start(&deck, None, 200).unwrap();
    fs_ctrl.enter_inline_fallback(SceneFallbackReason::FullscreenDenied, 200);
    assert!(fs_ctrl.is_inline_fallback());
    assert_eq!(
        fs_ctrl.fallback_reason(),
        SceneFallbackReason::FullscreenDenied
    );
}

#[test]
fn audience_handshake_enforces_origin_source_one_use_nonce_and_port_binding() {
    assert!(is_audience_fragment(AUDIENCE_FRAGMENT));
    assert!(!is_audience_fragment("#audience?doc=123"));
    assert!(!is_audience_fragment(""));

    let primary = os_random_bytes_16();
    let mut other = os_random_bytes_16();
    while other == primary {
        other = os_random_bytes_16();
    }
    let mut hs = AudienceHandshake::new("https://web.maktab.local", primary);
    let valid_nonce = hs.nonce_hex().to_owned();
    let wrong_nonce = AudienceHandshake::new("https://web.maktab.local", other)
        .nonce_hex()
        .to_owned();

    // Cross-origin rejected.
    assert_eq!(
        hs.verify("https://evil.example", true, &valid_nonce),
        Err(SceneFallbackReason::OriginMismatch)
    );
    // Wrong window source rejected.
    assert_eq!(
        hs.verify("https://web.maktab.local", false, &valid_nonce),
        Err(SceneFallbackReason::OriginMismatch)
    );
    // Wrong nonce rejected.
    assert_eq!(
        hs.verify("https://web.maktab.local", true, &wrong_nonce),
        Err(SceneFallbackReason::NonceMismatch)
    );
    assert!(!hs.is_consumed());

    // Exact origin + exact source + valid nonce succeeds once.
    assert_eq!(
        hs.verify("https://web.maktab.local", true, &valid_nonce),
        Ok(())
    );
    assert!(hs.is_consumed());

    // Replay of the same nonce is rejected.
    assert_eq!(
        hs.verify("https://web.maktab.local", true, &valid_nonce),
        Err(SceneFallbackReason::NonceMismatch)
    );

    // Port transfer message nonce verification rejects empty/mismatched nonces.
    assert!(verify_port_nonce(&valid_nonce, &valid_nonce));
    assert!(!verify_port_nonce(&valid_nonce, &wrong_nonce));
    assert!(!verify_port_nonce(&valid_nonce, &valid_nonce[..0]));
}

#[test]
fn audience_receiver_and_nav_intents_keep_channel_strictly_private() {
    let meta = FrameMeta {
        lease: 1,
        x: 0,
        y: 0,
        w: 960,
        h: 540,
        stride: 960 * 4,
        mode: PixelMode::StraightRgba8,
        partial: false,
    };
    let encoded_frame = AudienceEvent::Frame(meta).encode();
    let encoded_blank = AudienceEvent::Blank.encode();
    let encoded_white = AudienceEvent::White.encode();
    let encoded_end = AudienceEvent::End.encode();

    // Wire payload contains only fixed numeric metadata — never speaker notes or strings.
    for payload in [&encoded_frame, &encoded_blank, &encoded_white, &encoded_end] {
        assert!(!payload
            .windows(SECRET_NOTE.len())
            .any(|w| w == SECRET_NOTE.as_bytes()));
    }

    let mut rx = AudienceReceiver::default();
    rx.on_connected();
    assert_eq!(rx.on_bytes(&encoded_frame), Ok(AudienceEvent::Frame(meta)));
    assert_eq!(rx.frames_received, 1);
    assert!(!rx.blanked);
    assert_eq!(rx.blank_mode, BlankMode::None);

    assert_eq!(rx.on_bytes(&encoded_blank), Ok(AudienceEvent::Blank));
    assert!(rx.blanked);
    assert_eq!(rx.blank_mode, BlankMode::Black);

    assert_eq!(rx.on_bytes(&encoded_white), Ok(AudienceEvent::White));
    assert!(rx.blanked);
    assert_eq!(rx.blank_mode, BlankMode::White);

    assert_eq!(rx.on_bytes(&encoded_end), Ok(AudienceEvent::End));
    assert!(rx.ended);
    assert!(!rx.connected);

    // Reject arbitrary/injected payloads on the audience channel.
    assert_eq!(
        rx.on_bytes(SECRET_NOTE.as_bytes()),
        Err(WebErrorCode::BadFrame)
    );

    // Audience navigation intents round-trip strictly as compact numeric tags.
    for intent in [
        AudienceNavIntent::Next,
        AudienceNavIntent::Prev,
        AudienceNavIntent::First,
        AudienceNavIntent::Last,
        AudienceNavIntent::Jump(7),
        AudienceNavIntent::ToggleBlack,
        AudienceNavIntent::ToggleWhite,
        AudienceNavIntent::End,
    ] {
        let bytes = intent.encode();
        assert!(bytes.len() <= 5);
        assert_eq!(AudienceNavIntent::decode(&bytes), Ok(intent));
        let action = PresentKeyAction::from_nav_intent(intent);
        assert_eq!(action.to_nav_intent(), Some(intent));
    }
}

#[test]
fn reloading_the_audience_window_keeps_a_paused_or_blanked_show_and_its_timer() {
    let deck = deck_with_hidden_slide();
    let mut ctrl = PresenterController::default();
    ctrl.start(&deck, None, 0).unwrap();
    ctrl.audience_connected(0);

    // Paused at four seconds with a black screen, then the window reloads.
    ctrl.pause(4_000);
    ctrl.toggle_blank();
    ctrl.audience_connected(60_000);
    assert_eq!(ctrl.state(), PresentState::Paused);
    assert_eq!(ctrl.blank_mode(), BlankMode::Black);
    assert_eq!(ctrl.elapsed_ms(90_000), 4_000);
    ctrl.resume(90_000);
    assert_eq!(ctrl.elapsed_ms(91_000), 5_000);
    assert_eq!(ctrl.blank_mode(), BlankMode::Black);

    // A running show keeps its time and its white screen too.
    ctrl.toggle_white();
    ctrl.audience_connected(92_000);
    assert_eq!(ctrl.state(), PresentState::Live);
    assert_eq!(ctrl.blank_mode(), BlankMode::White);
    assert_eq!(ctrl.elapsed_ms(93_000), 7_000);
}

#[test]
fn after_a_fault_only_resume_brings_the_show_back() {
    let deck = deck_with_hidden_slide();
    let mut ctrl = PresenterController::default();
    ctrl.start(&deck, None, 0).unwrap();
    ctrl.audience_connected(0);
    ctrl.on_worker_fault(3_000);

    // B, W, the pause key, navigation and a reload of the audience window do nothing.
    for _ in 0..2 {
        assert_eq!(ctrl.toggle_blank(), None);
        assert_eq!(ctrl.toggle_white(), None);
        ctrl.toggle_pause(4_000);
        assert_eq!(ctrl.next_slide(), None);
        assert_eq!(ctrl.last_slide(), None);
        ctrl.audience_connected(5_000);
        assert_eq!(ctrl.state(), PresentState::Recovering);
        assert_eq!(ctrl.blank_mode(), BlankMode::Black);
        assert_eq!(ctrl.fallback_reason(), SceneFallbackReason::WorkerTrap);
        assert_eq!(ctrl.elapsed_ms(9_000), 3_000);
    }
    assert_eq!(ctrl.resume_after_recovery(&deck, 10_000), Ok(10));
    assert_eq!(ctrl.elapsed_ms(12_000), 5_000);
}

#[test]
fn resume_after_a_closed_window_goes_live_when_the_new_window_connects() {
    let deck = deck_with_hidden_slide();
    let mut ctrl = PresenterController::default();
    ctrl.start(&deck, None, 0).unwrap();
    ctrl.audience_connected(0);
    ctrl.on_popup_closed(2_000);
    ctrl.resume_when_connected();
    assert_eq!(ctrl.state(), PresentState::Recovering);
    ctrl.audience_connected(8_000);
    assert_eq!(ctrl.state(), PresentState::Live);
    assert!(!ctrl.is_blanked());
    assert_eq!(ctrl.elapsed_ms(9_000), 3_000);

    // Resume counts for one window only.
    ctrl.on_popup_closed(9_000);
    ctrl.audience_connected(10_000);
    assert_eq!(ctrl.state(), PresentState::Recovering);

    // A fault while the new window opens needs a Resume of its own.
    ctrl.resume_when_connected();
    ctrl.on_worker_fault(11_000);
    ctrl.audience_connected(12_000);
    assert_eq!(ctrl.state(), PresentState::Recovering);

    // Resume pressed outside a recovery is not remembered for the next one.
    let mut live = PresenterController::default();
    live.start(&deck, None, 0).unwrap();
    live.audience_connected(0);
    live.resume_when_connected();
    live.on_worker_fault(1_000);
    live.audience_connected(2_000);
    assert_eq!(live.state(), PresentState::Recovering);
}

#[test]
fn one_more_next_on_the_end_card_leaves_the_show() {
    let deck = deck_with_hidden_slide();
    let mut ctrl = PresenterController::default();
    ctrl.start(&deck, Some(30), 0).unwrap();
    ctrl.audience_connected(0);
    assert!(!ctrl.next_ends_show());
    ctrl.next_slide();
    assert!(ctrl.is_at_end_card() && ctrl.next_ends_show());
    ctrl.prev_slide();
    assert!(!ctrl.next_ends_show());
    ctrl.next_slide();
    ctrl.on_worker_fault(1_000);
    assert!(!ctrl.next_ends_show(), "a fault is answered by Resume only");
}

#[test]
fn a_focused_button_keeps_space_and_enter_unless_a_slide_number_was_typed() {
    let mut keys = PresentKeyDecoder::default();
    assert!(keys.leaves_to_button(" "));
    assert!(keys.leaves_to_button("Enter"));
    for key in ["PageDown", "ArrowRight", "b", "Escape", "2"] {
        assert!(!keys.leaves_to_button(key), "{key} always drives the show");
    }
    assert_eq!(keys.on_key("2", false), None);
    assert!(!keys.leaves_to_button("Enter"), "2 + Enter jumps");
    assert_eq!(keys.on_key("Enter", false), Some(PresentKeyAction::Jump(2)));
    assert!(keys.leaves_to_button("Enter"));
}

#[test]
fn text_saved_on_the_way_into_the_show_does_not_block_resume() {
    let mut deck = deck_with_hidden_slide();
    let mut ctrl = PresenterController::default();
    ctrl.start(&deck, None, 0).unwrap();
    ctrl.audience_connected(0);
    // The edit sent just before the show is acknowledged while it runs.
    deck.rev += 1;
    ctrl.on_revision(deck.rev);
    ctrl.on_worker_fault(1_000);
    assert_eq!(ctrl.resume_after_recovery(&deck, 2_000), Ok(10));
}
