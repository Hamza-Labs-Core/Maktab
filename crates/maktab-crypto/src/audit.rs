//! Audit chain hashing and Ed25519 checkpoint signatures (S04-05).
//!
//! A record hash is `SHA-256` over a deterministic CBOR array
//! `["maktab.audit.v1", region, tenant, seq, prev32, time_ms, actor_id, event_code,
//! target_id, outcome, policy_ver, op_id]`. Integers use the shortest head, there are no
//! floats or maps, identifiers are 16 opaque bytes and codes are fixed ASCII strings, so
//! one record has exactly one encoding. The first record links to 32 zero bytes.
//!
//! A checkpoint signs `[domain, region, tenant, seq, hash, at_ms]` with a dedicated
//! Ed25519 key (RFC 8032, via `ed25519-dalek`). Verification is strict: non-canonical
//! signatures and small-order keys are refused.

use crate::secret::sha256;
use crate::wire::Encoder;
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use maktab_protocol::audit::{AuditRecord, AUDIT_DOMAIN, CHECKPOINT_DOMAIN};
use maktab_protocol::{HomeRegion, TenantId};

pub const PUBLIC_KEY_BYTES: usize = 32;
pub const SIGNATURE_BYTES: usize = 64;

/// Deterministic CBOR of one audit record.
pub fn entry_bytes(record: &AuditRecord) -> Vec<u8> {
    let mut encoder = Encoder::new();
    encoder
        .array(12)
        .text(AUDIT_DOMAIN)
        .text(record.region.as_str())
        .bytes(record.tenant.0.as_bytes())
        .uint(record.seq)
        .bytes(&record.prev_hash)
        .uint(record.time_ms)
        .bytes(record.actor_id.as_bytes())
        .text(record.event.as_str())
        .bytes(record.target_id.as_bytes())
        .text(record.outcome.as_str())
        .uint(u64::from(record.policy_ver))
        .bytes(record.op_id.0.as_bytes());
    encoder.finish()
}

/// Hash of one audit record. It becomes `prev_hash` of the next record.
pub fn entry_hash(record: &AuditRecord) -> [u8; 32] {
    sha256(&entry_bytes(record))
}

/// Deterministic CBOR of the head tuple a checkpoint signs.
pub fn checkpoint_bytes(
    region: HomeRegion,
    tenant: TenantId,
    seq: u64,
    hash: &[u8; 32],
    at_ms: u64,
) -> Vec<u8> {
    let mut encoder = Encoder::new();
    encoder
        .array(6)
        .text(CHECKPOINT_DOMAIN)
        .text(region.as_str())
        .bytes(tenant.0.as_bytes())
        .uint(seq)
        .bytes(hash)
        .uint(at_ms);
    encoder.finish()
}

/// Dedicated checkpoint signing key. The seed is zeroized on drop and never printed.
/// Production keys live in a regional HSM behind the server's signer trait; this type
/// backs local development and tests.
pub struct CheckpointKey(SigningKey);

impl CheckpointKey {
    pub fn from_seed(seed: &[u8; 32]) -> Self {
        Self(SigningKey::from_bytes(seed))
    }

    pub fn public_key(&self) -> [u8; PUBLIC_KEY_BYTES] {
        self.0.verifying_key().to_bytes()
    }

    pub fn sign(&self, message: &[u8]) -> [u8; SIGNATURE_BYTES] {
        self.0.sign(message).to_bytes()
    }
}

impl core::fmt::Debug for CheckpointKey {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("CheckpointKey(..)")
    }
}

/// Strictly verify an Ed25519 checkpoint signature. Malformed keys and signatures are
/// simply invalid.
pub fn verify_checkpoint(
    public_key: &[u8; PUBLIC_KEY_BYTES],
    message: &[u8],
    signature: &[u8],
) -> bool {
    let Ok(key) = VerifyingKey::from_bytes(public_key) else {
        return false;
    };
    let Ok(signature) = <[u8; SIGNATURE_BYTES]>::try_from(signature) else {
        return false;
    };
    key.verify_strict(message, &Signature::from_bytes(&signature))
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use maktab_protocol::audit::{AuditEventCode, AuditOutcome, GENESIS_HASH};
    use maktab_protocol::OperationId;
    use uuid::Uuid;

    fn unhex(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|index| u8::from_str_radix(&text[index..index + 2], 16).unwrap())
            .collect()
    }

    fn first() -> AuditRecord {
        AuditRecord {
            region: HomeRegion::MeKsa,
            tenant: TenantId(Uuid::from_u128(0x11)),
            seq: 1,
            prev_hash: GENESIS_HASH,
            time_ms: 1_800_000_000_000,
            actor_id: Uuid::from_u128(0x22),
            event: AuditEventCode::UploadPublished,
            target_id: Uuid::from_u128(0x33),
            outcome: AuditOutcome::Success,
            policy_ver: 1,
            op_id: OperationId(Uuid::from_u128(0x44)),
        }
    }

    // Vectors come from an independent encoder (Python `hashlib`), not from this crate.
    #[test]
    fn record_encoding_and_hash_match_independent_vectors() {
        let record = first();
        assert_eq!(
            entry_bytes(&record),
            unhex(concat!(
                "8c6f6d616b7461622e61756469742e7631666d652d6b7361500000000000000000000000",
                "00000000110158200000000000000000000000000000000000000000000000000000000000",
                "0000001b000001a3185c500050000000000000000000000000000000227075706c6f6164",
                "5f7075626c69736865645000000000000000000000000000000033677375636365737301",
                "5000000000000000000000000000000044"
            ))
        );
        let hash = entry_hash(&record);
        assert_eq!(
            hash.to_vec(),
            unhex("7011c8d24e5c2f0a21558d7550a97dff21dc56bac028d545881729a7b552ffb4")
        );
        let second = AuditRecord {
            seq: 2,
            prev_hash: hash,
            time_ms: 1_800_000_000_250,
            actor_id: Uuid::nil(),
            event: AuditEventCode::AccessDenied,
            outcome: AuditOutcome::Denied,
            op_id: OperationId(Uuid::from_u128(0x45)),
            ..record
        };
        let second_hash = entry_hash(&second);
        assert_eq!(
            second_hash.to_vec(),
            unhex("01ace37da0d48d6a64ba402df9ff7e26dd9c156295f62252329ff0930c99b0e4")
        );
        assert_eq!(
            checkpoint_bytes(
                HomeRegion::MeKsa,
                record.tenant,
                2,
                &second_hash,
                1_800_000_060_000
            ),
            unhex(concat!(
                "86781a6d616b7461622e61756469742e636865636b706f696e742e7631666d652d6b7361",
                "500000000000000000000000000000001102582001ace37da0d48d6a64ba402df9ff7e26",
                "dd9c156295f62252329ff0930c99b0e41b000001a3185d3a60"
            ))
        );
    }

    #[test]
    fn every_field_changes_the_hash() {
        let record = first();
        let base = entry_hash(&record);
        let variants = [
            AuditRecord {
                region: HomeRegion::Eu,
                ..record
            },
            AuditRecord {
                tenant: TenantId(Uuid::from_u128(0x12)),
                ..record
            },
            AuditRecord { seq: 2, ..record },
            AuditRecord {
                prev_hash: [1; 32],
                ..record
            },
            AuditRecord {
                time_ms: record.time_ms + 1,
                ..record
            },
            AuditRecord {
                actor_id: Uuid::nil(),
                ..record
            },
            AuditRecord {
                event: AuditEventCode::UploadRejected,
                ..record
            },
            AuditRecord {
                target_id: Uuid::nil(),
                ..record
            },
            AuditRecord {
                outcome: AuditOutcome::Failed,
                ..record
            },
            AuditRecord {
                policy_ver: 2,
                ..record
            },
            AuditRecord {
                op_id: OperationId(Uuid::nil()),
                ..record
            },
        ];
        for variant in variants {
            assert_ne!(entry_hash(&variant), base);
        }
    }

    // RFC 8032 section 7.1, test 1.
    #[test]
    fn ed25519_matches_rfc_8032() {
        let seed: [u8; 32] =
            unhex("9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60")
                .try_into()
                .unwrap();
        let key = CheckpointKey::from_seed(&seed);
        assert_eq!(
            key.public_key().to_vec(),
            unhex("d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a")
        );
        let signature = key.sign(b"");
        assert_eq!(
            signature.to_vec(),
            unhex(concat!(
                "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e06522490155",
                "5fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b"
            ))
        );
        assert!(verify_checkpoint(&key.public_key(), b"", &signature));
        assert_eq!(format!("{key:?}"), "CheckpointKey(..)");
    }

    #[test]
    fn altered_messages_keys_and_signatures_are_refused() {
        let key = CheckpointKey::from_seed(&crate::random_array(&crate::OsRandom).unwrap());
        let other = CheckpointKey::from_seed(&crate::random_array(&crate::OsRandom).unwrap());
        let message = checkpoint_bytes(
            HomeRegion::MeKsa,
            TenantId(Uuid::from_u128(1)),
            9,
            &[3; 32],
            1_800_000_000_000,
        );
        let signature = key.sign(&message);
        let public = key.public_key();
        assert!(verify_checkpoint(&public, &message, &signature));
        let moved = checkpoint_bytes(
            HomeRegion::MeKsa,
            TenantId(Uuid::from_u128(1)),
            10,
            &[3; 32],
            1_800_000_000_000,
        );
        assert!(!verify_checkpoint(&public, &moved, &signature));
        assert!(!verify_checkpoint(
            &other.public_key(),
            &message,
            &signature
        ));
        let mut flipped = signature;
        flipped[10] ^= 1;
        assert!(!verify_checkpoint(&public, &message, &flipped));
        assert!(!verify_checkpoint(&public, &message, &signature[..63]));
        // The identity point is a small-order key: strict verification refuses it.
        let identity: [u8; 32] = core::array::from_fn(|at| u8::from(at == 0));
        assert!(!verify_checkpoint(&identity, &message, &signature));
    }
}
