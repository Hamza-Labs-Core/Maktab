//! Maktab authentication cryptography.
//!
//! - [`blob`]: Drive workspace-scoped HMAC-SHA256 content keys, RFC 5869 HKDF-SHA256,
//!   canonical CBOR and Epic 4 §4A `MKS1` chunked AES-256-GCM envelopes.
//! - [`secret`]: zeroizing secrets, domain-separated regional HMAC-SHA256 handles,
//!   AES-256-GCM sealing with authenticated context, PKCE `S256` and constant-time equality.
//! - [`jose`]: a bounded compact JWS parser that accepts only ES256 over P-256, with
//!   strict header and JWK validation and signature verification before any claim is read.
//! - [`dpop`]: RFC 9449 DPoP proofs (ES256 over P-256), RFC 7638 thumbprints and the
//!   [`dpop::ProofKey`] abstraction for OS-protected installation keys.
//! - [`access_jwt`]: regional Ed25519 `at+jwt` access tokens bound to a proof key.
//! - [`share`]: share-link, invite and gateway-session secrets, their purpose-separated
//!   keyed digests, Argon2id passcodes and one-time codes (S06-02).
//! - [`sign`]: SHA-256 digests and verification-only ECDSA P-256 checks for Maktab Sign.
//!   RSA and unknown algorithms are reported as unsupported, never valid.
//! - [`wire`]: the strict deterministic CBOR subset used for authenticated contexts.
//! - [`kdf`]: HKDF-SHA256 and the separated blob-address key derivation.
//! - [`envelope`]: the Standard `MKS1` envelope (HKDF-SHA256 per-write keys, chunked
//!   AES-256-GCM with scope-bound associated data) and local key wrapping.
//! - [`audit`]: deterministic audit record hashing and Ed25519 checkpoint signatures.
//!
//! Randomness is always injected through [`SecureRandom`]. Native hosts may use
//! [`OsRandom`]; browser builds supply their own source, so wasm32 needs no `getrandom`.

pub mod access_jwt;
pub mod audit;
pub mod blob;
pub mod blob_grant;
pub mod dpop;
pub mod envelope;
pub mod jose;
pub mod kdf;
pub mod secret;
pub mod share;
pub mod sign;
pub mod wire;

pub use p256;
pub use secret::{
    base64url_decode, base64url_encode, constant_time_eq, pkce_s256_challenge, sha256, KeyPurpose,
    Mac32, RegionalKey, RegionalKeyring, SealedBox, SecretBytes, SecretString,
};

use core::fmt;

/// Cryptographic failures. Variants carry no key material or input bytes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CryptoError {
    Random,
    InvalidKey,
    Encoding,
    Seal,
    Open,
}

impl CryptoError {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Random => "random",
            Self::InvalidKey => "invalid_key",
            Self::Encoding => "encoding",
            Self::Seal => "seal",
            Self::Open => "open",
        }
    }
}

impl fmt::Display for CryptoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::error::Error for CryptoError {}

/// Cryptographically secure random source. Implementations must never return
/// predictable or reused output; failures must be reported, never papered over.
pub trait SecureRandom: Send + Sync {
    /// Return exactly `len` fresh random bytes.
    fn generate(&self, len: usize) -> Result<Vec<u8>, CryptoError>;
}

/// Operating-system CSPRNG for native hosts.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Copy, Debug, Default)]
pub struct OsRandom;

#[cfg(not(target_arch = "wasm32"))]
impl SecureRandom for OsRandom {
    fn generate(&self, len: usize) -> Result<Vec<u8>, CryptoError> {
        let mut buffer = vec![0u8; len];
        getrandom::getrandom(&mut buffer).map_err(|_| CryptoError::Random)?;
        Ok(buffer)
    }
}

/// Fixed-size random array taken from an injected source.
pub fn random_array<const N: usize>(rng: &dyn SecureRandom) -> Result<[u8; N], CryptoError> {
    let bytes = rng.generate(N)?;
    <[u8; N]>::try_from(bytes.as_slice()).map_err(|_| CryptoError::Random)
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn os_random_returns_exact_lengths_and_fresh_output() {
        for len in [0, 1, 12, 32, 64] {
            assert_eq!(OsRandom.generate(len).unwrap().len(), len);
        }
        let first: [u8; 32] = random_array(&OsRandom).unwrap();
        let second: [u8; 32] = random_array(&OsRandom).unwrap();
        assert_ne!(first, second);
        assert_eq!(CryptoError::Open.to_string(), "open");
    }
}
