//! Per-tenant hash chain of audit records.
//!
//! Each regional tenant has one chain; events that happen before a tenant is known go to
//! the reserved pre-auth partition. [`AuditStore::append`] is the single restricted
//! append path: under the head lock it allocates the next gap-free sequence number,
//! links the record to its predecessor and moves the head, all in one step. A logical
//! event has one deduplication key, so a retry appends nothing and returns the original.
//!
//! [`verify`] is independent of the store: it recomputes every hash and link from the
//! records it is given and compares them with the signed, externally archived
//! checkpoints. Everything up to the newest valid checkpoint is anchored. The tail after
//! it is reported as unanchored, because a privileged writer could still rewrite it.

use super::checkpoint::{KeyHistory, Segment};
use crate::clock::Clock;
use crate::upload::telemetry::{self, UploadTrace};
use maktab_crypto::audit::{checkpoint_bytes, entry_hash, verify_checkpoint};
use maktab_protocol::audit::{
    AuditEntryInput, AuditEventCode, AuditFinding, AuditHead, AuditOutcome, AuditRecord,
    Checkpoint, AUDIT_POLICY_VER, CHECKPOINT_STALE_SECS, GENESIS_HASH, PRE_AUTH_TENANT,
};
use maktab_protocol::upload::{UploadOutcome, UploadReason};
use maktab_protocol::{ActorId, HomeRegion, OperationId, TenantId};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use uuid::Uuid;

/// Most records returned by one audited read.
pub const MAX_READ_RECORDS: usize = 1_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AuditError {
    /// The regional audit store is unreachable. Sensitive work fails closed.
    Unavailable,
    /// The chain has a gap or its newest checkpoint is stale: sensitive writes freeze.
    Frozen,
    /// The reader is not an approved auditor with multi-factor authentication.
    Denied,
}

/// One stored record with the hash the next record links to.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StoredEntry {
    pub record: AuditRecord,
    pub entry_hash: [u8; 32],
}

/// Result of an append.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Appended {
    New(StoredEntry),
    /// The same logical event was already recorded.
    Duplicate(StoredEntry),
}

impl Appended {
    pub fn entry(&self) -> &StoredEntry {
        match self {
            Self::New(entry) | Self::Duplicate(entry) => entry,
        }
    }
}

/// Regional audit tables (`audit_head`, `audit_entries`, `audit_checkpoints`).
pub trait AuditStore: Send + Sync {
    /// Lock the head, allocate the next sequence and append, atomically.
    fn append(
        &self,
        region: HomeRegion,
        input: &AuditEntryInput,
        time_ms: u64,
    ) -> Result<Appended, AuditError>;
    fn head(&self, region: HomeRegion, tenant: TenantId) -> Result<AuditHead, AuditError>;
    /// Records with `seq > after`, in sequence order, at most `limit`.
    fn entries(
        &self,
        region: HomeRegion,
        tenant: TenantId,
        after: u64,
        limit: usize,
    ) -> Result<Vec<StoredEntry>, AuditError>;
    /// Every chain of the region, including the pre-auth partition.
    fn tenants(&self, region: HomeRegion) -> Result<Vec<TenantId>, AuditError>;
    /// Time of the first record of a chain, if any.
    fn started_ms(&self, region: HomeRegion, tenant: TenantId) -> Result<Option<u64>, AuditError>;
    fn put_checkpoint(&self, checkpoint: Checkpoint) -> Result<(), AuditError>;
    fn checkpoints(
        &self,
        region: HomeRegion,
        tenant: TenantId,
    ) -> Result<Vec<Checkpoint>, AuditError>;
}

type ChainKey = (HomeRegion, TenantId);

#[derive(Clone, Default)]
struct Chain {
    entries: Vec<StoredEntry>,
    head: Option<AuditHead>,
    dedup: HashMap<(OperationId, AuditEventCode, Uuid), u64>,
    checkpoints: Vec<Checkpoint>,
}

#[derive(Clone, Default)]
struct State {
    chains: HashMap<ChainKey, Chain>,
    unavailable: bool,
}

/// Point-in-time copy of the regional audit tables, as restored from a backup.
#[derive(Clone)]
pub struct AuditBackup(State);

/// Lock-protected in-memory audit store modelling `migrations/0605_quarantine_audit.sql`.
#[derive(Default)]
pub struct InMemoryAuditStore {
    state: Mutex<State>,
}

impl InMemoryAuditStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn backup(&self) -> AuditBackup {
        AuditBackup(self.admin().clone())
    }

    pub fn restore(backup: &AuditBackup) -> Self {
        let mut state = backup.0.clone();
        state.unavailable = false;
        Self {
            state: Mutex::new(state),
        }
    }

    /// Rebuild one chain from verified write-once segments (disaster reconciliation).
    pub fn from_segments(segments: &[Segment]) -> Self {
        let store = Self::new();
        {
            let mut state = store.admin();
            for segment in segments {
                let checkpoint = &segment.checkpoint;
                let chain = state
                    .chains
                    .entry((checkpoint.region, checkpoint.tenant))
                    .or_default();
                for entry in &segment.entries {
                    if entry.record.seq == chain.entries.len() as u64 + 1 {
                        let input = input_of(&entry.record);
                        chain.dedup.insert(input.dedup_key(), entry.record.seq);
                        chain.entries.push(*entry);
                    }
                }
                chain.head = chain.entries.last().map(|entry| AuditHead {
                    seq: entry.record.seq,
                    hash: entry.entry_hash,
                });
                chain.checkpoints.push(checkpoint.clone());
            }
        }
        store
    }

    fn admin(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn lock(&self) -> Result<MutexGuard<'_, State>, AuditError> {
        let state = self.admin();
        if state.unavailable {
            return Err(AuditError::Unavailable);
        }
        Ok(state)
    }

    pub fn set_unavailable(&self, unavailable: bool) {
        self.admin().unavailable = unavailable;
    }

    /// Privileged rewrite of stored rows, used to prove that verification detects it.
    pub fn tamper(
        &self,
        region: HomeRegion,
        tenant: TenantId,
        mutate: impl FnOnce(&mut Vec<StoredEntry>, &mut Option<AuditHead>, &mut Vec<Checkpoint>),
    ) {
        let mut state = self.admin();
        let chain = state.chains.entry((region, tenant)).or_default();
        mutate(&mut chain.entries, &mut chain.head, &mut chain.checkpoints);
    }
}

fn input_of(record: &AuditRecord) -> AuditEntryInput {
    AuditEntryInput {
        tenant: record.tenant,
        actor_id: record.actor_id,
        event: record.event,
        target_id: record.target_id,
        outcome: record.outcome,
        op_id: record.op_id,
    }
}

impl AuditStore for InMemoryAuditStore {
    fn append(
        &self,
        region: HomeRegion,
        input: &AuditEntryInput,
        time_ms: u64,
    ) -> Result<Appended, AuditError> {
        let mut state = self.lock()?;
        let chain = state.chains.entry((region, input.tenant)).or_default();
        if let Some(seq) = chain.dedup.get(&input.dedup_key()) {
            if let Some(entry) = chain.entries.iter().find(|entry| entry.record.seq == *seq) {
                return Ok(Appended::Duplicate(*entry));
            }
        }
        let head = chain.head.unwrap_or(AuditHead::GENESIS);
        let record = AuditRecord {
            region,
            tenant: input.tenant,
            seq: head.seq + 1,
            prev_hash: head.hash,
            time_ms,
            actor_id: input.actor_id,
            event: input.event,
            target_id: input.target_id,
            outcome: input.outcome,
            policy_ver: AUDIT_POLICY_VER,
            op_id: input.op_id,
        };
        let entry = StoredEntry {
            record,
            entry_hash: entry_hash(&record),
        };
        chain.entries.push(entry);
        chain.head = Some(AuditHead {
            seq: record.seq,
            hash: entry.entry_hash,
        });
        chain.dedup.insert(input.dedup_key(), record.seq);
        Ok(Appended::New(entry))
    }

    fn head(&self, region: HomeRegion, tenant: TenantId) -> Result<AuditHead, AuditError> {
        let state = self.lock()?;
        Ok(state
            .chains
            .get(&(region, tenant))
            .and_then(|chain| chain.head)
            .unwrap_or(AuditHead::GENESIS))
    }

    fn entries(
        &self,
        region: HomeRegion,
        tenant: TenantId,
        after: u64,
        limit: usize,
    ) -> Result<Vec<StoredEntry>, AuditError> {
        let state = self.lock()?;
        Ok(state
            .chains
            .get(&(region, tenant))
            .map(|chain| {
                chain
                    .entries
                    .iter()
                    .filter(|entry| entry.record.seq > after)
                    .take(limit)
                    .copied()
                    .collect()
            })
            .unwrap_or_default())
    }

    fn tenants(&self, region: HomeRegion) -> Result<Vec<TenantId>, AuditError> {
        let state = self.lock()?;
        let mut tenants: Vec<TenantId> = state
            .chains
            .keys()
            .filter(|(chain_region, _)| *chain_region == region)
            .map(|(_, tenant)| *tenant)
            .collect();
        if !tenants.contains(&PRE_AUTH_TENANT) {
            tenants.push(PRE_AUTH_TENANT);
        }
        tenants.sort_by_key(|tenant| tenant.0);
        Ok(tenants)
    }

    fn started_ms(&self, region: HomeRegion, tenant: TenantId) -> Result<Option<u64>, AuditError> {
        let state = self.lock()?;
        Ok(state
            .chains
            .get(&(region, tenant))
            .and_then(|chain| chain.entries.first())
            .map(|entry| entry.record.time_ms))
    }

    fn put_checkpoint(&self, checkpoint: Checkpoint) -> Result<(), AuditError> {
        let mut state = self.lock()?;
        state
            .chains
            .entry((checkpoint.region, checkpoint.tenant))
            .or_default()
            .checkpoints
            .push(checkpoint);
        Ok(())
    }

    fn checkpoints(
        &self,
        region: HomeRegion,
        tenant: TenantId,
    ) -> Result<Vec<Checkpoint>, AuditError> {
        let state = self.lock()?;
        Ok(state
            .chains
            .get(&(region, tenant))
            .map(|chain| chain.checkpoints.clone())
            .unwrap_or_default())
    }
}

/// Who asks to read audit records. Built from an authenticated session and the regional
/// auditor allowlist.
#[derive(Clone, Copy, Debug)]
pub struct AuditReader {
    pub tenant: TenantId,
    pub actor: ActorId,
    /// The actor is on the approved auditor list of this tenant.
    pub approved: bool,
    /// The session holds recent multi-factor or passkey authentication.
    pub mfa: bool,
    pub op_id: OperationId,
}

/// The regional audit chain service.
#[derive(Clone)]
pub struct AuditChain {
    region: HomeRegion,
    store: Arc<dyn AuditStore>,
    clock: Arc<dyn Clock>,
}

impl AuditChain {
    pub fn new(region: HomeRegion, store: Arc<dyn AuditStore>, clock: Arc<dyn Clock>) -> Self {
        Self {
            region,
            store,
            clock,
        }
    }

    pub fn region(&self) -> HomeRegion {
        self.region
    }

    pub fn store(&self) -> &Arc<dyn AuditStore> {
        &self.store
    }

    /// Append one event. Called in the same transaction as the state change it records;
    /// a denial is appended on its own after the refused work rolled back.
    pub fn append(&self, input: &AuditEntryInput) -> Result<AuditRecord, AuditError> {
        let _span = tracing::info_span!("audit.append").entered();
        self.store
            .append(self.region, input, self.clock.now_ms())
            .map(|appended| appended.entry().record)
    }

    /// Append an event that happened before any tenant was known.
    pub fn append_pre_auth(
        &self,
        event: AuditEventCode,
        outcome: AuditOutcome,
        op_id: OperationId,
    ) -> Result<AuditRecord, AuditError> {
        self.append(&AuditEntryInput {
            tenant: PRE_AUTH_TENANT,
            actor_id: Uuid::nil(),
            event,
            target_id: Uuid::nil(),
            outcome,
            op_id,
        })
    }

    pub fn head(&self, tenant: TenantId) -> Result<AuditHead, AuditError> {
        self.store.head(self.region, tenant)
    }

    /// Whether the newest checkpoint of a chain is older than the stale limit. A chain
    /// with no checkpoint is measured from its first record.
    pub fn is_stale(&self, tenant: TenantId) -> Result<bool, AuditError> {
        let newest = self
            .store
            .checkpoints(self.region, tenant)?
            .iter()
            .map(|checkpoint| checkpoint.at_ms)
            .max();
        let baseline = match newest {
            Some(at_ms) => Some(at_ms),
            None => self.store.started_ms(self.region, tenant)?,
        };
        let now_ms = self.clock.now_ms();
        Ok(baseline
            .is_some_and(|at_ms| now_ms.saturating_sub(at_ms) > CHECKPOINT_STALE_SECS * 1_000))
    }

    /// Gate of sensitive writes: refuse while the chain cannot be anchored in time.
    pub fn ensure_writable(&self, tenant: TenantId) -> Result<(), AuditError> {
        let trace = UploadTrace::tenant(self.region, Some(tenant));
        match self.is_stale(tenant) {
            Ok(false) => Ok(()),
            Ok(true) => {
                telemetry::checkpoint(&trace, UploadOutcome::Frozen, UploadReason::Stale);
                Err(AuditError::Frozen)
            }
            Err(error) => {
                telemetry::checkpoint(&trace, UploadOutcome::Unavailable, UploadReason::Store);
                Err(error)
            }
        }
    }

    /// Read records for an approved auditor. The read itself is recorded first; a refused
    /// read is recorded as a denial.
    pub fn read(
        &self,
        reader: &AuditReader,
        after: u64,
        limit: usize,
    ) -> Result<Vec<StoredEntry>, AuditError> {
        let _span = tracing::info_span!("audit.read").entered();
        let allowed = reader.approved && reader.mfa;
        self.append(&AuditEntryInput {
            tenant: reader.tenant,
            actor_id: reader.actor.0,
            event: AuditEventCode::AuditRead,
            target_id: Uuid::nil(),
            outcome: if allowed {
                AuditOutcome::Success
            } else {
                AuditOutcome::Denied
            },
            op_id: reader.op_id,
        })?;
        if !allowed {
            return Err(AuditError::Denied);
        }
        self.store.entries(
            self.region,
            reader.tenant,
            after,
            limit.min(MAX_READ_RECORDS),
        )
    }
}

/// Result of an independent verification of one chain.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct VerifyReport {
    /// What is wrong, with the sequence number where it was noticed.
    pub findings: Vec<(AuditFinding, u64)>,
    /// Last sequence number covered by a valid archived checkpoint.
    pub anchored_seq: u64,
    /// Last sequence number of the chain as stored.
    pub head_seq: u64,
}

impl VerifyReport {
    pub fn is_clean(&self) -> bool {
        self.findings.is_empty()
    }

    /// Records after the newest valid checkpoint. They are not yet protected against a
    /// privileged rewrite.
    pub fn unanchored(&self) -> u64 {
        self.head_seq.saturating_sub(self.anchored_seq)
    }

    pub fn has(&self, finding: AuditFinding) -> bool {
        self.findings.iter().any(|(found, _)| *found == finding)
    }
}

/// Everything a verifier needs. `archive` comes from separately administered write-once
/// storage and `keys` from the retained public key history; neither is read from the
/// database under test.
pub struct VerifyInput<'a> {
    pub region: HomeRegion,
    pub tenant: TenantId,
    pub entries: &'a [StoredEntry],
    pub head: AuditHead,
    pub checkpoints: &'a [Checkpoint],
    pub archive: &'a [Segment],
    pub keys: &'a KeyHistory,
    pub now_ms: u64,
}

/// Independently verify sequence, links, head, signatures, key history, heartbeat and
/// the external anchors of one chain.
pub fn verify(input: &VerifyInput<'_>) -> VerifyReport {
    let mut report = VerifyReport::default();
    let mut find = |finding: AuditFinding, seq: u64| report.findings.push((finding, seq));
    let mut hashes: HashMap<u64, [u8; 32]> = HashMap::new();
    let mut expected_seq = 1u64;
    let mut prev_hash = GENESIS_HASH;
    let mut last = AuditHead::GENESIS;
    for entry in input.entries {
        let record = &entry.record;
        let seq = record.seq;
        let computed = entry_hash(record);
        let foreign = record.region != input.region || record.tenant != input.tenant;
        if computed != entry.entry_hash || foreign {
            find(AuditFinding::Edited, seq);
        }
        if seq < expected_seq {
            find(AuditFinding::Fork, seq);
            continue;
        }
        if seq > expected_seq {
            find(AuditFinding::Gap, expected_seq);
        } else if record.prev_hash != prev_hash {
            find(AuditFinding::Reordered, seq);
        }
        hashes.insert(seq, computed);
        expected_seq = seq + 1;
        prev_hash = computed;
        last = AuditHead {
            seq,
            hash: computed,
        };
    }
    if input.head != last {
        find(AuditFinding::HeadMismatch, input.head.seq);
    }
    let mut anchored_seq = 0;
    let mut previous_at: Option<u64> = None;
    for segment in input.archive {
        let checkpoint = &segment.checkpoint;
        let seq = checkpoint.seq;
        if checkpoint.region != input.region || checkpoint.tenant != input.tenant {
            find(AuditFinding::ArchiveMismatch, seq);
            continue;
        }
        let Some(public_key) = input.keys.key_at(&checkpoint.kid, checkpoint.at_ms) else {
            find(AuditFinding::StaleSigner, seq);
            continue;
        };
        let message = checkpoint_bytes(
            checkpoint.region,
            checkpoint.tenant,
            seq,
            &checkpoint.hash,
            checkpoint.at_ms,
        );
        if !verify_checkpoint(&public_key, &message, &checkpoint.signature) {
            find(AuditFinding::BadSignature, seq);
            continue;
        }
        if !input.checkpoints.contains(checkpoint) {
            find(AuditFinding::ArchiveMismatch, seq);
        }
        if let Some(before) = previous_at {
            if checkpoint.at_ms.saturating_sub(before) > CHECKPOINT_STALE_SECS * 1_000 {
                find(AuditFinding::MissingHeartbeat, seq);
            }
        }
        previous_at = Some(previous_at.map_or(checkpoint.at_ms, |at| at.max(checkpoint.at_ms)));
        let stored = if seq == 0 {
            Some(GENESIS_HASH)
        } else {
            hashes.get(&seq).copied()
        };
        match stored {
            Some(hash) if hash == checkpoint.hash => anchored_seq = anchored_seq.max(seq),
            Some(_) => find(AuditFinding::AnchorMismatch, seq),
            None if seq > last.seq => find(AuditFinding::SuffixLost, seq),
            None => find(AuditFinding::AnchorMismatch, seq),
        }
        // The sealed segment must match the stored records it anchors.
        for archived in &segment.entries {
            let matches = hashes
                .get(&archived.record.seq)
                .is_some_and(|hash| *hash == archived.entry_hash);
            if !matches && archived.record.seq <= last.seq {
                find(AuditFinding::AnchorMismatch, archived.record.seq);
            }
        }
    }
    for checkpoint in input.checkpoints {
        let archived = input
            .archive
            .iter()
            .any(|segment| segment.checkpoint == *checkpoint);
        if !archived {
            find(AuditFinding::ArchiveMismatch, checkpoint.seq);
        }
    }
    let silent = match previous_at {
        Some(at_ms) => input.now_ms.saturating_sub(at_ms) > CHECKPOINT_STALE_SECS * 1_000,
        // No checkpoint at all is a missing heartbeat once anything was recorded.
        None => !input.entries.is_empty(),
    };
    if silent {
        find(AuditFinding::MissingHeartbeat, last.seq);
    }
    report
        .findings
        .sort_by_key(|(finding, seq)| (*seq, finding.as_str()));
    report.findings.dedup();
    report.anchored_seq = anchored_seq;
    report.head_seq = last.seq;
    report
}
