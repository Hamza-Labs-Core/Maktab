//! Server-side DPoP: stateless regional nonces and atomic `(jkt, jti)` replay reservation.
//!
//! Nonces are `base64url(window || HMAC(window)[..16])` under the regional `DpopNonce`
//! key, so every replica in a region accepts them without shared state. The current and
//! previous windows are valid. Replay reservation goes through [`ReplayStore`] and fails
//! closed when that store is unavailable.

use super::store::ReplayStore;
use crate::http::origin::RegionalSite;
use crate::http::RequestHead;
use maktab_crypto::dpop::{verify_proof, ProofCheck, VerifiedProof};
use maktab_crypto::RegionalKeyring;
use maktab_crypto::{base64url_decode, base64url_encode, constant_time_eq, KeyPurpose, Mac32};
use maktab_protocol::auth::UnixTime;
use maktab_protocol::native::{NativeError, DPOP_NONCE_WINDOW_SECS, DPOP_REPLAY_TTL_SECS};
use std::sync::Arc;

pub const DPOP_HEADER: &str = "dpop";
pub const DPOP_NONCE_HEADER: &str = "dpop-nonce";
const NONCE_MAC_BYTES: usize = 16;

/// Stateless regional `DPoP-Nonce` issuer and checker.
#[derive(Clone)]
pub struct DpopNonces {
    keys: Arc<RegionalKeyring>,
}

impl DpopNonces {
    pub fn new(keys: Arc<RegionalKeyring>) -> Self {
        Self { keys }
    }

    fn for_window(&self, window: u64) -> String {
        let window_bytes = window.to_be_bytes();
        let mac = self
            .keys
            .mac(KeyPurpose::DpopNonce, &[window_bytes.as_slice()]);
        let mut raw = Vec::with_capacity(8 + NONCE_MAC_BYTES);
        raw.extend_from_slice(&window_bytes);
        raw.extend_from_slice(&mac.as_bytes()[..NONCE_MAC_BYTES]);
        base64url_encode(&raw)
    }

    pub fn issue(&self, now: UnixTime) -> String {
        self.for_window(now.secs() / DPOP_NONCE_WINDOW_SECS)
    }

    pub fn verify(&self, nonce: &str, now: UnixTime) -> bool {
        let Ok(raw) = base64url_decode(nonce) else {
            return false;
        };
        if raw.len() != 8 + NONCE_MAC_BYTES {
            return false;
        }
        let mut window_bytes = [0u8; 8];
        window_bytes.copy_from_slice(&raw[..8]);
        let window = u64::from_be_bytes(window_bytes);
        let current = now.secs() / DPOP_NONCE_WINDOW_SECS;
        if window != current && window.saturating_add(1) != current {
            return false;
        }
        let mac = self
            .keys
            .mac(KeyPurpose::DpopNonce, &[window_bytes.as_slice()]);
        constant_time_eq(&raw[8..], &mac.as_bytes()[..NONCE_MAC_BYTES])
    }
}

/// Verifies DPoP proofs for the configured regional site.
#[derive(Clone)]
pub struct ProofVerifier {
    site: RegionalSite,
    nonces: DpopNonces,
    replay: Arc<dyn ReplayStore>,
}

impl ProofVerifier {
    pub fn new(
        site: RegionalSite,
        keys: Arc<RegionalKeyring>,
        replay: Arc<dyn ReplayStore>,
    ) -> Self {
        Self {
            site,
            nonces: DpopNonces::new(keys),
            replay,
        }
    }

    pub fn nonces(&self) -> &DpopNonces {
        &self.nonces
    }

    /// Trusted external URI: configured regional origin plus the request path. Forwarded
    /// headers and the query string are never used.
    pub fn htu(&self, head: &RequestHead) -> String {
        format!("{}{}", self.site.origin(), head.path())
    }

    /// Signature and claims, then the server nonce, then the atomic replay reservation.
    pub fn check(
        &self,
        head: &RequestHead,
        access_token: Option<&str>,
        now: UnixTime,
    ) -> Result<VerifiedProof, NativeError> {
        let proof = head
            .single_header(DPOP_HEADER)
            .map_err(|_| NativeError::InvalidDpopProof)?
            .ok_or(NativeError::InvalidDpopProof)?;
        let htu = self.htu(head);
        let verified = verify_proof(
            proof,
            &ProofCheck {
                method: head.method.as_str(),
                uri: &htu,
                now: now.secs(),
                access_token,
            },
        )
        .map_err(|_| NativeError::InvalidDpopProof)?;
        let nonce_ok = verified
            .nonce
            .as_deref()
            .is_some_and(|nonce| self.nonces.verify(nonce, now));
        if !nonce_ok {
            return Err(NativeError::UseDpopNonce);
        }
        let jti_digest = Mac32::digest(verified.jti.as_bytes());
        let fresh = self
            .replay
            .reserve_jti(
                &verified.jkt,
                &jti_digest,
                now.plus(DPOP_REPLAY_TTL_SECS),
                now,
            )
            .map_err(|_| NativeError::Unavailable)?;
        if !fresh {
            return Err(NativeError::InvalidDpopProof);
        }
        Ok(verified)
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use maktab_crypto::{OsRandom, SecretBytes, SecureRandom};
    use maktab_protocol::HomeRegion;

    #[test]
    fn nonces_are_regional_and_rotate() {
        let root = SecretBytes::random(&OsRandom, 32).unwrap();
        let eu = DpopNonces::new(Arc::new(
            RegionalKeyring::from_root(HomeRegion::Eu, &root).unwrap(),
        ));
        let us = DpopNonces::new(Arc::new(
            RegionalKeyring::from_root(HomeRegion::Us, &root).unwrap(),
        ));
        let now = UnixTime(1_900_000_020);
        let nonce = eu.issue(now);
        assert!(eu.verify(&nonce, now));
        assert!(eu.verify(&nonce, now.plus(DPOP_NONCE_WINDOW_SECS)));
        assert!(!eu.verify(&nonce, now.plus(2 * DPOP_NONCE_WINDOW_SECS)));
        assert!(!eu.verify(&nonce, now.minus(DPOP_NONCE_WINDOW_SECS)));
        assert!(!us.verify(&nonce, now));
        let mut forged = base64url_decode(&nonce).unwrap();
        forged[10] ^= 1;
        assert!(!eu.verify(&base64url_encode(&forged), now));
        // Wrong length and not base64url.
        let short = base64url_encode(&OsRandom.generate(5).unwrap());
        assert!(!eu.verify(&short, now));
        assert!(!eu.verify(&format!("{nonce}*"), now));
    }
}
