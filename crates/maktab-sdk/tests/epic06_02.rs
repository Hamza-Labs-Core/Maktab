//! S06-02 SDK fixtures: share URL parsing, gateway steps in both languages and the
//! controls a link session may offer.

use maktab_protocol::auth::UnixTime;
use maktab_protocol::drive::ItemId;
use maktab_protocol::sharing::{GateErrorCode, ShareRole, ShareViewResponse};
use maktab_sdk::sharing::{is_complete_code, GateStep, LinkControls, ShareEntry};
use uuid::Uuid;

// 32 zero bytes in canonical unpadded base64url.
const SECRET: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

#[test]
fn only_a_canonical_regional_share_url_is_accepted_and_the_secret_never_formats() {
    let url = format!("https://eu.maktab.example/s/{SECRET}");
    let entry = ShareEntry::parse(&url).expect("canonical share url");
    assert_eq!(entry.origin(), "https://eu.maktab.example");
    assert_eq!(entry.expose_secret(), SECRET);
    assert_eq!(entry.stripped_url(), "https://eu.maktab.example/s/");
    let shown = format!("{entry:?}");
    assert!(shown.contains("[REDACTED]"));
    assert!(!shown.contains(SECRET));

    let rejected = [
        format!("http://eu.maktab.example/s/{SECRET}"),
        format!("https://eu.maktab.example/s/{SECRET}?next=1"),
        format!("https://eu.maktab.example/s/{SECRET}#frag"),
        format!("https://eu.maktab.example/s/{SECRET}/more"),
        format!("https://eu.maktab.example/x/s/{SECRET}"),
        format!("https://eu.maktab.example/S/{SECRET}"),
        format!("https://user@eu.maktab.example/s/{SECRET}"),
        format!("https://EU.maktab.example/s/{SECRET}"),
        format!("https://localhost/s/{SECRET}"),
        format!("https://eu.maktab.example./s/{SECRET}"),
        format!("https:///s/{SECRET}"),
        // Non-canonical secrets: short, padded, wrong alphabet, trailing bits set.
        format!("https://eu.maktab.example/s/{}", &SECRET[1..]),
        format!("https://eu.maktab.example/s/{SECRET}="),
        format!("https://eu.maktab.example/s/{}+", &SECRET[1..]),
        format!("https://eu.maktab.example/s/{}B", &SECRET[1..]),
        String::from("https://eu.maktab.example/s/"),
        String::new(),
    ];
    for url in &rejected {
        assert!(ShareEntry::parse(url).is_none());
    }
}

#[test]
fn every_gateway_error_maps_to_one_step_with_arabic_and_english_text() {
    let step = |code: GateErrorCode, retry| GateStep::after(&code.to_api_error(retry));
    assert_eq!(step(GateErrorCode::NotFound, None), GateStep::Unavailable);
    assert_eq!(
        step(GateErrorCode::PasscodeRequired, None),
        GateStep::EnterPasscode
    );
    assert_eq!(step(GateErrorCode::OtpRequired, None), GateStep::EnterCode);
    assert_eq!(
        step(GateErrorCode::OtpRejected, None),
        GateStep::RequestNewCode
    );
    assert_eq!(step(GateErrorCode::SignInRequired, None), GateStep::SignIn);
    assert_eq!(step(GateErrorCode::Forbidden, None), GateStep::NotAllowed);
    assert_eq!(step(GateErrorCode::InvalidInput, None), GateStep::FixInput);
    assert_eq!(
        step(GateErrorCode::RateLimited, Some(30)),
        GateStep::Wait(30)
    );
    assert_eq!(step(GateErrorCode::RateLimited, None), GateStep::Wait(1));
    assert_eq!(step(GateErrorCode::Unavailable, None), GateStep::TryLater);

    for code in GateErrorCode::ALL {
        let error = code.to_api_error(None);
        assert!(error
            .message_ar
            .chars()
            .any(|c| ('\u{0600}'..='\u{06FF}').contains(&c)));
        assert!(error.message_en.is_ascii() && !error.message_en.is_empty());
        // The wire form is the stable code, the same in both languages.
        assert_eq!(GateErrorCode::from_code(code.as_str()), Some(*code));
    }
}

#[test]
fn one_time_codes_are_eight_ascii_digits() {
    assert!(is_complete_code("01234567"));
    for input in [
        "",
        "1234567",
        "123456789",
        "1234 567",
        "١٢٣٤٥٦٧٨",
        "1234567a",
    ] {
        assert!(!is_complete_code(input));
    }
}

#[test]
fn link_sessions_offer_only_what_their_role_and_mode_allow() {
    let view = |role, tiles_only| ShareViewResponse {
        item_id: ItemId(Uuid::from_u128(1)),
        role,
        tiles_only,
        expires_at: UnixTime(1_800_000_900),
    };
    let tiles = LinkControls::for_view(&view(ShareRole::Viewer, true));
    assert_eq!(
        tiles,
        LinkControls {
            comment: false,
            edit: false,
            download: false,
            print: false,
            copy: false,
            export: false,
            offline_sync: false,
            history: false,
        }
    );
    let viewer = LinkControls::for_view(&view(ShareRole::Viewer, false));
    assert!(viewer.download && viewer.print && viewer.copy && viewer.export);
    assert!(!viewer.comment && !viewer.edit);
    let editor = LinkControls::for_view(&view(ShareRole::Editor, false));
    assert!(editor.comment && editor.edit);
    // History and offline sync are never offered under a link, whatever the role.
    assert!(!editor.history && !editor.offline_sync);
}
