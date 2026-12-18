//! Public-key verification primitives for Maktab Sign (S08-02).
//!
//! Verification only: this module never holds or derives private keys. Signing keys stay
//! in external HSM or CSC custody. Only ECDSA P-256 with SHA-256 is accepted; RSA (PKCS#1
//! v1.5 and PSS) and every other algorithm report [`SignatureCheck::Unsupported`] and are
//! never treated as valid.

use core::fmt;
use p256::ecdsa::signature::hazmat::PrehashVerifier;
use p256::ecdsa::signature::MultipartVerifier;
use p256::ecdsa::{Signature, VerifyingKey};
use sha2::{Digest, Sha256};

/// DER prefix of a P-256 `SubjectPublicKeyInfo` holding an uncompressed point.
const P256_SPKI_UNCOMPRESSED: [u8; 26] = [
    0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06, 0x08, 0x2a,
    0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00,
];
/// DER prefix of a P-256 `SubjectPublicKeyInfo` holding a compressed point.
const P256_SPKI_COMPRESSED: [u8; 26] = [
    0x30, 0x39, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06, 0x08, 0x2a,
    0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07, 0x03, 0x22, 0x00,
];
/// Upper bound on a DER ECDSA P-256 signature (two 33-byte INTEGERs plus headers).
const MAX_P256_DER_SIGNATURE: usize = 72;

/// A SHA-256 digest.
#[derive(Clone, Copy, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Digest32(pub [u8; 32]);

impl Digest32 {
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    pub fn of(data: &[u8]) -> Self {
        sha256_slices(&[data])
    }
}

impl AsRef<[u8]> for Digest32 {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

/// Digests identify evidence; Debug prints only a short prefix for correlation in tests.
impl fmt::Debug for Digest32 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Digest32({:02x}{:02x}..)", self.0[0], self.0[1])
    }
}

/// SHA-256 over the concatenation of `parts`, such as the two signed PDF slices.
pub fn sha256_slices(parts: &[&[u8]]) -> Digest32 {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update(part);
    }
    Digest32(hasher.finalize().into())
}

/// Public key algorithm of a certificate or a raw SEC1 point.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PublicKeyAlgorithm {
    EcdsaP256Sha256,
    /// RSA, other curves and anything unrecognized. Never verified.
    Unsupported,
}

/// Outcome of one public signature check.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SignatureCheck {
    Valid,
    Invalid,
    Unsupported,
}

impl SignatureCheck {
    pub const fn is_valid(self) -> bool {
        matches!(self, Self::Valid)
    }
}

/// Classify `spki_or_sec1`: a DER `SubjectPublicKeyInfo` or a bare SEC1 point.
pub fn public_key_algorithm(spki_or_sec1: &[u8]) -> PublicKeyAlgorithm {
    match sec1_point(spki_or_sec1) {
        Some(point) if VerifyingKey::from_sec1_bytes(point).is_ok() => {
            PublicKeyAlgorithm::EcdsaP256Sha256
        }
        _ => PublicKeyAlgorithm::Unsupported,
    }
}

fn sec1_point(spki_or_sec1: &[u8]) -> Option<&[u8]> {
    match spki_or_sec1.first()? {
        0x30 => {
            let (prefix, expected_point) = match spki_or_sec1.get(1)? {
                0x59 => (&P256_SPKI_UNCOMPRESSED, 65),
                0x39 => (&P256_SPKI_COMPRESSED, 33),
                _ => return None,
            };
            let point = spki_or_sec1.strip_prefix(prefix.as_slice())?;
            (point.len() == expected_point).then_some(point)
        }
        0x04 if spki_or_sec1.len() == 65 => Some(spki_or_sec1),
        0x02 | 0x03 if spki_or_sec1.len() == 33 => Some(spki_or_sec1),
        _ => None,
    }
}

fn key_and_signature(
    spki_or_sec1: &[u8],
    der_sig: &[u8],
) -> Result<(VerifyingKey, Signature), SignatureCheck> {
    let point = sec1_point(spki_or_sec1).ok_or(SignatureCheck::Unsupported)?;
    let key = VerifyingKey::from_sec1_bytes(point).map_err(|_| SignatureCheck::Invalid)?;
    if der_sig.len() > MAX_P256_DER_SIGNATURE {
        return Err(SignatureCheck::Invalid);
    }
    let signature = Signature::from_der(der_sig).map_err(|_| SignatureCheck::Invalid)?;
    // Accept only the canonical DER spelling of (r, s), so the verified octets are unique.
    if signature.to_der().as_bytes() != der_sig {
        return Err(SignatureCheck::Invalid);
    }
    Ok((key, signature))
}

/// Verify a DER ECDSA P-256 signature over SHA-256(`message`).
pub fn verify_p256_sha256_der(
    spki_or_sec1: &[u8],
    message: &[u8],
    der_sig: &[u8],
) -> SignatureCheck {
    verify_p256_sha256_der_parts(spki_or_sec1, &[message], der_sig)
}

/// Verify a DER ECDSA P-256 signature over SHA-256 of the concatenated `parts`.
pub fn verify_p256_sha256_der_parts(
    spki_or_sec1: &[u8],
    parts: &[&[u8]],
    der_sig: &[u8],
) -> SignatureCheck {
    match key_and_signature(spki_or_sec1, der_sig) {
        Ok((key, signature)) => match key.multipart_verify(parts, &signature) {
            Ok(()) => SignatureCheck::Valid,
            Err(_) => SignatureCheck::Invalid,
        },
        Err(check) => check,
    }
}

/// Verify a DER ECDSA P-256 signature over an already computed SHA-256 `prehash`, as
/// returned by a prehash-capable remote custodian.
pub fn verify_p256_prehash_der(
    spki_or_sec1: &[u8],
    prehash: &Digest32,
    der_sig: &[u8],
) -> SignatureCheck {
    match key_and_signature(spki_or_sec1, der_sig) {
        Ok((key, signature)) => match key.verify_prehash(prehash.as_bytes(), &signature) {
            Ok(()) => SignatureCheck::Valid,
            Err(_) => SignatureCheck::Invalid,
        },
        Err(check) => check,
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use crate::{OsRandom, SecureRandom};
    use p256::ecdsa::signature::hazmat::PrehashSigner;
    use p256::ecdsa::signature::Signer;
    use p256::ecdsa::SigningKey;

    fn signing_key() -> SigningKey {
        loop {
            let candidate = OsRandom.generate(32).unwrap();
            if let Ok(key) = SigningKey::from_slice(&candidate) {
                return key;
            }
        }
    }

    fn spki(key: &SigningKey) -> Vec<u8> {
        let point = key.verifying_key().to_sec1_point(false);
        let mut out = P256_SPKI_UNCOMPRESSED.to_vec();
        out.extend_from_slice(point.as_bytes());
        out
    }

    #[test]
    fn sha256_slices_matches_concatenation() {
        let joined = sha256_slices(&[b"abc", b"def"]);
        assert_eq!(joined, Digest32::of(b"abcdef"));
        assert_eq!(
            Digest32::of(b"abc").0[..4],
            [0xba, 0x78, 0x16, 0xbf],
            "FIPS 180-2 abc vector"
        );
    }

    #[test]
    fn p256_signatures_verify_by_message_prehash_and_parts() {
        let key = signing_key();
        let spki = spki(&key);
        let point = key.verifying_key().to_sec1_point(false);
        let signature: Signature = key.sign(b"slice-onetwo");
        let der = signature.to_der().as_bytes().to_vec();
        assert_eq!(
            public_key_algorithm(&spki),
            PublicKeyAlgorithm::EcdsaP256Sha256
        );
        assert_eq!(
            verify_p256_sha256_der(&spki, b"slice-onetwo", &der),
            SignatureCheck::Valid
        );
        assert_eq!(
            verify_p256_sha256_der(point.as_bytes(), b"slice-onetwo", &der),
            SignatureCheck::Valid
        );
        assert_eq!(
            verify_p256_sha256_der_parts(&spki, &[b"slice-", b"one", b"two"], &der),
            SignatureCheck::Valid
        );
        assert_eq!(
            verify_p256_sha256_der(&spki, b"slice-onethree", &der),
            SignatureCheck::Invalid
        );
        let prehash = Digest32::of(b"signed attributes");
        let remote: Signature = key.sign_prehash(prehash.as_bytes()).unwrap();
        let remote = remote.to_der().as_bytes().to_vec();
        assert!(verify_p256_prehash_der(&spki, &prehash, &remote).is_valid());
        let double = Digest32::of(prehash.as_bytes());
        assert_eq!(
            verify_p256_prehash_der(&spki, &double, &remote),
            SignatureCheck::Invalid
        );
        let mut altered = remote.clone();
        let last = altered.len() - 1;
        altered[last] ^= 1;
        assert_eq!(
            verify_p256_prehash_der(&spki, &prehash, &altered),
            SignatureCheck::Invalid
        );
        let mut padded = remote;
        padded.push(0);
        assert_eq!(
            verify_p256_prehash_der(&spki, &prehash, &padded),
            SignatureCheck::Invalid
        );
    }

    #[test]
    fn rsa_and_unknown_keys_are_unsupported_never_valid() {
        // SubjectPublicKeyInfo prefix for rsaEncryption with a truncated modulus.
        let rsa_spki = [
            0x30, 0x0d, 0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01, 0x05,
            0x00,
        ];
        assert_eq!(
            public_key_algorithm(&rsa_spki),
            PublicKeyAlgorithm::Unsupported
        );
        assert_eq!(
            verify_p256_sha256_der(&rsa_spki, b"message", &[0x30, 0x00]),
            SignatureCheck::Unsupported
        );
        assert_eq!(public_key_algorithm(&[]), PublicKeyAlgorithm::Unsupported);
    }
}
