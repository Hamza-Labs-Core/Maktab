//! Shallow epoch mismatch recovery branches, receipt reconciliation, reviewed semantic
//! diffing, and authorized intent replay (`S05-02`).
//!
//! Invariants:
//! - On epoch mismatch (`RESET`), preserve the old base checkpoint + unsent outbox as an
//!   encrypted, access-controlled [`RecoveryBranchRecord`] BEFORE installing the new epoch
//!   checkpoint with a fresh `PeerId`.
//! - Reconcile lost ACKs against server receipts so already-committed ops are never replayed.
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

/// Server receipt oracle used during recovery to reconcile lost ACKs from the prior epoch.
pub trait ReceiptReconciler {
    /// Returns `Some(committed_lsn)` if `op_id` was durably committed in `old_epoch`.
    fn committed_lsn_for(&self, op_id: OperationId, old_epoch: u32) -> Option<u64>;
}

/// Simple receipt map implementing [`ReceiptReconciler`] for tests and client adapters.
#[derive(Clone, Debug, Default)]
pub struct ReceiptMap(pub BTreeMap<(OperationId, u32), u64>);

impl ReceiptReconciler for ReceiptMap {
    fn committed_lsn_for(&self, op_id: OperationId, old_epoch: u32) -> Option<u64> {
        self.0.get(&(op_id, old_epoch)).copied()
    }
}

/// One unsent operation candidate surfaced to the user for reviewed replay after an epoch reset.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReplayCandidate {
    pub original_op_id: OperationId,
    pub local_seq: u64,
    pub intent: Intent,
    pub already_committed_lsn: Option<u64>,
}

/// Semantic difference between the user's preserved recovery branch and the new epoch head.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RecoveryDiff {
    pub branch_id: Uuid,
    pub old_epoch: u32,
    pub new_epoch: u32,
    pub reconciled_ops: BTreeSet<OperationId>,
    pub replay_candidates: Vec<ReplayCandidate>,
    pub added_entities: Vec<EntityId>,
    pub changed_texts: Vec<EntityId>,
    pub branch_semantic: SemanticDoc,
    pub head_semantic: SemanticDoc,
}

/// Preserve old base + unsent outbox into an encrypted [`RecoveryBranchRecord`],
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
    let mut reconciled = BTreeSet::new();
    let mut remaining = Vec::new();
    for entry in unsent_outbox {
        if entry.epoch == old_epoch {
            if reconciler
                .committed_lsn_for(entry.op_id, old_epoch)
                .is_some()
            {
                reconciled.insert(entry.op_id);
                continue;
            }
            remaining.push(entry);
        }
    }

    let branch = RecoveryBranchRecord {
        branch_id,
        doc_id: scope.doc_id,
        old_epoch,
        new_epoch,
        created_at_ms: now_ms,
        old_base_checkpoint,
        unsent_outbox: remaining,
        reconciled_op_ids: reconciled,
    };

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

/// Build a reviewed semantic diff comparing the preserved recovery branch (base + unreconciled
/// unsent local edits) against `new_head_doc`.
///
/// Enforces authorization: revoked sessions or viewers/commenters cannot inspect or replay
/// recovery branches without permission.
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
            .map(|e| ReplayCandidate {
                original_op_id: e.op_id,
                local_seq: e.local_seq,
                intent: e.intent.clone(),
                already_committed_lsn: None,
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
        replay_candidates,
        added_entities,
        changed_texts,
        branch_semantic,
        head_semantic: new_head_doc.clone(),
    })
}

/// Extract reviewed intents selected by the user to replay as fresh authorized operations
/// on the new epoch. Fails closed if the user is revoked or lacks write access.
pub fn select_intents_for_replay(
    diff: &RecoveryDiff,
    selected_original_ops: &BTreeSet<OperationId>,
    role: DocumentRole,
    revoked: bool,
) -> Result<Vec<Intent>, CollabError> {
    if revoked || !matches!(role, DocumentRole::Owner | DocumentRole::Editor) {
        return Err(CollabError::PermissionDenied);
    }
    let mut intents = Vec::new();
    for cand in &diff.replay_candidates {
        if selected_original_ops.contains(&cand.original_op_id)
            && cand.already_committed_lsn.is_none()
        {
            intents.push(cand.intent.clone());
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
