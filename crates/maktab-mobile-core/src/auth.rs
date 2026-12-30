//! One sign-in in the system browser, for both phones (RFC 8252, PKCE S256, DPoP).
//!
//! The host opens addresses and sends requests. What is asked, what a callback must look like
//! and what a proof signs is decided here, with the code that the desktop app uses. The key of
//! the proof never comes here: the Secure Enclave or the Keystore signs.

use crate::error::{guard, lock, MobileError};
use maktab_crypto::dpop::{build_proof, random_jti, KeyError, ProofKey, ProofRequest, PublicJwk};
use maktab_crypto::{base64url_encode, p256, OsRandom, SecretString};
use maktab_protocol::auth::AuthEnvironment;
use maktab_protocol::mobile::region_from_code;
use maktab_protocol::native::{
    NativeClientKind, NativeRedirect, NativeStartResponse, NATIVE_TRANSACTION_TTL_SECS,
};
use maktab_protocol::HomeRegion;
use maktab_sdk::auth::native::{CallbackError, NativeAttempt};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

const ENVIRONMENT: AuthEnvironment = AuthEnvironment::Production;
const START_PATH: &str = "/auth/native/start";
const EXCHANGE_PATH: &str = "/auth/native/exchange";
const MAX_ADDRESS_BYTES: usize = 8_192;
const MAX_RESPONSE_BYTES: usize = 64 * 1_024;

/// A POST request that the host sends, with a DPoP proof when `proof` is set.
#[derive(Clone, Eq, PartialEq, uniffi::Record)]
pub struct SignInRequest {
    pub url: String,
    pub body: Vec<u8>,
    pub proof: bool,
}

enum Step {
    New,
    Started { tx: Uuid, until: u64 },
    Over,
}

struct Inner {
    attempt: NativeAttempt,
    step: Step,
}

/// One attempt. It is over after one callback, whatever that contained.
#[derive(uniffi::Object)]
pub struct SignInAttempt {
    origin: &'static str,
    redirect: String,
    organisation: String,
    inner: Mutex<Inner>,
}

#[uniffi::export]
impl SignInAttempt {
    /// `organisation` is the short name of the workspace. The answer comes back to an address
    /// of the home region where the law wants everything to stay there.
    #[uniffi::constructor]
    pub fn new(region: String, organisation: String) -> Result<Arc<Self>, MobileError> {
        guard("sign_in.new", || {
            let region = region_from_code(&region).ok_or(MobileError::Unsupported)?;
            let named = (1..=64).contains(&organisation.len())
                && organisation
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
            if !named {
                return Err(MobileError::Unsupported);
            }
            let redirect = match region {
                HomeRegion::MeKsa => NativeRedirect::RegionalAppLink,
                _ => NativeRedirect::GlobalAppLink,
            };
            debug_assert!(redirect.allowed_for(NativeClientKind::Mobile));
            let attempt = NativeAttempt::new(&OsRandom).map_err(|_| MobileError::Internal)?;
            tracing::info!(name: "sign_in.begin", region = region.as_str());
            Ok(Arc::new(Self {
                origin: ENVIRONMENT
                    .regional_origin(region)
                    .ok_or(MobileError::Unsupported)?,
                redirect: redirect
                    .uri(ENVIRONMENT, region)
                    .ok_or(MobileError::Unsupported)?,
                organisation,
                inner: Mutex::new(Inner {
                    attempt,
                    step: Step::New,
                }),
            }))
        })
    }

    /// Where the browser comes back to.
    pub fn redirect_uri(&self) -> String {
        self.redirect.clone()
    }

    /// The first request, to the home region.
    pub fn start_request(&self) -> SignInRequest {
        let inner = lock(&self.inner);
        let body = serde_json::json!({
            "org": self.organisation,
            "client": NativeClientKind::Mobile,
            "redirect_uri": self.redirect,
            "code_challenge": inner.attempt.challenge(),
            "nonce": inner.attempt.nonce().expose(),
            "state": inner.attempt.state().expose(),
        });
        SignInRequest {
            url: format!("{}{START_PATH}", self.origin),
            body: body.to_string().into_bytes(),
            proof: false,
        }
    }

    /// The answer to the first request. Returns the address to open in the system browser,
    /// which is always one of the identity service.
    pub fn accept_start(&self, response: Vec<u8>, now_unix: u64) -> Result<String, MobileError> {
        guard("sign_in.start", || {
            let mut inner = lock(&self.inner);
            if !matches!(inner.step, Step::New) || response.len() > MAX_RESPONSE_BYTES {
                return Err(MobileError::Stale);
            }
            let start: NativeStartResponse =
                serde_json::from_slice(&response).map_err(|_| MobileError::Unsupported)?;
            let url = &start.authorization_url;
            let ours = url
                .strip_prefix(ENVIRONMENT.issuer_url())
                .is_some_and(|rest| rest.starts_with('/'))
                && url.len() <= MAX_ADDRESS_BYTES
                && !url.contains(['#', '\\'])
                && url.bytes().all(|byte| byte.is_ascii_graphic());
            if start.tx.is_nil() || !ours {
                return Err(MobileError::Unsupported);
            }
            let left = start.expires_at.secs().saturating_sub(now_unix);
            if left == 0 {
                return Err(MobileError::Stale);
            }
            inner.attempt.set_start(&start);
            inner.step = Step::Started {
                tx: start.tx,
                until: now_unix.saturating_add(left.min(NATIVE_TRANSACTION_TTL_SECS)),
            };
            Ok(start.authorization_url)
        })
    }

    /// The address that the browser came back with. Returns the request that ends the sign-in.
    pub fn accept_callback(
        &self,
        address: String,
        now_unix: u64,
    ) -> Result<SignInRequest, MobileError> {
        guard("sign_in.callback", || {
            let query = address
                .strip_prefix(self.redirect.as_str())
                .and_then(|rest| rest.strip_prefix('?'))
                .filter(|query| !query.contains('#'))
                .ok_or(MobileError::Unsupported)?;
            let mut inner = lock(&self.inner);
            let Step::Started { tx, until } = std::mem::replace(&mut inner.step, Step::Over) else {
                return Err(MobileError::Stale);
            };
            if now_unix >= until {
                return Err(MobileError::Stale);
            }
            let code: SecretString = inner
                .attempt
                .accept_callback(query, ENVIRONMENT.issuer_url())
                .map_err(|error| match error {
                    CallbackError::Denied => MobileError::Cancelled,
                    CallbackError::Invalid => MobileError::Unsupported,
                })?;
            let body = serde_json::json!({
                "tx": tx,
                "code": code.expose(),
                "state": inner.attempt.state().expose(),
                "code_verifier": inner.attempt.verifier().expose(),
            });
            Ok(SignInRequest {
                url: format!("{}{EXCHANGE_PATH}", self.origin),
                body: body.to_string().into_bytes(),
                proof: true,
            })
        })
    }
}

/// Remembers what has to be signed. The signature itself is made outside.
struct Draft {
    key: PublicJwk,
    input: Mutex<Vec<u8>>,
}

impl ProofKey for Draft {
    fn public_jwk(&self) -> PublicJwk {
        self.key
    }

    fn sign_es256(&self, input: &[u8]) -> Result<[u8; 64], KeyError> {
        *lock(&self.input) = input.to_vec();
        Ok([0; 64])
    }
}

/// The bytes that the device key signs to prove one POST request. `public_key` is the
/// uncompressed point of the key, 65 bytes, and `nonce` the last `DPoP-Nonce` of the server.
#[uniffi::export]
pub fn proof_input(
    url: String,
    public_key: Vec<u8>,
    nonce: Option<String>,
    now_unix: u64,
) -> Result<Vec<u8>, MobileError> {
    resource_proof(url, public_key, nonce, now_unix, None, false)
}

/// A proof for exactly one resource request, including the access digest when authenticated.
#[uniffi::export]
pub fn resource_proof(
    url: String,
    public_key: Vec<u8>,
    nonce: Option<String>,
    now_unix: u64,
    access: Option<String>,
    get: bool,
) -> Result<Vec<u8>, MobileError> {
    guard("sign_in.proof", || {
        let draft = Draft {
            key: PublicJwk::from_sec1(&public_key).map_err(|_| MobileError::KeyLocked)?,
            input: Mutex::default(),
        };
        let jti = random_jti(&OsRandom).map_err(|_| MobileError::Internal)?;
        let request = ProofRequest {
            method: if get { "GET" } else { "POST" },
            uri: &url,
            iat: now_unix,
            jti: &jti,
            nonce: nonce.as_deref(),
            access_token: access.as_deref(),
        };
        build_proof(&draft, &request).map_err(|_| MobileError::KeyLocked)?;
        let input = std::mem::take(&mut *lock(&draft.input));
        Ok(input)
    })
}

/// The value of the `DPoP` header: the signed bytes with their signature, which both phone
/// systems return in DER.
#[uniffi::export]
pub fn finish_proof(input: Vec<u8>, signature_der: Vec<u8>) -> Result<String, MobileError> {
    guard("sign_in.proof", || {
        let input = String::from_utf8(input).map_err(|_| MobileError::Unsupported)?;
        let signature =
            p256::ecdsa::Signature::from_der(&signature_der).map_err(|_| MobileError::KeyLocked)?;
        Ok(format!(
            "{input}.{}",
            base64url_encode(&signature.to_bytes())
        ))
    })
}

#[test]
fn native_response_is_bounded_and_dpop_only() {
    let response = |kind: &str| {
        serde_json::to_vec(&serde_json::json!({"token_type":kind,"access_token":"canary","refresh_token":"other","expires_in":60,"device_id":"c048c763-31c3-4a92-8d46-4e1872a11da9"})).unwrap()
    };
    assert!(native_tokens(response("Bearer"), 10).is_err());
    assert!(native_tokens(vec![0; MAX_RESPONSE_BYTES + 1], 10).is_err());
    assert_eq!(
        native_tokens(response("DPoP"), 10).unwrap().expires_unix,
        70
    );
}

/// An exchange or rotation response. No Debug implementation and no raw error strings.
#[derive(uniffi::Record)]
pub struct NativeSession {
    pub access: String,
    pub refresh: String,
    pub expires_unix: u64,
}

#[uniffi::export]
#[tracing::instrument(skip_all)]
pub fn native_tokens(body: Vec<u8>, now_unix: u64) -> Result<NativeSession, MobileError> {
    guard("sign_in.tokens", || {
        if body.len() > MAX_RESPONSE_BYTES {
            return Err(MobileError::BudgetExceeded);
        }
        let reply: maktab_protocol::native::NativeTokenResponse =
            serde_json::from_slice(&body).map_err(|_| MobileError::Unsupported)?;
        if reply.token_type != maktab_protocol::native::DPOP_TOKEN_TYPE
            || reply.expires_in == 0
            || reply.refresh_token.is_empty()
            || reply.access_token.is_empty()
            || !reply.access_token.bytes().all(|b| b.is_ascii_graphic())
        {
            return Err(MobileError::Unsupported);
        }
        Ok(NativeSession {
            access: reply.access_token,
            refresh: reply.refresh_token,
            expires_unix: now_unix
                .checked_add(reply.expires_in)
                .ok_or(MobileError::Unsupported)?,
        })
    })
}

/// Only a namespace for local state. Authorization always happens on the regional service.
#[uniffi::export]
#[tracing::instrument(skip_all)]
pub fn session_account(access: String, region: String) -> Result<String, MobileError> {
    let mut parts = access.split('.');
    let payload = parts.nth(1).ok_or(MobileError::Unsupported)?;
    if parts.next().is_none_or(str::is_empty) || parts.next().is_some() {
        return Err(MobileError::Unsupported);
    }
    let data = maktab_crypto::base64url_decode(payload).map_err(|_| MobileError::Unsupported)?;
    let claims: serde_json::Value =
        serde_json::from_slice(&data).map_err(|_| MobileError::Unsupported)?;
    let home = region_from_code(&region).ok_or(MobileError::Unsupported)?;
    if claims["region"] != serde_json::to_value(home).map_err(|_| MobileError::Unsupported)? {
        return Err(MobileError::Unsupported);
    }
    let id = claims["sub"]
        .as_str()
        .and_then(|s| Uuid::parse_str(s).ok())
        .filter(|v| !v.is_nil())
        .ok_or(MobileError::Unsupported)?;
    Ok(id.to_string())
}

/// Classify the final response after any DPoP nonce challenge. Never record
/// the request, the proof, or the response body.
#[uniffi::export]
pub fn sync_http_status(status: u16) -> Result<(), MobileError> {
    tracing::info!(name: "sync.http", status = u64::from(status));
    match status {
        200 => Ok(()),
        408 | 409 | 425 | 429 | 500..=599 => Err(MobileError::Offline),
        _ => Err(MobileError::PermissionLost),
    }
}

#[uniffi::export]
pub fn regional_origin(region: String) -> Result<String, MobileError> {
    let home = region_from_code(&region).ok_or(MobileError::Unsupported)?;
    let origin = ENVIRONMENT
        .regional_origin(home)
        .ok_or(MobileError::Unsupported)?;
    maktab_protocol::mobile::pin_document_host(
        home,
        origin
            .strip_prefix("https://")
            .ok_or(MobileError::Unsupported)?,
    )
    .map_err(|_| MobileError::Unsupported)?;
    Ok(origin.into())
}
