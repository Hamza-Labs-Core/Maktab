//! S04-02 native grants: RFC 8252 PKCE exchange, RFC 8628 device code, RFC 9449 DPoP,
//! regional access tokens, refresh families and remote device removal.
//!
//! The synthetic issuer below is a public-client stand-in for the Hamza Labs IdP; it
//! never touches a network. Discovery and JWKS come from the shared fake issuer in
//! `support`, which publishes this issuer's runtime-generated signing key.

mod support;

use maktab_crypto::access_jwt::{AccessTokenSigner, AccessTokenVerifier};
use maktab_crypto::dpop::{build_proof, random_jti, EphemeralProofKey, ProofRequest};
use maktab_crypto::jose::oidc_half_hash;
use maktab_crypto::p256::ecdsa::SigningKey;
use maktab_crypto::{pkce_s256_challenge, OsRandom, SecretBytes};
use maktab_protocol::auth::{AuthEnvironment, ClientId, OrgIdentityMode};
use maktab_protocol::native::{
    NativeClientKind, NativeError, NativeTokenResponse, PollState, GLOBAL_APP_LINK_CALLBACK,
};
use maktab_protocol::{AuditEvent, HomeRegion};
use maktab_server::auth::discovery::DiscoveryCache;
use maktab_server::auth::native::device_code::{
    DevicePoll, DevicePollRequest, DeviceStartRequest, DEVICE_AUTHORIZATION_PATH,
    DEVICE_CANCEL_PATH, DEVICE_CODE_GRANT, DEVICE_TOKEN_PATH,
};
use maktab_server::auth::native::exchange::{
    NativeExchangeRequest, NativeStartRequest, NATIVE_EXCHANGE_PATH, NATIVE_START_PATH,
};
use maktab_server::auth::native::proof::{DPOP_HEADER, DPOP_NONCE_HEADER};
use maktab_server::auth::native::refresh::{NativeRefreshRequest, NATIVE_REFRESH_PATH};
use maktab_server::auth::native::revocation::{DEVICES_PATH_PREFIX, NATIVE_LOGOUT_PATH};
use maktab_server::auth::native::store::InMemoryNativeStore;
use maktab_server::auth::native::{InMemoryAudit, NativeAuthority, NativeConfig, NativeRuntime};
use maktab_server::auth::AuthRuntime;
use maktab_server::clock::Clock;
use maktab_server::http::{
    parse_query, BackChannel, Method, OutboundRequest, OutboundResponse, RequestHead,
    TransportError,
};
use maktab_server::NATIVE_MIGRATION_SQL;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use support::{public_jwk, random_token, sign_compact, signing_key, Harness, START_TIME};
use uuid::Uuid;

const DESKTOP_CLIENT: &str = "maktab-desktop-test";
const MOBILE_CLIENT: &str = "maktab-mobile-test";
const NATIVE_KID: &str = "synthetic-native-key";
const LOOPBACK: &str = "http://127.0.0.1:49152/oauth/callback";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum DeviceAnswer {
    Pending,
    SlowDown,
    Approve,
    Deny,
}

struct CodeGrant {
    client_id: String,
    redirect_uri: String,
    challenge: String,
    nonce: String,
    subject: String,
    used: bool,
}

#[derive(Default)]
struct NativeIdpState {
    codes: HashMap<String, CodeGrant>,
    device_codes: HashMap<String, String>,
    device_answer: Option<DeviceAnswer>,
    token_calls: usize,
    device_calls: usize,
    revoked: Vec<String>,
    amr: Vec<String>,
    upstream_refresh: Vec<String>,
}

/// Public-client issuer for `maktab-desktop` / `maktab-mobile`; everything else
/// (discovery, JWKS) is answered by the shared fake issuer.
struct NativeIdp {
    harness_idp: Arc<support::FakeIdp>,
    issuer: String,
    key: SigningKey,
    sid: String,
    clock: Arc<maktab_server::clock::ManualClock>,
    state: Mutex<NativeIdpState>,
}

fn json_response(status: u16, body: &Value) -> OutboundResponse {
    OutboundResponse {
        status,
        headers: vec![(
            String::from("content-type"),
            String::from("application/json"),
        )],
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

impl NativeIdp {
    fn new(harness: &Harness) -> Self {
        let key = signing_key();
        harness.idp.publish_raw(public_jwk(&key, NATIVE_KID));
        let issuer = harness.idp.issuer().to_owned();
        harness.idp.patch_discovery(
            "device_authorization_endpoint",
            Value::from(format!("{issuer}/device_authorization")),
        );
        Self {
            harness_idp: harness.idp.clone(),
            issuer,
            key,
            sid: random_token(),
            clock: harness.clock.clone(),
            state: Mutex::new(NativeIdpState {
                amr: vec![String::from("pwd"), String::from("mfa")],
                ..NativeIdpState::default()
            }),
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, NativeIdpState> {
        self.state.lock().unwrap()
    }

    fn set_amr(&self, amr: &[&str]) {
        self.state().amr = amr.iter().map(|value| (*value).to_owned()).collect();
    }

    fn set_device_answer(&self, answer: DeviceAnswer) {
        self.state().device_answer = Some(answer);
    }

    fn token_calls(&self) -> usize {
        self.state().token_calls
    }

    /// The system browser visits the authorization URL; returns the code.
    fn authorize(&self, url: &str, subject: &str) -> (String, String) {
        let prefix = format!("{}/authorize?", self.issuer);
        let query = url.strip_prefix(prefix.as_str()).expect("pinned endpoint");
        let params: HashMap<String, String> = parse_query(query).unwrap().into_iter().collect();
        assert_eq!(params["response_type"], "code");
        assert_eq!(params["code_challenge_method"], "S256");
        assert!(params["client_id"] == DESKTOP_CLIENT || params["client_id"] == MOBILE_CLIENT);
        let code = random_token();
        self.state().codes.insert(
            code.clone(),
            CodeGrant {
                client_id: params["client_id"].clone(),
                redirect_uri: params["redirect_uri"].clone(),
                challenge: params["code_challenge"].clone(),
                nonce: params["nonce"].clone(),
                subject: subject.to_owned(),
                used: false,
            },
        );
        (code, params["state"].clone())
    }

    fn id_token(
        &self,
        client_id: &str,
        subject: &str,
        nonce: Option<&str>,
        code: Option<&str>,
        access_token: &str,
    ) -> String {
        let now = self.clock.now().secs();
        let mut claims = json!({
            "iss": self.issuer,
            "sub": subject,
            "aud": client_id,
            "exp": now + 300,
            "iat": now,
            "auth_time": now,
            "amr": self.state().amr.clone(),
            "sid": self.sid,
            "at_hash": oidc_half_hash(access_token),
        });
        if let Some(nonce) = nonce {
            claims["nonce"] = Value::from(nonce);
        }
        if let Some(code) = code {
            claims["c_hash"] = Value::from(oidc_half_hash(code));
        }
        sign_compact(
            &self.key,
            &json!({ "alg": "ES256", "typ": "JWT", "kid": NATIVE_KID }),
            &claims,
        )
    }

    fn tokens(
        &self,
        client_id: &str,
        subject: &str,
        nonce: Option<&str>,
        code: Option<&str>,
    ) -> OutboundResponse {
        let access_token = format!("at-{}", random_token());
        let refresh_token = format!("rt-{}", random_token());
        let id_token = self.id_token(client_id, subject, nonce, code, &access_token);
        self.state().upstream_refresh.push(refresh_token.clone());
        json_response(
            200,
            &json!({
                "id_token": id_token,
                "access_token": access_token,
                "refresh_token": refresh_token,
                "token_type": "Bearer",
                "expires_in": 300,
            }),
        )
    }

    fn token(&self, request: &OutboundRequest) -> OutboundResponse {
        let invalid_grant = json_response(400, &json!({ "error": "invalid_grant" }));
        // Public client: never a client secret.
        assert!(request.header("authorization").is_none());
        let form = form_of(request);
        self.state().token_calls += 1;
        match form.get("grant_type").map(String::as_str) {
            Some("authorization_code") => {
                let code = form.get("code").cloned().unwrap_or_default();
                let (client_id, subject, nonce) = {
                    let mut state = self.state();
                    let Some(grant) = state.codes.get_mut(&code) else {
                        return invalid_grant;
                    };
                    let pkce_ok = form
                        .get("code_verifier")
                        .is_some_and(|verifier| pkce_s256_challenge(verifier) == grant.challenge);
                    if grant.used
                        || !pkce_ok
                        || form.get("redirect_uri") != Some(&grant.redirect_uri)
                        || form.get("client_id") != Some(&grant.client_id)
                    {
                        return invalid_grant;
                    }
                    grant.used = true;
                    (
                        grant.client_id.clone(),
                        grant.subject.clone(),
                        grant.nonce.clone(),
                    )
                };
                self.tokens(&client_id, &subject, Some(&nonce), Some(&code))
            }
            Some(DEVICE_CODE_GRANT) => {
                let device_code = form.get("device_code").cloned().unwrap_or_default();
                let subject = self.state().device_codes.get(&device_code).cloned();
                let Some(subject) = subject else {
                    return invalid_grant;
                };
                let answer = self.state().device_answer;
                match answer {
                    Some(DeviceAnswer::Approve) => {
                        self.state().device_codes.remove(&device_code);
                        self.tokens(DESKTOP_CLIENT, &subject, None, None)
                    }
                    Some(DeviceAnswer::SlowDown) => {
                        json_response(400, &json!({ "error": "slow_down" }))
                    }
                    Some(DeviceAnswer::Deny) => {
                        json_response(400, &json!({ "error": "access_denied" }))
                    }
                    Some(DeviceAnswer::Pending) | None => {
                        json_response(400, &json!({ "error": "authorization_pending" }))
                    }
                }
            }
            _ => invalid_grant,
        }
    }

    fn device_authorization(&self, request: &OutboundRequest, subject: &str) -> OutboundResponse {
        let form = form_of(request);
        assert_eq!(
            form.get("client_id").map(String::as_str),
            Some(DESKTOP_CLIENT)
        );
        let device_code = random_token();
        let mut state = self.state();
        state.device_calls += 1;
        state
            .device_codes
            .insert(device_code.clone(), subject.to_owned());
        json_response(
            200,
            &json!({
                "device_code": device_code,
                "user_code": "WDJB-MJHT",
                "verification_uri": format!("{}/activate", self.issuer),
                "expires_in": 600,
                "interval": 5,
            }),
        )
    }
}

struct NativeBackChannel {
    idp: Arc<NativeIdp>,
    subject: String,
}

impl BackChannel for NativeBackChannel {
    fn send(&self, request: &OutboundRequest) -> Result<OutboundResponse, TransportError> {
        let Some(path) = request.url.strip_prefix(self.idp.issuer.as_str()) else {
            return Err(TransportError::Unreachable);
        };
        match path {
            "/token" => Ok(self.idp.token(request)),
            "/device_authorization" => Ok(self.idp.device_authorization(request, &self.subject)),
            "/token/revoke" => {
                let form = form_of(request);
                assert!(request.header("authorization").is_none());
                self.idp
                    .state()
                    .revoked
                    .push(form.get("token").cloned().unwrap_or_default());
                Ok(json_response(200, &json!({})))
            }
            _ => self.idp.harness_idp.send(request),
        }
    }
}

/// One installation: its own non-exportable (here in-memory) P-256 proof key.
struct Installation {
    key: EphemeralProofKey,
}

impl Installation {
    fn new() -> Self {
        Self {
            key: EphemeralProofKey::generate(&OsRandom).unwrap(),
        }
    }
}

/// One regional deployment with native clients configured.
struct Native {
    h: Harness,
    idp: Arc<NativeIdp>,
    store: Arc<InMemoryNativeStore>,
    audit: Arc<InMemoryAudit>,
    runtime: NativeRuntime,
    discovery: Arc<DiscoveryCache>,
    config: NativeConfig,
    authority: Arc<NativeAuthority>,
}

impl Native {
    fn new() -> Self {
        Self::with(AuthEnvironment::Qa, HomeRegion::Eu)
    }

    fn with(environment: AuthEnvironment, region: HomeRegion) -> Self {
        let h = Harness::with(environment, region, OrgIdentityMode::DefaultHamzaSso);
        let idp = Arc::new(NativeIdp::new(&h));
        let backchannel = Arc::new(NativeBackChannel {
            idp: idp.clone(),
            subject: h.subject.clone(),
        });
        let auth = AuthRuntime {
            backchannel: backchannel.clone(),
            ..h.runtime.clone()
        };
        let discovery = Arc::new(DiscoveryCache::new(backchannel, h.clock.clone()));
        let config = NativeConfig::new(
            environment,
            region,
            Some(ClientId::configured(DESKTOP_CLIENT).unwrap()),
            Some(ClientId::configured(MOBILE_CLIENT).unwrap()),
        )
        .unwrap();
        let seed = SecretBytes::random(&OsRandom, 32).unwrap();
        let signer = Arc::new(AccessTokenSigner::from_seed("regional-access-1", &seed).unwrap());
        let access = Arc::new(AccessTokenVerifier::new(
            config.access_issuer(),
            config.access_audience(),
            vec![signer.verification_key()],
        ));
        let store = Arc::new(InMemoryNativeStore::new());
        let audit = Arc::new(InMemoryAudit::default());
        let runtime = NativeRuntime {
            auth,
            store: store.clone(),
            replay: store.clone(),
            signer,
            access,
            audit: audit.clone(),
        };
        let authority = Arc::new(NativeAuthority::new(
            config.clone(),
            runtime.clone(),
            discovery.clone(),
        ));
        Self {
            h,
            idp,
            store,
            audit,
            runtime,
            discovery,
            config,
            authority,
        }
    }

    /// A second replica (or a failover instance) sharing the regional stores.
    fn replica(&self) -> NativeAuthority {
        NativeAuthority::new(
            self.config.clone(),
            self.runtime.clone(),
            self.discovery.clone(),
        )
    }

    fn origin(&self) -> &'static str {
        self.h.site().origin()
    }

    fn nonce(&self) -> String {
        self.authority.proofs().nonces().issue(self.h.now())
    }

    fn proof_for(
        &self,
        installation: &Installation,
        method: Method,
        path: &str,
        access_token: Option<&str>,
        nonce: Option<&str>,
    ) -> String {
        let jti = random_jti(&OsRandom).unwrap();
        build_proof(
            &installation.key,
            &ProofRequest {
                method: method.as_str(),
                uri: &format!("{}{path}", self.origin()),
                iat: self.h.now().secs(),
                jti: &jti,
                nonce,
                access_token,
            },
        )
        .unwrap()
    }

    fn signed(&self, installation: &Installation, method: Method, path: &str) -> RequestHead {
        let nonce = self.nonce();
        let proof = self.proof_for(installation, method, path, None, Some(&nonce));
        RequestHead::new(method, path)
            .with_header("host", self.h.site().host())
            .with_header(DPOP_HEADER, proof)
    }

    fn resource(&self, installation: &Installation, access_token: &str, path: &str) -> RequestHead {
        let nonce = self.nonce();
        let proof = self.proof_for(
            installation,
            Method::Get,
            path,
            Some(access_token),
            Some(&nonce),
        );
        RequestHead::new(Method::Get, path)
            .with_header("host", self.h.site().host())
            .with_header("authorization", format!("DPoP {access_token}"))
            .with_header(DPOP_HEADER, proof)
    }

    fn login(&self, installation: &Installation) -> Result<NativeTokenResponse, NativeError> {
        let attempt = Attempt::new();
        let started = self.start(installation, &attempt, NativeClientKind::Desktop, LOOPBACK)?;
        let (code, state) = self.idp.authorize(&started.0, &self.h.subject);
        assert_eq!(state, attempt.state);
        self.exchange(
            installation,
            started.1,
            &code,
            &attempt.state,
            &attempt.verifier,
        )
    }

    fn start(
        &self,
        installation: &Installation,
        attempt: &Attempt,
        client: NativeClientKind,
        redirect: &str,
    ) -> Result<(String, Uuid), NativeError> {
        let head = self.signed(installation, Method::Post, NATIVE_START_PATH);
        let response = self.authority.start(&NativeStartRequest {
            head: &head,
            org: &self.h.org,
            client,
            redirect_uri: redirect,
            code_challenge: &pkce_s256_challenge(&attempt.verifier),
            nonce: &attempt.nonce,
            state: &attempt.state,
        })?;
        Ok((response.authorization_url, response.tx))
    }

    fn exchange(
        &self,
        installation: &Installation,
        tx: Uuid,
        code: &str,
        state: &str,
        verifier: &str,
    ) -> Result<NativeTokenResponse, NativeError> {
        let head = self.signed(installation, Method::Post, NATIVE_EXCHANGE_PATH);
        self.authority.exchange(&NativeExchangeRequest {
            head: &head,
            tx,
            code,
            state,
            code_verifier: verifier,
        })
    }

    fn refresh_with(
        &self,
        authority: &NativeAuthority,
        installation: &Installation,
        refresh_token: &str,
    ) -> Result<NativeTokenResponse, NativeError> {
        let head = self.signed(installation, Method::Post, NATIVE_REFRESH_PATH);
        authority.refresh(&NativeRefreshRequest {
            head: &head,
            refresh_token,
        })
    }

    fn device_start(
        &self,
        installation: &Installation,
        client: NativeClientKind,
    ) -> Result<Uuid, NativeError> {
        let head = self.signed(installation, Method::Post, DEVICE_AUTHORIZATION_PATH);
        self.authority
            .device_authorize(&DeviceStartRequest {
                head: &head,
                org: &self.h.org,
                client,
            })
            .map(|authorization| {
                assert_eq!(
                    authorization.verification_uri,
                    format!("{}/activate", self.h.idp.issuer())
                );
                authorization.tx
            })
    }

    fn poll(&self, installation: &Installation, tx: Uuid) -> Result<DevicePoll, NativeError> {
        let head = self.signed(installation, Method::Post, DEVICE_TOKEN_PATH);
        self.authority
            .device_poll(&DevicePollRequest { head: &head, tx })
    }
}

/// Client-side per-attempt values: independent 32-byte verifier, state and nonce.
struct Attempt {
    verifier: String,
    state: String,
    nonce: String,
}

impl Attempt {
    fn new() -> Self {
        Self {
            verifier: random_token(),
            state: random_token(),
            nonce: random_token(),
        }
    }
}

#[test]
fn loopback_login_issues_dpop_bound_regional_tokens() {
    let native = Native::new();
    let installation = Installation::new();
    let tokens = native.login(&installation).unwrap();
    assert_eq!(tokens.token_type, "DPoP");
    assert_eq!(tokens.expires_in, 300);
    assert_eq!(native.store.devices().len(), 1);
    assert_eq!(native.store.families().len(), 1);

    let claims = native
        .runtime
        .access
        .verify(&tokens.access_token, START_TIME)
        .unwrap();
    assert_eq!(claims.exp - claims.iat, 300);
    assert_eq!(claims.tenant_id, native.h.tenant);
    assert_eq!(claims.sub, native.h.actor);
    assert_eq!(claims.region, HomeRegion::Eu);
    assert_eq!(claims.device_id, tokens.device_id);
    assert_eq!(claims.iss, native.origin());

    let device = native
        .authority
        .authorize(&native.resource(&installation, &tokens.access_token, "/api/me"))
        .unwrap();
    assert_eq!(device.actor, native.h.actor);
    assert_eq!(device.device_id, tokens.device_id);

    // Neither the upstream tokens nor the regional secrets are stored in the clear.
    let stored = format!(
        "{:?}{:?}{:?}",
        native.store.devices(),
        native.store.families(),
        native.store.refreshes()
    );
    assert!(!stored.contains(&tokens.refresh_token));
    for upstream in native.idp.state().upstream_refresh.iter() {
        assert!(!stored.contains(upstream.as_str()));
    }
}

#[test]
fn exchange_requires_the_same_key_state_and_verifier_and_is_single_use() {
    let native = Native::new();
    let installation = Installation::new();
    let attempt = Attempt::new();
    let (url, tx) = native
        .start(&installation, &attempt, NativeClientKind::Desktop, LOOPBACK)
        .unwrap();
    let (code, _) = native.idp.authorize(&url, &native.h.subject);

    // An intercepted code is useless without the verifier, the state and the key.
    let attacker = Installation::new();
    assert_eq!(
        native.exchange(&attacker, tx, &code, &attempt.state, &attempt.verifier),
        Err(NativeError::InvalidGrant)
    );
    assert_eq!(
        native.exchange(&installation, tx, &code, &attempt.state, &random_token()),
        Err(NativeError::InvalidGrant)
    );
    assert_eq!(
        native.exchange(&installation, tx, &code, &random_token(), &attempt.verifier),
        Err(NativeError::InvalidGrant)
    );
    // None of those reached the issuer, and the transaction is still usable.
    assert_eq!(native.idp.token_calls(), 0);
    native
        .exchange(&installation, tx, &code, &attempt.state, &attempt.verifier)
        .unwrap();
    assert_eq!(
        native.exchange(&installation, tx, &code, &attempt.state, &attempt.verifier),
        Err(NativeError::InvalidGrant)
    );
    assert_eq!(native.idp.token_calls(), 1);
}

#[test]
fn transactions_expire_after_five_minutes() {
    let native = Native::new();
    let installation = Installation::new();
    let attempt = Attempt::new();
    let (url, tx) = native
        .start(&installation, &attempt, NativeClientKind::Desktop, LOOPBACK)
        .unwrap();
    let (code, _) = native.idp.authorize(&url, &native.h.subject);
    native.h.clock.advance(301);
    assert_eq!(
        native.exchange(&installation, tx, &code, &attempt.state, &attempt.verifier),
        Err(NativeError::InvalidGrant)
    );
}

#[test]
fn redirect_policy_is_exact_and_sovereign_tenants_never_use_global_callbacks() {
    let native = Native::new();
    let installation = Installation::new();
    let attempt = Attempt::new();
    for redirect in [
        "http://localhost:49152/oauth/callback",
        "http://127.0.0.1:49152/other",
        "http://127.0.0.1:049152/oauth/callback",
        "https://evil.example/app/auth/callback",
    ] {
        assert_eq!(
            native.start(&installation, &attempt, NativeClientKind::Desktop, redirect),
            Err(NativeError::InvalidRequest),
            "{redirect}"
        );
    }
    // Loopback is desktop only.
    assert_eq!(
        native.start(&installation, &attempt, NativeClientKind::Mobile, LOOPBACK),
        Err(NativeError::PolicyDenied)
    );

    let ksa = Native::with(AuthEnvironment::Production, HomeRegion::MeKsa);
    let before = ksa.h.idp.request_count();
    assert_eq!(
        ksa.start(
            &installation,
            &attempt,
            NativeClientKind::Mobile,
            GLOBAL_APP_LINK_CALLBACK
        ),
        Err(NativeError::PolicyDenied)
    );
    assert_eq!(
        ksa.device_start(&installation, NativeClientKind::Desktop),
        Err(NativeError::PolicyDenied)
    );
    assert_eq!(ksa.h.idp.request_count(), before);
    assert_eq!(ksa.idp.token_calls(), 0);
    assert_eq!(ksa.idp.state().device_calls, 0);
}

#[test]
fn proofs_need_a_server_nonce_and_are_never_replayed_across_replicas() {
    let native = Native::new();
    let installation = Installation::new();
    let attempt = Attempt::new();
    let challenge = pkce_s256_challenge(&attempt.verifier);
    let start = |authority: &NativeAuthority, proof: String| {
        let head = RequestHead::new(Method::Post, NATIVE_START_PATH)
            .with_header("host", native.h.site().host())
            .with_header(DPOP_HEADER, proof);
        authority
            .start(&NativeStartRequest {
                head: &head,
                org: &native.h.org,
                client: NativeClientKind::Desktop,
                redirect_uri: LOOPBACK,
                code_challenge: &challenge,
                nonce: &attempt.nonce,
                state: &attempt.state,
            })
            .map(|_| ())
    };

    let no_nonce = native.proof_for(&installation, Method::Post, NATIVE_START_PATH, None, None);
    assert_eq!(
        start(&native.authority, no_nonce),
        Err(NativeError::UseDpopNonce)
    );
    let challenge_head = native
        .authority
        .error_response(NativeError::UseDpopNonce, false);
    let nonce = challenge_head.get(DPOP_NONCE_HEADER).unwrap().to_owned();
    assert_eq!(challenge_head.status, 400);

    let proof = native.proof_for(
        &installation,
        Method::Post,
        NATIVE_START_PATH,
        None,
        Some(&nonce),
    );
    start(&native.authority, proof.clone()).unwrap();
    // Same proof on this replica and on another replica sharing the regional store.
    assert_eq!(
        start(&native.authority, proof.clone()),
        Err(NativeError::InvalidDpopProof)
    );
    let replica = native.replica();
    assert_eq!(start(&replica, proof), Err(NativeError::InvalidDpopProof));

    // Wrong method or URI.
    let wrong_uri = native.proof_for(
        &installation,
        Method::Post,
        NATIVE_EXCHANGE_PATH,
        None,
        Some(&nonce),
    );
    assert_eq!(
        start(&native.authority, wrong_uri),
        Err(NativeError::InvalidDpopProof)
    );

    // Replay storage down: fail closed.
    native.store.set_replay_unavailable(true);
    let fresh = native.proof_for(
        &installation,
        Method::Post,
        NATIVE_START_PATH,
        None,
        Some(&nonce),
    );
    assert_eq!(
        start(&native.authority, fresh),
        Err(NativeError::Unavailable)
    );
}

#[test]
fn access_tokens_require_a_matching_proof_and_the_dpop_scheme() {
    let native = Native::new();
    let installation = Installation::new();
    let tokens = native.login(&installation).unwrap();

    // Bearer downgrade.
    let bearer = RequestHead::new(Method::Get, "/api/me")
        .with_header("host", native.h.site().host())
        .with_header("authorization", format!("Bearer {}", tokens.access_token));
    assert_eq!(
        native.authority.authorize(&bearer),
        Err(NativeError::InvalidToken)
    );

    // A copied token with another key's proof.
    let thief = Installation::new();
    assert_eq!(
        native
            .authority
            .authorize(&native.resource(&thief, &tokens.access_token, "/api/me")),
        Err(NativeError::InvalidDpopProof)
    );

    // Proof without `ath`.
    let nonce = native.nonce();
    let no_ath = RequestHead::new(Method::Get, "/api/me")
        .with_header("host", native.h.site().host())
        .with_header("authorization", format!("DPoP {}", tokens.access_token))
        .with_header(
            DPOP_HEADER,
            native.proof_for(&installation, Method::Get, "/api/me", None, Some(&nonce)),
        );
    assert_eq!(
        native.authority.authorize(&no_ath),
        Err(NativeError::InvalidDpopProof)
    );

    // Five minutes later the token is dead even with a valid proof.
    native.h.clock.advance(301);
    assert_eq!(
        native.authority.authorize(&native.resource(
            &installation,
            &tokens.access_token,
            "/api/me"
        )),
        Err(NativeError::InvalidToken)
    );
    let head = native
        .authority
        .error_response(NativeError::InvalidToken, true);
    assert_eq!(head.status, 401);
    assert!(head.get("www-authenticate").unwrap().starts_with("DPoP "));
}

#[test]
fn refresh_rotates_once_and_reuse_revokes_the_family() {
    let native = Native::new();
    let installation = Installation::new();
    let first = native.login(&installation).unwrap();
    let second = native
        .refresh_with(&native.authority, &installation, &first.refresh_token)
        .unwrap();
    assert_ne!(second.refresh_token, first.refresh_token);
    assert_eq!(second.device_id, first.device_id);

    // A copied refresh token without the key is rejected and changes nothing.
    let thief = Installation::new();
    assert_eq!(
        native.refresh_with(&native.authority, &thief, &second.refresh_token),
        Err(NativeError::InvalidGrant)
    );
    assert!(native.store.families()[0].revoked_at.is_none());

    // Replaying the spent token revokes the whole family and closes its streams.
    assert_eq!(
        native.refresh_with(&native.authority, &installation, &first.refresh_token),
        Err(NativeError::InvalidGrant)
    );
    assert!(native.store.families()[0].revoked_at.is_some());
    assert!(native
        .h
        .streams
        .closed()
        .contains(&native.store.families()[0].id));
    assert_eq!(
        native.refresh_with(&native.authority, &installation, &second.refresh_token),
        Err(NativeError::InvalidGrant)
    );
    assert_eq!(
        native.authority.authorize(&native.resource(
            &installation,
            &second.access_token,
            "/api/me"
        )),
        Err(NativeError::InvalidToken)
    );
}

#[test]
fn concurrent_refreshes_yield_at_most_one_successor() {
    let native = Native::new();
    let installation = Installation::new();
    let tokens = native.login(&installation).unwrap();
    let replica = native.replica();
    let heads: Vec<RequestHead> = (0..8)
        .map(|_| native.signed(&installation, Method::Post, NATIVE_REFRESH_PATH))
        .collect();
    let results: Vec<Result<NativeTokenResponse, NativeError>> = std::thread::scope(|scope| {
        let handles: Vec<_> = heads
            .iter()
            .enumerate()
            .map(|(index, head)| {
                let authority: &NativeAuthority = if index % 2 == 0 {
                    native.authority.as_ref()
                } else {
                    &replica
                };
                let refresh_token = tokens.refresh_token.as_str();
                scope.spawn(move || {
                    authority.refresh(&NativeRefreshRequest {
                        head,
                        refresh_token,
                    })
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect()
    });
    assert!(results.iter().filter(|result| result.is_ok()).count() <= 1);
    let generation_one = native
        .store
        .refreshes()
        .iter()
        .filter(|refresh| refresh.generation == 1)
        .count();
    assert!(generation_one <= 1);
}

#[test]
fn failover_instance_continues_the_same_family() {
    let native = Native::new();
    let installation = Installation::new();
    let tokens = native.login(&installation).unwrap();
    let failover = native.replica();
    let next = native
        .refresh_with(&failover, &installation, &tokens.refresh_token)
        .unwrap();
    failover
        .authorize(&native.resource(&installation, &next.access_token, "/api/me"))
        .unwrap();
}

#[test]
fn regional_store_outage_fails_closed() {
    let native = Native::new();
    let installation = Installation::new();
    let tokens = native.login(&installation).unwrap();
    native.store.set_unavailable(true);
    assert_eq!(
        native.authority.authorize(&native.resource(
            &installation,
            &tokens.access_token,
            "/api/me"
        )),
        Err(NativeError::Unavailable)
    );
    assert_eq!(
        native.refresh_with(&native.authority, &installation, &tokens.refresh_token),
        Err(NativeError::Unavailable)
    );
}

#[test]
fn device_code_polls_pace_slow_down_and_deliver_once() {
    let native = Native::new();
    let installation = Installation::new();
    let tx = native
        .device_start(&installation, NativeClientKind::Desktop)
        .unwrap();

    let poll = native.poll(&installation, tx).unwrap();
    assert!(matches!(
        poll,
        DevicePoll::Waiting {
            state: PollState::Pending,
            interval: 5
        }
    ));
    let calls = native.idp.token_calls();
    // Too early: answered locally, the issuer is not contacted.
    native.poll(&installation, tx).unwrap();
    assert_eq!(native.idp.token_calls(), calls);

    native.idp.set_device_answer(DeviceAnswer::SlowDown);
    native.h.clock.advance(5);
    let poll = native.poll(&installation, tx).unwrap();
    assert!(matches!(
        poll,
        DevicePoll::Waiting {
            state: PollState::SlowDown,
            interval: 10
        }
    ));

    // Another installation cannot collect the result.
    let other = Installation::new();
    native.idp.set_device_answer(DeviceAnswer::Approve);
    native.h.clock.advance(10);
    assert_eq!(
        native.poll(&other, tx).unwrap_err(),
        NativeError::InvalidGrant
    );
    let DevicePoll::Approved(tokens) = native.poll(&installation, tx).unwrap() else {
        panic!("approved");
    };
    native
        .authority
        .authorize(&native.resource(&installation, &tokens.access_token, "/api/me"))
        .unwrap();
    native.h.clock.advance(10);
    assert_eq!(
        native.poll(&installation, tx).unwrap_err(),
        NativeError::InvalidGrant
    );
}

#[test]
fn device_code_denial_expiry_cancel_and_mobile_are_final() {
    let native = Native::new();
    let installation = Installation::new();

    let denied = native
        .device_start(&installation, NativeClientKind::Desktop)
        .unwrap();
    native.idp.set_device_answer(DeviceAnswer::Deny);
    assert_eq!(
        native.poll(&installation, denied).unwrap().state(),
        PollState::Denied
    );
    native.idp.set_device_answer(DeviceAnswer::Pending);

    let expired = native
        .device_start(&installation, NativeClientKind::Desktop)
        .unwrap();
    native.h.clock.advance(601);
    assert_eq!(
        native.poll(&installation, expired).unwrap().state(),
        PollState::Expired
    );

    let cancelled = native
        .device_start(&installation, NativeClientKind::Desktop)
        .unwrap();
    let head = native.signed(&installation, Method::Post, DEVICE_CANCEL_PATH);
    native
        .authority
        .device_cancel(&DevicePollRequest {
            head: &head,
            tx: cancelled,
        })
        .unwrap();
    assert_eq!(
        native.poll(&installation, cancelled).unwrap_err(),
        NativeError::InvalidGrant
    );

    assert_eq!(
        native.device_start(&installation, NativeClientKind::Mobile),
        Err(NativeError::PolicyDenied)
    );
}

fn browser_session(native: &Native) -> (String, String) {
    let logged_in = native
        .h
        .login(maktab_protocol::auth::ReturnRoute::Home)
        .unwrap();
    let csrf = native.h.bootstrap(&logged_in.session_cookie).csrf_token;
    (logged_in.session_cookie, csrf)
}

fn delete_head(
    native: &Native,
    device: maktab_protocol::DeviceId,
    cookie: &str,
    csrf: &str,
) -> RequestHead {
    let path = format!("{DEVICES_PATH_PREFIX}{}", device.0);
    native
        .h
        .with_session(
            RequestHead::new(Method::Delete, path)
                .with_header("host", native.h.site().host())
                .with_header("origin", native.h.site().origin())
                .with_header("sec-fetch-site", "same-origin"),
            cookie,
        )
        .with_header(maktab_server::auth::csrf::CSRF_HEADER, csrf)
}

#[test]
fn remote_removal_denies_unexpired_tokens_immediately_and_is_audited() {
    let native = Native::new();
    native.h.idp.set_amr(&["pwd", "mfa"]);
    let installation = Installation::new();
    let tokens = native.login(&installation).unwrap();
    let family = native.store.families()[0].id;
    native
        .authority
        .authorize(&native.resource(&installation, &tokens.access_token, "/api/me"))
        .unwrap();

    let (cookie, csrf) = browser_session(&native);
    // Without the CSRF token, or from another origin, nothing changes.
    let mut forged = delete_head(&native, tokens.device_id, &cookie, &random_token());
    assert_eq!(
        native
            .authority
            .remove_device(&forged, native.h.rp.sessions())
            .unwrap_err(),
        NativeError::Forbidden
    );
    forged = delete_head(&native, tokens.device_id, &cookie, &csrf)
        .with_header("origin", "https://evil.example");
    assert!(native
        .authority
        .remove_device(&forged, native.h.rp.sessions())
        .is_err());
    assert!(native.store.families()[0].revoked_at.is_none());

    let response = native
        .authority
        .remove_device(
            &delete_head(&native, tokens.device_id, &cookie, &csrf),
            native.h.rp.sessions(),
        )
        .unwrap();
    assert_eq!(response.status, 204);

    // The access token has not expired, yet the next request is refused.
    assert_eq!(
        native.authority.authorize(&native.resource(
            &installation,
            &tokens.access_token,
            "/api/me"
        )),
        Err(NativeError::InvalidToken)
    );
    assert_eq!(
        native.refresh_with(&native.authority, &installation, &tokens.refresh_token),
        Err(NativeError::InvalidGrant)
    );
    assert!(native.h.streams.closed().contains(&family));
    let audit = native.audit.records();
    assert_eq!(audit.len(), 1);
    assert_eq!(audit[0].event, AuditEvent::AccessRevoked);
    assert_eq!(audit[0].device, tokens.device_id);
    // Upstream cleanup was attempted as the public client.
    assert_eq!(native.idp.state().revoked.len(), 1);

    // The revoked key cannot enroll again; a new key can.
    assert_eq!(native.login(&installation), Err(NativeError::InvalidGrant));
    native.login(&Installation::new()).unwrap();
}

#[test]
fn removal_requires_recent_strong_authentication() {
    let native = Native::new();
    native.h.idp.set_amr(&["pwd"]);
    let installation = Installation::new();
    let tokens = native.login(&installation).unwrap();
    let (cookie, csrf) = browser_session(&native);
    assert_eq!(
        native
            .authority
            .remove_device(
                &delete_head(&native, tokens.device_id, &cookie, &csrf),
                native.h.rp.sessions(),
            )
            .unwrap_err(),
        NativeError::StepUp
    );
    assert!(native.store.families()[0].revoked_at.is_none());
    assert!(native.audit.records().is_empty());
}

#[test]
fn a_foreign_proof_cannot_remove_a_device() {
    let native = Native::new();
    native.idp.set_amr(&["pwd", "mfa"]);
    let installation = Installation::new();
    let tokens = native.login(&installation).unwrap();
    let path = format!("{DEVICES_PATH_PREFIX}{}", tokens.device_id.0);
    let thief = Installation::new();
    let nonce = native.nonce();
    let head = RequestHead::new(Method::Delete, path.clone())
        .with_header("host", native.h.site().host())
        .with_header("authorization", format!("DPoP {}", tokens.access_token))
        .with_header(
            DPOP_HEADER,
            native.proof_for(
                &thief,
                Method::Delete,
                &path,
                Some(&tokens.access_token),
                Some(&nonce),
            ),
        );
    assert_eq!(
        native
            .authority
            .remove_device(&head, native.h.rp.sessions())
            .unwrap_err(),
        NativeError::InvalidDpopProof
    );
    assert!(native.store.devices()[0].is_active());

    // The installation itself (recent MFA) may remove itself.
    let head = RequestHead::new(Method::Delete, path.clone())
        .with_header("host", native.h.site().host())
        .with_header("authorization", format!("DPoP {}", tokens.access_token))
        .with_header(
            DPOP_HEADER,
            native.proof_for(
                &installation,
                Method::Delete,
                &path,
                Some(&tokens.access_token),
                Some(&nonce),
            ),
        );
    assert_eq!(
        native
            .authority
            .remove_device(&head, native.h.rp.sessions())
            .unwrap()
            .status,
        204
    );
    assert!(!native.store.devices()[0].is_active());
}

#[test]
fn native_logout_ends_only_this_family() {
    let native = Native::new();
    let installation = Installation::new();
    let tokens = native.login(&installation).unwrap();
    let nonce = native.nonce();
    let head = RequestHead::new(Method::Post, NATIVE_LOGOUT_PATH)
        .with_header("host", native.h.site().host())
        .with_header("authorization", format!("DPoP {}", tokens.access_token))
        .with_header(
            DPOP_HEADER,
            native.proof_for(
                &installation,
                Method::Post,
                NATIVE_LOGOUT_PATH,
                Some(&tokens.access_token),
                Some(&nonce),
            ),
        );
    assert_eq!(native.authority.logout(&head).unwrap().status, 204);
    assert!(native.store.families()[0].revoked_at.is_some());
    assert!(native.store.devices()[0].is_active());
    assert_eq!(
        native.refresh_with(&native.authority, &installation, &tokens.refresh_token),
        Err(NativeError::InvalidGrant)
    );
}

#[test]
fn removed_membership_ends_refresh() {
    let native = Native::new();
    let installation = Installation::new();
    let tokens = native.login(&installation).unwrap();
    native
        .h
        .store
        .put_membership(maktab_server::auth::Membership {
            tenant: native.h.tenant,
            actor: native.h.actor,
            role: maktab_protocol::WorkspaceRole::Member,
            status: maktab_server::auth::MemberStatus::Removed,
        });
    assert_eq!(
        native.authority.authorize(&native.resource(
            &installation,
            &tokens.access_token,
            "/api/me"
        )),
        Err(NativeError::InvalidToken)
    );
    assert_eq!(
        native.refresh_with(&native.authority, &installation, &tokens.refresh_token),
        Err(NativeError::InvalidGrant)
    );
    assert!(native.store.families()[0].revoked_at.is_some());
}

#[test]
fn migration_forces_rls_and_stores_no_secrets() {
    let code: String = NATIVE_MIGRATION_SQL
        .lines()
        .filter(|line| !line.trim_start().starts_with("--"))
        .collect::<Vec<_>>()
        .join("\n");
    let tables: Vec<&str> = code
        .split("CREATE TABLE ")
        .skip(1)
        .map(|rest| rest.split_whitespace().next().unwrap())
        .collect();
    assert_eq!(
        tables,
        [
            "devices",
            "native_tx",
            "grant_families",
            "refreshes",
            "dpop_replay"
        ]
    );
    for table in &tables {
        assert!(code.contains(&format!("ALTER TABLE {table} ENABLE ROW LEVEL SECURITY;")));
        assert!(code.contains(&format!("ALTER TABLE {table} FORCE ROW LEVEL SECURITY;")));
    }
    let lowered = code.to_ascii_lowercase();
    for banned in [
        "access_token",
        "refresh_token",
        "id_token",
        "code_verifier",
        "client_secret",
        "password",
        " verifier ",
        " proof ",
    ] {
        assert!(!lowered.contains(banned), "{banned}");
    }
    let definers = code.matches("SECURITY DEFINER").count();
    assert!(definers >= 6);
    assert_eq!(
        code.matches("SET search_path = pg_catalog, public").count(),
        definers
    );
    assert!(code.trim_start().starts_with("BEGIN;"));
    assert!(code.trim_end().ends_with("COMMIT;"));
}
