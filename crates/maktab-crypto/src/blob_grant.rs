//! Signed EU/US R2 blob grants, DPoP-style proof-of-possession, and staged key helpers (`S03-01`).
//!
//! All signatures use ES256 (ECDSA P-256 + SHA-256) with raw 64-byte `R || S` encoding so
//! Rust regional servers, Rust SDK clients, and Cloudflare Workers (`crypto.subtle`) share
//! one exact wire representation without RSA or GPL dependencies.
//!
//! Object encryption and physical blob addressing use [`crate::blob`] (`MKS1` chunked
//! AES-256-GCM envelopes and `workspaces/{ws}/blobs/{storage_mac}` via [`WorkspaceBlobKeys`]).

use crate::blob::WorkspaceBlobKeys;
use crate::jose::{Es256PublicKey, JoseError, ES256, MAX_COMPACT_JWS_BYTES, MAX_KID_BYTES};
use crate::secret::{base64url_decode, base64url_encode, constant_time_eq, sha256, SecretBytes};
use crate::{CryptoError, SecureRandom};
use core::fmt;
use maktab_protocol::drive::StorageMac;
use maktab_protocol::drive_gateway::{
    parts_manifest_preimage, BlobGrantClaims, BlobProofClaims, BlobRegion, GcTicketClaims,
    StagedPartRef, BLOB_GC_TICKET_TYP, BLOB_GRANT_TYP, BLOB_PROOF_TYP,
};
use maktab_protocol::WorkspaceId;
use p256::ecdsa::signature::Signer;
use p256::ecdsa::{Signature, SigningKey};
use serde::Deserialize;
use serde_json::{json, Value};

const ES256_SIGNATURE_BYTES: usize = 64;

/// P-256 ES256 signing key pair for regional grant issuance or client proof-of-possession.
/// Never formats or serializes private key material.
#[derive(Clone)]
pub struct Es256KeyPair {
    kid: String,
    signing: SigningKey,
}

impl Es256KeyPair {
    /// Generate a fresh P-256 key pair from the injected CSPRNG.
    pub fn generate(rng: &dyn SecureRandom, kid: impl Into<String>) -> Result<Self, CryptoError> {
        let kid = kid.into();
        if kid.is_empty() || kid.len() > MAX_KID_BYTES {
            return Err(CryptoError::InvalidKey);
        }
        for _ in 0..64 {
            let candidate = rng.generate(32)?;
            if let Ok(signing) = SigningKey::from_slice(&candidate) {
                return Ok(Self { kid, signing });
            }
        }
        Err(CryptoError::Random)
    }

    /// Construct from an explicit 32-byte P-256 scalar (e.g. loaded from regional KMS/secret store).
    pub fn from_secret_bytes(
        secret: &SecretBytes,
        kid: impl Into<String>,
    ) -> Result<Self, CryptoError> {
        let kid = kid.into();
        if kid.is_empty() || kid.len() > MAX_KID_BYTES {
            return Err(CryptoError::InvalidKey);
        }
        let signing =
            SigningKey::from_slice(secret.expose()).map_err(|_| CryptoError::InvalidKey)?;
        Ok(Self { kid, signing })
    }

    pub fn kid(&self) -> &str {
        &self.kid
    }

    pub fn public_key(&self) -> Es256PublicKey {
        Es256PublicKey::from_verifying_key(self.kid.clone(), *self.signing.verifying_key())
            .expect("validated kid length")
    }

    pub fn public_jwk(&self) -> Value {
        self.public_key().public_jwk()
    }

    /// RFC 7638 SHA-256 JWK thumbprint of the public key.
    pub fn jwk_thumbprint(&self) -> String {
        self.public_key().jwk_thumbprint()
    }

    /// Sign a short-lived blob grant with `alg: "ES256"`, `typ: "maktab-blob-grant+jwt"`, `kid`.
    pub fn sign_blob_grant(&self, claims: &BlobGrantClaims) -> Result<String, JoseError> {
        let header = json!({
            "alg": ES256,
            "typ": BLOB_GRANT_TYP,
            "kid": self.kid,
        });
        let payload = serde_json::to_vec(claims).map_err(|_| JoseError::Malformed)?;
        self.sign_raw(&header, &payload)
    }

    /// Sign a single-use proof-of-possession JWS with embedded public P-256 `jwk` (no `d`).
    pub fn sign_blob_proof(&self, claims: &BlobProofClaims) -> Result<String, JoseError> {
        let point = self.signing.verifying_key().to_sec1_point(false);
        let bytes = point.as_bytes();
        let header = json!({
            "alg": ES256,
            "typ": BLOB_PROOF_TYP,
            "jwk": {
                "kty": "EC",
                "crv": "P-256",
                "x": base64url_encode(&bytes[1..33]),
                "y": base64url_encode(&bytes[33..65]),
            },
        });
        let payload = serde_json::to_vec(claims).map_err(|_| JoseError::Malformed)?;
        self.sign_raw(&header, &payload)
    }

    /// Sign a short-lived server-only ES256 orphan GC deletion ticket (`maktab-gc-ticket+jwt`).
    /// Verified by the Worker using only the server's public JWK (`GRANT_VERIFY_KEYS_JSON`).
    pub fn sign_gc_ticket(&self, claims: &GcTicketClaims) -> Result<String, JoseError> {
        let header = json!({
            "alg": ES256,
            "typ": BLOB_GC_TICKET_TYP,
            "kid": self.kid,
        });
        let payload = serde_json::to_vec(claims).map_err(|_| JoseError::Malformed)?;
        self.sign_raw(&header, &payload)
    }

    fn sign_raw(&self, header: &Value, payload: &[u8]) -> Result<String, JoseError> {
        let header_bytes = serde_json::to_vec(header).map_err(|_| JoseError::Malformed)?;
        let signing_input = format!(
            "{}.{}",
            base64url_encode(&header_bytes),
            base64url_encode(payload)
        );
        let signature: Signature = self.signing.sign(signing_input.as_bytes());
        Ok(format!(
            "{signing_input}.{}",
            base64url_encode(&signature.to_bytes())
        ))
    }
}

impl fmt::Debug for Es256KeyPair {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Es256KeyPair")
            .field("kid", &self.kid)
            .finish_non_exhaustive()
    }
}

/// Base64url-encoded SHA-256 digest of a compact grant token, bound inside `BlobProofClaims.grant_hash`.
pub fn grant_token_hash(grant_token: &str) -> String {
    base64url_encode(&sha256(grant_token.as_bytes()))
}

/// Lowercase hexadecimal SHA-256 digest of arbitrary bytes.
pub fn sha256_hex(data: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let digest = sha256(data);
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push(char::from(HEX[usize::from(byte >> 4)]));
        out.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    out
}

/// Deterministic server- and client-verifiable SHA-256 commitment over all staged parts.
pub fn compute_parts_manifest_sha256(parts: &[StagedPartRef]) -> String {
    sha256_hex(parts_manifest_preimage(parts).as_bytes())
}

/// Canonical S06-01 private regional object-storage key layout:
/// `workspaces/{workspace_id}/blobs/{storage_mac}`.
pub fn workspace_blob_object_key(workspace_id: WorkspaceId, storage_mac: &StorageMac) -> String {
    format!(
        "workspaces/{}/blobs/{}",
        workspace_id.0,
        storage_mac.to_hex()
    )
}

/// Derive a unique staged upload key under the workspace prefix using [`WorkspaceBlobKeys`].
/// Layout: `workspaces/{workspace_id}/staged/{mac_hex}`.
pub fn derive_staged_part_key(
    ws_keys: &WorkspaceBlobKeys,
    region: BlobRegion,
    upload_id: &str,
    part_index: u32,
    part_nonce: &[u8; 16],
) -> Result<String, CryptoError> {
    if upload_id.is_empty() || ws_keys.region() != region.home_region() {
        return Err(CryptoError::InvalidKey);
    }
    let idx_bytes = part_index.to_be_bytes();
    let mac = ws_keys.compute_request_mac(
        "maktab.drive.staged_part.v1",
        &[upload_id.as_bytes(), &idx_bytes, part_nonce],
    );
    let mut hex = String::with_capacity(64);
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for byte in mac.as_bytes() {
        hex.push(char::from(HEX[usize::from(byte >> 4)]));
        hex.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    Ok(format!(
        "workspaces/{}/staged/{hex}",
        ws_keys.workspace_id().0
    ))
}

#[derive(Deserialize)]
struct GrantHeaderRaw {
    alg: Option<String>,
    typ: Option<String>,
    kid: Option<String>,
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

#[derive(Deserialize)]
struct ProofHeaderRaw {
    alg: Option<String>,
    typ: Option<String>,
    jwk: Option<Value>,
    crit: Option<Value>,
    b64: Option<Value>,
    jku: Option<Value>,
    x5u: Option<Value>,
    x5c: Option<Value>,
    x5t: Option<Value>,
    #[serde(rename = "x5t#S256")]
    x5t_s256: Option<Value>,
    enc: Option<Value>,
    zip: Option<Value>,
}

struct SplitCompact<'a> {
    signing_input: &'a str,
    header_bytes: Vec<u8>,
    payload_bytes: Vec<u8>,
    signature_bytes: Vec<u8>,
}

fn split_compact(token: &str) -> Result<SplitCompact<'_>, JoseError> {
    if token.len() > MAX_COMPACT_JWS_BYTES {
        return Err(JoseError::TooLarge);
    }
    if token.is_empty()
        || !token
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    {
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
    let payload_bytes = base64url_decode(payload).map_err(|_| JoseError::Malformed)?;
    let signature_bytes = base64url_decode(signature).map_err(|_| JoseError::Malformed)?;
    if signature_bytes.len() != ES256_SIGNATURE_BYTES {
        return Err(JoseError::BadSignature);
    }
    let signing_input = &token[..header.len() + 1 + payload.len()];
    Ok(SplitCompact {
        signing_input,
        header_bytes,
        payload_bytes,
        signature_bytes,
    })
}

/// Strictly verify a signed blob grant against an explicit regional key ring.
/// Rejects unsupported algorithms, embedded keys, unknown `kid`, and bad signatures BEFORE
/// deserializing [`BlobGrantClaims`].
pub fn verify_blob_grant(
    token: &str,
    keys: &[Es256PublicKey],
) -> Result<(String, BlobGrantClaims), JoseError> {
    let SplitCompact {
        signing_input,
        header_bytes,
        payload_bytes,
        signature_bytes,
    } = split_compact(token)?;
    if header_bytes.first() != Some(&b'{') || payload_bytes.first() != Some(&b'{') {
        return Err(JoseError::Malformed);
    }
    let raw: GrantHeaderRaw =
        serde_json::from_slice(&header_bytes).map_err(|_| JoseError::Malformed)?;
    if raw.alg.as_deref() != Some(ES256) {
        return Err(JoseError::UnsupportedAlgorithm);
    }
    if raw.typ.as_deref() != Some(BLOB_GRANT_TYP) {
        return Err(JoseError::UnsupportedType);
    }
    if raw.jwk.is_some()
        || raw.jku.is_some()
        || raw.x5u.is_some()
        || raw.x5c.is_some()
        || raw.x5t.is_some()
        || raw.x5t_s256.is_some()
        || raw.enc.is_some()
        || raw.zip.is_some()
    {
        return Err(JoseError::ForbiddenHeader);
    }
    if raw.crit.is_some() || raw.b64.is_some() {
        return Err(JoseError::UnsupportedCritical);
    }
    let kid = raw
        .kid
        .filter(|value| !value.is_empty() && value.len() <= MAX_KID_BYTES)
        .ok_or(JoseError::MissingKid)?;

    let matching: Vec<&Es256PublicKey> = keys
        .iter()
        .filter(|key| constant_time_eq(key.kid().as_bytes(), kid.as_bytes()))
        .collect();
    if matching.len() != 1 {
        return Err(JoseError::InvalidKey);
    }
    matching[0].verify_signing_input(signing_input.as_bytes(), &signature_bytes)?;
    let claims: BlobGrantClaims =
        serde_json::from_slice(&payload_bytes).map_err(|_| JoseError::Malformed)?;
    Ok((kid, claims))
}

/// Strictly verify a client proof-of-possession JWS (`typ: "maktab-blob-proof+jwt"`).
/// Validates the embedded public P-256 JWK, checks its RFC 7638 thumbprint in constant time
/// against `expected_jkt`, and verifies the ES256 signature BEFORE releasing [`BlobProofClaims`].
pub fn verify_blob_proof(token: &str, expected_jkt: &str) -> Result<BlobProofClaims, JoseError> {
    let SplitCompact {
        signing_input,
        header_bytes,
        payload_bytes,
        signature_bytes,
    } = split_compact(token)?;
    if header_bytes.first() != Some(&b'{') || payload_bytes.first() != Some(&b'{') {
        return Err(JoseError::Malformed);
    }
    let raw: ProofHeaderRaw =
        serde_json::from_slice(&header_bytes).map_err(|_| JoseError::Malformed)?;
    if raw.alg.as_deref() != Some(ES256) {
        return Err(JoseError::UnsupportedAlgorithm);
    }
    if raw.typ.as_deref() != Some(BLOB_PROOF_TYP) {
        return Err(JoseError::UnsupportedType);
    }
    if raw.jku.is_some()
        || raw.x5u.is_some()
        || raw.x5c.is_some()
        || raw.x5t.is_some()
        || raw.x5t_s256.is_some()
        || raw.enc.is_some()
        || raw.zip.is_some()
    {
        return Err(JoseError::ForbiddenHeader);
    }
    if raw.crit.is_some() || raw.b64.is_some() {
        return Err(JoseError::UnsupportedCritical);
    }
    let mut jwk = raw.jwk.ok_or(JoseError::InvalidKey)?;
    let Some(obj) = jwk.as_object_mut() else {
        return Err(JoseError::InvalidKey);
    };
    if obj.contains_key("d") {
        return Err(JoseError::InvalidKey);
    }
    // `Es256PublicKey::from_jwk` requires a `kid`; inject a synthetic local label for parsing.
    obj.entry(String::from("kid"))
        .or_insert_with(|| Value::from("proof-jwk"));
    let public = Es256PublicKey::from_jwk(&jwk)?;
    let actual_jkt = public.jwk_thumbprint();
    if !constant_time_eq(actual_jkt.as_bytes(), expected_jkt.as_bytes()) {
        return Err(JoseError::InvalidKey);
    }
    public.verify_signing_input(signing_input.as_bytes(), &signature_bytes)?;
    serde_json::from_slice(&payload_bytes).map_err(|_| JoseError::Malformed)
}

/// Verify a server-signed ES256 orphan GC deletion ticket (`maktab-gc-ticket+jwt`) against
/// the regional server's public verification keys (`GrantKeyRing` / `GRANT_VERIFY_KEYS_JSON`).
/// Enforces `alg=ES256`, exact `typ`, no embedded/remote key headers, exact `kid` lookup, and
/// cryptographic signature verification BEFORE trusting any claims.
pub fn verify_gc_ticket(
    token: &str,
    verify_keys: &[Es256PublicKey],
) -> Result<(String, GcTicketClaims), JoseError> {
    let SplitCompact {
        signing_input,
        header_bytes,
        payload_bytes,
        signature_bytes,
    } = split_compact(token)?;
    if header_bytes.first() != Some(&b'{') || payload_bytes.first() != Some(&b'{') {
        return Err(JoseError::Malformed);
    }
    let raw: GrantHeaderRaw =
        serde_json::from_slice(&header_bytes).map_err(|_| JoseError::Malformed)?;
    if raw.alg.as_deref() != Some(ES256) {
        return Err(JoseError::UnsupportedAlgorithm);
    }
    if raw.typ.as_deref() != Some(BLOB_GC_TICKET_TYP) {
        return Err(JoseError::UnsupportedType);
    }
    if raw.jwk.is_some()
        || raw.jku.is_some()
        || raw.x5u.is_some()
        || raw.x5c.is_some()
        || raw.x5t.is_some()
        || raw.x5t_s256.is_some()
        || raw.enc.is_some()
        || raw.zip.is_some()
    {
        return Err(JoseError::ForbiddenHeader);
    }
    if raw.crit.is_some() || raw.b64.is_some() {
        return Err(JoseError::UnsupportedCritical);
    }
    let kid = raw
        .kid
        .filter(|value| !value.is_empty() && value.len() <= MAX_KID_BYTES)
        .ok_or(JoseError::MissingKid)?;

    let matching: Vec<&Es256PublicKey> = verify_keys
        .iter()
        .filter(|key| constant_time_eq(key.kid().as_bytes(), kid.as_bytes()))
        .collect();
    if matching.len() != 1 {
        return Err(JoseError::InvalidKey);
    }
    matching[0].verify_signing_input(signing_input.as_bytes(), &signature_bytes)?;
    let claims: GcTicketClaims =
        serde_json::from_slice(&payload_bytes).map_err(|_| JoseError::Malformed)?;
    Ok((kid, claims))
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use crate::blob::{
        mks1_exact_wire_len, seal_standard_envelope, BlobEnvelopeContext, Mks1StreamOpener,
        Mks1StreamSealer, DEK_LEN, MKS1_SCHEMA_VER,
    };
    use crate::OsRandom;
    use maktab_protocol::auth::UnixTime;
    use maktab_protocol::drive::{BlobPurpose, DekId, ObjectId};
    use maktab_protocol::drive_gateway::{BlobMethod, BlobRepresentation, ByteInterval};
    use maktab_protocol::{HomeRegion, TenantId};

    #[test]
    fn blob_grant_and_proof_round_trip_and_reject_tampering() {
        let issuer = Es256KeyPair::generate(&OsRandom, "eu-grant-k1").unwrap();
        let client = Es256KeyPair::generate(&OsRandom, "client-ephemeral").unwrap();
        let other = Es256KeyPair::generate(&OsRandom, "eu-grant-k1").unwrap();

        let claims = BlobGrantClaims {
            iss: String::from(BlobRegion::Eu.auth_origin()),
            aud: String::from(BlobRegion::Eu.gateway_audience()),
            region: BlobRegion::Eu,
            epoch: 1,
            jti: String::from("grant-jti-1"),
            iat: UnixTime(1_900_000_000),
            exp: UnixTime(1_900_000_030),
            workspace_handle: String::from("ws-opaque-1"),
            subject_id: String::from("owner:actor-1"),
            object_version: String::from("ver-opaque-1"),
            representation: BlobRepresentation::CiphertextChunk,
            method: BlobMethod::Get,
            range: ByteInterval::new(0, 4095).unwrap(),
            generation: 7,
            cnf_jkt: client.jwk_thumbprint(),
            expected_sha256: None,
            max_bytes: 4096,
        };

        let grant_token = issuer.sign_blob_grant(&claims).unwrap();
        let (kid, verified) = verify_blob_grant(&grant_token, &[issuer.public_key()]).unwrap();
        assert_eq!(kid, "eu-grant-k1");
        assert_eq!(verified, claims);
        assert_eq!(
            verify_blob_grant(&grant_token, &[other.public_key()]).unwrap_err(),
            JoseError::BadSignature
        );

        let proof_claims = BlobProofClaims {
            jti: String::from("proof-jti-1"),
            htm: String::from("GET"),
            htu: BlobRegion::Eu.blob_url(BlobMethod::Get),
            iat: UnixTime(1_900_000_001),
            grant_hash: grant_token_hash(&grant_token),
        };
        let proof_token = client.sign_blob_proof(&proof_claims).unwrap();
        let verified_proof = verify_blob_proof(&proof_token, &client.jwk_thumbprint()).unwrap();
        assert_eq!(verified_proof, proof_claims);
        assert_eq!(
            verify_blob_proof(&proof_token, &other.jwk_thumbprint()).unwrap_err(),
            JoseError::InvalidKey
        );

        let ws = WorkspaceId(uuid::Uuid::from_u128(2));
        let gc_claims = GcTicketClaims {
            iss: String::from(BlobRegion::Eu.auth_origin()),
            aud: String::from(BlobRegion::Eu.gc_ticket_audience()),
            region: BlobRegion::Eu,
            tenant_id: TenantId(uuid::Uuid::from_u128(1)),
            workspace_id: ws,
            storage_key: format!("workspaces/{}/blobs/{}", ws.0, "a".repeat(64)),
            pending_delete_at: UnixTime(1_900_000_000),
            iat: UnixTime(1_900_000_000),
            exp: UnixTime(1_900_000_300),
        };
        let gc_token = issuer.sign_gc_ticket(&gc_claims).unwrap();
        let (gc_kid, verified_gc) = verify_gc_ticket(&gc_token, &[issuer.public_key()]).unwrap();
        assert_eq!(gc_kid, "eu-grant-k1");
        assert_eq!(verified_gc, gc_claims);
        assert_eq!(
            verify_gc_ticket(&gc_token, &[other.public_key()]).unwrap_err(),
            JoseError::BadSignature
        );
        // Grant token MUST NOT verify as a GC ticket (`typ` separation).
        assert_eq!(
            verify_gc_ticket(&grant_token, &[issuer.public_key()]).unwrap_err(),
            JoseError::UnsupportedType
        );
    }

    #[test]
    fn workspace_keys_and_mks1_stream_opener_authenticate_chunks_incrementally() {
        let root = SecretBytes::random(&OsRandom, 32).unwrap();
        let tenant = TenantId(uuid::Uuid::from_u128(1));
        let ws = WorkspaceId(uuid::Uuid::from_u128(2));
        let ws_keys =
            WorkspaceBlobKeys::derive_from_regional_root(HomeRegion::Eu, tenant, ws, &root)
                .unwrap();

        let dek = SecretBytes::random(&OsRandom, DEK_LEN).unwrap();
        let salt: [u8; 32] = crate::random_array(&OsRandom).unwrap();
        let ctx = BlobEnvelopeContext {
            region: HomeRegion::Eu,
            tenant_id: tenant,
            workspace_id: ws,
            object_id: ObjectId(uuid::Uuid::from_u128(3)),
            object_version: 1,
            purpose: BlobPurpose::Original,
            schema_ver: MKS1_SCHEMA_VER,
            dek_id: DekId(uuid::Uuid::from_u128(4)),
        };

        let plaintext = b"Arabic+English MKS1 streaming payload 0123456789abcdef";
        let sealed = seal_standard_envelope(&dek, salt, &ctx, plaintext, 16).unwrap();
        assert_eq!(
            mks1_exact_wire_len(&ctx, plaintext.len() as u64, 16).unwrap(),
            sealed.len() as u64
        );

        // Streaming sealer produces byte-for-byte identical MKS1 output to one-shot sealer.
        let mut sealer =
            Mks1StreamSealer::new(&dek, salt, &ctx, plaintext.len() as u64, 16).unwrap();
        let mut streamed_sealed = sealer.take_header_bytes().unwrap();
        for chunk in plaintext.chunks(16) {
            streamed_sealed.extend_from_slice(&sealer.seal_next_chunk(chunk).unwrap());
        }
        sealer.finish().unwrap();
        assert_eq!(streamed_sealed, sealed);

        // Empty plaintext streaming sealer matches one-shot empty MKS1 envelope.
        let empty_one_shot = seal_standard_envelope(&dek, salt, &ctx, b"", 16).unwrap();
        assert_eq!(
            mks1_exact_wire_len(&ctx, 0, 16).unwrap(),
            empty_one_shot.len() as u64
        );
        let mut empty_sealer = Mks1StreamSealer::new(&dek, salt, &ctx, 0, 16).unwrap();
        let mut empty_streamed = empty_sealer.take_header_bytes().unwrap();
        empty_streamed.extend_from_slice(&empty_sealer.seal_next_chunk(b"").unwrap());
        empty_sealer.finish().unwrap();
        assert_eq!(empty_streamed, empty_one_shot);
        let mac = ws_keys.compute_storage_mac(&sealed);
        let obj_key = workspace_blob_object_key(ws, &mac);
        assert_eq!(obj_key, ws_keys.storage_object_key(&mac));
        assert!(obj_key.starts_with(&format!("workspaces/{}/blobs/", ws.0)));

        let staged =
            derive_staged_part_key(&ws_keys, BlobRegion::Eu, "up-1", 0, &[7u8; 16]).unwrap();
        assert!(staged.starts_with(&format!("workspaces/{}/staged/", ws.0)));

        // Stream in odd 11-byte slices across CBOR boundaries and verify full plaintext.
        let mut opener = Mks1StreamOpener::new(&dek, ctx, Some(salt)).unwrap();
        let mut out = Vec::new();
        for piece in sealed.chunks(11) {
            opener
                .push::<()>(piece, |pt| {
                    out.extend_from_slice(pt);
                    Ok(())
                })
                .unwrap()
                .unwrap();
        }
        let summary = opener.finish().unwrap();
        assert_eq!(summary.total_len, plaintext.len() as u64);
        assert_eq!(out, plaintext);

        // Tampering any byte fails closed.
        let mut bad = sealed.clone();
        let last = bad.len() - 1;
        bad[last] ^= 0x01;
        let mut bad_opener = Mks1StreamOpener::new(&dek, ctx, Some(salt)).unwrap();
        assert!(bad_opener.push::<()>(&bad, |_| Ok(())).is_err());
    }
}
