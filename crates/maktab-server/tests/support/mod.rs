//! Synthetic Hamza Labs issuer, regional harness and request helpers.
//!
//! Nothing here contacts a network: the fake issuer implements [`BackChannel`] in process.
//! Every key, secret, code and token is generated at runtime from the operating system
//! random source.

#![allow(dead_code)]

pub mod native;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use maktab_crypto::jose::oidc_half_hash;
use maktab_crypto::p256::ecdsa::signature::Signer;
use maktab_crypto::p256::ecdsa::{Signature, SigningKey};
use maktab_crypto::{
    base64url_encode, pkce_s256_challenge, OsRandom, RegionalKeyring, SecretBytes, SecretString,
    SecureRandom,
};
use maktab_protocol::auth::{
    AuthEnvironment, Issuer, LoginError, OrgIdentityMode, ReturnRoute, SessionBootstrap, Subject,
    UnixTime,
};
use maktab_protocol::{ActorId, HomeRegion, TenantId, WorkspaceRole};
use maktab_server::auth::csrf::CSRF_HEADER;
use maktab_server::auth::discovery::{DiscoveryCache, DISCOVERY_PATH, JWKS_PATH};
use maktab_server::auth::ledger::{IdentityRecorder, ObjectLockedIdentityLedger};
use maktab_server::auth::oidc::{OidcRelyingParty, RelyingPartyConfig, StartRequest, START_PATH};
use maktab_server::auth::session::{ActiveSession, InMemoryStreams, SessionError};
use maktab_server::auth::store::InMemoryAuthStore;
use maktab_server::auth::{AuthRuntime, MemberStatus, Membership, OrgBinding, OrgHandle};
use maktab_server::clock::{Clock, ManualClock};
use maktab_server::http::origin::{RegionalSite, LOGIN_COOKIE, SESSION_COOKIE};
use maktab_server::http::{
    form_encode, parse_query, percent_encode, BackChannel, Method, OutboundRequest,
    OutboundResponse, RequestHead, ResponseHead, TransportError,
};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use uuid::Uuid;

/// Fixed fake-clock start (2030-03-17).
pub const START_TIME: u64 = 1_900_000_000;
pub const FIRST_KID: &str = "synthetic-key-1";

/// 32 random bytes as base64url, generated at runtime.
pub fn random_token() -> String {
    base64url_encode(&OsRandom.generate(32).unwrap())
}

/// Runtime-generated P-256 signing key.
pub fn signing_key() -> SigningKey {
    loop {
        let candidate = OsRandom.generate(32).unwrap();
        if let Ok(key) = SigningKey::from_slice(&candidate) {
            return key;
        }
    }
}

pub fn public_jwk(key: &SigningKey, kid: &str) -> Value {
    let point = key.verifying_key().to_sec1_point(false);
    let bytes = point.as_bytes();
    json!({
        "kty": "EC",
        "crv": "P-256",
        "kid": kid,
        "use": "sig",
        "alg": "ES256",
        "x": base64url_encode(&bytes[1..33]),
        "y": base64url_encode(&bytes[33..65]),
    })
}

pub fn sign_compact(key: &SigningKey, header: &Value, payload: &Value) -> String {
    sign_raw_compact(key, &header.to_string(), &payload.to_string())
}

/// Preserve the exact JSON bytes for duplicate-member fixtures.
pub fn sign_raw_compact(key: &SigningKey, header: &str, payload: &str) -> String {
    let input = format!(
        "{}.{}",
        base64url_encode(header.as_bytes()),
        base64url_encode(payload.as_bytes())
    );
    let signature: Signature = key.sign(input.as_bytes());
    format!("{input}.{}", base64url_encode(&signature.to_bytes()))
}

fn json_response(status: u16, body: &Value, headers: &[(&str, &str)]) -> OutboundResponse {
    let mut all = vec![(
        String::from("content-type"),
        String::from("application/json"),
    )];
    all.extend(
        headers
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned())),
    );
    OutboundResponse {
        status,
        headers: all,
        body: body.to_string().into_bytes(),
    }
}

fn form_of(request: &OutboundRequest) -> HashMap<String, String> {
    std::str::from_utf8(&request.body)
        .ok()
        .and_then(|body| parse_query(body).ok())
        .unwrap_or_default()
        .into_iter()
        .collect()
}

fn apply_patch(target: &mut Value, patch: &Map<String, Value>) {
    let Some(object) = target.as_object_mut() else {
        return;
    };
    for (name, value) in patch {
        if value.is_null() {
            object.remove(name);
        } else {
            object.insert(name.clone(), value.clone());
        }
    }
}

#[derive(Clone)]
struct CodeGrant {
    client_id: String,
    redirect_uri: String,
    challenge: String,
    nonce: String,
    subject: String,
    used: bool,
}

/// Tokens the fake issuer handed out, for canary and revocation assertions.
#[derive(Clone, Debug)]
pub struct IssuedTokens {
    pub code: String,
    pub id_token: String,
    pub access_token: String,
    pub refresh_token: Option<String>,
}

struct IdpState {
    private_keys: HashMap<String, SigningKey>,
    published: Vec<String>,
    extra_jwks: Vec<Value>,
    active_kid: String,
    jwks_version: u64,
    jwks_cache_control: String,
    discovery_patch: Map<String, Value>,
    discovery_status: u16,
    claim_patch: Map<String, Value>,
    header_patch: Map<String, Value>,
    unpublished_signer: bool,
    amr: Vec<String>,
    auth_age: u64,
    sid: String,
    issue_refresh: bool,
    token_status: Option<u16>,
    outage: bool,
    jwks_outage: bool,
    revoke_outage: bool,
    introspect_outage: bool,
    introspect_active: bool,
    codes: HashMap<String, CodeGrant>,
    urls: Vec<String>,
    jwks_fetches: usize,
    jwks_not_modified: usize,
    exchanges: usize,
    revoke_attempts: usize,
    revoked: Vec<(String, String)>,
    issued: Vec<IssuedTokens>,
}

/// In-process stand-in for `https://auth{,.stage,.qa}.hamzalabs.dev`.
pub struct FakeIdp {
    region: HomeRegion,
    environment: AuthEnvironment,
    issuer: String,
    client_id: String,
    client_secret: String,
    clock: Arc<ManualClock>,
    state: Mutex<IdpState>,
}

impl FakeIdp {
    pub fn new(
        environment: AuthEnvironment,
        region: HomeRegion,
        clock: Arc<ManualClock>,
        client_secret: &str,
    ) -> Self {
        let mut private_keys = HashMap::new();
        private_keys.insert(String::from(FIRST_KID), signing_key());
        Self {
            environment,
            issuer: String::from(environment.issuer_url()),
            region,
            client_id: String::from(environment.maktab_web_client_id(region).unwrap()),
            client_secret: String::from(client_secret),
            clock,
            state: Mutex::new(IdpState {
                private_keys,
                published: vec![String::from(FIRST_KID)],
                extra_jwks: Vec::new(),
                active_kid: String::from(FIRST_KID),
                jwks_version: 1,
                jwks_cache_control: String::from("max-age=300"),
                discovery_patch: Map::new(),
                discovery_status: 200,
                claim_patch: Map::new(),
                header_patch: Map::new(),
                unpublished_signer: false,
                amr: vec![String::from("pwd")],
                auth_age: 0,
                sid: random_token(),
                issue_refresh: true,
                token_status: None,
                outage: false,
                jwks_outage: false,
                revoke_outage: false,
                introspect_outage: false,
                introspect_active: true,
                codes: HashMap::new(),
                urls: Vec::new(),
                jwks_fetches: 0,
                jwks_not_modified: 0,
                exchanges: 0,
                revoke_attempts: 0,
                revoked: Vec::new(),
                issued: Vec::new(),
            }),
        }
    }

    fn state(&self) -> MutexGuard<'_, IdpState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn issuer(&self) -> &str {
        &self.issuer
    }

    pub fn active_kid(&self) -> String {
        self.state().active_kid.clone()
    }

    /// Generate and publish a new key (rotation overlap).
    pub fn add_key(&self, kid: &str) {
        let mut state = self.state();
        state.private_keys.insert(kid.to_owned(), signing_key());
        state.published.push(kid.to_owned());
        state.jwks_version += 1;
    }

    /// Sign new ID tokens with `kid`.
    pub fn activate(&self, kid: &str) {
        self.state().active_kid = kid.to_owned();
    }

    /// Stop publishing `kid` (the issuer keeps the private key, as a compromised one would).
    pub fn withdraw(&self, kid: &str) {
        let mut state = self.state();
        state.published.retain(|published| published != kid);
        state.jwks_version += 1;
    }

    pub fn publish_raw(&self, jwk: Value) {
        let mut state = self.state();
        state.extra_jwks.push(jwk);
        state.jwks_version += 1;
    }

    /// Publish a second, different key under the active kid.
    pub fn publish_duplicate_of_active(&self) {
        let kid = self.active_kid();
        self.publish_raw(public_jwk(&signing_key(), &kid));
    }

    pub fn set_jwks_cache_control(&self, value: &str) {
        self.state().jwks_cache_control = value.to_owned();
    }

    pub fn patch_discovery(&self, name: &str, value: Value) {
        self.state().discovery_patch.insert(name.to_owned(), value);
    }

    pub fn set_discovery_status(&self, status: u16) {
        self.state().discovery_status = status;
    }

    /// Override an ID token claim; `Value::Null` removes it.
    pub fn patch_claim(&self, name: &str, value: Value) {
        self.state().claim_patch.insert(name.to_owned(), value);
    }

    /// Override a JWS header member; `Value::Null` removes it.
    pub fn patch_header(&self, name: &str, value: Value) {
        self.state().header_patch.insert(name.to_owned(), value);
    }

    /// Sign with a fresh key that is not published, keeping the active kid in the header.
    pub fn sign_with_unpublished_key(&self, enabled: bool) {
        self.state().unpublished_signer = enabled;
    }

    pub fn set_amr(&self, amr: &[&str]) {
        self.state().amr = amr.iter().map(|method| (*method).to_owned()).collect();
    }

    /// Seconds between the user's authentication and token issuance.
    pub fn set_auth_age(&self, secs: u64) {
        self.state().auth_age = secs;
    }

    pub fn sid(&self) -> String {
        self.state().sid.clone()
    }

    pub fn issue_refresh_tokens(&self, enabled: bool) {
        self.state().issue_refresh = enabled;
    }

    pub fn set_token_status(&self, status: Option<u16>) {
        self.state().token_status = status;
    }

    /// Reset per-token overrides between cases.
    pub fn clear_overrides(&self) {
        let mut state = self.state();
        state.claim_patch.clear();
        state.header_patch.clear();
        state.unpublished_signer = false;
        state.amr = vec![String::from("pwd")];
        state.auth_age = 0;
        state.token_status = None;
    }

    pub fn set_outage(&self, outage: bool) {
        self.state().outage = outage;
    }

    pub fn set_jwks_outage(&self, outage: bool) {
        self.state().jwks_outage = outage;
    }

    pub fn set_revoke_outage(&self, outage: bool) {
        self.state().revoke_outage = outage;
    }

    pub fn set_introspect_outage(&self, outage: bool) {
        self.state().introspect_outage = outage;
    }

    pub fn set_introspect_active(&self, active: bool) {
        self.state().introspect_active = active;
    }

    pub fn urls(&self) -> Vec<String> {
        self.state().urls.clone()
    }

    pub fn request_count(&self) -> usize {
        self.state().urls.len()
    }

    pub fn jwks_fetches(&self) -> usize {
        self.state().jwks_fetches
    }

    pub fn jwks_not_modified(&self) -> usize {
        self.state().jwks_not_modified
    }

    pub fn exchanges(&self) -> usize {
        self.state().exchanges
    }

    pub fn revoke_attempts(&self) -> usize {
        self.state().revoke_attempts
    }

    pub fn revoked(&self) -> Vec<(String, String)> {
        self.state().revoked.clone()
    }

    pub fn issued(&self) -> Vec<IssuedTokens> {
        self.state().issued.clone()
    }

    /// The user agent visits the authorization endpoint. Validates the registered client,
    /// redirect and S256 challenge, then returns the regional callback target.
    pub fn authorize(&self, location: &str, subject: &str) -> String {
        let prefix = format!("{}/authorize?", self.issuer);
        let query = location
            .strip_prefix(prefix.as_str())
            .expect("redirect to the pinned authorization endpoint");
        let params: HashMap<String, String> = parse_query(query).unwrap().into_iter().collect();
        assert_eq!(params["response_type"], "code");
        assert_eq!(params["client_id"], self.client_id);
        assert_eq!(params["code_challenge_method"], "S256");
        assert_eq!(params["code_challenge"].len(), 43);
        assert!(params["scope"].split(' ').any(|scope| scope == "openid"));
        let redirect = params["redirect_uri"].clone();
        assert_eq!(
            self.environment.callback_uri(self.region),
            Some(redirect.as_str())
        );
        let code = random_token();
        self.state().codes.insert(
            code.clone(),
            CodeGrant {
                client_id: params["client_id"].clone(),
                redirect_uri: redirect,
                challenge: params["code_challenge"].clone(),
                nonce: params["nonce"].clone(),
                subject: subject.to_owned(),
                used: false,
            },
        );
        let callback = form_encode(&[
            ("code", code.as_str()),
            ("state", params["state"].as_str()),
            ("iss", self.issuer.as_str()),
        ]);
        format!("/auth/callback?{callback}")
    }

    fn client_authenticated(&self, request: &OutboundRequest) -> bool {
        let expected = format!(
            "{}:{}",
            percent_encode(&self.client_id),
            percent_encode(&self.client_secret)
        );
        request.method == Method::Post
            && request
                .header("authorization")
                .and_then(|value| value.strip_prefix("Basic "))
                .and_then(|value| STANDARD.decode(value).ok())
                .is_some_and(|decoded| decoded == expected.as_bytes())
    }

    fn discovery(&self) -> OutboundResponse {
        let state = self.state();
        if state.discovery_status != 200 {
            return OutboundResponse {
                status: state.discovery_status,
                headers: vec![(
                    String::from("location"),
                    String::from("https://evil.example/.well-known/openid-configuration"),
                )],
                body: Vec::new(),
            };
        }
        let issuer = self.issuer.as_str();
        let mut document = json!({
            "issuer": issuer,
            "authorization_endpoint": format!("{issuer}/authorize"),
            "token_endpoint": format!("{issuer}/token"),
            "jwks_uri": format!("{issuer}{JWKS_PATH}"),
            "revocation_endpoint": format!("{issuer}/token/revoke"),
            "introspection_endpoint": format!("{issuer}/token/introspect"),
            "response_types_supported": ["code"],
            "id_token_signing_alg_values_supported": ["ES256"],
            "code_challenge_methods_supported": ["S256"],
        });
        apply_patch(&mut document, &state.discovery_patch);
        json_response(200, &document, &[("cache-control", "max-age=300")])
    }

    fn jwks(&self, request: &OutboundRequest) -> Result<OutboundResponse, TransportError> {
        let mut state = self.state();
        if state.jwks_outage {
            return Err(TransportError::Timeout);
        }
        state.jwks_fetches += 1;
        let etag = format!("\"jwks-{}\"", state.jwks_version);
        let cache_control = state.jwks_cache_control.clone();
        if request.header("if-none-match") == Some(etag.as_str()) {
            state.jwks_not_modified += 1;
            return Ok(OutboundResponse {
                status: 304,
                headers: vec![
                    (String::from("cache-control"), cache_control),
                    (String::from("etag"), etag),
                ],
                body: Vec::new(),
            });
        }
        let mut keys: Vec<Value> = state
            .published
            .iter()
            .map(|kid| public_jwk(&state.private_keys[kid], kid))
            .collect();
        keys.extend(state.extra_jwks.iter().cloned());
        Ok(json_response(
            200,
            &json!({ "keys": keys }),
            &[
                ("cache-control", cache_control.as_str()),
                ("etag", etag.as_str()),
            ],
        ))
    }

    fn token(&self, request: &OutboundRequest) -> OutboundResponse {
        let invalid_grant = json_response(400, &json!({ "error": "invalid_grant" }), &[]);
        if !self.client_authenticated(request) {
            return json_response(401, &json!({ "error": "invalid_client" }), &[]);
        }
        let form = form_of(request);
        let mut state = self.state();
        if let Some(status) = state.token_status {
            return json_response(status, &json!({ "error": "server_error" }), &[]);
        }
        let code = form.get("code").cloned().unwrap_or_default();
        let grant = match state.codes.get_mut(&code) {
            Some(grant) if !grant.used => {
                grant.used = true;
                grant.clone()
            }
            _ => return invalid_grant,
        };
        let pkce_ok = form
            .get("code_verifier")
            .is_some_and(|verifier| pkce_s256_challenge(verifier) == grant.challenge);
        if form.get("grant_type").map(String::as_str) != Some("authorization_code")
            || form.get("redirect_uri") != Some(&grant.redirect_uri)
            || grant.client_id != self.client_id
            || !pkce_ok
        {
            return invalid_grant;
        }
        state.exchanges += 1;

        let now = self.clock.now().secs();
        let access_token = format!("at-{}", random_token());
        let refresh_token = if state.issue_refresh {
            Some(format!("rt-{}", random_token()))
        } else {
            None
        };
        let mut claims = json!({
            "iss": self.issuer,
            "sub": grant.subject,
            "aud": self.client_id,
            "exp": now + 300,
            "iat": now,
            "nonce": grant.nonce,
            "auth_time": now - state.auth_age,
            "amr": state.amr,
            "sid": state.sid,
            "email": "synthetic.user@example.test",
            "at_hash": oidc_half_hash(&access_token),
            "c_hash": oidc_half_hash(&code),
        });
        apply_patch(&mut claims, &state.claim_patch);
        let mut header = json!({ "alg": "ES256", "typ": "JWT", "kid": state.active_kid });
        apply_patch(&mut header, &state.header_patch);
        let id_token = if state.unpublished_signer {
            sign_compact(&signing_key(), &header, &claims)
        } else {
            sign_compact(&state.private_keys[&state.active_kid], &header, &claims)
        };
        let mut body = json!({
            "id_token": id_token,
            "access_token": access_token,
            "token_type": "Bearer",
            "expires_in": 300,
        });
        if let Some(refresh_token) = &refresh_token {
            body["refresh_token"] = Value::from(refresh_token.as_str());
        }
        state.issued.push(IssuedTokens {
            code,
            id_token,
            access_token,
            refresh_token,
        });
        json_response(200, &body, &[("cache-control", "no-store")])
    }

    fn revoke(&self, request: &OutboundRequest) -> OutboundResponse {
        let authenticated = self.client_authenticated(request);
        let mut state = self.state();
        state.revoke_attempts += 1;
        if state.revoke_outage {
            return json_response(503, &json!({ "error": "temporarily_unavailable" }), &[]);
        }
        if !authenticated {
            return json_response(401, &json!({ "error": "invalid_client" }), &[]);
        }
        let form = form_of(request);
        state.revoked.push((
            form.get("token").cloned().unwrap_or_default(),
            form.get("token_type_hint").cloned().unwrap_or_default(),
        ));
        json_response(200, &json!({}), &[])
    }

    fn introspect(&self, request: &OutboundRequest) -> OutboundResponse {
        let authenticated = self.client_authenticated(request);
        let state = self.state();
        if state.introspect_outage {
            return json_response(503, &json!({ "error": "temporarily_unavailable" }), &[]);
        }
        if !authenticated {
            return json_response(401, &json!({ "error": "invalid_client" }), &[]);
        }
        json_response(200, &json!({ "active": state.introspect_active }), &[])
    }
}

impl BackChannel for FakeIdp {
    fn send(&self, request: &OutboundRequest) -> Result<OutboundResponse, TransportError> {
        {
            let mut state = self.state();
            state.urls.push(request.url.clone());
            if state.outage {
                return Err(TransportError::Unreachable);
            }
        }
        let Some(path) = request.url.strip_prefix(self.issuer.as_str()) else {
            return Err(TransportError::Unreachable);
        };
        match path {
            DISCOVERY_PATH => Ok(self.discovery()),
            JWKS_PATH => self.jwks(request),
            "/token" => Ok(self.token(request)),
            "/token/revoke" => Ok(self.revoke(request)),
            "/token/introspect" => Ok(self.introspect(request)),
            _ => Ok(json_response(404, &json!({}), &[])),
        }
    }
}

/// Value of a non-expired `Set-Cookie` for `name`.
pub fn set_cookie_value(response: &ResponseHead, name: &str) -> Option<String> {
    response.get_all("set-cookie").find_map(|header| {
        let value = header
            .strip_prefix(name)?
            .strip_prefix('=')?
            .split(';')
            .next()?;
        (!value.is_empty()).then(|| value.to_owned())
    })
}

pub fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty()
        && haystack
            .windows(needle.len())
            .any(|window| window == needle)
}

pub struct Started {
    pub location: String,
    pub login_cookie: String,
}

impl Started {
    pub fn param(&self, name: &str) -> String {
        let (_, query) = self.location.split_once('?').unwrap();
        parse_query(query)
            .unwrap()
            .into_iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value)
            .unwrap()
    }
}

pub struct LoggedIn {
    pub response: ResponseHead,
    pub session_cookie: String,
}

/// One regional deployment wired to the fake issuer, an in-memory store and a fake clock.
pub struct Harness {
    pub environment: AuthEnvironment,
    pub region: HomeRegion,
    pub clock: Arc<ManualClock>,
    pub store: Arc<InMemoryAuthStore>,
    /// The region's identity ledger, outside the store: a restore never touches it.
    pub identity_ledger: Arc<ObjectLockedIdentityLedger>,
    pub streams: Arc<InMemoryStreams>,
    pub idp: Arc<FakeIdp>,
    pub runtime: AuthRuntime,
    pub discovery: Arc<DiscoveryCache>,
    pub rp: OidcRelyingParty,
    pub org: OrgHandle,
    pub tenant: TenantId,
    pub actor: ActorId,
    pub subject: String,
    pub client_secret: String,
}

impl Default for Harness {
    fn default() -> Self {
        Self::new()
    }
}

impl Harness {
    /// QA `eu.` with a default Hamza SSO organization `acme`.
    pub fn new() -> Self {
        Self::with(
            AuthEnvironment::Qa,
            HomeRegion::Eu,
            OrgIdentityMode::DefaultHamzaSso,
        )
    }

    pub fn with(environment: AuthEnvironment, region: HomeRegion, mode: OrgIdentityMode) -> Self {
        let clock = Arc::new(ManualClock::new(UnixTime(START_TIME)));
        let identity_ledger = Arc::new(ObjectLockedIdentityLedger::new(region));
        let store = Arc::new(InMemoryAuthStore::new().with_identity_ledger(
            IdentityRecorder::new(identity_ledger.clone(), Arc::new(OsRandom)),
            clock.now(),
        ));
        let streams = Arc::new(InMemoryStreams::default());
        let client_secret = random_token();
        let idp = Arc::new(FakeIdp::new(
            environment,
            region,
            clock.clone(),
            &client_secret,
        ));
        let root = SecretBytes::random(&OsRandom, 32).unwrap();
        let runtime = AuthRuntime {
            keys: Arc::new(RegionalKeyring::from_root(region, &root).unwrap()),
            store: store.clone(),
            clock: clock.clone(),
            rng: Arc::new(OsRandom),
            backchannel: idp.clone(),
            streams: streams.clone(),
        };
        let discovery = Arc::new(DiscoveryCache::new(idp.clone(), clock.clone()));
        let config = RelyingPartyConfig::registered(
            environment,
            region,
            SecretString::new(client_secret.clone()),
        )
        .unwrap();
        let rp = OidcRelyingParty::new(config, runtime.clone(), discovery.clone());

        let org = OrgHandle::parse("acme").unwrap();
        let tenant = TenantId(Uuid::from_u128(0x5eed_0001));
        let actor = ActorId(Uuid::from_u128(0x5eed_0002));
        let subject = String::from("synthetic-user-1");
        store.put_org(
            org.clone(),
            OrgBinding {
                tenant,
                region,
                environment,
                mode,
                binding_ver: 1,
                enabled: true,
            },
        );
        store.put_identity(
            Issuer::registered(environment),
            Subject::new(&subject).unwrap(),
            actor,
        );
        store.put_membership(Membership {
            tenant,
            actor,
            role: WorkspaceRole::Member,
            status: MemberStatus::Active,
        });
        Self {
            environment,
            region,
            clock,
            store,
            identity_ledger,
            streams,
            idp,
            runtime,
            discovery,
            rp,
            org,
            tenant,
            actor,
            subject,
            client_secret,
        }
    }

    pub fn issuer(&self) -> Issuer {
        Issuer::registered(self.environment)
    }

    pub fn site(&self) -> RegionalSite {
        self.rp.config().site
    }

    pub fn now(&self) -> UnixTime {
        self.clock.now()
    }

    /// Same-origin navigation on the regional host.
    pub fn get(&self, target: &str) -> RequestHead {
        RequestHead::new(Method::Get, target).with_header("host", self.site().host())
    }

    /// Same-origin form or fetch POST on the regional host.
    pub fn post(&self, target: &str) -> RequestHead {
        RequestHead::new(Method::Post, target)
            .with_header("host", self.site().host())
            .with_header("origin", self.site().origin())
            .with_header("sec-fetch-site", "same-origin")
    }

    /// `GET /auth/login`: pre-login cookie value and synchronizer token.
    pub fn preflight(&self) -> (String, String) {
        let preflight = self
            .rp
            .preflight(&self.get("/auth/login"), &self.org)
            .unwrap();
        (
            set_cookie_value(&preflight.response, LOGIN_COOKIE).unwrap(),
            preflight.csrf_token.expose().to_owned(),
        )
    }

    pub fn start_head(&self, login_cookie: &str, csrf: &str) -> RequestHead {
        self.post(START_PATH)
            .with_header("cookie", format!("{LOGIN_COOKIE}={login_cookie}"))
            .with_header(CSRF_HEADER, csrf)
    }

    pub fn start(&self, route: ReturnRoute) -> Result<Started, LoginError> {
        let (cookie, csrf) = self.preflight();
        let head = self.start_head(&cookie, &csrf);
        let response = self.rp.start(&StartRequest {
            head: &head,
            org: &self.org,
            return_route: route,
            disclosure_acknowledged: true,
        })?;
        Ok(Started {
            location: response.get("location").unwrap().to_owned(),
            login_cookie: set_cookie_value(&response, LOGIN_COOKIE).unwrap(),
        })
    }

    pub fn callback_head(&self, target: &str, login_cookie: &str) -> RequestHead {
        self.get(target)
            .with_header("cookie", format!("{LOGIN_COOKIE}={login_cookie}"))
    }

    pub fn login(&self, route: ReturnRoute) -> Result<LoggedIn, LoginError> {
        self.login_as(route, &self.subject, None)
    }

    /// Full start → authorize → callback flow, optionally presenting an existing session.
    pub fn login_as(
        &self,
        route: ReturnRoute,
        subject: &str,
        presented_session: Option<&str>,
    ) -> Result<LoggedIn, LoginError> {
        let started = self.start(route)?;
        let target = self.idp.authorize(&started.location, subject);
        let mut head = self.callback_head(&target, &started.login_cookie);
        if let Some(session) = presented_session {
            head = head.with_header("cookie", format!("{SESSION_COOKIE}={session}"));
        }
        let response = self.rp.callback(&head)?;
        let session_cookie = set_cookie_value(&response, SESSION_COOKIE).unwrap();
        Ok(LoggedIn {
            response,
            session_cookie,
        })
    }

    pub fn with_session(&self, head: RequestHead, session_cookie: &str) -> RequestHead {
        head.with_header("cookie", format!("{SESSION_COOKIE}={session_cookie}"))
    }

    pub fn authenticate(&self, session_cookie: &str) -> Result<ActiveSession, SessionError> {
        self.rp
            .sessions()
            .authenticate(&self.with_session(self.get("/api/me"), session_cookie))
    }

    pub fn bootstrap(&self, session_cookie: &str) -> SessionBootstrap {
        let head = self
            .with_session(self.get("/auth/session"), session_cookie)
            .with_header("sec-fetch-site", "same-origin");
        self.rp.sessions().bootstrap(&head).unwrap().1
    }

    /// Cookie-authenticated mutation with exact Origin and the synchronizer token.
    pub fn mutation(&self, path: &str, session_cookie: &str, csrf: &str) -> RequestHead {
        self.with_session(self.post(path), session_cookie)
            .with_header(CSRF_HEADER, csrf)
    }
}
