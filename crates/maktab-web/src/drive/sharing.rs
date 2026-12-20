//! Bilingual sharing presentation helpers (S06-02): role and audience labels, access rows,
//! link expiry and one-time-code countdowns, gateway messages and the controls a link
//! session may show.

use crate::locale::{format_localized_count, isolate_bidi_text, Direction, Locale};
use maktab_protocol::auth::UnixTime;
use maktab_protocol::sharing::{
    GateErrorCode, GrantSource, LinkAudience, PermissionsResponse, ShareRole, ShareViewResponse,
    OTP_MAX_ATTEMPTS,
};

/// Localized role name.
pub const fn role_label(role: ShareRole, locale: Locale) -> &'static str {
    match locale {
        Locale::Ar => role.label_ar(),
        Locale::En => role.label_en(),
    }
}

/// Localized link audience name.
pub const fn audience_label(audience: LinkAudience, locale: Locale) -> &'static str {
    match locale {
        Locale::Ar => audience.label_ar(),
        Locale::En => audience.label_en(),
    }
}

/// Localized, user-safe gateway message. Invalid, expired and revoked links share one.
pub const fn localized_gate_error(code: GateErrorCode, locale: Locale) -> &'static str {
    match locale {
        Locale::Ar => code.message_ar(),
        Locale::En => code.message_en(),
    }
}

/// Where a role comes from, for the access panel.
pub const fn source_label(source: GrantSource, locale: Locale) -> &'static str {
    match (locale, source) {
        (Locale::Ar, GrantSource::None) => "بلا صلاحية",
        (Locale::Ar, GrantSource::Owner) => "مالك العنصر",
        (Locale::Ar, GrantSource::InheritedOwner) => "مالك مجلد أعلى",
        (Locale::Ar, GrantSource::Direct) => "صلاحية مباشرة",
        (Locale::Ar, GrantSource::Inherited) => "موروثة من مجلد أعلى",
        (Locale::Ar, GrantSource::Link) => "عبر رابط مشاركة",
        (Locale::En, GrantSource::None) => "No access",
        (Locale::En, GrantSource::Owner) => "Owner of this item",
        (Locale::En, GrantSource::InheritedOwner) => "Owner of a parent folder",
        (Locale::En, GrantSource::Direct) => "Shared directly",
        (Locale::En, GrantSource::Inherited) => "Inherited from a parent folder",
        (Locale::En, GrantSource::Link) => "Through a share link",
    }
}

/// One row of the access panel.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AccessRowView {
    pub direction: Direction,
    pub isolated_name: String,
    pub role_label: &'static str,
    pub signer_badge: Option<&'static str>,
    pub aria_label: String,
}

/// Build a bidi-safe, screen-reader-ready access row for a person or group.
pub fn format_access_row(
    display_name: &str,
    role: ShareRole,
    signer: bool,
    locale: Locale,
) -> AccessRowView {
    let isolated_name = isolate_bidi_text(display_name);
    let role_label = role_label(role, locale);
    let signer_badge = signer.then_some(match locale {
        Locale::Ar => "مُوقّع",
        Locale::En => "Signer",
    });
    let mut aria_label = format!("{isolated_name} · {role_label}");
    if let Some(badge) = signer_badge {
        aria_label.push_str(" · ");
        aria_label.push_str(badge);
    }
    AccessRowView {
        direction: locale.dir(),
        isolated_name,
        role_label,
        signer_badge,
        aria_label,
    }
}

/// "Your access" summary line for `GET I/permissions`.
pub fn format_my_access(permissions: &PermissionsResponse, locale: Locale) -> String {
    let role = role_label(permissions.role, locale);
    let source = source_label(permissions.source, locale);
    match locale {
        Locale::Ar => format!("صلاحيتك: {role} ({source})"),
        Locale::En => format!("Your access: {role} ({source})"),
    }
}

/// Time left before a link expires, in whole days, hours or minutes, rounded up.
pub fn format_link_expiry(expires_at: UnixTime, now: UnixTime, locale: Locale) -> String {
    let left = expires_at.secs().saturating_sub(now.secs());
    if left == 0 {
        return String::from(match locale {
            Locale::Ar => "انتهت صلاحية الرابط",
            Locale::En => "Link expired",
        });
    }
    let (count, unit_ar, unit_en) = if left > 86_400 {
        (left.div_ceil(86_400), "يومًا", "days")
    } else if left > 3_600 {
        (left.div_ceil(3_600), "ساعة", "hours")
    } else {
        (left.div_ceil(60), "دقيقة", "minutes")
    };
    let digits = format_localized_count(locale, usize::try_from(count).unwrap_or(usize::MAX));
    match locale {
        Locale::Ar => format!("ينتهي الرابط خلال {digits} {unit_ar}"),
        Locale::En => format!("Link expires in {digits} {unit_en}"),
    }
}

/// Attempts left for a one-time code after `failed` wrong entries.
pub fn format_otp_attempts_left(failed: u32, locale: Locale) -> String {
    let left = OTP_MAX_ATTEMPTS.saturating_sub(failed);
    let digits = format_localized_count(locale, usize::try_from(left).unwrap_or(0));
    match locale {
        Locale::Ar => format!("المحاولات المتبقية: {digits}"),
        Locale::En => format!("Attempts left: {digits}"),
    }
}

/// Controls a link session shows. The server decides every action again; these only keep
/// the page from offering what it would refuse.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LinkViewControls {
    pub comment: bool,
    pub edit: bool,
    pub download: bool,
    pub print: bool,
    pub copy: bool,
    pub export: bool,
    /// Print styles are disabled and the page is marked `noprint`.
    pub suppress_print_styles: bool,
}

/// Controls for a gateway session. A tiles-only session shows none of them.
pub fn link_view_controls(view: &ShareViewResponse) -> LinkViewControls {
    let full = !view.tiles_only;
    LinkViewControls {
        comment: full && view.role >= ShareRole::Commenter,
        edit: full && view.role >= ShareRole::Editor,
        download: full,
        print: full,
        copy: full,
        export: full,
        suppress_print_styles: view.tiles_only,
    }
}

/// Notice shown on a tiles-only page.
pub const fn tiles_only_notice(locale: Locale) -> &'static str {
    match locale {
        Locale::Ar => "عرض فقط: التنزيل والطباعة والنسخ معطّلة، والصفحات تحمل علامة مائية.",
        Locale::En => "View only: download, print and copy are off, and pages are watermarked.",
    }
}
