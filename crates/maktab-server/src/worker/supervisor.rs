//! The quarantine supervisor: lease, recheck, validate, promote.
//!
//! For each queued upload the supervisor takes the single live lease and one of the
//! tenant's two concurrent job slots, then:
//!
//! 1. rechecks tenant, region, membership, edit rights, mode and version against current
//!    state;
//! 2. authenticates the staged bytes (sealed digest and every chunk tag) outside the
//!    child, and compares their length with what was quarantined;
//! 3. runs the offline regional scanner and the engine validation in the sandbox, and
//!    judges the typed result against the service budget and the pinned engine limits;
//! 4. for a clean upload, rechecks authorization and the head again, seals the unchanged
//!    bytes under the final context and publishes the pointer, the audit record and the
//!    derivative outbox entry.
//!
//! Unsafe or over-budget content is rejected without retry. A scanner or infrastructure
//! failure keeps the upload private and is retried at most twice. A stale worker whose
//! lease was taken over cannot change the upload. Unfinished uploads expire after 24
//! hours unless the workspace is under legal hold.

use super::budgets::{judge, Sandbox, SandboxPolicy, ScanResult, Scanner};
use crate::audit::AuditChain;
use crate::authz::policy::AuthzError;
use crate::clock::Clock;
use crate::drive::version_api::{DriveError, DriveService};
use crate::middleware::limits::{Limiter, QuotaError, UploadReservation};
use crate::storage::store::TxScope;
use crate::upload::quarantine::{Change, Lease, UploadRow, UploadStore, UploadStoreError};
use crate::upload::telemetry::{self, UploadTrace};
use maktab_crypto::random_array;
use maktab_protocol::audit::{AuditEntryInput, AuditEventCode, AuditOutcome};
use maktab_protocol::objects::StorageErrorCode;
use maktab_protocol::upload::{
    Intake, UploadId, UploadOutcome, UploadReason, Verdict, JOB_LEASE_SECS,
    MAX_INFRASTRUCTURE_RETRIES,
};
use std::sync::Arc;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SupervisorError {
    /// A regional dependency is unreachable. The upload stays private.
    Unavailable,
    /// The tenant's concurrent job slots are taken.
    Busy,
    NotFound,
    /// The scanner or the sandbox is not in this region.
    Residency,
}

impl From<UploadStoreError> for SupervisorError {
    fn from(error: UploadStoreError) -> Self {
        match error {
            UploadStoreError::NotFound | UploadStoreError::NoScope => Self::NotFound,
            _ => Self::Unavailable,
        }
    }
}

/// Regional validation supervisor.
#[derive(Clone)]
pub struct Supervisor {
    drive: DriveService,
    uploads: Arc<dyn UploadStore>,
    limiter: Limiter,
    audit: AuditChain,
    scanner: Arc<dyn Scanner>,
    sandbox: Arc<dyn Sandbox>,
}

impl Supervisor {
    /// Residency guard: no file is ever handed to a scanner or sandbox outside the
    /// region that stores it.
    pub fn new(
        drive: DriveService,
        uploads: Arc<dyn UploadStore>,
        limiter: Limiter,
        audit: AuditChain,
        scanner: Arc<dyn Scanner>,
        sandbox: Arc<dyn Sandbox>,
    ) -> Result<Self, SupervisorError> {
        let region = drive.runtime().region;
        if scanner.region() != region || sandbox.region() != region || audit.region() != region {
            tracing::error!(name: "upload.residency_rejected", region = region.as_str());
            return Err(SupervisorError::Residency);
        }
        Ok(Self {
            drive,
            uploads,
            limiter,
            audit,
            scanner,
            sandbox,
        })
    }

    fn clock(&self) -> &Arc<dyn Clock> {
        &self.drive.runtime().clock
    }

    fn elapsed(&self, started: u64) -> u64 {
        self.clock().now_ms().saturating_sub(started)
    }

    fn tx(row: &UploadRow) -> TxScope {
        TxScope::bound(row.ticket.tenant, row.ticket.actor)
    }

    /// Current state after losing a compare-and-swap to another worker.
    fn current(&self, row: &UploadRow) -> Result<Intake, SupervisorError> {
        self.uploads
            .get(&Self::tx(row), row.upload_id)?
            .map(|row| row.state)
            .ok_or(SupervisorError::NotFound)
    }

    fn audit_outcome(
        &self,
        row: &UploadRow,
        event: AuditEventCode,
        outcome: AuditOutcome,
    ) -> Result<(), SupervisorError> {
        self.audit
            .append(&AuditEntryInput {
                tenant: row.ticket.tenant,
                actor_id: row.ticket.actor.0,
                event,
                target_id: row.upload_id.0,
                outcome,
                op_id: row.ticket.op_id,
            })
            .map(|_| ())
            .map_err(|_| SupervisorError::Unavailable)
    }

    fn drop_staging(&self, row: &UploadRow) {
        if let Some(staging) = row.staging {
            // A failed delete leaves an orphan for the staging lifecycle policy.
            let _ = self
                .drive
                .drop_staged(row.ticket.tenant, row.ticket.workspace, &staging);
        }
    }

    /// Validate or promote one upload. Returns the state it was left in.
    pub fn run_one(&self, tx: &TxScope, upload: UploadId) -> Result<Intake, SupervisorError> {
        let _span = tracing::info_span!("upload.scan").entered();
        let now = self.clock().now();
        let row = self
            .uploads
            .get(tx, upload)?
            .ok_or(SupervisorError::NotFound)?;
        if !matches!(
            row.state,
            Intake::Quarantined | Intake::Scanning | Intake::Clean
        ) {
            return Ok(row.state);
        }
        let job_id = random_array(self.drive.runtime().rng.as_ref())
            .map(Uuid::from_bytes)
            .map_err(|_| SupervisorError::Unavailable)?;
        let lease = Lease {
            job_id,
            until: now.plus(JOB_LEASE_SECS),
        };
        let tenant = row.ticket.tenant;
        self.limiter
            .acquire_job(tenant, job_id, lease.until)
            .map_err(|error| match error {
                QuotaError::Throttled { .. } => SupervisorError::Busy,
                QuotaError::Unavailable => SupervisorError::Unavailable,
            })?;
        let result = match self
            .uploads
            .apply(&Self::tx(&row), upload, now, Change::Leased(lease))
        {
            Ok(leased) => self.process(&leased, job_id),
            // Another worker holds the live lease.
            Err(UploadStoreError::Conflict) => self.current(&row),
            Err(error) => Err(error.into()),
        };
        let _ = self.limiter.release_job(tenant, job_id);
        result
    }

    fn process(&self, row: &UploadRow, job_id: Uuid) -> Result<Intake, SupervisorError> {
        let started = self.clock().now_ms();
        let ticket = row.ticket;
        let trace = UploadTrace::ticket(&ticket);
        let grant = match self.drive.authorizer().redeem_quarantine(&ticket) {
            Ok(grant) => grant,
            Err(AuthzError::Unavailable) => {
                return self.retry(row, job_id, Verdict::Unavailable, UploadReason::Store);
            }
            Err(AuthzError::StaleHead | AuthzError::PreconditionRequired) => {
                // The head moved. If an interrupted promotion of this very upload moved
                // it, finish that publication; otherwise someone else won the version.
                let ours = row.state == Intake::Clean
                    && row.final_ref.is_some()
                    && self
                        .drive
                        .published_ref(&ticket)
                        .map_err(|_| SupervisorError::Unavailable)?
                        == row.final_ref;
                return if ours {
                    self.finish(row, job_id, started)
                } else {
                    self.reject(row, job_id, UploadReason::StaleHead, None, started)
                };
            }
            Err(AuthzError::ModeMismatch) => {
                return self.reject(row, job_id, UploadReason::Mode, None, started);
            }
            Err(_) => return self.reject(row, job_id, UploadReason::StaleGrant, None, started),
        };
        // Authenticate the staged bytes before anything reaches a child process.
        let Some(staging) = row.staging else {
            return self.reject(row, job_id, UploadReason::Changed, None, started);
        };
        let bytes = match self.drive.open_staged(&grant, &staging) {
            Ok(bytes) => bytes,
            Err(error) if error.code() == StorageErrorCode::Unavailable => {
                return self.retry(row, job_id, Verdict::Unavailable, UploadReason::Blob);
            }
            Err(_) => return self.reject(row, job_id, UploadReason::Changed, None, started),
        };
        let length = bytes.len() as u64;
        if row.actual_bytes != Some(length) {
            return self.reject(row, job_id, UploadReason::Changed, None, started);
        }
        if row.state != Intake::Clean {
            let scan = self.scanner.scan(&bytes);
            let report = (scan == ScanResult::Clean).then(|| {
                self.sandbox
                    .validate(&SandboxPolicy::for_engine(row.engine), &bytes)
            });
            let (verdict, reason) = judge(row.engine, length, scan, report.as_ref());
            match verdict {
                Verdict::Complete => {
                    let clean = Change::Clean { job_id };
                    match self.uploads.apply(
                        &Self::tx(row),
                        row.upload_id,
                        self.clock().now(),
                        clean,
                    ) {
                        Ok(_) => telemetry::scan(
                            &trace,
                            UploadOutcome::Clean,
                            UploadReason::None,
                            row.engine,
                            length,
                            self.elapsed(started),
                        ),
                        Err(UploadStoreError::Conflict) => return self.current(row),
                        Err(error) => return Err(error.into()),
                    }
                }
                verdict if verdict.is_retryable() => {
                    return self.retry(row, job_id, verdict, reason);
                }
                verdict => return self.reject(row, job_id, reason, Some(verdict), started),
            }
        }
        // Publication is a sensitive write: it waits while the audit chain is frozen.
        if self.audit.ensure_writable(ticket.tenant).is_err() {
            telemetry::promote(
                &trace,
                UploadOutcome::Frozen,
                UploadReason::Stale,
                row.engine,
                self.elapsed(started),
            );
            return Ok(Intake::Clean);
        }
        let promoted = self.drive.promote(&grant, &bytes, |pointer| {
            let record = Change::FinalRef {
                job_id,
                blob_ref: pointer.blob_ref,
            };
            self.uploads
                .apply(&Self::tx(row), row.upload_id, self.clock().now(), record)
                .map(|_| ())
                .map_err(|_| DriveError(StorageErrorCode::Unavailable))
        });
        match promoted {
            Ok(_) => self.finish(row, job_id, started),
            Err(error) => match error.code() {
                StorageErrorCode::Unavailable => {
                    telemetry::promote(
                        &trace,
                        UploadOutcome::Unavailable,
                        UploadReason::Store,
                        row.engine,
                        self.elapsed(started),
                    );
                    Ok(Intake::Clean)
                }
                StorageErrorCode::StaleHead => {
                    self.reject(row, job_id, UploadReason::StaleHead, None, started)
                }
                StorageErrorCode::ModeMismatch => {
                    self.reject(row, job_id, UploadReason::Mode, None, started)
                }
                StorageErrorCode::TooLarge => {
                    self.reject(row, job_id, UploadReason::Limit, None, started)
                }
                _ => self.reject(row, job_id, UploadReason::StaleGrant, None, started),
            },
        }
    }

    /// The pointer is published: record the audit event, then the published state and
    /// the derivative outbox entry. Both steps are idempotent, so an interrupted finish
    /// is simply repeated.
    fn finish(
        &self,
        row: &UploadRow,
        job_id: Uuid,
        started: u64,
    ) -> Result<Intake, SupervisorError> {
        let trace = UploadTrace::ticket(&row.ticket);
        self.audit_outcome(row, AuditEventCode::UploadPublished, AuditOutcome::Success)?;
        let published = Change::Published { job_id };
        match self
            .uploads
            .apply(&Self::tx(row), row.upload_id, self.clock().now(), published)
        {
            Ok(_) => {}
            Err(UploadStoreError::Conflict) => return self.current(row),
            Err(error) => return Err(error.into()),
        }
        self.drop_staging(row);
        telemetry::promote(
            &trace,
            UploadOutcome::Published,
            UploadReason::None,
            row.engine,
            self.elapsed(started),
        );
        Ok(Intake::Published)
    }

    /// Infrastructure failure: keep the upload private and try again later, at most
    /// [`MAX_INFRASTRUCTURE_RETRIES`] more times.
    fn retry(
        &self,
        row: &UploadRow,
        job_id: Uuid,
        verdict: Verdict,
        reason: UploadReason,
    ) -> Result<Intake, SupervisorError> {
        // A clean upload only waits for promotion; its lease simply runs out.
        if row.state == Intake::Clean {
            return Ok(Intake::Clean);
        }
        if row.attempts > MAX_INFRASTRUCTURE_RETRIES {
            let started = self.clock().now_ms();
            return self.reject(row, job_id, UploadReason::Retries, Some(verdict), started);
        }
        let change = Change::Retry { job_id, verdict };
        match self
            .uploads
            .apply(&Self::tx(row), row.upload_id, self.clock().now(), change)
        {
            Ok(_) => {
                telemetry::scan(
                    &UploadTrace::ticket(&row.ticket),
                    UploadOutcome::Retry,
                    reason,
                    row.engine,
                    row.actual_bytes.unwrap_or_default(),
                    0,
                );
                Ok(Intake::Quarantined)
            }
            Err(UploadStoreError::Conflict) => self.current(row),
            Err(error) => Err(error.into()),
        }
    }

    /// Terminal rejection. The audit record is written first; both steps are idempotent.
    fn reject(
        &self,
        row: &UploadRow,
        job_id: Uuid,
        reason: UploadReason,
        verdict: Option<Verdict>,
        started: u64,
    ) -> Result<Intake, SupervisorError> {
        self.audit_outcome(row, AuditEventCode::UploadRejected, AuditOutcome::Failed)?;
        let change = Change::Rejected {
            job_id: Some(job_id),
            reason,
            verdict,
        };
        match self
            .uploads
            .apply(&Self::tx(row), row.upload_id, self.clock().now(), change)
        {
            Ok(_) => {}
            Err(UploadStoreError::Conflict) => return self.current(row),
            Err(error) => return Err(error.into()),
        }
        self.drop_staging(row);
        telemetry::scan(
            &UploadTrace::ticket(&row.ticket),
            UploadOutcome::Rejected,
            reason,
            row.engine,
            row.actual_bytes.unwrap_or_default(),
            self.elapsed(started),
        );
        Ok(Intake::Rejected)
    }

    /// Run every queued upload once. Uploads whose tenant has no free job slot, or whose
    /// dependencies are down, stay queued. Returns how many were processed.
    pub fn run_queue(&self) -> Result<usize, SupervisorError> {
        let mut processed = 0;
        for (tx, upload) in self.uploads.queue(self.clock().now())? {
            match self.run_one(&tx, upload) {
                Ok(_) => processed += 1,
                Err(SupervisorError::Residency) => return Err(SupervisorError::Residency),
                // Busy, unavailable or gone: the upload stays queued or is skipped.
                Err(_) => {}
            }
        }
        Ok(processed)
    }

    /// Expire unfinished uploads past their staging lifetime, drop their staging and
    /// return the quota of uploads that never sent content. Workspaces under legal hold
    /// keep everything. Returns how many expired.
    pub fn expire(&self) -> Result<usize, SupervisorError> {
        let _span = tracing::info_span!("upload.expire").entered();
        let now = self.clock().now();
        let mut expired = 0;
        for (tx, upload) in self.uploads.expired(now)? {
            let Some(row) = self.uploads.get(&tx, upload)? else {
                continue;
            };
            let held = self
                .drive
                .runtime()
                .store
                .workspace(&tx, row.ticket.workspace)
                .map_err(|_| SupervisorError::Unavailable)?
                .is_some_and(|workspace| workspace.legal_hold);
            if held {
                continue;
            }
            self.audit_outcome(&row, AuditEventCode::UploadExpired, AuditOutcome::Failed)?;
            match self.uploads.apply(&tx, upload, now, Change::Expired) {
                Ok(_) => {}
                Err(UploadStoreError::Conflict) => continue,
                Err(error) => return Err(error.into()),
            }
            self.drop_staging(&row);
            if row.state == Intake::Reserved {
                let reservation = UploadReservation {
                    tenant: row.ticket.tenant,
                    actor: row.ticket.actor,
                    bytes: row.declared_bytes,
                };
                let _ = self.limiter.return_upload(&reservation, row.declared_bytes);
            }
            telemetry::scan(
                &UploadTrace::ticket(&row.ticket),
                UploadOutcome::Expired,
                UploadReason::None,
                row.engine,
                row.actual_bytes.unwrap_or_default(),
                0,
            );
            expired += 1;
        }
        Ok(expired)
    }
}
