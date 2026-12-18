//! Unit and integration tests for the Maktab bilingual web shell (`S01-01`).
//!
//! Covers locale precedence, JSON key parity, bidi filename isolation, regional allowlist,
//! command enablement, IME composition suppression, focus restoration, and telemetry
//! sentinel redaction.

use maktab_protocol::web::{RegionalCloudStatus, WebEngine};
use maktab_protocol::HomeRegion;
use maktab_web::a11y::{
    landmark_accessible_name, FocusRestoration, FocusTarget, Landmark, TOOLBAR_COMMAND_ORDER,
};
use maktab_web::commands::{
    dispatch_keyboard_shortcut, is_command_enabled, verify_no_duplicate_shortcuts, CommandContext,
    CommandId, KeyEventInput,
};
use maktab_web::files::{LocalSource, PickerMode};
use maktab_web::locale::{
    format_localized_count, isolate_bidi_text, resolve_locale, sanitize_display_filename,
    verify_locale_key_parity, Direction, Locale, LocaleStrings,
};
use maktab_web::regions::{resolve_handoff_url, validate_navigation_target, REGIONAL_TARGETS};
use maktab_web::session::{InMemorySessionPort, SessionSupervisor};

#[test]
fn locale_precedence_explicit_then_browser_then_arabic_default() {
    assert_eq!(
        resolve_locale(Some(Locale::En), &["ar-SA", "ar"]),
        Locale::En
    );
    assert_eq!(
        resolve_locale(Some(Locale::Ar), &["en-US", "en"]),
        Locale::Ar
    );
    assert_eq!(
        resolve_locale(None, &["fr-FR", "en-GB", "ar-SA"]),
        Locale::En
    );
    assert_eq!(
        resolve_locale(None, &["de-DE", "ar-SA", "en-US"]),
        Locale::Ar
    );
    assert_eq!(resolve_locale(None, &["fr-FR", "ja-JP"]), Locale::Ar);
    assert_eq!(resolve_locale::<&str>(None, &[]), Locale::Ar);

    assert_eq!(Locale::Ar.dir(), Direction::Rtl);
    assert_eq!(Locale::En.dir(), Direction::Ltr);
    assert_eq!(format_localized_count(Locale::Ar, 2026), "٢٠٢٦");
    assert_eq!(format_localized_count(Locale::En, 2026), "2026");
}

#[test]
fn locale_catalogs_have_exact_key_parity_and_non_empty_values() {
    let key_count = verify_locale_key_parity().expect("ar.json and en.json must match");
    assert!(key_count >= 50);

    let ar = LocaleStrings::load(Locale::Ar);
    let en = LocaleStrings::load(Locale::En);
    assert_eq!(
        [
            ar.region_sa.as_str(),
            ar.region_eu.as_str(),
            ar.region_us.as_str(),
            ar.region_ae.as_str()
        ],
        ["السعودية", "أوروبا", "الولايات المتحدة", "الإمارات"]
    );
    assert_eq!(
        [
            en.region_sa.as_str(),
            en.region_eu.as_str(),
            en.region_us.as_str(),
            en.region_ae.as_str()
        ],
        ["Saudi Arabia", "Europe", "United States", "UAE"]
    );
    assert_eq!(ar.open_file, "فتح ملف");
    assert_eq!(ar.save_copy, "حفظ نسخة");
    assert_eq!(ar.keep_editing, "متابعة التحرير");
    assert_eq!(ar.toast_download_offered, "التنزيل متاح");
    assert_eq!(en.open_file, "Open file");
    assert_eq!(en.save_copy, "Save a copy");
    assert_eq!(en.keep_editing, "Keep editing");
    assert_eq!(en.toast_download_offered, "Download offered");
}

#[test]
fn bidi_isolation_preserves_mixed_arabic_filename_and_strips_spoof_overrides() {
    let arabic_mixed = "تَقْرِير Q4 ٢٠٢٦.docx";
    let isolated = isolate_bidi_text(arabic_mixed);
    assert!(isolated.starts_with('\u{2068}'));
    assert!(isolated.ends_with('\u{2069}'));
    assert!(isolated.contains(arabic_mixed));
    assert_eq!(sanitize_display_filename(arabic_mixed), arabic_mixed);

    // Trojan-source RLO/LRO bidi override characters must be stripped.
    let spoofed = "invoice\u{202E}fdp.exe";
    let cleaned = sanitize_display_filename(spoofed);
    assert!(!cleaned.contains('\u{202E}'));
    assert_eq!(cleaned, "invoicefdp.exe");
}

#[test]
fn regional_cloud_allowlist_pins_exact_bff_origins_and_keeps_ksa_override() {
    assert_eq!(REGIONAL_TARGETS.len(), 4);
    assert_eq!(
        resolve_handoff_url(HomeRegion::MeKsa),
        Ok("https://me.maktab.hamzalabs.dev")
    );
    assert_eq!(
        resolve_handoff_url(HomeRegion::Eu),
        Ok("https://eu.maktab.hamzalabs.dev")
    );
    assert_eq!(
        resolve_handoff_url(HomeRegion::Us),
        Ok("https://us.maktab.hamzalabs.dev")
    );
    assert!(resolve_handoff_url(HomeRegion::Ae).is_err());

    let ksa = REGIONAL_TARGETS
        .iter()
        .find(|t| t.region == HomeRegion::MeKsa)
        .unwrap();
    assert_eq!(ksa.status, RegionalCloudStatus::Active);
    assert!(ksa.supports_domestic_identity_override);

    for rejected in [
        "https://me.maktab.hamzalabs.dev/?returnTo=https://maktab.hamzalabs.dev",
        "https://me.maktab.hamzalabs.dev/?token=secret",
        "https://me.maktab.hamzalabs.dev/auth/callback",
        "https://me.maktab.hamzalabs.dev#doc=123",
        "https://evil.example",
    ] {
        assert!(validate_navigation_target(HomeRegion::MeKsa, rejected).is_err());
    }
}

#[test]
fn command_registry_has_no_duplicates_and_suppresses_ime_composition() {
    verify_no_duplicate_shortcuts().expect("shortcuts must be unique");

    let ready_ctx = CommandContext {
        has_document: true,
        can_export: true,
        is_dirty: true,
        is_saving: false,
        is_recovering: false,
        is_composing: false,
        modal_open: false,
    };

    assert_eq!(
        dispatch_keyboard_shortcut(
            KeyEventInput {
                key: "o",
                ctrl: true,
                meta: false,
                alt: false,
                shift: false,
                is_composing: false,
                in_editor: true,
            },
            ready_ctx
        ),
        Some(CommandId::OpenFile)
    );
    assert_eq!(
        dispatch_keyboard_shortcut(
            KeyEventInput {
                key: "s",
                ctrl: false,
                meta: true,
                alt: false,
                shift: false,
                is_composing: false,
                in_editor: true,
            },
            ready_ctx
        ),
        Some(CommandId::SaveCopy)
    );

    // Mid-composition events (Arabic IME preedit) must never dispatch Open, Save, or Enter.
    for key in ["Enter", "o", "s", "e", "l", "1"] {
        assert_eq!(
            dispatch_keyboard_shortcut(
                KeyEventInput {
                    key,
                    ctrl: key != "Enter" && key != "1",
                    meta: false,
                    alt: false,
                    shift: false,
                    is_composing: true,
                    in_editor: true,
                },
                ready_ctx
            ),
            None,
            "IME composing key `{key}` must never dispatch a command"
        );
    }

    // Digit launcher shortcuts must not fire while typing inside the editor.
    assert_eq!(
        dispatch_keyboard_shortcut(
            KeyEventInput {
                key: "2",
                ctrl: false,
                meta: false,
                alt: false,
                shift: false,
                is_composing: false,
                in_editor: true,
            },
            ready_ctx
        ),
        None
    );
    assert_eq!(
        dispatch_keyboard_shortcut(
            KeyEventInput {
                key: "2",
                ctrl: false,
                meta: false,
                alt: false,
                shift: false,
                is_composing: false,
                in_editor: false,
            },
            ready_ctx
        ),
        Some(CommandId::LaunchEngine(WebEngine::Nosos))
    );

    // Recovery commands are enabled only during recovery; normal saves are paused during recovery.
    let recovering_ctx = CommandContext {
        is_recovering: true,
        ..ready_ctx
    };
    assert!(!is_command_enabled(CommandId::SaveCopy, recovering_ctx));
    assert!(is_command_enabled(
        CommandId::RestartSession,
        recovering_ctx
    ));
    assert!(is_command_enabled(
        CommandId::SaveRecoveryCopy,
        recovering_ctx
    ));
}

#[test]
fn language_switch_preserves_session_dirty_edits_and_landmarks() {
    let mut sup =
        SessionSupervisor::mount(InMemorySessionPort::default(), Some(Locale::Ar), &["en"]);
    let source = LocalSource::from_bytes(
        "تَقْرِير Q4 ٢٠٢٦.txt",
        b"sample",
        1_700_000_000,
        PickerMode::Input,
        false,
        64 * 1024 * 1024,
    )
    .unwrap();
    sup.enqueue_sources([source]).unwrap();
    let session_before = sup.state().session;
    sup.record_edit(b"draft text".to_vec()).unwrap();

    // Switching language mid-session must not remount or drop dirty edits.
    sup.set_locale(Locale::En);
    assert_eq!(sup.state().locale, Locale::En);
    assert_eq!(sup.state().session, session_before);
    assert_eq!(sup.state().rev, 1);
    assert!(sup.state().is_dirty());
    assert_eq!(sup.draft_bytes(), b"draft text");

    // Landmarks and toolbar order remain named and consistent across locales.
    assert_eq!(
        TOOLBAR_COMMAND_ORDER,
        [
            CommandId::OpenFile,
            CommandId::SaveCopy,
            CommandId::KeepEditing
        ]
    );
    for locale in [Locale::Ar, Locale::En] {
        for landmark in [
            Landmark::SkipLink,
            Landmark::Banner,
            Landmark::DocumentToolbar,
            Landmark::LanguageSwitcher,
            Landmark::MainWorkspace,
            Landmark::RegionalCloudRail,
            Landmark::StatusBar,
        ] {
            assert!(!landmark_accessible_name(landmark, locale).is_empty());
        }
    }

    // Dialog focus restoration restores the exact pre-modal control.
    let mut focus = FocusRestoration::new(FocusTarget::EditorSurface);
    focus.enter_modal(FocusTarget::DirtyPromptCancelButton);
    assert_eq!(focus.active(), Some(FocusTarget::DirtyPromptCancelButton));
    assert_eq!(focus.exit_modal(), Some(FocusTarget::EditorSurface));
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn shell_telemetry_redacts_filenames_urls_and_document_sentinels() {
    let dir = tempfile::tempdir().unwrap();
    let sub = maktab_telemetry::subscriber(maktab_telemetry::TelemetryConfig {
        log_dir: dir.path().to_path_buf(),
    })
    .unwrap();

    let secret_filename = "CONFIDENTIAL_تَقْرِير_SECRET_991.txt";
    let secret_body = b"TOP_SECRET_DOCUMENT_BODY_VAULT_KEY_XYZ";

    tracing::subscriber::with_default(sub, || {
        let mut sup =
            SessionSupervisor::mount(InMemorySessionPort::default(), Some(Locale::Ar), &["ar-SA"]);
        let src = LocalSource::from_bytes(
            secret_filename,
            secret_body,
            1_700_000_001,
            PickerMode::Drop,
            false,
            64 * 1024 * 1024,
        )
        .unwrap();
        sup.enqueue_sources([src]).unwrap();
        sup.set_locale(Locale::En);
    });

    let entry = std::fs::read_dir(dir.path())
        .unwrap()
        .next()
        .unwrap()
        .unwrap();
    let logs = std::fs::read_to_string(entry.path()).unwrap();

    for forbidden in [
        "CONFIDENTIAL",
        "SECRET_991",
        "تَقْرِير",
        "TOP_SECRET_DOCUMENT_BODY",
        "VAULT_KEY_XYZ",
    ] {
        assert!(!logs.contains(forbidden), "telemetry leaked `{forbidden}`");
    }
    assert!(logs.contains(r#""event":"shell.mount""#));
    assert!(logs.contains(r#""event":"file.pick""#));
    assert!(logs.contains(r#""event":"locale.change""#));
    assert!(logs.contains(r#""engine":"nosos""#));
    assert!(logs.contains(r#""picker_mode":"drop""#));
}

#[test]
fn launcher_disables_only_unsaveable_binary_drafts() {
    for (engine, name, saveable) in [
        (WebEngine::Wathaeq, "Document.pdf", false),
        (WebEngine::Shara2e7, "Deck.pptx", false),
        (WebEngine::Nosos, "Untitled.txt", true),
        (WebEngine::Jadawel, "Sheet1.csv", true),
        (WebEngine::Rosoom, "Diagram.mktb", true),
    ] {
        let mut sup = SessionSupervisor::mount(InMemorySessionPort::default(), None, &["en"]);
        sup.launch_engine(engine, name).unwrap();
        let ctx = sup.command_context(false);
        assert_eq!(
            is_command_enabled(CommandId::SaveCopy, ctx),
            saveable,
            "{name}"
        );
        assert!(is_command_enabled(CommandId::BackToLauncher, ctx));
    }
}

#[test]
fn save_requires_an_open_document_and_duplicate_ime_input_commits_once() {
    let mut sup = SessionSupervisor::mount(InMemorySessionPort::default(), None, &["ar"]);
    assert!(!is_command_enabled(
        CommandId::SaveCopy,
        sup.command_context(false)
    ));
    sup.launch_engine(WebEngine::Nosos, "Untitled.txt").unwrap();
    assert!(is_command_enabled(
        CommandId::SaveCopy,
        sup.command_context(false)
    ));
    for cmd in [
        CommandId::SaveCopy,
        CommandId::OpenFile,
        CommandId::BackToLauncher,
    ] {
        assert!(!is_command_enabled(cmd, sup.command_context(true)));
    }
    for _ in 0..2 {
        assert_eq!(sup.record_edit("تَقْرِير".as_bytes().to_vec()), Ok(1));
    }
}
