//! Same-origin session bootstrap, in-memory CSRF token and logout/reauth transitions.
//!
//! The bootstrap response (`GET /auth/session`, `cache: no-store`, same-origin credentials)
//! carries only opaque metadata and the synchronizer token. `SessionBootstrap` rejects
//! unknown fields, so a response that tried to hand the browser an OAuth token fails to
//! parse. [`WebSession`] is deliberately not serializable and lives only in memory.

use core::fmt;
use maktab_protocol::auth::{ReturnRoute, SessionBootstrap, UnixTime};

/// Same-origin bootstrap endpoint.
pub const BOOTSTRAP_PATH: &str = "/auth/session";
/// Logout endpoint; a cookie mutation that needs Origin and CSRF like any other.
pub const LOGOUT_PATH: &str = "/auth/logout";
/// Synchronizer token header on every cookie-authenticated mutation.
pub const CSRF_HEADER: &str = "X-CSRF-Token";

/// Fetch options for the bootstrap request.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FetchPolicy {
    pub path: &'static str,
    pub method: &'static str,
    pub mode: &'static str,
    pub credentials: &'static str,
    pub cache: &'static str,
    pub referrer_policy: &'static str,
}

pub const BOOTSTRAP_FETCH: FetchPolicy = FetchPolicy {
    path: BOOTSTRAP_PATH,
    method: "GET",
    mode: "same-origin",
    credentials: "same-origin",
    cache: "no-store",
    referrer_policy: "no-referrer",
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BootstrapError {
    Malformed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SessionPhase {
    Anonymous,
    Active,
    ReauthRequired,
    LoggingOut,
    LoggedOut,
}

/// A cookie-authenticated mutation request description.
#[derive(Clone, Eq, PartialEq)]
pub struct MutationRequest {
    pub path: &'static str,
    pub headers: Vec<(&'static str, String)>,
}

impl fmt::Debug for MutationRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names: Vec<&str> = self.headers.iter().map(|(name, _)| *name).collect();
        f.debug_struct("MutationRequest")
            .field("path", &self.path)
            .field("headers", &names)
            .finish()
    }
}

/// In-memory regional session state.
#[derive(Clone)]
pub struct WebSession {
    phase: SessionPhase,
    bootstrap: Option<SessionBootstrap>,
}

impl Default for WebSession {
    fn default() -> Self {
        Self::new()
    }
}

impl WebSession {
    pub const fn new() -> Self {
        Self {
            phase: SessionPhase::Anonymous,
            bootstrap: None,
        }
    }

    pub fn phase(&self) -> SessionPhase {
        self.phase
    }

    pub fn bootstrap(&self) -> Option<&SessionBootstrap> {
        self.bootstrap.as_ref()
    }

    /// Parse the bootstrap body. Unknown fields, including any token, are rejected.
    pub fn apply_bootstrap_json(&mut self, body: &str) -> Result<(), BootstrapError> {
        let bootstrap: SessionBootstrap =
            serde_json::from_str(body).map_err(|_| BootstrapError::Malformed)?;
        if bootstrap.csrf_token.is_empty() {
            return Err(BootstrapError::Malformed);
        }
        self.bootstrap = Some(bootstrap);
        self.phase = SessionPhase::Active;
        Ok(())
    }

    /// Headers for a cookie-authenticated mutation (the browser adds the exact Origin).
    pub fn mutation(&self, path: &'static str) -> Option<MutationRequest> {
        if self.phase != SessionPhase::Active {
            return None;
        }
        let token = self.bootstrap.as_ref()?.csrf_token.clone();
        Some(MutationRequest {
            path,
            headers: vec![(CSRF_HEADER, token)],
        })
    }

    /// Whether navigating to `route` will need a fresh passkey or MFA login first.
    pub fn needs_step_up(&self, route: ReturnRoute, now: UnixTime) -> bool {
        route.requires_step_up()
            && !self.bootstrap.as_ref().is_some_and(|bootstrap| {
                bootstrap
                    .assurance
                    .satisfies_step_up(bootstrap.auth_time, now)
            })
    }

    /// The server deadline passed; the next request will be rejected anyway.
    pub fn is_expired(&self, now: UnixTime) -> bool {
        self.bootstrap.as_ref().is_some_and(|bootstrap| {
            now >= bootstrap.idle_expires_at || now >= bootstrap.absolute_expires_at
        })
    }

    /// A `401` from any regional API: forget the token and ask the user to sign in again.
    pub fn on_unauthorized(&mut self) {
        self.bootstrap = None;
        self.phase = SessionPhase::ReauthRequired;
    }

    /// Build `POST /auth/logout` and drop local state immediately.
    pub fn begin_logout(&mut self) -> Option<MutationRequest> {
        let request = self.mutation(LOGOUT_PATH)?;
        self.bootstrap = None;
        self.phase = SessionPhase::LoggingOut;
        Some(request)
    }

    /// Logout finished locally, whatever happened upstream.
    pub fn finish_logout(&mut self) {
        self.bootstrap = None;
        self.phase = SessionPhase::LoggedOut;
    }
}

impl fmt::Debug for WebSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebSession")
            .field("phase", &self.phase)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use maktab_protocol::auth::{Assurance, AuthEnvironment, STEP_UP_MAX_AGE_SECS};
    use maktab_protocol::{ActorId, HomeRegion, TenantId};
    use uuid::Uuid;

    fn bootstrap_json(assurance: Assurance, auth_time: u64) -> String {
        serde_json::to_string(&SessionBootstrap {
            csrf_token: String::from("csrf-canary"),
            environment: AuthEnvironment::Qa,
            region: HomeRegion::Eu,
            tenant_id: TenantId(Uuid::from_u128(1)),
            actor_id: ActorId(Uuid::from_u128(2)),
            assurance,
            auth_time: UnixTime(auth_time),
            idle_expires_at: UnixTime(auth_time + 1_800),
            absolute_expires_at: UnixTime(auth_time + 43_200),
            external_identity_disclosure: false,
        })
        .unwrap()
    }

    #[test]
    fn bootstrap_policy_is_same_origin_and_no_store() {
        assert_eq!(BOOTSTRAP_FETCH.mode, "same-origin");
        assert_eq!(BOOTSTRAP_FETCH.credentials, "same-origin");
        assert_eq!(BOOTSTRAP_FETCH.cache, "no-store");
        assert_eq!(BOOTSTRAP_FETCH.path, "/auth/session");
    }

    #[test]
    fn bootstrap_holds_only_metadata_and_csrf_in_memory() {
        let mut session = WebSession::new();
        assert_eq!(session.phase(), SessionPhase::Anonymous);
        assert!(session.mutation("/api/x").is_none());
        session
            .apply_bootstrap_json(&bootstrap_json(Assurance::Password, 1_000))
            .unwrap();
        assert_eq!(session.phase(), SessionPhase::Active);
        let request = session.mutation("/api/x").unwrap();
        assert_eq!(
            request.headers,
            [("X-CSRF-Token", String::from("csrf-canary"))]
        );
        assert!(!format!("{session:?}").contains("csrf-canary"));
        assert!(!format!("{request:?}").contains("csrf-canary"));

        let mut with_token: serde_json::Value =
            serde_json::from_str(&bootstrap_json(Assurance::Password, 1_000)).unwrap();
        with_token["id_token"] = serde_json::Value::from("eyJ.leak.sig");
        let mut other = WebSession::new();
        assert_eq!(
            other.apply_bootstrap_json(&with_token.to_string()),
            Err(BootstrapError::Malformed)
        );
        assert_eq!(other.phase(), SessionPhase::Anonymous);
    }

    #[test]
    fn step_up_and_expiry_follow_server_metadata() {
        let mut session = WebSession::new();
        session
            .apply_bootstrap_json(&bootstrap_json(Assurance::Password, 1_000))
            .unwrap();
        assert!(session.needs_step_up(ReturnRoute::Admin, UnixTime(1_000)));
        assert!(!session.needs_step_up(ReturnRoute::Drive, UnixTime(1_000)));
        session
            .apply_bootstrap_json(&bootstrap_json(Assurance::Passkey, 1_000))
            .unwrap();
        assert!(!session.needs_step_up(ReturnRoute::Sign, UnixTime(1_000)));
        assert!(session.needs_step_up(
            ReturnRoute::Sign,
            UnixTime(1_000 + STEP_UP_MAX_AGE_SECS + 1)
        ));
        assert!(!session.is_expired(UnixTime(2_000)));
        assert!(session.is_expired(UnixTime(2_800)));
    }

    #[test]
    fn logout_and_reauth_clear_the_token() {
        let mut session = WebSession::new();
        session
            .apply_bootstrap_json(&bootstrap_json(Assurance::Mfa, 1_000))
            .unwrap();
        let logout = session.begin_logout().unwrap();
        assert_eq!(logout.path, LOGOUT_PATH);
        assert_eq!(logout.headers[0].0, CSRF_HEADER);
        assert_eq!(session.phase(), SessionPhase::LoggingOut);
        assert!(session.bootstrap().is_none());
        assert!(session.begin_logout().is_none());
        session.finish_logout();
        assert_eq!(session.phase(), SessionPhase::LoggedOut);

        session
            .apply_bootstrap_json(&bootstrap_json(Assurance::Mfa, 1_000))
            .unwrap();
        session.on_unauthorized();
        assert_eq!(session.phase(), SessionPhase::ReauthRequired);
        assert!(session.mutation("/api/x").is_none());
    }
}
