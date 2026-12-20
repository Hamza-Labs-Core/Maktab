//! `POST /auth/native/start` and `POST /auth/native/exchange` (RFC 8252 + PKCE S256).
//!
//! The installation generates independent 32-byte verifier, state and nonce values and a
//! P-256 proof key. Before the system browser opens, the region binds the S256 challenge,
//! nonce digest, state MAC, exact redirect, public client, tenant, binding version and
//! proof thumbprint to a five-minute transaction. The exchange must present the same
//! proof key, state and verifier; the transaction is consumed once; the code is redeemed
//! once as the public client; and the ID token is verified before any member lookup.

use super::store::{NativeFlow, NativeTxRecord};
use super::{
    native_event, reason_of, valid_upstream_code, NativeAuthority, NativeLogin, UpstreamReply,
};
use crate::auth::OrgHandle;
use crate::http::origin::decode_handle;
use crate::http::{form_encode, Method, RequestHead};
use maktab_crypto::secret::is_valid_pkce_verifier;
use maktab_crypto::{base64url_decode, constant_time_eq, pkce_s256_challenge, KeyPurpose, Mac32};
use maktab_protocol::native::{
    NativeClientKind, NativeError, NativeOutcome, NativeRedirect, NativeStartResponse,
    NativeTokenResponse, NATIVE_TRANSACTION_TTL_SECS,
};
use uuid::Uuid;

pub const NATIVE_START_PATH: &str = "/auth/native/start";
pub const NATIVE_EXCHANGE_PATH: &str = "/auth/native/exchange";

/// `POST /auth/native/start` input (JSON body fields plus the request head).
pub struct NativeStartRequest<'a> {
    pub head: &'a RequestHead,
    pub org: &'a OrgHandle,
    pub client: NativeClientKind,
    pub redirect_uri: &'a str,
    pub code_challenge: &'a str,
    pub nonce: &'a str,
    pub state: &'a str,
}

/// `POST /auth/native/exchange` input.
pub struct NativeExchangeRequest<'a> {
    pub head: &'a RequestHead,
    pub tx: Uuid,
    pub code: &'a str,
    pub state: &'a str,
    pub code_verifier: &'a str,
}

fn valid_challenge(challenge: &str) -> bool {
    challenge.len() == 43 && base64url_decode(challenge).is_ok_and(|bytes| bytes.len() == 32)
}

impl NativeAuthority {
    fn state_mac(&self, state: &[u8], tx: Uuid) -> Mac32 {
        self.runtime
            .auth
            .keys
            .mac(KeyPurpose::NativeState, &[state, tx.as_bytes()])
    }

    /// Create the regional transaction and return the issuer authorization URL.
    pub fn start(
        &self,
        request: &NativeStartRequest<'_>,
    ) -> Result<NativeStartResponse, NativeError> {
        let _span = tracing::info_span!("native.start").entered();
        let result = self.start_inner(request);
        let outcome = if result.is_ok() {
            NativeOutcome::Started
        } else {
            NativeOutcome::Rejected
        };
        native_event!(
            "native.start",
            outcome,
            reason_of(&result),
            self.config.region()
        );
        result
    }

    fn start_inner(
        &self,
        request: &NativeStartRequest<'_>,
    ) -> Result<NativeStartResponse, NativeError> {
        let head = request.head;
        self.check_request(head, Method::Post, NATIVE_START_PATH)?;
        let client_id = self
            .config
            .client_id(request.client)
            .ok_or(NativeError::PolicyDenied)?
            .clone();
        let binding = self.org_binding(request.org)?;
        let environment = self.config.environment();
        let region = self.config.region();
        let redirect = NativeRedirect::parse(environment, region, request.redirect_uri)
            .ok_or(NativeError::InvalidRequest)?;
        if !self.config.policy.permits(request.client, redirect) {
            return Err(NativeError::PolicyDenied);
        }
        let redirect_uri = redirect
            .uri(environment, region)
            .ok_or(NativeError::PolicyDenied)?;
        if !valid_challenge(request.code_challenge) {
            return Err(NativeError::InvalidRequest);
        }
        let state = decode_handle(request.state).ok_or(NativeError::InvalidRequest)?;
        decode_handle(request.nonce).ok_or(NativeError::InvalidRequest)?;
        let now = self.now();
        let proof = self.proofs.check(head, None, now)?;

        // Only now may the issuer be contacted.
        let metadata = self
            .discovery
            .metadata(environment, &self.config.issuer)
            .map_err(|_| NativeError::Unavailable)?;
        let tx = self.random_uuid()?;
        let expires_at = now.plus(NATIVE_TRANSACTION_TTL_SECS);
        self.runtime
            .store
            .insert_native_tx(NativeTxRecord {
                id: tx,
                tenant_id: binding.tenant,
                region,
                client: request.client,
                client_id: client_id.clone(),
                issuer: self.config.issuer.clone(),
                jkt: proof.jkt,
                binding_ver: binding.binding_ver,
                flow: NativeFlow::AuthorizationCode {
                    redirect,
                    challenge: request.code_challenge.to_owned(),
                    nonce_hash: Mac32::digest(request.nonce.as_bytes()),
                    state_mac: self.state_mac(state.expose(), tx),
                },
                expires_at,
                used_at: None,
            })
            .map_err(|_| NativeError::Unavailable)?;
        let query = form_encode(&[
            ("response_type", "code"),
            ("client_id", client_id.as_str()),
            ("redirect_uri", redirect_uri.as_str()),
            ("scope", "openid"),
            ("state", request.state),
            ("nonce", request.nonce),
            ("code_challenge", request.code_challenge),
            ("code_challenge_method", "S256"),
        ]);
        Ok(NativeStartResponse {
            tx,
            authorization_url: format!("{}?{query}", metadata.authorization_endpoint),
            expires_at,
            iss_required: metadata.authorization_response_iss_parameter_supported,
        })
    }

    /// Redeem the code once and issue regional DPoP-bound tokens.
    pub fn exchange(
        &self,
        request: &NativeExchangeRequest<'_>,
    ) -> Result<NativeTokenResponse, NativeError> {
        let _span = tracing::info_span!("native.exchange").entered();
        let result = self.exchange_inner(request);
        match &result {
            Ok(_) => native_event!(
                "native.exchange",
                NativeOutcome::Issued,
                "none",
                self.config.region()
            ),
            Err(error) => native_event!(
                "native.exchange",
                NativeOutcome::Rejected,
                error.as_str(),
                self.config.region()
            ),
        }
        result
    }

    fn exchange_inner(
        &self,
        request: &NativeExchangeRequest<'_>,
    ) -> Result<NativeTokenResponse, NativeError> {
        let head = request.head;
        self.check_request(head, Method::Post, NATIVE_EXCHANGE_PATH)?;
        if !is_valid_pkce_verifier(request.code_verifier) || !valid_upstream_code(request.code) {
            return Err(NativeError::InvalidRequest);
        }
        let state = decode_handle(request.state).ok_or(NativeError::InvalidRequest)?;
        let now = self.now();
        let proof = self.proofs.check(head, None, now)?;

        let store = &self.runtime.store;
        let record = store
            .find_native_tx(request.tx)
            .map_err(|_| NativeError::Unavailable)?
            .ok_or(NativeError::InvalidGrant)?;
        let NativeFlow::AuthorizationCode {
            redirect,
            challenge,
            nonce_hash,
            state_mac,
        } = &record.flow
        else {
            return Err(NativeError::InvalidGrant);
        };
        let challenge_ok = constant_time_eq(
            pkce_s256_challenge(request.code_verifier).as_bytes(),
            challenge.as_bytes(),
        );
        if record.jkt != proof.jkt
            || self.state_mac(state.expose(), record.id) != *state_mac
            || !challenge_ok
            || record.used_at.is_some()
            || now >= record.expires_at
            || record.region != self.config.region()
            || record.issuer != self.config.issuer
            || self.config.client_id(record.client) != Some(&record.client_id)
        {
            return Err(NativeError::InvalidGrant);
        }
        let consumed = store
            .consume_native_tx(record.id, &proof.jkt, now)
            .map_err(|_| NativeError::Unavailable)?
            .ok_or(NativeError::InvalidGrant)?;
        self.recheck_binding(consumed.tenant_id, consumed.binding_ver)?;

        let environment = self.config.environment();
        let redirect_uri = redirect
            .uri(environment, self.config.region())
            .ok_or(NativeError::InvalidGrant)?;
        let metadata = self
            .discovery
            .metadata(environment, &self.config.issuer)
            .map_err(|_| NativeError::Unavailable)?;
        let tokens = match self.upstream_token_call(
            &metadata.token_endpoint,
            &[
                ("grant_type", "authorization_code"),
                ("code", request.code),
                ("redirect_uri", redirect_uri.as_str()),
                ("code_verifier", request.code_verifier),
                ("client_id", consumed.client_id.as_str()),
            ],
        ) {
            UpstreamReply::Tokens(tokens) => tokens,
            UpstreamReply::Error(_) => return Err(NativeError::InvalidGrant),
            UpstreamReply::Unreachable => return Err(NativeError::Unavailable),
        };
        let subject = self.verify_id_token(
            &tokens,
            &consumed.client_id,
            Some(*nonce_hash.as_bytes()),
            Some(request.code),
        )?;
        let actor = self.resolve_member(consumed.tenant_id, consumed.binding_ver, &subject)?;
        // The upstream access token is not needed past `at_hash`; drop it here.
        let upstream_refresh = tokens.refresh_token;
        drop(tokens.access_token);
        self.issue_grant(NativeLogin {
            tenant: consumed.tenant_id,
            actor,
            client: consumed.client,
            jkt: proof.jkt,
            binding_ver: consumed.binding_ver,
            subject,
            upstream_refresh,
        })
    }
}
