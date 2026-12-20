//! Regional browser sessions.
//!
//! - Opaque 32-byte handle in `__Host-maktab_session`; only its keyed MAC is stored.
//! - 30-minute idle and 12-hour absolute lifetimes, checked on every request together with
//!   the current organization binding version and membership.
//! - Every cookie-authenticated mutation, including `POST /auth/logout`, needs the exact
//!   regional `Origin` and a constant-time `X-CSRF-Token` match.
//! - Rotation on login and privilege change; organization change ends the session.
//! - Logout commits local revocation, closes streams and clears the cookie before any
//!   best-effort upstream `/token/revoke`. Upstream failure never restores a session.

use super::csrf::CsrfGuard;
use super::discovery::{DiscoveryCache, MAX_DOCUMENT_BYTES};
use super::oidc::RelyingPartyConfig;
use super::store::{StoreError, WebSessionRecord};
use super::AuthRuntime;
use crate::http::origin::{
    decode_handle, expired_host_cookie, host_cookie, read_cookie, with_auth_security_headers,
    HANDLE_BYTES, SESSION_COOKIE,
};
use crate::http::{Method, RequestHead, ResponseHead};
use core::fmt;
use maktab_crypto::{random_array, KeyPurpose, Mac32, SealedBox, SecretBytes, SecretString};
use maktab_protocol::auth::{
    Assurance, Issuer, OrgIdentityMode, SessionBootstrap, UnixTime, UpstreamSid,
    SESSION_ABSOLUTE_SECS, SESSION_IDLE_SECS,
};
use maktab_protocol::{ActorId, TenantId};
use serde_json::Value;
use std::sync::{Arc, Mutex, RwLock};
use uuid::Uuid;

/// Upstream `/token/revoke` attempts after local revocation has already committed.
pub const MAX_UPSTREAM_REVOKE_ATTEMPTS: usize = 3;

/// Live collaboration streams (WebSockets) that must close when a session ends.
pub trait StreamRegistry: Send + Sync {
    fn close_session_streams(&self, session_id: Uuid);
}

/// In-memory stream registry used by tests and single-process hosts.
#[derive(Debug, Default)]
pub struct InMemoryStreams {
    closed: Mutex<Vec<Uuid>>,
}

impl InMemoryStreams {
    pub fn closed(&self) -> Vec<Uuid> {
        self.closed
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

impl StreamRegistry for InMemoryStreams {
    fn close_session_streams(&self, session_id: Uuid) {
        self.closed
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(session_id);
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SessionError {
    Unauthenticated,
    Forbidden,
    Unavailable,
}

impl SessionError {
    pub const fn status(self) -> u16 {
        match self {
            Self::Unauthenticated => 401,
            Self::Forbidden => 403,
            Self::Unavailable => 503,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unauthenticated => "unauthenticated",
            Self::Forbidden => "forbidden",
            Self::Unavailable => "unavailable",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PrivilegeChange {
    RoleChanged,
    OrganizationChanged,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GrantKind {
    Refresh,
    Access,
}

impl GrantKind {
    pub const fn hint(self) -> &'static str {
        match self {
            Self::Refresh => "refresh_token",
            Self::Access => "access_token",
        }
    }

    fn from_hint(hint: &str) -> Option<Self> {
        match hint {
            "refresh_token" => Some(Self::Refresh),
            "access_token" => Some(Self::Access),
            _ => None,
        }
    }
}

/// Upstream grant retained only as a regional sealed secret for revocation/introspection.
pub struct UpstreamGrant {
    kind: GrantKind,
    token: SecretString,
}

impl UpstreamGrant {
    pub fn refresh(token: SecretString) -> Self {
        Self {
            kind: GrantKind::Refresh,
            token,
        }
    }

    pub fn access(token: SecretString) -> Self {
        Self {
            kind: GrantKind::Access,
            token,
        }
    }

    pub fn kind(&self) -> GrantKind {
        self.kind
    }

    pub fn token(&self) -> &SecretString {
        &self.token
    }

    fn encode(&self) -> SecretString {
        SecretString::new(format!("{}:{}", self.kind.hint(), self.token.expose()))
    }

    fn decode(bytes: &SecretBytes) -> Option<Self> {
        let text = core::str::from_utf8(bytes.expose()).ok()?;
        let (hint, token) = text.split_once(':')?;
        Some(Self {
            kind: GrantKind::from_hint(hint)?,
            token: SecretString::new(token),
        })
    }
}

impl fmt::Debug for UpstreamGrant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UpstreamGrant")
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

/// Verified login result handed to [`SessionManager::establish`].
pub struct NewSession {
    pub tenant: TenantId,
    pub actor: ActorId,
    pub issuer: Issuer,
    pub sid: UpstreamSid,
    pub assurance: Assurance,
    pub auth_time: UnixTime,
    pub binding_ver: u64,
    pub upstream_grant: Option<UpstreamGrant>,
}

/// A freshly minted session. `set_cookie` and `csrf_token` are delivered once.
pub struct EstablishedSession {
    pub record: WebSessionRecord,
    pub cookie_value: SecretString,
    pub set_cookie: String,
    pub csrf_token: SecretString,
}

impl fmt::Debug for EstablishedSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EstablishedSession")
            .field("session_id", &self.record.session_id)
            .finish_non_exhaustive()
    }
}

/// An authenticated request's session.
#[derive(Clone)]
pub struct ActiveSession {
    pub record: WebSessionRecord,
    handle: SecretBytes,
}

impl ActiveSession {
    pub fn session_id(&self) -> Uuid {
        self.record.session_id
    }

    pub fn tenant(&self) -> TenantId {
        self.record.tenant_id
    }

    pub fn actor(&self) -> ActorId {
        self.record.actor_id
    }
}

impl fmt::Debug for ActiveSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ActiveSession")
            .field("session_id", &self.record.session_id)
            .finish_non_exhaustive()
    }
}

fn emit_end(record: &WebSessionRecord, outcome: &'static str, reason: &'static str) {
    tracing::info!(
        name: "session.end",
        outcome,
        reason,
        tenant_id = record.tenant_id.0.as_u128(),
        actor_id = record.actor_id.0.as_u128()
    );
}

/// Other grants bound to an upstream session (S04-02 native grant families). Upstream
/// back-channel logout revokes them together with web sessions.
pub trait UpstreamSidRevocation: Send + Sync {
    /// Revoke every grant bound to `sid_mac` and return the stream ids to close.
    fn revoke_for_sid(&self, sid_mac: &Mac32, now: UnixTime) -> Result<Vec<Uuid>, StoreError>;
}

pub struct SessionManager {
    config: RelyingPartyConfig,
    runtime: AuthRuntime,
    csrf: CsrfGuard,
    discovery: Arc<DiscoveryCache>,
    sid_revocations: RwLock<Vec<Arc<dyn UpstreamSidRevocation>>>,
}

impl SessionManager {
    pub fn new(
        config: RelyingPartyConfig,
        runtime: AuthRuntime,
        discovery: Arc<DiscoveryCache>,
    ) -> Self {
        Self {
            csrf: CsrfGuard::new(runtime.keys.clone()),
            config,
            runtime,
            discovery,
            sid_revocations: RwLock::new(Vec::new()),
        }
    }

    /// Register grants that upstream `sid` logout must also revoke.
    pub fn add_sid_revocation(&self, revocation: Arc<dyn UpstreamSidRevocation>) {
        self.sid_revocations
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(revocation);
    }

    pub fn csrf(&self) -> &CsrfGuard {
        &self.csrf
    }

    fn handle_mac(&self, handle: &SecretBytes) -> Mac32 {
        self.runtime
            .keys
            .mac(KeyPurpose::SessionHandle, &[handle.expose()])
    }

    fn fresh_identifiers(&self) -> Result<(SecretBytes, Uuid), SessionError> {
        let rng = self.runtime.rng.as_ref();
        let handle =
            SecretBytes::random(rng, HANDLE_BYTES).map_err(|_| SessionError::Unavailable)?;
        let id: [u8; 16] = random_array(rng).map_err(|_| SessionError::Unavailable)?;
        Ok((handle, uuid::Builder::from_random_bytes(id).into_uuid()))
    }

    fn seal_grant(
        &self,
        session_id: Uuid,
        tenant: TenantId,
        grant: &UpstreamGrant,
    ) -> Result<SealedBox, SessionError> {
        self.runtime
            .keys
            .key(KeyPurpose::UpstreamBox)
            .seal(
                self.runtime.rng.as_ref(),
                &[session_id.as_bytes(), tenant.0.as_bytes()],
                grant.encode().expose().as_bytes(),
            )
            .map_err(|_| SessionError::Unavailable)
    }

    fn open_grant(&self, record: &WebSessionRecord) -> Option<UpstreamGrant> {
        let sealed = record.upstream_box.as_ref()?;
        let opened = self
            .runtime
            .keys
            .key(KeyPurpose::UpstreamBox)
            .open(
                &[record.session_id.as_bytes(), record.tenant_id.0.as_bytes()],
                sealed,
            )
            .ok()?;
        UpstreamGrant::decode(&opened)
    }

    fn issued(
        &self,
        record: WebSessionRecord,
        handle: &SecretBytes,
        csrf_token: SecretString,
    ) -> Result<EstablishedSession, SessionError> {
        let cookie_value = handle.to_base64url();
        let set_cookie = host_cookie(SESSION_COOKIE, cookie_value.expose())
            .map_err(|_| SessionError::Unavailable)?;
        Ok(EstablishedSession {
            record,
            cookie_value,
            set_cookie,
            csrf_token,
        })
    }

    /// End a session locally: commit revocation, then close its streams.
    fn end(
        &self,
        record: &WebSessionRecord,
        now: UnixTime,
        outcome: &'static str,
        reason: &'static str,
    ) -> Result<(), SessionError> {
        let revoked = self
            .runtime
            .store
            .revoke_session(&record.handle_mac, now)
            .map_err(|_| SessionError::Unavailable)?;
        if revoked.is_some() {
            self.runtime
                .streams
                .close_session_streams(record.session_id);
            emit_end(record, outcome, reason);
        }
        Ok(())
    }

    /// Mint a fresh session after login. Any session cookie the browser already presented
    /// is revoked first, so a planted (fixated) handle never becomes authenticated.
    pub fn establish(
        &self,
        new: NewSession,
        presented_cookie: Option<&str>,
    ) -> Result<EstablishedSession, SessionError> {
        let now = self.runtime.clock.now();
        if let Some(previous) = presented_cookie.and_then(decode_handle) {
            let previous_mac = self.handle_mac(&previous);
            if let Some(record) = self
                .runtime
                .store
                .find_session(&previous_mac)
                .map_err(|_| SessionError::Unavailable)?
            {
                self.end(&record, now, "revoked", "fixation")?;
            }
        }
        let (handle, session_id) = self.fresh_identifiers()?;
        let upstream_box = new
            .upstream_grant
            .as_ref()
            .map(|grant| self.seal_grant(session_id, new.tenant, grant))
            .transpose()?;
        let sid_mac = self.runtime.keys.mac(
            KeyPurpose::UpstreamSid,
            &[new.issuer.as_str().as_bytes(), new.sid.expose().as_bytes()],
        );
        let csrf_token = self.csrf.session_token(handle.expose(), session_id);
        let record = WebSessionRecord {
            handle_mac: self.handle_mac(&handle),
            session_id,
            tenant_id: new.tenant,
            actor_id: new.actor,
            issuer: new.issuer,
            sid_mac,
            csrf_mac: self.csrf.token_digest(csrf_token.expose()),
            assurance: new.assurance,
            auth_time: new.auth_time,
            binding_ver: new.binding_ver,
            idle_until: now.plus(SESSION_IDLE_SECS),
            absolute_until: now.plus(SESSION_ABSOLUTE_SECS),
            revoked_at: None,
            upstream_box,
        };
        self.runtime
            .store
            .insert_session(record.clone())
            .map_err(|_| SessionError::Unavailable)?;
        self.issued(record, &handle, csrf_token)
    }

    /// Resolve the session cookie and enforce revocation, lifetimes, binding version and
    /// membership. Extends the idle deadline (never past the absolute deadline).
    pub fn authenticate(&self, head: &RequestHead) -> Result<ActiveSession, SessionError> {
        self.config
            .site
            .verify_host(head)
            .map_err(|_| SessionError::Forbidden)?;
        let cookie = read_cookie(head, SESSION_COOKIE)
            .map_err(|_| SessionError::Unauthenticated)?
            .ok_or(SessionError::Unauthenticated)?;
        let handle = decode_handle(cookie).ok_or(SessionError::Unauthenticated)?;
        let handle_mac = self.handle_mac(&handle);
        let now = self.runtime.clock.now();
        let store = &self.runtime.store;
        let mut record = store
            .find_session(&handle_mac)
            .map_err(|_| SessionError::Unavailable)?
            .ok_or(SessionError::Unauthenticated)?;
        if record.revoked_at.is_some() {
            return Err(SessionError::Unauthenticated);
        }
        if now >= record.absolute_until {
            self.end(&record, now, "expired", "absolute_timeout")?;
            return Err(SessionError::Unauthenticated);
        }
        if now >= record.idle_until {
            self.end(&record, now, "expired", "idle_timeout")?;
            return Err(SessionError::Unauthenticated);
        }
        self.verify_binding_and_membership(&record, now)?;
        let idle_until = now.plus(SESSION_IDLE_SECS).min(record.absolute_until);
        store
            .touch_session(&handle_mac, idle_until)
            .map_err(|_| SessionError::Unavailable)?;
        record.idle_until = idle_until;
        Ok(ActiveSession { record, handle })
    }

    fn verify_binding_and_membership(
        &self,
        record: &WebSessionRecord,
        now: UnixTime,
    ) -> Result<(), SessionError> {
        let store = &self.runtime.store;
        let binding_current = record.issuer == self.config.issuer
            && store
                .binding_for_tenant(record.tenant_id)
                .map_err(|_| SessionError::Unavailable)?
                .is_some_and(|binding| {
                    binding.enabled
                        && binding.binding_ver == record.binding_ver
                        && binding.region == self.config.region()
                        && binding.environment == self.config.environment()
                        && binding.mode == OrgIdentityMode::DefaultHamzaSso
                });
        if !binding_current {
            self.end(record, now, "revoked", "binding_changed")?;
            return Err(SessionError::Unauthenticated);
        }
        let member = store
            .membership(record.tenant_id, record.actor_id)
            .map_err(|_| SessionError::Unavailable)?
            .is_some_and(|membership| membership.is_active());
        if !member {
            self.end(record, now, "revoked", "membership_changed")?;
            return Err(SessionError::Unauthenticated);
        }
        Ok(())
    }

    /// Same-origin `GET /auth/session`: opaque metadata and the CSRF token, never tokens.
    pub fn bootstrap(
        &self,
        head: &RequestHead,
    ) -> Result<(ResponseHead, SessionBootstrap), SessionError> {
        if head.method != Method::Get
            || head
                .single_header("sec-fetch-site")
                .map_err(|_| SessionError::Forbidden)?
                .is_some_and(|site| site != "same-origin")
        {
            return Err(SessionError::Forbidden);
        }
        let session = self.authenticate(head)?;
        let record = &session.record;
        let disclosure = self
            .runtime
            .store
            .binding_for_tenant(record.tenant_id)
            .map_err(|_| SessionError::Unavailable)?
            .is_some_and(|binding| binding.external_identity_disclosure());
        let token = self
            .csrf
            .session_token(session.handle.expose(), record.session_id);
        let bootstrap = SessionBootstrap {
            csrf_token: token.expose().to_owned(),
            environment: self.config.environment(),
            region: self.config.region(),
            tenant_id: record.tenant_id,
            actor_id: record.actor_id,
            assurance: record.assurance,
            auth_time: record.auth_time,
            idle_expires_at: record.idle_until,
            absolute_expires_at: record.absolute_until,
            external_identity_disclosure: disclosure,
        };
        let response = with_auth_security_headers(
            ResponseHead::new(200).with_header("content-type", "application/json"),
        );
        Ok((response, bootstrap))
    }

    /// Exact regional Origin, authenticated session, and constant-time CSRF match.
    pub fn verify_mutation(&self, head: &RequestHead) -> Result<ActiveSession, SessionError> {
        self.config
            .site
            .verify_mutation(head)
            .map_err(|_| SessionError::Forbidden)?;
        let session = self.authenticate(head)?;
        self.csrf
            .verify_request(head, &session.record.csrf_mac)
            .map_err(|_| SessionError::Forbidden)?;
        Ok(session)
    }

    /// Role change: mint a new handle, session id and CSRF token and revoke the old ones
    /// atomically (absolute deadline unchanged). Organization change: end the session.
    pub fn rotate(
        &self,
        current: &ActiveSession,
        change: PrivilegeChange,
    ) -> Result<Option<EstablishedSession>, SessionError> {
        let now = self.runtime.clock.now();
        if change == PrivilegeChange::OrganizationChanged {
            self.end(&current.record, now, "revoked", "org_change")?;
            return Ok(None);
        }
        if current.record.revoked_at.is_some() {
            return Err(SessionError::Unauthenticated);
        }
        if now >= current.record.absolute_until {
            self.end(&current.record, now, "expired", "absolute_timeout")?;
            return Err(SessionError::Unauthenticated);
        }
        if now >= current.record.idle_until {
            self.end(&current.record, now, "expired", "idle_timeout")?;
            return Err(SessionError::Unauthenticated);
        }
        self.verify_binding_and_membership(&current.record, now)?;
        let (handle, session_id) = self.fresh_identifiers()?;
        let upstream_box = self
            .open_grant(&current.record)
            .map(|grant| self.seal_grant(session_id, current.record.tenant_id, &grant))
            .transpose()?;
        let csrf_token = self.csrf.session_token(handle.expose(), session_id);
        let mut record = current.record.clone();
        record.handle_mac = self.handle_mac(&handle);
        record.session_id = session_id;
        record.csrf_mac = self.csrf.token_digest(csrf_token.expose());
        record.idle_until = now.plus(SESSION_IDLE_SECS).min(record.absolute_until);
        record.revoked_at = None;
        record.upstream_box = upstream_box;
        let rotated = self
            .runtime
            .store
            .rotate_session(&current.record.handle_mac, record.clone(), now)
            .map_err(|_| SessionError::Unavailable)?;
        if !rotated {
            return Err(SessionError::Unauthenticated);
        }
        self.runtime
            .streams
            .close_session_streams(current.record.session_id);
        emit_end(&current.record, "rotated", "privilege_change");
        self.issued(record, &handle, csrf_token).map(Some)
    }

    /// `POST /auth/logout`.
    pub fn logout(&self, head: &RequestHead) -> Result<ResponseHead, SessionError> {
        let _span = tracing::info_span!("session.end").entered();
        let session = self.verify_mutation(head)?;
        let now = self.runtime.clock.now();
        // 1. Commit local revocation.
        let revoked = self
            .runtime
            .store
            .revoke_session(&session.record.handle_mac, now)
            .map_err(|_| SessionError::Unavailable)?;
        // 2. Close live streams.
        self.runtime
            .streams
            .close_session_streams(session.record.session_id);
        // 3. Clear the cookie.
        let response = with_auth_security_headers(
            ResponseHead::new(303)
                .with_header("location", "/")
                .with_header("set-cookie", expired_host_cookie(SESSION_COOKIE)),
        );
        // 4. Best-effort upstream cleanup. Nothing here can restore the session.
        let upstream = match revoked.as_ref().and_then(|record| self.open_grant(record)) {
            Some(grant) => self.revoke_upstream(&grant),
            None => "none",
        };
        tracing::info!(
            name: "session.end",
            outcome = "revoked",
            reason = "logout",
            upstream,
            tenant_id = session.record.tenant_id.0.as_u128(),
            actor_id = session.record.actor_id.0.as_u128()
        );
        Ok(response)
    }

    fn revoke_upstream(&self, grant: &UpstreamGrant) -> &'static str {
        let Ok(metadata) = self
            .discovery
            .metadata(self.config.environment(), &self.config.issuer)
        else {
            return "failed";
        };
        let Some(endpoint) = metadata.revocation_endpoint else {
            return "unsupported";
        };
        let request = self.config.client_post(
            &endpoint,
            &[
                ("token", grant.token.expose()),
                ("token_type_hint", grant.kind.hint()),
            ],
        );
        for _ in 0..MAX_UPSTREAM_REVOKE_ATTEMPTS {
            if self
                .runtime
                .backchannel
                .send(&request)
                .is_ok_and(|response| response.status == 200)
            {
                return "revoked";
            }
        }
        "failed"
    }

    /// Targeted upstream logout for `(issuer, sid)`.
    pub fn revoke_upstream_sid(&self, sid: &UpstreamSid) -> Result<usize, SessionError> {
        let now = self.runtime.clock.now();
        let sid_mac = self.runtime.keys.mac(
            KeyPurpose::UpstreamSid,
            &[
                self.config.issuer.as_str().as_bytes(),
                sid.expose().as_bytes(),
            ],
        );
        let revoked = self
            .runtime
            .store
            .revoke_sessions_for_sid(&self.config.issuer, &sid_mac, now)
            .map_err(|_| SessionError::Unavailable)?;
        for record in &revoked {
            self.runtime
                .streams
                .close_session_streams(record.session_id);
            emit_end(record, "revoked", "upstream_logout");
        }
        let mut total = revoked.len();
        let revocations = self
            .sid_revocations
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        for revocation in revocations {
            let streams = revocation
                .revoke_for_sid(&sid_mac, now)
                .map_err(|_| SessionError::Unavailable)?;
            for stream in &streams {
                self.runtime.streams.close_session_streams(*stream);
            }
            total += streams.len();
        }
        Ok(total)
    }

    /// Authorized back-channel `/token/introspect` for an authenticated session. An
    /// inactive grant ends the session; an outage reports `Unavailable` and changes nothing.
    pub fn introspect(&self, session: &ActiveSession) -> Result<bool, SessionError> {
        let grant = self
            .open_grant(&session.record)
            .ok_or(SessionError::Unavailable)?;
        let metadata = self
            .discovery
            .metadata(self.config.environment(), &self.config.issuer)
            .map_err(|_| SessionError::Unavailable)?;
        let endpoint = metadata
            .introspection_endpoint
            .ok_or(SessionError::Unavailable)?;
        let request = self.config.client_post(
            &endpoint,
            &[
                ("token", grant.token.expose()),
                ("token_type_hint", grant.kind.hint()),
            ],
        );
        let response = self
            .runtime
            .backchannel
            .send(&request)
            .map_err(|_| SessionError::Unavailable)?;
        if response.status != 200
            || response.body.len() > MAX_DOCUMENT_BYTES
            || response.body.first() != Some(&b'{')
        {
            return Err(SessionError::Unavailable);
        }
        let active = serde_json::from_slice::<Value>(&response.body)
            .ok()
            .and_then(|document| document.get("active").and_then(Value::as_bool))
            .ok_or(SessionError::Unavailable)?;
        if !active {
            self.end(
                &session.record,
                self.runtime.clock.now(),
                "revoked",
                "upstream_inactive",
            )?;
        }
        Ok(active)
    }
}
