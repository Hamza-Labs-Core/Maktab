//! Bilingual RTL/LTR Maktab Drive presentation helpers and accessibility contracts (S06-01).
//!
//! Renders mixed-direction Arabic/English folder and document names with Unicode bidi
//! isolation, formats quota counters and 30-day Trash countdowns in Arabic-Indic or ASCII
//! digits, and maps Drive error codes to localized messages.

pub mod agents;
pub mod history;
pub mod sharing;

use crate::locale::{format_localized_count, isolate_bidi_text, Direction, Locale, LocaleStrings};
use maktab_protocol::auth::UnixTime;
use maktab_protocol::drive::{Deadline, DriveErrorCode, DriveItemSummary, QuotaSummary};

/// Localized accessible description of a Drive item for tree/list rows and screen readers.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DriveRowView {
    pub direction: Direction,
    pub isolated_name: String,
    pub aria_label: String,
    pub vault_badge: Option<String>,
    pub hold_badge: Option<String>,
}

/// Build a bidi-safe, screen-reader-ready row descriptor for a Drive item.
pub fn format_drive_row(item: &DriveItemSummary, locale: Locale) -> DriveRowView {
    let strings = LocaleStrings::load(locale);
    let isolated_name = isolate_bidi_text(&item.name);
    let vault_badge = item.vault.then(|| strings.drive_vault_badge.clone());
    let hold_badge = item
        .legal_hold
        .then(|| strings.drive_legal_hold_badge.clone());
    let mut aria = isolated_name.clone();
    if let Some(ref badge) = vault_badge {
        aria.push_str(" · ");
        aria.push_str(badge);
    }
    if let Some(ref badge) = hold_badge {
        aria.push_str(" · ");
        aria.push_str(badge);
    }
    DriveRowView {
        direction: locale.dir(),
        isolated_name,
        aria_label: aria,
        vault_badge,
        hold_badge,
    }
}

/// Format workspace quota percentage and usage summary with locale-appropriate digits.
pub fn format_quota_summary(quota: &QuotaSummary, locale: Locale) -> String {
    let strings = LocaleStrings::load(locale);
    let used_pct = quota
        .used_bytes
        .saturating_mul(100)
        .checked_div(quota.quota_bytes)
        .unwrap_or(0)
        .min(100) as usize;
    let pct_str = format_localized_count(locale, used_pct);
    match locale {
        Locale::Ar => format!("{}: {pct_str}٪", strings.drive_quota_label),
        Locale::En => format!("{}: {pct_str}%", strings.drive_quota_label),
    }
}

/// Format remaining Trash recovery days before the 720-hour (30-day) deadline.
pub fn format_trash_days_remaining(deadline: Deadline, now: UnixTime, locale: Locale) -> String {
    let remaining_secs = deadline.unix_time().secs().saturating_sub(now.secs());
    let remaining_days = remaining_secs.div_ceil(86_400) as usize;
    let digits = format_localized_count(locale, remaining_days);
    match locale {
        Locale::Ar => format!("متبقي {digits} يومًا للاستعادة"),
        Locale::En => format!("{digits} days left to restore"),
    }
}

/// Return the localized user-safe message for a Drive error code.
pub const fn localized_drive_error(code: DriveErrorCode, locale: Locale) -> &'static str {
    match locale {
        Locale::Ar => code.message_ar(),
        Locale::En => code.message_en(),
    }
}
