//! Share-link client helpers for native apps (S06-02).
//!
//! * [`ShareEntry::parse`] accepts only `https://{host}/s/{secret}` with a canonical
//!   43-character secret. The app then shows [`ShareEntry::stripped_url`], never the
//!   secret, and sends the secret only in a request body.
//! * [`GateStep::after`] turns a gateway error into the one thing to ask the visitor for.
//! * [`LinkControls::for_view`] lists what a link session may offer. A tiles-only session
//!   offers nothing but viewing.

use core::fmt;
use maktab_protocol::sharing::{
    is_canonical_share_token, GateApiError, GateErrorCode, ShareRole, ShareViewResponse, OTP_DIGITS,
};

/// A share link the user opened. The secret never formats.
#[derive(Clone, Eq, PartialEq)]
pub struct ShareEntry {
    origin: String,
    secret: String,
}

impl ShareEntry {
    /// Parse a regional share URL. Anything but `https://{host}/s/{secret}` is rejected:
    /// other schemes, credentials, ports written as paths, queries, fragments, extra
    /// path segments and non-canonical secrets.
    pub fn parse(url: &str) -> Option<Self> {
        let rest = url.strip_prefix("https://")?;
        let (host, path) = rest.split_once('/')?;
        let host_ok = !host.is_empty()
            && !host.starts_with(['.', '-'])
            && !host.ends_with(['.', '-'])
            && host.contains('.')
            && host
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'-'));
        let secret = path.strip_prefix("s/")?;
        if !host_ok || !is_canonical_share_token(secret) {
            return None;
        }
        Some(Self {
            origin: format!("https://{host}"),
            secret: String::from(secret),
        })
    }

    /// The regional origin the gateway requests go to.
    pub fn origin(&self) -> &str {
        &self.origin
    }

    /// The secret, for the body of `POST /v1/share/challenge` and `/v1/share/redeem` only.
    pub fn expose_secret(&self) -> &str {
        &self.secret
    }

    /// The address to show and keep in history once the secret is held in memory.
    pub fn stripped_url(&self) -> String {
        format!("{}/s/", self.origin)
    }
}

impl fmt::Debug for ShareEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ShareEntry")
            .field("origin", &self.origin)
            .field("secret", &"[REDACTED]")
            .finish()
    }
}

/// What to ask the visitor for next.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GateStep {
    /// Show the passcode field.
    EnterPasscode,
    /// Request a one-time code, then show the code field.
    EnterCode,
    /// The code was wrong, expired or locked: offer to send a new one.
    RequestNewCode,
    /// Sign in with an account that already has access.
    SignIn,
    /// Wait this many seconds, then try again.
    Wait(u64),
    /// The link is not available. Invalid, expired and revoked links look the same.
    Unavailable,
    /// The session does not allow the action. Nothing to ask for.
    NotAllowed,
    /// The request was malformed. Fix the input.
    FixInput,
    /// The service could not answer. Try again later; nothing was granted.
    TryLater,
}

impl GateStep {
    /// The step that follows a gateway error.
    pub fn after(error: &GateApiError) -> Self {
        match error.code {
            GateErrorCode::NotFound => Self::Unavailable,
            GateErrorCode::PasscodeRequired => Self::EnterPasscode,
            GateErrorCode::OtpRequired => Self::EnterCode,
            GateErrorCode::OtpRejected => Self::RequestNewCode,
            GateErrorCode::SignInRequired => Self::SignIn,
            GateErrorCode::Forbidden => Self::NotAllowed,
            GateErrorCode::InvalidInput => Self::FixInput,
            GateErrorCode::RateLimited => Self::Wait(error.retry_after_secs.unwrap_or(1).max(1)),
            GateErrorCode::Unavailable => Self::TryLater,
        }
    }
}

/// Whether typed text is a complete one-time code: exactly eight ASCII digits.
pub fn is_complete_code(input: &str) -> bool {
    input.len() == OTP_DIGITS && input.bytes().all(|b| b.is_ascii_digit())
}

/// Controls a link session may offer. The server authorizes every action again.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LinkControls {
    pub comment: bool,
    pub edit: bool,
    pub download: bool,
    pub print: bool,
    pub copy: bool,
    pub export: bool,
    /// Never offered under a link.
    pub offline_sync: bool,
    /// Never offered under a link.
    pub history: bool,
}

impl LinkControls {
    pub fn for_view(view: &ShareViewResponse) -> Self {
        let full = !view.tiles_only;
        Self {
            comment: full && view.role >= ShareRole::Commenter,
            edit: full && view.role >= ShareRole::Editor,
            download: full,
            print: full,
            copy: full,
            export: full,
            offline_sync: false,
            history: false,
        }
    }
}
