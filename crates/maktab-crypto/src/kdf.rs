//! HKDF-SHA256 (RFC 5869) and separated storage key derivations.
//!
//! The blob-address key is derived from its own regional root secret. It is never derived
//! from, or usable as, a workspace data-encryption key, a session key, a signing key or an
//! audit key.

use crate::secret::MIN_ROOT_SECRET_BYTES;
use crate::wire::Encoder;
use crate::{CryptoError, SecretBytes};
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use maktab_protocol::{HomeRegion, TenantId, WorkspaceId};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

/// 32-byte key held in zeroizing memory.
pub type DataKey = Zeroizing<[u8; 32]>;

const ADDRESS_KEY_LABEL: &str = "maktab.blob.address.v1";

/// HKDF-SHA256 extract-and-expand into `okm` (at most 8160 bytes).
pub fn hkdf_sha256(
    ikm: &[u8],
    salt: &[u8],
    info: &[u8],
    okm: &mut [u8],
) -> Result<(), CryptoError> {
    Hkdf::<Sha256>::new(Some(salt), ikm)
        .expand(info, okm)
        .map_err(|_| CryptoError::InvalidKey)
}

/// Per-workspace blob-address key:
/// `HKDF(root, info = CBOR(["maktab.blob.address.v1", region, tenant_id, workspace_id]))`.
pub fn workspace_address_key(
    root: &SecretBytes,
    region: HomeRegion,
    tenant: TenantId,
    workspace: WorkspaceId,
) -> Result<DataKey, CryptoError> {
    if root.len() < MIN_ROOT_SECRET_BYTES {
        return Err(CryptoError::InvalidKey);
    }
    let mut info = Encoder::new();
    info.array(4)
        .text(ADDRESS_KEY_LABEL)
        .text(region.as_str())
        .bytes(tenant.0.as_bytes())
        .bytes(workspace.0.as_bytes());
    let mut key = Zeroizing::new([0u8; 32]);
    hkdf_sha256(root.expose(), &[], &info.finish(), key.as_mut_slice())?;
    Ok(key)
}

/// Keyed digest of a rate-limit source identifier (an address, a subject or a device):
/// `HMAC-SHA256(key, len(label) || label || identifier)`. Raw identifiers are never
/// stored or logged, and rotating the key unlinks old digests.
pub fn source_digest(key: &[u8; 32], label: &str, identifier: &[u8]) -> [u8; 32] {
    let mut mac =
        <Hmac<Sha256> as Mac>::new_from_slice(key).expect("HMAC-SHA256 accepts keys of any length");
    mac.update(&(label.len() as u64).to_be_bytes());
    mac.update(label.as_bytes());
    mac.update(identifier);
    mac.finalize().into_bytes().into()
}

/// Opaque storage name: `HMAC-SHA256(workspace_address_key, SHA-256(sealed_bytes))`.
/// Names are not comparable across workspaces, so there is no global equality oracle.
pub fn blob_name(address_key: &[u8; 32], sealed: &[u8]) -> [u8; 32] {
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(address_key)
        .expect("HMAC-SHA256 accepts keys of any length");
    mac.update(&Sha256::digest(sealed));
    mac.finalize().into_bytes().into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn unhex(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|at| u8::from_str_radix(&text[at..at + 2], 16).unwrap())
            .collect()
    }

    /// RFC 5869 Appendix A.1 and A.3.
    #[test]
    fn hkdf_matches_rfc5869_vectors() {
        let mut okm = [0u8; 42];
        hkdf_sha256(
            &[0x0b; 22],
            &unhex("000102030405060708090a0b0c"),
            &unhex("f0f1f2f3f4f5f6f7f8f9"),
            &mut okm,
        )
        .unwrap();
        assert_eq!(
            okm.to_vec(),
            unhex(
                "3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf34007208d5b887185865"
            )
        );
        let mut okm = [0u8; 42];
        hkdf_sha256(&[0x0b; 22], &[], &[], &mut okm).unwrap();
        assert_eq!(
            okm.to_vec(),
            unhex(
                "8da4e775a563c18f715f802a063c5a31b8a11f5c5ee1879ec3454e5f3c738d2d9d201395faa4b61a96c8"
            )
        );
        let mut too_long = vec![0u8; 255 * 32 + 1];
        assert!(hkdf_sha256(&[1; 32], &[], &[], &mut too_long).is_err());
    }

    #[test]
    fn blob_names_are_scoped_to_region_tenant_and_workspace() {
        let root = SecretBytes::from_slice(&[7; 32]);
        let tenant = TenantId(Uuid::from_u128(1));
        let workspace = WorkspaceId(Uuid::from_u128(2));
        let key = workspace_address_key(&root, HomeRegion::MeKsa, tenant, workspace).unwrap();
        let again = workspace_address_key(&root, HomeRegion::MeKsa, tenant, workspace).unwrap();
        assert_eq!(*key, *again);
        let sealed = b"identical sealed bytes";
        let name = blob_name(&key, sealed);
        assert_eq!(name, blob_name(&again, sealed));
        assert_ne!(name, blob_name(&key, b"identical sealed bytez"));
        for other in [
            workspace_address_key(&root, HomeRegion::Eu, tenant, workspace).unwrap(),
            workspace_address_key(
                &root,
                HomeRegion::MeKsa,
                TenantId(Uuid::from_u128(3)),
                workspace,
            )
            .unwrap(),
            workspace_address_key(
                &root,
                HomeRegion::MeKsa,
                tenant,
                WorkspaceId(Uuid::from_u128(4)),
            )
            .unwrap(),
            workspace_address_key(
                &SecretBytes::from_slice(&[8; 32]),
                HomeRegion::MeKsa,
                tenant,
                workspace,
            )
            .unwrap(),
        ] {
            assert_ne!(
                name,
                blob_name(&other, sealed),
                "no cross-scope equality oracle"
            );
        }
        assert!(workspace_address_key(
            &SecretBytes::from_slice(&[7; 16]),
            HomeRegion::MeKsa,
            tenant,
            workspace
        )
        .is_err());
    }
}
