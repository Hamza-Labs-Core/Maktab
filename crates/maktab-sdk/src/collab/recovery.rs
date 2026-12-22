//! Shallow epoch mismatch recovery branches, receipt reconciliation, reviewed semantic
//! diffing, and authorized intent replay (`S05-02`).
//!
//! Invariants:
//! - On epoch mismatch (`RESET`), preserve the old base checkpoint + ENTIRE original
//!   unsent outbox as an encrypted, access-controlled [`RecoveryBranchRecord`] BEFORE
//!   installing the new epoch checkpoint with a fresh `PeerId` (atomically committed via
//!   `OfflineJournal::commit_epoch_reset_atomic`).
//! - Reconcile lost ACKs against server receipts with tri-state [`ReceiptLookup`]
//!   (`Found` / `Absent` / `Unavailable`) so already-committed or unverified ops are
//!   NEVER replayed twice while the full causal branch remains reconstructible.
//! - **NEVER** import pre-floor or old-epoch raw CRDT bytes into a shallow new-epoch document.
//! - Reapply reviewed intents only as NEW authorized operations with fresh `op_id`s, or
//!   save a permitted separate copy. No recovery path bypasses authorization.

use crate::journal::{
    JournalError, JournalScope, OfflineJournal, OutboxEntry, RecoveryBranchRecord,
};
use maktab_collab::engine::{EngineCapabilities, EngineConfig};
use maktab_collab::open_engine;
use maktab_collab::semantic::SemanticDoc;
use maktab_protocol::collab::{Checkpoint, CollabError, EntityId, Intent, PeerId, WireErrorCode};
use maktab_protocol::{DocumentId, DocumentRole, OperationId};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// Guard preventing pre-floor or old-epoch CRDT bytes from ever being imported into a
/// shallow or newer-epoch document.
pub fn guard_no_prefloor_import(
    doc_epoch: u32,
    doc_floor_lsn: u64,
    incoming_epoch: u32,
    incoming_lsn: Option<u64>,
) -> Result<(), WireErrorCode> {
    if incoming_epoch != doc_epoch {
        return Err(WireErrorCode::StaleEpoch);
    }
    if let Some(lsn) = incoming_lsn {
        if doc_floor_lsn > 0 && lsn <= doc_floor_lsn {
            return Err(WireErrorCode::StaleEpoch);
        }
    }
    Ok(())
}

/// Tri-state result of checking whether a prior-epoch operation was durably committed on
/// the server. Distinguishes "provably absent" from "could not verify due to outage".
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReceiptLookup {
    /// Operation was durably committed in the prior epoch at the returned LSN.
    Found(u64),
    /// Server authoritatively confirmed the operation was NOT committed in the prior epoch.
    Absent,
    /// Server receipt store could not be reached or queried; replay MUST wait until reconciled.
    Unavailable,
}

/// Server receipt oracle used during recovery to reconcile lost ACKs from the prior epoch.
pub trait ReceiptReconciler {
    /// Check whether `op_id` was durably committed in `old_epoch`.
    fn lookup_receipt(&self, op_id: OperationId, old_epoch: u32) -> ReceiptLookup;
}

/// Receipt map implementing [`ReceiptReconciler`] with support for found, absent, and
/// unavailable lookup outcomes.
#[derive(Clone, Debug, Default)]
pub struct ReceiptMap {
    pub found: BTreeMap<(OperationId, u32), u64>,
    pub unavailable: BTreeSet<(OperationId, u32)>,
    pub all_unavailable: bool,
}

impl ReceiptMap {
    pub fn insert_found(&mut self, op_id: OperationId, old_epoch: u32, lsn: u64) {
        self.unavailable.remove(&(op_id, old_epoch));
        self.found.insert((op_id, old_epoch), lsn);
    }

    pub fn insert_unavailable(&mut self, op_id: OperationId, old_epoch: u32) {
        self.unavailable.insert((op_id, old_epoch));
    }
}

impl ReceiptReconciler for ReceiptMap {
    fn lookup_receipt(&self, op_id: OperationId, old_epoch: u32) -> ReceiptLookup {
        if self.all_unavailable || self.unavailable.contains(&(op_id, old_epoch)) {
            return ReceiptLookup::Unavailable;
        }
        match self.found.get(&(op_id, old_epoch)).copied() {
            Some(lsn) => ReceiptLookup::Found(lsn),
            None => ReceiptLookup::Absent,
        }
    }
}

/// One unsent operation candidate surfaced to the user for reviewed replay after an epoch reset.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReplayCandidate {
    /// D3: Permanent 0-based index of this entry in `branch.unsent_outbox` (NEVER renumbered
    /// after filtering reconciled/unselected items).
    pub intent_index: u32,
    pub original_op_id: OperationId,
    pub local_seq: u64,
    pub intent: Intent,
    pub already_committed_lsn: Option<u64>,
    pub receipt_unavailable: bool,
}

/// Semantic difference between the user's preserved recovery branch and the new epoch head.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RecoveryDiff {
    pub branch_id: Uuid,
    pub old_epoch: u32,
    pub new_epoch: u32,
    pub reconciled_ops: BTreeMap<OperationId, u64>,
    pub unreconciled_ops: BTreeSet<OperationId>,
    pub replay_candidates: Vec<ReplayCandidate>,
    pub added_entities: Vec<EntityId>,
    pub changed_texts: Vec<EntityId>,
    pub branch_semantic: SemanticDoc,
    pub head_semantic: SemanticDoc,
}

/// Build an in-memory [`RecoveryBranchRecord`] keeping the ENTIRE original old-epoch outbox
/// (preserving causal dependencies for branch reconstruction) while recording which ops were
/// `Found` (already committed) and which were `Unavailable` (must be re-checked before replay).
#[allow(clippy::too_many_arguments)]
pub fn build_recovery_branch_record(
    doc_id: DocumentId,
    branch_id: Uuid,
    old_epoch: u32,
    new_epoch: u32,
    now_ms: u64,
    old_base_checkpoint: Checkpoint,
    unsent_outbox: Vec<OutboxEntry>,
    reconciler: &dyn ReceiptReconciler,
) -> RecoveryBranchRecord {
    let mut reconciled_op_ids = BTreeMap::new();
    let mut unreconciled_op_ids = BTreeSet::new();
    let mut full_branch_outbox = Vec::new();

    for entry in unsent_outbox {
        if entry.epoch == old_epoch {
            match reconciler.lookup_receipt(entry.op_id, old_epoch) {
                ReceiptLookup::Found(lsn) => {
                    reconciled_op_ids.insert(entry.op_id, lsn);
                }
                ReceiptLookup::Unavailable => {
                    unreconciled_op_ids.insert(entry.op_id);
                }
                ReceiptLookup::Absent => {}
            }
            // Always keep the full original entry in the branch so causal dependencies
            // needed to reconstruct later edits in `build_recovery_diff` are never lost.
            full_branch_outbox.push(entry);
        }
    }

    RecoveryBranchRecord {
        branch_id,
        doc_id,
        old_epoch,
        new_epoch,
        created_at_ms: now_ms,
        old_base_checkpoint,
        unsent_outbox: full_branch_outbox,
        reconciled_op_ids,
        unreconciled_op_ids,
    }
}

/// Re-check previously `Unavailable` operations on a stored recovery branch once the server
/// receipt oracle is reachable again.
pub fn reconcile_recovery_branch(
    branch: &mut RecoveryBranchRecord,
    reconciler: &dyn ReceiptReconciler,
) {
    let pending: Vec<OperationId> = branch.unreconciled_op_ids.iter().copied().collect();
    for op_id in pending {
        match reconciler.lookup_receipt(op_id, branch.old_epoch) {
            ReceiptLookup::Found(lsn) => {
                branch.unreconciled_op_ids.remove(&op_id);
                branch.reconciled_op_ids.insert(op_id, lsn);
            }
            ReceiptLookup::Absent => {
                branch.unreconciled_op_ids.remove(&op_id);
            }
            ReceiptLookup::Unavailable => {}
        }
    }
}

/// Preserve old base + full unsent outbox into an encrypted [`RecoveryBranchRecord`],
/// reconciling any lost ACKs against `reconciler`.
#[allow(clippy::too_many_arguments)]
pub fn create_and_store_recovery_branch<J: OfflineJournal>(
    journal: &mut J,
    scope: JournalScope,
    branch_id: Uuid,
    old_epoch: u32,
    new_epoch: u32,
    now_ms: u64,
    old_base_checkpoint: Checkpoint,
    unsent_outbox: Vec<OutboxEntry>,
    reconciler: &dyn ReceiptReconciler,
) -> Result<RecoveryBranchRecord, JournalError> {
    let branch = build_recovery_branch_record(
        scope.doc_id,
        branch_id,
        old_epoch,
        new_epoch,
        now_ms,
        old_base_checkpoint,
        unsent_outbox,
        reconciler,
    );

    journal.save_recovery_branch(scope, &branch)?;
    tracing::info!(
        name: "recovery.branch",
        epoch = u64::from(new_epoch),
        queue_depth = branch.unsent_outbox.len() as u64,
        outcome = "checkpointed",
        reason = "stale_epoch",
    );
    Ok(branch)
}

/// Build a reviewed semantic diff comparing the preserved recovery branch (base + full
/// original outbox chain) against `new_head_doc`.
///
/// Enforces authorization: revoked sessions cannot inspect recovery branches, and viewers/
/// commenters receive no write replay candidates.
pub fn build_recovery_diff(
    branch: &RecoveryBranchRecord,
    new_head_doc: &SemanticDoc,
    role: DocumentRole,
    revoked: bool,
    caps: EngineCapabilities,
) -> Result<RecoveryDiff, CollabError> {
    if revoked {
        return Err(CollabError::PermissionDenied);
    }

    // Reconstruct the old branch semantic projection in an isolated disposable engine
    // using the ENTIRE original outbox so causal dependencies of later edits are intact,
    // without EVER touching the new-epoch shallow engine.
    let mut old_eng = open_engine(
        EngineConfig {
            doc_id: branch.doc_id,
            codec: branch.old_base_checkpoint.at.codec,
            schema: branch.old_base_checkpoint.at.schema,
            epoch: branch.old_epoch,
            peer: PeerId(2),
            manifest: branch.old_base_checkpoint.manifest,
        },
        caps,
    )?;
    if !branch.old_base_checkpoint.snapshot.is_empty() {
        old_eng.restore(&branch.old_base_checkpoint)?;
    }
    for entry in &branch.unsent_outbox {
        if !entry.raw.is_empty() {
            let _ = old_eng.import(&entry.raw);
        }
    }
    let branch_semantic = old_eng.project()?;

    let mut added_entities = Vec::new();
    for id in branch_semantic.nodes.keys() {
        if !new_head_doc.nodes.contains_key(id) {
            added_entities.push(*id);
        }
    }
    let mut changed_texts = Vec::new();
    for (id, runs) in &branch_semantic.texts {
        if new_head_doc.texts.get(id) != Some(runs) {
            changed_texts.push(*id);
        }
    }

    let can_replay = matches!(role, DocumentRole::Owner | DocumentRole::Editor);
    let replay_candidates = if can_replay {
        branch
            .unsent_outbox
            .iter()
            .enumerate()
            .filter(|(_, e)| !branch.reconciled_op_ids.contains_key(&e.op_id))
            .map(|(idx, e)| ReplayCandidate {
                intent_index: idx as u32,
                original_op_id: e.op_id,
                local_seq: e.local_seq,
                intent: e.intent.clone(),
                already_committed_lsn: branch.reconciled_op_ids.get(&e.op_id).copied(),
                receipt_unavailable: branch.unreconciled_op_ids.contains(&e.op_id),
            })
            .collect()
    } else {
        Vec::new()
    };

    Ok(RecoveryDiff {
        branch_id: branch.branch_id,
        old_epoch: branch.old_epoch,
        new_epoch: branch.new_epoch,
        reconciled_ops: branch.reconciled_op_ids.clone(),
        unreconciled_ops: branch.unreconciled_op_ids.clone(),
        replay_candidates,
        added_entities,
        changed_texts,
        branch_semantic,
        head_semantic: new_head_doc.clone(),
    })
}

/// Extract reviewed `(intent_index, Intent)` pairs selected by the user to replay as fresh
/// authorized operations on the new epoch, preserving each entry's permanent index in
/// `branch.unsent_outbox` (D3). Fails closed if the user is revoked, lacks write access, or
/// attempts to replay an operation whose prior-epoch receipt status is still `Unavailable`.
pub fn select_intents_for_replay(
    diff: &RecoveryDiff,
    selected_original_ops: &BTreeSet<OperationId>,
    role: DocumentRole,
    revoked: bool,
) -> Result<Vec<(u32, Intent)>, CollabError> {
    if revoked || !matches!(role, DocumentRole::Owner | DocumentRole::Editor) {
        return Err(CollabError::PermissionDenied);
    }
    let mut intents = Vec::new();
    for cand in &diff.replay_candidates {
        if selected_original_ops.contains(&cand.original_op_id) {
            if cand.receipt_unavailable {
                return Err(CollabError::StorageFailed);
            }
            if cand.already_committed_lsn.is_none() {
                intents.push((cand.intent_index, cand.intent.clone()));
            }
        }
    }
    Ok(intents)
}

/// Materialize an authorized separate copy from a recovery branch when the user prefers
/// keeping their offline work as a new document instead of replaying onto the shared head.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RecoveryCopy {
    pub source_doc_id: DocumentId,
    pub branch_id: Uuid,
    pub semantic: SemanticDoc,
}

pub fn export_recovery_copy(
    diff: &RecoveryDiff,
    source_doc_id: DocumentId,
    allow_copy: bool,
    revoked: bool,
) -> Result<RecoveryCopy, CollabError> {
    if revoked || !allow_copy {
        return Err(CollabError::PermissionDenied);
    }
    Ok(RecoveryCopy {
        source_doc_id,
        branch_id: diff.branch_id,
        semantic: diff.branch_semantic.clone(),
    })
}
