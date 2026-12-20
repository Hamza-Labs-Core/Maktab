//! One RFC 8252 sign-in attempt: independent 32-byte PKCE verifier, state and nonce, and
//! strict validation of the redirect the system browser delivers.
//!
//! The verifier never leaves the installation until the exchange request; the state and
//! nonce are sent once in `/auth/native/start`, whose response is recorded with
//! [`NativeAttempt::set_start`]. A callback is accepted only after that, with exactly one
//! `code`, the exact `state` (compared in constant time) and the exact pinned `iss`
//! (RFC 9207, required whenever the start response says so). Error text from the browser
//! is never surfaced.

use core::fmt;
use maktab_crypto::{
    base64url_encode, constant_time_eq, pkce_s256_challenge, random_array, CryptoError,
    SecretString, SecureRandom,
};
use maktab_protocol::native::NativeStartResponse;

/// Bytes of entropy in each per-attempt value.
pub const ATTEMPT_VALUE_BYTES: usize = 32;
/// Upper bound on an authorization code accepted from a callback.
pub const MAX_CODE_BYTES: usize = 512;
const MAX_QUERY_BYTES: usize = 4096;

/// Why a callback was refused. Carries no attacker-controlled text.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CallbackError {
    /// Malformed, duplicated or unexpected parameters, wrong state or wrong issuer.
    Invalid,
    /// The issuer reported an error (for example the user declined).
    Denied,
}

impl fmt::Display for CallbackError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Invalid => "invalid_callback",
            Self::Denied => "access_denied",
        })
    }
}

impl std::error::Error for CallbackError {}

/// Per-attempt secrets. Dropped (and never persisted) once the exchange completes.
pub struct NativeAttempt {
    verifier: SecretString,
    state: SecretString,
    nonce: SecretString,
    challenge: String,
    /// From the start response: whether the callback must carry `iss`. `None` until
    /// [`NativeAttempt::set_start`]; no callback is accepted before then.
    iss_required: Option<bool>,
}

impl fmt::Debug for NativeAttempt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("NativeAttempt(..)")
    }
}

fn random_value(rng: &dyn SecureRandom) -> Result<SecretString, CryptoError> {
    let bytes: [u8; ATTEMPT_VALUE_BYTES] = random_array(rng)?;
    Ok(SecretString::new(base64url_encode(&bytes)))
}

impl NativeAttempt {
    pub fn new(rng: &dyn SecureRandom) -> Result<Self, CryptoError> {
        let verifier = random_value(rng)?;
        let challenge = pkce_s256_challenge(verifier.expose());
        Ok(Self {
            verifier,
            state: random_value(rng)?,
            nonce: random_value(rng)?,
            challenge,
            iss_required: None,
        })
    }

    /// Record the `/auth/native/start` response for this attempt. The issuer's RFC 9207
    /// requirement is taken from here, once, rather than from each callback call.
    pub fn set_start(&mut self, response: &NativeStartResponse) {
        self.iss_required = Some(response.iss_required);
    }

    /// S256 challenge sent to `/auth/native/start`.
    pub fn challenge(&self) -> &str {
        &self.challenge
    }

    pub fn state(&self) -> &SecretString {
        &self.state
    }

    pub fn nonce(&self) -> &SecretString {
        &self.nonce
    }

    /// Sent only in the exchange request, over TLS, with a DPoP proof.
    pub fn verifier(&self) -> &SecretString {
        &self.verifier
    }

    /// Validate a callback query string and return the authorization code. A present
    /// `iss` must equal the pinned issuer; it is required when the issuer advertises
    /// RFC 9207 (`iss_required` in the start response), as for the web client. Before
    /// [`NativeAttempt::set_start`] every callback is refused.
    pub fn accept_callback(
        &self,
        query: &str,
        expected_issuer: &str,
    ) -> Result<SecretString, CallbackError> {
        let result = match self.iss_required {
            Some(iss_required) => self.check_callback(query, expected_issuer, iss_required),
            None => Err(CallbackError::Invalid),
        };
        let (outcome, reason) = match &result {
            Ok(_) => ("accepted", "none"),
            Err(CallbackError::Denied) => ("rejected", "access_denied"),
            Err(CallbackError::Invalid) => ("rejected", "invalid_request"),
        };
        tracing::info!(name: "native.callback", outcome, reason);
        result
    }

    fn check_callback(
        &self,
        query: &str,
        expected_issuer: &str,
        iss_required: bool,
    ) -> Result<SecretString, CallbackError> {
        if query.len() > MAX_QUERY_BYTES {
            return Err(CallbackError::Invalid);
        }
        let mut code = None;
        let mut state = None;
        let mut issuer = None;
        let mut error = false;
        for pair in query.split('&').filter(|pair| !pair.is_empty()) {
            let (name, value) = pair.split_once('=').ok_or(CallbackError::Invalid)?;
            let value = percent_decode(value).ok_or(CallbackError::Invalid)?;
            let slot = match name {
                "code" => &mut code,
                "state" => &mut state,
                "iss" => &mut issuer,
                "error" => {
                    error = true;
                    continue;
                }
                // Allowlisted extras the issuer may add; their text is ignored.
                "error_description" | "error_uri" | "session_state" => continue,
                _ => return Err(CallbackError::Invalid),
            };
            if slot.replace(value).is_some() {
                return Err(CallbackError::Invalid);
            }
        }
        let state_ok = state.as_deref().is_some_and(|state| {
            constant_time_eq(state.as_bytes(), self.state.expose().as_bytes())
        });
        let issuer_ok = match issuer.as_deref() {
            Some(issuer) => issuer == expected_issuer,
            None => !iss_required,
        };
        if !state_ok || !issuer_ok {
            return Err(CallbackError::Invalid);
        }
        if error {
            return Err(CallbackError::Denied);
        }
        code.filter(|code| {
            !code.is_empty()
                && code.len() <= MAX_CODE_BYTES
                && code.bytes().all(|byte| byte.is_ascii_graphic())
        })
        .map(SecretString::new)
        .ok_or(CallbackError::Invalid)
    }
}

/// `application/x-www-form-urlencoded` value decoding. Rejects malformed escapes and
/// non-UTF-8 results.
pub fn percent_decode(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => out.push(b' '),
            b'%' => {
                let high = (*bytes.get(index + 1)? as char).to_digit(16)?;
                let low = (*bytes.get(index + 2)? as char).to_digit(16)?;
                out.push(u8::try_from(high * 16 + low).ok()?);
                index += 2;
            }
            byte => out.push(byte),
        }
        index += 1;
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use maktab_crypto::secret::is_valid_pkce_verifier;
    use maktab_crypto::OsRandom;

    const ISSUER: &str = "https://auth.qa.hamzalabs.dev";

    fn started(iss_required: bool) -> NativeAttempt {
        let mut attempt = NativeAttempt::new(&OsRandom).unwrap();
        attempt.set_start(&NativeStartResponse {
            tx: uuid::Uuid::from_u128(1),
            authorization_url: String::from("https://auth.qa.hamzalabs.dev/authorize"),
            expires_at: maktab_protocol::auth::UnixTime(1_900_000_000),
            iss_required,
        });
        attempt
    }

    fn query(attempt: &NativeAttempt, extra: &str) -> String {
        format!(
            "code=abc-123&state={}&iss={}{extra}",
            attempt.state().expose(),
            ISSUER.replace(':', "%3A").replace('/', "%2F")
        )
    }

    #[test]
    fn attempts_are_independent_and_pkce_shaped() {
        let first = NativeAttempt::new(&OsRandom).unwrap();
        let second = NativeAttempt::new(&OsRandom).unwrap();
        assert!(is_valid_pkce_verifier(first.verifier().expose()));
        assert_eq!(first.verifier().len(), 43);
        assert_eq!(
            first.challenge(),
            pkce_s256_challenge(first.verifier().expose())
        );
        let values = [
            first.verifier().expose(),
            first.state().expose(),
            first.nonce().expose(),
            second.verifier().expose(),
            second.state().expose(),
            second.nonce().expose(),
        ];
        for (index, value) in values.iter().enumerate() {
            assert!(values[index + 1..].iter().all(|other| other != value));
        }
        assert_eq!(format!("{first:?}"), "NativeAttempt(..)");
    }

    #[test]
    fn callback_requires_exact_state_and_issuer() {
        let attempt = started(true);
        let code = attempt
            .accept_callback(&query(&attempt, ""), ISSUER)
            .unwrap();
        assert_eq!(code.expose(), "abc-123");

        let other = started(true);
        assert_eq!(
            other
                .accept_callback(&query(&attempt, ""), ISSUER)
                .unwrap_err(),
            CallbackError::Invalid
        );
        let lenient = started(false);
        assert_eq!(
            lenient
                .accept_callback(&query(&lenient, ""), "https://evil.example")
                .unwrap_err(),
            CallbackError::Invalid
        );
        // No issuer at all: refused only when the start response says RFC 9207 applies.
        let no_iss = format!("code=abc&state={}", attempt.state().expose());
        assert_eq!(
            attempt.accept_callback(&no_iss, ISSUER).unwrap_err(),
            CallbackError::Invalid
        );
        let no_iss = format!("code=abc&state={}", lenient.state().expose());
        assert_eq!(
            lenient.accept_callback(&no_iss, ISSUER).unwrap().expose(),
            "abc"
        );
        for extra in ["&code=again", "&state=x", "&unexpected=1", "&iss=x", "&bad"] {
            assert_eq!(
                attempt
                    .accept_callback(&query(&attempt, extra), ISSUER)
                    .unwrap_err(),
                CallbackError::Invalid,
                "{extra}"
            );
        }
        assert_eq!(
            attempt
                .accept_callback(&query(&attempt, "&error=access_denied"), ISSUER)
                .unwrap_err(),
            CallbackError::Denied
        );
    }

    #[test]
    fn no_callback_is_accepted_before_the_start_response() {
        let attempt = NativeAttempt::new(&OsRandom).unwrap();
        assert_eq!(
            attempt
                .accept_callback(&query(&attempt, ""), ISSUER)
                .unwrap_err(),
            CallbackError::Invalid
        );
    }

    #[test]
    fn percent_decoding_is_strict() {
        assert_eq!(percent_decode("a%2Fb+c").as_deref(), Some("a/b c"));
        assert_eq!(percent_decode("%zz"), None);
        assert_eq!(percent_decode("%4"), None);
        assert_eq!(percent_decode("%ff"), None);
    }
}
