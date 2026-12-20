//! Regional Ed25519 access tokens (`typ=at+jwt`, `alg=EdDSA`) for S04-02.
//!
//! - Signed only with regional Ed25519 keys that are separate from issuer, audit and
//!   Vault keys. The header is exactly `{"alg":"EdDSA","kid":..,"typ":"at+jwt"}`.
//! - Verification pins the algorithm, type, `kid`, issuer and audience, uses strict
//!   Ed25519 verification, and rejects unknown claims. Upstream ID tokens (ES256, no
//!   `cnf`) can never pass.
//! - Retired keys verify until their overlap deadline (token lifetime plus skew).

use crate::secret::{base64url_decode, base64url_encode, SecretBytes, SecretString};
use crate::CryptoError;
use core::fmt;
use ed25519_dalek::{Signature, Signer as _, SigningKey, VerifyingKey};
use maktab_protocol::auth::MAX_CLOCK_SKEW_SECS;
use maktab_protocol::native::ACCESS_TOKEN_TTL_SECS;
use maktab_protocol::{ActorId, DeviceId, HomeRegion, TenantId};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

pub const ACCESS_TOKEN_TYP: &str = "at+jwt";
pub const ACCESS_TOKEN_ALG: &str = "EdDSA";
pub const MAX_ACCESS_TOKEN_BYTES: usize = 4096;
const SEED_BYTES: usize = 32;
const SIGNATURE_BYTES: usize = 64;
const MAX_KID_BYTES: usize = 64;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AccessTokenError {
    TooLarge,
    Malformed,
    UnsupportedAlgorithm,
    UnsupportedType,
    UnknownKey,
    BadSignature,
    InvalidClaims,
    WrongIssuer,
    WrongAudience,
    Expired,
    NotYetValid,
}

impl AccessTokenError {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TooLarge => "too_large",
            Self::Malformed => "malformed",
            Self::UnsupportedAlgorithm => "unsupported_algorithm",
            Self::UnsupportedType => "unsupported_type",
            Self::UnknownKey => "unknown_key",
            Self::BadSignature => "bad_signature",
            Self::InvalidClaims => "invalid_claims",
            Self::WrongIssuer => "wrong_issuer",
            Self::WrongAudience => "wrong_audience",
            Self::Expired => "expired",
            Self::NotYetValid => "not_yet_valid",
        }
    }
}

impl fmt::Display for AccessTokenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::error::Error for AccessTokenError {}

/// `cnf` confirmation: the RFC 7638 thumbprint of the installation proof key.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Confirmation {
    pub jkt: String,
}

/// Regional access-token claims. `sid` is the regional grant family, never the upstream
/// session identifier.
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccessClaims {
    pub iss: String,
    pub aud: String,
    pub sub: ActorId,
    pub tenant_id: TenantId,
    pub region: HomeRegion,
    pub device_id: DeviceId,
    pub sid: Uuid,
    pub policy_ver: u64,
    pub jti: String,
    pub iat: u64,
    pub exp: u64,
    pub cnf: Confirmation,
}

impl fmt::Debug for AccessClaims {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AccessClaims")
            .field("tenant_id", &self.tenant_id)
            .field("region", &self.region)
            .field("device_id", &self.device_id)
            .field("exp", &self.exp)
            .finish_non_exhaustive()
    }
}

#[derive(Serialize)]
struct HeaderOut<'a> {
    alg: &'static str,
    kid: &'a str,
    typ: &'static str,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawHeader {
    alg: String,
    kid: String,
    typ: String,
}

fn valid_kid(kid: &str) -> bool {
    !kid.is_empty()
        && kid.len() <= MAX_KID_BYTES
        && kid
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

/// Regional Ed25519 signing key. The 32-byte seed comes from regional secret storage.
pub struct AccessTokenSigner {
    kid: String,
    key: SigningKey,
}

impl AccessTokenSigner {
    pub fn from_seed(kid: &str, seed: &SecretBytes) -> Result<Self, CryptoError> {
        if !valid_kid(kid) {
            return Err(CryptoError::InvalidKey);
        }
        let bytes =
            <[u8; SEED_BYTES]>::try_from(seed.expose()).map_err(|_| CryptoError::InvalidKey)?;
        Ok(Self {
            kid: kid.to_owned(),
            key: SigningKey::from_bytes(&bytes),
        })
    }

    pub fn kid(&self) -> &str {
        &self.kid
    }

    /// Compact JWS over the exact claims. The returned token is a secret.
    pub fn sign(&self, claims: &AccessClaims) -> Result<SecretString, CryptoError> {
        let header = serde_json::to_vec(&HeaderOut {
            alg: ACCESS_TOKEN_ALG,
            kid: &self.kid,
            typ: ACCESS_TOKEN_TYP,
        })
        .map_err(|_| CryptoError::Encoding)?;
        let payload = serde_json::to_vec(claims).map_err(|_| CryptoError::Encoding)?;
        let input = format!(
            "{}.{}",
            base64url_encode(&header),
            base64url_encode(&payload)
        );
        let signature: Signature = self.key.sign(input.as_bytes());
        Ok(SecretString::new(format!(
            "{input}.{}",
            base64url_encode(&signature.to_bytes())
        )))
    }

    /// Public verification key for regional publication.
    pub fn verification_key(&self) -> AccessVerificationKey {
        AccessVerificationKey {
            kid: self.kid.clone(),
            key: self.key.verifying_key(),
            retire_after: None,
        }
    }
}

impl fmt::Debug for AccessTokenSigner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AccessTokenSigner")
            .field("kid", &self.kid)
            .finish_non_exhaustive()
    }
}

/// Published Ed25519 verification key (`kty=OKP`, `crv=Ed25519`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AccessVerificationKey {
    kid: String,
    key: VerifyingKey,
    retire_after: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawOkp {
    kty: String,
    crv: String,
    x: String,
    kid: String,
    alg: Option<String>,
    #[serde(rename = "use")]
    key_use: Option<String>,
}

impl AccessVerificationKey {
    pub fn kid(&self) -> &str {
        &self.kid
    }

    /// Keep verifying until `retired_at + lifetime + skew`, then stop.
    pub fn retired_at(mut self, retired_at: u64) -> Self {
        self.retire_after =
            Some(retired_at.saturating_add(ACCESS_TOKEN_TTL_SECS + MAX_CLOCK_SKEW_SECS));
        self
    }

    pub fn retire_after(&self) -> Option<u64> {
        self.retire_after
    }

    pub fn to_jwk(&self) -> Value {
        json!({
            "kty": "OKP",
            "crv": "Ed25519",
            "kid": self.kid,
            "alg": ACCESS_TOKEN_ALG,
            "use": "sig",
            "x": base64url_encode(self.key.as_bytes()),
        })
    }

    pub fn from_jwk(value: &Value) -> Result<Self, AccessTokenError> {
        if !value.is_object() {
            return Err(AccessTokenError::UnknownKey);
        }
        let raw = RawOkp::deserialize(value).map_err(|_| AccessTokenError::UnknownKey)?;
        if raw.kty != "OKP"
            || raw.crv != "Ed25519"
            || !valid_kid(&raw.kid)
            || raw
                .alg
                .as_deref()
                .is_some_and(|alg| alg != ACCESS_TOKEN_ALG)
            || raw
                .key_use
                .as_deref()
                .is_some_and(|key_use| key_use != "sig")
        {
            return Err(AccessTokenError::UnknownKey);
        }
        let bytes = base64url_decode(&raw.x).map_err(|_| AccessTokenError::UnknownKey)?;
        let bytes =
            <[u8; 32]>::try_from(bytes.as_slice()).map_err(|_| AccessTokenError::UnknownKey)?;
        let key = VerifyingKey::from_bytes(&bytes).map_err(|_| AccessTokenError::UnknownKey)?;
        Ok(Self {
            kid: raw.kid,
            key,
            retire_after: None,
        })
    }

    fn usable(&self, now: u64) -> bool {
        self.retire_after.is_none_or(|deadline| now <= deadline)
    }
}

/// Verifies regional access tokens for one regional issuer and API audience.
#[derive(Clone, Debug)]
pub struct AccessTokenVerifier {
    issuer: String,
    audience: String,
    keys: Vec<AccessVerificationKey>,
}

fn is_compact_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.')
}

impl AccessTokenVerifier {
    pub fn new(
        issuer: impl Into<String>,
        audience: impl Into<String>,
        keys: Vec<AccessVerificationKey>,
    ) -> Self {
        Self {
            issuer: issuer.into(),
            audience: audience.into(),
            keys,
        }
    }

    pub fn issuer(&self) -> &str {
        &self.issuer
    }

    pub fn audience(&self) -> &str {
        &self.audience
    }

    /// Published key set (`{"keys":[..]}`), including retiring keys still in overlap.
    pub fn jwks(&self, now: u64) -> Value {
        let keys: Vec<Value> = self
            .keys
            .iter()
            .filter(|key| key.usable(now))
            .map(AccessVerificationKey::to_jwk)
            .collect();
        json!({ "keys": keys })
    }

    pub fn verify(&self, token: &str, now: u64) -> Result<AccessClaims, AccessTokenError> {
        if token.len() > MAX_ACCESS_TOKEN_BYTES {
            return Err(AccessTokenError::TooLarge);
        }
        if token.is_empty() || !token.bytes().all(is_compact_byte) {
            return Err(AccessTokenError::Malformed);
        }
        let mut parts = token.split('.');
        let (Some(header), Some(payload), Some(signature), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(AccessTokenError::Malformed);
        };
        if header.is_empty() || payload.is_empty() || signature.is_empty() {
            return Err(AccessTokenError::Malformed);
        }
        let header_bytes = base64url_decode(header).map_err(|_| AccessTokenError::Malformed)?;
        if header_bytes.first() != Some(&b'{') {
            return Err(AccessTokenError::Malformed);
        }
        let raw: RawHeader =
            serde_json::from_slice(&header_bytes).map_err(|_| AccessTokenError::Malformed)?;
        if raw.alg != ACCESS_TOKEN_ALG {
            return Err(AccessTokenError::UnsupportedAlgorithm);
        }
        if raw.typ != ACCESS_TOKEN_TYP {
            return Err(AccessTokenError::UnsupportedType);
        }
        let mut matching = self
            .keys
            .iter()
            .filter(|key| key.kid == raw.kid && key.usable(now));
        let (Some(key), None) = (matching.next(), matching.next()) else {
            return Err(AccessTokenError::UnknownKey);
        };
        let signature_bytes =
            base64url_decode(signature).map_err(|_| AccessTokenError::Malformed)?;
        let signature_bytes = <[u8; SIGNATURE_BYTES]>::try_from(signature_bytes.as_slice())
            .map_err(|_| AccessTokenError::BadSignature)?;
        let signing_input = &token.as_bytes()[..header.len() + 1 + payload.len()];
        key.key
            .verify_strict(signing_input, &Signature::from_bytes(&signature_bytes))
            .map_err(|_| AccessTokenError::BadSignature)?;

        let payload_bytes = base64url_decode(payload).map_err(|_| AccessTokenError::Malformed)?;
        if payload_bytes.first() != Some(&b'{') {
            return Err(AccessTokenError::Malformed);
        }
        let claims: AccessClaims =
            serde_json::from_slice(&payload_bytes).map_err(|_| AccessTokenError::InvalidClaims)?;
        if claims.iss != self.issuer {
            return Err(AccessTokenError::WrongIssuer);
        }
        if claims.aud != self.audience {
            return Err(AccessTokenError::WrongAudience);
        }
        if claims.exp <= claims.iat
            || claims.exp - claims.iat > ACCESS_TOKEN_TTL_SECS
            || claims.jti.len() < 22
            || claims.jti.len() > 64
            || crate::dpop::Thumbprint::parse(&claims.cnf.jkt).is_none()
        {
            return Err(AccessTokenError::InvalidClaims);
        }
        if claims.iat > now.saturating_add(MAX_CLOCK_SKEW_SECS) {
            return Err(AccessTokenError::NotYetValid);
        }
        if now >= claims.exp {
            return Err(AccessTokenError::Expired);
        }
        Ok(claims)
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use crate::{OsRandom, SecureRandom};
    use ed25519_dalek::Signer;

    const NOW: u64 = 1_900_000_000;
    const ISS: &str = "https://eu.maktab.qa.hamzalabs.dev";
    const AUD: &str = "https://eu.maktab.qa.hamzalabs.dev/api";

    fn new_signer(kid: &str) -> AccessTokenSigner {
        AccessTokenSigner::from_seed(kid, &SecretBytes::random(&OsRandom, 32).unwrap()).unwrap()
    }

    fn claims() -> AccessClaims {
        AccessClaims {
            iss: ISS.to_owned(),
            aud: AUD.to_owned(),
            sub: ActorId(Uuid::from_u128(2)),
            tenant_id: TenantId(Uuid::from_u128(1)),
            region: HomeRegion::Eu,
            device_id: DeviceId(Uuid::from_u128(3)),
            sid: Uuid::from_u128(4),
            policy_ver: 1,
            jti: base64url_encode(&OsRandom.generate(32).unwrap()),
            iat: NOW,
            exp: NOW + ACCESS_TOKEN_TTL_SECS,
            cnf: Confirmation {
                jkt: base64url_encode(&[7u8; 32]),
            },
        }
    }

    fn new_verifier(keys: Vec<AccessVerificationKey>) -> AccessTokenVerifier {
        AccessTokenVerifier::new(ISS, AUD, keys)
    }

    fn resign(signer: &AccessTokenSigner, header: &Value, claims: &Value) -> String {
        let input = format!(
            "{}.{}",
            base64url_encode(header.to_string().as_bytes()),
            base64url_encode(claims.to_string().as_bytes())
        );
        let signature: Signature = signer.key.sign(input.as_bytes());
        format!("{input}.{}", base64url_encode(&signature.to_bytes()))
    }

    #[test]
    fn rfc8037_ed25519_golden_vector() {
        // RFC 8037 appendix A.1/A.4.
        let seed = base64url_decode("nWGxne_9WmC6hEr0kuwsxERJxWl7MmkZcDusAxyuf2A").unwrap();
        let signer = AccessTokenSigner::from_seed("rfc8037", &SecretBytes::new(seed)).unwrap();
        let jwk = signer.verification_key().to_jwk();
        assert_eq!(jwk["x"], "11qYAYKxCrfVS_7TyWQHOg7hcvPapiMlrwIaaPcHURo");
        let input = "eyJhbGciOiJFZERTQSJ9.RXhhbXBsZSBvZiBFZDI1NTE5IHNpZ25pbmc";
        let signature: Signature = signer.key.sign(input.as_bytes());
        assert_eq!(
            base64url_encode(&signature.to_bytes()),
            "hgyY0il_MGCjP0JzlnLWG1PPOt7-09PGcvMg3AIbQR6dWbhijcNR4ki4iylGjg5BhVsPt9g7sVvpAr_MuM0KAg"
        );
        let parsed = AccessVerificationKey::from_jwk(&jwk).unwrap();
        assert_eq!(parsed, signer.verification_key());
    }

    #[test]
    fn signed_tokens_verify_with_pinned_header_and_claims() {
        let signer = new_signer("eu-1");
        let token = signer.sign(&claims()).unwrap();
        let verifier = new_verifier(vec![signer.verification_key()]);
        let verified = verifier.verify(token.expose(), NOW).unwrap();
        assert_eq!(verified, claims_with_jti(&verified.jti));
        let header = token.expose().split('.').next().unwrap();
        assert_eq!(
            base64url_decode(header).unwrap(),
            br#"{"alg":"EdDSA","kid":"eu-1","typ":"at+jwt"}"#
        );
        assert!(!format!("{verified:?}").contains(&verified.jti));
        assert!(!format!("{signer:?}").contains("key:"));
    }

    fn claims_with_jti(jti: &str) -> AccessClaims {
        let mut claims = claims();
        claims.jti = jti.to_owned();
        claims
    }

    #[test]
    fn every_claim_and_boundary_is_enforced() {
        let signer = new_signer("eu-1");
        let verifier = new_verifier(vec![signer.verification_key()]);
        let base = serde_json::to_value(claims()).unwrap();
        let header = json!({"alg": "EdDSA", "kid": "eu-1", "typ": "at+jwt"});
        let token = resign(&signer, &header, &base);
        assert!(verifier.verify(&token, NOW).is_ok());
        assert!(verifier.verify(&token, NOW + 299).is_ok());
        assert_eq!(
            verifier.verify(&token, NOW + 300).unwrap_err(),
            AccessTokenError::Expired
        );
        assert!(verifier.verify(&token, NOW - 60).is_ok());
        assert_eq!(
            verifier.verify(&token, NOW - 61).unwrap_err(),
            AccessTokenError::NotYetValid
        );
        let mutations: Vec<(&str, Value, AccessTokenError)> = vec![
            (
                "iss",
                json!("https://us.maktab.qa.hamzalabs.dev"),
                AccessTokenError::WrongIssuer,
            ),
            (
                "iss",
                json!("https://auth.qa.hamzalabs.dev"),
                AccessTokenError::WrongIssuer,
            ),
            (
                "aud",
                json!("https://eu.maktab.qa.hamzalabs.dev"),
                AccessTokenError::WrongAudience,
            ),
            ("exp", json!(NOW + 301), AccessTokenError::InvalidClaims),
            ("exp", json!(NOW), AccessTokenError::InvalidClaims),
            ("jti", json!("short"), AccessTokenError::InvalidClaims),
            (
                "cnf",
                json!({"jkt": "not-a-thumbprint"}),
                AccessTokenError::InvalidClaims,
            ),
            (
                "cnf",
                json!({"jkt": base64url_encode(&[7u8; 32]), "x5t#S256": "x"}),
                AccessTokenError::InvalidClaims,
            ),
            ("region", json!("mars"), AccessTokenError::InvalidClaims),
            (
                "tenant_id",
                json!("not-a-uuid"),
                AccessTokenError::InvalidClaims,
            ),
            ("scope", json!("admin"), AccessTokenError::InvalidClaims),
            ("nonce", json!("x"), AccessTokenError::InvalidClaims),
        ];
        for (name, value, expected) in mutations {
            let mut changed = base.clone();
            changed[name] = value;
            let token = resign(&signer, &header, &changed);
            assert_eq!(
                verifier.verify(&token, NOW).unwrap_err(),
                expected,
                "{name}"
            );
        }
        for name in ["sub", "cnf", "device_id", "sid", "policy_ver", "jti"] {
            let mut changed = base.clone();
            changed.as_object_mut().unwrap().remove(name);
            let token = resign(&signer, &header, &changed);
            assert_eq!(
                verifier.verify(&token, NOW).unwrap_err(),
                AccessTokenError::InvalidClaims,
                "missing {name}"
            );
        }
    }

    #[test]
    fn rejects_wrong_algorithms_types_keys_and_forgeries() {
        let signer = new_signer("eu-1");
        let attacker = new_signer("eu-1");
        let verifier = new_verifier(vec![signer.verification_key()]);
        let base = serde_json::to_value(claims()).unwrap();
        let cases = [
            (
                json!({"alg": "ES256", "kid": "eu-1", "typ": "at+jwt"}),
                AccessTokenError::UnsupportedAlgorithm,
            ),
            (
                json!({"alg": "none", "kid": "eu-1", "typ": "at+jwt"}),
                AccessTokenError::UnsupportedAlgorithm,
            ),
            (
                json!({"alg": "HS256", "kid": "eu-1", "typ": "at+jwt"}),
                AccessTokenError::UnsupportedAlgorithm,
            ),
            (
                json!({"alg": "EdDSA", "kid": "eu-1", "typ": "JWT"}),
                AccessTokenError::UnsupportedType,
            ),
            (
                json!({"alg": "EdDSA", "kid": "eu-1", "typ": "dpop+jwt"}),
                AccessTokenError::UnsupportedType,
            ),
            (
                json!({"alg": "EdDSA", "kid": "eu-2", "typ": "at+jwt"}),
                AccessTokenError::UnknownKey,
            ),
            (
                json!({"alg": "EdDSA", "typ": "at+jwt"}),
                AccessTokenError::Malformed,
            ),
            (
                json!({"alg": "EdDSA", "kid": "eu-1", "typ": "at+jwt", "jku": "https://evil.example"}),
                AccessTokenError::Malformed,
            ),
        ];
        for (header, expected) in cases {
            let token = resign(&signer, &header, &base);
            assert_eq!(
                verifier.verify(&token, NOW).unwrap_err(),
                expected,
                "{header}"
            );
        }
        let forged = attacker.sign(&claims()).unwrap();
        assert_eq!(
            verifier.verify(forged.expose(), NOW).unwrap_err(),
            AccessTokenError::BadSignature
        );
        let token = signer.sign(&claims()).unwrap();
        let mut parts: Vec<&str> = token.expose().split('.').collect();
        let mut tampered_claims = claims();
        tampered_claims.policy_ver = 99;
        let tampered = base64url_encode(&serde_json::to_vec(&tampered_claims).unwrap());
        parts[1] = &tampered;
        assert_eq!(
            verifier.verify(&parts.join("."), NOW).unwrap_err(),
            AccessTokenError::BadSignature
        );
        assert_eq!(
            verifier
                .verify(&"a".repeat(MAX_ACCESS_TOKEN_BYTES + 1), NOW)
                .unwrap_err(),
            AccessTokenError::TooLarge
        );
        for bad in ["", "a.b", "a.b.c.d", "a b.c.d"] {
            assert!(verifier.verify(bad, NOW).is_err(), "{bad}");
        }
        // Duplicate kid publication is ambiguous and never used.
        let ambiguous = AccessTokenVerifier::new(
            ISS,
            AUD,
            vec![signer.verification_key(), attacker.verification_key()],
        );
        assert_eq!(
            ambiguous.verify(token.expose(), NOW).unwrap_err(),
            AccessTokenError::UnknownKey
        );
    }

    #[test]
    fn retired_keys_overlap_for_lifetime_plus_skew() {
        let old = new_signer("eu-1");
        let new = new_signer("eu-2");
        let token = old.sign(&claims()).unwrap();
        let verifier = new_verifier(vec![
            old.verification_key().retired_at(NOW),
            new.verification_key(),
        ]);
        assert!(verifier.verify(token.expose(), NOW + 10).is_ok());
        let jwks = verifier.jwks(NOW + 300 + 60);
        assert_eq!(jwks["keys"].as_array().unwrap().len(), 2);
        let jwks = verifier.jwks(NOW + 300 + 61);
        assert_eq!(jwks["keys"].as_array().unwrap().len(), 1);
        assert_eq!(jwks["keys"][0]["kid"], "eu-2");
        assert_eq!(
            AccessVerificationKey::from_jwk(
                &json!({"kty": "EC", "crv": "Ed25519", "kid": "k", "x": "AA"})
            )
            .unwrap_err(),
            AccessTokenError::UnknownKey
        );
        let mut private = new.verification_key().to_jwk();
        private["d"] = json!("secret");
        assert!(AccessVerificationKey::from_jwk(&private).is_err());
        assert!(AccessTokenSigner::from_seed("bad kid", &SecretBytes::new(vec![0; 32])).is_err());
        assert!(AccessTokenSigner::from_seed("k", &SecretBytes::new(vec![0; 31])).is_err());
    }
}
