//! Hash-chained audit records and signed checkpoints (S04-05).
//!
//! A record is an allowlisted tuple of opaque identifiers and codes. It has no free-text
//! field, so file content, names, addresses and identity secrets cannot enter the chain.

use crate::objects::coded;
use crate::{HomeRegion, OperationId, TenantId};
use alloc::string::String;
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Domain separator of the record hash.
pub const AUDIT_DOMAIN: &str = "maktab.audit.v1";
/// Domain separator of the signed checkpoint tuple.
pub const CHECKPOINT_DOMAIN: &str = "maktab.audit.checkpoint.v1";
/// Predecessor hash of the first record of a chain.
pub const GENESIS_HASH: [u8; 32] = [0; 32];
/// Policy version authenticated in every record written by this build.
pub const AUDIT_POLICY_VER: u32 = 1;
/// A checkpoint is signed at least this often, even when the chain is idle.
pub const CHECKPOINT_INTERVAL_SECS: u64 = 60;
/// A checkpoint is signed after at most this many unanchored records.
pub const CHECKPOINT_MAX_RECORDS: u64 = 1_000;
/// Sensitive writes freeze when the newest checkpoint is older than this.
pub const CHECKPOINT_STALE_SECS: u64 = 120;
/// Segments and predecessor anchors are retained at least this long in the region.
pub const RETENTION_SECS: u64 = 365 * 24 * 60 * 60;
/// Reserved partition for events that happen before a tenant is known.
pub const PRE_AUTH_TENANT: TenantId = TenantId(Uuid::nil());

coded! {
    /// Allowlisted audit event codes.
    AuditEventCode {
        Login = "login",
        LoginDenied = "login_denied",
        StepUp = "step_up",
        Binding = "binding",
        Membership = "membership",
        Revocation = "revocation",
        AclChange = "acl_change",
        UploadPublished = "upload_published",
        UploadRejected = "upload_rejected",
        UploadExpired = "upload_expired",
        Access = "access",
        AccessDenied = "access_denied",
        AuditRead = "audit_read",
        KeyRotation = "key_rotation",
        Recovery = "recovery",
        Export = "export",
        SignHandoff = "sign_handoff",
    }
}

coded! {
    AuditOutcome {
        Success = "success",
        Denied = "denied",
        Failed = "failed",
    }
}

/// Head of one regional tenant chain.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AuditHead {
    pub seq: u64,
    pub hash: [u8; 32],
}

impl AuditHead {
    /// Head of a chain with no records.
    pub const GENESIS: Self = Self {
        seq: 0,
        hash: GENESIS_HASH,
    };
}

/// One audit record. Sequence numbers start at 1 and have no gaps.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AuditRecord {
    pub region: HomeRegion,
    pub tenant: TenantId,
    pub seq: u64,
    pub prev_hash: [u8; 32],
    /// UTC milliseconds since the Unix epoch.
    pub time_ms: u64,
    /// Opaque actor, or nil when unknown.
    pub actor_id: Uuid,
    pub event: AuditEventCode,
    /// Opaque target (object, upload, session or key), or nil.
    pub target_id: Uuid,
    pub outcome: AuditOutcome,
    pub policy_ver: u32,
    pub op_id: OperationId,
}

/// What a caller supplies. The chain assigns region, sequence, predecessor and time.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AuditEntryInput {
    pub tenant: TenantId,
    pub actor_id: Uuid,
    pub event: AuditEventCode,
    pub target_id: Uuid,
    pub outcome: AuditOutcome,
    pub op_id: OperationId,
}

impl AuditEntryInput {
    /// Deduplication key of one logical event: a retry appends nothing new.
    pub fn dedup_key(&self) -> (OperationId, AuditEventCode, Uuid) {
        (self.op_id, self.event, self.target_id)
    }
}

/// Signed head tuple of one chain.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Checkpoint {
    pub region: HomeRegion,
    pub tenant: TenantId,
    pub seq: u64,
    pub hash: [u8; 32],
    /// UTC milliseconds since the Unix epoch.
    pub at_ms: u64,
    /// Identifier of the signing key in the retained key history.
    pub kid: String,
    /// Ed25519 signature over the deterministic checkpoint bytes.
    pub signature: Vec<u8>,
}

coded! {
    /// What an independent verification found.
    AuditFinding {
        /// A record does not hash to its stored hash.
        Edited = "edited",
        /// A sequence number is missing.
        Gap = "gap",
        /// A record does not link to its predecessor.
        Reordered = "reordered",
        /// Two records claim the same sequence number.
        Fork = "fork",
        /// The stored head does not match the last record.
        HeadMismatch = "head_mismatch",
        /// An anchored record is missing or differs from its checkpoint.
        AnchorMismatch = "anchor_mismatch",
        /// The chain is shorter than an archived checkpoint.
        SuffixLost = "suffix_lost",
        /// A checkpoint signature is invalid.
        BadSignature = "bad_signature",
        /// A checkpoint names a key that is unknown or was not valid at that time.
        StaleSigner = "stale_signer",
        /// Checkpoints are further apart than the heartbeat allows.
        MissingHeartbeat = "missing_heartbeat",
        /// The stored checkpoints differ from the write-once archive.
        ArchiveMismatch = "archive_mismatch",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_round_trip_and_inputs_deduplicate_per_logical_event() {
        for code in AuditEventCode::all() {
            assert_eq!(AuditEventCode::from_code(code.as_str()), Some(*code));
            assert!(code
                .as_str()
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte == b'_'));
        }
        assert_eq!(AuditEventCode::from_code("Login"), None);
        let input = AuditEntryInput {
            tenant: TenantId(Uuid::from_u128(1)),
            actor_id: Uuid::from_u128(2),
            event: AuditEventCode::Access,
            target_id: Uuid::from_u128(3),
            outcome: AuditOutcome::Success,
            op_id: OperationId(Uuid::from_u128(4)),
        };
        let retry = AuditEntryInput {
            outcome: AuditOutcome::Failed,
            ..input
        };
        assert_eq!(input.dedup_key(), retry.dedup_key());
        let other = AuditEntryInput {
            event: AuditEventCode::AccessDenied,
            ..input
        };
        assert_ne!(input.dedup_key(), other.dedup_key());
        assert_eq!(AuditHead::GENESIS.seq, 0);
        assert_eq!(PRE_AUTH_TENANT.0, Uuid::nil());
    }
}
