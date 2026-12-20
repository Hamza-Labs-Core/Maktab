//! Redacted upload, quota and audit diagnostics.
//!
//! Events carry a static name, allowlisted outcome and reason codes, the engine, a coarse
//! size bucket, a duration and opaque correlation IDs only. File names, bytes, digests,
//! source addresses, scanner output, child stderr and key material never reach a field.

use crate::authz::policy::QuarantineTicket;
use maktab_protocol::objects::size_bucket;
use maktab_protocol::upload::{Engine, UploadOutcome, UploadReason};
use maktab_protocol::{HomeRegion, TenantId};

/// Opaque correlation scope of one upload operation.
#[derive(Clone, Copy, Debug)]
pub(crate) struct UploadTrace {
    pub region: HomeRegion,
    pub tenant: Option<u128>,
    pub workspace: Option<u128>,
    pub object: Option<u128>,
    pub actor: Option<u128>,
    pub request_id: Option<u128>,
    pub op_id: Option<u128>,
}

impl UploadTrace {
    pub(crate) fn ticket(ticket: &QuarantineTicket) -> Self {
        Self {
            region: ticket.region,
            tenant: Some(ticket.tenant.0.as_u128()),
            workspace: Some(ticket.workspace.0.as_u128()),
            object: Some(ticket.object.0.as_u128()),
            actor: Some(ticket.actor.0.as_u128()),
            request_id: Some(ticket.request_id.0.as_u128()),
            op_id: Some(ticket.op_id.0.as_u128()),
        }
    }

    pub(crate) fn tenant(region: HomeRegion, tenant: Option<TenantId>) -> Self {
        Self {
            region,
            tenant: tenant.map(|id| id.0.as_u128()),
            workspace: None,
            object: None,
            actor: None,
            request_id: None,
            op_id: None,
        }
    }
}

macro_rules! upload_event {
    ($name:literal, $trace:expr, $outcome:expr, $reason:expr $(, $field:ident = $value:expr)*) => {
        tracing::info!(
            name: $name,
            outcome = $outcome.as_str(),
            reason = $reason.as_str(),
            region = $trace.region.as_str(),
            tenant_id = $trace.tenant,
            workspace_id = $trace.workspace,
            doc_id = $trace.object,
            actor_id = $trace.actor,
            request_id = $trace.request_id,
            op_id = $trace.op_id
            $(, $field = $value)*
        )
    };
}

pub(crate) fn reserve(
    trace: &UploadTrace,
    outcome: UploadOutcome,
    reason: UploadReason,
    engine: Engine,
    bytes: u64,
) {
    upload_event!(
        "upload.reserve",
        trace,
        outcome,
        reason,
        engine = engine.as_str(),
        size_bucket = size_bucket(bytes)
    );
}

pub(crate) fn receive(
    trace: &UploadTrace,
    outcome: UploadOutcome,
    reason: UploadReason,
    engine: Engine,
    bytes: u64,
    duration_ms: u64,
) {
    upload_event!(
        "upload.receive",
        trace,
        outcome,
        reason,
        engine = engine.as_str(),
        size_bucket = size_bucket(bytes),
        duration_ms = duration_ms
    );
}

pub(crate) fn scan(
    trace: &UploadTrace,
    outcome: UploadOutcome,
    reason: UploadReason,
    engine: Engine,
    bytes: u64,
    duration_ms: u64,
) {
    upload_event!(
        "upload.scan",
        trace,
        outcome,
        reason,
        engine = engine.as_str(),
        size_bucket = size_bucket(bytes),
        duration_ms = duration_ms
    );
}

pub(crate) fn promote(
    trace: &UploadTrace,
    outcome: UploadOutcome,
    reason: UploadReason,
    engine: Engine,
    duration_ms: u64,
) {
    upload_event!(
        "upload.promote",
        trace,
        outcome,
        reason,
        engine = engine.as_str(),
        duration_ms = duration_ms
    );
}

pub(crate) fn quota(trace: &UploadTrace, outcome: UploadOutcome, reason: UploadReason) {
    upload_event!("quota.charge", trace, outcome, reason);
}

pub(crate) fn checkpoint(trace: &UploadTrace, outcome: UploadOutcome, reason: UploadReason) {
    upload_event!("audit.checkpoint", trace, outcome, reason);
}
