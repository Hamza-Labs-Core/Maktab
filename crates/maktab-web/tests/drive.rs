//! Bilingual RTL/LTR, mixed bidi, digit set and accessibility fixtures for Drive (S06-01).

use maktab_protocol::auth::UnixTime;
use maktab_protocol::drive::{
    AccessBoundary, Deadline, DocEpoch, DriveErrorCode, DriveItemSummary, ItemId, ItemKind,
    QuotaSummary, Revision,
};
use maktab_protocol::ActorId;
use maktab_web::drive::{
    format_drive_row, format_quota_summary, format_trash_days_remaining, localized_drive_error,
};
use maktab_web::locale::{verify_locale_key_parity, Direction, Locale, LocaleStrings};
use uuid::Uuid;

#[test]
fn drive_bilingual_rtl_ltr_bidi_digits_and_badges() {
    verify_locale_key_parity().expect("ar.json and en.json must stay in parity");
    let ar = LocaleStrings::load(Locale::Ar);
    let en = LocaleStrings::load(Locale::En);
    assert_eq!(ar.drive_title, "الملفات");
    assert_eq!(en.drive_title, "Drive");
    assert_eq!(ar.drive_trash_title, "سلة المحذوفات");
    assert_eq!(en.drive_trash_title, "Trash");

    let item = DriveItemSummary {
        item_id: ItemId(Uuid::from_u128(1)),
        parent_id: Some(ItemId(Uuid::from_u128(0))),
        kind: ItemKind::Nosos,
        name: String::from("عقد إيجار Q4 ٢٠٢٦ \u{202E}exe.docx"),
        owner_id: ActorId(Uuid::from_u128(2)),
        boundary: AccessBoundary::Inherit,
        vault: true,
        head_id: None,
        doc_epoch: DocEpoch(1),
        revision: Revision(1),
        trashed_at: None,
        purge_after: None,
        legal_hold: true,
    };

    let row_ar = format_drive_row(&item, Locale::Ar);
    assert_eq!(row_ar.direction, Direction::Rtl);
    assert!(row_ar.isolated_name.starts_with('\u{2068}'));
    assert!(row_ar.isolated_name.ends_with('\u{2069}'));
    assert!(!row_ar.isolated_name.contains('\u{202E}'));
    assert_eq!(row_ar.vault_badge.as_deref(), Some("خزنة خاصة"));
    assert_eq!(row_ar.hold_badge.as_deref(), Some("حفظ قانوني"));
    assert!(row_ar.aria_label.contains("خزنة خاصة"));
    assert!(row_ar.aria_label.contains("حفظ قانوني"));

    let row_en = format_drive_row(&item, Locale::En);
    assert_eq!(row_en.direction, Direction::Ltr);
    assert_eq!(row_en.vault_badge.as_deref(), Some("Private Vault"));
    assert_eq!(row_en.hold_badge.as_deref(), Some("Legal hold"));

    let quota = QuotaSummary::new(100, 45, 10, 4);
    assert_eq!(format_quota_summary(&quota, Locale::Ar), "سعة التخزين: 45٪");
    assert_eq!(
        format_quota_summary(&quota, Locale::En),
        "Storage quota: 45%"
    );

    let t0 = UnixTime(1_700_000_000);
    let deadline = Deadline::from_trashed_at(t0);
    assert_eq!(
        format_trash_days_remaining(deadline, t0, Locale::Ar),
        "متبقي 30 يومًا للاستعادة"
    );
    assert_eq!(
        format_trash_days_remaining(deadline, t0, Locale::En),
        "30 days left to restore"
    );

    for code in DriveErrorCode::ALL {
        assert!(!localized_drive_error(*code, Locale::Ar).is_empty());
        assert!(!localized_drive_error(*code, Locale::En).is_empty());
    }
}
