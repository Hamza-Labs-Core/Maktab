//! 30-day Trash visibility, restoration and retention-aware leased purge sweeper (S06-01).

use crate::clock::Clock;
use crate::drive::acl::AclRevocation;
use crate::drive::indexer::enqueue_index_event_in;
use crate::drive::{
    DriveAuthorizer, DriveDbRole, DriveError, DriveItemRow, OutboxInsert, RetentionHoldChecker,
    ScopedTx,
};
use maktab_crypto::blob::WorkspaceBlobKeys;
use maktab_crypto::SecureRandom;
use maktab_protocol::drive::{
    BlobId, DriveErrorCode, DriveItemSummary, DriveOutcome, EventId, HoldResult, ItemId, Revision,
    MAX_TREE_DEPTH,
};
use maktab_protocol::{ActorId, OperationId};
use std::collections::BTreeSet;
use std::sync::Arc;
use uuid::Uuid;

/// Command to restore a trashed root before its 720-hour deadline (`POST I/restore`).
#[derive(Clone, Copy, Debug)]
pub struct RestoreItem {
    pub actor_id: ActorId,
    pub op_id: OperationId,
    pub item_id: ItemId,
    pub target_parent_id: Option<ItemId>,
}

/// Summary of one `purge_due` sweeper pass.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PurgeReport {
    pub purged_roots: usize,
    pub purged_items: usize,
    pub purged_versions: usize,
    pub skipped_held_roots: usize,
    pub preserved_nested_tombstones: usize,
    pub blobs_marked_deleting: Vec<BlobId>,
}

/// Server implementation of Trash listing, recovery and expiry purge.
pub struct DriveTrashService {
    authorizer: Arc<dyn DriveAuthorizer>,
    holds: Arc<dyn RetentionHoldChecker>,
    clock: Arc<dyn Clock>,
    rng: Arc<dyn SecureRandom>,
    keys: WorkspaceBlobKeys,
}

impl DriveTrashService {
    pub fn new(
        authorizer: Arc<dyn DriveAuthorizer>,
        holds: Arc<dyn RetentionHoldChecker>,
        clock: Arc<dyn Clock>,
        rng: Arc<dyn SecureRandom>,
        keys: WorkspaceBlobKeys,
    ) -> Self {
        Self {
            authorizer,
            holds,
            clock,
            rng,
            keys,
        }
    }

    /// Return owner-visible recovery candidates (`GET W/trash`) with explicit ownership checks.
    pub fn list_trash(
        &self,
        tx: &mut ScopedTx<'_>,
        actor_id: ActorId,
    ) -> Result<Vec<DriveItemSummary>, DriveError> {
        let scope = tx.scope();
        let candidates = tx.backend().list_trashed_roots(scope)?;
        Ok(candidates
            .into_iter()
            .filter(|row| {
                self.authorizer
                    .is_owner_in(tx.backend(), scope, actor_id, row)
            })
            .map(|row| row.to_summary())
            .collect())
    }

    /// Toggle legal hold on an item under workspace lock (requires `maktab_drive_admin` role
    /// and Owner authorization).
    pub fn set_legal_hold(
        &self,
        tx: &mut ScopedTx<'_>,
        actor_id: ActorId,
        item_id: ItemId,
        held: bool,
    ) -> Result<(), DriveError> {
        if tx.role() != DriveDbRole::Admin {
            return Err(DriveError::new(DriveErrorCode::Forbidden));
        }
        let scope = tx.scope();
        let _ws = tx.backend().lock_workspace(scope)?;
        let locked = tx.backend().lock_items_sorted(scope, &[item_id])?;
        let Some(item) = locked.into_iter().next() else {
            return Err(DriveError::new(DriveErrorCode::NotFound));
        };
        if !self
            .authorizer
            .is_owner_in(tx.backend(), scope, actor_id, &item)
        {
            return Err(DriveError::new(DriveErrorCode::Forbidden));
        }
        tx.backend().set_legal_hold(scope, item_id, held)
    }

    /// Restore a trashed item before its 720-hour deadline (`POST I/restore {parent?}`).
    ///
    /// Serializes against `purge_due` through the workspace `FOR UPDATE` lock so a race
    /// between restore and purge has strictly one winner. Preserves independently trashed
    /// descendants untouched.
    pub fn restore(&self, tx: &mut ScopedTx<'_>, cmd: RestoreItem) -> Result<Revision, DriveError> {
        if tx.role() != DriveDbRole::App {
            return Err(DriveError::new(DriveErrorCode::Forbidden));
        }
        let scope = tx.scope();

        // 1. Lock workspace first, then item and optional destination in sorted UUID order.
        let _ws = tx.backend().lock_workspace(scope)?;
        let ids_to_lock: Vec<ItemId> = match cmd.target_parent_id {
            Some(dest) if dest != cmd.item_id => vec![cmd.item_id, dest],
            _ => vec![cmd.item_id],
        };
        let locked = tx.backend().lock_items_sorted(scope, &ids_to_lock)?;
        let item = locked
            .iter()
            .find(|r| r.item_id == cmd.item_id)
            .cloned()
            .ok_or_else(|| DriveError::new(DriveErrorCode::NotFound))?;

        // 2. Explicit ownership check under lock.
        if !self
            .authorizer
            .is_owner_in(tx.backend(), scope, cmd.actor_id, &item)
        {
            return Err(DriveError::new(DriveErrorCode::NotFound));
        }
        let Some(deadline) = item.purge_after else {
            return Err(DriveError::new(DriveErrorCode::Conflict));
        };

        // 3. Enforce strict 720-hour window: restore must happen strictly before expiry.
        let now = self.clock.now();
        if now >= deadline.unix_time() {
            return Err(DriveError::new(DriveErrorCode::Conflict));
        }

        // 4. Validate parent or explicit destination folder.
        let revision = match cmd.target_parent_id {
            None => {
                let Some(orig_parent_id) = item.parent_id else {
                    return Err(DriveError::new(DriveErrorCode::InvalidInput));
                };
                let Some(orig_parent) = tx.backend().get_item(scope, orig_parent_id)? else {
                    return Err(DriveError::new(DriveErrorCode::ParentUnavailable));
                };
                if !tx.backend().is_item_live(scope, orig_parent.item_id)?
                    || !orig_parent.kind.is_folder()
                {
                    return Err(DriveError::new(DriveErrorCode::ParentUnavailable));
                }
                if !self
                    .authorizer
                    .can_edit_in(tx.backend(), scope, cmd.actor_id, &orig_parent)
                {
                    return Err(DriveError::new(DriveErrorCode::Forbidden));
                }
                let rev = tx.backend().clear_item_trashed(scope, item.item_id)?;
                let _ = tx.backend().bump_acl_epoch(scope)?;
                rev
            }
            Some(dest_id) => {
                if dest_id == item.item_id {
                    return Err(DriveError::new(DriveErrorCode::CycleDetected));
                }
                let dest = locked
                    .iter()
                    .find(|r| r.item_id == dest_id)
                    .cloned()
                    .ok_or_else(|| DriveError::new(DriveErrorCode::NotFound))?;
                if !tx.backend().is_item_live(scope, dest.item_id)? || !dest.kind.is_folder() {
                    return Err(DriveError::new(DriveErrorCode::ParentUnavailable));
                }
                if !self
                    .authorizer
                    .can_edit_in(tx.backend(), scope, cmd.actor_id, &dest)
                {
                    return Err(DriveError::new(DriveErrorCode::Forbidden));
                }
                // Enforce Vault boundary (top-level Vault folder may restore to workspace root).
                let valid_vault = item.vault == dest.vault
                    || (item.vault && !dest.vault && dest.parent_id.is_none());
                if !valid_vault {
                    return Err(DriveError::new(DriveErrorCode::VaultBoundaryViolation));
                }
                if tx
                    .backend()
                    .is_ancestor(scope, item.item_id, dest.item_id)?
                {
                    return Err(DriveError::new(DriveErrorCode::CycleDetected));
                }
                let dest_depth = tx.backend().item_depth(scope, dest.item_id)?;
                let height = tx.backend().subtree_height(scope, item.item_id)?;
                if dest_depth.saturating_add(1).saturating_add(height) > MAX_TREE_DEPTH {
                    return Err(DriveError::new(DriveErrorCode::MaxDepthExceeded));
                }
                let _ = tx
                    .backend()
                    .move_subtree_closure(scope, item.item_id, dest.item_id)?;
                let epoch = tx.backend().get_workspace(scope)?.acl_epoch;
                // Restored into another folder, it no longer inherits from the old one.
                self.authorizer.record_revocation(
                    tx,
                    AclRevocation::Moved {
                        item_id: item.item_id,
                        parent: dest.item_id,
                    },
                    epoch,
                )?;
                tx.backend().clear_item_trashed(scope, item.item_id)?
            }
        };

        self.queue_indexing(tx, item.item_id, revision)?;
        Ok(revision)
    }

    /// Ask for every Standard file the restore brought back to be indexed again. A job that
    /// ran while the file was in Trash did nothing, so without this it might never be found.
    /// Files under something else that is still in Trash stay out.
    fn queue_indexing(
        &self,
        tx: &mut ScopedTx<'_>,
        root: ItemId,
        restored_at: Revision,
    ) -> Result<(), DriveError> {
        let scope = tx.scope();
        let now = self.clock.now();
        let mut cause = root.0.as_bytes().to_vec();
        cause.extend_from_slice(&restored_at.0.to_be_bytes());
        for (row, _) in tx.backend().subtree_items_by_depth_desc(scope, root)? {
            let Some(head_id) = row.head_id else {
                continue;
            };
            if row.vault
                || row.kind.is_folder()
                || !tx.backend().is_item_live(scope, row.item_id)?
            {
                continue;
            }
            enqueue_index_event_in(
                tx.backend(),
                scope,
                &self.keys,
                self.rng.as_ref(),
                now,
                row.item_id,
                head_id,
                row.revision,
                &cause,
            )?;
        }
        Ok(())
    }

    /// Purge all expired trashed subtrees (`purge_after <= now`) under `maktab_drive_purge`.
    ///
    /// Locks the workspace `FOR UPDATE`, skips subtrees with active legal holds, snapshot
    /// pins or signing retention, preserves nested tombstones whose own deadlines have not
    /// yet elapsed, deletes child-first, nulls heads, removes versions as a set, marks newly
    /// unreferenced blobs `deleting`, and enqueues minimal retention audit evidence.
    pub fn purge_due(
        &self,
        tx: &mut ScopedTx<'_>,
        op_id: OperationId,
    ) -> Result<PurgeReport, DriveError> {
        let scope = tx.scope();
        let _span = tracing::info_span!(
            "trash.purge",
            tenant_id = scope.tenant_id.0.as_u128(),
            workspace_id = scope.workspace_id.0.as_u128(),
            region = scope.region.as_str(),
            op_id = op_id.0.as_u128(),
        )
        .entered();

        if tx.role() != DriveDbRole::Purge {
            tracing::warn!(
                name: "trash.purge",
                hold_result = HoldResult::None.as_str(),
                outcome = "denied",
                reason = DriveErrorCode::Forbidden.as_str()
            );
            return Err(DriveError::new(DriveErrorCode::Forbidden));
        }

        let _ws = tx.backend().lock_workspace(scope)?;
        let ws_root_id = tx.backend().get_root_id(scope)?;
        let now = self.clock.now();
        let due_roots = tx.backend().find_due_trash_roots(scope, now)?;

        let mut report = PurgeReport::default();
        let mut already_deleted: BTreeSet<ItemId> = BTreeSet::new();

        for root in due_roots {
            if already_deleted.contains(&root.item_id) {
                continue;
            }
            let subtree = tx
                .backend()
                .subtree_items_by_depth_desc(scope, root.item_id)?;
            if subtree.is_empty() {
                continue;
            }
            let max_depth = subtree.iter().map(|(_, d)| *d).max().unwrap_or(0);

            // Identify nested tombstones (descendants != root with their own unexpired purge_after).
            let mut preserved_roots: Vec<ItemId> = Vec::new();
            let mut preserved_all: BTreeSet<ItemId> = BTreeSet::new();

            // Iterate ascending depth (root first) to find topmost preserved nested tombstones.
            for (row, _depth) in subtree.iter().rev() {
                if row.item_id == root.item_id {
                    continue;
                }
                if preserved_all.contains(&row.item_id) {
                    continue;
                }
                if let Some(nested_deadline) = row.purge_after {
                    if nested_deadline.unix_time() > now {
                        preserved_roots.push(row.item_id);
                        let nested_sub = tx
                            .backend()
                            .subtree_items_by_depth_desc(scope, row.item_id)?;
                        for (n_row, _) in nested_sub {
                            preserved_all.insert(n_row.item_id);
                        }
                    }
                }
            }

            // Collect purgeable items in descending depth order (children first, root last).
            let purgeable: Vec<&DriveItemRow> = subtree
                .iter()
                .map(|(row, _)| row)
                .filter(|row| !preserved_all.contains(&row.item_id))
                .collect();

            // Check holds (legal_hold, snapshot pins, signing retention) across BOTH all
            // ancestors of the trashed root AND the purgeable subtree.
            let ancestors = tx.backend().ancestors_of_item(scope, root.item_id)?;
            let mut blocking_hold = HoldResult::None;
            for row in ancestors.iter().chain(purgeable.iter().copied()) {
                if row.legal_hold {
                    blocking_hold = HoldResult::LegalHold;
                    break;
                }
                let ext = self.holds.item_hold(scope, row.item_id);
                if ext != HoldResult::None {
                    blocking_hold = ext;
                    break;
                }
            }

            if blocking_hold != HoldResult::None {
                report.skipped_held_roots += 1;
                tracing::info!(
                    name: "trash.purge",
                    doc_id = root.item_id.0.as_u128(),
                    depth = u64::from(max_depth),
                    hold_result = blocking_hold.as_str(),
                    outcome = DriveOutcome::SkippedHeld.as_str()
                );
                continue;
            }

            // Detach preserved nested tombstones to workspace root before deleting expired ancestors.
            for nested_root in &preserved_roots {
                tx.backend()
                    .reparent_subtree_for_purge(scope, *nested_root, ws_root_id)?;
                let epoch = tx.backend().get_workspace(scope)?.acl_epoch;
                self.authorizer.record_revocation(
                    tx,
                    AclRevocation::Moved {
                        item_id: *nested_root,
                        parent: ws_root_id,
                    },
                    epoch,
                )?;
                report.preserved_nested_tombstones += 1;
            }

            let purge_ids_desc: Vec<ItemId> = purgeable.iter().map(|r| r.item_id).collect();
            let cascade = tx.backend().purge_items_cascade(scope, &purge_ids_desc)?;
            for id in &purge_ids_desc {
                already_deleted.insert(*id);
            }
            // Kept across a restore, which brings the items back with their grants and
            // links. Top down, so the reconcile trashes the root and not each item in it.
            let epoch = tx.backend().get_workspace(scope)?.acl_epoch;
            for id in purge_ids_desc.iter().rev() {
                self.authorizer.record_revocation(
                    tx,
                    AclRevocation::Purged { item_id: *id },
                    epoch,
                )?;
            }

            // Check all 4 version FKs and retention pins for every candidate blob under lock.
            for blob_id in cascade.candidate_blobs {
                if self.holds.is_blob_pinned(scope, blob_id) {
                    continue;
                }
                if !tx.backend().is_blob_referenced(scope, blob_id)? {
                    if let Some(blob_row) = tx.backend().mark_blob_deleting(scope, blob_id)? {
                        report.blobs_marked_deleting.push(blob_id);
                        enqueue_blob_delete_event(
                            tx,
                            &self.keys,
                            self.rng.as_ref(),
                            now,
                            &blob_row.blob_id,
                            &blob_row.storage_mac,
                        )?;
                    }
                }
            }

            // Emit minimal retention audit outbox event with opaque IDs only.
            let audit_bytes: [u8; 16] = maktab_crypto::random_array(self.rng.as_ref())
                .map_err(|_| DriveErrorCode::Unavailable)?;
            let audit_event_id = EventId(Uuid::from_bytes(audit_bytes));
            let audit_topic = "drive.audit.purge";
            let audit_dedupe = self
                .keys
                .compute_request_mac(
                    audit_topic,
                    &[root.item_id.0.as_bytes(), &now.secs().to_be_bytes()],
                )
                .as_bytes()
                .to_vec();
            let audit_payload = serde_json::json!({
                "root_item_id": root.item_id.0,
                "deleted_items": cascade.deleted_items,
                "deleted_versions": cascade.deleted_versions,
                "purged_at": now.secs(),
                "op_id": op_id.0,
            })
            .to_string();
            let audit_cipher = self
                .keys
                .seal_outbox_payload(
                    self.rng.as_ref(),
                    audit_topic,
                    audit_event_id,
                    audit_payload.as_bytes(),
                )
                .map_err(|_| DriveErrorCode::Unavailable)?;
            tx.backend().enqueue_outbox(
                scope,
                &OutboxInsert {
                    event_id: audit_event_id,
                    topic: String::from(audit_topic),
                    dedupe: audit_dedupe,
                    payload_cipher: audit_cipher,
                    due_at: now,
                },
            )?;

            report.purged_roots += 1;
            report.purged_items += cascade.deleted_items;
            report.purged_versions += cascade.deleted_versions;

            let hold_tag = if preserved_roots.is_empty() {
                HoldResult::None
            } else {
                HoldResult::NestedTombstone
            };
            tracing::info!(
                name: "trash.purge",
                doc_id = root.item_id.0.as_u128(),
                depth = u64::from(max_depth),
                hold_result = hold_tag.as_str(),
                outcome = DriveOutcome::Purged.as_str()
            );
        }

        Ok(report)
    }
}

pub(crate) fn enqueue_blob_delete_event(
    tx: &mut ScopedTx<'_>,
    keys: &WorkspaceBlobKeys,
    rng: &dyn SecureRandom,
    now: maktab_protocol::auth::UnixTime,
    blob_id: &BlobId,
    storage_mac: &maktab_protocol::drive::StorageMac,
) -> Result<(), DriveError> {
    let event_bytes: [u8; 16] =
        maktab_crypto::random_array(rng).map_err(|_| DriveErrorCode::Unavailable)?;
    let event_id = EventId(Uuid::from_bytes(event_bytes));
    let topic = "drive.blob.delete";
    let dedupe = keys
        .compute_request_mac(topic, &[blob_id.as_bytes(), storage_mac.as_bytes()])
        .as_bytes()
        .to_vec();
    let payload = serde_json::json!({
        "storage_key": keys.storage_object_key(storage_mac),
        "queued_at": now.secs(),
    })
    .to_string();
    let payload_cipher = keys
        .seal_outbox_payload(rng, topic, event_id, payload.as_bytes())
        .map_err(|_| DriveErrorCode::Unavailable)?;
    let scope = tx.scope();
    tx.backend().enqueue_outbox(
        scope,
        &OutboxInsert {
            event_id,
            topic: String::from(topic),
            dedupe,
            payload_cipher,
            due_at: now,
        },
    )
}
