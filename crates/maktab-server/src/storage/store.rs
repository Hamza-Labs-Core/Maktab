//! Regional storage contract and an atomic in-memory implementation.
//!
//! This is the unit-test model of the storage rules. The PostgreSQL path is
//! [`crate::storage::pg::PgStorageTx`] on `migrations/0604_storage.sql`, which keeps
//! those rules in the Drive tables: `workspaces` (policy and `acl_epoch`), `drive_items`
//! (the mode), `item_ancestors`, `blobs` and `versions` (envelope pointers), plus
//! `workspace_keys` and `write_reservations`, with sharing in `acl_entries` (S06-02). There the scope is bound with
//! parameterized `pg_catalog.set_config('maktab.tenant_id' | 'maktab.workspace_id' |
//! 'maktab.region' | 'maktab.actor_id', $n, true)` after `SET LOCAL ROLE`; here
//! [`TxScope`] stands for that binding. Rows of another tenant are never
//! visible, a missing scope matches no rows and rejects every write, and pooled
//! connections carry no scope between transactions. Conditional updates
//! (`publish_version`, `swap_envelope`, `swap_wrapped_key`, `rotate_active_key`) are single
//! atomic statements so racing writers succeed at most once.

use crate::auth::Membership;
use crate::drive::acl::{AclEntryRow, AclSubject};
use maktab_protocol::acl::Permissions;
use maktab_protocol::auth::UnixTime;
use maktab_protocol::drive::{AccessBoundary, ItemId};
use maktab_protocol::objects::{KeyStatus, ObjectHead, ObjectScope, Purpose};
use maktab_protocol::sharing::{GroupId, ShareRole};
use maktab_protocol::{
    ActorId, EncryptionMode, HomeRegion, KeyId, ObjectId, TenantId, WorkspaceId,
};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};

/// Folder inheritance never walks further than this many ancestors.
pub const MAX_ANCESTOR_DEPTH: usize = 64;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StoreError {
    /// The regional database is unreachable. Callers fail closed with `503`.
    Unavailable,
    /// No transaction-local tenant scope was bound.
    NoScope,
    /// A uniqueness or compare-and-swap condition failed.
    Conflict,
    /// A foreign key or check constraint rejected the row.
    Constraint,
    /// An immutable column (mode, scope, home region) would change.
    Immutable,
    /// An idempotency key was reused with a different request body.
    IdempotencyMismatch,
}

/// Transaction-local authenticated scope.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct TxScope {
    pub tenant: Option<TenantId>,
    pub actor: Option<ActorId>,
}

impl TxScope {
    /// A pooled connection before any scope is bound.
    pub const fn unbound() -> Self {
        Self {
            tenant: None,
            actor: None,
        }
    }

    pub const fn bound(tenant: TenantId, actor: ActorId) -> Self {
        Self {
            tenant: Some(tenant),
            actor: Some(actor),
        }
    }
}

/// Opaque blob name: `HMAC-SHA256(workspace_address_key, SHA-256(sealed_bytes))`.
#[derive(Clone, Copy, Eq, Hash, PartialEq)]
pub struct BlobName(pub [u8; 32]);

impl core::fmt::Debug for BlobName {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("BlobName(..)")
    }
}

/// Workspace policy (`workspaces` in PostgreSQL; `acl_generation` is `acl_epoch`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WorkspaceRow {
    pub tenant_id: TenantId,
    pub workspace_id: WorkspaceId,
    pub home_region: HomeRegion,
    pub acl_generation: u64,
    /// Organization ceiling intersected with every document grant.
    pub ceiling: Permissions,
    /// A legal hold blocks key retirement and blob collection.
    pub legal_hold: bool,
}

/// `workspace_keys` row. Only the wrapped key and the KMS key version are stored.
#[derive(Clone, Eq, PartialEq)]
pub struct WorkspaceKeyRow {
    pub tenant_id: TenantId,
    pub workspace_id: WorkspaceId,
    pub dek_id: KeyId,
    pub generation: u64,
    pub kek_ref: String,
    pub kek_version: u32,
    pub wrapped_dek: Vec<u8>,
    pub status: KeyStatus,
    /// Earliest retirement time (backup retention). `None` while active.
    pub retain_until: Option<UnixTime>,
}

impl core::fmt::Debug for WorkspaceKeyRow {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("WorkspaceKeyRow")
            .field("generation", &self.generation)
            .field("status", &self.status)
            .finish_non_exhaustive()
    }
}

/// Item row (`drive_items` in PostgreSQL). `mode`, the scope IDs and the workspace never
/// change.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ObjectRow {
    pub tenant_id: TenantId,
    pub workspace_id: WorkspaceId,
    pub object_id: ObjectId,
    pub mode: EncryptionMode,
    pub head_version: u64,
    pub parent_id: Option<ObjectId>,
    /// The owner (`drive_items.owner_id`). Ownership is the creator grant; it is never an
    /// `acl_entries` row.
    pub owner_id: ActorId,
    /// A restricted item stops grants and ownership above it from flowing below it.
    pub boundary: AccessBoundary,
}

/// Physical envelope pointer of one logical version.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EnvelopePointer {
    /// `None` for Vault: the server never holds a Vault key.
    pub dek_id: Option<KeyId>,
    pub salt: Option<[u8; 32]>,
    pub blob_ref: BlobName,
    pub sealed_digest: [u8; 32],
}

/// Published envelope pointer (a `blobs` row referenced by `versions` in PostgreSQL).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct VersionRow {
    pub scope: ObjectScope,
    pub mode: EncryptionMode,
    pub pointer: EnvelopePointer,
}

/// Complete dimensions reserved before any byte is encrypted.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WriteReservation {
    pub scope: ObjectScope,
    pub dek_id: KeyId,
    pub salt: [u8; 32],
    pub chunks: u64,
    pub total_len: u64,
}

/// Result of an idempotent object insert.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Inserted {
    Created(ObjectHead),
    /// The same key and body were already applied; the original result is returned.
    Replayed(ObjectHead),
}

pub trait StorageStore: Send + Sync {
    fn workspace(
        &self,
        tx: &TxScope,
        workspace: WorkspaceId,
    ) -> Result<Option<WorkspaceRow>, StoreError>;
    fn insert_workspace(&self, tx: &TxScope, row: WorkspaceRow) -> Result<(), StoreError>;
    /// `UPDATE workspaces SET acl_epoch = acl_epoch + 1 ... RETURNING`.
    fn bump_acl_generation(&self, tx: &TxScope, workspace: WorkspaceId) -> Result<u64, StoreError>;

    fn membership(&self, tx: &TxScope, actor: ActorId) -> Result<Option<Membership>, StoreError>;
    fn groups_of(&self, tx: &TxScope, actor: ActorId) -> Result<Vec<GroupId>, StoreError>;

    fn object(
        &self,
        tx: &TxScope,
        workspace: WorkspaceId,
        object: ObjectId,
    ) -> Result<Option<ObjectRow>, StoreError>;
    /// `item_ancestors` for `object`, nearest first.
    fn ancestors(
        &self,
        tx: &TxScope,
        workspace: WorkspaceId,
        object: ObjectId,
    ) -> Result<Vec<ObjectRow>, StoreError>;
    fn acl(
        &self,
        tx: &TxScope,
        workspace: WorkspaceId,
        object: ObjectId,
    ) -> Result<Vec<AclEntryRow>, StoreError>;
    /// Insert the object and the idempotency record in one statement. The bound actor
    /// becomes the owner.
    fn insert_object(
        &self,
        tx: &TxScope,
        row: ObjectRow,
        idempotency_key: &str,
        body_digest: [u8; 32],
    ) -> Result<Inserted, StoreError>;
    /// Replace the `acl_entries` row of one subject and bump the workspace generation
    /// atomically. Owner is never a stored role, and a row grants a role or signing.
    fn put_acl(
        &self,
        tx: &TxScope,
        workspace: WorkspaceId,
        object: ObjectId,
        entry: AclEntryRow,
    ) -> Result<u64, StoreError>;
    /// Delete the `acl_entries` row of one subject and bump the workspace generation.
    fn delete_acl(
        &self,
        tx: &TxScope,
        workspace: WorkspaceId,
        object: ObjectId,
        subject: AclSubject,
    ) -> Result<u64, StoreError>;
    /// Re-parent within the same workspace. Bumps the generation; never touches the mode.
    fn move_object(
        &self,
        tx: &TxScope,
        workspace: WorkspaceId,
        object: ObjectId,
        parent: Option<ObjectId>,
    ) -> Result<u64, StoreError>;

    fn key(
        &self,
        tx: &TxScope,
        workspace: WorkspaceId,
        dek_id: KeyId,
    ) -> Result<Option<WorkspaceKeyRow>, StoreError>;
    fn active_key(
        &self,
        tx: &TxScope,
        workspace: WorkspaceId,
    ) -> Result<Option<WorkspaceKeyRow>, StoreError>;
    /// Demote the current active generation to retiring and insert `row` as the only
    /// active generation. `row.generation` must be exactly one above the current one.
    fn rotate_active_key(
        &self,
        tx: &TxScope,
        row: WorkspaceKeyRow,
        retain_old_until: UnixTime,
    ) -> Result<(), StoreError>;
    /// `UPDATE workspace_keys SET wrapped_dek, kek_version WHERE kek_version = old`.
    fn swap_wrapped_key(
        &self,
        tx: &TxScope,
        workspace: WorkspaceId,
        dek_id: KeyId,
        kek_versions: (u32, u32),
        wrapped_dek: Vec<u8>,
    ) -> Result<bool, StoreError>;
    /// `UPDATE workspace_keys SET status = to WHERE status = from`.
    fn set_key_status(
        &self,
        tx: &TxScope,
        workspace: WorkspaceId,
        dek_id: KeyId,
        from: KeyStatus,
        to: KeyStatus,
    ) -> Result<bool, StoreError>;

    /// Reserve `(dek_id, salt)` and the write dimensions. Reuse is a conflict.
    fn reserve_write(&self, tx: &TxScope, reservation: WriteReservation) -> Result<(), StoreError>;
    fn version(&self, tx: &TxScope, scope: &ObjectScope) -> Result<Option<VersionRow>, StoreError>;
    /// Publish the verified pointer. For originals `expected_head` must still be the head
    /// and the new version must be `expected_head + 1`; for other purposes the pinned
    /// original must exist. `acl_generation` must still be current.
    fn publish_version(
        &self,
        tx: &TxScope,
        row: VersionRow,
        expected_head: u64,
        acl_generation: u64,
    ) -> Result<ObjectHead, StoreError>;
    /// Compare-and-swap the physical envelope of an unchanged logical version.
    fn swap_envelope(
        &self,
        tx: &TxScope,
        scope: &ObjectScope,
        old_digest: [u8; 32],
        new: EnvelopePointer,
    ) -> Result<bool, StoreError>;
    /// Inventory of versions still sealed under `dek_id`.
    fn versions_for_key(
        &self,
        tx: &TxScope,
        workspace: WorkspaceId,
        dek_id: KeyId,
        limit: usize,
    ) -> Result<Vec<VersionRow>, StoreError>;
    /// Every blob a published pointer of this workspace still references.
    fn referenced_blobs(
        &self,
        tx: &TxScope,
        workspace: WorkspaceId,
    ) -> Result<HashSet<BlobName>, StoreError>;
}

/// Read access to workspace key generations: everything the key broker needs from the
/// regional database. [`StoreKeys`] adapts any [`StorageStore`]; on PostgreSQL it is
/// `storage::pg::PgKeyDirectory`.
pub trait KeyDirectory: Send + Sync {
    fn key(
        &self,
        tx: &TxScope,
        workspace: WorkspaceId,
        dek_id: KeyId,
    ) -> Result<Option<WorkspaceKeyRow>, StoreError>;
    fn active_key(
        &self,
        tx: &TxScope,
        workspace: WorkspaceId,
    ) -> Result<Option<WorkspaceKeyRow>, StoreError>;
}

/// The key rows of a [`StorageStore`].
pub struct StoreKeys(pub Arc<dyn StorageStore>);

impl KeyDirectory for StoreKeys {
    fn key(
        &self,
        tx: &TxScope,
        workspace: WorkspaceId,
        dek_id: KeyId,
    ) -> Result<Option<WorkspaceKeyRow>, StoreError> {
        self.0.key(tx, workspace, dek_id)
    }

    fn active_key(
        &self,
        tx: &TxScope,
        workspace: WorkspaceId,
    ) -> Result<Option<WorkspaceKeyRow>, StoreError> {
        self.0.active_key(tx, workspace)
    }
}

type ObjectKey = (TenantId, WorkspaceId, ObjectId);
type VersionKey = (TenantId, WorkspaceId, ObjectId, u64, Purpose);
type IdempotencyKey = (TenantId, ActorId, String);

fn version_key(scope: &ObjectScope) -> VersionKey {
    (
        scope.tenant_id,
        scope.workspace_id,
        scope.object_id,
        scope.version,
        scope.purpose,
    )
}

#[derive(Clone, Default)]
struct State {
    workspaces: HashMap<(TenantId, WorkspaceId), WorkspaceRow>,
    members: HashMap<(TenantId, ActorId), Membership>,
    groups: HashMap<(TenantId, GroupId), HashSet<ActorId>>,
    keys: HashMap<(TenantId, WorkspaceId, KeyId), WorkspaceKeyRow>,
    key_ids: HashSet<KeyId>,
    objects: HashMap<ObjectKey, ObjectRow>,
    /// Permanent identity registry: an object ID is bound to one mode forever.
    identities: HashMap<ObjectKey, EncryptionMode>,
    acl: HashMap<ObjectKey, Vec<AclEntryRow>>,
    versions: HashMap<VersionKey, VersionRow>,
    reservations: HashMap<(KeyId, [u8; 32]), WriteReservation>,
    idempotency: HashMap<IdempotencyKey, ([u8; 32], ObjectHead)>,
    unavailable: bool,
    failing_swaps: u32,
}

/// Point-in-time copy of the regional database, as restored from a domestic backup.
#[derive(Clone)]
pub struct StoreBackup(State);

/// Lock-protected in-memory store. Every trait method runs under one lock, which gives
/// the same atomicity as the conditional SQL statements.
#[derive(Default)]
pub struct InMemoryStorageStore {
    state: Mutex<State>,
}

impl InMemoryStorageStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn restore(backup: &StoreBackup) -> Self {
        let mut state = backup.0.clone();
        state.unavailable = false;
        state.failing_swaps = 0;
        Self {
            state: Mutex::new(state),
        }
    }

    pub fn backup(&self) -> StoreBackup {
        StoreBackup(self.admin().clone())
    }

    fn lock(&self) -> Result<MutexGuard<'_, State>, StoreError> {
        let state = self.state.lock().map_err(|_| StoreError::Unavailable)?;
        if state.unavailable {
            return Err(StoreError::Unavailable);
        }
        Ok(state)
    }

    fn admin(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn set_unavailable(&self, unavailable: bool) {
        self.admin().unavailable = unavailable;
    }

    /// The next `count` pointer swaps fail as if the process crashed before commit.
    pub fn fail_next_swaps(&self, count: u32) {
        self.admin().failing_swaps = count;
    }

    pub fn put_membership(&self, membership: Membership) {
        self.admin()
            .members
            .insert((membership.tenant, membership.actor), membership);
    }

    pub fn put_group_member(&self, tenant: TenantId, group: GroupId, actor: ActorId) {
        self.admin()
            .groups
            .entry((tenant, group))
            .or_default()
            .insert(actor);
    }

    pub fn remove_group_member(&self, tenant: TenantId, group: GroupId, actor: ActorId) {
        if let Some(members) = self.admin().groups.get_mut(&(tenant, group)) {
            members.remove(&actor);
        }
    }

    pub fn set_restricted(&self, tenant: TenantId, workspace: WorkspaceId, object: ObjectId) {
        if let Some(row) = self.admin().objects.get_mut(&(tenant, workspace, object)) {
            row.boundary = AccessBoundary::Restricted;
        }
    }

    /// Mirror of `set_workspace_policy`: a ceiling change moves the ACL generation too.
    pub fn set_ceiling(&self, tenant: TenantId, workspace: WorkspaceId, ceiling: Permissions) {
        if let Some(row) = self.admin().workspaces.get_mut(&(tenant, workspace)) {
            if row.ceiling != ceiling {
                row.ceiling = ceiling;
                row.acl_generation += 1;
            }
        }
    }

    pub fn set_legal_hold(&self, tenant: TenantId, workspace: WorkspaceId, hold: bool) {
        if let Some(row) = self.admin().workspaces.get_mut(&(tenant, workspace)) {
            row.legal_hold = hold;
        }
    }

    /// Mirror of the `objects_immutable` trigger: a direct `UPDATE` of the mode is always
    /// rejected, whoever issues it.
    pub fn raw_update_mode(
        &self,
        tx: &TxScope,
        workspace: WorkspaceId,
        object: ObjectId,
        mode: EncryptionMode,
    ) -> Result<(), StoreError> {
        let state = self.lock()?;
        let tenant = tx.tenant.ok_or(StoreError::NoScope)?;
        match state.objects.get(&(tenant, workspace, object)) {
            Some(row) if row.mode == mode => Ok(()),
            Some(_) => Err(StoreError::Immutable),
            None => Err(StoreError::Constraint),
        }
    }

    /// Mirror of the `workspaces_immutable` trigger.
    pub fn raw_update_home_region(
        &self,
        tx: &TxScope,
        workspace: WorkspaceId,
        region: HomeRegion,
    ) -> Result<(), StoreError> {
        let state = self.lock()?;
        let tenant = tx.tenant.ok_or(StoreError::NoScope)?;
        match state.workspaces.get(&(tenant, workspace)) {
            Some(row) if row.home_region == region => Ok(()),
            Some(_) => Err(StoreError::Immutable),
            None => Err(StoreError::Constraint),
        }
    }

    /// Delete an object row. Refused while versions or children reference it; the
    /// identity registry keeps the ID bound to its original mode afterwards.
    pub fn delete_object(
        &self,
        tx: &TxScope,
        workspace: WorkspaceId,
        object: ObjectId,
    ) -> Result<(), StoreError> {
        let mut state = self.lock()?;
        let tenant = tx.tenant.ok_or(StoreError::NoScope)?;
        let key = (tenant, workspace, object);
        let has_versions = state
            .versions
            .keys()
            .any(|version| (version.0, version.1, version.2) == key);
        let has_children = state.objects.values().any(|row| {
            row.tenant_id == tenant
                && row.workspace_id == workspace
                && row.parent_id == Some(object)
        });
        if has_versions || has_children {
            return Err(StoreError::Constraint);
        }
        state.objects.remove(&key);
        state.acl.remove(&key);
        Ok(())
    }

    pub fn version_count(&self) -> usize {
        self.admin().versions.len()
    }

    pub fn reservation_count(&self) -> usize {
        self.admin().reservations.len()
    }
}

fn ancestors_of(state: &State, tenant: TenantId, row: &ObjectRow) -> Vec<ObjectRow> {
    let mut found = Vec::new();
    let mut next = row.parent_id;
    while let Some(parent) = next {
        if found.len() >= MAX_ANCESTOR_DEPTH {
            break;
        }
        match state.objects.get(&(tenant, row.workspace_id, parent)) {
            Some(ancestor) => {
                found.push(*ancestor);
                next = ancestor.parent_id;
            }
            None => break,
        }
    }
    found
}

fn bump_generation(
    state: &mut State,
    tenant: TenantId,
    workspace: WorkspaceId,
) -> Result<u64, StoreError> {
    let row = state
        .workspaces
        .get_mut(&(tenant, workspace))
        .ok_or(StoreError::Constraint)?;
    row.acl_generation += 1;
    Ok(row.acl_generation)
}

impl StorageStore for InMemoryStorageStore {
    fn workspace(
        &self,
        tx: &TxScope,
        workspace: WorkspaceId,
    ) -> Result<Option<WorkspaceRow>, StoreError> {
        let state = self.lock()?;
        Ok(tx
            .tenant
            .and_then(|tenant| state.workspaces.get(&(tenant, workspace)).copied()))
    }

    fn insert_workspace(&self, tx: &TxScope, row: WorkspaceRow) -> Result<(), StoreError> {
        let mut state = self.lock()?;
        let tenant = tx.tenant.ok_or(StoreError::NoScope)?;
        if row.tenant_id != tenant {
            return Err(StoreError::Constraint);
        }
        let key = (tenant, row.workspace_id);
        if state.workspaces.contains_key(&key) {
            return Err(StoreError::Conflict);
        }
        state.workspaces.insert(key, row);
        Ok(())
    }

    fn bump_acl_generation(&self, tx: &TxScope, workspace: WorkspaceId) -> Result<u64, StoreError> {
        let mut state = self.lock()?;
        let tenant = tx.tenant.ok_or(StoreError::NoScope)?;
        bump_generation(&mut state, tenant, workspace)
    }

    fn membership(&self, tx: &TxScope, actor: ActorId) -> Result<Option<Membership>, StoreError> {
        let state = self.lock()?;
        Ok(tx
            .tenant
            .and_then(|tenant| state.members.get(&(tenant, actor)).copied()))
    }

    fn groups_of(&self, tx: &TxScope, actor: ActorId) -> Result<Vec<GroupId>, StoreError> {
        let state = self.lock()?;
        let Some(tenant) = tx.tenant else {
            return Ok(Vec::new());
        };
        Ok(state
            .groups
            .iter()
            .filter(|(key, members)| key.0 == tenant && members.contains(&actor))
            .map(|(key, _)| key.1)
            .collect())
    }

    fn object(
        &self,
        tx: &TxScope,
        workspace: WorkspaceId,
        object: ObjectId,
    ) -> Result<Option<ObjectRow>, StoreError> {
        let state = self.lock()?;
        Ok(tx
            .tenant
            .and_then(|tenant| state.objects.get(&(tenant, workspace, object)).copied()))
    }

    fn ancestors(
        &self,
        tx: &TxScope,
        workspace: WorkspaceId,
        object: ObjectId,
    ) -> Result<Vec<ObjectRow>, StoreError> {
        let state = self.lock()?;
        let Some(tenant) = tx.tenant else {
            return Ok(Vec::new());
        };
        Ok(state
            .objects
            .get(&(tenant, workspace, object))
            .map(|row| ancestors_of(&state, tenant, row))
            .unwrap_or_default())
    }

    fn acl(
        &self,
        tx: &TxScope,
        workspace: WorkspaceId,
        object: ObjectId,
    ) -> Result<Vec<AclEntryRow>, StoreError> {
        let state = self.lock()?;
        let Some(tenant) = tx.tenant else {
            return Ok(Vec::new());
        };
        Ok(state
            .acl
            .get(&(tenant, workspace, object))
            .cloned()
            .unwrap_or_default())
    }

    fn insert_object(
        &self,
        tx: &TxScope,
        row: ObjectRow,
        idempotency_key: &str,
        body_digest: [u8; 32],
    ) -> Result<Inserted, StoreError> {
        let mut state = self.lock()?;
        let (Some(tenant), Some(actor)) = (tx.tenant, tx.actor) else {
            return Err(StoreError::NoScope);
        };
        if row.tenant_id != tenant {
            return Err(StoreError::Constraint);
        }
        let idempotency = (tenant, actor, idempotency_key.to_owned());
        if let Some((digest, head)) = state.idempotency.get(&idempotency) {
            return if *digest == body_digest {
                Ok(Inserted::Replayed(*head))
            } else {
                Err(StoreError::IdempotencyMismatch)
            };
        }
        if !state.workspaces.contains_key(&(tenant, row.workspace_id)) {
            return Err(StoreError::Constraint);
        }
        let key = (tenant, row.workspace_id, row.object_id);
        if state.objects.contains_key(&key) {
            return Err(StoreError::Conflict);
        }
        // An ID once used for one mode can never come back as the other.
        if state
            .identities
            .get(&key)
            .is_some_and(|mode| *mode != row.mode)
        {
            return Err(StoreError::Immutable);
        }
        if let Some(parent) = row.parent_id {
            let Some(parent_row) = state.objects.get(&(tenant, row.workspace_id, parent)) else {
                return Err(StoreError::Constraint);
            };
            if ancestors_of(&state, tenant, parent_row).len() + 1 >= MAX_ANCESTOR_DEPTH {
                return Err(StoreError::Constraint);
            }
        }
        let head = ObjectHead {
            object_id: row.object_id,
            mode: row.mode,
            head_version: 0,
        };
        state.identities.insert(key, row.mode);
        state.objects.insert(
            key,
            ObjectRow {
                head_version: 0,
                // The creator grant is ownership.
                owner_id: actor,
                ..row
            },
        );
        state.idempotency.insert(idempotency, (body_digest, head));
        Ok(Inserted::Created(head))
    }

    fn put_acl(
        &self,
        tx: &TxScope,
        workspace: WorkspaceId,
        object: ObjectId,
        entry: AclEntryRow,
    ) -> Result<u64, StoreError> {
        let mut state = self.lock()?;
        let tenant = tx.tenant.ok_or(StoreError::NoScope)?;
        let key = (tenant, workspace, object);
        if !state.objects.contains_key(&key) {
            return Err(StoreError::Constraint);
        }
        // Mirror of the `acl_entries` checks: Owner is ownership, never a row, and a row
        // that grants neither a role nor signing does not exist.
        let empty = entry.role == ShareRole::None && !entry.signer;
        if entry.role == ShareRole::Owner || empty || entry.item_id != ItemId(object.0) {
            return Err(StoreError::Constraint);
        }
        let entries = state.acl.entry(key).or_default();
        entries.retain(|existing| existing.subject != entry.subject);
        entries.push(entry);
        bump_generation(&mut state, tenant, workspace)
    }

    fn delete_acl(
        &self,
        tx: &TxScope,
        workspace: WorkspaceId,
        object: ObjectId,
        subject: AclSubject,
    ) -> Result<u64, StoreError> {
        let mut state = self.lock()?;
        let tenant = tx.tenant.ok_or(StoreError::NoScope)?;
        let key = (tenant, workspace, object);
        if !state.objects.contains_key(&key) {
            return Err(StoreError::Constraint);
        }
        if let Some(entries) = state.acl.get_mut(&key) {
            entries.retain(|existing| existing.subject != subject);
        }
        bump_generation(&mut state, tenant, workspace)
    }

    fn move_object(
        &self,
        tx: &TxScope,
        workspace: WorkspaceId,
        object: ObjectId,
        parent: Option<ObjectId>,
    ) -> Result<u64, StoreError> {
        let mut state = self.lock()?;
        let tenant = tx.tenant.ok_or(StoreError::NoScope)?;
        let key = (tenant, workspace, object);
        if !state.objects.contains_key(&key) {
            return Err(StoreError::Constraint);
        }
        if let Some(parent) = parent {
            let Some(parent_row) = state.objects.get(&(tenant, workspace, parent)).copied() else {
                return Err(StoreError::Constraint);
            };
            let chain = ancestors_of(&state, tenant, &parent_row);
            // No cycles and no unbounded depth.
            if parent == object
                || chain.iter().any(|ancestor| ancestor.object_id == object)
                || chain.len() + 1 >= MAX_ANCESTOR_DEPTH
            {
                return Err(StoreError::Constraint);
            }
        }
        if let Some(row) = state.objects.get_mut(&key) {
            row.parent_id = parent;
        }
        bump_generation(&mut state, tenant, workspace)
    }

    fn key(
        &self,
        tx: &TxScope,
        workspace: WorkspaceId,
        dek_id: KeyId,
    ) -> Result<Option<WorkspaceKeyRow>, StoreError> {
        let state = self.lock()?;
        Ok(tx
            .tenant
            .and_then(|tenant| state.keys.get(&(tenant, workspace, dek_id)).cloned()))
    }

    fn active_key(
        &self,
        tx: &TxScope,
        workspace: WorkspaceId,
    ) -> Result<Option<WorkspaceKeyRow>, StoreError> {
        let state = self.lock()?;
        let Some(tenant) = tx.tenant else {
            return Ok(None);
        };
        Ok(state
            .keys
            .values()
            .find(|row| {
                row.tenant_id == tenant
                    && row.workspace_id == workspace
                    && row.status == KeyStatus::Active
            })
            .cloned())
    }

    fn rotate_active_key(
        &self,
        tx: &TxScope,
        row: WorkspaceKeyRow,
        retain_old_until: UnixTime,
    ) -> Result<(), StoreError> {
        let mut state = self.lock()?;
        let tenant = tx.tenant.ok_or(StoreError::NoScope)?;
        if row.tenant_id != tenant || row.status != KeyStatus::Active {
            return Err(StoreError::Constraint);
        }
        let Some(workspace) = state.workspaces.get(&(tenant, row.workspace_id)) else {
            return Err(StoreError::Constraint);
        };
        // Approved regional key references only.
        if !crate::storage::kms::kek_ref_is_approved(&row.kek_ref, workspace.home_region) {
            return Err(StoreError::Constraint);
        }
        if state.key_ids.contains(&row.dek_id) {
            return Err(StoreError::Conflict);
        }
        let latest = state
            .keys
            .values()
            .filter(|key| key.tenant_id == tenant && key.workspace_id == row.workspace_id)
            .map(|key| key.generation)
            .max()
            .unwrap_or(0);
        if row.generation != latest + 1 {
            return Err(StoreError::Conflict);
        }
        for key in state.keys.values_mut() {
            if key.tenant_id == tenant
                && key.workspace_id == row.workspace_id
                && key.status == KeyStatus::Active
            {
                key.status = KeyStatus::Retiring;
                key.retain_until = Some(retain_old_until);
            }
        }
        state.key_ids.insert(row.dek_id);
        state
            .keys
            .insert((tenant, row.workspace_id, row.dek_id), row);
        Ok(())
    }

    fn swap_wrapped_key(
        &self,
        tx: &TxScope,
        workspace: WorkspaceId,
        dek_id: KeyId,
        kek_versions: (u32, u32),
        wrapped_dek: Vec<u8>,
    ) -> Result<bool, StoreError> {
        let mut state = self.lock()?;
        let tenant = tx.tenant.ok_or(StoreError::NoScope)?;
        if state.failing_swaps > 0 {
            state.failing_swaps -= 1;
            return Err(StoreError::Unavailable);
        }
        let (old_version, new_version) = kek_versions;
        match state.keys.get_mut(&(tenant, workspace, dek_id)) {
            Some(row) if row.kek_version == old_version => {
                row.kek_version = new_version;
                row.wrapped_dek = wrapped_dek;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    fn set_key_status(
        &self,
        tx: &TxScope,
        workspace: WorkspaceId,
        dek_id: KeyId,
        from: KeyStatus,
        to: KeyStatus,
    ) -> Result<bool, StoreError> {
        let mut state = self.lock()?;
        let tenant = tx.tenant.ok_or(StoreError::NoScope)?;
        // A retiring, disabled or retired generation never becomes the write generation.
        if to == KeyStatus::Active {
            return Err(StoreError::Constraint);
        }
        match state.keys.get_mut(&(tenant, workspace, dek_id)) {
            Some(row) if row.status == from => {
                row.status = to;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    fn reserve_write(&self, tx: &TxScope, reservation: WriteReservation) -> Result<(), StoreError> {
        let mut state = self.lock()?;
        let tenant = tx.tenant.ok_or(StoreError::NoScope)?;
        if reservation.scope.tenant_id != tenant {
            return Err(StoreError::Constraint);
        }
        let usable = state
            .keys
            .get(&(tenant, reservation.scope.workspace_id, reservation.dek_id))
            .is_some_and(|key| key.status.may_encrypt());
        if !usable {
            return Err(StoreError::Constraint);
        }
        let key = (reservation.dek_id, reservation.salt);
        if state.reservations.contains_key(&key) {
            return Err(StoreError::Conflict);
        }
        state.reservations.insert(key, reservation);
        Ok(())
    }

    fn version(&self, tx: &TxScope, scope: &ObjectScope) -> Result<Option<VersionRow>, StoreError> {
        let state = self.lock()?;
        if tx.tenant != Some(scope.tenant_id) {
            return Ok(None);
        }
        Ok(state.versions.get(&version_key(scope)).copied())
    }

    fn publish_version(
        &self,
        tx: &TxScope,
        row: VersionRow,
        expected_head: u64,
        acl_generation: u64,
    ) -> Result<ObjectHead, StoreError> {
        let mut state = self.lock()?;
        let tenant = tx.tenant.ok_or(StoreError::NoScope)?;
        let scope = row.scope;
        if scope.tenant_id != tenant {
            return Err(StoreError::Constraint);
        }
        let object_key = (tenant, scope.workspace_id, scope.object_id);
        let Some(object) = state.objects.get(&object_key).copied() else {
            return Err(StoreError::Constraint);
        };
        let Some(workspace) = state.workspaces.get(&(tenant, scope.workspace_id)).copied() else {
            return Err(StoreError::Constraint);
        };
        // The child row references the parent including its mode.
        if object.mode != row.mode {
            return Err(StoreError::Immutable);
        }
        match row.mode {
            EncryptionMode::Standard => {
                let (Some(dek_id), Some(salt)) = (row.pointer.dek_id, row.pointer.salt) else {
                    return Err(StoreError::Constraint);
                };
                // Same-workspace key and a reservation made for exactly this write.
                let has_key = state
                    .keys
                    .contains_key(&(tenant, scope.workspace_id, dek_id));
                let reserved = state
                    .reservations
                    .get(&(dek_id, salt))
                    .is_some_and(|reserved| reserved.scope == scope);
                if !has_key || !reserved {
                    return Err(StoreError::Constraint);
                }
            }
            EncryptionMode::Vault => {
                // Vault forbids a server key and every server-produced representation.
                if row.pointer.dek_id.is_some()
                    || row.pointer.salt.is_some()
                    || scope.purpose.is_derivative()
                    || scope.purpose == Purpose::Quarantine
                {
                    return Err(StoreError::Constraint);
                }
            }
        }
        if workspace.acl_generation != acl_generation {
            return Err(StoreError::Conflict);
        }
        let key = version_key(&scope);
        if state.versions.contains_key(&key) {
            return Err(StoreError::Conflict);
        }
        let head_version = if scope.purpose == Purpose::Original {
            if object.head_version != expected_head || scope.version != expected_head + 1 {
                return Err(StoreError::Conflict);
            }
            scope.version
        } else {
            let original = (
                tenant,
                scope.workspace_id,
                scope.object_id,
                scope.version,
                Purpose::Original,
            );
            if !state.versions.contains_key(&original) {
                return Err(StoreError::Constraint);
            }
            object.head_version
        };
        state.versions.insert(key, row);
        if let Some(object) = state.objects.get_mut(&object_key) {
            object.head_version = head_version;
        }
        Ok(ObjectHead {
            object_id: scope.object_id,
            mode: row.mode,
            head_version,
        })
    }

    fn swap_envelope(
        &self,
        tx: &TxScope,
        scope: &ObjectScope,
        old_digest: [u8; 32],
        new: EnvelopePointer,
    ) -> Result<bool, StoreError> {
        let mut state = self.lock()?;
        let tenant = tx.tenant.ok_or(StoreError::NoScope)?;
        if scope.tenant_id != tenant {
            return Err(StoreError::Constraint);
        }
        if state.failing_swaps > 0 {
            state.failing_swaps -= 1;
            return Err(StoreError::Unavailable);
        }
        let (Some(dek_id), Some(salt)) = (new.dek_id, new.salt) else {
            return Err(StoreError::Constraint);
        };
        let reserved = state
            .reservations
            .get(&(dek_id, salt))
            .is_some_and(|reserved| reserved.scope == *scope);
        if !reserved {
            return Err(StoreError::Constraint);
        }
        match state.versions.get_mut(&version_key(scope)) {
            Some(row)
                if row.mode == EncryptionMode::Standard
                    && row.pointer.sealed_digest == old_digest =>
            {
                row.pointer = new;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    fn versions_for_key(
        &self,
        tx: &TxScope,
        workspace: WorkspaceId,
        dek_id: KeyId,
        limit: usize,
    ) -> Result<Vec<VersionRow>, StoreError> {
        let state = self.lock()?;
        let Some(tenant) = tx.tenant else {
            return Ok(Vec::new());
        };
        let mut rows: Vec<VersionRow> = state
            .versions
            .values()
            .filter(|row| {
                row.scope.tenant_id == tenant
                    && row.scope.workspace_id == workspace
                    && row.pointer.dek_id == Some(dek_id)
            })
            .copied()
            .collect();
        rows.sort_by_key(|row| {
            (
                row.scope.object_id.0,
                row.scope.version,
                row.scope.purpose.code(),
            )
        });
        rows.truncate(limit);
        Ok(rows)
    }

    fn referenced_blobs(
        &self,
        tx: &TxScope,
        workspace: WorkspaceId,
    ) -> Result<HashSet<BlobName>, StoreError> {
        let state = self.lock()?;
        let Some(tenant) = tx.tenant else {
            return Ok(HashSet::new());
        };
        Ok(state
            .versions
            .values()
            .filter(|row| row.scope.tenant_id == tenant && row.scope.workspace_id == workspace)
            .map(|row| row.pointer.blob_ref)
            .collect())
    }
}
