//! Strict compact JWS (ES256 over P-256 only) and JWK handling.
//!
//! The payload of a [`CompactJws`] is private: callers only obtain it from
//! [`Es256PublicKey::verify`], so no claim can be read before the signature checks out.

use crate::secret::{base64url_decode, base64url_encode, constant_time_eq, sha256};
use core::fmt;
use p256::ecdsa::signature::Verifier;
use p256::ecdsa::{Signature, VerifyingKey};
use serde::Deserialize;
use serde_json::Value;

/// Upper bound for a compact signed token.
pub const MAX_COMPACT_JWS_BYTES: usize = 16 * 1024;
/// Upper bound for a `kid`.
pub const MAX_KID_BYTES: usize = 256;
/// The only accepted JWS algorithm.
pub const ES256: &str = "ES256";
const P256_COORDINATE_BYTES: usize = 32;
const ES256_SIGNATURE_BYTES: usize = 64;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum JoseError {
    TooLarge,
    Malformed,
    UnsupportedAlgorithm,
    UnsupportedType,
    ForbiddenHeader,
    UnsupportedCritical,
    MissingKid,
    InvalidKey,
    BadSignature,
}

impl JoseError {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TooLarge => "too_large",
            Self::Malformed => "malformed",
            Self::UnsupportedAlgorithm => "unsupported_algorithm",
            Self::UnsupportedType => "unsupported_type",
            Self::ForbiddenHeader => "forbidden_header",
            Self::UnsupportedCritical => "unsupported_critical",
            Self::MissingKid => "missing_kid",
            Self::InvalidKey => "invalid_key",
            Self::BadSignature => "bad_signature",
        }
    }
}

impl fmt::Display for JoseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::error::Error for JoseError {}

/// Known JOSE header members. Serde rejects duplicates of these members.
#[derive(Deserialize)]
struct RawHeader {
    alg: Option<String>,
    kid: Option<String>,
    typ: Option<String>,
    crit: Option<Value>,
    b64: Option<Value>,
    jwk: Option<Value>,
    jku: Option<Value>,
    x5u: Option<Value>,
    x5c: Option<Value>,
    x5t: Option<Value>,
    #[serde(rename = "x5t#S256")]
    x5t_s256: Option<Value>,
    enc: Option<Value>,
    zip: Option<Value>,
}

/// Validated protected header. `alg` is always ES256.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct JwsHeader {
    kid: String,
}

impl JwsHeader {
    pub fn kid(&self) -> &str {
        &self.kid
    }
}

fn is_json_object(bytes: &[u8]) -> bool {
    bytes.first() == Some(&b'{')
}

fn parse_header(bytes: &[u8]) -> Result<JwsHeader, JoseError> {
    let raw: RawHeader = serde_json::from_slice(bytes).map_err(|_| JoseError::Malformed)?;
    if raw.alg.as_deref() != Some(ES256) {
        return Err(JoseError::UnsupportedAlgorithm);
    }
    let embedded_key_sources = [
        &raw.jwk,
        &raw.jku,
        &raw.x5u,
        &raw.x5c,
        &raw.x5t,
        &raw.x5t_s256,
    ];
    if embedded_key_sources.iter().any(|member| member.is_some())
        || raw.enc.is_some()
        || raw.zip.is_some()
    {
        return Err(JoseError::ForbiddenHeader);
    }
    if raw.crit.is_some() || raw.b64.is_some() {
        return Err(JoseError::UnsupportedCritical);
    }
    if raw
        .typ
        .as_deref()
        .is_some_and(|typ| !typ.eq_ignore_ascii_case("JWT"))
    {
        return Err(JoseError::UnsupportedType);
    }
    let kid = raw
        .kid
        .filter(|kid| !kid.is_empty() && kid.len() <= MAX_KID_BYTES)
        .ok_or(JoseError::MissingKid)?;
    Ok(JwsHeader { kid })
}

/// Parsed but unverified compact JWS.
pub struct CompactJws<'a> {
    signing_input: &'a str,
    header: JwsHeader,
    payload: Vec<u8>,
    signature: Signature,
}

impl CompactJws<'_> {
    pub fn header(&self) -> &JwsHeader {
        &self.header
    }

    pub fn kid(&self) -> &str {
        &self.header.kid
    }
}

impl fmt::Debug for CompactJws<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CompactJws")
            .field("kid", &self.header.kid)
            .finish_non_exhaustive()
    }
}

fn is_compact_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.')
}

/// Parse an ID token with an absent or JWT protected type.
pub fn parse_compact(token: &str) -> Result<CompactJws<'_>, JoseError> {
    parse_compact_with(token, parse_header)
}

/// Parse the issuer's Security Event Token profile. Only its three protected
/// header members are allowed. No key source can be supplied by the token.
pub fn parse_compact_set(token: &str) -> Result<CompactJws<'_>, JoseError> {
    parse_compact_with(token, |bytes| parse_typed_header(bytes, "secevent+jwt"))
}

/// The pinned regional issuer signs both ID and access tokens with exactly
/// `typ=JWT`. Callers must still check the claims specific to each token.
pub fn parse_compact_jwt(token: &str) -> Result<CompactJws<'_>, JoseError> {
    parse_compact_with(token, |bytes| parse_typed_header(bytes, "JWT"))
}

fn parse_typed_header(bytes: &[u8], expected_type: &str) -> Result<JwsHeader, JoseError> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct TypedHeader {
        alg: String,
        typ: String,
        kid: String,
    }

    let header: TypedHeader = serde_json::from_slice(bytes).map_err(|_| JoseError::Malformed)?;
    if header.alg != ES256 {
        return Err(JoseError::UnsupportedAlgorithm);
    }
    if header.typ != expected_type {
        return Err(JoseError::UnsupportedType);
    }
    if header.kid.is_empty()
        || header.kid.len() > MAX_KID_BYTES
        || !header.kid.bytes().all(|byte| byte.is_ascii_graphic())
    {
        return Err(JoseError::MissingKid);
    }
    Ok(JwsHeader { kid: header.kid })
}

fn parse_compact_with(
    token: &str,
    parse_header: fn(&[u8]) -> Result<JwsHeader, JoseError>,
) -> Result<CompactJws<'_>, JoseError> {
    if token.len() > MAX_COMPACT_JWS_BYTES {
        return Err(JoseError::TooLarge);
    }
    if token.is_empty() || !token.bytes().all(is_compact_byte) {
        return Err(JoseError::Malformed);
    }
    let mut parts = token.split('.');
    let (Some(header), Some(payload), Some(signature), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(JoseError::Malformed);
    };
    if header.is_empty() || payload.is_empty() || signature.is_empty() {
        return Err(JoseError::Malformed);
    }
    let header_bytes = base64url_decode(header).map_err(|_| JoseError::Malformed)?;
    if !is_json_object(&header_bytes) {
        return Err(JoseError::Malformed);
    }
    let header_value = parse_header(&header_bytes)?;
    let payload_bytes = base64url_decode(payload).map_err(|_| JoseError::Malformed)?;
    let signature_bytes = base64url_decode(signature).map_err(|_| JoseError::Malformed)?;
    if signature_bytes.len() != ES256_SIGNATURE_BYTES {
        return Err(JoseError::BadSignature);
    }
    let signature = Signature::from_slice(&signature_bytes).map_err(|_| JoseError::BadSignature)?;
    Ok(CompactJws {
        signing_input: &token[..header.len() + 1 + payload.len()],
        header: header_value,
        payload: payload_bytes,
        signature,
    })
}

#[derive(Deserialize)]
struct RawJwk {
    kty: Option<String>,
    crv: Option<String>,
    x: Option<String>,
    y: Option<String>,
    d: Option<Value>,
    kid: Option<String>,
    #[serde(rename = "use")]
    key_use: Option<String>,
    alg: Option<String>,
    key_ops: Option<Vec<String>>,
}

fn coordinate(value: Option<&str>) -> Result<Vec<u8>, JoseError> {
    let bytes =
        base64url_decode(value.ok_or(JoseError::InvalidKey)?).map_err(|_| JoseError::InvalidKey)?;
    if bytes.len() == P256_COORDINATE_BYTES {
        Ok(bytes)
    } else {
        Err(JoseError::InvalidKey)
    }
}

/// Public P-256 signing key accepted for ES256.
#[derive(Clone)]
pub struct Es256PublicKey {
    kid: String,
    key: VerifyingKey,
}

impl Es256PublicKey {
    /// Accept only `kty=EC`, `crv=P-256`, public coordinates on the curve, a `kid`,
    /// optional `use=sig`, optional `alg=ES256` and no private member.
    pub fn from_jwk(value: &Value) -> Result<Self, JoseError> {
        if !value.is_object() {
            return Err(JoseError::InvalidKey);
        }
        let raw = RawJwk::deserialize(value).map_err(|_| JoseError::InvalidKey)?;
        if raw.kty.as_deref() != Some("EC")
            || raw.crv.as_deref() != Some("P-256")
            || raw.d.is_some()
            || raw
                .key_use
                .as_deref()
                .is_some_and(|key_use| key_use != "sig")
            || raw.alg.as_deref().is_some_and(|alg| alg != ES256)
            || raw
                .key_ops
                .as_ref()
                .is_some_and(|ops| !ops.iter().any(|op| op == "verify"))
        {
            return Err(JoseError::InvalidKey);
        }
        let kid = raw
            .kid
            .filter(|kid| !kid.is_empty() && kid.len() <= MAX_KID_BYTES)
            .ok_or(JoseError::MissingKid)?;
        let x = coordinate(raw.x.as_deref())?;
        let y = coordinate(raw.y.as_deref())?;
        let mut sec1 = Vec::with_capacity(1 + 2 * P256_COORDINATE_BYTES);
        sec1.push(0x04);
        sec1.extend_from_slice(&x);
        sec1.extend_from_slice(&y);
        let key = VerifyingKey::from_sec1_bytes(&sec1).map_err(|_| JoseError::InvalidKey)?;
        Ok(Self { kid, key })
    }

    pub fn from_verifying_key(
        kid: impl Into<String>,
        key: VerifyingKey,
    ) -> Result<Self, JoseError> {
        let kid = kid.into();
        if kid.is_empty() || kid.len() > MAX_KID_BYTES {
            return Err(JoseError::MissingKid);
        }
        Ok(Self { kid, key })
    }

    pub fn kid(&self) -> &str {
        &self.kid
    }

    /// Public JWK representation (ES256 / P-256, public coordinates only).
    pub fn public_jwk(&self) -> Value {
        let point = self.key.to_sec1_point(false);
        let bytes = point.as_bytes();
        serde_json::json!({
            "kty": "EC",
            "crv": "P-256",
            "kid": self.kid,
            "use": "sig",
            "alg": ES256,
            "x": base64url_encode(&bytes[1..33]),
            "y": base64url_encode(&bytes[33..65]),
        })
    }

    /// RFC 7638 SHA-256 JWK thumbprint over `{"crv":"P-256","kty":"EC","x":"...","y":"..."}`.
    pub fn jwk_thumbprint(&self) -> String {
        let point = self.key.to_sec1_point(false);
        let bytes = point.as_bytes();
        let x = base64url_encode(&bytes[1..33]);
        let y = base64url_encode(&bytes[33..65]);
        let canonical = format!(r#"{{"crv":"P-256","kty":"EC","x":"{x}","y":"{y}"}}"#);
        base64url_encode(&sha256(canonical.as_bytes()))
    }

    /// True when both entries carry the same public point.
    pub fn same_key(&self, other: &Self) -> bool {
        self.key == other.key
    }

    /// Verify a raw `R || S` ES256 signature over `signing_input`.
    pub fn verify_signing_input(
        &self,
        signing_input: &[u8],
        signature: &[u8],
    ) -> Result<(), JoseError> {
        if signature.len() != ES256_SIGNATURE_BYTES {
            return Err(JoseError::BadSignature);
        }
        let signature = Signature::from_slice(signature).map_err(|_| JoseError::BadSignature)?;
        self.key
            .verify(signing_input, &signature)
            .map_err(|_| JoseError::BadSignature)
    }

    /// Verify the JWS with this key and only then release its payload bytes.
    pub fn verify(&self, jws: &CompactJws<'_>) -> Result<Vec<u8>, JoseError> {
        if !constant_time_eq(jws.header.kid.as_bytes(), self.kid.as_bytes()) {
            return Err(JoseError::InvalidKey);
        }
        self.key
            .verify(jws.signing_input.as_bytes(), &jws.signature)
            .map_err(|_| JoseError::BadSignature)?;
        if !is_json_object(&jws.payload) {
            return Err(JoseError::Malformed);
        }
        Ok(jws.payload.clone())
    }
}

impl fmt::Debug for Es256PublicKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Es256PublicKey")
            .field("kid", &self.kid)
            .finish_non_exhaustive()
    }
}

/// OIDC `at_hash` / `c_hash` for ES256: base64url of the left half of SHA-256.
pub fn oidc_half_hash(value: &str) -> String {
    let digest = sha256(value.as_bytes());
    base64url_encode(&digest[..16])
}

/// Constant-time check of an `at_hash` or `c_hash` claim.
pub fn verify_half_hash(claim: &str, value: &str) -> bool {
    constant_time_eq(claim.as_bytes(), oidc_half_hash(value).as_bytes())
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use crate::{OsRandom, SecureRandom};
    use p256::ecdsa::signature::Signer;
    use p256::ecdsa::SigningKey;
    use serde_json::json;

    fn signing_key() -> SigningKey {
        loop {
            let candidate = OsRandom.generate(32).unwrap();
            if let Ok(key) = SigningKey::from_slice(&candidate) {
                return key;
            }
        }
    }

    fn public_jwk(key: &SigningKey, kid: &str) -> Value {
        let point = key.verifying_key().to_sec1_point(false);
        let bytes = point.as_bytes();
        json!({
            "kty": "EC",
            "crv": "P-256",
            "kid": kid,
            "use": "sig",
            "alg": "ES256",
            "x": base64url_encode(&bytes[1..33]),
            "y": base64url_encode(&bytes[33..65]),
        })
    }

    fn sign(key: &SigningKey, header: &Value, payload: &Value) -> String {
        let input = format!(
            "{}.{}",
            base64url_encode(header.to_string().as_bytes()),
            base64url_encode(payload.to_string().as_bytes())
        );
        let signature: Signature = key.sign(input.as_bytes());
        format!("{input}.{}", base64url_encode(&signature.to_bytes()))
    }

    #[test]
    fn rfc7515_appendix_a3_es256_golden_vector_verifies() {
        let jwk = json!({
            "kty": "EC",
            "crv": "P-256",
            "kid": "rfc7515-a3",
            "x": "f83OJ3D2xF1Bg8vub9tLe1gHMzV76e8Tus9uPHvRVEU",
            "y": "x_FEzRu9m36HLN_tue659LNpXW6pCyStikYjKIWI5a0",
        });
        let key = Es256PublicKey::from_jwk(&jwk).unwrap();
        let input = "eyJhbGciOiJFUzI1NiJ9.eyJpc3MiOiJqb2UiLA0KICJleHAiOjEzMDA4MTkzODAsDQogImh0dHA6Ly9leGFtcGxlLmNvbS9pc19yb290Ijp0cnVlfQ";
        let signature = base64url_decode(
            "DtEhU3ljbEg8L38VWAfUAqOyKAM6-Xx-F4GawxaepmXFCgfTjDxw5djxLa8ISlSApmWQxfKTUJqPP3-Kg6NU1Q",
        )
        .unwrap();
        assert_eq!(
            key.verify_signing_input(input.as_bytes(), &signature),
            Ok(())
        );
        let mut tampered = input.as_bytes().to_vec();
        tampered[30] ^= 1;
        assert_eq!(
            key.verify_signing_input(&tampered, &signature),
            Err(JoseError::BadSignature)
        );
        // The RFC header has no `kid`, so the strict ID-token parser refuses it.
        let token = format!(
            "{input}.DtEhU3ljbEg8L38VWAfUAqOyKAM6-Xx-F4GawxaepmXFCgfTjDxw5djxLa8ISlSApmWQxfKTUJqPP3-Kg6NU1Q"
        );
        assert_eq!(parse_compact(&token).unwrap_err(), JoseError::MissingKid);
    }

    #[test]
    fn oidc_core_at_hash_golden_vector() {
        let access_token = "jHkWEdUXMU1BwAsC4vtUsZwnNvTIxEl0z9K3vx5KF0Y";
        assert_eq!(oidc_half_hash(access_token), "77QmUPtjPfzWtF2AnpK9RQ");
        assert!(verify_half_hash("77QmUPtjPfzWtF2AnpK9RQ", access_token));
        assert!(!verify_half_hash("77QmUPtjPfzWtF2AnpK9RR", access_token));
    }

    #[test]
    fn signed_payload_is_released_only_after_verification() {
        let key = signing_key();
        let other = signing_key();
        let public = Es256PublicKey::from_jwk(&public_jwk(&key, "k1")).unwrap();
        let wrong = Es256PublicKey::from_jwk(&public_jwk(&other, "k1")).unwrap();
        assert!(!public.same_key(&wrong));
        let token = sign(
            &key,
            &json!({"alg": "ES256", "kid": "k1", "typ": "JWT"}),
            &json!({"sub": "s"}),
        );
        let jws = parse_compact(&token).unwrap();
        assert_eq!(jws.kid(), "k1");
        assert_eq!(public.verify(&jws).unwrap(), br#"{"sub":"s"}"#);
        assert_eq!(wrong.verify(&jws).unwrap_err(), JoseError::BadSignature);
        let renamed = Es256PublicKey::from_jwk(&public_jwk(&key, "k2")).unwrap();
        assert_eq!(renamed.verify(&jws).unwrap_err(), JoseError::InvalidKey);

        let mut parts: Vec<&str> = token.split('.').collect();
        let forged_payload = base64url_encode(br#"{"sub":"admin"}"#);
        parts[1] = &forged_payload;
        let forged = parts.join(".");
        assert_eq!(
            public.verify(&parse_compact(&forged).unwrap()).unwrap_err(),
            JoseError::BadSignature
        );
    }

    #[test]
    fn rejects_unsupported_algorithms_and_header_members() {
        let key = signing_key();
        let payload = json!({"sub": "s"});
        let cases = [
            (
                json!({"alg": "none", "kid": "k1"}),
                JoseError::UnsupportedAlgorithm,
            ),
            (
                json!({"alg": "HS256", "kid": "k1"}),
                JoseError::UnsupportedAlgorithm,
            ),
            (
                json!({"alg": "RS256", "kid": "k1"}),
                JoseError::UnsupportedAlgorithm,
            ),
            (
                json!({"alg": "ES384", "kid": "k1"}),
                JoseError::UnsupportedAlgorithm,
            ),
            (
                json!({"alg": "es256", "kid": "k1"}),
                JoseError::UnsupportedAlgorithm,
            ),
            (json!({"kid": "k1"}), JoseError::UnsupportedAlgorithm),
            (
                json!({"alg": "ES256", "kid": "k1", "jwk": {"kty": "EC"}}),
                JoseError::ForbiddenHeader,
            ),
            (
                json!({"alg": "ES256", "kid": "k1", "jku": "https://evil.example/jwks"}),
                JoseError::ForbiddenHeader,
            ),
            (
                json!({"alg": "ES256", "kid": "k1", "x5u": "https://evil.example/x5u"}),
                JoseError::ForbiddenHeader,
            ),
            (
                json!({"alg": "ES256", "kid": "k1", "x5c": ["MIIB"]}),
                JoseError::ForbiddenHeader,
            ),
            (
                json!({"alg": "ES256", "kid": "k1", "crit": ["exp"], "exp": 1}),
                JoseError::UnsupportedCritical,
            ),
            (
                json!({"alg": "ES256", "kid": "k1", "typ": "at+jwt"}),
                JoseError::UnsupportedType,
            ),
            (json!({"alg": "ES256"}), JoseError::MissingKid),
            (json!({"alg": "ES256", "kid": ""}), JoseError::MissingKid),
        ];
        for (header, expected) in cases {
            let token = sign(&key, &header, &payload);
            assert_eq!(parse_compact(&token).unwrap_err(), expected, "{header}");
        }
        let duplicate = format!(
            "{}.{}.{}",
            base64url_encode(br#"{"alg":"ES256","alg":"none","kid":"k1"}"#),
            base64url_encode(br#"{"sub":"s"}"#),
            base64url_encode(&OsRandom.generate(64).unwrap())
        );
        assert_eq!(parse_compact(&duplicate).unwrap_err(), JoseError::Malformed);
    }

    #[test]
    fn rejects_malformed_compact_serializations() {
        let key = signing_key();
        let token = sign(
            &key,
            &json!({"alg": "ES256", "kid": "k1"}),
            &json!({"sub": "s"}),
        );
        assert!(parse_compact(&token).is_ok());
        let oversized = "a".repeat(MAX_COMPACT_JWS_BYTES + 1);
        assert_eq!(parse_compact(&oversized).unwrap_err(), JoseError::TooLarge);
        for bad in [
            String::new(),
            format!("{token}.extra"),
            format!("{token}="),
            token.replacen('.', "..", 1),
            token.replacen('e', "+", 1),
            format!(" {token}"),
            token.rsplit_once('.').unwrap().0.to_owned(),
        ] {
            assert!(parse_compact(&bad).is_err(), "{bad}");
        }
        let short_signature = format!(
            "{}.{}",
            token.rsplit_once('.').unwrap().0,
            base64url_encode(&OsRandom.generate(63).unwrap())
        );
        assert_eq!(
            parse_compact(&short_signature).unwrap_err(),
            JoseError::BadSignature
        );
        let array_header = format!(
            "{}.{}.{}",
            base64url_encode(br#"["ES256","k1"]"#),
            base64url_encode(br#"{"sub":"s"}"#),
            token.rsplit_once('.').unwrap().1
        );
        assert_eq!(
            parse_compact(&array_header).unwrap_err(),
            JoseError::Malformed
        );
    }

    #[test]
    fn jwk_parser_accepts_only_public_p256_signing_keys() {
        let key = signing_key();
        let good = public_jwk(&key, "k1");
        assert_eq!(Es256PublicKey::from_jwk(&good).unwrap().kid(), "k1");
        let mut minimal = good.clone();
        let object = minimal.as_object_mut().unwrap();
        object.remove("use");
        object.remove("alg");
        assert!(Es256PublicKey::from_jwk(&minimal).is_ok());

        let mutations: [(&str, Value); 9] = [
            ("kty", json!("RSA")),
            ("crv", json!("P-384")),
            ("crv", json!("secp256k1")),
            ("use", json!("enc")),
            ("alg", json!("RS256")),
            ("alg", json!("HS256")),
            ("d", json!("cHJpdmF0ZQ")),
            ("key_ops", json!(["encrypt"])),
            ("x", json!("AAAA")),
        ];
        for (member, value) in mutations {
            let mut jwk = good.clone();
            jwk[member] = value;
            assert!(Es256PublicKey::from_jwk(&jwk).is_err(), "{member}");
        }
        for member in ["kty", "crv", "x", "y", "kid"] {
            let mut jwk = good.clone();
            jwk.as_object_mut().unwrap().remove(member);
            assert!(Es256PublicKey::from_jwk(&jwk).is_err(), "missing {member}");
        }
        let mut off_curve = good.clone();
        let mut y = base64url_decode(good["y"].as_str().unwrap()).unwrap();
        y[31] ^= 1;
        off_curve["y"] = json!(base64url_encode(&y));
        assert_eq!(
            Es256PublicKey::from_jwk(&off_curve).unwrap_err(),
            JoseError::InvalidKey
        );
        assert!(Es256PublicKey::from_jwk(&json!(["EC"])).is_err());
    }
}
