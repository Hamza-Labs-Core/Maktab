//! Upload intake: reservation, metered receipt and private quarantine staging.
//!
//! An upload names its engine, its exact length and the version it will become. The
//! caller must currently hold edit rights on a Standard object; a Vault object is refused
//! here and never reaches a scanner or parser. Quota is reserved before anything is
//! buffered. Received bytes are metered independently of any header, checked against the
//! declared length and the private `Content-Digest`, sealed under the quarantine purpose
//! and stored in restricted staging. `202` is returned only after the quarantine state
//! and its outbox entry are written together. Until the worker publishes a clean upload,
//! no reader, index or preview can reach the bytes.

use super::telemetry::{self, UploadTrace};
use crate::audit::{AuditChain, AuditError};
use crate::authz::policy::{AuthzError, QuarantineTicket, RequestScope};
use crate::clock::Clock;
use crate::drive::version_api::{DriveError, DriveService, MAX_IDEMPOTENCY_KEY_BYTES};
use crate::middleware::limits::{Limiter, QuotaError};
use crate::storage::store::{BlobName, EnvelopePointer, TxScope};
use crate::worker::budgets::accepts_signature;
use maktab_crypto::{constant_time_eq, random_array, sha256};
use maktab_protocol::audit::{AuditEntryInput, AuditEventCode, AuditOutcome};
use maktab_protocol::auth::UnixTime;
use maktab_protocol::objects::StorageErrorCode;
use maktab_protocol::upload::{
    CreateUploadRequest, Engine, Intake, UploadErrorCode, UploadId, UploadOutcome, UploadReason,
    UploadStatus, Verdict, MAX_QUEUED_JOBS_PER_TENANT, STAGING_TTL_SECS,
};
use maktab_protocol::{ActorId, OperationId, TenantId, WorkspaceId};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use uuid::Uuid;
use zeroize::Zeroizing;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UploadStoreError {
    /// The regional database is unreachable. Callers fail closed.
    Unavailable,
    /// No transaction-local tenant scope was bound.
    NoScope,
    NotFound,
    /// A compare-and-swap transition lost, or the lease is not the caller's.
    Conflict,
    /// The tenant already has the maximum number of unfinished uploads.
    QueueFull,
    /// The idempotency key was used for a different request.
    IdempotencyMismatch,
}

/// Live lease of one validation job (`parse_jobs`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Lease {
    pub job_id: Uuid,
    pub until: UnixTime,
}

/// `quarantine_uploads` row.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct UploadRow {
    pub upload_id: UploadId,
    pub ticket: QuarantineTicket,
    pub engine: Engine,
    pub state: Intake,
    pub declared_bytes: u64,
    pub actual_bytes: Option<u64>,
    /// Sealed staging envelope. Present from `Quarantined` on.
    pub staging: Option<EnvelopePointer>,
    /// Final blob reference recorded just before the pointer is published.
    pub final_ref: Option<BlobName>,
    pub expires_at: UnixTime,
    /// Validation attempts started so far.
    pub attempts: u32,
    pub lease: Option<Lease>,
    pub verdict: Option<Verdict>,
    pub reason: UploadReason,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OutboxKind {
    /// Validate a quarantined upload.
    Scan,
    /// Build derivatives of a published version.
    Derive,
}

/// Outbox row (`outbox` in PostgreSQL): opaque pointers only.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OutboxEntry {
    pub tenant: TenantId,
    pub op_id: OperationId,
    pub kind: OutboxKind,
    pub payload_ref: Uuid,
}

/// Compare-and-swap state changes of one upload.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Change {
    /// `Reserved` to `Receiving`: the content request arrived.
    Receiving,
    /// `Receiving` to `Quarantined`, with the scan outbox entry, atomically.
    Quarantined {
        actual_bytes: u64,
        staging: EnvelopePointer,
    },
    /// Take the single live lease: `Quarantined` to `Scanning`, or take over a
    /// `Scanning` or `Clean` upload whose lease expired.
    Leased(Lease),
    /// `Scanning` back to `Quarantined` after an infrastructure failure.
    Retry { job_id: Uuid, verdict: Verdict },
    /// `Scanning` to `Clean`: scan and full validation completed.
    Clean { job_id: Uuid },
    /// Record the final blob reference of a `Clean` upload before publication.
    FinalRef { job_id: Uuid, blob_ref: BlobName },
    /// `Clean` to `Published`, with the derivative outbox entry, atomically.
    Published { job_id: Uuid },
    /// Terminal rejection. `job_id` is `None` only while still `Receiving`.
    Rejected {
        job_id: Option<Uuid>,
        reason: UploadReason,
        verdict: Option<Verdict>,
    },
    /// The staging lifetime passed without a result.
    Expired,
}

/// Result of an idempotent reservation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Reserved {
    Created(UploadRow),
    /// The same key and request were already applied.
    Replayed(UploadRow),
}

/// Regional upload tables (`quarantine_uploads`, `parse_jobs` and the scan and derive
/// entries of the Drive `outbox`) with forced tenant scope.
pub trait UploadStore: Send + Sync {
    /// The reservation a key already made, if any.
    fn find_key(
        &self,
        tx: &TxScope,
        key_digest: [u8; 32],
    ) -> Result<Option<(CreateUploadRequest, UploadRow)>, UploadStoreError>;
    fn reserve(
        &self,
        tx: &TxScope,
        key_digest: [u8; 32],
        request: CreateUploadRequest,
        row: UploadRow,
    ) -> Result<Reserved, UploadStoreError>;
    fn get(&self, tx: &TxScope, upload: UploadId) -> Result<Option<UploadRow>, UploadStoreError>;
    fn apply(
        &self,
        tx: &TxScope,
        upload: UploadId,
        now: UnixTime,
        change: Change,
    ) -> Result<UploadRow, UploadStoreError>;
    /// Worker queue: uploads without a live lease that wait for validation or promotion.
    fn queue(&self, now: UnixTime) -> Result<Vec<(TxScope, UploadId)>, UploadStoreError>;
    /// Unfinished uploads whose staging lifetime passed.
    fn expired(&self, now: UnixTime) -> Result<Vec<(TxScope, UploadId)>, UploadStoreError>;
    fn outbox(&self, tx: &TxScope) -> Result<Vec<OutboxEntry>, UploadStoreError>;
}

type IdempotencyKey = (TenantId, ActorId, [u8; 32]);

#[derive(Default)]
struct UploadState {
    rows: HashMap<(TenantId, UploadId), UploadRow>,
    order: Vec<(TenantId, UploadId)>,
    keys: HashMap<IdempotencyKey, (CreateUploadRequest, UploadId)>,
    outbox: Vec<OutboxEntry>,
    unavailable: bool,
}

/// Lock-protected in-memory upload store modelling `migrations/0605_quarantine_audit.sql`.
#[derive(Default)]
pub struct InMemoryUploadStore {
    state: Mutex<UploadState>,
}

impl InMemoryUploadStore {
    pub fn new() -> Self {
        Self::default()
    }

    fn admin(&self) -> MutexGuard<'_, UploadState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn lock(&self) -> Result<MutexGuard<'_, UploadState>, UploadStoreError> {
        let state = self.admin();
        if state.unavailable {
            return Err(UploadStoreError::Unavailable);
        }
        Ok(state)
    }

    pub fn set_unavailable(&self, unavailable: bool) {
        self.admin().unavailable = unavailable;
    }

    /// Number of uploads in `state`, across tenants.
    pub fn count(&self, state: Intake) -> usize {
        self.admin()
            .rows
            .values()
            .filter(|row| row.state == state)
            .count()
    }
}

fn scope_of(row: &UploadRow) -> TxScope {
    TxScope::bound(row.ticket.tenant, row.ticket.actor)
}

fn lease_is_live(row: &UploadRow, now: UnixTime) -> bool {
    row.lease.is_some_and(|lease| now < lease.until)
}

fn holds(row: &UploadRow, job_id: Uuid) -> bool {
    row.lease.is_some_and(|lease| lease.job_id == job_id)
}

/// Apply one change to a row, or refuse it. No partial change is ever visible.
fn transition(
    row: &UploadRow,
    now: UnixTime,
    change: Change,
) -> Result<(UploadRow, Option<OutboxKind>), UploadStoreError> {
    let conflict = Err(UploadStoreError::Conflict);
    let mut next = *row;
    let mut outbox = None;
    let target = match change {
        Change::Receiving => Intake::Receiving,
        Change::Quarantined {
            actual_bytes,
            staging,
        } => {
            if actual_bytes != row.declared_bytes {
                return conflict;
            }
            next.actual_bytes = Some(actual_bytes);
            next.staging = Some(staging);
            outbox = Some(OutboxKind::Scan);
            Intake::Quarantined
        }
        Change::Leased(lease) => {
            if lease_is_live(row, now) {
                return conflict;
            }
            next.lease = Some(lease);
            match row.state {
                // Taking over a clean upload only resumes its promotion.
                Intake::Clean => Intake::Clean,
                Intake::Quarantined | Intake::Scanning => {
                    next.attempts = row.attempts.saturating_add(1);
                    Intake::Scanning
                }
                _ => return conflict,
            }
        }
        Change::Retry { job_id, verdict } => {
            if !holds(row, job_id) || !verdict.is_retryable() {
                return conflict;
            }
            next.lease = None;
            next.verdict = Some(verdict);
            Intake::Quarantined
        }
        Change::Clean { job_id } => {
            if !holds(row, job_id) {
                return conflict;
            }
            next.verdict = Some(Verdict::Complete);
            Intake::Clean
        }
        Change::FinalRef { job_id, blob_ref } => {
            if !holds(row, job_id) || row.state != Intake::Clean {
                return conflict;
            }
            // Written once: a second job can only confirm the reference already there.
            if row.final_ref.is_some_and(|existing| existing != blob_ref) {
                return conflict;
            }
            next.final_ref = Some(blob_ref);
            Intake::Clean
        }
        Change::Published { job_id } => {
            if !holds(row, job_id) || row.verdict != Some(Verdict::Complete) {
                return conflict;
            }
            next.lease = None;
            outbox = Some(OutboxKind::Derive);
            Intake::Published
        }
        Change::Rejected {
            job_id,
            reason,
            verdict,
        } => {
            let permitted = match job_id {
                Some(job_id) => holds(row, job_id),
                None => row.state == Intake::Receiving,
            };
            if !permitted {
                return conflict;
            }
            next.lease = None;
            next.reason = reason;
            next.verdict = verdict.or(row.verdict);
            Intake::Rejected
        }
        Change::Expired => {
            if now < row.expires_at || lease_is_live(row, now) {
                return conflict;
            }
            next.lease = None;
            Intake::Expired
        }
    };
    // Same-state updates (lease takeover of a clean upload, final reference) are not
    // transitions; everything else must be a legal edge of the intake state machine.
    if target != row.state && !row.state.may_become(target) {
        return conflict;
    }
    if target == row.state && row.state.is_terminal() {
        return conflict;
    }
    next.state = target;
    Ok((next, outbox))
}

impl UploadStore for InMemoryUploadStore {
    fn find_key(
        &self,
        tx: &TxScope,
        key_digest: [u8; 32],
    ) -> Result<Option<(CreateUploadRequest, UploadRow)>, UploadStoreError> {
        let state = self.lock()?;
        let (Some(tenant), Some(actor)) = (tx.tenant, tx.actor) else {
            return Err(UploadStoreError::NoScope);
        };
        Ok(state
            .keys
            .get(&(tenant, actor, key_digest))
            .and_then(|(request, upload)| {
                state
                    .rows
                    .get(&(tenant, *upload))
                    .map(|row| (*request, *row))
            }))
    }

    fn reserve(
        &self,
        tx: &TxScope,
        key_digest: [u8; 32],
        request: CreateUploadRequest,
        row: UploadRow,
    ) -> Result<Reserved, UploadStoreError> {
        let mut state = self.lock()?;
        let (Some(tenant), Some(actor)) = (tx.tenant, tx.actor) else {
            return Err(UploadStoreError::NoScope);
        };
        if row.ticket.tenant != tenant || row.ticket.actor != actor || row.state != Intake::Reserved
        {
            return Err(UploadStoreError::Conflict);
        }
        let key = (tenant, actor, key_digest);
        if let Some((stored, upload)) = state.keys.get(&key) {
            if *stored != request {
                return Err(UploadStoreError::IdempotencyMismatch);
            }
            return state
                .rows
                .get(&(tenant, *upload))
                .map(|row| Reserved::Replayed(*row))
                .ok_or(UploadStoreError::NotFound);
        }
        let unfinished = state
            .rows
            .values()
            .filter(|other| other.ticket.tenant == tenant && !other.state.is_terminal())
            .count();
        if unfinished >= MAX_QUEUED_JOBS_PER_TENANT {
            return Err(UploadStoreError::QueueFull);
        }
        if state.rows.contains_key(&(tenant, row.upload_id)) {
            return Err(UploadStoreError::Conflict);
        }
        state.keys.insert(key, (request, row.upload_id));
        state.rows.insert((tenant, row.upload_id), row);
        state.order.push((tenant, row.upload_id));
        Ok(Reserved::Created(row))
    }

    fn get(&self, tx: &TxScope, upload: UploadId) -> Result<Option<UploadRow>, UploadStoreError> {
        let state = self.lock()?;
        let tenant = tx.tenant.ok_or(UploadStoreError::NoScope)?;
        Ok(state.rows.get(&(tenant, upload)).copied())
    }

    fn apply(
        &self,
        tx: &TxScope,
        upload: UploadId,
        now: UnixTime,
        change: Change,
    ) -> Result<UploadRow, UploadStoreError> {
        let mut state = self.lock()?;
        let tenant = tx.tenant.ok_or(UploadStoreError::NoScope)?;
        let row = state
            .rows
            .get(&(tenant, upload))
            .copied()
            .ok_or(UploadStoreError::NotFound)?;
        let (next, outbox) = transition(&row, now, change)?;
        if let Some(kind) = outbox {
            state.outbox.push(OutboxEntry {
                tenant,
                op_id: row.ticket.op_id,
                kind,
                payload_ref: upload.0,
            });
        }
        state.rows.insert((tenant, upload), next);
        Ok(next)
    }

    fn queue(&self, now: UnixTime) -> Result<Vec<(TxScope, UploadId)>, UploadStoreError> {
        let state = self.lock()?;
        Ok(state
            .order
            .iter()
            .filter_map(|key| state.rows.get(key))
            .filter(|row| {
                matches!(
                    row.state,
                    Intake::Quarantined | Intake::Scanning | Intake::Clean
                ) && !lease_is_live(row, now)
                    && now < row.expires_at
            })
            .map(|row| (scope_of(row), row.upload_id))
            .collect())
    }

    fn expired(&self, now: UnixTime) -> Result<Vec<(TxScope, UploadId)>, UploadStoreError> {
        let state = self.lock()?;
        Ok(state
            .order
            .iter()
            .filter_map(|key| state.rows.get(key))
            .filter(|row| {
                !row.state.is_terminal() && now >= row.expires_at && !lease_is_live(row, now)
            })
            .map(|row| (scope_of(row), row.upload_id))
            .collect())
    }

    fn outbox(&self, tx: &TxScope) -> Result<Vec<OutboxEntry>, UploadStoreError> {
        let state = self.lock()?;
        let tenant = tx.tenant.ok_or(UploadStoreError::NoScope)?;
        Ok(state
            .outbox
            .iter()
            .filter(|entry| entry.tenant == tenant)
            .copied()
            .collect())
    }
}

/// An upload API failure: a generic bilingual code and, for `429` and `503`, the number
/// of seconds to wait.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct UploadError {
    pub code: UploadErrorCode,
    pub retry_after_secs: Option<u64>,
}

impl UploadError {
    pub const fn new(code: UploadErrorCode) -> Self {
        let retry_after_secs = match code {
            UploadErrorCode::Unavailable => Some(crate::drive::version_api::RETRY_AFTER_SECS),
            _ => None,
        };
        Self {
            code,
            retry_after_secs,
        }
    }

    pub const fn code(self) -> UploadErrorCode {
        self.code
    }
}

impl From<QuotaError> for UploadError {
    fn from(error: QuotaError) -> Self {
        Self {
            code: error.code(),
            retry_after_secs: Some(error.retry_after_secs()),
        }
    }
}

impl From<AuthzError> for UploadError {
    fn from(error: AuthzError) -> Self {
        Self::new(match error {
            AuthzError::NotFound => UploadErrorCode::NotFound,
            AuthzError::Forbidden | AuthzError::StepUp => UploadErrorCode::Forbidden,
            AuthzError::ModeMismatch => UploadErrorCode::ModeMismatch,
            AuthzError::PreconditionRequired | AuthzError::StaleHead => UploadErrorCode::StaleHead,
            AuthzError::Unavailable => UploadErrorCode::Unavailable,
        })
    }
}

impl From<UploadStoreError> for UploadError {
    fn from(error: UploadStoreError) -> Self {
        match error {
            UploadStoreError::Unavailable => Self::new(UploadErrorCode::Unavailable),
            UploadStoreError::NoScope | UploadStoreError::NotFound => {
                Self::new(UploadErrorCode::NotFound)
            }
            UploadStoreError::Conflict | UploadStoreError::IdempotencyMismatch => {
                Self::new(UploadErrorCode::Conflict)
            }
            UploadStoreError::QueueFull => Self {
                code: UploadErrorCode::RateLimited,
                retry_after_secs: Some(crate::middleware::limits::MAX_RETRY_AFTER_SECS),
            },
        }
    }
}

impl From<AuditError> for UploadError {
    fn from(_: AuditError) -> Self {
        Self::new(UploadErrorCode::Unavailable)
    }
}

impl core::fmt::Display for UploadError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.code.as_str())
    }
}

impl std::error::Error for UploadError {}

/// Regional upload intake service.
#[derive(Clone)]
pub struct QuarantineService {
    drive: DriveService,
    uploads: Arc<dyn UploadStore>,
    limiter: Limiter,
    audit: AuditChain,
}

fn status_of(row: &UploadRow) -> UploadStatus {
    UploadStatus {
        upload_id: row.upload_id,
        status: row.state.into(),
    }
}

impl QuarantineService {
    pub fn new(
        drive: DriveService,
        uploads: Arc<dyn UploadStore>,
        limiter: Limiter,
        audit: AuditChain,
    ) -> Self {
        Self {
            drive,
            uploads,
            limiter,
            audit,
        }
    }

    pub fn limiter(&self) -> &Limiter {
        &self.limiter
    }

    fn clock(&self) -> &Arc<dyn Clock> {
        &self.drive.runtime().clock
    }

    /// `POST /workspaces/{id}/uploads`. Authorize, reserve quota and return an opaque
    /// upload identifier. Repeating a key with the same request returns the original.
    pub fn reserve(
        &self,
        scope: &RequestScope,
        workspace: WorkspaceId,
        idempotency_key: &str,
        request: &CreateUploadRequest,
    ) -> Result<UploadStatus, UploadError> {
        let _span = tracing::info_span!("upload.reserve").entered();
        let invalid = UploadError::new(UploadErrorCode::InvalidRequest);
        let valid_key = (1..=MAX_IDEMPOTENCY_KEY_BYTES).contains(&idempotency_key.len())
            && idempotency_key.bytes().all(|byte| byte.is_ascii_graphic());
        if !valid_key || request.expected_bytes == 0 || request.version == 0 {
            return Err(invalid);
        }
        // Authorization first: a caller without edit rights learns nothing else. A Vault
        // object is refused here and never enters the pipeline.
        let grant = self.drive.authorizer().authorize_quarantine_write(
            scope,
            workspace,
            request.object_id,
        )?;
        let ticket = grant.ticket();
        let trace = UploadTrace::ticket(&ticket);
        let engine = request.engine;
        let bytes = request.expected_bytes;
        let refuse = |reason: UploadReason, code: UploadErrorCode| {
            telemetry::reserve(&trace, UploadOutcome::Denied, reason, engine, bytes);
            UploadError::new(code)
        };
        if ticket.version != request.version {
            return Err(refuse(UploadReason::StaleHead, UploadErrorCode::StaleHead));
        }
        if bytes > engine.limits().input_bytes {
            return Err(refuse(UploadReason::Limit, UploadErrorCode::TooLarge));
        }
        let tx = TxScope::bound(scope.tenant, scope.actor);
        let key_digest = sha256(idempotency_key.as_bytes());
        match self.uploads.find_key(&tx, key_digest)? {
            Some((stored, row)) if stored == *request => return Ok(status_of(&row)),
            Some(_) => return Err(refuse(UploadReason::Changed, UploadErrorCode::Conflict)),
            None => {}
        }
        // Sensitive writes freeze while the audit chain cannot be anchored in time.
        self.audit
            .ensure_writable(scope.tenant)
            .map_err(|_| refuse(UploadReason::Stale, UploadErrorCode::Unavailable))?;
        let reservation = self
            .limiter
            .reserve_upload(scope.tenant, scope.actor, bytes)?;
        let upload_id = random_array(self.drive.runtime().rng.as_ref())
            .map(|bytes| UploadId(Uuid::from_bytes(bytes)))
            .map_err(|_| UploadError::new(UploadErrorCode::Unavailable));
        let row = upload_id.map(|upload_id| UploadRow {
            upload_id,
            ticket,
            engine,
            state: Intake::Reserved,
            declared_bytes: bytes,
            actual_bytes: None,
            staging: None,
            final_ref: None,
            expires_at: self.clock().now().plus(STAGING_TTL_SECS),
            attempts: 0,
            lease: None,
            verdict: None,
            reason: UploadReason::None,
        });
        let reserved = row.and_then(|row| {
            self.uploads
                .reserve(&tx, key_digest, *request, row)
                .map_err(UploadError::from)
        });
        match reserved {
            Ok(Reserved::Created(row)) => {
                telemetry::reserve(
                    &trace,
                    UploadOutcome::Reserved,
                    UploadReason::None,
                    engine,
                    bytes,
                );
                Ok(status_of(&row))
            }
            Ok(Reserved::Replayed(row)) => {
                // A concurrent retry won: this reservation's quota goes back.
                let _ = self.limiter.return_upload(&reservation, bytes);
                Ok(status_of(&row))
            }
            Err(error) => {
                let _ = self.limiter.return_upload(&reservation, bytes);
                let reason = match error.code {
                    UploadErrorCode::RateLimited => UploadReason::Queue,
                    UploadErrorCode::Conflict => UploadReason::Changed,
                    _ => UploadReason::Store,
                };
                let outcome = match error.code {
                    UploadErrorCode::RateLimited => UploadOutcome::Throttled,
                    UploadErrorCode::Unavailable => UploadOutcome::Unavailable,
                    _ => UploadOutcome::Denied,
                };
                telemetry::reserve(&trace, outcome, reason, engine, bytes);
                Err(error)
            }
        }
    }

    /// The caller's own upload, or `NotFound`. Other people's uploads are hidden.
    fn own(&self, scope: &RequestScope, upload: UploadId) -> Result<UploadRow, UploadError> {
        let tx = TxScope::bound(scope.tenant, scope.actor);
        self.uploads
            .get(&tx, upload)?
            .filter(|row| row.ticket.actor == scope.actor && row.ticket.region == scope.region)
            .ok_or(UploadError::new(UploadErrorCode::NotFound))
    }

    /// `GET /uploads/{id}`: sanitized status of the caller's own upload.
    pub fn status(
        &self,
        scope: &RequestScope,
        upload: UploadId,
    ) -> Result<UploadStatus, UploadError> {
        self.own(scope, upload).map(|row| status_of(&row))
    }

    /// Reject an upload that is still being received and record the outcome.
    fn reject_receipt(
        &self,
        row: &UploadRow,
        reason: UploadReason,
        code: UploadErrorCode,
        received: u64,
        started: u64,
    ) -> UploadError {
        let tx = TxScope::bound(row.ticket.tenant, row.ticket.actor);
        let now = self.clock().now();
        let change = Change::Rejected {
            job_id: None,
            reason,
            verdict: None,
        };
        let _ = self.uploads.apply(&tx, row.upload_id, now, change);
        let _ = self.audit.append(&AuditEntryInput {
            tenant: row.ticket.tenant,
            actor_id: row.ticket.actor.0,
            event: AuditEventCode::UploadRejected,
            target_id: row.upload_id.0,
            outcome: AuditOutcome::Failed,
            op_id: row.ticket.op_id,
        });
        let outcome = if code == UploadErrorCode::Unavailable {
            UploadOutcome::Unavailable
        } else {
            UploadOutcome::Rejected
        };
        telemetry::receive(
            &UploadTrace::ticket(&row.ticket),
            outcome,
            reason,
            row.engine,
            received,
            self.clock().now_ms().saturating_sub(started),
        );
        UploadError::new(code)
    }

    /// `PUT /uploads/{id}/content`. `content_length` is the header value when present,
    /// `digest` the SHA-256 from `Content-Digest`, and `body` the stream as it arrives.
    /// Returns after the quarantine state and the scan outbox entry are written.
    pub fn receive<B: AsRef<[u8]>>(
        &self,
        scope: &RequestScope,
        upload: UploadId,
        content_length: Option<u64>,
        digest: &[u8; 32],
        body: impl IntoIterator<Item = B>,
    ) -> Result<UploadStatus, UploadError> {
        let _span = tracing::info_span!("upload.receive").entered();
        let started = self.clock().now_ms();
        let row = self.own(scope, upload)?;
        let now = self.clock().now();
        if row.state != Intake::Reserved || now >= row.expires_at {
            return Err(UploadError::new(UploadErrorCode::Conflict));
        }
        if content_length.is_some_and(|length| length != row.declared_bytes) {
            return Err(UploadError::new(UploadErrorCode::InvalidRequest));
        }
        // The uploader must still be authorized, and the version must still be next.
        let grant = self.drive.authorizer().redeem_quarantine(&row.ticket)?;
        let tx = TxScope::bound(scope.tenant, scope.actor);
        // One content request per upload: a concurrent duplicate loses here.
        let row = self.uploads.apply(&tx, upload, now, Change::Receiving)?;
        // Meter what actually arrives. The declared length bounds the buffer.
        let declared = usize::try_from(row.declared_bytes)
            .map_err(|_| UploadError::new(UploadErrorCode::TooLarge))?;
        let mut bytes = Zeroizing::new(Vec::with_capacity(declared));
        for chunk in body {
            let chunk = chunk.as_ref();
            if chunk.len() > declared - bytes.len() {
                let received = (bytes.len() + chunk.len()) as u64;
                return Err(self.reject_receipt(
                    &row,
                    UploadReason::Length,
                    UploadErrorCode::TooLarge,
                    received,
                    started,
                ));
            }
            bytes.extend_from_slice(chunk);
        }
        let received = bytes.len() as u64;
        let failed = UploadErrorCode::ValidationFailed;
        if bytes.len() != declared {
            return Err(self.reject_receipt(&row, UploadReason::Length, failed, received, started));
        }
        if !constant_time_eq(&sha256(&bytes), digest) {
            return Err(self.reject_receipt(&row, UploadReason::Digest, failed, received, started));
        }
        if !accepts_signature(row.engine, &bytes) {
            return Err(self.reject_receipt(
                &row,
                UploadReason::Type,
                UploadErrorCode::UnsupportedType,
                received,
                started,
            ));
        }
        let staging = match self.drive.stage(&grant, &bytes) {
            Ok(staging) => staging,
            Err(error) => {
                let (reason, code) = stage_failure(error);
                return Err(self.reject_receipt(&row, reason, code, received, started));
            }
        };
        let quarantined = Change::Quarantined {
            actual_bytes: received,
            staging,
        };
        match self.uploads.apply(&tx, upload, now, quarantined) {
            Ok(row) => {
                telemetry::receive(
                    &UploadTrace::ticket(&row.ticket),
                    UploadOutcome::Quarantined,
                    UploadReason::None,
                    row.engine,
                    received,
                    self.clock().now_ms().saturating_sub(started),
                );
                Ok(status_of(&row))
            }
            Err(_) => {
                let _ = self
                    .drive
                    .drop_staged(row.ticket.tenant, row.ticket.workspace, &staging);
                Err(self.reject_receipt(
                    &row,
                    UploadReason::Store,
                    UploadErrorCode::Unavailable,
                    received,
                    started,
                ))
            }
        }
    }
}

fn stage_failure(error: DriveError) -> (UploadReason, UploadErrorCode) {
    match error.code() {
        StorageErrorCode::TooLarge => (UploadReason::Limit, UploadErrorCode::TooLarge),
        StorageErrorCode::NotFound | StorageErrorCode::Forbidden => {
            (UploadReason::StaleGrant, UploadErrorCode::NotFound)
        }
        _ => (UploadReason::Store, UploadErrorCode::Unavailable),
    }
}
