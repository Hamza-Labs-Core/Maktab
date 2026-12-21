//! Native-client fixtures: a public-client synthetic issuer for `maktab-desktop` /
//! `maktab-mobile`, installations with in-memory proof keys and a regional native
//! deployment. Discovery and JWKS come from the shared fake issuer, which publishes this
//! issuer's runtime-generated signing key. Nothing touches a network.

#![allow(clippy::new_without_default)]

use super::{public_jwk, random_token, sign_compact, signing_key, FakeIdp, Harness};
use maktab_crypto::access_jwt::{AccessTokenSigner, AccessTokenVerifier};
use maktab_crypto::dpop::{build_proof, random_jti, EphemeralProofKey, ProofRequest};
use maktab_crypto::jose::oidc_half_hash;
use maktab_crypto::p256::ecdsa::SigningKey;
use maktab_crypto::{pkce_s256_challenge, OsRandom, SecretBytes};
use maktab_protocol::auth::{AuthEnvironment, ClientId, OrgIdentityMode};
use maktab_protocol::native::{NativeClientKind, NativeError, NativeTokenResponse};
use maktab_protocol::HomeRegion;
use maktab_server::auth::discovery::DiscoveryCache;
use maktab_server::auth::native::device_code::{
    DevicePoll, DevicePollRequest, DeviceStartRequest, DEVICE_AUTHORIZATION_PATH,
    DEVICE_CODE_GRANT, DEVICE_TOKEN_PATH,
};
use maktab_server::auth::native::exchange::{
    NativeExchangeRequest, NativeStartRequest, NATIVE_EXCHANGE_PATH, NATIVE_START_PATH,
};
use maktab_server::auth::native::proof::DPOP_HEADER;
use maktab_server::auth::native::refresh::{NativeRefreshRequest, NATIVE_REFRESH_PATH};
use maktab_server::auth::native::store::InMemoryNativeStore;
use maktab_server::auth::native::{InMemoryAudit, NativeAuthority, NativeConfig, NativeRuntime};
use maktab_server::auth::AuthRuntime;
use maktab_server::clock::{Clock, ManualClock};
use maktab_server::http::{
    parse_query, BackChannel, Method, OutboundRequest, OutboundResponse, RequestHead,
    TransportError,
};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use uuid::Uuid;

pub const DESKTOP_CLIENT: &str = "maktab-desktop-test";
pub const MOBILE_CLIENT: &str = "maktab-mobile-test";
pub const NATIVE_KID: &str = "synthetic-native-key";
pub const LOOPBACK: &str = "http://127.0.0.1:49152/oauth/callback";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeviceAnswer {
    Pending,
    SlowDown,
    Approve,
    Deny,
}

pub struct CodeGrant {
    pub client_id: String,
    pub redirect_uri: String,
    pub challenge: String,
    pub nonce: String,
    pub subject: String,
    pub used: bool,
}

#[derive(Default)]
pub struct NativeIdpState {
    pub codes: HashMap<String, CodeGrant>,
    pub device_codes: HashMap<String, String>,
    pub device_answer: Option<DeviceAnswer>,
    pub token_calls: usize,
    pub device_calls: usize,
    pub revoked: Vec<String>,
    pub amr: Vec<String>,
    pub upstream_refresh: Vec<String>,
}

/// Public-client issuer for `maktab-desktop` / `maktab-mobile`; everything else
/// (discovery, JWKS) is answered by the shared fake issuer.
pub struct NativeIdp {
    pub harness_idp: Arc<FakeIdp>,
    pub issuer: String,
    pub key: SigningKey,
    pub sid: String,
    pub clock: Arc<ManualClock>,
    pub state: Mutex<NativeIdpState>,
}

pub fn json_response(status: u16, body: &Value) -> OutboundResponse {
    OutboundResponse {
        status,
        headers: vec![(
            String::from("content-type"),
            String::from("application/json"),
        )],
        body: body.to_string().into_bytes(),
    }
}

pub fn form_of(request: &OutboundRequest) -> HashMap<String, String> {
    std::str::from_utf8(&request.body)
        .ok()
        .and_then(|body| parse_query(body).ok())
        .unwrap_or_default()
        .into_iter()
        .collect()
}

impl NativeIdp {
    pub fn new(harness: &Harness) -> Self {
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

    pub fn state(&self) -> std::sync::MutexGuard<'_, NativeIdpState> {
        self.state.lock().unwrap()
    }

    pub fn set_amr(&self, amr: &[&str]) {
        self.state().amr = amr.iter().map(|value| (*value).to_owned()).collect();
    }

    pub fn set_device_answer(&self, answer: DeviceAnswer) {
        self.state().device_answer = Some(answer);
    }

    pub fn token_calls(&self) -> usize {
        self.state().token_calls
    }

    /// The system browser visits the authorization URL; returns the code.
    pub fn authorize(&self, url: &str, subject: &str) -> (String, String) {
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

    pub fn id_token(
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

    pub fn tokens(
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

    pub fn token(&self, request: &OutboundRequest) -> OutboundResponse {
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

    pub fn device_authorization(
        &self,
        request: &OutboundRequest,
        subject: &str,
    ) -> OutboundResponse {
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

pub struct NativeBackChannel {
    pub idp: Arc<NativeIdp>,
    pub subject: String,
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
pub struct Installation {
    pub key: EphemeralProofKey,
}

impl Installation {
    pub fn new() -> Self {
        Self {
            key: EphemeralProofKey::generate(&OsRandom).unwrap(),
        }
    }
}

/// One regional deployment with native clients configured.
pub struct Native {
    pub h: Harness,
    pub idp: Arc<NativeIdp>,
    pub store: Arc<InMemoryNativeStore>,
    pub audit: Arc<InMemoryAudit>,
    pub runtime: NativeRuntime,
    pub discovery: Arc<DiscoveryCache>,
    pub config: NativeConfig,
    pub authority: Arc<NativeAuthority>,
}

impl Native {
    pub fn new() -> Self {
        Self::with(AuthEnvironment::Qa, HomeRegion::Eu)
    }

    pub fn with(environment: AuthEnvironment, region: HomeRegion) -> Self {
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
        let store = Arc::new(InMemoryNativeStore::new().with_identity_ledger(
            maktab_server::auth::ledger::IdentityRecorder::new(
                h.identity_ledger.clone(),
                Arc::new(OsRandom),
            ),
            h.now(),
        ));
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
    pub fn replica(&self) -> NativeAuthority {
        NativeAuthority::new(
            self.config.clone(),
            self.runtime.clone(),
            self.discovery.clone(),
        )
    }

    pub fn origin(&self) -> &'static str {
        self.h.site().origin()
    }

    pub fn nonce(&self) -> String {
        self.authority.proofs().nonces().issue(self.h.now())
    }

    pub fn proof_for(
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

    pub fn signed(&self, installation: &Installation, method: Method, path: &str) -> RequestHead {
        let nonce = self.nonce();
        let proof = self.proof_for(installation, method, path, None, Some(&nonce));
        RequestHead::new(method, path)
            .with_header("host", self.h.site().host())
            .with_header(DPOP_HEADER, proof)
    }

    pub fn resource(
        &self,
        installation: &Installation,
        access_token: &str,
        path: &str,
    ) -> RequestHead {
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

    pub fn login(&self, installation: &Installation) -> Result<NativeTokenResponse, NativeError> {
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

    pub fn start(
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

    pub fn exchange(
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

    pub fn refresh_with(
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

    pub fn device_start(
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

    pub fn poll(&self, installation: &Installation, tx: Uuid) -> Result<DevicePoll, NativeError> {
        let head = self.signed(installation, Method::Post, DEVICE_TOKEN_PATH);
        self.authority
            .device_poll(&DevicePollRequest { head: &head, tx })
    }
}

/// Client-side per-attempt values: independent 32-byte verifier, state and nonce.
pub struct Attempt {
    pub verifier: String,
    pub state: String,
    pub nonce: String,
}

impl Attempt {
    pub fn new() -> Self {
        Self {
            verifier: random_token(),
            state: random_token(),
            nonce: random_token(),
        }
    }
}
