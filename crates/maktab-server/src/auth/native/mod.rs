//! S04-02 native authorization: RFC 8252 PKCE for `maktab-desktop` and `maktab-mobile`,
//! the RFC 8628 desktop fallback, RFC 9449 DPoP-bound regional access tokens, single-use
//! refresh families and remote device revocation.
//!
//! Every native request carries a fresh DPoP proof signed by the installation key. The
//! region binds that key's thumbprint to the transaction before the browser opens, to the
//! device and grant family at exchange, and to every access token (`cnf.jkt`). A copied
//! access or refresh string without the private key authorizes nothing.
//!
//! Upstream Hamza Labs tokens never leave the region: the ID token is verified exactly as
//! for the web client (signature first, issuer, audience/azp, nonce, times, subject, sid,
//! assurance), the upstream access token is discarded after `at_hash`, and an upstream
//! refresh token is kept only sealed for best-effort revocation.

pub mod association;
pub mod device_code;
pub mod exchange;
pub mod proof;
pub mod refresh;
pub mod resource;
pub mod revocation;
pub mod store;

use super::discovery::{DiscoveryCache, MAX_DOCUMENT_BYTES};
use super::oidc::Es256IdTokenVerifier;
use super::{AuthRuntime, OrgBinding, OrgHandle};
use crate::http::origin::{RegionalSite, CACHE_CONTROL_NO_STORE};
use crate::http::{
    form_encode, Method, OutboundRequest, OutboundResponse, RequestHead, ResponseHead,
};
use core::fmt;
use maktab_crypto::access_jwt::{
    AccessClaims, AccessTokenSigner, AccessTokenVerifier, Confirmation,
};
use maktab_crypto::dpop::Thumbprint;
use maktab_crypto::{random_array, KeyPurpose, Mac32, SecretBytes, SecretString};
use maktab_protocol::auth::{
    AuthEnvironment, ClientId, Issuer, LoginError, OrgIdentityMode, UnixTime, VerifiedSubject,
};
use maktab_protocol::native::{
    NativeClientKind, NativeError, NativeOutcome, NativePolicy, NativeTokenResponse,
    ACCESS_TOKEN_TTL_SECS, DPOP_TOKEN_TYPE, GRANT_FAMILY_MAX_SECS, REFRESH_IDLE_SECS,
};
use maktab_protocol::{ActorId, AuditEvent, DeviceId, HomeRegion, TenantId};
use proof::{ProofVerifier, DPOP_NONCE_HEADER};
use serde::Deserialize;
use std::sync::{Arc, Mutex};
use store::{
    DeviceRecord, DeviceStatus, GrantFamilyRecord, NativeStore, RefreshRecord, ReplayStore,
};
use uuid::Uuid;

/// Bytes in an opaque refresh secret.
pub const REFRESH_SECRET_BYTES: usize = 32;
const MAX_UPSTREAM_CODE_BYTES: usize = 512;

/// Emit one allowlisted native auth event. Names are literals; values are fixed codes and
/// opaque identifiers only.
macro_rules! native_event {
    ($name:literal, $outcome:expr, $reason:expr, $region:expr) => {
        tracing::info!(
            name: $name,
            outcome = $outcome.as_str(),
            reason = $reason,
            region = $region.as_str()
        )
    };
    ($name:literal, $outcome:expr, $reason:expr, $region:expr, $tenant:expr, $actor:expr) => {
        tracing::info!(
            name: $name,
            outcome = $outcome.as_str(),
            reason = $reason,
            region = $region.as_str(),
            tenant_id = $tenant.0.as_u128(),
            actor_id = $actor.0.as_u128()
        )
    };
}
pub(crate) use native_event;

/// Telemetry `reason` for a result: the error code, or `none`.
pub(crate) fn reason_of<T>(result: &Result<T, NativeError>) -> &'static str {
    match result {
        Ok(_) => "none",
        Err(error) => error.as_str(),
    }
}

/// Regional native-client configuration. Client identifiers are the S00-04
/// `maktab-desktop` / `maktab-mobile` registrations, supplied by deployment
/// configuration; an unconfigured client is disabled.
#[derive(Clone, Debug)]
pub struct NativeConfig {
    pub site: RegionalSite,
    pub issuer: Issuer,
    pub desktop_client: Option<ClientId>,
    pub mobile_client: Option<ClientId>,
    pub policy: NativePolicy,
}

impl NativeConfig {
    pub fn new(
        environment: AuthEnvironment,
        region: HomeRegion,
        desktop_client: Option<ClientId>,
        mobile_client: Option<ClientId>,
    ) -> Option<Self> {
        Some(Self {
            site: RegionalSite::new(environment, region)?,
            issuer: Issuer::registered(environment),
            desktop_client,
            mobile_client,
            policy: NativePolicy::for_region(region),
        })
    }

    /// Organization policy overrides. Sovereignty is clamped by region: a `me-ksa`
    /// deployment stays sovereign whatever the override says.
    pub fn with_policy(mut self, mut policy: NativePolicy) -> Self {
        policy.sovereign |= NativePolicy::for_region(self.region()).sovereign;
        self.policy = policy;
        self
    }

    pub fn environment(&self) -> AuthEnvironment {
        self.site.environment()
    }

    pub fn region(&self) -> HomeRegion {
        self.site.region()
    }

    pub fn client_id(&self, kind: NativeClientKind) -> Option<&ClientId> {
        match kind {
            NativeClientKind::Desktop => self.desktop_client.as_ref(),
            NativeClientKind::Mobile => self.mobile_client.as_ref(),
        }
    }

    /// Regional access-token issuer: the exact regional origin.
    pub fn access_issuer(&self) -> &'static str {
        self.site.origin()
    }

    /// Regional API audience.
    pub fn access_audience(&self) -> String {
        format!("{}/api", self.site.origin())
    }
}

/// One audit entry. S04-05 replaces the sink with the tamper-evident regional log.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AuditRecord {
    pub event: AuditEvent,
    pub tenant: TenantId,
    pub actor: ActorId,
    pub device: DeviceId,
    pub at: UnixTime,
}

pub trait AuditSink: Send + Sync {
    fn record(&self, record: AuditRecord);
}

#[derive(Debug, Default)]
pub struct InMemoryAudit {
    records: Mutex<Vec<AuditRecord>>,
}

impl InMemoryAudit {
    pub fn records(&self) -> Vec<AuditRecord> {
        self.records
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

impl AuditSink for InMemoryAudit {
    fn record(&self, record: AuditRecord) {
        self.records
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(record);
    }
}

/// Injected regional runtime for native grants.
#[derive(Clone)]
pub struct NativeRuntime {
    pub auth: AuthRuntime,
    pub store: Arc<dyn NativeStore>,
    pub replay: Arc<dyn ReplayStore>,
    pub signer: Arc<AccessTokenSigner>,
    pub access: Arc<AccessTokenVerifier>,
    pub audit: Arc<dyn AuditSink>,
}

/// Upstream back-channel logout for native grant families: registered with
/// [`crate::auth::session::SessionManager::add_sid_revocation`] so one upstream `sid`
/// logout ends web sessions and native families alike.
pub struct NativeSidRevocation {
    store: Arc<dyn NativeStore>,
    region: HomeRegion,
}

impl NativeSidRevocation {
    pub fn new(store: Arc<dyn NativeStore>, region: HomeRegion) -> Self {
        Self { store, region }
    }
}

impl super::session::UpstreamSidRevocation for NativeSidRevocation {
    fn revoke_for_sid(
        &self,
        sid_mac: &Mac32,
        now: UnixTime,
    ) -> Result<Vec<Uuid>, super::store::StoreError> {
        let revoked = self.store.revoke_families_for_sid(sid_mac, now)?;
        // Only a logout that actually ended native families is a native revocation;
        // most upstream sessions never had a native client.
        if !revoked.is_empty() {
            native_event!("native.revoke", NativeOutcome::Revoked, "none", self.region);
        }
        Ok(revoked)
    }
}

/// Verified login handed to [`NativeAuthority::issue_grant`].
pub(crate) struct NativeLogin {
    pub tenant: TenantId,
    pub actor: ActorId,
    pub client: NativeClientKind,
    pub jkt: Thumbprint,
    pub binding_ver: u64,
    pub subject: VerifiedSubject,
    pub upstream_refresh: Option<SecretString>,
}

/// Upstream token response, reduced to what the region keeps.
pub(crate) struct UpstreamTokens {
    pub id_token: SecretString,
    pub access_token: Option<SecretString>,
    pub refresh_token: Option<SecretString>,
}

/// Outcome of one upstream token-endpoint call.
pub(crate) enum UpstreamReply {
    Tokens(UpstreamTokens),
    /// Allowlisted OAuth error code (anything else maps to `other`).
    Error(&'static str),
    /// Transport failure or 5xx: retry later, never treated as an answer.
    Unreachable,
}

#[derive(Deserialize)]
struct RawTokens {
    id_token: Option<String>,
    access_token: Option<String>,
    refresh_token: Option<String>,
    token_type: Option<String>,
}

#[derive(Deserialize)]
struct RawError {
    error: Option<String>,
}

fn allowlisted_error(code: &str) -> &'static str {
    match code {
        "authorization_pending" => "authorization_pending",
        "slow_down" => "slow_down",
        "access_denied" => "access_denied",
        "expired_token" => "expired_token",
        "invalid_grant" => "invalid_grant",
        _ => "other",
    }
}

fn parse_upstream(response: &OutboundResponse) -> UpstreamReply {
    let json_body =
        response.body.len() <= MAX_DOCUMENT_BYTES && response.body.first() == Some(&b'{');
    match response.status {
        200 if json_body => {
            let Ok(raw) = serde_json::from_slice::<RawTokens>(&response.body) else {
                return UpstreamReply::Error("other");
            };
            let bearer_ok = raw
                .token_type
                .as_deref()
                .is_none_or(|token_type| token_type.eq_ignore_ascii_case("bearer"));
            let non_empty = |value: &Option<String>| value.as_deref().is_none_or(|v| !v.is_empty());
            match raw.id_token {
                Some(id_token)
                    if !id_token.is_empty()
                        && bearer_ok
                        && non_empty(&raw.access_token)
                        && non_empty(&raw.refresh_token) =>
                {
                    UpstreamReply::Tokens(UpstreamTokens {
                        id_token: SecretString::new(id_token),
                        access_token: raw.access_token.map(SecretString::new),
                        refresh_token: raw.refresh_token.map(SecretString::new),
                    })
                }
                _ => UpstreamReply::Error("other"),
            }
        }
        400 | 401 if json_body => serde_json::from_slice::<RawError>(&response.body)
            .ok()
            .and_then(|raw| raw.error)
            .map_or(UpstreamReply::Error("other"), |code| {
                UpstreamReply::Error(allowlisted_error(&code))
            }),
        400 | 401 => UpstreamReply::Error("other"),
        _ => UpstreamReply::Unreachable,
    }
}

/// Regional native authority: start, exchange, device code, refresh, resource guard and
/// device removal.
pub struct NativeAuthority {
    config: NativeConfig,
    runtime: NativeRuntime,
    discovery: Arc<DiscoveryCache>,
    id_tokens: Es256IdTokenVerifier,
    proofs: ProofVerifier,
}

impl fmt::Debug for NativeAuthority {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NativeAuthority")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl NativeAuthority {
    pub fn new(
        config: NativeConfig,
        runtime: NativeRuntime,
        discovery: Arc<DiscoveryCache>,
    ) -> Self {
        Self {
            id_tokens: Es256IdTokenVerifier::new(config.environment(), discovery.clone()),
            proofs: ProofVerifier::new(
                config.site,
                runtime.auth.keys.clone(),
                runtime.replay.clone(),
            ),
            config,
            runtime,
            discovery,
        }
    }

    pub fn config(&self) -> &NativeConfig {
        &self.config
    }

    pub fn proofs(&self) -> &ProofVerifier {
        &self.proofs
    }

    fn now(&self) -> UnixTime {
        self.runtime.auth.clock.now()
    }

    /// Published regional access-token verification keys.
    pub fn jwks(&self) -> serde_json::Value {
        self.runtime.access.jwks(self.now().secs())
    }

    /// Success head: `Cache-Control: private, no-store` and a fresh `DPoP-Nonce`.
    pub fn response(&self, status: u16) -> ResponseHead {
        ResponseHead::new(status)
            .with_header("cache-control", CACHE_CONTROL_NO_STORE)
            .with_header("pragma", "no-cache")
            .with_header(DPOP_NONCE_HEADER, self.proofs.nonces().issue(self.now()))
    }

    /// Error head. Resource errors carry an RFC 9449 `WWW-Authenticate: DPoP` challenge;
    /// `use_dpop_nonce` always carries the nonce to retry with.
    pub fn error_response(&self, error: NativeError, resource: bool) -> ResponseHead {
        let status = error.status(resource);
        let mut head = self.response(status);
        if status == 401 {
            head = head.with_header(
                "www-authenticate",
                format!("DPoP error=\"{}\", algs=\"ES256\"", error.as_str()),
            );
        }
        head
    }

    /// Exact method and path on the regional host, with no query string.
    fn check_request(
        &self,
        head: &RequestHead,
        method: Method,
        path: &str,
    ) -> Result<(), NativeError> {
        if head.method != method || head.path() != path || head.query().is_some() {
            return Err(NativeError::InvalidRequest);
        }
        self.config
            .site
            .verify_host(head)
            .map_err(|_| NativeError::InvalidRequest)
    }

    fn binding_ok(&self, binding: &OrgBinding) -> Result<(), NativeError> {
        if binding.region != self.config.region()
            || binding.environment != self.config.environment()
        {
            return Err(NativeError::PolicyDenied);
        }
        if !binding.enabled {
            return Err(NativeError::Unavailable);
        }
        match binding.mode {
            OrgIdentityMode::DefaultHamzaSso => Ok(()),
            // Pinned tenants use their domestic adapter (S04-03); never the global issuer.
            OrgIdentityMode::KsaLocalOnly => Err(NativeError::PolicyDenied),
        }
    }

    /// Local organization lookup before any upstream traffic.
    fn org_binding(&self, org: &OrgHandle) -> Result<OrgBinding, NativeError> {
        let binding = self
            .runtime
            .auth
            .store
            .org_binding(org)
            .map_err(|_| NativeError::Unavailable)?
            .ok_or(NativeError::InvalidRequest)?;
        self.binding_ok(&binding)?;
        Ok(binding)
    }

    /// Re-read the tenant binding and require the captured version.
    fn recheck_binding(&self, tenant: TenantId, binding_ver: u64) -> Result<(), NativeError> {
        let binding = self
            .runtime
            .auth
            .store
            .binding_for_tenant(tenant)
            .map_err(|_| NativeError::Unavailable)?
            .ok_or(NativeError::InvalidGrant)?;
        self.binding_ok(&binding)?;
        if binding.binding_ver == binding_ver {
            Ok(())
        } else {
            Err(NativeError::InvalidGrant)
        }
    }

    fn random_uuid(&self) -> Result<Uuid, NativeError> {
        let bytes: [u8; 16] =
            random_array(self.runtime.auth.rng.as_ref()).map_err(|_| NativeError::Unavailable)?;
        Ok(uuid::Builder::from_random_bytes(bytes).into_uuid())
    }

    fn random_secret(&self) -> Result<SecretBytes, NativeError> {
        SecretBytes::random(self.runtime.auth.rng.as_ref(), REFRESH_SECRET_BYTES)
            .map_err(|_| NativeError::Unavailable)
    }

    fn refresh_mac(&self, secret: &SecretBytes) -> Mac32 {
        self.runtime
            .auth
            .keys
            .mac(KeyPurpose::RefreshHandle, &[secret.expose()])
    }

    /// Public-client form POST (no client secret, `client_id` in the body).
    fn public_post(&self, url: &str, pairs: &[(&str, &str)]) -> OutboundRequest {
        OutboundRequest {
            method: Method::Post,
            url: url.to_owned(),
            headers: vec![
                (
                    String::from("content-type"),
                    String::from("application/x-www-form-urlencoded"),
                ),
                (String::from("accept"), String::from("application/json")),
            ],
            body: form_encode(pairs).into_bytes(),
            max_response_bytes: MAX_DOCUMENT_BYTES,
        }
    }

    fn upstream_token_call(&self, url: &str, pairs: &[(&str, &str)]) -> UpstreamReply {
        match self
            .runtime
            .auth
            .backchannel
            .send(&self.public_post(url, pairs))
        {
            Ok(response) => parse_upstream(&response),
            Err(_) => UpstreamReply::Unreachable,
        }
    }

    /// Verify the upstream ID token for a native public client.
    fn verify_id_token(
        &self,
        tokens: &UpstreamTokens,
        client: &ClientId,
        nonce_hash: Option<[u8; 32]>,
        code: Option<&str>,
    ) -> Result<VerifiedSubject, NativeError> {
        self.id_tokens
            .verify_for_client(
                &tokens.id_token,
                &self.config.issuer,
                client,
                nonce_hash,
                self.now(),
                super::oidc::TokenBinding {
                    code,
                    access_token: tokens.access_token.as_ref().map(SecretString::expose),
                },
            )
            .map_err(|error| match error {
                LoginError::Unavailable => NativeError::Unavailable,
                _ => NativeError::InvalidGrant,
            })
    }

    /// Exact `(iss, sub)` to a regional actor, then active membership and binding.
    fn resolve_member(
        &self,
        tenant: TenantId,
        binding_ver: u64,
        subject: &VerifiedSubject,
    ) -> Result<ActorId, NativeError> {
        let store = &self.runtime.auth.store;
        let actor = store
            .find_identity(&subject.iss, &subject.sub)
            .map_err(|_| NativeError::Unavailable)?
            .ok_or(NativeError::InvalidGrant)?;
        store
            .membership(tenant, actor)
            .map_err(|_| NativeError::Unavailable)?
            .filter(|membership| membership.is_active())
            .ok_or(NativeError::InvalidGrant)?;
        self.recheck_binding(tenant, binding_ver)?;
        Ok(actor)
    }

    fn mint_access(
        &self,
        family: &GrantFamilyRecord,
        actor: ActorId,
        now: UnixTime,
    ) -> Result<SecretString, NativeError> {
        let jti: [u8; 32] =
            random_array(self.runtime.auth.rng.as_ref()).map_err(|_| NativeError::Unavailable)?;
        let claims = AccessClaims {
            iss: self.config.access_issuer().to_owned(),
            aud: self.config.access_audience(),
            sub: actor,
            tenant_id: family.tenant_id,
            region: self.config.region(),
            device_id: family.device_id,
            sid: family.id,
            policy_ver: family.policy_ver,
            jti: maktab_crypto::base64url_encode(&jti),
            iat: now.secs(),
            exp: now.secs() + ACCESS_TOKEN_TTL_SECS,
            cnf: Confirmation {
                jkt: family.jkt.to_base64url(),
            },
        };
        self.runtime
            .signer
            .sign(&claims)
            .map_err(|_| NativeError::Unavailable)
    }

    fn token_response(
        &self,
        family: &GrantFamilyRecord,
        actor: ActorId,
        refresh: &SecretBytes,
        now: UnixTime,
    ) -> Result<NativeTokenResponse, NativeError> {
        let access = self.mint_access(family, actor, now)?;
        Ok(Self::token_response_with(&access, family, refresh))
    }

    /// Assemble a response from an already minted access token; cannot fail, so it is
    /// safe to call after a rotation has committed.
    fn token_response_with(
        access: &SecretString,
        family: &GrantFamilyRecord,
        refresh: &SecretBytes,
    ) -> NativeTokenResponse {
        NativeTokenResponse {
            access_token: access.expose().to_owned(),
            token_type: String::from(DPOP_TOKEN_TYPE),
            expires_in: ACCESS_TOKEN_TTL_SECS,
            refresh_token: refresh.to_base64url().expose().to_owned(),
            device_id: family.device_id,
        }
    }

    /// Enroll (or reuse) the device for this proof key, start a grant family and issue
    /// the first regional tokens. A revoked key, or a key enrolled by another member,
    /// requires re-enrollment with a fresh key.
    pub(crate) fn issue_grant(
        &self,
        login: NativeLogin,
    ) -> Result<NativeTokenResponse, NativeError> {
        let now = self.now();
        let store = &self.runtime.store;
        let existing = store
            .find_device_by_jkt(login.tenant, &login.jkt)
            .map_err(|_| NativeError::Unavailable)?;
        let device_id = match existing {
            Some(device) if device.is_active() && device.actor_id == login.actor => {
                device.device_id
            }
            Some(_) => return Err(NativeError::InvalidGrant),
            None => {
                let device_id = DeviceId(self.random_uuid()?);
                store
                    .insert_device(DeviceRecord {
                        tenant_id: login.tenant,
                        actor_id: login.actor,
                        device_id,
                        jkt: login.jkt,
                        client: login.client,
                        status: DeviceStatus::Active,
                        created_at: now,
                        revoked_at: None,
                    })
                    .map_err(|error| match error {
                        super::store::StoreError::Conflict => NativeError::InvalidGrant,
                        super::store::StoreError::Unavailable => NativeError::Unavailable,
                    })?;
                device_id
            }
        };
        let family_id = self.random_uuid()?;
        let keys = &self.runtime.auth.keys;
        let sid_mac = keys.mac(
            KeyPurpose::UpstreamSid,
            &[
                login.subject.iss.as_str().as_bytes(),
                login.subject.sid.expose().as_bytes(),
            ],
        );
        let upstream_box = login
            .upstream_refresh
            .as_ref()
            .map(|token| {
                keys.key(KeyPurpose::UpstreamBox).seal(
                    self.runtime.auth.rng.as_ref(),
                    &[b"native", family_id.as_bytes(), login.tenant.0.as_bytes()],
                    token.expose().as_bytes(),
                )
            })
            .transpose()
            .map_err(|_| NativeError::Unavailable)?;
        let absolute_until = now.plus(GRANT_FAMILY_MAX_SECS);
        let family = GrantFamilyRecord {
            id: family_id,
            tenant_id: login.tenant,
            device_id,
            sid_mac,
            jkt: login.jkt,
            policy_ver: login.binding_ver,
            assurance: login.subject.assurance,
            auth_time: login.subject.auth_time,
            absolute_until,
            revoked_at: None,
            upstream_box,
        };
        let refresh = self.random_secret()?;
        store
            .insert_family(
                family.clone(),
                RefreshRecord {
                    handle_mac: self.refresh_mac(&refresh),
                    family_id,
                    generation: 0,
                    spent_at: None,
                    idle_until: now.plus(REFRESH_IDLE_SECS).min(absolute_until),
                },
            )
            .map_err(|error| match error {
                super::store::StoreError::Conflict => NativeError::InvalidGrant,
                super::store::StoreError::Unavailable => NativeError::Unavailable,
            })?;
        self.token_response(&family, login.actor, &refresh, now)
    }

    /// Open a family's sealed upstream refresh token (for best-effort revocation).
    fn open_upstream(&self, family: &GrantFamilyRecord) -> Option<SecretString> {
        let sealed = family.upstream_box.as_ref()?;
        let opened = self
            .runtime
            .auth
            .keys
            .key(KeyPurpose::UpstreamBox)
            .open(
                &[
                    b"native",
                    family.id.as_bytes(),
                    family.tenant_id.0.as_bytes(),
                ],
                sealed,
            )
            .ok()?;
        String::from_utf8(opened.expose().to_vec())
            .ok()
            .map(SecretString::new)
    }
}

fn valid_upstream_code(code: &str) -> bool {
    !code.is_empty()
        && code.len() <= MAX_UPSTREAM_CODE_BYTES
        && code.bytes().all(|byte| byte.is_ascii_graphic())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response(status: u16, body: &str) -> OutboundResponse {
        OutboundResponse {
            status,
            headers: Vec::new(),
            body: body.as_bytes().to_vec(),
        }
    }

    #[test]
    fn upstream_replies_are_allowlisted() {
        assert!(matches!(
            parse_upstream(&response(400, r#"{"error":"slow_down"}"#)),
            UpstreamReply::Error("slow_down")
        ));
        assert!(matches!(
            parse_upstream(&response(400, r#"{"error":"CANARY injected"}"#)),
            UpstreamReply::Error("other")
        ));
        assert!(matches!(
            parse_upstream(&response(503, "{}")),
            UpstreamReply::Unreachable
        ));
        assert!(matches!(
            parse_upstream(&response(200, r#"{"access_token":"a"}"#)),
            UpstreamReply::Error("other")
        ));
        assert!(matches!(
            parse_upstream(&response(200, r#"{"id_token":"x","token_type":"mac"}"#)),
            UpstreamReply::Error("other")
        ));
        assert!(matches!(
            parse_upstream(&response(
                200,
                r#"{"id_token":"x","token_type":"Bearer","refresh_token":"r"}"#
            )),
            UpstreamReply::Tokens(_)
        ));
        assert!(valid_upstream_code("abc-123"));
        assert!(!valid_upstream_code("a b"));
        assert!(!valid_upstream_code(""));
    }
}
