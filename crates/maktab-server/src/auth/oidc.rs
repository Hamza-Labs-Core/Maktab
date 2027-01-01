//! Hamza Labs OIDC relying party: `POST /auth/start`, `GET /auth/callback` and the ES256
//! ID token verifier.
//!
//! Order of checks on the callback: strict query (no duplicates, no mixed success/error,
//! no unknown parameters), response `iss`, state MAC and browser binding, single atomic
//! consumption, binding version, back-channel code redemption with PKCE and confidential
//! client authentication, ES256 signature before any claim, exact claims, step-up, exact
//! `(iss, sub)` mapping, membership and binding recheck, then a fresh session.

use super::csrf::{CsrfGuard, CSRF_HEADER};
use super::discovery::{DiscoveryCache, ProviderMetadata, MAX_DOCUMENT_BYTES};
use super::session::{NewSession, SessionManager, UpstreamGrant};
use super::transactions::LoginTransactions;
use super::{AuthRuntime, OrgBinding, OrgHandle};
use crate::http::origin::{
    expired_host_cookie, host_cookie, read_cookie, with_auth_security_headers, RegionalSite,
    LOGIN_COOKIE, SESSION_COOKIE,
};
use crate::http::{
    form_encode, parse_query, percent_encode, Method, OutboundRequest, RequestHead, ResponseHead,
};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use core::fmt;
use maktab_crypto::jose::{parse_compact, verify_half_hash};
use maktab_crypto::{constant_time_eq, sha256, SecretString};
use maktab_protocol::auth::{
    Assurance, AuthEnvironment, ClientId, Issuer, LoginContext, LoginError, OrgIdentityMode,
    RegisteredUri, ReturnRoute, Subject, UnixTime, UpstreamSid, VerifiedSubject,
    MAX_CLOCK_SKEW_SECS,
};
use maktab_protocol::{HomeRegion, TenantId};
use serde::Deserialize;
use serde_json::Value;
use std::sync::Arc;

/// Scopes `maktab-web` may request. `openid` is mandatory and first.
pub const APPROVED_SCOPES: [&str; 3] = ["openid", "email", "profile"];
pub const START_PATH: &str = "/auth/start";
pub const CALLBACK_PATH: &str = "/auth/callback";
/// ID tokens older than this at the callback are rejected even if not yet expired.
pub const MAX_ID_TOKEN_AGE_SECS: u64 = 10 * 60;

/// Registered confidential `maktab-web` client for one environment and region.
#[derive(Clone)]
pub struct RelyingPartyConfig {
    pub site: RegionalSite,
    pub issuer: Issuer,
    pub client_id: ClientId,
    pub redirect: RegisteredUri,
    client_secret: SecretString,
    scopes: Vec<&'static str>,
}

impl RelyingPartyConfig {
    /// Configuration from the S00-04 registration. The secret comes from regional secret
    /// storage; nothing here is read from a request.
    pub fn registered(
        environment: AuthEnvironment,
        region: HomeRegion,
        client_secret: SecretString,
    ) -> Option<Self> {
        Some(Self {
            site: RegionalSite::new(environment, region)?,
            issuer: Issuer::registered(environment),
            client_id: ClientId::registered(environment, region)?,
            redirect: RegisteredUri::callback(environment, region)?,
            client_secret,
            scopes: vec!["openid"],
        })
    }

    /// Request `openid` plus approved scopes only.
    pub fn with_scopes(mut self, scopes: &[&'static str]) -> Result<Self, LoginError> {
        if scopes.first() != Some(&"openid")
            || !scopes.iter().all(|scope| APPROVED_SCOPES.contains(scope))
        {
            return Err(LoginError::InvalidTransaction);
        }
        let mut unique: Vec<&'static str> = Vec::with_capacity(scopes.len());
        for &scope in scopes {
            if !unique.contains(&scope) {
                unique.push(scope);
            }
        }
        self.scopes = unique;
        Ok(self)
    }

    pub fn environment(&self) -> AuthEnvironment {
        self.site.environment()
    }

    pub fn region(&self) -> HomeRegion {
        self.site.region()
    }

    pub fn scope(&self) -> String {
        self.scopes.join(" ")
    }

    /// Confidential back-channel POST using `client_secret_basic` (RFC 6749 section 2.3.1).
    pub(crate) fn client_post(&self, url: &str, pairs: &[(&str, &str)]) -> OutboundRequest {
        let credentials = format!(
            "{}:{}",
            percent_encode(self.client_id.as_str()),
            percent_encode(self.client_secret.expose())
        );
        OutboundRequest {
            method: Method::Post,
            url: url.to_owned(),
            headers: vec![
                (
                    String::from("authorization"),
                    format!("Basic {}", STANDARD.encode(credentials.as_bytes())),
                ),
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
}

impl fmt::Debug for RelyingPartyConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RelyingPartyConfig")
            .field("site", &self.site)
            .field("issuer", &self.issuer)
            .field("client_id", &self.client_id)
            .finish_non_exhaustive()
    }
}

/// Verifies an ID token against the transaction's expectations.
pub trait IdTokenVerifier {
    fn verify(
        &self,
        token: &SecretString,
        expected: &LoginContext,
        nonce_hash: [u8; 32],
        now: UnixTime,
    ) -> Result<VerifiedSubject, LoginError>;
}

/// Values the `c_hash` and `at_hash` claims must cover when present.
#[derive(Clone, Copy, Default)]
pub struct TokenBinding<'a> {
    pub code: Option<&'a str>,
    pub access_token: Option<&'a str>,
}

#[derive(Deserialize)]
struct RawClaims {
    iss: Option<String>,
    sub: Option<String>,
    aud: Option<Value>,
    azp: Option<String>,
    exp: Option<u64>,
    iat: Option<u64>,
    nbf: Option<u64>,
    nonce: Option<String>,
    auth_time: Option<u64>,
    amr: Option<Vec<String>>,
    sid: Option<String>,
    at_hash: Option<String>,
    c_hash: Option<String>,
}

/// `aud` must contain the client; with several audiences `azp` is mandatory, and a present
/// `azp` must be the client.
fn audience_ok(aud: Option<&Value>, azp: Option<&str>, client: &ClientId) -> bool {
    let audiences: Vec<&str> = match aud {
        Some(Value::String(single)) => vec![single.as_str()],
        Some(Value::Array(items)) => {
            let mut audiences = Vec::with_capacity(items.len());
            for item in items {
                match item.as_str() {
                    Some(audience) => audiences.push(audience),
                    None => return false,
                }
            }
            audiences
        }
        _ => return false,
    };
    if !audiences.contains(&client.as_str()) {
        return false;
    }
    match azp {
        Some(azp) => azp == client.as_str(),
        None => audiences.len() == 1,
    }
}

/// ES256 ID token verifier backed by the pinned discovery cache.
pub struct Es256IdTokenVerifier {
    environment: AuthEnvironment,
    discovery: Arc<DiscoveryCache>,
}

impl Es256IdTokenVerifier {
    pub fn new(environment: AuthEnvironment, discovery: Arc<DiscoveryCache>) -> Self {
        Self {
            environment,
            discovery,
        }
    }

    /// Verify signature first, then exact claims, then `c_hash`/`at_hash` when present.
    pub fn verify_bound(
        &self,
        token: &SecretString,
        expected: &LoginContext,
        nonce_hash: [u8; 32],
        now: UnixTime,
        binding: TokenBinding<'_>,
    ) -> Result<VerifiedSubject, LoginError> {
        self.verify_for_client(
            token,
            &expected.issuer,
            &expected.client,
            Some(nonce_hash),
            now,
            binding,
        )
    }

    /// Same checks for any registered client of the pinned issuer (S04-02 native public
    /// clients). `nonce_hash` is `None` only for the RFC 8628 device grant, which has no
    /// browser nonce; every other check is unchanged.
    pub fn verify_for_client(
        &self,
        token: &SecretString,
        issuer: &Issuer,
        client: &ClientId,
        nonce_hash: Option<[u8; 32]>,
        now: UnixTime,
        binding: TokenBinding<'_>,
    ) -> Result<VerifiedSubject, LoginError> {
        let jws = parse_compact(token.expose()).map_err(|_| LoginError::InvalidClaims)?;
        let key = self
            .discovery
            .signing_key(self.environment, issuer, jws.kid())
            .map_err(LoginError::from)?;
        let payload = key.verify(&jws).map_err(|_| LoginError::InvalidClaims)?;
        let claims: RawClaims =
            serde_json::from_slice(&payload).map_err(|_| LoginError::InvalidClaims)?;

        if claims.iss.as_deref() != Some(issuer.as_str()) {
            return Err(LoginError::InvalidIssuer);
        }
        let sub = Subject::new(claims.sub.as_deref().unwrap_or_default())?;
        if !audience_ok(claims.aud.as_ref(), claims.azp.as_deref(), client) {
            return Err(LoginError::InvalidClaims);
        }

        let now_secs = now.secs();
        let latest = now_secs.saturating_add(MAX_CLOCK_SKEW_SECS);
        let exp = claims.exp.ok_or(LoginError::InvalidClaims)?;
        let iat = claims.iat.ok_or(LoginError::InvalidClaims)?;
        if exp.saturating_add(MAX_CLOCK_SKEW_SECS) < now_secs
            || iat > latest
            || exp <= iat
            || now_secs.saturating_sub(iat) > MAX_ID_TOKEN_AGE_SECS
            || claims.nbf.is_some_and(|nbf| nbf > latest)
        {
            return Err(LoginError::InvalidClaims);
        }

        if let Some(nonce_hash) = nonce_hash {
            let nonce = claims.nonce.as_deref().ok_or(LoginError::InvalidClaims)?;
            if !constant_time_eq(&sha256(nonce.as_bytes()), &nonce_hash) {
                return Err(LoginError::InvalidClaims);
            }
        }

        let auth_time = claims.auth_time.ok_or(LoginError::InvalidClaims)?;
        if auth_time > latest {
            return Err(LoginError::InvalidClaims);
        }
        let amr = claims
            .amr
            .as_ref()
            .filter(|methods| !methods.is_empty())
            .ok_or(LoginError::InvalidClaims)?;
        let assurance = Assurance::from_amr(amr.iter().map(String::as_str));
        if assurance == Assurance::Unknown {
            return Err(LoginError::InvalidClaims);
        }
        let sid = UpstreamSid::new(claims.sid.as_deref().unwrap_or_default())?;

        if let Some(claim) = claims.c_hash.as_deref() {
            let Some(code) = binding.code else {
                return Err(LoginError::InvalidClaims);
            };
            if !verify_half_hash(claim, code) {
                return Err(LoginError::InvalidClaims);
            }
        }
        if let Some(claim) = claims.at_hash.as_deref() {
            let Some(access_token) = binding.access_token else {
                return Err(LoginError::InvalidClaims);
            };
            if !verify_half_hash(claim, access_token) {
                return Err(LoginError::InvalidClaims);
            }
        }

        Ok(VerifiedSubject {
            iss: issuer.clone(),
            sub,
            sid,
            auth_time: UnixTime(auth_time),
            assurance,
        })
    }
}

impl IdTokenVerifier for Es256IdTokenVerifier {
    fn verify(
        &self,
        token: &SecretString,
        expected: &LoginContext,
        nonce_hash: [u8; 32],
        now: UnixTime,
    ) -> Result<VerifiedSubject, LoginError> {
        self.verify_bound(token, expected, nonce_hash, now, TokenBinding::default())
    }
}

#[derive(Deserialize)]
struct RawTokenResponse {
    id_token: Option<String>,
    access_token: Option<String>,
    refresh_token: Option<String>,
    token_type: Option<String>,
}

struct TokenResponse {
    id_token: SecretString,
    access_token: Option<SecretString>,
    refresh_token: Option<SecretString>,
}

/// Rendered by the regional login page: the pre-login cookie, the synchronizer token and
/// whether the `me.` external identity disclosure must be shown and acknowledged.
pub struct LoginPreflight {
    pub response: ResponseHead,
    pub csrf_token: SecretString,
    pub external_identity_disclosure: bool,
}

impl fmt::Debug for LoginPreflight {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LoginPreflight")
            .field(
                "external_identity_disclosure",
                &self.external_identity_disclosure,
            )
            .finish_non_exhaustive()
    }
}

/// `POST /auth/start` input. The return route is an allowlisted enum, never a URL.
pub struct StartRequest<'a> {
    pub head: &'a RequestHead,
    pub org: &'a OrgHandle,
    pub return_route: ReturnRoute,
    pub disclosure_acknowledged: bool,
}

fn upstream_error(code: &str) -> LoginError {
    match code {
        "temporarily_unavailable" | "server_error" => LoginError::Unavailable,
        _ => LoginError::InvalidTransaction,
    }
}

pub struct OidcRelyingParty {
    config: RelyingPartyConfig,
    runtime: AuthRuntime,
    discovery: Arc<DiscoveryCache>,
    transactions: LoginTransactions,
    csrf: CsrfGuard,
    verifier: Es256IdTokenVerifier,
    sessions: SessionManager,
}

impl OidcRelyingParty {
    pub fn new(
        config: RelyingPartyConfig,
        runtime: AuthRuntime,
        discovery: Arc<DiscoveryCache>,
    ) -> Self {
        Self {
            transactions: LoginTransactions::new(runtime.clone()),
            csrf: CsrfGuard::new(runtime.keys.clone()),
            verifier: Es256IdTokenVerifier::new(config.environment(), discovery.clone()),
            sessions: SessionManager::new(config.clone(), runtime.clone(), discovery.clone()),
            config,
            runtime,
            discovery,
        }
    }

    pub fn config(&self) -> &RelyingPartyConfig {
        &self.config
    }

    pub fn sessions(&self) -> &SessionManager {
        &self.sessions
    }

    pub fn verifier(&self) -> &Es256IdTokenVerifier {
        &self.verifier
    }

    /// Generic bilingual error page head: `400` or `503`, no-store, login cookie cleared.
    pub fn error_response(error: LoginError) -> ResponseHead {
        let status = match error {
            LoginError::Unavailable => 503,
            LoginError::InvalidTransaction
            | LoginError::InvalidIssuer
            | LoginError::InvalidClaims
            | LoginError::StepUp => 400,
        };
        with_auth_security_headers(
            ResponseHead::new(status).with_header("set-cookie", expired_host_cookie(LOGIN_COOKIE)),
        )
    }

    /// Resolve the organization binding locally. Unknown organizations, the wrong
    /// regional host or environment, disabled bindings and pinned (`KsaLocalOnly`) tenants
    /// fail here, before any discovery or other network traffic.
    fn check_binding(&self, org: &OrgHandle) -> Result<OrgBinding, LoginError> {
        let binding = self
            .runtime
            .store
            .org_binding(org)
            .map_err(|_| LoginError::Unavailable)?
            .ok_or(LoginError::InvalidTransaction)?;
        self.check_binding_policy(&binding)?;
        Ok(binding)
    }

    fn check_binding_policy(&self, binding: &OrgBinding) -> Result<(), LoginError> {
        if binding.region != self.config.region()
            || binding.environment != self.config.environment()
        {
            return Err(LoginError::InvalidTransaction);
        }
        if !binding.enabled {
            return Err(LoginError::Unavailable);
        }
        match binding.mode {
            OrgIdentityMode::DefaultHamzaSso => Ok(()),
            // The approved domestic adapter (S04-03) owns these tenants; the default
            // global issuer is never contacted for them.
            OrgIdentityMode::KsaLocalOnly => Err(LoginError::Unavailable),
        }
    }

    /// Re-read the binding and require the version captured at start.
    fn recheck_binding(&self, tenant: TenantId, binding_ver: u64) -> Result<(), LoginError> {
        let binding = self
            .runtime
            .store
            .binding_for_tenant(tenant)
            .map_err(|_| LoginError::Unavailable)?
            .ok_or(LoginError::InvalidTransaction)?;
        self.check_binding_policy(&binding)?;
        if binding.binding_ver == binding_ver {
            Ok(())
        } else {
            Err(LoginError::InvalidTransaction)
        }
    }

    /// `GET /auth/login`: local binding check, pre-login cookie and synchronizer token.
    pub fn preflight(
        &self,
        head: &RequestHead,
        org: &OrgHandle,
    ) -> Result<LoginPreflight, LoginError> {
        if head.method != Method::Get {
            return Err(LoginError::InvalidTransaction);
        }
        self.config
            .site
            .verify_host(head)
            .map_err(|_| LoginError::InvalidTransaction)?;
        let binding = self.check_binding(org)?;
        let prelogin = self
            .csrf
            .issue_prelogin(self.runtime.rng.as_ref())
            .map_err(|_| LoginError::Unavailable)?;
        let cookie = host_cookie(LOGIN_COOKIE, prelogin.binding.expose())
            .map_err(|_| LoginError::Unavailable)?;
        Ok(LoginPreflight {
            response: with_auth_security_headers(
                ResponseHead::new(200).with_header("set-cookie", cookie),
            ),
            csrf_token: prelogin.token,
            external_identity_disclosure: binding.external_identity_disclosure(),
        })
    }

    /// `POST /auth/start`.
    pub fn start(&self, request: &StartRequest<'_>) -> Result<ResponseHead, LoginError> {
        let _span = tracing::info_span!("auth.start").entered();
        let result = self.start_inner(request);
        match &result {
            Ok(_) => tracing::info!(
                name: "auth.start",
                outcome = "started",
                environment = self.config.environment().as_str()
            ),
            Err(error) => tracing::warn!(
                name: "auth.start",
                outcome = "rejected",
                reason = error.as_str(),
                environment = self.config.environment().as_str()
            ),
        }
        result
    }

    fn start_inner(&self, request: &StartRequest<'_>) -> Result<ResponseHead, LoginError> {
        let head = request.head;
        self.config
            .site
            .verify_mutation(head)
            .map_err(|_| LoginError::InvalidTransaction)?;
        if head.path() != START_PATH || head.query().is_some() {
            return Err(LoginError::InvalidTransaction);
        }
        let binding = self.check_binding(request.org)?;
        if binding.external_identity_disclosure() && !request.disclosure_acknowledged {
            return Err(LoginError::InvalidTransaction);
        }
        let prelogin = read_cookie(head, LOGIN_COOKIE)
            .map_err(|_| LoginError::InvalidTransaction)?
            .ok_or(LoginError::InvalidTransaction)?;
        let token = head
            .single_header(CSRF_HEADER)
            .map_err(|_| LoginError::InvalidTransaction)?
            .ok_or(LoginError::InvalidTransaction)?;
        if !self.csrf.verify_prelogin(prelogin, token) {
            return Err(LoginError::InvalidTransaction);
        }

        // Only now may the configured issuer be contacted.
        let metadata = self
            .discovery
            .metadata(self.config.environment(), &self.config.issuer)?;
        let context = LoginContext {
            tenant: binding.tenant,
            region: binding.region,
            binding_ver: binding.binding_ver,
            issuer: self.config.issuer.clone(),
            client: self.config.client_id.clone(),
            redirect: self.config.redirect,
        };
        let issued = self.transactions.create(&context, request.return_route)?;
        let scope = self.config.scope();
        let query = form_encode(&[
            ("response_type", "code"),
            ("client_id", self.config.client_id.as_str()),
            ("redirect_uri", self.config.redirect.as_str()),
            ("scope", scope.as_str()),
            ("state", issued.state.expose()),
            ("nonce", issued.nonce.expose()),
            ("code_challenge", issued.code_challenge.as_str()),
            ("code_challenge_method", "S256"),
        ]);
        let location = format!("{}?{query}", metadata.authorization_endpoint);
        let cookie = host_cookie(LOGIN_COOKIE, issued.browser_binding.expose())
            .map_err(|_| LoginError::Unavailable)?;
        Ok(with_auth_security_headers(
            ResponseHead::new(303)
                .with_header("location", location)
                .with_header("set-cookie", cookie),
        ))
    }

    /// `GET /auth/callback`.
    pub fn callback(&self, head: &RequestHead) -> Result<ResponseHead, LoginError> {
        let _span = tracing::info_span!("auth.callback").entered();
        match self.callback_inner(head) {
            Ok((response, tenant, actor)) => {
                tracing::info!(
                    name: "auth.callback",
                    outcome = "established",
                    environment = self.config.environment().as_str(),
                    region = self.config.region().as_str(),
                    tenant_id = tenant.0.as_u128(),
                    actor_id = actor.0.as_u128()
                );
                Ok(response)
            }
            Err(error) => {
                tracing::warn!(
                    name: "auth.callback",
                    outcome = "rejected",
                    reason = error.as_str(),
                    environment = self.config.environment().as_str(),
                    region = self.config.region().as_str()
                );
                Err(error)
            }
        }
    }

    fn callback_inner(
        &self,
        head: &RequestHead,
    ) -> Result<(ResponseHead, TenantId, maktab_protocol::ActorId), LoginError> {
        if head.method != Method::Get || head.path() != CALLBACK_PATH {
            return Err(LoginError::InvalidTransaction);
        }
        self.config
            .site
            .verify_host(head)
            .map_err(|_| LoginError::InvalidTransaction)?;
        let params = parse_query(head.query().unwrap_or_default())
            .map_err(|_| LoginError::InvalidTransaction)?;
        let mut code = None;
        let mut state = None;
        let mut issuer = None;
        let mut error = None;
        for (name, value) in &params {
            match name.as_str() {
                "code" => code = Some(value.as_str()),
                "state" => state = Some(value.as_str()),
                "iss" => issuer = Some(value.as_str()),
                "error" => error = Some(value.as_str()),
                "error_description" | "error_uri" | "session_state" => {}
                _ => return Err(LoginError::InvalidTransaction),
            }
        }
        if code.is_some() == error.is_some() {
            // Both (mixed success and error) or neither.
            return Err(LoginError::InvalidTransaction);
        }
        if issuer.is_some_and(|value| value != self.config.issuer.as_str()) {
            return Err(LoginError::InvalidIssuer);
        }
        let state = state.ok_or(LoginError::InvalidTransaction)?;
        let browser = read_cookie(head, LOGIN_COOKIE)
            .map_err(|_| LoginError::InvalidTransaction)?
            .ok_or(LoginError::InvalidTransaction)?;

        let consumed = self.transactions.consume(
            state,
            browser,
            &self.config.issuer,
            &self.config.client_id,
            self.config.region(),
        )?;
        if let Some(error) = error {
            return Err(upstream_error(error));
        }
        let code = code.ok_or(LoginError::InvalidTransaction)?;
        let record = &consumed.record;
        self.recheck_binding(record.tenant_id, record.binding_ver)?;

        let metadata = self
            .discovery
            .metadata(self.config.environment(), &self.config.issuer)?;
        if metadata.authorization_response_iss_parameter_supported && issuer.is_none() {
            return Err(LoginError::InvalidIssuer);
        }
        let tokens = self.exchange_code(&metadata, code, &consumed.verifier)?;
        let context = LoginContext {
            tenant: record.tenant_id,
            region: record.region,
            binding_ver: record.binding_ver,
            issuer: self.config.issuer.clone(),
            client: self.config.client_id.clone(),
            redirect: self.config.redirect,
        };
        let now = self.runtime.clock.now();
        let subject = self.verifier.verify_bound(
            &tokens.id_token,
            &context,
            *record.nonce_hash.as_bytes(),
            now,
            TokenBinding {
                code: Some(code),
                access_token: tokens.access_token.as_ref().map(SecretString::expose),
            },
        )?;
        if record.return_route.requires_step_up()
            && !subject.assurance.satisfies_step_up(subject.auth_time, now)
        {
            return Err(LoginError::StepUp);
        }

        // Exact, case-sensitive (iss, sub). Email and other claims are never consulted.
        let store = &self.runtime.store;
        let actor = store
            .find_identity(&subject.iss, &subject.sub)
            .map_err(|_| LoginError::Unavailable)?
            .ok_or(LoginError::InvalidClaims)?;
        store
            .membership(record.tenant_id, actor)
            .map_err(|_| LoginError::Unavailable)?
            .filter(|membership| membership.is_active())
            .ok_or(LoginError::InvalidClaims)?;
        self.recheck_binding(record.tenant_id, record.binding_ver)?;

        let upstream_grant = match (tokens.refresh_token, tokens.access_token) {
            (Some(token), _) => Some(UpstreamGrant::refresh(token)),
            (None, Some(token)) => Some(UpstreamGrant::access(token)),
            (None, None) => None,
        };
        let presented_session =
            read_cookie(head, SESSION_COOKIE).map_err(|_| LoginError::InvalidTransaction)?;
        let established = self
            .sessions
            .establish(
                NewSession {
                    tenant: record.tenant_id,
                    actor,
                    issuer: subject.iss,
                    sid: subject.sid,
                    assurance: subject.assurance,
                    auth_time: subject.auth_time,
                    binding_ver: record.binding_ver,
                    upstream_grant,
                },
                presented_session,
            )
            .map_err(|_| LoginError::Unavailable)?;
        let response = with_auth_security_headers(
            ResponseHead::new(303)
                .with_header("location", record.return_route.path())
                .with_header("set-cookie", expired_host_cookie(LOGIN_COOKIE))
                .with_header("set-cookie", established.set_cookie.clone()),
        );
        Ok((response, record.tenant_id, actor))
    }

    /// Redeem the code once at the pinned token endpoint with the original redirect,
    /// the PKCE verifier and confidential client authentication.
    fn exchange_code(
        &self,
        metadata: &ProviderMetadata,
        code: &str,
        verifier: &SecretString,
    ) -> Result<TokenResponse, LoginError> {
        let request = self.config.client_post(
            &metadata.token_endpoint,
            &[
                ("grant_type", "authorization_code"),
                ("code", code),
                ("redirect_uri", self.config.redirect.as_str()),
                ("code_verifier", verifier.expose()),
            ],
        );
        let response = self
            .runtime
            .backchannel
            .send(&request)
            .map_err(|_| LoginError::Unavailable)?;
        match response.status {
            200 => {}
            400 | 401 => return Err(LoginError::InvalidTransaction),
            _ => return Err(LoginError::Unavailable),
        }
        if response.body.len() > MAX_DOCUMENT_BYTES || response.body.first() != Some(&b'{') {
            return Err(LoginError::Unavailable);
        }
        let raw: RawTokenResponse =
            serde_json::from_slice(&response.body).map_err(|_| LoginError::Unavailable)?;
        let id_token = raw
            .id_token
            .filter(|token| !token.is_empty())
            .ok_or(LoginError::InvalidClaims)?;
        if raw.access_token.as_deref().is_some_and(str::is_empty)
            || raw.refresh_token.as_deref().is_some_and(str::is_empty)
        {
            return Err(LoginError::InvalidClaims);
        }
        if raw.access_token.is_some()
            && !raw
                .token_type
                .as_deref()
                .is_some_and(|token_type| token_type.eq_ignore_ascii_case("bearer"))
        {
            return Err(LoginError::InvalidClaims);
        }
        if raw
            .token_type
            .as_deref()
            .is_some_and(|token_type| !token_type.eq_ignore_ascii_case("bearer"))
        {
            return Err(LoginError::InvalidClaims);
        }
        Ok(TokenResponse {
            id_token: SecretString::new(id_token),
            access_token: raw.access_token.map(SecretString::new),
            refresh_token: raw.refresh_token.map(SecretString::new),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scopes_are_openid_plus_approved_only() {
        let config = RelyingPartyConfig::registered(
            AuthEnvironment::Qa,
            HomeRegion::Eu,
            SecretString::new("client-secret"),
        )
        .unwrap();
        assert_eq!(config.scope(), "openid");
        assert!(!format!("{config:?}").contains("client-secret"));
        let wider = config
            .clone()
            .with_scopes(&["openid", "profile", "openid"])
            .unwrap();
        assert_eq!(wider.scope(), "openid profile");
        assert!(config
            .clone()
            .with_scopes(&["openid", "offline_access"])
            .is_err());
        assert!(config.clone().with_scopes(&["email"]).is_err());
        assert!(config.clone().with_scopes(&["openid", "admin"]).is_err());
        assert!(config.with_scopes(&[]).is_err());
        assert!(RelyingPartyConfig::registered(
            AuthEnvironment::Qa,
            HomeRegion::Ae,
            SecretString::new("x")
        )
        .is_none());
    }

    #[test]
    fn audience_rules() {
        let client = ClientId::registered(AuthEnvironment::Qa, HomeRegion::Eu).unwrap();
        let id = client.as_str();
        let single = Value::from(id);
        let many = serde_json::json!([id, "other"]);
        assert!(audience_ok(Some(&single), None, &client));
        assert!(audience_ok(Some(&single), Some(id), &client));
        assert!(!audience_ok(Some(&single), Some("other"), &client));
        assert!(!audience_ok(Some(&many), None, &client));
        assert!(audience_ok(Some(&many), Some(id), &client));
        assert!(!audience_ok(Some(&Value::from("other")), None, &client));
        assert!(!audience_ok(
            Some(&serde_json::json!([id, 5])),
            Some(id),
            &client
        ));
        assert!(!audience_ok(None, None, &client));
    }

    #[test]
    fn client_authentication_uses_basic_credentials() {
        let config = RelyingPartyConfig::registered(
            AuthEnvironment::Stage,
            HomeRegion::Us,
            SecretString::new("s3cr:et"),
        )
        .unwrap();
        let request = config.client_post("https://auth.stage.hamzalabs.dev/token", &[("a", "b")]);
        let expected = STANDARD.encode("7c8f4aee-569a-4343-975a-068915691bff:s3cr%3Aet");
        assert_eq!(
            request.header("authorization"),
            Some(format!("Basic {expected}").as_str())
        );
        assert_eq!(request.body, b"a=b");
        assert_eq!(upstream_error("server_error"), LoginError::Unavailable);
        assert_eq!(
            upstream_error("access_denied"),
            LoginError::InvalidTransaction
        );
    }
}
