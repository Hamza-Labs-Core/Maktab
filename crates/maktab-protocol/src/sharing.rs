//! Shared Maktab sharing wire types: effective permissions, invitations, share links and
//! the regional `/s/:token` gateway (S06-02).
//!
//! Share capabilities, invite secrets, passcodes, one-time codes and mailbox addresses are
//! request inputs only. They never appear in `Debug` output, error bodies or diagnostics.

use crate::auth::UnixTime;
use crate::drive::{AccessBoundary, AclEpoch, ItemId};
use crate::ActorId;
use alloc::string::String;
use core::fmt;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// One-time code lifetime: `min(now + 10 minutes, link expiry)`.
pub const OTP_TTL_SECS: u64 = 10 * 60;

/// Failed one-time code attempts after which a challenge is locked.
pub const OTP_MAX_ATTEMPTS: u32 = 5;

/// Number of decimal digits in a one-time code.
pub const OTP_DIGITS: usize = 8;

/// Gateway session lifetime: `min(15 minutes, link expiry)`.
pub const LINK_SESSION_TTL_SECS: u64 = 15 * 60;

/// Raw share and invite secrets are 32 CSPRNG bytes.
pub const SHARE_TOKEN_BYTES: usize = 32;

/// Canonical unpadded base64url length of a 32-byte secret.
pub const SHARE_TOKEN_CHARS: usize = 43;

/// Longest accepted link passcode, in bytes.
pub const MAX_PASSCODE_BYTES: usize = 128;

/// Longest accepted mailbox address, in bytes.
pub const MAX_EMAIL_BYTES: usize = 254;

const REDACTED: &str = "[REDACTED]";

macro_rules! share_ids {
    ($($name:ident),+ $(,)?) => {$(
        #[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub Uuid);
    )+};
}

share_ids!(GroupId, InviteId, LinkId, ChallengeId);

macro_rules! share_codes {
    (
        $(#[$meta:meta])*
        pub enum $name:ident { $($(#[$vmeta:meta])* $variant:ident => $code:literal),+ $(,)? }
    ) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
        pub enum $name {
            $($(#[$vmeta])* #[serde(rename = $code)] $variant,)+
        }

        impl $name {
            pub const ALL: &'static [Self] = &[$(Self::$variant),+];

            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $code,)+
                }
            }

            pub fn from_code(code: &str) -> Option<Self> {
                match code {
                    $($code => Some(Self::$variant),)+
                    _ => None,
                }
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.as_str())
            }
        }
    };
}

share_codes! {
    /// Effective Drive role. Declaration order is the privilege order: `None < Viewer <
    /// Commenter < Editor < Owner`. Signing authority is a separate flag, never a role.
    pub enum ShareRole {
        None => "none",
        Viewer => "viewer",
        Commenter => "commenter",
        Editor => "editor",
        Owner => "owner",
    }
}

impl ShareRole {
    /// Stored `smallint` rank: 0 none, 1 Viewer, 2 Commenter, 3 Editor, 4 Owner.
    pub const fn rank(self) -> i16 {
        match self {
            Self::None => 0,
            Self::Viewer => 1,
            Self::Commenter => 2,
            Self::Editor => 3,
            Self::Owner => 4,
        }
    }

    pub const fn from_rank(rank: i16) -> Option<Self> {
        match rank {
            0 => Some(Self::None),
            1 => Some(Self::Viewer),
            2 => Some(Self::Commenter),
            3 => Some(Self::Editor),
            4 => Some(Self::Owner),
            _ => None,
        }
    }

    /// Roles a grant, invite or link may carry (Owner is never granted, only transferred).
    pub const fn is_grantable(self) -> bool {
        !matches!(self, Self::Owner)
    }

    pub const fn label_en(self) -> &'static str {
        match self {
            Self::None => "No access",
            Self::Viewer => "Viewer",
            Self::Commenter => "Commenter",
            Self::Editor => "Editor",
            Self::Owner => "Owner",
        }
    }

    pub const fn label_ar(self) -> &'static str {
        match self {
            Self::None => "بلا صلاحية",
            Self::Viewer => "مُطّلع",
            Self::Commenter => "مُعلّق",
            Self::Editor => "مُحرّر",
            Self::Owner => "مالك",
        }
    }
}

share_codes! {
    /// `acl_entries.subject_kind`.
    pub enum SubjectKind {
        User => "user",
        Group => "group",
        Workspace => "workspace",
    }
}

share_codes! {
    /// `share_links.audience`.
    pub enum LinkAudience {
        Restricted => "restricted",
        Workspace => "workspace",
        Anyone => "anyone",
    }
}

impl LinkAudience {
    pub const fn label_en(self) -> &'static str {
        match self {
            Self::Restricted => "Only people with access",
            Self::Workspace => "Workspace members",
            Self::Anyone => "Anyone with the link",
        }
    }

    pub const fn label_ar(self) -> &'static str {
        match self {
            Self::Restricted => "من لديهم صلاحية فقط",
            Self::Workspace => "أعضاء مساحة العمل",
            Self::Anyone => "أي شخص لديه الرابط",
        }
    }
}

share_codes! {
    /// Where an effective grant came from. Hidden ancestors are never identified.
    pub enum GrantSource {
        None => "none",
        Owner => "owner",
        InheritedOwner => "inherited_owner",
        Direct => "direct",
        Inherited => "inherited",
        Link => "link",
    }
}

share_codes! {
    /// Actions gated by the single authority.
    pub enum ShareAction {
        /// Open the item shell: its identity and what the caller may do with it.
        Open => "open",
        /// Read current native content.
        View => "view",
        /// List the children of a folder.
        List => "list",
        /// Search authorized standard content within a principal session (never links).
        Search => "search",
        /// Download the native file.
        Download => "download",
        /// Read a byte range of the native file.
        Range => "range",
        /// Read or post discussions.
        Comment => "comment",
        /// Change content or snapshots.
        Edit => "edit",
        /// Manage grants and invitations.
        ManageAccess => "manage_access",
        /// Create, rotate or revoke share links.
        ManageLinks => "manage_links",
        /// Trash or delete the item.
        Delete => "delete",
        /// Read version history (separate policy check).
        History => "history",
        /// Export to another format (separate policy check).
        Export => "export",
        /// Open an assigned Sign ceremony after its own verification.
        OpenSignCeremony => "open_sign_ceremony",
        /// Fetch a watermarked server-rendered tile.
        Tile => "tile",
        /// Fetch the source document behind tiles.
        Source => "source",
        /// Fetch the extracted text layer.
        TextLayer => "text_layer",
        /// Fetch an unmarked thumbnail.
        Thumbnail => "thumbnail",
        /// Sync content for offline use.
        OfflineSync => "offline_sync",
        /// Print.
        Print => "print",
        /// Copy through the copy API.
        Copy => "copy",
        /// Join the live collaboration socket.
        Socket => "socket",
    }
}

share_codes! {
    /// Allowlisted decision codes for `acl.resolve`, `invite.accept`, `link.redeem` and
    /// `gateway.check` diagnostics.
    pub enum ShareDecision {
        Allowed => "allowed",
        Hidden => "hidden",
        Forbidden => "forbidden",
        SignerOnly => "signer_only",
        Unavailable => "unavailable",
        Invalid => "invalid",
        Expired => "expired",
        Revoked => "revoked",
        IdentityMismatch => "identity_mismatch",
        AlreadyUsed => "already_used",
        IssuerRevoked => "issuer_revoked",
        PasscodeRequired => "passcode_required",
        PasscodeRejected => "passcode_rejected",
        OtpRequired => "otp_required",
        OtpRejected => "otp_rejected",
        OtpLocked => "otp_locked",
        AudienceDenied => "audience_denied",
        RateLimited => "rate_limited",
        StaleGeneration => "stale_generation",
        OutOfScope => "out_of_scope",
        Accepted => "accepted",
        Redeemed => "redeemed",
        Challenged => "challenged",
    }
}

share_codes! {
    /// Delivery channel of a gated release.
    pub enum ShareChannel {
        Api => "api",
        View => "view",
        Tile => "tile",
        Range => "range",
        Socket => "socket",
        Mail => "mail",
    }
}

share_codes! {
    /// Stable gateway error codes. Invalid, expired and revoked secrets are one code.
    pub enum GateErrorCode {
        /// Uniform answer for invalid, expired, revoked, consumed or out-of-scope secrets.
        NotFound => "not_found",
        /// The link needs a passcode, or the supplied passcode was wrong.
        PasscodeRequired => "passcode_required",
        /// The link needs a one-time code. Start a challenge first.
        OtpRequired => "otp_required",
        /// The one-time code was wrong, expired or locked.
        OtpRejected => "otp_rejected",
        /// The visitor must sign in with an account that already has access.
        SignInRequired => "sign_in_required",
        /// The action is not allowed for this session.
        Forbidden => "forbidden",
        /// The request contains invalid data.
        InvalidInput => "invalid_input",
        RateLimited => "rate_limited",
        Unavailable => "unavailable",
    }
}

impl GateErrorCode {
    pub const fn http_status(self) -> u16 {
        match self {
            Self::NotFound => 404,
            Self::PasscodeRequired | Self::OtpRequired | Self::OtpRejected => 401,
            Self::SignInRequired => 401,
            Self::Forbidden => 403,
            Self::InvalidInput => 422,
            Self::RateLimited => 429,
            Self::Unavailable => 503,
        }
    }

    pub const fn message_en(self) -> &'static str {
        match self {
            Self::NotFound => "This link is not available.",
            Self::PasscodeRequired => "Enter the passcode for this link.",
            Self::OtpRequired => "Enter the verification code we sent to your email.",
            Self::OtpRejected => "The verification code is not valid. Request a new one.",
            Self::SignInRequired => "Sign in with an account that has access to continue.",
            Self::Forbidden => "This link does not allow that action.",
            Self::InvalidInput => "The request contains invalid data.",
            Self::RateLimited => "Too many attempts. Please wait before retrying.",
            Self::Unavailable => "The service is temporarily unavailable. Please try again.",
        }
    }

    pub const fn message_ar(self) -> &'static str {
        match self {
            Self::NotFound => "هذا الرابط غير متاح.",
            Self::PasscodeRequired => "أدخل رمز المرور الخاص بهذا الرابط.",
            Self::OtpRequired => "أدخل رمز التحقق الذي أرسلناه إلى بريدك الإلكتروني.",
            Self::OtpRejected => "رمز التحقق غير صالح. اطلب رمزًا جديدًا.",
            Self::SignInRequired => "سجّل الدخول بحساب لديه صلاحية للمتابعة.",
            Self::Forbidden => "هذا الرابط لا يسمح بهذا الإجراء.",
            Self::InvalidInput => "يحتوي الطلب على بيانات غير صالحة.",
            Self::RateLimited => "محاولات كثيرة جدًا. يرجى الانتظار قبل إعادة المحاولة.",
            Self::Unavailable => "الخدمة غير متاحة مؤقتًا. يرجى المحاولة لاحقًا.",
        }
    }

    pub fn to_api_error(self, retry_after_secs: Option<u64>) -> GateApiError {
        GateApiError {
            code: self,
            message_ar: String::from(self.message_ar()),
            message_en: String::from(self.message_en()),
            retry_after_secs,
        }
    }
}

impl core::error::Error for GateErrorCode {}

/// Bilingual gateway error body.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct GateApiError {
    pub code: GateErrorCode,
    pub message_ar: String,
    pub message_en: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_after_secs: Option<u64>,
}

/// `GET I/permissions` response. `source_item` is absent when the granting ancestor is
/// hidden from the caller.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PermissionsResponse {
    pub role: ShareRole,
    pub signer: bool,
    pub source: GrantSource,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_item: Option<ItemId>,
    pub epoch: AclEpoch,
}

/// `PUT I/permissions/{kind}/{id}` request body.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PutPermissionRequest {
    pub role: ShareRole,
    #[serde(default)]
    pub signer: bool,
}

/// `PATCH I/access` request body.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatchAccessRequest {
    pub boundary: AccessBoundary,
}

/// `POST I/transfer` request body.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransferRequest {
    pub successor: ActorId,
}

/// Response of every owner-only sharing mutation: the new workspace ACL epoch.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct EpochResponse {
    pub epoch: AclEpoch,
}

/// `POST I/invites` request body.
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateInviteRequest {
    pub email: String,
    pub role: ShareRole,
    #[serde(default)]
    pub signer: bool,
    pub expires_at: UnixTime,
}

impl fmt::Debug for CreateInviteRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CreateInviteRequest")
            .field("email", &REDACTED)
            .field("role", &self.role)
            .field("signer", &self.signer)
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

/// `POST I/invites` 202 response.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CreateInviteResponse {
    pub invite_id: InviteId,
    pub expires_at: UnixTime,
}

/// `POST /v1/invites/accept` request body. The secret travels in the body, never the URL.
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AcceptInviteRequest {
    pub token: String,
}

impl fmt::Debug for AcceptInviteRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AcceptInviteRequest")
            .field("token", &REDACTED)
            .finish()
    }
}

/// `POST /v1/invites/accept` response.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AcceptInviteResponse {
    pub item_id: ItemId,
    pub role: ShareRole,
    pub signer: bool,
    pub epoch: AclEpoch,
}

/// `POST I/links` request body.
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateLinkRequest {
    pub audience: LinkAudience,
    pub role: ShareRole,
    pub expires_at: UnixTime,
    #[serde(default)]
    pub passcode: Option<String>,
    #[serde(default)]
    pub otp_required: bool,
    #[serde(default)]
    pub tiles_only: bool,
}

impl fmt::Debug for CreateLinkRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CreateLinkRequest")
            .field("audience", &self.audience)
            .field("role", &self.role)
            .field("expires_at", &self.expires_at)
            .field("has_passcode", &self.passcode.is_some())
            .field("otp_required", &self.otp_required)
            .field("tiles_only", &self.tiles_only)
            .finish()
    }
}

/// `POST I/links` response. `url` carries the link secret. A retry with the same
/// `Idempotency-Key` by the same caller returns the same link with its current URL. It is
/// absent only when the link was revoked in the meantime.
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
pub struct CreateLinkResponse {
    pub link_id: LinkId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    pub generation: u64,
    pub epoch: AclEpoch,
}

impl fmt::Debug for CreateLinkResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CreateLinkResponse")
            .field("link_id", &self.link_id)
            .field("url", &REDACTED)
            .field("generation", &self.generation)
            .field("epoch", &self.epoch)
            .finish()
    }
}

/// `GET I/links/{id}` response, for holders of link management: the link's policy and its
/// URL, so the owner can copy the link again without rotating it.
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
pub struct LinkResponse {
    pub link_id: LinkId,
    pub url: String,
    pub audience: LinkAudience,
    pub role: ShareRole,
    pub expires_at: UnixTime,
    pub has_passcode: bool,
    pub otp_required: bool,
    pub tiles_only: bool,
    pub generation: u64,
}

impl fmt::Debug for LinkResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LinkResponse")
            .field("link_id", &self.link_id)
            .field("url", &REDACTED)
            .field("audience", &self.audience)
            .field("role", &self.role)
            .field("generation", &self.generation)
            .finish_non_exhaustive()
    }
}

/// `PATCH I/links/{id}` request body. Absent fields keep their value. `passcode` is
/// `Some(None)` to clear it and `Some(Some(_))` to replace it.
#[derive(Clone, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatchLinkRequest {
    #[serde(default)]
    pub audience: Option<LinkAudience>,
    #[serde(default)]
    pub role: Option<ShareRole>,
    #[serde(default)]
    pub expires_at: Option<UnixTime>,
    #[serde(default, with = "double_option")]
    pub passcode: Option<Option<String>>,
    #[serde(default)]
    pub otp_required: Option<bool>,
    #[serde(default)]
    pub tiles_only: Option<bool>,
    #[serde(default)]
    pub rotate_secret: bool,
}

impl fmt::Debug for PatchLinkRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PatchLinkRequest")
            .field("audience", &self.audience)
            .field("role", &self.role)
            .field("expires_at", &self.expires_at)
            .field("changes_passcode", &self.passcode.is_some())
            .field("otp_required", &self.otp_required)
            .field("tiles_only", &self.tiles_only)
            .field("rotate_secret", &self.rotate_secret)
            .finish()
    }
}

mod double_option {
    use alloc::string::String;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer>(
        value: &Option<Option<String>>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match value {
            Some(inner) => inner.serialize(serializer),
            None => serializer.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<Option<String>>, D::Error> {
        Option::<String>::deserialize(deserializer).map(Some)
    }
}

/// `PATCH I/links/{id}` response. `url` is present only when the secret was rotated.
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
pub struct PatchLinkResponse {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    pub generation: u64,
    pub epoch: AclEpoch,
}

impl fmt::Debug for PatchLinkResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PatchLinkResponse")
            .field("has_url", &self.url.is_some())
            .field("generation", &self.generation)
            .field("epoch", &self.epoch)
            .finish()
    }
}

/// `POST /v1/share/challenge` request body.
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShareChallengeRequest {
    pub token: String,
    pub browser_nonce: String,
    #[serde(default)]
    pub passcode: Option<String>,
    #[serde(default)]
    pub email: Option<String>,
}

impl fmt::Debug for ShareChallengeRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ShareChallengeRequest")
            .field("token", &REDACTED)
            .field("browser_nonce", &REDACTED)
            .field("has_passcode", &self.passcode.is_some())
            .field("has_email", &self.email.is_some())
            .finish()
    }
}

/// `POST /v1/share/challenge` response.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ShareChallengeResponse {
    pub challenge_id: ChallengeId,
    pub expires_at: UnixTime,
}

/// `POST /v1/share/redeem` request body.
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShareRedeemRequest {
    pub token: String,
    pub browser_nonce: String,
    #[serde(default)]
    pub passcode: Option<String>,
    #[serde(default)]
    pub challenge_id: Option<ChallengeId>,
    #[serde(default)]
    pub code: Option<String>,
}

impl fmt::Debug for ShareRedeemRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ShareRedeemRequest")
            .field("token", &REDACTED)
            .field("browser_nonce", &REDACTED)
            .field("has_passcode", &self.passcode.is_some())
            .field("challenge_id", &self.challenge_id)
            .field("has_code", &self.code.is_some())
            .finish()
    }
}

/// `GET /v1/share/view` response: what the session may see, never how it was granted.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ShareViewResponse {
    pub item_id: ItemId,
    pub role: ShareRole,
    pub tiles_only: bool,
    pub expires_at: UnixTime,
}

/// Validate the syntax of a share or invite secret without decoding it: exactly 43
/// base64url characters whose final character carries no stray bits.
pub fn is_canonical_share_token(token: &str) -> bool {
    let bytes = token.as_bytes();
    bytes.len() == SHARE_TOKEN_CHARS
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        && matches!(
            bytes[SHARE_TOKEN_CHARS - 1],
            b'A' | b'E'
                | b'I'
                | b'M'
                | b'Q'
                | b'U'
                | b'Y'
                | b'c'
                | b'g'
                | b'k'
                | b'o'
                | b's'
                | b'w'
                | b'0'
                | b'4'
                | b'8'
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::format;

    #[test]
    fn role_ranks_follow_privilege_order_and_round_trip() {
        let mut previous = -1;
        for role in ShareRole::ALL {
            assert!(role.rank() > previous);
            previous = role.rank();
            assert_eq!(ShareRole::from_rank(role.rank()), Some(*role));
            assert_eq!(ShareRole::from_code(role.as_str()), Some(*role));
            assert!(!role.label_ar().is_empty());
            assert!(!role.label_en().is_empty());
        }
        assert_eq!(ShareRole::from_rank(5), None);
        assert_eq!(ShareRole::from_rank(-1), None);
        assert!(ShareRole::Editor > ShareRole::Commenter);
        assert!(ShareRole::Editor.is_grantable());
        assert!(!ShareRole::Owner.is_grantable());
    }

    #[test]
    fn gate_errors_are_bilingual_and_uniform_for_dead_links() {
        for code in GateErrorCode::ALL {
            assert_eq!(GateErrorCode::from_code(code.as_str()), Some(*code));
            assert!(!code.message_en().trim().is_empty());
            assert!(!code.message_ar().trim().is_empty());
            assert!((400..=599).contains(&code.http_status()));
        }
        assert_eq!(GateErrorCode::NotFound.http_status(), 404);
        assert_eq!(GateErrorCode::RateLimited.http_status(), 429);
        let body = GateErrorCode::RateLimited.to_api_error(Some(30));
        assert_eq!(body.retry_after_secs, Some(30));
        for audience in LinkAudience::ALL {
            assert!(!audience.label_ar().is_empty());
            assert!(!audience.label_en().is_empty());
        }
    }

    #[test]
    fn code_enums_round_trip() {
        for value in ShareDecision::ALL {
            assert_eq!(ShareDecision::from_code(value.as_str()), Some(*value));
        }
        for value in ShareChannel::ALL {
            assert_eq!(ShareChannel::from_code(value.as_str()), Some(*value));
        }
        for value in ShareAction::ALL {
            assert_eq!(ShareAction::from_code(value.as_str()), Some(*value));
        }
        for value in GrantSource::ALL {
            assert_eq!(GrantSource::from_code(value.as_str()), Some(*value));
        }
        for value in SubjectKind::ALL {
            assert_eq!(SubjectKind::from_code(value.as_str()), Some(*value));
        }
        assert_eq!(ShareDecision::from_code("CANARY"), None);
    }

    #[test]
    fn secret_bearing_requests_redact_debug_output() {
        let invite = CreateInviteRequest {
            email: String::from("canary.reviewer@example.test"),
            role: ShareRole::Viewer,
            signer: false,
            expires_at: UnixTime(10),
        };
        assert!(!format!("{invite:?}").contains("canary.reviewer"));

        let accept = AcceptInviteRequest {
            token: String::from("CANARYTOKEN"),
        };
        assert!(!format!("{accept:?}").contains("CANARYTOKEN"));

        let link = CreateLinkRequest {
            audience: LinkAudience::Anyone,
            role: ShareRole::Viewer,
            expires_at: UnixTime(10),
            passcode: Some(String::from("CANARYPASS")),
            otp_required: true,
            tiles_only: false,
        };
        assert!(!format!("{link:?}").contains("CANARYPASS"));

        let created = CreateLinkResponse {
            link_id: LinkId(Uuid::from_u128(1)),
            url: Some(String::from("https://eu.maktab.hamzalabs.dev/s/CANARYURL")),
            generation: 1,
            epoch: AclEpoch(2),
        };
        assert!(!format!("{created:?}").contains("CANARYURL"));

        let copied = LinkResponse {
            link_id: LinkId(Uuid::from_u128(1)),
            url: String::from("https://eu.maktab.hamzalabs.dev/s/CANARYURL"),
            audience: LinkAudience::Anyone,
            role: ShareRole::Viewer,
            expires_at: UnixTime(9),
            has_passcode: true,
            otp_required: false,
            tiles_only: false,
            generation: 1,
        };
        assert!(!format!("{copied:?}").contains("CANARYURL"));

        let redeem = ShareRedeemRequest {
            token: String::from("CANARYTOKEN"),
            browser_nonce: String::from("CANARYNONCE"),
            passcode: Some(String::from("CANARYPASS")),
            challenge_id: None,
            code: Some(String::from("12345678")),
        };
        let text = format!("{redeem:?}");
        assert!(!text.contains("CANARY"));
        assert!(!text.contains("12345678"));

        let challenge = ShareChallengeRequest {
            token: String::from("CANARYTOKEN"),
            browser_nonce: String::from("CANARYNONCE"),
            passcode: None,
            email: Some(String::from("canary.reviewer@example.test")),
        };
        let text = format!("{challenge:?}");
        assert!(!text.contains("CANARY"));
        assert!(!text.contains("canary.reviewer"));
    }

    #[test]
    fn patch_link_distinguishes_absent_cleared_and_replaced_passcodes() {
        let absent: PatchLinkRequest = serde_json::from_str("{}").unwrap();
        assert_eq!(absent.passcode, None);
        let cleared: PatchLinkRequest = serde_json::from_str(r#"{"passcode":null}"#).unwrap();
        assert_eq!(cleared.passcode, Some(None));
        let replaced: PatchLinkRequest = serde_json::from_str(r#"{"passcode":"x"}"#).unwrap();
        assert_eq!(replaced.passcode, Some(Some(String::from("x"))));
        assert!(serde_json::from_str::<PatchLinkRequest>(r#"{"signer":true}"#).is_err());
    }

    #[test]
    fn share_token_syntax_is_canonical_unpadded_base64url() {
        let good = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
        assert_eq!(good.len(), SHARE_TOKEN_CHARS);
        assert!(is_canonical_share_token(good));
        // Stray bits in the final character are not canonical.
        assert!(!is_canonical_share_token(
            "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAB"
        ));
        assert!(!is_canonical_share_token(
            "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA="
        ));
        assert!(!is_canonical_share_token(
            "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA+A"
        ));
        assert!(!is_canonical_share_token("short"));
        assert!(!is_canonical_share_token(""));
    }
}
