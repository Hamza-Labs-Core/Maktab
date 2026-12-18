//! Synchronizer CSRF tokens.
//!
//! - Pre-login: a random binding in `__Host-maktab_login` and the token
//!   `HMAC-SHA256(prelogin_key, binding)`, required by `POST /auth/start`.
//! - Session: `HMAC-SHA256(csrf_key, handle || session_id)`. Only a keyed comparison digest
//!   is stored, so rotating the session (new handle and id) rotates the token.

use crate::http::origin::{decode_handle, HANDLE_BYTES};
use crate::http::RequestHead;
use maktab_crypto::{
    base64url_encode, constant_time_eq, CryptoError, KeyPurpose, Mac32, RegionalKeyring,
    SecretBytes, SecretString, SecureRandom,
};
use std::sync::Arc;
use uuid::Uuid;

/// Header that carries the synchronizer token on every cookie-authenticated mutation.
pub const CSRF_HEADER: &str = "x-csrf-token";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CsrfError {
    Missing,
    Duplicate,
    Mismatch,
}

/// Pre-login binding (cookie value) and its token (returned in the no-store page).
pub struct PreLoginCsrf {
    pub binding: SecretString,
    pub token: SecretString,
}

#[derive(Clone)]
pub struct CsrfGuard {
    keys: Arc<RegionalKeyring>,
}

impl CsrfGuard {
    pub fn new(keys: Arc<RegionalKeyring>) -> Self {
        Self { keys }
    }

    pub fn issue_prelogin(&self, rng: &dyn SecureRandom) -> Result<PreLoginCsrf, CryptoError> {
        let binding = SecretBytes::random(rng, HANDLE_BYTES)?;
        Ok(PreLoginCsrf {
            token: self.prelogin_token(binding.expose()),
            binding: binding.to_base64url(),
        })
    }

    fn prelogin_token(&self, binding: &[u8]) -> SecretString {
        let mac = self.keys.mac(KeyPurpose::PreLoginCsrf, &[binding]);
        SecretString::new(base64url_encode(mac.as_bytes()))
    }

    /// Constant-time check of the pre-login token against the binding cookie.
    pub fn verify_prelogin(&self, binding_cookie: &str, presented: &str) -> bool {
        let Some(binding) = decode_handle(binding_cookie) else {
            return false;
        };
        let expected = self.prelogin_token(binding.expose());
        constant_time_eq(expected.expose().as_bytes(), presented.as_bytes())
    }

    /// Session synchronizer token bound to the opaque handle and the session id.
    pub fn session_token(&self, handle: &[u8], session_id: Uuid) -> SecretString {
        let mac = self
            .keys
            .mac(KeyPurpose::Csrf, &[b"token", handle, session_id.as_bytes()]);
        SecretString::new(base64url_encode(mac.as_bytes()))
    }

    /// Comparison digest stored in `web_sessions.csrf_mac`.
    pub fn token_digest(&self, token: &str) -> Mac32 {
        self.keys
            .mac(KeyPurpose::Csrf, &[b"digest", token.as_bytes()])
    }

    pub fn verify_session_token(&self, stored: &Mac32, presented: &str) -> bool {
        self.token_digest(presented) == *stored
    }

    /// Require exactly one `X-CSRF-Token` matching the stored digest.
    pub fn verify_request(&self, head: &RequestHead, stored: &Mac32) -> Result<(), CsrfError> {
        let presented = head
            .single_header(CSRF_HEADER)
            .map_err(|_| CsrfError::Duplicate)?
            .ok_or(CsrfError::Missing)?;
        if self.verify_session_token(stored, presented) {
            Ok(())
        } else {
            Err(CsrfError::Mismatch)
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use crate::http::Method;
    use maktab_crypto::OsRandom;
    use maktab_protocol::HomeRegion;

    fn guard() -> CsrfGuard {
        let root = SecretBytes::random(&OsRandom, 32).unwrap();
        CsrfGuard::new(Arc::new(
            RegionalKeyring::from_root(HomeRegion::Eu, &root).unwrap(),
        ))
    }

    #[test]
    fn prelogin_token_is_bound_to_its_cookie() {
        let guard = guard();
        let first = guard.issue_prelogin(&OsRandom).unwrap();
        let second = guard.issue_prelogin(&OsRandom).unwrap();
        assert!(guard.verify_prelogin(first.binding.expose(), first.token.expose()));
        assert!(!guard.verify_prelogin(second.binding.expose(), first.token.expose()));
        assert!(!guard.verify_prelogin("not-a-handle", first.token.expose()));
        assert!(!guard.verify_prelogin(first.binding.expose(), ""));
    }

    #[test]
    fn session_tokens_rotate_with_handle_and_session_id() {
        let guard = guard();
        let handle = SecretBytes::random(&OsRandom, 32).unwrap();
        let other_handle = SecretBytes::random(&OsRandom, 32).unwrap();
        let session = Uuid::from_u128(1);
        let token = guard.session_token(handle.expose(), session);
        let stored = guard.token_digest(token.expose());
        assert!(guard.verify_session_token(&stored, token.expose()));
        let rotated = guard.session_token(other_handle.expose(), session);
        assert!(!guard.verify_session_token(&stored, rotated.expose()));
        let new_id = guard.session_token(handle.expose(), Uuid::from_u128(2));
        assert!(!guard.verify_session_token(&stored, new_id.expose()));

        let head = RequestHead::new(Method::Post, "/x").with_header("X-CSRF-Token", token.expose());
        assert_eq!(guard.verify_request(&head, &stored), Ok(()));
        let missing = RequestHead::new(Method::Post, "/x");
        assert_eq!(
            guard.verify_request(&missing, &stored),
            Err(CsrfError::Missing)
        );
        let doubled = head.clone().with_header("x-csrf-token", token.expose());
        assert_eq!(
            guard.verify_request(&doubled, &stored),
            Err(CsrfError::Duplicate)
        );
        let wrong =
            RequestHead::new(Method::Post, "/x").with_header("x-csrf-token", rotated.expose());
        assert_eq!(
            guard.verify_request(&wrong, &stored),
            Err(CsrfError::Mismatch)
        );
    }
}
