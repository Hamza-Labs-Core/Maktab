//! Drive workspace bootstrap, folder/item hierarchy, closure table maintenance and move logic.

use crate::clock::Clock;
use crate::drive::acl::AclRevocation;
use crate::drive::{
    DriveAuthorizer, DriveDbRole, DriveError, DriveItemRow, NewDriveItem, OutboxInsert, ScopedTx,
};
use maktab_crypto::blob::WorkspaceBlobKeys;
use maktab_crypto::SecureRandom;
use maktab_protocol::drive::{
    validate_item_name, AccessBoundary, Deadline, DriveErrorCode, DriveItemSummary, DriveOutcome,
    EventId, ItemId, ItemKind, ListItemsResponse, Revision, MAX_LIST_PAGE_SIZE, MAX_TREE_DEPTH,
};
use maktab_protocol::{ActorId, OperationId};
use std::sync::Arc;
use uuid::Uuid;

/// Command to create a workspace and its undeletable restricted root folder atomically.
#[derive(Clone, Debug)]
pub struct BootstrapWorkspace {
    pub root_id: ItemId,
    pub owner_id: ActorId,
    pub root_name: String,
    pub quota_bytes: u64,
    pub vault: bool,
}

/// Command to create a folder or an empty file pending upload.
#[derive(Clone, Debug)]
pub struct CreateItem {
    pub actor_id: ActorId,
    pub op_id: OperationId,
    pub item_id: ItemId,
    pub parent_id: ItemId,
    pub kind: ItemKind,
    pub name: String,
    pub vault: bool,
}

/// Command to rename an item (`PATCH I {name}`).
#[derive(Clone, Debug)]
pub struct RenameItem {
    pub actor_id: ActorId,
    pub op_id: OperationId,
    pub item_id: ItemId,
    pub new_name: String,
    pub expected_revision: Revision,
}

/// Command to move a subtree under a new live folder (`PATCH I {parent}`).
#[derive(Clone, Copy, Debug)]
pub struct MoveItem {
    pub actor_id: ActorId,
    pub op_id: OperationId,
    pub item_id: ItemId,
    pub destination_id: ItemId,
    pub expected_revision: Revision,
}

/// Command to move an item into the 30-day Trash (`DELETE I`).
#[derive(Clone, Copy, Debug)]
pub struct Trash {
    pub actor_id: ActorId,
    pub op_id: OperationId,
    pub item_id: ItemId,
}

/// S06-01 Drive tree contract.
pub trait DriveTree {
    fn move_item(&self, tx: &mut ScopedTx<'_>, cmd: MoveItem) -> Result<Revision, DriveError>;
    fn trash(&self, tx: &mut ScopedTx<'_>, cmd: Trash) -> Result<Deadline, DriveError>;
}

/// Server implementation of Drive tree, closure and Trash root-marking operations.
pub struct DriveTreeService {
    authorizer: Arc<dyn DriveAuthorizer>,
    clock: Arc<dyn Clock>,
    rng: Arc<dyn SecureRandom>,
    keys: WorkspaceBlobKeys,
}

impl DriveTreeService {
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn record_stop(
        &self,
        tx: &mut ScopedTx<'_>,
        item_id: ItemId,
        epoch: i64,
    ) -> Result<(), DriveError> {
        self.authorizer.record_revocation(
            tx,
            AclRevocation::SharingStopped { item_id },
            maktab_protocol::drive::AclEpoch(epoch),
        )
    }

    pub fn new(
        authorizer: Arc<dyn DriveAuthorizer>,
        clock: Arc<dyn Clock>,
        rng: Arc<dyn SecureRandom>,
        keys: WorkspaceBlobKeys,
    ) -> Self {
        Self {
            authorizer,
            clock,
            rng,
            keys,
        }
    }

    /// Create organization (if absent), workspace, its undeletable restricted root folder
    /// and its depth-0 closure row atomically inside one scoped `maktab_drive_admin` transaction.
    pub fn bootstrap_workspace(
        &self,
        tx: &mut ScopedTx<'_>,
        cmd: BootstrapWorkspace,
    ) -> Result<DriveItemRow, DriveError> {
        if tx.role() != DriveDbRole::Admin {
            return Err(DriveError::new(DriveErrorCode::Forbidden));
        }
        validate_item_name(&cmd.root_name)?;
        let quota_i64 = i64::try_from(cmd.quota_bytes)
            .map_err(|_| DriveError::new(DriveErrorCode::InvalidInput))?;
        let scope = tx.scope();
        tx.backend().ensure_organization(scope.tenant_id)?;
        tx.backend().insert_workspace(scope, quota_i64)?;
        tx.backend()
            .insert_root_folder(scope, cmd.root_id, cmd.owner_id, &cmd.root_name, cmd.vault)
    }

    /// Create a folder or an empty file pending upload for an Editor on the live parent.
    pub fn create_item(
        &self,
        tx: &mut ScopedTx<'_>,
        cmd: CreateItem,
    ) -> Result<DriveItemSummary, DriveError> {
        if tx.role() != DriveDbRole::App {
            return Err(DriveError::new(DriveErrorCode::Forbidden));
        }
        validate_item_name(&cmd.name)?;
        let scope = tx.scope();

        // Lock workspace first, then parent item.
        let _ws = tx.backend().lock_workspace(scope)?;
        let locked = tx.backend().lock_items_sorted(scope, &[cmd.parent_id])?;
        let Some(parent) = locked.into_iter().next() else {
            return Err(DriveError::new(DriveErrorCode::NotFound));
        };

        // Re-check authorization and live path under lock.
        if !tx.backend().is_item_live(scope, parent.item_id)? {
            return Err(DriveError::new(DriveErrorCode::NotFound));
        }
        if !self
            .authorizer
            .can_edit_in(tx.backend(), scope, cmd.actor_id, &parent)
        {
            return Err(
                if self
                    .authorizer
                    .can_read_in(tx.backend(), scope, cmd.actor_id, &parent)
                {
                    DriveError::new(DriveErrorCode::Forbidden)
                } else {
                    DriveError::new(DriveErrorCode::NotFound)
                },
            );
        }
        if !parent.kind.is_folder() {
            return Err(DriveError::new(DriveErrorCode::InvalidInput));
        }
        // Vault boundary: cannot place Standard items inside a Vault folder; a Vault folder
        // may be created inside a Vault folder or directly under the workspace root.
        if parent.vault && !cmd.vault {
            return Err(DriveError::new(DriveErrorCode::VaultBoundaryViolation));
        }
        if cmd.vault && !parent.vault && parent.parent_id.is_some() {
            return Err(DriveError::new(DriveErrorCode::VaultBoundaryViolation));
        }

        let parent_depth = tx.backend().item_depth(scope, parent.item_id)?;
        if parent_depth >= MAX_TREE_DEPTH {
            return Err(DriveError::new(DriveErrorCode::MaxDepthExceeded));
        }

        let new_item = NewDriveItem {
            item_id: cmd.item_id,
            parent_id: cmd.parent_id,
            kind: cmd.kind,
            name: cmd.name,
            owner_id: cmd.actor_id,
            boundary: AccessBoundary::Inherit,
            vault: cmd.vault,
        };
        let row = tx.backend().insert_child_item(scope, &new_item)?;
        Ok(row.to_summary())
    }

    /// Rename a live item (`PATCH I {name}`), requiring Editor and matching `If-Match` revision.
    pub fn rename_item(
        &self,
        tx: &mut ScopedTx<'_>,
        cmd: RenameItem,
    ) -> Result<Revision, DriveError> {
        if tx.role() != DriveDbRole::App {
            return Err(DriveError::new(DriveErrorCode::Forbidden));
        }
        validate_item_name(&cmd.new_name)?;
        let scope = tx.scope();
        let _ws = tx.backend().lock_workspace(scope)?;
        let locked = tx.backend().lock_items_sorted(scope, &[cmd.item_id])?;
        let Some(item) = locked.into_iter().next() else {
            return Err(DriveError::new(DriveErrorCode::NotFound));
        };
        if !tx.backend().is_item_live(scope, item.item_id)? {
            return Err(DriveError::new(DriveErrorCode::NotFound));
        }
        if !self
            .authorizer
            .can_edit_in(tx.backend(), scope, cmd.actor_id, &item)
        {
            return Err(
                if self
                    .authorizer
                    .can_read_in(tx.backend(), scope, cmd.actor_id, &item)
                {
                    DriveError::new(DriveErrorCode::Forbidden)
                } else {
                    DriveError::new(DriveErrorCode::NotFound)
                },
            );
        }
        if item.revision != cmd.expected_revision {
            return Err(DriveError::new(DriveErrorCode::RevisionConflict));
        }
        let new_rev = tx
            .backend()
            .rename_item(scope, item.item_id, &cmd.new_name)?;
        if !item.vault && !item.kind.is_folder() {
            if let Some(head_id) = item.head_id {
                crate::drive::indexer::enqueue_index_event_in(
                    tx.backend(),
                    scope,
                    &self.keys,
                    self.rng.as_ref(),
                    self.clock.now(),
                    item.item_id,
                    head_id,
                    new_rev,
                    &[],
                )?;
            }
        }
        Ok(new_rev)
    }

    /// Return authorized live children of a folder with an opaque cursor (`GET W/items`).
    pub fn list_children(
        &self,
        tx: &mut ScopedTx<'_>,
        actor_id: ActorId,
        parent_id: ItemId,
        after_cursor: Option<&str>,
        limit: u32,
    ) -> Result<ListItemsResponse, DriveError> {
        let scope = tx.scope();
        let Some(parent) = tx.backend().get_item(scope, parent_id)? else {
            return Err(DriveError::new(DriveErrorCode::NotFound));
        };
        if !tx.backend().is_item_live(scope, parent.item_id)?
            || !self
                .authorizer
                .can_read_in(tx.backend(), scope, actor_id, &parent)
        {
            return Err(DriveError::new(DriveErrorCode::NotFound));
        }
        let after_item = match after_cursor {
            Some(cursor) => Some(decode_item_cursor(&self.keys, actor_id, parent_id, cursor)?),
            None => None,
        };
        let bounded = limit.clamp(1, MAX_LIST_PAGE_SIZE);
        let rows = tx
            .backend()
            .list_live_children(scope, parent_id, after_item, bounded + 1)?;
        let mut authorized: Vec<DriveItemSummary> = rows
            .into_iter()
            .filter(|row| {
                self.authorizer
                    .can_read_in(tx.backend(), scope, actor_id, row)
            })
            .map(|row| row.to_summary())
            .collect();
        let next_cursor = if authorized.len() > bounded as usize {
            authorized.truncate(bounded as usize);
            authorized
                .last()
                .map(|last| encode_item_cursor(&self.keys, actor_id, parent_id, last.item_id))
        } else {
            None
        };
        Ok(ListItemsResponse {
            items: authorized,
            next_cursor,
        })
    }
}

impl DriveTree for DriveTreeService {
    /// Move a live subtree under a new live folder inside the same workspace and Vault boundary.
    ///
    /// Serializes by locking the workspace row `FOR UPDATE` first, then locking the moving
    /// root and destination in UUID order, re-reading rights (Owner on source, Editor on dest),
    /// rejecting cycles via closure lookup, enforcing max depth 128, and replacing only
    /// exterior `item_ancestors` paths atomically while incrementing `acl_epoch`.
    fn move_item(&self, tx: &mut ScopedTx<'_>, cmd: MoveItem) -> Result<Revision, DriveError> {
        let scope = tx.scope();
        let _span = tracing::info_span!(
            "tree.move",
            tenant_id = scope.tenant_id.0.as_u128(),
            workspace_id = scope.workspace_id.0.as_u128(),
            doc_id = cmd.item_id.0.as_u128(),
            region = scope.region.as_str(),
            op_id = cmd.op_id.0.as_u128(),
        )
        .entered();

        if tx.role() != DriveDbRole::App {
            tracing::warn!(
                name: "tree.move",
                outcome = "denied",
                reason = DriveErrorCode::Forbidden.as_str()
            );
            return Err(DriveError::new(DriveErrorCode::Forbidden));
        }

        if cmd.item_id == cmd.destination_id {
            tracing::warn!(
                name: "tree.move",
                outcome = "rejected",
                reason = DriveErrorCode::CycleDetected.as_str()
            );
            return Err(DriveError::new(DriveErrorCode::CycleDetected));
        }

        // 1. Lock workspace first, then affected items in sorted UUID order.
        let _ws = tx.backend().lock_workspace(scope)?;
        let locked = tx
            .backend()
            .lock_items_sorted(scope, &[cmd.item_id, cmd.destination_id])?;
        let item = locked
            .iter()
            .find(|r| r.item_id == cmd.item_id)
            .cloned()
            .ok_or_else(|| DriveError::new(DriveErrorCode::NotFound))?;
        let dest = locked
            .iter()
            .find(|r| r.item_id == cmd.destination_id)
            .cloned()
            .ok_or_else(|| DriveError::new(DriveErrorCode::NotFound))?;

        // 2. Reject trashed or hidden paths.
        if !tx.backend().is_item_live(scope, item.item_id)?
            || !tx.backend().is_item_live(scope, dest.item_id)?
        {
            tracing::warn!(
                name: "tree.move",
                outcome = "rejected",
                reason = DriveErrorCode::NotFound.as_str()
            );
            return Err(DriveError::new(DriveErrorCode::NotFound));
        }

        // 3. Re-read rights after locking: Owner on moving root, Editor on destination.
        if !self
            .authorizer
            .is_owner_in(tx.backend(), scope, cmd.actor_id, &item)
        {
            let code = if self
                .authorizer
                .can_read_in(tx.backend(), scope, cmd.actor_id, &item)
            {
                DriveErrorCode::Forbidden
            } else {
                DriveErrorCode::NotFound
            };
            tracing::warn!(name: "tree.move", outcome = "denied", reason = code.as_str());
            return Err(DriveError::new(code));
        }
        if !self
            .authorizer
            .can_edit_in(tx.backend(), scope, cmd.actor_id, &dest)
        {
            let code = if self
                .authorizer
                .can_read_in(tx.backend(), scope, cmd.actor_id, &dest)
            {
                DriveErrorCode::Forbidden
            } else {
                DriveErrorCode::NotFound
            };
            tracing::warn!(name: "tree.move", outcome = "denied", reason = code.as_str());
            return Err(DriveError::new(code));
        }

        // 4. Reject root move, non-folder destination, stale revision, Vault crossing.
        if item.parent_id.is_none() || !dest.kind.is_folder() {
            tracing::warn!(
                name: "tree.move",
                outcome = "rejected",
                reason = DriveErrorCode::InvalidInput.as_str()
            );
            return Err(DriveError::new(DriveErrorCode::InvalidInput));
        }
        if item.revision != cmd.expected_revision {
            tracing::warn!(
                name: "tree.move",
                outcome = "rejected",
                reason = DriveErrorCode::RevisionConflict.as_str()
            );
            return Err(DriveError::new(DriveErrorCode::RevisionConflict));
        }
        if item.vault != dest.vault {
            tracing::warn!(
                name: "tree.move",
                outcome = "rejected",
                reason = DriveErrorCode::VaultBoundaryViolation.as_str()
            );
            return Err(DriveError::new(DriveErrorCode::VaultBoundaryViolation));
        }

        // 5. Cycle check via closure lookup (reject moving into self or any descendant).
        if tx
            .backend()
            .is_ancestor(scope, item.item_id, dest.item_id)?
        {
            tracing::warn!(
                name: "tree.move",
                outcome = "rejected",
                reason = DriveErrorCode::CycleDetected.as_str()
            );
            return Err(DriveError::new(DriveErrorCode::CycleDetected));
        }

        // 6. Enforce max depth 128 across the entire moving subtree.
        let dest_depth = tx.backend().item_depth(scope, dest.item_id)?;
        let height = tx.backend().subtree_height(scope, item.item_id)?;
        let resulting_depth = dest_depth.saturating_add(1).saturating_add(height);
        if resulting_depth > MAX_TREE_DEPTH {
            tracing::warn!(
                name: "tree.move",
                depth = u64::from(resulting_depth),
                outcome = "rejected",
                reason = DriveErrorCode::MaxDepthExceeded.as_str()
            );
            return Err(DriveError::new(DriveErrorCode::MaxDepthExceeded));
        }

        // 7. Replace only exterior closure paths, update parent_id/revision and bump acl_epoch.
        let new_rev = tx
            .backend()
            .move_subtree_closure(scope, item.item_id, dest.item_id)?;
        let epoch = tx.backend().get_workspace(scope)?.acl_epoch;
        // What the item inherited from its old folder is gone: kept across a restore.
        self.authorizer.record_revocation(
            tx,
            AclRevocation::Moved {
                item_id: item.item_id,
                parent: dest.item_id,
            },
            epoch,
        )?;

        tracing::info!(
            name: "tree.move",
            depth = u64::from(resulting_depth),
            outcome = DriveOutcome::Moved.as_str()
        );
        Ok(new_rev)
    }

    /// Mark the selected root as trashed with a 720-hour (30-day) recovery deadline.
    ///
    /// Keeps closure rows and quota charges intact, increments `acl_epoch`, and queues
    /// an encrypted outbox event to permanently revoke subtree links and pending invites.
    fn trash(&self, tx: &mut ScopedTx<'_>, cmd: Trash) -> Result<Deadline, DriveError> {
        if tx.role() != DriveDbRole::App {
            return Err(DriveError::new(DriveErrorCode::Forbidden));
        }
        let scope = tx.scope();
        let _ws = tx.backend().lock_workspace(scope)?;
        let locked = tx.backend().lock_items_sorted(scope, &[cmd.item_id])?;
        let Some(item) = locked.into_iter().next() else {
            return Err(DriveError::new(DriveErrorCode::NotFound));
        };

        // Must be Owner; hidden items return 404.
        if !tx.backend().is_item_live(scope, item.item_id)? {
            return Err(DriveError::new(DriveErrorCode::NotFound));
        }
        if !self
            .authorizer
            .is_owner_in(tx.backend(), scope, cmd.actor_id, &item)
        {
            return Err(
                if self
                    .authorizer
                    .can_read_in(tx.backend(), scope, cmd.actor_id, &item)
                {
                    DriveError::new(DriveErrorCode::Forbidden)
                } else {
                    DriveError::new(DriveErrorCode::NotFound)
                },
            );
        }
        // Workspace root is undeletable.
        if item.parent_id.is_none() {
            return Err(DriveError::new(DriveErrorCode::InvalidInput));
        }

        let now = self.clock.now();
        let requested_deadline = Deadline::from_trashed_at(now);
        let (_rev, deadline) =
            tx.backend()
                .mark_item_trashed(scope, item.item_id, now, requested_deadline)?;
        let epoch = tx.backend().bump_acl_epoch(scope)?;
        // Kept across a restore, which would put the item back in its folder.
        self.authorizer.record_revocation(
            tx,
            AclRevocation::Trashed {
                item_id: item.item_id,
            },
            epoch,
        )?;

        // Enqueue encrypted subtree link/invite revocation event atomically.
        let event_bytes: [u8; 16] = maktab_crypto::random_array(self.rng.as_ref())
            .map_err(|_| DriveErrorCode::Unavailable)?;
        let event_id = EventId(Uuid::from_bytes(event_bytes));
        let topic = "drive.trash.revoke_subtree";
        let dedupe = self
            .keys
            .compute_request_mac(
                topic,
                &[
                    cmd.op_id.0.as_bytes(),
                    item.item_id.0.as_bytes(),
                    &epoch.0.to_be_bytes(),
                ],
            )
            .as_bytes()
            .to_vec();
        let payload = serde_json::json!({
            "item_id": item.item_id.0,
            "acl_epoch": epoch.0,
            "purge_after": deadline.unix_time().secs(),
            "op_id": cmd.op_id.0,
        })
        .to_string();
        let payload_cipher = self
            .keys
            .seal_outbox_payload(self.rng.as_ref(), topic, event_id, payload.as_bytes())
            .map_err(|_| DriveErrorCode::Unavailable)?;
        tx.backend().enqueue_outbox(
            scope,
            &OutboxInsert {
                event_id,
                topic: String::from(topic),
                dedupe,
                payload_cipher,
                due_at: now,
            },
        )?;

        Ok(deadline)
    }
}

/// Encode an authenticated opaque pagination cursor (`base64url(item_uuid || mac_16)`).
fn encode_item_cursor(
    keys: &WorkspaceBlobKeys,
    actor_id: ActorId,
    parent_id: ItemId,
    last_item_id: ItemId,
) -> String {
    let mac = keys.compute_request_mac(
        "drive.list.cursor.v1",
        &[
            actor_id.0.as_bytes(),
            parent_id.0.as_bytes(),
            last_item_id.0.as_bytes(),
        ],
    );
    let mut raw = Vec::with_capacity(32);
    raw.extend_from_slice(last_item_id.0.as_bytes());
    raw.extend_from_slice(&mac.as_bytes()[..16]);
    maktab_crypto::base64url_encode(&raw)
}

/// Decode and authenticate an opaque pagination cursor bound to actor and parent folder.
fn decode_item_cursor(
    keys: &WorkspaceBlobKeys,
    actor_id: ActorId,
    parent_id: ItemId,
    cursor: &str,
) -> Result<ItemId, DriveError> {
    let raw = maktab_crypto::base64url_decode(cursor)
        .map_err(|_| DriveError::new(DriveErrorCode::InvalidInput))?;
    if raw.len() != 32 {
        return Err(DriveError::new(DriveErrorCode::InvalidInput));
    }
    let id_bytes = <[u8; 16]>::try_from(&raw[..16])
        .map_err(|_| DriveError::new(DriveErrorCode::InvalidInput))?;
    let last_item_id = ItemId(Uuid::from_bytes(id_bytes));
    let expected = keys.compute_request_mac(
        "drive.list.cursor.v1",
        &[
            actor_id.0.as_bytes(),
            parent_id.0.as_bytes(),
            last_item_id.0.as_bytes(),
        ],
    );
    if !maktab_crypto::constant_time_eq(&raw[16..], &expected.as_bytes()[..16]) {
        return Err(DriveError::new(DriveErrorCode::InvalidInput));
    }
    Ok(last_item_id)
}
