//! Bilingual RTL/LTR, mixed bidi and digit-set fixtures for sharing (S06-02).

use maktab_protocol::auth::UnixTime;
use maktab_protocol::drive::{AclEpoch, ItemId};
use maktab_protocol::sharing::{
    GateErrorCode, GrantSource, LinkAudience, PermissionsResponse, ShareRole, ShareViewResponse,
};
use maktab_web::drive::sharing::{
    audience_label, format_access_row, format_link_expiry, format_my_access,
    format_otp_attempts_left, link_view_controls, localized_gate_error, role_label, source_label,
    tiles_only_notice,
};
use maktab_web::locale::{Direction, Locale};
use uuid::Uuid;

fn has_arabic(text: &str) -> bool {
    text.chars().any(|c| ('\u{0600}'..='\u{06FF}').contains(&c))
}

#[test]
fn every_role_audience_source_and_gateway_message_exists_in_both_languages() {
    for role in ShareRole::ALL {
        assert!(has_arabic(role_label(*role, Locale::Ar)));
        assert!(role_label(*role, Locale::En).is_ascii());
        assert!(!role_label(*role, Locale::En).is_empty());
    }
    assert_eq!(role_label(ShareRole::Viewer, Locale::Ar), "مُطّلع");
    assert_eq!(role_label(ShareRole::Editor, Locale::En), "Editor");
    for audience in LinkAudience::ALL {
        assert!(has_arabic(audience_label(*audience, Locale::Ar)));
        assert!(audience_label(*audience, Locale::En).is_ascii());
    }
    assert_eq!(
        audience_label(LinkAudience::Anyone, Locale::Ar),
        "أي شخص لديه الرابط"
    );
    assert_eq!(
        audience_label(LinkAudience::Anyone, Locale::En),
        "Anyone with the link"
    );
    for source in GrantSource::ALL {
        assert!(has_arabic(source_label(*source, Locale::Ar)));
        assert!(source_label(*source, Locale::En).is_ascii());
    }
    for code in GateErrorCode::ALL {
        let ar = localized_gate_error(*code, Locale::Ar);
        let en = localized_gate_error(*code, Locale::En);
        assert!(has_arabic(ar));
        assert!(en.is_ascii() && !en.is_empty());
    }
    // Invalid, expired and revoked links are one message that reveals nothing.
    assert_eq!(
        localized_gate_error(GateErrorCode::NotFound, Locale::Ar),
        "هذا الرابط غير متاح."
    );
    assert_eq!(
        localized_gate_error(GateErrorCode::NotFound, Locale::En),
        "This link is not available."
    );
}

#[test]
fn access_rows_isolate_mixed_direction_names_and_read_well_aloud() {
    let name = "سارة Al-Harbi \u{202E}nimda";
    let ar = format_access_row(name, ShareRole::Commenter, true, Locale::Ar);
    assert_eq!(ar.direction, Direction::Rtl);
    assert!(ar.isolated_name.starts_with('\u{2068}'));
    assert!(ar.isolated_name.ends_with('\u{2069}'));
    assert!(!ar.isolated_name.contains('\u{202E}'));
    assert_eq!(ar.role_label, "مُعلّق");
    assert_eq!(ar.signer_badge, Some("مُوقّع"));
    assert!(ar.aria_label.ends_with("مُعلّق · مُوقّع"));

    let en = format_access_row(name, ShareRole::Commenter, false, Locale::En);
    assert_eq!(en.direction, Direction::Ltr);
    assert_eq!(en.role_label, "Commenter");
    assert_eq!(en.signer_badge, None);
    assert!(en.aria_label.ends_with("· Commenter"));

    let permissions = PermissionsResponse {
        role: ShareRole::Editor,
        signer: false,
        source: GrantSource::Inherited,
        source_item: Some(ItemId(Uuid::from_u128(7))),
        epoch: AclEpoch(3),
    };
    assert_eq!(
        format_my_access(&permissions, Locale::Ar),
        "صلاحيتك: مُحرّر (موروثة من مجلد أعلى)"
    );
    assert_eq!(
        format_my_access(&permissions, Locale::En),
        "Your access: Editor (Inherited from a parent folder)"
    );
}

#[test]
fn expiry_and_attempt_counters_use_the_locale_digit_set() {
    let now = UnixTime(1_800_000_000);
    let in_secs = |secs: u64| UnixTime(now.secs() + secs);
    assert_eq!(
        format_link_expiry(in_secs(3 * 86_400), now, Locale::Ar),
        "ينتهي الرابط خلال ٣ يومًا"
    );
    assert_eq!(
        format_link_expiry(in_secs(3 * 86_400), now, Locale::En),
        "Link expires in 3 days"
    );
    assert_eq!(
        format_link_expiry(in_secs(5 * 3_600 + 1), now, Locale::Ar),
        "ينتهي الرابط خلال ٦ ساعة"
    );
    assert_eq!(
        format_link_expiry(in_secs(15 * 60), now, Locale::En),
        "Link expires in 15 minutes"
    );
    assert_eq!(
        format_link_expiry(in_secs(1), now, Locale::Ar),
        "ينتهي الرابط خلال ١ دقيقة"
    );
    assert_eq!(
        format_link_expiry(now, now, Locale::Ar),
        "انتهت صلاحية الرابط"
    );
    assert_eq!(
        format_link_expiry(now, in_secs(9), Locale::En),
        "Link expired"
    );

    assert_eq!(
        format_otp_attempts_left(0, Locale::Ar),
        "المحاولات المتبقية: ٥"
    );
    assert_eq!(format_otp_attempts_left(2, Locale::En), "Attempts left: 3");
    assert_eq!(format_otp_attempts_left(9, Locale::En), "Attempts left: 0");
}

#[test]
fn a_tiles_only_page_offers_no_full_fidelity_control() {
    let view = |role, tiles_only| ShareViewResponse {
        item_id: ItemId(Uuid::from_u128(1)),
        role,
        tiles_only,
        expires_at: UnixTime(1_800_000_900),
    };
    let tiles = link_view_controls(&view(ShareRole::Viewer, true));
    assert!(
        !(tiles.comment
            || tiles.edit
            || tiles.download
            || tiles.print
            || tiles.copy
            || tiles.export)
    );
    assert!(tiles.suppress_print_styles);

    let viewer = link_view_controls(&view(ShareRole::Viewer, false));
    assert!(viewer.download && viewer.print && viewer.copy && viewer.export);
    assert!(!viewer.comment && !viewer.edit && !viewer.suppress_print_styles);
    let commenter = link_view_controls(&view(ShareRole::Commenter, false));
    assert!(commenter.comment && !commenter.edit);
    let editor = link_view_controls(&view(ShareRole::Editor, false));
    assert!(editor.comment && editor.edit);

    assert!(has_arabic(tiles_only_notice(Locale::Ar)));
    assert!(tiles_only_notice(Locale::En).is_ascii());
}
