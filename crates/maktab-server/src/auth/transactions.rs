//! Login transactions created by `POST /auth/start` and consumed once by the callback.
//!
//! State, nonce, browser binding and PKCE verifier are independent 32-byte random values.
//! Storage keeps only HMAC handles under domain-separated regional keys, the SHA-256 nonce
//! hash and the verifier sealed with AES-256-GCM. The sealed context binds the state MAC,
//! tenant, region, issuer, return route, binding version and redirect, so a tampered row
//! cannot be redeemed.

use super::store::LoginTransactionRecord;
use super::AuthRuntime;
use crate::http::origin::{decode_handle, HANDLE_BYTES};
use core::fmt;
use maktab_crypto::{pkce_s256_challenge, KeyPurpose, Mac32, SecretBytes, SecretString};
use maktab_protocol::auth::{
    ClientId, Issuer, LoginContext, LoginError, ReturnRoute, UnixTime, LOGIN_TRANSACTION_TTL_SECS,
};
use maktab_protocol::{HomeRegion, TenantId};

/// Secrets returned to the caller exactly once, to build the redirect and cookie.
pub struct IssuedTransaction {
    pub state: SecretString,
    pub nonce: SecretString,
    pub browser_binding: SecretString,
    pub code_challenge: String,
    pub expires_at: UnixTime,
}

impl fmt::Debug for IssuedTransaction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IssuedTransaction")
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

/// A transaction that was atomically marked used, with its unsealed PKCE verifier.
pub struct ConsumedTransaction {
    pub record: LoginTransactionRecord,
    pub verifier: SecretString,
}

impl fmt::Debug for ConsumedTransaction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConsumedTransaction")
            .field("tenant_id", &self.record.tenant_id)
            .finish_non_exhaustive()
    }
}

/// Everything the sealed verifier is bound to.
struct VerifierBinding<'a> {
    state_mac: &'a Mac32,
    tenant: TenantId,
    region: HomeRegion,
    issuer: &'a Issuer,
    route: ReturnRoute,
    binding_ver: u64,
    redirect_id: u16,
}

impl VerifierBinding<'_> {
    fn parts(&self) -> Vec<Vec<u8>> {
        vec![
            self.state_mac.as_bytes().to_vec(),
            self.tenant.0.as_bytes().to_vec(),
            self.region.as_str().as_bytes().to_vec(),
            self.issuer.as_str().as_bytes().to_vec(),
            self.route.id().to_be_bytes().to_vec(),
            self.binding_ver.to_be_bytes().to_vec(),
            self.redirect_id.to_be_bytes().to_vec(),
        ]
    }
}

fn binding_of(record: &LoginTransactionRecord) -> VerifierBinding<'_> {
    VerifierBinding {
        state_mac: &record.state_mac,
        tenant: record.tenant_id,
        region: record.region,
        issuer: &record.issuer,
        route: record.return_route,
        binding_ver: record.binding_ver,
        redirect_id: record.redirect_id,
    }
}

#[derive(Clone)]
pub struct LoginTransactions {
    runtime: AuthRuntime,
}

impl LoginTransactions {
    pub fn new(runtime: AuthRuntime) -> Self {
        Self { runtime }
    }

    fn fresh(&self) -> Result<SecretBytes, LoginError> {
        SecretBytes::random(self.runtime.rng.as_ref(), HANDLE_BYTES)
            .map_err(|_| LoginError::Unavailable)
    }

    /// Create and store a five-minute transaction for an already checked binding.
    pub fn create(
        &self,
        context: &LoginContext,
        route: ReturnRoute,
    ) -> Result<IssuedTransaction, LoginError> {
        let state = self.fresh()?;
        let nonce = self.fresh()?;
        let browser = self.fresh()?;
        let verifier = self.fresh()?.to_base64url();
        let nonce_text = nonce.to_base64url();
        let keys = &self.runtime.keys;
        let state_mac = keys.mac(KeyPurpose::LoginState, &[state.expose()]);
        let browser_mac = keys.mac(KeyPurpose::BrowserBinding, &[browser.expose()]);
        let redirect_id = context.redirect.id();
        let owned = VerifierBinding {
            state_mac: &state_mac,
            tenant: context.tenant,
            region: context.region,
            issuer: &context.issuer,
            route,
            binding_ver: context.binding_ver,
            redirect_id,
        }
        .parts();
        let parts: Vec<&[u8]> = owned.iter().map(Vec::as_slice).collect();
        let verifier_box = keys
            .key(KeyPurpose::VerifierBox)
            .seal(
                self.runtime.rng.as_ref(),
                &parts,
                verifier.expose().as_bytes(),
            )
            .map_err(|_| LoginError::Unavailable)?;
        let expires_at = self.runtime.clock.now().plus(LOGIN_TRANSACTION_TTL_SECS);
        self.runtime
            .store
            .insert_login_tx(LoginTransactionRecord {
                state_mac,
                browser_mac,
                nonce_hash: Mac32::digest(nonce_text.expose().as_bytes()),
                verifier_box,
                tenant_id: context.tenant,
                region: context.region,
                issuer: context.issuer.clone(),
                client_id: context.client.clone(),
                redirect_id,
                binding_ver: context.binding_ver,
                return_route: route,
                expires_at,
                used_at: None,
            })
            .map_err(|_| LoginError::Unavailable)?;
        Ok(IssuedTransaction {
            state: state.to_base64url(),
            nonce: nonce_text,
            browser_binding: browser.to_base64url(),
            code_challenge: pkce_s256_challenge(verifier.expose()),
            expires_at,
        })
    }

    /// Verify state MAC, browser binding, expiry, issuer, client and region, then consume
    /// the row with one conditional update. Of two racing callbacks at most one succeeds.
    pub fn consume(
        &self,
        state: &str,
        browser_binding: &str,
        issuer: &Issuer,
        client: &ClientId,
        region: HomeRegion,
    ) -> Result<ConsumedTransaction, LoginError> {
        let state = decode_handle(state).ok_or(LoginError::InvalidTransaction)?;
        let browser = decode_handle(browser_binding).ok_or(LoginError::InvalidTransaction)?;
        let keys = &self.runtime.keys;
        let state_mac = keys.mac(KeyPurpose::LoginState, &[state.expose()]);
        let browser_mac = keys.mac(KeyPurpose::BrowserBinding, &[browser.expose()]);
        let now = self.runtime.clock.now();
        let store = &self.runtime.store;
        let record = store
            .find_login_tx(&state_mac)
            .map_err(|_| LoginError::Unavailable)?
            .ok_or(LoginError::InvalidTransaction)?;
        if record.browser_mac != browser_mac || record.used_at.is_some() || now >= record.expires_at
        {
            return Err(LoginError::InvalidTransaction);
        }
        if record.issuer != *issuer {
            return Err(LoginError::InvalidIssuer);
        }
        if record.client_id != *client || record.region != region {
            return Err(LoginError::InvalidTransaction);
        }
        let consumed = store
            .consume_login_tx(&state_mac, &browser_mac, now)
            .map_err(|_| LoginError::Unavailable)?
            .ok_or(LoginError::InvalidTransaction)?;
        let owned = binding_of(&consumed).parts();
        let parts: Vec<&[u8]> = owned.iter().map(Vec::as_slice).collect();
        let opened = keys
            .key(KeyPurpose::VerifierBox)
            .open(&parts, &consumed.verifier_box)
            .map_err(|_| LoginError::InvalidTransaction)?;
        let verifier = String::from_utf8(opened.expose().to_vec())
            .map_err(|_| LoginError::InvalidTransaction)?;
        Ok(ConsumedTransaction {
            record: consumed,
            verifier: SecretString::new(verifier),
        })
    }
}
