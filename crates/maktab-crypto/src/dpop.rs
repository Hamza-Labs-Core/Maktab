//! RFC 9449 DPoP proofs over ES256 and RFC 7638 P-256 JWK thumbprints.
//!
//! Verification order: size and charset, strict header (`typ=dpop+jwt`, `alg=ES256`, a
//! public P-256 `jwk` and nothing else), signature over the signing input, then claims
//! (`jti`, `htm`, `htu` without query or fragment, `iat` window, `ath`). Replay
//! reservation and the server nonce are the caller's job, because both need shared
//! regional state.
//!
//! Proof keys are abstracted by [`ProofKey`] so OS-protected keys (Secure Enclave,
//! Android Keystore, desktop keystores) can sign without exporting private material.

use crate::secret::{base64url_decode, base64url_encode, constant_time_eq, sha256};
use crate::{CryptoError, SecureRandom};
use core::fmt;
use core::hash::{Hash, Hasher};
use p256::ecdsa::signature::{Signer, Verifier};
use p256::ecdsa::{Signature, SigningKey, VerifyingKey};
use serde::Deserialize;
use serde_json::{json, Map, Value};

/// Required JOSE `typ` for DPoP proofs.
pub const DPOP_TYP: &str = "dpop+jwt";
/// Upper bound for a compact DPoP proof.
pub const MAX_DPOP_PROOF_BYTES: usize = 4096;
/// Accepted distance between proof `iat` and the server clock.
pub const DPOP_IAT_WINDOW_SECS: u64 = 60;
/// `jti` must carry at least 128 bits (22 base64url characters).
pub const MIN_JTI_CHARS: usize = 22;
pub const MAX_JTI_CHARS: usize = 64;
pub const MAX_NONCE_CHARS: usize = 128;
const COORDINATE_BYTES: usize = 32;
const SIGNATURE_BYTES: usize = 64;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DpopError {
    TooLarge,
    Malformed,
    UnsupportedType,
    UnsupportedAlgorithm,
    InvalidKey,
    BadSignature,
    InvalidJti,
    MethodMismatch,
    UriMismatch,
    Stale,
    AthMismatch,
    UnexpectedAth,
    InvalidNonce,
}

impl DpopError {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TooLarge => "too_large",
            Self::Malformed => "malformed",
            Self::UnsupportedType => "unsupported_type",
            Self::UnsupportedAlgorithm => "unsupported_algorithm",
            Self::InvalidKey => "invalid_key",
            Self::BadSignature => "bad_signature",
            Self::InvalidJti => "invalid_jti",
            Self::MethodMismatch => "method_mismatch",
            Self::UriMismatch => "uri_mismatch",
            Self::Stale => "stale",
            Self::AthMismatch => "ath_mismatch",
            Self::UnexpectedAth => "unexpected_ath",
            Self::InvalidNonce => "invalid_nonce",
        }
    }
}

impl fmt::Display for DpopError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::error::Error for DpopError {}

/// RFC 7638 SHA-256 JWK thumbprint (`jkt`). Equality is constant time.
#[derive(Clone, Copy)]
pub struct Thumbprint([u8; 32]);

impl Thumbprint {
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// The `cnf.jkt` form: unpadded base64url, 43 characters.
    pub fn to_base64url(&self) -> String {
        base64url_encode(&self.0)
    }

    pub fn parse(value: &str) -> Option<Self> {
        let bytes = base64url_decode(value).ok()?;
        <[u8; 32]>::try_from(bytes.as_slice()).ok().map(Self)
    }
}

impl PartialEq for Thumbprint {
    fn eq(&self, other: &Self) -> bool {
        constant_time_eq(&self.0, &other.0)
    }
}

impl Eq for Thumbprint {}

impl Hash for Thumbprint {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.hash(state);
    }
}

impl fmt::Debug for Thumbprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Thumbprint(..)")
    }
}

/// `base64url(SHA-256(ASCII(access_token)))` for the DPoP `ath` claim.
pub fn access_token_hash(access_token: &str) -> String {
    base64url_encode(&sha256(access_token.as_bytes()))
}

/// Public P-256 key in JWK form. Only `kty`, `crv`, `x` and `y` are ever accepted.
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct PublicJwk {
    x: [u8; COORDINATE_BYTES],
    y: [u8; COORDINATE_BYTES],
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawJwk {
    kty: String,
    crv: String,
    x: String,
    y: String,
}

fn coordinate(value: &str) -> Result<[u8; COORDINATE_BYTES], DpopError> {
    let bytes = base64url_decode(value).map_err(|_| DpopError::InvalidKey)?;
    <[u8; COORDINATE_BYTES]>::try_from(bytes.as_slice()).map_err(|_| DpopError::InvalidKey)
}

impl PublicJwk {
    /// From an uncompressed SEC1 point (`0x04 || X || Y`) that lies on P-256.
    pub fn from_sec1(bytes: &[u8]) -> Result<Self, DpopError> {
        if bytes.len() != 1 + 2 * COORDINATE_BYTES || bytes[0] != 0x04 {
            return Err(DpopError::InvalidKey);
        }
        VerifyingKey::from_sec1_bytes(bytes).map_err(|_| DpopError::InvalidKey)?;
        let mut x = [0u8; COORDINATE_BYTES];
        let mut y = [0u8; COORDINATE_BYTES];
        x.copy_from_slice(&bytes[1..=COORDINATE_BYTES]);
        y.copy_from_slice(&bytes[1 + COORDINATE_BYTES..]);
        Ok(Self { x, y })
    }

    /// Strict JWK: exactly `kty=EC`, `crv=P-256`, `x`, `y`; no private or extra members.
    pub fn from_value(value: &Value) -> Result<Self, DpopError> {
        if !value.is_object() {
            return Err(DpopError::InvalidKey);
        }
        let raw = RawJwk::deserialize(value).map_err(|_| DpopError::InvalidKey)?;
        if raw.kty != "EC" || raw.crv != "P-256" {
            return Err(DpopError::InvalidKey);
        }
        let jwk = Self {
            x: coordinate(&raw.x)?,
            y: coordinate(&raw.y)?,
        };
        jwk.verifying_key()?;
        Ok(jwk)
    }

    pub fn to_value(&self) -> Value {
        json!({
            "kty": "EC",
            "crv": "P-256",
            "x": base64url_encode(&self.x),
            "y": base64url_encode(&self.y),
        })
    }

    /// RFC 7638: SHA-256 over `{"crv":..,"kty":..,"x":..,"y":..}` with sorted members
    /// and no whitespace.
    pub fn thumbprint(&self) -> Thumbprint {
        let canonical = format!(
            r#"{{"crv":"P-256","kty":"EC","x":"{}","y":"{}"}}"#,
            base64url_encode(&self.x),
            base64url_encode(&self.y)
        );
        Thumbprint(sha256(canonical.as_bytes()))
    }

    fn verifying_key(&self) -> Result<VerifyingKey, DpopError> {
        let mut sec1 = [0u8; 1 + 2 * COORDINATE_BYTES];
        sec1[0] = 0x04;
        sec1[1..=COORDINATE_BYTES].copy_from_slice(&self.x);
        sec1[1 + COORDINATE_BYTES..].copy_from_slice(&self.y);
        VerifyingKey::from_sec1_bytes(&sec1).map_err(|_| DpopError::InvalidKey)
    }
}

impl fmt::Debug for PublicJwk {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PublicJwk(P-256)")
    }
}

/// Proof key failures. Platform error text never crosses this type.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum KeyError {
    /// No protected key store (or the key is gone): re-enrollment required.
    Unavailable,
    /// The OS refused (locked device, user presence denied).
    Locked,
    /// Only software storage is available; protected storage is mandatory.
    Unprotected,
    Signing,
}

impl KeyError {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unavailable => "unavailable",
            Self::Locked => "locked",
            Self::Unprotected => "unprotected",
            Self::Signing => "signing",
        }
    }
}

impl fmt::Display for KeyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::error::Error for KeyError {}

/// Installation proof key. Implementations keep the private key in a nonexportable OS
/// handle where available and return raw `R || S` ES256 signatures.
pub trait ProofKey: Send + Sync {
    fn public_jwk(&self) -> PublicJwk;
    fn sign_es256(&self, input: &[u8]) -> Result<[u8; SIGNATURE_BYTES], KeyError>;
}

/// In-memory P-256 key. Used for tests and as the signing core behind platform bridges;
/// persisting it in unprotected storage is refused by the SDK.
pub struct EphemeralProofKey {
    key: SigningKey,
}

impl EphemeralProofKey {
    pub fn generate(rng: &dyn SecureRandom) -> Result<Self, CryptoError> {
        for _ in 0..16 {
            let candidate = rng.generate(COORDINATE_BYTES)?;
            if let Ok(key) = SigningKey::from_slice(&candidate) {
                return Ok(Self { key });
            }
        }
        Err(CryptoError::Random)
    }
}

impl ProofKey for EphemeralProofKey {
    fn public_jwk(&self) -> PublicJwk {
        let point = self.key.verifying_key().to_sec1_point(false);
        PublicJwk::from_sec1(point.as_bytes()).expect("a P-256 verifying key is on the curve")
    }

    fn sign_es256(&self, input: &[u8]) -> Result<[u8; SIGNATURE_BYTES], KeyError> {
        let signature: Signature = self.key.try_sign(input).map_err(|_| KeyError::Signing)?;
        let bytes = signature.to_bytes();
        let mut out = [0u8; SIGNATURE_BYTES];
        if bytes.len() != SIGNATURE_BYTES {
            return Err(KeyError::Signing);
        }
        out.copy_from_slice(&bytes);
        Ok(out)
    }
}

impl fmt::Debug for EphemeralProofKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("EphemeralProofKey(..)")
    }
}

/// Strip any query or fragment from a request URI (RFC 9449 section 4.3, point 9).
pub fn htu_of(uri: &str) -> &str {
    let end = uri.find(['?', '#']).unwrap_or(uri.len());
    &uri[..end]
}

/// What a client proves for one request.
#[derive(Clone, Copy)]
pub struct ProofRequest<'a> {
    pub method: &'a str,
    pub uri: &'a str,
    pub iat: u64,
    pub jti: &'a str,
    pub nonce: Option<&'a str>,
    pub access_token: Option<&'a str>,
}

/// Build a compact `dpop+jwt` proof signed by `key`.
pub fn build_proof(key: &dyn ProofKey, request: &ProofRequest<'_>) -> Result<String, KeyError> {
    let header = json!({
        "typ": DPOP_TYP,
        "alg": "ES256",
        "jwk": key.public_jwk().to_value(),
    });
    let mut claims = Map::new();
    claims.insert(String::from("jti"), Value::from(request.jti));
    claims.insert(String::from("htm"), Value::from(request.method));
    claims.insert(String::from("htu"), Value::from(htu_of(request.uri)));
    claims.insert(String::from("iat"), Value::from(request.iat));
    if let Some(nonce) = request.nonce {
        claims.insert(String::from("nonce"), Value::from(nonce));
    }
    if let Some(access_token) = request.access_token {
        claims.insert(
            String::from("ath"),
            Value::from(access_token_hash(access_token)),
        );
    }
    let input = format!(
        "{}.{}",
        base64url_encode(header.to_string().as_bytes()),
        base64url_encode(Value::Object(claims).to_string().as_bytes())
    );
    let signature = key.sign_es256(input.as_bytes())?;
    Ok(format!("{input}.{}", base64url_encode(&signature)))
}

/// Fresh random `jti` (32 bytes, base64url).
pub fn random_jti(rng: &dyn SecureRandom) -> Result<String, CryptoError> {
    Ok(base64url_encode(&rng.generate(32)?))
}

/// Server-side expectations for one request.
#[derive(Clone, Copy)]
pub struct ProofCheck<'a> {
    /// Upper-case HTTP method.
    pub method: &'a str,
    /// Trusted external origin and path, without query or fragment.
    pub uri: &'a str,
    pub now: u64,
    /// `Some` on resource requests: `ath` is mandatory and must match.
    /// `None` on token requests: `ath` must be absent.
    pub access_token: Option<&'a str>,
}

/// A proof whose signature and claims checked out.
#[derive(Clone)]
pub struct VerifiedProof {
    pub jkt: Thumbprint,
    pub jti: String,
    pub iat: u64,
    pub nonce: Option<String>,
}

impl fmt::Debug for VerifiedProof {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VerifiedProof")
            .field("iat", &self.iat)
            .finish_non_exhaustive()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawHeader {
    typ: Option<String>,
    alg: Option<String>,
    jwk: Option<Value>,
}

#[derive(Deserialize)]
struct RawClaims {
    jti: Option<String>,
    htm: Option<String>,
    htu: Option<String>,
    iat: Option<u64>,
    ath: Option<String>,
    nonce: Option<String>,
}

fn is_compact_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.')
}

fn is_base64url_text(value: &str) -> bool {
    value
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

/// Verify a compact proof against `check`.
pub fn verify_proof(proof: &str, check: &ProofCheck<'_>) -> Result<VerifiedProof, DpopError> {
    if proof.len() > MAX_DPOP_PROOF_BYTES {
        return Err(DpopError::TooLarge);
    }
    if proof.is_empty() || !proof.bytes().all(is_compact_byte) {
        return Err(DpopError::Malformed);
    }
    let mut parts = proof.split('.');
    let (Some(header), Some(payload), Some(signature), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(DpopError::Malformed);
    };
    if header.is_empty() || payload.is_empty() || signature.is_empty() {
        return Err(DpopError::Malformed);
    }
    let header_bytes = base64url_decode(header).map_err(|_| DpopError::Malformed)?;
    if header_bytes.first() != Some(&b'{') {
        return Err(DpopError::Malformed);
    }
    let raw: RawHeader = serde_json::from_slice(&header_bytes).map_err(|_| DpopError::Malformed)?;
    if raw.typ.as_deref() != Some(DPOP_TYP) {
        return Err(DpopError::UnsupportedType);
    }
    if raw.alg.as_deref() != Some("ES256") {
        return Err(DpopError::UnsupportedAlgorithm);
    }
    let jwk = PublicJwk::from_value(raw.jwk.as_ref().ok_or(DpopError::InvalidKey)?)?;
    let signature_bytes = base64url_decode(signature).map_err(|_| DpopError::Malformed)?;
    if signature_bytes.len() != SIGNATURE_BYTES {
        return Err(DpopError::BadSignature);
    }
    let signature = Signature::from_slice(&signature_bytes).map_err(|_| DpopError::BadSignature)?;
    jwk.verifying_key()?
        .verify(
            &proof.as_bytes()[..header.len() + 1 + payload.len()],
            &signature,
        )
        .map_err(|_| DpopError::BadSignature)?;

    let payload_bytes = base64url_decode(payload).map_err(|_| DpopError::Malformed)?;
    if payload_bytes.first() != Some(&b'{') {
        return Err(DpopError::Malformed);
    }
    let claims: RawClaims =
        serde_json::from_slice(&payload_bytes).map_err(|_| DpopError::Malformed)?;
    let jti = claims.jti.ok_or(DpopError::InvalidJti)?;
    if !(MIN_JTI_CHARS..=MAX_JTI_CHARS).contains(&jti.len()) || !is_base64url_text(&jti) {
        return Err(DpopError::InvalidJti);
    }
    if claims.htm.as_deref() != Some(check.method) {
        return Err(DpopError::MethodMismatch);
    }
    let htu = claims.htu.ok_or(DpopError::UriMismatch)?;
    if htu_of(&htu) != check.uri || check.uri.contains(['?', '#']) {
        return Err(DpopError::UriMismatch);
    }
    let iat = claims.iat.ok_or(DpopError::Stale)?;
    if iat > check.now.saturating_add(DPOP_IAT_WINDOW_SECS)
        || check.now.saturating_sub(iat) > DPOP_IAT_WINDOW_SECS
    {
        return Err(DpopError::Stale);
    }
    match (check.access_token, claims.ath.as_deref()) {
        (Some(access_token), Some(ath)) => {
            if !constant_time_eq(ath.as_bytes(), access_token_hash(access_token).as_bytes()) {
                return Err(DpopError::AthMismatch);
            }
        }
        (Some(_), None) => return Err(DpopError::AthMismatch),
        (None, Some(_)) => return Err(DpopError::UnexpectedAth),
        (None, None) => {}
    }
    if let Some(nonce) = claims.nonce.as_deref() {
        if nonce.is_empty() || nonce.len() > MAX_NONCE_CHARS || !is_base64url_text(nonce) {
            return Err(DpopError::InvalidNonce);
        }
    }
    Ok(VerifiedProof {
        jkt: jwk.thumbprint(),
        jti,
        iat,
        nonce: claims.nonce,
    })
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use crate::OsRandom;

    const URI: &str = "https://eu.maktab.qa.hamzalabs.dev/api/files";
    const NOW: u64 = 1_900_000_000;

    fn new_key() -> EphemeralProofKey {
        EphemeralProofKey::generate(&OsRandom).unwrap()
    }

    fn request<'a>(jti: &'a str, access: Option<&'a str>) -> ProofRequest<'a> {
        ProofRequest {
            method: "GET",
            uri: URI,
            iat: NOW,
            jti,
            nonce: Some("server-nonce_1"),
            access_token: access,
        }
    }

    fn check(access: Option<&str>) -> ProofCheck<'_> {
        ProofCheck {
            method: "GET",
            uri: URI,
            now: NOW,
            access_token: access,
        }
    }

    fn sign_raw(key: &EphemeralProofKey, header: &Value, claims: &Value) -> String {
        let input = format!(
            "{}.{}",
            base64url_encode(header.to_string().as_bytes()),
            base64url_encode(claims.to_string().as_bytes())
        );
        let signature = key.sign_es256(input.as_bytes()).unwrap();
        format!("{input}.{}", base64url_encode(&signature))
    }

    #[test]
    fn rfc9449_thumbprint_and_ath_golden_vectors() {
        // RFC 9449 section 4.1 proof key and its section 6.1 `cnf.jkt`.
        let jwk = PublicJwk::from_value(&json!({
            "kty": "EC",
            "x": "l8tFrhx-34tV3hRICRDY9zCkDlpBhF42UQUfWVAWBFs",
            "y": "9VE4jf_Ok_o64zbTTlcuNJajHmt6v9TDVrU0CdvGRDA",
            "crv": "P-256",
        }))
        .unwrap();
        assert_eq!(
            jwk.thumbprint().to_base64url(),
            "0ZcOCORZNYy-DWpqq30jZyJGHTN0d2HglBV3uiguA4I"
        );
        // RFC 9449 section 7.1 access token hash.
        assert_eq!(
            access_token_hash("Kz~8mXK1EalYznwH-LC-1fBAo.4Ljp~zsPE_NeO.gxU"),
            "fUHyO2r2Z3DZ53EsNrWBb0xWXoaNy59IiKCAqksmQEo"
        );
        let parsed = Thumbprint::parse("0ZcOCORZNYy-DWpqq30jZyJGHTN0d2HglBV3uiguA4I").unwrap();
        assert_eq!(parsed, jwk.thumbprint());
        assert!(Thumbprint::parse("short").is_none());
        assert_eq!(format!("{parsed:?}"), "Thumbprint(..)");
    }

    #[test]
    fn built_proofs_verify_and_bind_the_key() {
        let key = new_key();
        let jti = random_jti(&OsRandom).unwrap();
        let access = "regional-access-token";
        let proof = build_proof(&key, &request(&jti, Some(access))).unwrap();
        let verified = verify_proof(&proof, &check(Some(access))).unwrap();
        assert_eq!(verified.jkt, key.public_jwk().thumbprint());
        assert_eq!(verified.jti, jti);
        assert_eq!(verified.nonce.as_deref(), Some("server-nonce_1"));
        assert!(!format!("{verified:?}").contains(&jti));

        // Token requests: no `ath` allowed; resource requests: `ath` mandatory.
        let token_proof = build_proof(&key, &request(&jti, None)).unwrap();
        assert!(verify_proof(&token_proof, &check(None)).is_ok());
        assert_eq!(
            verify_proof(&token_proof, &check(Some(access))).unwrap_err(),
            DpopError::AthMismatch
        );
        assert_eq!(
            verify_proof(&proof, &check(None)).unwrap_err(),
            DpopError::UnexpectedAth
        );
        assert_eq!(
            verify_proof(&proof, &check(Some("other-token"))).unwrap_err(),
            DpopError::AthMismatch
        );
    }

    #[test]
    fn each_claim_is_checked_independently() {
        let key = new_key();
        let jti = random_jti(&OsRandom).unwrap();
        let proof = build_proof(&key, &request(&jti, None)).unwrap();
        let mut wrong_method = check(None);
        wrong_method.method = "POST";
        assert_eq!(
            verify_proof(&proof, &wrong_method).unwrap_err(),
            DpopError::MethodMismatch
        );
        let mut lower = check(None);
        lower.method = "get";
        assert_eq!(
            verify_proof(&proof, &lower).unwrap_err(),
            DpopError::MethodMismatch
        );
        for uri in [
            "https://eu.maktab.qa.hamzalabs.dev/api/files/",
            "https://us.maktab.qa.hamzalabs.dev/api/files",
            "http://eu.maktab.qa.hamzalabs.dev/api/files",
            "https://eu.maktab.qa.hamzalabs.dev/api/files?x=1",
        ] {
            let mut other = check(None);
            other.uri = uri;
            assert_eq!(
                verify_proof(&proof, &other).unwrap_err(),
                DpopError::UriMismatch,
                "{uri}"
            );
        }
        // Query and fragment in the proof's htu are ignored.
        let mut with_query = request(&jti, None);
        with_query.uri = "https://eu.maktab.qa.hamzalabs.dev/api/files?page=2#top";
        let proof = build_proof(&key, &with_query).unwrap();
        assert!(verify_proof(&proof, &check(None)).is_ok());

        // Clock boundaries: exactly 60 s either way passes, 61 s fails.
        for (now, ok) in [
            (NOW + 60, true),
            (NOW - 60, true),
            (NOW + 61, false),
            (NOW - 61, false),
        ] {
            let mut at = check(None);
            at.now = now;
            let result = verify_proof(&proof, &at);
            assert_eq!(result.is_ok(), ok, "{now}");
            if !ok {
                assert_eq!(result.unwrap_err(), DpopError::Stale);
            }
        }
        for bad_jti in [
            "short",
            "has space in it and is long enough",
            "a/b+c=d_______________",
        ] {
            let proof = build_proof(&key, &request(bad_jti, None)).unwrap();
            assert_eq!(
                verify_proof(&proof, &check(None)).unwrap_err(),
                DpopError::InvalidJti
            );
        }
    }

    #[test]
    fn rejects_wrong_headers_keys_and_signatures() {
        let key = new_key();
        let other = new_key();
        let jti = random_jti(&OsRandom).unwrap();
        let claims = json!({"jti": jti, "htm": "GET", "htu": URI, "iat": NOW});
        let jwk = key.public_jwk().to_value();
        let cases = [
            (
                json!({"typ": "JWT", "alg": "ES256", "jwk": jwk}),
                DpopError::UnsupportedType,
            ),
            (
                json!({"alg": "ES256", "jwk": jwk}),
                DpopError::UnsupportedType,
            ),
            (
                json!({"typ": "dpop+jwt", "alg": "none", "jwk": jwk}),
                DpopError::UnsupportedAlgorithm,
            ),
            (
                json!({"typ": "dpop+jwt", "alg": "HS256", "jwk": jwk}),
                DpopError::UnsupportedAlgorithm,
            ),
            (
                json!({"typ": "dpop+jwt", "alg": "ES256"}),
                DpopError::InvalidKey,
            ),
            (
                json!({"typ": "dpop+jwt", "alg": "ES256", "jwk": {"kty": "oct", "k": "AAAA"}}),
                DpopError::InvalidKey,
            ),
            (
                json!({"typ": "dpop+jwt", "alg": "ES256", "jwk": jwk, "kid": "x"}),
                DpopError::Malformed,
            ),
            (
                json!({"typ": "dpop+jwt", "alg": "ES256", "jwk": jwk, "jku": "https://evil.example"}),
                DpopError::Malformed,
            ),
        ];
        for (header, expected) in cases {
            let proof = sign_raw(&key, &header, &claims);
            assert_eq!(
                verify_proof(&proof, &check(None)).unwrap_err(),
                expected,
                "{header}"
            );
        }
        // Private key member in the JWK.
        let mut private = jwk.clone();
        private["d"] = Value::from("cHJpdmF0ZQ");
        let proof = sign_raw(
            &key,
            &json!({"typ": "dpop+jwt", "alg": "ES256", "jwk": private}),
            &claims,
        );
        assert_eq!(
            verify_proof(&proof, &check(None)).unwrap_err(),
            DpopError::InvalidKey
        );
        // Signed by a different key than the embedded JWK.
        let proof = sign_raw(
            &other,
            &json!({"typ": "dpop+jwt", "alg": "ES256", "jwk": jwk}),
            &claims,
        );
        assert_eq!(
            verify_proof(&proof, &check(None)).unwrap_err(),
            DpopError::BadSignature
        );
        let good = build_proof(&key, &request(&jti, None)).unwrap();
        let (input, _) = good.rsplit_once('.').unwrap();
        assert_eq!(
            verify_proof(&format!("{input}.AAAA"), &check(None)).unwrap_err(),
            DpopError::BadSignature
        );
        let oversized = "a".repeat(MAX_DPOP_PROOF_BYTES + 1);
        assert_eq!(
            verify_proof(&oversized, &check(None)).unwrap_err(),
            DpopError::TooLarge
        );
        for bad in ["", "a.b", "a.b.c.d", " a.b.c", "a..c"] {
            assert!(verify_proof(bad, &check(None)).is_err(), "{bad}");
        }
    }

    #[test]
    fn jwk_parser_is_strict() {
        let key = new_key();
        let good = key.public_jwk().to_value();
        assert_eq!(PublicJwk::from_value(&good).unwrap(), key.public_jwk());
        for (member, value) in [
            ("kty", json!("RSA")),
            ("crv", json!("P-384")),
            ("x", json!("AAAA")),
            ("alg", json!("ES256")),
        ] {
            let mut jwk = good.clone();
            jwk[member] = value;
            assert!(PublicJwk::from_value(&jwk).is_err(), "{member}");
        }
        let mut off_curve = good.clone();
        let mut y = base64url_decode(good["y"].as_str().unwrap()).unwrap();
        y[31] ^= 1;
        off_curve["y"] = json!(base64url_encode(&y));
        assert_eq!(
            PublicJwk::from_value(&off_curve).unwrap_err(),
            DpopError::InvalidKey
        );
        assert!(PublicJwk::from_sec1(&[4u8; 65]).is_err());
        assert_eq!(htu_of("https://a.example/p?q#f"), "https://a.example/p");
        assert_eq!(htu_of("https://a.example/p#f?q"), "https://a.example/p");
        assert_eq!(format!("{key:?}"), "EphemeralProofKey(..)");
    }
}
