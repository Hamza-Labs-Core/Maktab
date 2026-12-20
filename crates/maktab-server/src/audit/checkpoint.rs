//! Signed audit checkpoints and the write-once regional archive.
//!
//! Every minute, or after 1,000 unanchored records, whichever comes first, the
//! checkpointer signs the head tuple `(domain, region, tenant, sequence, hash, time)` of
//! each chain with a dedicated regional Ed25519 key and copies the checkpoint plus the
//! sealed segment of new records to separately administered write-once storage. It signs
//! idle chains too, so a missing checkpoint is always a signal.
//!
//! The signing key sits behind [`CheckpointSigner`]. Production resolves a regional HSM
//! key by configuration name; [`LocalCheckpointSigner`] is for development and tests and
//! is refused in production. The signer, the archive and the chain must share one region.

use super::chain::{AuditError, AuditStore, StoredEntry};
use crate::clock::Clock;
use crate::upload::telemetry::{self, UploadTrace};
use maktab_crypto::audit::{checkpoint_bytes, CheckpointKey, PUBLIC_KEY_BYTES};
use maktab_protocol::audit::{
    Checkpoint, CHECKPOINT_INTERVAL_SECS, CHECKPOINT_MAX_RECORDS, RETENTION_SECS,
};
use maktab_protocol::auth::{AuthEnvironment, UnixTime};
use maktab_protocol::upload::{UploadOutcome, UploadReason};
use maktab_protocol::{HomeRegion, TenantId};
use std::collections::HashSet;
use std::sync::{Arc, Mutex, MutexGuard};

/// Key identifier prefix of the local development signer.
pub const LOCAL_SIGNER_PREFIX: &str = "local/";
/// Most records sealed into one archived segment.
const MAX_SEGMENT_RECORDS: usize = 100_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CheckpointError {
    /// The audit store, the signer or the archive is unreachable.
    Unavailable,
    /// The signer, the archive or the key belongs to another region, or the local signer
    /// was configured for production.
    Residency,
    /// The archive already holds different bytes for this checkpoint.
    Immutable,
}

impl From<AuditError> for CheckpointError {
    fn from(_: AuditError) -> Self {
        Self::Unavailable
    }
}

/// Dedicated regional checkpoint signing key (an HSM key in production).
pub trait CheckpointSigner: Send + Sync {
    fn region(&self) -> HomeRegion;
    /// Identifier of the current key in the retained key history.
    fn kid(&self) -> String;
    fn sign(&self, message: &[u8]) -> Result<Vec<u8>, CheckpointError>;
}

/// In-process Ed25519 signer for development and tests.
pub struct LocalCheckpointSigner {
    region: HomeRegion,
    kid: String,
    key: CheckpointKey,
}

impl LocalCheckpointSigner {
    /// `name` becomes the key identifier `local/<name>`.
    pub fn new(region: HomeRegion, name: &str, seed: &[u8; 32]) -> Self {
        Self {
            region,
            kid: format!("{LOCAL_SIGNER_PREFIX}{name}"),
            key: CheckpointKey::from_seed(seed),
        }
    }

    pub fn public_key(&self) -> [u8; PUBLIC_KEY_BYTES] {
        self.key.public_key()
    }
}

impl core::fmt::Debug for LocalCheckpointSigner {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("LocalCheckpointSigner")
            .field("region", &self.region)
            .finish_non_exhaustive()
    }
}

impl CheckpointSigner for LocalCheckpointSigner {
    fn region(&self) -> HomeRegion {
        self.region
    }

    fn kid(&self) -> String {
        self.kid.clone()
    }

    fn sign(&self, message: &[u8]) -> Result<Vec<u8>, CheckpointError> {
        Ok(self.key.sign(message).to_vec())
    }
}

/// One signing key and the period it was valid for.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct KeyEpoch {
    pub kid: String,
    pub public_key: [u8; PUBLIC_KEY_BYTES],
    pub valid_from_ms: u64,
    /// `None` while the key is current.
    pub valid_until_ms: Option<u64>,
}

/// Retained public keys across rotations. A checkpoint verifies only under the key that
/// was valid when it was signed.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct KeyHistory(Vec<KeyEpoch>);

impl KeyHistory {
    pub fn new() -> Self {
        Self::default()
    }

    /// Start a key at `from_ms`. The previous current key ends there.
    pub fn rotate(&mut self, kid: &str, public_key: [u8; PUBLIC_KEY_BYTES], from_ms: u64) {
        for epoch in &mut self.0 {
            if epoch.valid_until_ms.is_none() {
                epoch.valid_until_ms = Some(from_ms);
            }
        }
        self.0.push(KeyEpoch {
            kid: kid.to_owned(),
            public_key,
            valid_from_ms: from_ms,
            valid_until_ms: None,
        });
    }

    /// Public key of `kid` if it was valid at `at_ms`.
    pub fn key_at(&self, kid: &str, at_ms: u64) -> Option<[u8; PUBLIC_KEY_BYTES]> {
        self.0
            .iter()
            .find(|epoch| {
                epoch.kid == kid
                    && epoch.valid_from_ms <= at_ms
                    && epoch.valid_until_ms.is_none_or(|until| at_ms < until)
            })
            .map(|epoch| epoch.public_key)
    }

    pub fn epochs(&self) -> &[KeyEpoch] {
        &self.0
    }
}

/// One archived checkpoint with the sealed records it newly anchors.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Segment {
    pub checkpoint: Checkpoint,
    /// Records after the previous checkpoint up to this one. Empty for a heartbeat.
    pub entries: Vec<StoredEntry>,
    /// Earliest deletion time. Holds and policy may extend it.
    pub retain_until: UnixTime,
}

/// Separately administered regional write-once storage.
pub trait WormArchive: Send + Sync {
    fn region(&self) -> HomeRegion;
    /// Store a segment. Identical bytes may be repeated; anything else is refused.
    fn put(&self, segment: &Segment) -> Result<(), CheckpointError>;
    /// Every retained segment of one chain, oldest first.
    fn segments(
        &self,
        region: HomeRegion,
        tenant: TenantId,
    ) -> Result<Vec<Segment>, CheckpointError>;
}

#[derive(Default)]
struct ArchiveState {
    segments: Vec<Segment>,
    holds: HashSet<TenantId>,
    unavailable: bool,
}

/// In-memory write-once archive for tests.
pub struct InMemoryWormArchive {
    region: HomeRegion,
    state: Mutex<ArchiveState>,
}

impl InMemoryWormArchive {
    pub fn new(region: HomeRegion) -> Self {
        Self {
            region,
            state: Mutex::new(ArchiveState::default()),
        }
    }

    fn admin(&self) -> MutexGuard<'_, ArchiveState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn set_unavailable(&self, unavailable: bool) {
        self.admin().unavailable = unavailable;
    }

    pub fn set_hold(&self, tenant: TenantId, hold: bool) {
        let mut state = self.admin();
        if hold {
            state.holds.insert(tenant);
        } else {
            state.holds.remove(&tenant);
        }
    }

    pub fn len(&self) -> usize {
        self.admin().segments.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Lifecycle deletion. A segment is kept until its retention ends, while its tenant
    /// is on hold, and always while it is the newest anchor of its chain, so the
    /// predecessor anchor of the next segment never disappears.
    pub fn purge(&self, now: UnixTime) -> usize {
        let mut state = self.admin();
        let before = state.segments.len();
        let holds = state.holds.clone();
        let newest: Vec<(TenantId, u64)> = state
            .segments
            .iter()
            .map(|segment| {
                let tenant = segment.checkpoint.tenant;
                let at_ms = state
                    .segments
                    .iter()
                    .filter(|other| other.checkpoint.tenant == tenant)
                    .map(|other| other.checkpoint.at_ms)
                    .max()
                    .unwrap_or_default();
                (tenant, at_ms)
            })
            .collect();
        state.segments.retain(|segment| {
            let checkpoint = &segment.checkpoint;
            now < segment.retain_until
                || holds.contains(&checkpoint.tenant)
                || newest.contains(&(checkpoint.tenant, checkpoint.at_ms))
        });
        before - state.segments.len()
    }
}

impl WormArchive for InMemoryWormArchive {
    fn region(&self) -> HomeRegion {
        self.region
    }

    fn put(&self, segment: &Segment) -> Result<(), CheckpointError> {
        if segment.checkpoint.region != self.region {
            return Err(CheckpointError::Residency);
        }
        let mut state = self.admin();
        if state.unavailable {
            return Err(CheckpointError::Unavailable);
        }
        let key = |segment: &Segment| {
            let checkpoint = &segment.checkpoint;
            (checkpoint.tenant, checkpoint.seq, checkpoint.at_ms)
        };
        let existing = state
            .segments
            .iter()
            .find(|stored| key(stored) == key(segment))
            .map(|stored| stored == segment);
        match existing {
            Some(true) => Ok(()),
            Some(false) => Err(CheckpointError::Immutable),
            None => {
                state.segments.push(segment.clone());
                Ok(())
            }
        }
    }

    fn segments(
        &self,
        region: HomeRegion,
        tenant: TenantId,
    ) -> Result<Vec<Segment>, CheckpointError> {
        if region != self.region {
            return Err(CheckpointError::Residency);
        }
        let state = self.admin();
        if state.unavailable {
            return Err(CheckpointError::Unavailable);
        }
        let mut segments: Vec<Segment> = state
            .segments
            .iter()
            .filter(|segment| segment.checkpoint.tenant == tenant)
            .cloned()
            .collect();
        segments.sort_by_key(|segment| (segment.checkpoint.at_ms, segment.checkpoint.seq));
        Ok(segments)
    }
}

/// Signs and archives checkpoints of every chain of one region.
#[derive(Clone)]
pub struct Checkpointer {
    region: HomeRegion,
    store: Arc<dyn AuditStore>,
    archive: Arc<dyn WormArchive>,
    signer: Arc<dyn CheckpointSigner>,
    clock: Arc<dyn Clock>,
}

impl Checkpointer {
    /// Residency guard: the signer and the archive must be in this region, and the local
    /// signer never runs in production.
    pub fn new(
        region: HomeRegion,
        environment: AuthEnvironment,
        store: Arc<dyn AuditStore>,
        archive: Arc<dyn WormArchive>,
        signer: Arc<dyn CheckpointSigner>,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, CheckpointError> {
        let local = signer.kid().starts_with(LOCAL_SIGNER_PREFIX);
        let production = environment == AuthEnvironment::Production;
        if signer.region() != region || archive.region() != region || (local && production) {
            tracing::error!(name: "audit.residency_rejected", region = region.as_str());
            return Err(CheckpointError::Residency);
        }
        Ok(Self {
            region,
            store,
            archive,
            signer,
            clock,
        })
    }

    /// Whether a chain needs a checkpoint now: none yet, a minute passed, or 1,000
    /// records are unanchored.
    pub fn is_due(&self, tenant: TenantId) -> Result<bool, CheckpointError> {
        let newest = self
            .store
            .checkpoints(self.region, tenant)?
            .into_iter()
            .max_by_key(|checkpoint| (checkpoint.at_ms, checkpoint.seq));
        let Some(newest) = newest else {
            return Ok(true);
        };
        let head = self.store.head(self.region, tenant)?;
        let elapsed_ms = self.clock.now_ms().saturating_sub(newest.at_ms);
        Ok(elapsed_ms >= CHECKPOINT_INTERVAL_SECS * 1_000
            || head.seq.saturating_sub(newest.seq) >= CHECKPOINT_MAX_RECORDS)
    }

    /// Sign the current head of one chain, archive it with its new records, then record
    /// the checkpoint.
    pub fn checkpoint(&self, tenant: TenantId) -> Result<Checkpoint, CheckpointError> {
        let _span = tracing::info_span!("audit.checkpoint").entered();
        let trace = UploadTrace::tenant(self.region, Some(tenant));
        let result = self.sign_and_archive(tenant);
        match &result {
            Ok(_) => telemetry::checkpoint(&trace, UploadOutcome::Anchored, UploadReason::None),
            Err(CheckpointError::Unavailable) => {
                telemetry::checkpoint(&trace, UploadOutcome::Unavailable, UploadReason::Store);
            }
            Err(_) => telemetry::checkpoint(&trace, UploadOutcome::Rejected, UploadReason::Changed),
        }
        result
    }

    fn sign_and_archive(&self, tenant: TenantId) -> Result<Checkpoint, CheckpointError> {
        let head = self.store.head(self.region, tenant)?;
        let anchored = self
            .store
            .checkpoints(self.region, tenant)?
            .iter()
            .map(|checkpoint| checkpoint.seq)
            .max()
            .unwrap_or_default();
        let entries: Vec<StoredEntry> = self
            .store
            .entries(self.region, tenant, anchored, MAX_SEGMENT_RECORDS)?
            .into_iter()
            .filter(|entry| entry.record.seq <= head.seq)
            .collect();
        let at_ms = self.clock.now_ms();
        let message = checkpoint_bytes(self.region, tenant, head.seq, &head.hash, at_ms);
        let checkpoint = Checkpoint {
            region: self.region,
            tenant,
            seq: head.seq,
            hash: head.hash,
            at_ms,
            kid: self.signer.kid(),
            signature: self.signer.sign(&message)?,
        };
        // Archive first: a checkpoint is never recorded without its external copy.
        self.archive.put(&Segment {
            checkpoint: checkpoint.clone(),
            entries,
            retain_until: UnixTime(at_ms / 1_000).plus(RETENTION_SECS),
        })?;
        self.store.put_checkpoint(checkpoint.clone())?;
        Ok(checkpoint)
    }

    /// Checkpoint every chain that is due, idle ones included. Returns how many were
    /// signed. One failing chain does not stop the others.
    pub fn tick(&self) -> Result<usize, CheckpointError> {
        let mut signed = 0;
        let mut failure = None;
        for tenant in self.store.tenants(self.region)? {
            match self
                .is_due(tenant)
                .and_then(|due| due.then(|| self.checkpoint(tenant)).transpose())
            {
                Ok(Some(_)) => signed += 1,
                Ok(None) => {}
                Err(error) => failure = Some(error),
            }
        }
        match failure {
            Some(error) if signed == 0 => Err(error),
            _ => Ok(signed),
        }
    }
}
