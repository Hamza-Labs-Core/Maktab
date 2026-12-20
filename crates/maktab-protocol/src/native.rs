//! Native (desktop and mobile) authorization wire types for S04-02.
//!
//! - RFC 8252 redirects: exact loopback `http://127.0.0.1:<port>/oauth/callback` or
//!   `http://[::1]:<port>/oauth/callback` for `maktab-desktop`, verified app links for
//!   `maktab-mobile`, and the registered private-use scheme only when policy allows it.
//!   `maktab://` and any other URI are never redirects.
//! - Regional access tokens live five minutes and are always DPoP-bound (RFC 9449).
//! - Refresh secrets are opaque, single use, idle-limited to 30 days and capped at 90 days
//!   per grant family.
//!
//! Response bodies that carry tokens redact them in `Debug`.

use crate::auth::{AuthEnvironment, UnixTime, MAX_CLOCK_SKEW_SECS};
use crate::{DeviceId, HomeRegion};
use alloc::format;
use alloc::string::String;
use core::fmt;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Native authorization transactions expire five minutes after creation.
pub const NATIVE_TRANSACTION_TTL_SECS: u64 = 5 * 60;
/// Regional access tokens: `exp = iat + 300`.
pub const ACCESS_TOKEN_TTL_SECS: u64 = 5 * 60;
/// Retired access-token verification keys stay published for one lifetime plus skew.
pub const ACCESS_KEY_OVERLAP_SECS: u64 = ACCESS_TOKEN_TTL_SECS + MAX_CLOCK_SKEW_SECS;
/// A refresh secret not used for 30 days expires.
pub const REFRESH_IDLE_SECS: u64 = 30 * 24 * 60 * 60;
/// A grant family ends 90 days after login regardless of activity.
pub const GRANT_FAMILY_MAX_SECS: u64 = 90 * 24 * 60 * 60;
/// DPoP proof `iat` must be within this many seconds of the server clock.
pub const DPOP_IAT_WINDOW_SECS: u64 = 60;
/// `(jkt, jti)` reservations are held region-wide for this long.
pub const DPOP_REPLAY_TTL_SECS: u64 = 150;
/// Server-issued `DPoP-Nonce` values rotate every window; the previous one stays valid.
pub const DPOP_NONCE_WINDOW_SECS: u64 = 60;
/// RFC 8628 default polling interval when the issuer advertises none.
pub const DEVICE_POLL_DEFAULT_INTERVAL_SECS: u64 = 5;
/// RFC 8628 section 3.5: every `slow_down` permanently adds five seconds.
pub const DEVICE_SLOW_DOWN_INCREMENT_SECS: u64 = 5;
/// Upper bound on any polling interval the broker will honor.
pub const DEVICE_MAX_POLL_INTERVAL_SECS: u64 = 120;
/// Longest device-code lifetime the broker accepts from the issuer.
pub const DEVICE_MAX_LIFETIME_SECS: u64 = 30 * 60;
/// Loopback redirect path (RFC 8252 section 7.3).
pub const LOOPBACK_CALLBACK_PATH: &str = "/oauth/callback";
/// Registered private-use URI scheme redirect (RFC 8252 section 7.1). Policy gated.
pub const PRIVATE_SCHEME_CALLBACK: &str = "dev.hamzalabs.maktab:/auth/callback";
/// Verified app link path on approved origins.
pub const APP_LINK_CALLBACK_PATH: &str = "/app/auth/callback";
/// S00-04 production app link. Global infrastructure: never for sovereign tenants.
pub const GLOBAL_APP_LINK_CALLBACK: &str = "https://maktab.hamzalabs.dev/app/auth/callback";
/// Token type returned for regional access tokens.
pub const DPOP_TOKEN_TYPE: &str = "DPoP";

/// Registered public native clients.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NativeClientKind {
    Desktop,
    Mobile,
}

impl NativeClientKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Desktop => "maktab-desktop",
            Self::Mobile => "maktab-mobile",
        }
    }

    /// Stable storage code for `devices.client` and `native_tx.client`.
    pub const fn code(self) -> i16 {
        match self {
            Self::Desktop => 1,
            Self::Mobile => 2,
        }
    }
}

/// An exact registered native redirect. Never derived from anything but this parser.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum NativeRedirect {
    LoopbackV4 {
        port: u16,
    },
    LoopbackV6 {
        port: u16,
    },
    /// `https://<regional host>/app/auth/callback`, intercepted by the OS.
    RegionalAppLink,
    /// S00-04 `https://maktab.hamzalabs.dev/app/auth/callback` (production only).
    GlobalAppLink,
    /// `dev.hamzalabs.maktab:/auth/callback`.
    PrivateScheme,
}

fn loopback_port(rest: &str) -> Option<u16> {
    let (port, path) = rest.split_once('/')?;
    if path != &LOOPBACK_CALLBACK_PATH[1..]
        || port.is_empty()
        || port.len() > 5
        || port.starts_with('0')
        || !port.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    port.parse::<u16>().ok().filter(|port| *port != 0)
}

impl NativeRedirect {
    /// Parse an exact redirect for one deployment. Anything else is `None`.
    pub fn parse(environment: AuthEnvironment, region: HomeRegion, uri: &str) -> Option<Self> {
        if let Some(rest) = uri.strip_prefix("http://127.0.0.1:") {
            return loopback_port(rest).map(|port| Self::LoopbackV4 { port });
        }
        if let Some(rest) = uri.strip_prefix("http://[::1]:") {
            return loopback_port(rest).map(|port| Self::LoopbackV6 { port });
        }
        if uri == PRIVATE_SCHEME_CALLBACK {
            return Some(Self::PrivateScheme);
        }
        if environment == AuthEnvironment::Production && uri == GLOBAL_APP_LINK_CALLBACK {
            return Some(Self::GlobalAppLink);
        }
        let regional = environment.regional_origin(region)?;
        let path = uri.strip_prefix(regional)?;
        (path == APP_LINK_CALLBACK_PATH).then_some(Self::RegionalAppLink)
    }

    /// The exact URI sent to the issuer and repeated at redemption.
    pub fn uri(self, environment: AuthEnvironment, region: HomeRegion) -> Option<String> {
        match self {
            Self::LoopbackV4 { port } => {
                Some(format!("http://127.0.0.1:{port}{LOOPBACK_CALLBACK_PATH}"))
            }
            Self::LoopbackV6 { port } => {
                Some(format!("http://[::1]:{port}{LOOPBACK_CALLBACK_PATH}"))
            }
            Self::RegionalAppLink => environment
                .regional_origin(region)
                .map(|origin| format!("{origin}{APP_LINK_CALLBACK_PATH}")),
            Self::GlobalAppLink => (environment == AuthEnvironment::Production)
                .then(|| String::from(GLOBAL_APP_LINK_CALLBACK)),
            Self::PrivateScheme => Some(String::from(PRIVATE_SCHEME_CALLBACK)),
        }
    }

    /// Stable storage code for `native_tx.redirect_kind`.
    pub const fn kind_code(self) -> i16 {
        match self {
            Self::LoopbackV4 { .. } => 1,
            Self::LoopbackV6 { .. } => 2,
            Self::RegionalAppLink => 3,
            Self::GlobalAppLink => 4,
            Self::PrivateScheme => 5,
        }
    }

    /// Loopback is desktop only, app links are mobile only.
    pub const fn allowed_for(self, client: NativeClientKind) -> bool {
        match self {
            Self::LoopbackV4 { .. } | Self::LoopbackV6 { .. } => {
                matches!(client, NativeClientKind::Desktop)
            }
            Self::RegionalAppLink | Self::GlobalAppLink => {
                matches!(client, NativeClientKind::Mobile)
            }
            Self::PrivateScheme => true,
        }
    }
}

/// Organization native-login policy. Sovereign (KSA) tenants never use global callbacks
/// and never use the device-code fallback, which has no domestic equivalent yet.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NativePolicy {
    pub sovereign: bool,
    pub private_scheme: bool,
    pub regional_app_link: bool,
    pub device_code: bool,
}

impl NativePolicy {
    /// Conservative default: loopback only (plus the global app link outside KSA). The
    /// regional app link is enabled once its association files are provisioned.
    pub const fn for_region(region: HomeRegion) -> Self {
        let sovereign = matches!(region, HomeRegion::MeKsa);
        Self {
            sovereign,
            private_scheme: false,
            regional_app_link: false,
            device_code: !sovereign,
        }
    }

    pub const fn permits(&self, client: NativeClientKind, redirect: NativeRedirect) -> bool {
        if !redirect.allowed_for(client) {
            return false;
        }
        match redirect {
            NativeRedirect::LoopbackV4 { .. } | NativeRedirect::LoopbackV6 { .. } => true,
            NativeRedirect::RegionalAppLink => self.regional_app_link,
            NativeRedirect::GlobalAppLink => !self.sovereign,
            NativeRedirect::PrivateScheme => self.private_scheme,
        }
    }

    /// RFC 8628 fallback: approved desktop headless sessions outside sovereign tenants.
    pub const fn permits_device_code(&self, client: NativeClientKind) -> bool {
        matches!(client, NativeClientKind::Desktop) && self.device_code && !self.sovereign
    }
}

/// Device authorization poll result relayed to the initiating installation.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PollState {
    Pending,
    SlowDown,
    Approved,
    Denied,
    Expired,
}

impl PollState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::SlowDown => "slow_down",
            Self::Approved => "approved",
            Self::Denied => "denied",
            Self::Expired => "expired",
        }
    }

    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Approved | Self::Denied | Self::Expired)
    }
}

/// Generic native auth failures. Upstream error text is never surfaced.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NativeError {
    InvalidRequest,
    InvalidDpopProof,
    UseDpopNonce,
    InvalidGrant,
    InvalidToken,
    PolicyDenied,
    StepUp,
    Forbidden,
    NotFound,
    Unavailable,
}

impl NativeError {
    pub const ALL: [Self; 10] = [
        Self::InvalidRequest,
        Self::InvalidDpopProof,
        Self::UseDpopNonce,
        Self::InvalidGrant,
        Self::InvalidToken,
        Self::PolicyDenied,
        Self::StepUp,
        Self::Forbidden,
        Self::NotFound,
        Self::Unavailable,
    ];

    /// OAuth / RFC 9449 error code. Also the telemetry `reason`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InvalidRequest => "invalid_request",
            Self::InvalidDpopProof => "invalid_dpop_proof",
            Self::UseDpopNonce => "use_dpop_nonce",
            Self::InvalidGrant => "invalid_grant",
            Self::InvalidToken => "invalid_token",
            Self::PolicyDenied => "access_denied",
            Self::StepUp => "insufficient_user_authentication",
            Self::Forbidden => "forbidden",
            Self::NotFound => "not_found",
            Self::Unavailable => "temporarily_unavailable",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|error| error.as_str() == code)
    }

    /// HTTP status. Resource-server proof and token failures are 401 with a
    /// `WWW-Authenticate: DPoP` challenge; token-endpoint failures are 400.
    pub const fn status(self, resource: bool) -> u16 {
        match self {
            Self::InvalidDpopProof | Self::UseDpopNonce if resource => 401,
            Self::InvalidToken => 401,
            Self::InvalidRequest
            | Self::InvalidDpopProof
            | Self::UseDpopNonce
            | Self::InvalidGrant => 400,
            Self::PolicyDenied | Self::StepUp | Self::Forbidden => 403,
            Self::NotFound => 404,
            Self::Unavailable => 503,
        }
    }
}

impl fmt::Display for NativeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl core::error::Error for NativeError {}

/// Allowlisted telemetry outcomes for native auth events.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum NativeOutcome {
    Started,
    Issued,
    Rotated,
    Reused,
    Rejected,
    Challenged,
    Authorized,
    Pending,
    SlowDown,
    Approved,
    Denied,
    Expired,
    Cancelled,
    Revoked,
    Launched,
    Accepted,
}

impl NativeOutcome {
    pub const ALL: [Self; 16] = [
        Self::Started,
        Self::Issued,
        Self::Rotated,
        Self::Reused,
        Self::Rejected,
        Self::Challenged,
        Self::Authorized,
        Self::Pending,
        Self::SlowDown,
        Self::Approved,
        Self::Denied,
        Self::Expired,
        Self::Cancelled,
        Self::Revoked,
        Self::Launched,
        Self::Accepted,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Started => "started",
            Self::Issued => "issued",
            Self::Rotated => "rotated",
            Self::Reused => "reused",
            Self::Rejected => "rejected",
            Self::Challenged => "challenged",
            Self::Authorized => "authorized",
            Self::Pending => "pending",
            Self::SlowDown => "slow_down",
            Self::Approved => "approved",
            Self::Denied => "denied",
            Self::Expired => "expired",
            Self::Cancelled => "cancelled",
            Self::Revoked => "revoked",
            Self::Launched => "launched",
            Self::Accepted => "accepted",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|outcome| outcome.as_str() == code)
    }
}

impl From<PollState> for NativeOutcome {
    fn from(state: PollState) -> Self {
        match state {
            PollState::Pending => Self::Pending,
            PollState::SlowDown => Self::SlowDown,
            PollState::Approved => Self::Approved,
            PollState::Denied => Self::Denied,
            PollState::Expired => Self::Expired,
        }
    }
}

/// `POST /auth/native/start` response. The URL carries state, nonce and challenge, so
/// `Debug` prints only the transaction and expiry.
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NativeStartResponse {
    pub tx: Uuid,
    pub authorization_url: String,
    pub expires_at: UnixTime,
    /// The issuer advertises RFC 9207 `iss` in authorization responses, so the callback
    /// must carry it (as for the S04-01 web client).
    pub iss_required: bool,
}

impl fmt::Debug for NativeStartResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NativeStartResponse")
            .field("tx", &self.tx)
            .field("expires_at", &self.expires_at)
            .field("iss_required", &self.iss_required)
            .finish_non_exhaustive()
    }
}

/// Regional token response (`Cache-Control: private, no-store`). The access token is
/// DPoP-bound; the refresh secret is opaque and single use.
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NativeTokenResponse {
    pub access_token: String,
    pub token_type: String,
    pub expires_in: u64,
    pub refresh_token: String,
    pub device_id: DeviceId,
}

impl fmt::Debug for NativeTokenResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NativeTokenResponse")
            .field("token_type", &self.token_type)
            .field("expires_in", &self.expires_in)
            .field("device_id", &self.device_id)
            .finish_non_exhaustive()
    }
}

/// RFC 8628 brokered device authorization. The verification URI is the trusted issuer
/// `/activate` page and is displayed separately from the user code.
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceAuthorization {
    pub tx: Uuid,
    pub user_code: String,
    pub verification_uri: String,
    pub expires_in: u64,
    pub interval: u64,
}

impl fmt::Debug for DeviceAuthorization {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DeviceAuthorization")
            .field("tx", &self.tx)
            .field("expires_in", &self.expires_in)
            .field("interval", &self.interval)
            .finish_non_exhaustive()
    }
}

/// Device summary for the remote-removal screen. No key material.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceSummary {
    pub device_id: DeviceId,
    pub client: NativeClientKind,
    pub created_at: UnixTime,
    pub active: bool,
}

/// UI language for native auth messages.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Locale {
    En,
    Ar,
}

impl Locale {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::Ar => "ar",
        }
    }

    pub const fn is_rtl(self) -> bool {
        matches!(self, Self::Ar)
    }
}

/// Fixed bilingual native auth messages. They never interpolate URLs, codes or tokens.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum NativeMessage {
    BrowserSignIn,
    CallbackComplete,
    CallbackRejected,
    ActivateInstructions,
    SignInAgain,
    DeviceRemoved,
    OfflineDataLimits,
    KeyStoreUnavailable,
    PolicyBlocked,
}

impl NativeMessage {
    pub const ALL: [Self; 9] = [
        Self::BrowserSignIn,
        Self::CallbackComplete,
        Self::CallbackRejected,
        Self::ActivateInstructions,
        Self::SignInAgain,
        Self::DeviceRemoved,
        Self::OfflineDataLimits,
        Self::KeyStoreUnavailable,
        Self::PolicyBlocked,
    ];

    pub const fn text(self, locale: Locale) -> &'static str {
        match (self, locale) {
            (Self::BrowserSignIn, Locale::En) => {
                "Continue signing in to Maktab in your browser."
            }
            (Self::BrowserSignIn, Locale::Ar) => "تابع تسجيل الدخول إلى «مكتب» في متصفّحك.",
            (Self::CallbackComplete, Locale::En) => {
                "Sign-in complete. You can close this window and return to Maktab."
            }
            (Self::CallbackComplete, Locale::Ar) => {
                "اكتمل تسجيل الدخول. يمكنك إغلاق هذه النافذة والعودة إلى «مكتب»."
            }
            (Self::CallbackRejected, Locale::En) => {
                "This sign-in link is not valid. Start again from the Maktab app."
            }
            (Self::CallbackRejected, Locale::Ar) => {
                "رابط تسجيل الدخول هذا غير صالح. ابدأ من جديد من تطبيق «مكتب»."
            }
            (Self::ActivateInstructions, Locale::En) => {
                "On another device, open the activation page shown below and enter this code."
            }
            (Self::ActivateInstructions, Locale::Ar) => {
                "على جهاز آخر، افتح صفحة التفعيل الظاهرة أدناه وأدخل هذا الرمز."
            }
            (Self::SignInAgain, Locale::En) => "Your session ended. Sign in again to continue.",
            (Self::SignInAgain, Locale::Ar) => "انتهت جلستك. سجّل الدخول مرة أخرى للمتابعة.",
            (Self::DeviceRemoved, Locale::En) => {
                "This device was removed from your account and signed out."
            }
            (Self::DeviceRemoved, Locale::Ar) => "أُزيل هذا الجهاز من حسابك وتم تسجيل خروجه.",
            (Self::OfflineDataLimits, Locale::En) => {
                "Removing a device stops its access to Maktab. Copies already saved on that device for offline use cannot be erased remotely."
            }
            (Self::OfflineDataLimits, Locale::Ar) => {
                "تؤدي إزالة الجهاز إلى إيقاف وصوله إلى «مكتب». لا يمكن مسح النسخ المحفوظة مسبقًا على ذلك الجهاز للاستخدام دون اتصال عن بُعد."
            }
            (Self::KeyStoreUnavailable, Locale::En) => {
                "Secure storage on this device is unavailable, so Maktab cannot keep you signed in."
            }
            (Self::KeyStoreUnavailable, Locale::Ar) => {
                "التخزين الآمن على هذا الجهاز غير متاح، لذا لا يمكن لـ«مكتب» إبقاؤك مسجّلًا."
            }
            (Self::PolicyBlocked, Locale::En) => {
                "Your organization does not allow this sign-in method."
            }
            (Self::PolicyBlocked, Locale::Ar) => "لا تسمح مؤسستك بطريقة تسجيل الدخول هذه.",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::format;
    use alloc::string::String;
    use alloc::vec::Vec;

    #[test]
    fn redirects_parse_only_exact_registered_forms() {
        let (env, region) = (AuthEnvironment::Production, HomeRegion::Eu);
        let cases = [
            (
                "http://127.0.0.1:49152/oauth/callback",
                Some(NativeRedirect::LoopbackV4 { port: 49152 }),
            ),
            (
                "http://[::1]:61000/oauth/callback",
                Some(NativeRedirect::LoopbackV6 { port: 61000 }),
            ),
            (
                "https://eu.maktab.hamzalabs.dev/app/auth/callback",
                Some(NativeRedirect::RegionalAppLink),
            ),
            (
                "https://maktab.hamzalabs.dev/app/auth/callback",
                Some(NativeRedirect::GlobalAppLink),
            ),
            (
                "dev.hamzalabs.maktab:/auth/callback",
                Some(NativeRedirect::PrivateScheme),
            ),
        ];
        for (uri, expected) in cases {
            let parsed = NativeRedirect::parse(env, region, uri);
            assert_eq!(parsed, expected, "{uri}");
            assert_eq!(parsed.unwrap().uri(env, region).as_deref(), Some(uri));
        }
        for bad in [
            "maktab://auth/callback",
            "maktab:/auth/callback",
            "dev.hamzalabs.maktab://auth/callback",
            "dev.hamzalabs.maktab:/auth/callback?x=1",
            "http://localhost:49152/oauth/callback",
            "http://127.0.0.1/oauth/callback",
            "http://127.0.0.1:0/oauth/callback",
            "http://127.0.0.1:080/oauth/callback",
            "http://127.0.0.1:65536/oauth/callback",
            "http://127.0.0.1:49152/oauth/callback/",
            "http://127.0.0.1:49152/oauth/callback?x=1",
            "http://127.0.0.1:49152/other",
            "http://0.0.0.0:49152/oauth/callback",
            "https://127.0.0.1:49152/oauth/callback",
            "http://[::]:49152/oauth/callback",
            "https://me.maktab.hamzalabs.dev/app/auth/callback",
            "https://eu.maktab.hamzalabs.dev/app/auth/callback/",
            "https://evil.example/app/auth/callback",
            "",
        ] {
            assert_eq!(NativeRedirect::parse(env, region, bad), None, "{bad}");
        }
        assert_eq!(
            NativeRedirect::parse(AuthEnvironment::Qa, region, GLOBAL_APP_LINK_CALLBACK),
            None
        );
        assert_eq!(
            NativeRedirect::GlobalAppLink.uri(AuthEnvironment::Stage, region),
            None
        );
    }

    #[test]
    fn policy_keeps_sovereign_tenants_off_global_paths() {
        let ksa = NativePolicy::for_region(HomeRegion::MeKsa);
        let eu = NativePolicy::for_region(HomeRegion::Eu);
        let desktop = NativeClientKind::Desktop;
        let mobile = NativeClientKind::Mobile;
        let loopback = NativeRedirect::LoopbackV4 { port: 50_000 };
        assert!(ksa.permits(desktop, loopback));
        assert!(!ksa.permits(mobile, loopback));
        assert!(!ksa.permits(mobile, NativeRedirect::GlobalAppLink));
        assert!(eu.permits(mobile, NativeRedirect::GlobalAppLink));
        assert!(!eu.permits(desktop, NativeRedirect::GlobalAppLink));
        assert!(!eu.permits(mobile, NativeRedirect::RegionalAppLink));
        assert!(!eu.permits(desktop, NativeRedirect::PrivateScheme));
        let provisioned = NativePolicy {
            regional_app_link: true,
            private_scheme: true,
            ..ksa
        };
        assert!(provisioned.permits(mobile, NativeRedirect::RegionalAppLink));
        assert!(provisioned.permits(desktop, NativeRedirect::PrivateScheme));
        assert!(!provisioned.permits(mobile, NativeRedirect::GlobalAppLink));
        assert!(!ksa.permits_device_code(desktop));
        assert!(eu.permits_device_code(desktop));
        assert!(!eu.permits_device_code(mobile));
        let forced = NativePolicy {
            device_code: true,
            ..ksa
        };
        assert!(!forced.permits_device_code(desktop));
    }

    #[test]
    fn error_and_outcome_codes_round_trip() {
        for error in NativeError::ALL {
            assert_eq!(NativeError::from_code(error.as_str()), Some(error));
        }
        for outcome in NativeOutcome::ALL {
            assert_eq!(NativeOutcome::from_code(outcome.as_str()), Some(outcome));
        }
        assert_eq!(NativeError::UseDpopNonce.status(true), 401);
        assert_eq!(NativeError::UseDpopNonce.status(false), 400);
        assert_eq!(NativeError::Unavailable.status(false), 503);
        assert_eq!(NativeError::from_code("CANARY"), None);
        assert!(PollState::Denied.is_terminal());
        assert!(!PollState::SlowDown.is_terminal());
    }

    #[test]
    fn token_bodies_never_debug_secrets_and_reject_extra_fields() {
        let response = NativeTokenResponse {
            access_token: String::from("access-canary"),
            token_type: String::from(DPOP_TOKEN_TYPE),
            expires_in: ACCESS_TOKEN_TTL_SECS,
            refresh_token: String::from("refresh-canary"),
            device_id: DeviceId(Uuid::from_u128(9)),
        };
        let rendered = format!("{response:?}");
        assert!(!rendered.contains("canary"));
        let mut value = serde_json::to_value(&response).unwrap();
        assert_eq!(
            serde_json::from_value::<NativeTokenResponse>(value.clone()).unwrap(),
            response
        );
        value["id_token"] = serde_json::Value::from("leak");
        assert!(serde_json::from_value::<NativeTokenResponse>(value).is_err());
        let device = DeviceAuthorization {
            tx: Uuid::from_u128(1),
            user_code: String::from("CANARY-CODE"),
            verification_uri: String::from("https://auth.qa.hamzalabs.dev/activate"),
            expires_in: 600,
            interval: 5,
        };
        assert!(!format!("{device:?}").contains("CANARY"));
        let start = NativeStartResponse {
            tx: Uuid::from_u128(2),
            authorization_url: String::from("https://auth.qa.hamzalabs.dev/authorize?state=CANARY"),
            expires_at: UnixTime(1),
            iss_required: true,
        };
        assert!(!format!("{start:?}").contains("CANARY"));
    }

    #[test]
    fn every_message_is_bilingual_and_static() {
        let mut seen = Vec::new();
        for message in NativeMessage::ALL {
            let en = message.text(Locale::En);
            let ar = message.text(Locale::Ar);
            assert!(!en.is_empty() && !ar.is_empty());
            assert_ne!(en, ar);
            assert!(en.is_ascii(), "{message:?}");
            assert!(
                ar.chars().any(|c| ('\u{0600}'..='\u{06FF}').contains(&c)),
                "{message:?}"
            );
            for text in [en, ar] {
                assert!(!text.contains("http") && !text.contains('{'));
            }
            seen.push(en);
        }
        seen.sort_unstable();
        seen.dedup();
        assert_eq!(seen.len(), NativeMessage::ALL.len());
        assert!(Locale::Ar.is_rtl() && !Locale::En.is_rtl());
    }
}
