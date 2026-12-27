use super::*;

#[test]
fn scheduler_obeys_account_and_preference_and_manual_retry_is_bilingual() {
    i_slint_backend_testing::init_no_event_loop();
    let dir = tempfile::tempdir().unwrap();
    let ui = Hub::new().unwrap();
    let settings = HubSettings::new().unwrap();
    let pref = dir.path().join("automatic");
    let config = UpdateConfig::with_dirs(
        APP,
        "مكتب",
        "1.0.0",
        "https://example.org/release.json",
        [0; 32],
        dir.path().join("app"),
        dir.path().join("stage"),
    );
    let host = Rc::new(Host::new(&ui, pref.clone(), Connection::Offline));
    let updates = Updates::new(host.clone(), Some(config));
    updates.bind_settings(&settings);
    assert!(settings.get_show_updates());
    assert!(!ui.get_banner_shown());
    settings.invoke_toggle_automatic_updates(false);
    assert!(!automatic(&pref));
    assert!(!settings.get_automatic_updates());
    assert_eq!(host.connection(), Connection::Offline);
    settings.invoke_toggle_automatic_updates(true);
    assert!(automatic(&pref));
    *host.network.lock().unwrap() = Connection::Metered;
    assert_eq!(host.connection(), Connection::Offline);
    ui.set_connected(true);
    assert_eq!(host.connection(), Connection::Metered);
    settings.invoke_toggle_automatic_updates(false);
    assert_eq!(host.connection(), Connection::Offline);
    *host.network.lock().unwrap() = Connection::Offline;
    settings.invoke_toggle_automatic_updates(true);
    let before = host.checks.get();
    updates.controller.as_ref().unwrap().poll();
    assert_eq!(host.checks.get(), before + 1);
    assert!(!ui.get_banner_shown());
    updates.controller.as_ref().unwrap().poll();
    assert_eq!(host.checks.get(), before + 1);
    settings.invoke_check_updates();
    assert_eq!(settings.get_update_phase(), UpdatePhase::Failed);
    assert!(ui.get_banner_shown());
    let english = ui.get_banner_message();
    assert_eq!(settings.get_update_message(), english);
    ui.invoke_dismiss_update();
    assert!(!ui.get_banner_shown());
    ui.invoke_configure(true, 1.);
    ui.invoke_check_for_updates();
    assert!(ui.global::<Tokens>().get_rtl());
    assert_ne!(ui.get_banner_message(), english);
    assert_eq!(ui.get_banner_message(), settings.get_update_message());
    host.render(UpdateView {
        phase: Phase::Available,
        message: "يتوفر تحديث".into(),
        version: "2.0.0".into(),
        busy: false,
        installing: false,
        can_cancel: false,
    });
    assert_eq!(settings.get_available_version(), "2.0.0");
    assert_eq!(ui.get_update_phase(), UpdatePhase::Available);
    assert!(ui.get_banner_shown());
}

#[test]
fn preferences_fail_closed_on_corruption() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("automatic");
    assert!(automatic(&path));
    std::fs::write(&path, "invalid").unwrap();
    assert!(!automatic(&path));
}

#[test]
fn signed_background_check_pauses_then_manual_check_stages_and_reveals() {
    use std::io::{BufRead, BufReader, Write};
    use std::time::{Duration, Instant};
    // Disposable test key. The signed payload is the four bytes "real".
    const PUBLIC: &str = "a5814d673c72018cf2dc6eb030b31775d810d2fc1f3a069c9de11bec35ab7054";
    const FEED: &str = r#"{"body":"{\"version\":\"2.0.0\",\"published\":1760000000,\"assets\":{\"windows-x64\":{\"size\":4,\"sha256\":\"aa33996d60e89311b4d1a920dae03c6d7fa3ae1956c52662e273aad4683e577f\"}}}","signature":"765c609b79df5a645a4122054dd6aadda921c508d3252c5a4a3f3fbd9c9de32ebca0cd0e1ac63895280b45570a28f2338b709643c8e6e8a31391699171eca801"}"#;
    i_slint_backend_testing::init_no_event_loop();
    let ui = Hub::new().unwrap();
    ui.set_connected(true);
    let settings = HubSettings::new().unwrap();
    let socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", socket.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        for body in [FEED, FEED, "real"] {
            let (mut stream, _) = socket.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            for line in BufReader::new(&stream).lines() {
                if line.unwrap().is_empty() {
                    break;
                }
            }
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
    });
    let dir = tempfile::tempdir().unwrap();
    let mut config = UpdateConfig::with_dirs(
        APP,
        "مكتب",
        "1.0.0",
        format!("{base}/release.json"),
        update::decode_hex(PUBLIC).unwrap(),
        dir.path().join("app"),
        dir.path().join("stage"),
    );
    config.target = "windows-x64".into();
    config.download_base_url = Some(base);
    config.set_allow_insecure_loopback_for_tests(true);
    let host = Rc::new(Host::new(
        &ui,
        dir.path().join("automatic"),
        Connection::Metered,
    ));
    let updates = Updates::new(host, Some(config));
    updates.bind_settings(&settings);
    let poll_until = |phase| {
        let until = Instant::now() + Duration::from_secs(10);
        while ui.get_update_phase() != phase {
            assert!(Instant::now() < until, "{}", ui.get_banner_message());
            updates.controller.as_ref().unwrap().poll();
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    poll_until(UpdatePhase::Paused);
    assert!(ui.get_banner_shown());
    settings.invoke_check_updates();
    assert!(settings.get_update_busy());
    poll_until(UpdatePhase::Available);
    server.join().unwrap();
    assert_eq!(settings.get_available_version(), "2.0.0");
    ui.invoke_dismiss_update();
    assert!(!ui.get_banner_shown());
    ui.invoke_check_for_updates();
    assert_eq!(ui.get_update_phase(), UpdatePhase::Available);
}

#[test]
fn native_package_leaves_installation_to_its_provider() {
    i_slint_backend_testing::init_no_event_loop();
    let ui = Hub::new().unwrap();
    let settings = HubSettings::new().unwrap();
    let updates = Updates::new(
        Rc::new(Host::new(&ui, PathBuf::new(), Connection::Offline)),
        None,
    );
    updates.bind_settings(&settings);
    assert!(!settings.get_managed());
    assert!(settings.get_update_busy());
    assert!(!settings.get_update_message().is_empty());
    settings.invoke_check_updates();
    assert!(!ui.get_banner_shown());
}
