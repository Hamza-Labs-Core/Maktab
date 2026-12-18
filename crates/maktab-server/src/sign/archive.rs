//! S08-02 archive services: the verification report cache with explicit invalidation,
//! the B-LTA renewal scheduler and the issuance kill switch.
//!
//! * [`ReportCache`] mirrors `migrations/0802_sign_report.sql`. A cached report is only
//!   returned for an authorized workspace, the exact artifact version and digest, the
//!   current trust and policy versions, and before `valid_until`. Trust-list or policy
//!   replacement, artifact changes and revocation alerts drop entries; nothing ever
//!   returns a stale positive.
//! * [`RenewalScheduler`] computes when an archive must be re-stamped (the earliest
//!   evidence or algorithm deadline minus a lead time), verifies the old proof through
//!   [`ArchiveBackend`] first and only then appends refreshed evidence and a new document
//!   timestamp. A failed proof is never renewed over.
//! * [`IssuanceGate`] suspends new signing while verification and archive renewal stay
//!   available.
//!
//! No private key lives here. Signing and timestamping are delegated to the backend,
//! which talks to the external HSM/CSC custodian and the regional TSA.

use maktab_protocol::auth::UnixTime;
use maktab_protocol::sign::{
    ArtifactDigest, ArtifactId, EvidenceAgeBucket, SignOutcome, SignatureReport,
    VerificationReason, VerificationStatus,
};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};
use uuid::Uuid;

/// One row of `sign_report` plus the report it points at.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CachedReport {
    pub workspace_id: Uuid,
    pub artifact: ArtifactId,
    pub artifact_version: u64,
    pub digest: ArtifactDigest,
    pub policy_version: u64,
    pub trust_version: u64,
    pub checked_at: UnixTime,
    /// Earliest evidence expiry. Never later than any certificate, OCSP or CRL horizon.
    pub valid_until: UnixTime,
    pub report: SignatureReport,
}

/// What the caller proved for this request. Authorization is checked on every hit.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CacheLookup {
    pub workspace_id: Uuid,
    /// The caller holds verification access to the artifact in this workspace.
    pub authorized: bool,
    pub artifact: ArtifactId,
    pub artifact_version: u64,
    pub digest: ArtifactDigest,
    pub now: UnixTime,
}

/// Why a cache lookup did not return a report.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CacheMiss {
    Unauthorized,
    Absent,
    VersionChanged,
    Expired,
}

#[derive(Debug, Default)]
struct CacheState {
    policy_version: u64,
    trust_version: u64,
    entries: HashMap<(Uuid, ArtifactId), CachedReport>,
}

/// In-memory verification report cache with explicit invalidation.
#[derive(Debug, Default)]
pub struct ReportCache {
    state: Mutex<CacheState>,
}

impl ReportCache {
    /// A cache bound to the current trust snapshot and validation policy.
    pub fn new(trust_version: u64, policy_version: u64) -> Self {
        Self {
            state: Mutex::new(CacheState {
                policy_version,
                trust_version,
                entries: HashMap::new(),
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, CacheState> {
        self.state.lock().unwrap_or_else(|err| err.into_inner())
    }

    /// Store a fresh report. Reports computed under other trust or policy versions, or
    /// already expired, are refused.
    pub fn insert(&self, entry: CachedReport) -> bool {
        let mut state = self.lock();
        if entry.trust_version != state.trust_version
            || entry.policy_version != state.policy_version
            || entry.valid_until.secs() <= entry.checked_at.secs()
        {
            return false;
        }
        state
            .entries
            .insert((entry.workspace_id, entry.artifact), entry);
        true
    }

    /// Return the cached report only when every binding still holds.
    pub fn get(&self, lookup: &CacheLookup) -> Result<SignatureReport, CacheMiss> {
        if !lookup.authorized {
            return Err(CacheMiss::Unauthorized);
        }
        let mut state = self.lock();
        let (trust_version, policy_version) = (state.trust_version, state.policy_version);
        let key = (lookup.workspace_id, lookup.artifact);
        let entry = state.entries.get(&key).ok_or(CacheMiss::Absent)?;
        if entry.artifact_version != lookup.artifact_version || entry.digest != lookup.digest {
            state.entries.remove(&key);
            return Err(CacheMiss::VersionChanged);
        }
        if entry.trust_version != trust_version
            || entry.policy_version != policy_version
            || lookup.now.secs() >= entry.valid_until.secs()
        {
            state.entries.remove(&key);
            return Err(CacheMiss::Expired);
        }
        Ok(entry.report.clone())
    }

    /// The artifact changed or was deleted.
    pub fn invalidate_artifact(&self, workspace_id: Uuid, artifact: ArtifactId) {
        self.lock().entries.remove(&(workspace_id, artifact));
    }

    /// A new trust list or validation policy was activated. Every report computed under
    /// another version is dropped.
    pub fn replace_trust(&self, trust_version: u64, policy_version: u64) {
        let mut state = self.lock();
        state.trust_version = trust_version;
        state.policy_version = policy_version;
        state.entries.retain(|_, entry| {
            entry.trust_version == trust_version && entry.policy_version == policy_version
        });
    }

    /// A revocation alert arrived. Reports do not record which certificates they relied
    /// on, so the cache fails closed and recomputes everything.
    pub fn revocation_alert(&self) {
        self.lock().entries.clear();
    }

    /// Drop every report whose evidence has expired.
    pub fn sweep(&self, now: UnixTime) {
        self.lock()
            .entries
            .retain(|_, entry| now.secs() < entry.valid_until.secs());
    }

    pub fn len(&self) -> usize {
        self.lock().entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Deadlines of one archived artifact.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ArchiveRecord {
    pub workspace_id: Uuid,
    pub artifact: ArtifactId,
    pub artifact_version: u64,
    /// Expiry of every TSA certificate, OCSP response and CRL the archive relies on.
    pub evidence_expiries: Vec<UnixTime>,
    /// Configured end of life for the hash or signature algorithm in use.
    pub algorithm_deadline: Option<UnixTime>,
    /// Production time of the newest validation evidence, for the age bucket.
    pub newest_evidence: Option<UnixTime>,
}

impl ArchiveRecord {
    /// The earliest deadline the archive must be renewed before.
    pub fn earliest_deadline(&self) -> Option<UnixTime> {
        self.evidence_expiries
            .iter()
            .chain(self.algorithm_deadline.iter())
            .map(|at| at.secs())
            .min()
            .map(UnixTime)
    }
}

/// What the archive backend reports about the proof currently in the artifact.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProofCheck {
    pub status: VerificationStatus,
    pub reason: Option<VerificationReason>,
    pub policy_version: u64,
    pub trust_version: u64,
}

/// Result of appending refreshed evidence and a new document timestamp.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RenewalReceipt {
    pub artifact_version: u64,
    pub evidence_expiries: Vec<UnixTime>,
}

/// Storage, verifier, evidence collection and TSA access for archive renewal.
pub trait ArchiveBackend: Send + Sync {
    /// Verify the existing B-LTA proof of `record` offline.
    fn verify_proof(&self, record: &ArchiveRecord) -> ProofCheck;
    /// Append refreshed DSS evidence and a new document timestamp over the whole file as a
    /// new incremental revision. Previously released bytes stay untouched.
    fn append_renewal(&self, record: &ArchiveRecord) -> Result<RenewalReceipt, RenewalError>;
}

/// Why a renewal did not complete.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RenewalError {
    /// The existing proof does not verify; renewing would launder it.
    ProofInvalid(VerificationStatus, Option<VerificationReason>),
    /// Evidence or timestamp collection failed; retry before the deadline.
    Unavailable(VerificationReason),
}

/// What one scheduler pass did for a record.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RenewalOutcome {
    NotDue { due_at: UnixTime },
    Renewed(RenewalReceipt),
    Failed(RenewalError),
}

/// B-LTA renewal scheduling.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RenewalScheduler {
    /// How long before the earliest deadline a renewal becomes due.
    pub lead_secs: u64,
}

impl RenewalScheduler {
    pub const fn new(lead_secs: u64) -> Self {
        Self { lead_secs }
    }

    /// When `record` becomes due. An archive with no known deadline is due immediately:
    /// missing evidence expiry is never treated as "valid forever".
    pub fn due_at(&self, record: &ArchiveRecord) -> UnixTime {
        record.earliest_deadline().map_or(UnixTime(0), |deadline| {
            UnixTime(deadline.secs().saturating_sub(self.lead_secs))
        })
    }

    /// Run one renewal pass for `record` at `now`.
    pub fn run(
        &self,
        record: &ArchiveRecord,
        backend: &dyn ArchiveBackend,
        now: UnixTime,
    ) -> RenewalOutcome {
        let due_at = self.due_at(record);
        let bucket = EvidenceAgeBucket::from_age_secs(
            record
                .newest_evidence
                .map(|at| now.secs().saturating_sub(at.secs())),
        );
        if now.secs() < due_at.secs() {
            record_renewal(SignOutcome::NotDue, None, None, bucket);
            return RenewalOutcome::NotDue { due_at };
        }
        // Verify the old proof first: a broken archive is reported, never re-stamped.
        let proof = backend.verify_proof(record);
        if !proof.status.is_valid() {
            record_renewal(
                SignOutcome::ProofInvalid,
                proof.reason,
                Some(&proof),
                bucket,
            );
            return RenewalOutcome::Failed(RenewalError::ProofInvalid(proof.status, proof.reason));
        }
        match backend.append_renewal(record) {
            Ok(receipt) => {
                record_renewal(SignOutcome::Renewed, None, Some(&proof), bucket);
                RenewalOutcome::Renewed(receipt)
            }
            Err(error) => {
                let reason = match error {
                    RenewalError::ProofInvalid(_, reason) => reason,
                    RenewalError::Unavailable(reason) => Some(reason),
                };
                record_renewal(failure_outcome(error), reason, Some(&proof), bucket);
                RenewalOutcome::Failed(error)
            }
        }
    }
}

/// Telemetry outcome for a renewal the backend could not complete. Only a proof that
/// failed verification is `proof_invalid`; a collection or TSA outage is `unavailable`.
const fn failure_outcome(error: RenewalError) -> SignOutcome {
    match error {
        RenewalError::ProofInvalid(..) => SignOutcome::ProofInvalid,
        RenewalError::Unavailable(_) => SignOutcome::Unavailable,
    }
}

fn record_renewal(
    outcome: SignOutcome,
    reason: Option<VerificationReason>,
    proof: Option<&ProofCheck>,
    bucket: EvidenceAgeBucket,
) {
    tracing::info!(
        name: "archive.renew",
        outcome = outcome.as_str(),
        reason = reason.map_or("none", VerificationReason::as_str),
        policy_version = proof.map_or(0, |p| p.policy_version),
        trust_version = proof.map_or(0, |p| p.trust_version),
        evidence_age_bucket = bucket.as_str(),
        "archive renewal pass"
    );
}

/// Kill switch for new signatures. Verification and archive renewal stay available.
#[derive(Debug, Default)]
pub struct IssuanceGate {
    suspended: AtomicBool,
}

/// New signing is suspended by the operator.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct IssuanceSuspended;

impl IssuanceGate {
    pub const fn new() -> Self {
        Self {
            suspended: AtomicBool::new(false),
        }
    }

    pub fn suspend(&self) {
        self.suspended.store(true, Ordering::SeqCst);
    }

    pub fn resume(&self) {
        self.suspended.store(false, Ordering::SeqCst);
    }

    pub fn is_suspended(&self) -> bool {
        self.suspended.load(Ordering::SeqCst)
    }

    /// Call before preparing signed attributes or contacting the custodian.
    pub fn check_issuance(&self) -> Result<(), IssuanceSuspended> {
        if self.is_suspended() {
            tracing::info!(
                name: "pki.attrs",
                outcome = SignOutcome::Suspended.as_str(),
                "issuance suspended"
            );
            Err(IssuanceSuspended)
        } else {
            Ok(())
        }
    }

    /// Verification never depends on the kill switch.
    pub const fn verification_allowed(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    const NOW: u64 = 1_797_552_000;
    const DAY: u64 = 86_400;

    fn report(status: VerificationStatus) -> SignatureReport {
        let mut revision = maktab_protocol::sign::RevisionReport::not_checked(
            1,
            maktab_protocol::sign::SignatureKind::Approval,
        );
        revision.structure = status;
        SignatureReport::new(vec![revision])
    }

    fn entry(version: u64, trust: u64, policy: u64) -> CachedReport {
        CachedReport {
            workspace_id: Uuid::from_u128(1),
            artifact: ArtifactId(Uuid::from_u128(2)),
            artifact_version: version,
            digest: ArtifactDigest([7; 32]),
            policy_version: policy,
            trust_version: trust,
            checked_at: UnixTime(NOW),
            valid_until: UnixTime(NOW + DAY),
            report: report(VerificationStatus::Valid),
        }
    }

    fn lookup(version: u64, now: u64) -> CacheLookup {
        CacheLookup {
            workspace_id: Uuid::from_u128(1),
            authorized: true,
            artifact: ArtifactId(Uuid::from_u128(2)),
            artifact_version: version,
            digest: ArtifactDigest([7; 32]),
            now: UnixTime(now),
        }
    }

    #[test]
    fn cache_hits_require_authorization_version_and_freshness() {
        let cache = ReportCache::new(7, 3);
        assert!(cache.insert(entry(4, 7, 3)));
        assert!(cache.get(&lookup(4, NOW + 60)).is_ok());
        let mut denied = lookup(4, NOW + 60);
        denied.authorized = false;
        assert_eq!(cache.get(&denied), Err(CacheMiss::Unauthorized));
        let mut other_workspace = lookup(4, NOW + 60);
        other_workspace.workspace_id = Uuid::from_u128(9);
        assert_eq!(cache.get(&other_workspace), Err(CacheMiss::Absent));
        assert_eq!(cache.get(&lookup(4, NOW + DAY)), Err(CacheMiss::Expired));
        assert!(cache.is_empty());

        assert!(cache.insert(entry(4, 7, 3)));
        assert_eq!(cache.get(&lookup(5, NOW)), Err(CacheMiss::VersionChanged));
        assert!(cache.is_empty());
    }

    #[test]
    fn trust_policy_artifact_and_revocation_changes_invalidate() {
        let cache = ReportCache::new(7, 3);
        assert!(!cache.insert(entry(4, 6, 3)), "stale trust version refused");
        assert!(cache.insert(entry(4, 7, 3)));
        cache.replace_trust(8, 3);
        assert_eq!(cache.get(&lookup(4, NOW)), Err(CacheMiss::Absent));

        assert!(cache.insert(entry(4, 8, 3)));
        cache.replace_trust(8, 4);
        assert!(cache.is_empty());

        assert!(cache.insert(entry(4, 8, 4)));
        cache.invalidate_artifact(Uuid::from_u128(1), ArtifactId(Uuid::from_u128(2)));
        assert!(cache.is_empty());

        assert!(cache.insert(entry(4, 8, 4)));
        cache.revocation_alert();
        assert!(cache.is_empty());

        assert!(cache.insert(entry(4, 8, 4)));
        cache.sweep(UnixTime(NOW + DAY));
        assert!(cache.is_empty());
    }

    struct Backend {
        proof: VerificationStatus,
        append: Result<RenewalReceipt, RenewalError>,
        appended: AtomicUsize,
    }

    impl ArchiveBackend for Backend {
        fn verify_proof(&self, _: &ArchiveRecord) -> ProofCheck {
            ProofCheck {
                status: self.proof,
                reason: (!self.proof.is_valid()).then_some(VerificationReason::TimestampUntrusted),
                policy_version: 3,
                trust_version: 7,
            }
        }

        fn append_renewal(&self, _: &ArchiveRecord) -> Result<RenewalReceipt, RenewalError> {
            self.appended.fetch_add(1, Ordering::SeqCst);
            self.append.clone()
        }
    }

    fn record() -> ArchiveRecord {
        ArchiveRecord {
            workspace_id: Uuid::from_u128(1),
            artifact: ArtifactId(Uuid::from_u128(2)),
            artifact_version: 4,
            evidence_expiries: vec![UnixTime(NOW + 90 * DAY), UnixTime(NOW + 40 * DAY)],
            algorithm_deadline: Some(UnixTime(NOW + 400 * DAY)),
            newest_evidence: Some(UnixTime(NOW - 2 * DAY)),
        }
    }

    fn backend(proof: VerificationStatus) -> Backend {
        Backend {
            proof,
            append: Ok(RenewalReceipt {
                artifact_version: 5,
                evidence_expiries: vec![UnixTime(NOW + 700 * DAY)],
            }),
            appended: AtomicUsize::new(0),
        }
    }

    #[test]
    fn renewal_is_scheduled_before_the_earliest_deadline() {
        let scheduler = RenewalScheduler::new(30 * DAY);
        let record = record();
        assert_eq!(scheduler.due_at(&record), UnixTime(NOW + 10 * DAY));
        let healthy = backend(VerificationStatus::Valid);
        assert_eq!(
            scheduler.run(&record, &healthy, UnixTime(NOW)),
            RenewalOutcome::NotDue {
                due_at: UnixTime(NOW + 10 * DAY)
            }
        );
        assert_eq!(healthy.appended.load(Ordering::SeqCst), 0);
        match scheduler.run(&record, &healthy, UnixTime(NOW + 10 * DAY)) {
            RenewalOutcome::Renewed(receipt) => assert_eq!(receipt.artifact_version, 5),
            other => panic!("expected renewal, got {other:?}"),
        }
        assert_eq!(healthy.appended.load(Ordering::SeqCst), 1);

        let mut unknown = record.clone();
        unknown.evidence_expiries.clear();
        unknown.algorithm_deadline = None;
        assert_eq!(scheduler.due_at(&unknown), UnixTime(0));
    }

    #[test]
    fn a_failed_old_proof_is_never_renewed_over() {
        let scheduler = RenewalScheduler::new(30 * DAY);
        let broken = backend(VerificationStatus::Indeterminate);
        assert_eq!(
            scheduler.run(&record(), &broken, UnixTime(NOW + 20 * DAY)),
            RenewalOutcome::Failed(RenewalError::ProofInvalid(
                VerificationStatus::Indeterminate,
                Some(VerificationReason::TimestampUntrusted)
            ))
        );
        assert_eq!(broken.appended.load(Ordering::SeqCst), 0);

        let mut offline = backend(VerificationStatus::Valid);
        offline.append = Err(RenewalError::Unavailable(
            VerificationReason::TimestampMissing,
        ));
        assert_eq!(
            scheduler.run(&record(), &offline, UnixTime(NOW + 20 * DAY)),
            RenewalOutcome::Failed(RenewalError::Unavailable(
                VerificationReason::TimestampMissing
            ))
        );
    }

    #[test]
    fn renewal_failures_are_logged_by_cause() {
        let unavailable = failure_outcome(RenewalError::Unavailable(
            VerificationReason::TimestampMissing,
        ));
        assert_eq!(unavailable, SignOutcome::Unavailable);
        assert_eq!(
            SignOutcome::from_code(unavailable.as_str()),
            Some(SignOutcome::Unavailable)
        );
        assert_eq!(
            failure_outcome(RenewalError::ProofInvalid(
                VerificationStatus::Invalid,
                Some(VerificationReason::Revoked)
            )),
            SignOutcome::ProofInvalid
        );
    }

    #[test]
    fn kill_switch_blocks_issuance_but_not_verification_or_renewal() {
        let gate = IssuanceGate::new();
        assert_eq!(gate.check_issuance(), Ok(()));
        gate.suspend();
        assert!(gate.is_suspended());
        assert_eq!(gate.check_issuance(), Err(IssuanceSuspended));
        assert!(gate.verification_allowed());
        let healthy = backend(VerificationStatus::Valid);
        assert!(matches!(
            RenewalScheduler::new(30 * DAY).run(&record(), &healthy, UnixTime(NOW + 20 * DAY)),
            RenewalOutcome::Renewed(_)
        ));
        gate.resume();
        assert_eq!(gate.check_issuance(), Ok(()));
    }
}
