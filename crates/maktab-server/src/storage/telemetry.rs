//! Redacted storage diagnostics.
//!
//! Events carry a static name, allowlisted outcome and reason codes, a coarse size bucket,
//! a duration and opaque correlation IDs only. Keys, wrapped keys, salts, blob names, key
//! references, headers, capabilities and plaintext never reach a field.

use maktab_protocol::objects::{size_bucket, StorageOutcome, StorageReason};
use maktab_protocol::{
    ActorId, HomeRegion, ObjectId, OperationId, RequestId, TenantId, WorkspaceId,
};

/// Opaque correlation scope of one storage operation.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Trace {
    pub region: HomeRegion,
    pub tenant: Option<TenantId>,
    pub workspace: Option<WorkspaceId>,
    pub object: Option<ObjectId>,
    pub actor: Option<ActorId>,
    pub request_id: Option<RequestId>,
    pub op_id: Option<OperationId>,
}

macro_rules! storage_event {
    ($name:literal, $trace:expr, $outcome:expr, $reason:expr $(, $field:ident = $value:expr)*) => {
        tracing::info!(
            name: $name,
            outcome = $outcome.as_str(),
            reason = $reason.as_str(),
            region = $trace.region.as_str(),
            tenant_id = $trace.tenant.map(|id| id.0.as_u128()),
            workspace_id = $trace.workspace.map(|id| id.0.as_u128()),
            doc_id = $trace.object.map(|id| id.0.as_u128()),
            actor_id = $trace.actor.map(|id| id.0.as_u128()),
            request_id = $trace.request_id.map(|id| id.0.as_u128()),
            op_id = $trace.op_id.map(|id| id.0.as_u128())
            $(, $field = $value)*
        )
    };
}

pub(crate) fn authorize(trace: &Trace, outcome: StorageOutcome, reason: StorageReason) {
    storage_event!("storage.authorize", trace, outcome, reason);
}

pub(crate) fn kms_unwrap(
    trace: &Trace,
    outcome: StorageOutcome,
    reason: StorageReason,
    duration_ms: u64,
) {
    storage_event!(
        "kms.unwrap",
        trace,
        outcome,
        reason,
        duration_ms = duration_ms
    );
}

pub(crate) fn envelope_open(
    trace: &Trace,
    outcome: StorageOutcome,
    reason: StorageReason,
    bytes: u64,
    duration_ms: u64,
) {
    storage_event!(
        "envelope.open",
        trace,
        outcome,
        reason,
        size_bucket = size_bucket(bytes),
        duration_ms = duration_ms
    );
}

pub(crate) fn envelope_seal(
    trace: &Trace,
    outcome: StorageOutcome,
    reason: StorageReason,
    bytes: u64,
    duration_ms: u64,
) {
    storage_event!(
        "envelope.seal",
        trace,
        outcome,
        reason,
        size_bucket = size_bucket(bytes),
        duration_ms = duration_ms
    );
}

/// Ciphertext fetch or store that involves no server key (Vault and blob failures).
pub(crate) fn blob_transfer(
    trace: &Trace,
    outcome: StorageOutcome,
    reason: StorageReason,
    bytes: u64,
    duration_ms: u64,
) {
    storage_event!(
        "storage.blob",
        trace,
        outcome,
        reason,
        size_bucket = size_bucket(bytes),
        duration_ms = duration_ms
    );
}

pub(crate) fn rotation_commit(
    trace: &Trace,
    outcome: StorageOutcome,
    reason: StorageReason,
    duration_ms: u64,
) {
    storage_event!(
        "rotation.commit",
        trace,
        outcome,
        reason,
        duration_ms = duration_ms
    );
}
