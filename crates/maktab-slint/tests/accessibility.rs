#![cfg(feature = "fixtures")]
use i_slint_backend_testing::ElementHandle;
use slint::ComponentHandle;
slint::include_modules!();

#[test]
fn accessible_names_and_actions() {
    i_slint_backend_testing::init_no_event_loop();
    let window = Host::new().unwrap();
    window.show().unwrap();
    window.invoke_focus_status();
    window
        .window()
        .dispatch_event(slint::platform::WindowEvent::KeyPressed { text: " ".into() });
    window
        .window()
        .dispatch_event(slint::platform::WindowEvent::KeyReleased { text: " ".into() });
    assert_eq!(window.get_inspections(), 1);
    let mixed = "مُحَمَّد ١٢٣ ABC-42 ".repeat(15);
    window.set_long_name(mixed.as_str().into());
    for arabic in [false, true] {
        for theme in [
            CloudTheme::Light,
            CloudTheme::Dark,
            CloudTheme::HighContrast,
        ] {
            for scale in [1., 2.] {
                window.invoke_configure(arabic, theme, scale);
                slint::platform::update_timers_and_animations();
                for (phase, en, ar) in [
                    (Phase::Saved, "Saved on this device", "محفوظ على هذا الجهاز"),
                    (Phase::Synced, "Synced", "تمّت المزامنة"),
                    (Phase::Recovery, "Recovery needed", "يلزم الاسترداد"),
                    (Phase::Offline, "Offline", "غير متصل"),
                    (Phase::Locked, "Locked", "مقفل"),
                    (Phase::Syncing, "Syncing", "جارٍ التزامن"),
                    (Phase::Dirty, "Unsaved changes", "تغييرات غير محفوظة"),
                ] {
                    window.set_phase(phase);
                    assert!(ElementHandle::find_by_accessible_label(
                        &window,
                        if arabic { ar } else { en }
                    )
                    .next()
                    .is_some());
                }
                let mut missing = vec![
                    ("Sign in", "تسجيل الدخول"),
                    ("Share", "مشاركة"),
                    ("No comments", "لا تعليقات"),
                    ("Compare inline", "مقارنة مضمّنة"),
                    ("Request electronic acceptance", "طلب قبول إلكتروني"),
                    ("More 2", "المزيد 2"),
                    (mixed.as_str(), mixed.as_str()),
                ];
                if option_env!("MAKTAB_HOST") == Some("wathaeq") {
                    missing.push((
                        "Signature verification unavailable",
                        "التحقق من التوقيع غير متاح",
                    ));
                }
                // Slint's testing backend visits only items intersecting the clip.
                // Search every visible section, including the final partial page.
                for page in 0.. {
                    let more = window.invoke_show_page(page);
                    slint::platform::update_timers_and_animations();
                    missing.retain(|&(en, ar)| {
                        ElementHandle::find_by_accessible_label(
                            &window,
                            if arabic { ar } else { en },
                        )
                        .next()
                        .is_none()
                    });
                    if !more || missing.is_empty() {
                        break;
                    }
                }
                assert!(
                    missing.is_empty(),
                    "missing labels at scale {scale}, arabic={arabic}: {missing:?}"
                );
                window.invoke_show_page(0);
                slint::platform::update_timers_and_animations();
                let before = window.get_inspections();
                let mut found = false;
                for action in ElementHandle::find_by_accessible_label(
                    &window,
                    if arabic {
                        "قيد الانتظار 2"
                    } else {
                        "Pending 2"
                    },
                ) {
                    action.invoke_accessible_default_action();
                    if window.get_inspections() > before {
                        found = true;
                        break;
                    }
                }
                assert!(found);
            }
        }
    }
}
