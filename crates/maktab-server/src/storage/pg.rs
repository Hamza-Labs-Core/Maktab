//! PostgreSQL path of Standard envelope storage (S04-04) on the unified Drive schema.
//!
//! [`PgStorageTx`] runs every statement of `migrations/0605_storage.sql` under the same
//! runtime database rules as Drive. It starts through [`crate::drive::pg`]: the full
//! runtime-login predicate is re-run, the transaction does `SET LOCAL ROLE` to the
//! verified Drive service role, pins `search_path = pg_catalog, public, pg_temp`, and
//! binds `maktab.tenant_id`, `maktab.workspace_id`, `maktab.region` and
//! `maktab.actor_id` through parameterized `pg_catalog.set_config(..., true)`. Nothing
//! is bound with `SET LOCAL` and no value is interpolated into SQL.
//!
//! The request role (`maktab_drive_app`) creates items, reads keys and reserves writes.
//! Sharing is not written here: it has one model, `0602_acl.sql`, behind
//! [`crate::drive::acl`]. The admin role
//! (`maktab_drive_admin`) owns key generations, rotation, envelope swaps and workspace
//! policy. The database enforces that split; this type only issues the statements.
//!
//! The mode of an item lives in one place, `drive_items.encryption_mode`. Nothing here
//! takes a mode for an existing item.

use crate::authz::policy::BlobKeyUse;
use crate::clock::Clock;
use crate::drive::acl::{AclAuthority, AclRevocation};
use crate::drive::pg::{begin_scoped, map_pg_err, VerifiedLogin};
use crate::drive::{ActiveWorkspaceKey, DriveError, WorkspaceKeys};
use crate::storage::kms::{KeyError, Kms, StandardKeyBroker};
use crate::storage::store::{KeyDirectory, StoreError, TxScope, WorkspaceKeyRow};
use maktab_crypto::SecretBytes;
use maktab_protocol::acl::Permissions;
use maktab_protocol::auth::UnixTime;
use maktab_protocol::drive::{
    AclEpoch, BlobId, DekId, DriveErrorCode, DriveScope, ItemId, ItemKind, StorageMac,
};
use maktab_protocol::objects::KeyStatus;
use maktab_protocol::{ActorId, HomeRegion, KeyId, WorkspaceId};
use postgres::{Client, Row, Transaction};
use std::sync::{Arc, Mutex, MutexGuard};

/// Workspace sharing policy read from `workspaces`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WorkspacePolicy {
    /// The single generation that invalidates outstanding grants.
    pub acl_epoch: AclEpoch,
    /// Organization ceiling intersected with every document grant.
    pub ceiling: Permissions,
    /// A legal hold blocks key retirement and blob collection.
    pub legal_hold: bool,
}

/// The fixed mode of one item.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ItemMode {
    pub vault: bool,
}

/// `workspace_keys` row. Only the wrapped key and the KMS key version are stored.
#[derive(Clone, Eq, PartialEq)]
pub struct StoredKey {
    pub dek_id: DekId,
    pub generation: i64,
    pub kek_ref: String,
    pub kek_version: i32,
    pub wrapped_dek: Vec<u8>,
    pub status: KeyStatus,
    /// Earliest retirement time. `None` while active.
    pub retain_until: Option<UnixTime>,
}

impl core::fmt::Debug for StoredKey {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("StoredKey")
            .field("generation", &self.generation)
            .field("status", &self.status)
            .finish_non_exhaustive()
    }
}

/// The next key generation of a workspace. `kek_ref` is a name, never a credential.
#[derive(Clone, Copy)]
pub struct NewKey<'a> {
    pub dek_id: DekId,
    pub generation: i64,
    pub kek_ref: &'a str,
    pub kek_version: i32,
    pub wrapped_dek: &'a [u8],
}

pub use crate::drive::NewReservation;

/// The new physical envelope of an unchanged logical Standard blob.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NewEnvelope {
    pub dek_id: DekId,
    pub key_version: i32,
    pub salt: [u8; 32],
    pub storage_mac: StorageMac,
    pub sealed_digest: [u8; 32],
}

/// Scoped storage transaction under a verified, non-owner Drive service role.
pub struct PgStorageTx<'a> {
    scope: DriveScope,
    tx: Transaction<'a>,
}

fn unavailable() -> DriveError {
    DriveError::new(DriveErrorCode::Unavailable)
}

fn invalid() -> DriveError {
    DriveError::new(DriveErrorCode::InvalidInput)
}

fn key_status(code: &str) -> Result<KeyStatus, DriveError> {
    match code {
        "active" => Ok(KeyStatus::Active),
        "retiring" => Ok(KeyStatus::Retiring),
        "disabled" => Ok(KeyStatus::Disabled),
        "retired" => Ok(KeyStatus::Retired),
        _ => Err(unavailable()),
    }
}

fn permissions(bits: i32) -> Result<Permissions, DriveError> {
    u32::try_from(bits)
        .ok()
        .and_then(Permissions::from_bits)
        .ok_or_else(unavailable)
}

fn permission_bits(value: Permissions) -> Result<i32, DriveError> {
    i32::try_from(value.bits()).map_err(|_| invalid())
}

fn unix_time(secs: Option<i64>) -> Option<UnixTime> {
    secs.map(|value| UnixTime(u64::try_from(value).unwrap_or(0)))
}

const KEY_COLS: &str = "dek_id, generation, kek_ref, kek_version, wrapped_dek, status::text, \
     EXTRACT(EPOCH FROM retain_until)::bigint";

fn row_to_key(row: &Row) -> Result<StoredKey, DriveError> {
    let status: String = row.get(5);
    Ok(StoredKey {
        dek_id: DekId(row.get(0)),
        generation: row.get(1),
        kek_ref: row.get(2),
        kek_version: row.get(3),
        wrapped_dek: row.get(4),
        status: key_status(&status)?,
        retain_until: unix_time(row.get(6)),
    })
}

impl<'a> PgStorageTx<'a> {
    /// Start a storage transaction. `actor` is bound as `maktab.actor_id`; item creation
    /// needs it, key maintenance does not.
    pub fn begin(
        client: &'a mut Client,
        verified: &VerifiedLogin,
        scope: DriveScope,
        actor: Option<ActorId>,
    ) -> Result<Self, DriveError> {
        let tx = begin_scoped(client, verified, scope, actor)?;
        Ok(Self { scope, tx })
    }

    pub fn scope(&self) -> DriveScope {
        self.scope
    }

    pub fn commit(self) -> Result<(), DriveError> {
        self.tx.commit().map_err(map_pg_err)
    }

    pub fn rollback(self) -> Result<(), DriveError> {
        self.tx.rollback().map_err(map_pg_err)
    }

    /// Sharing policy of the bound workspace. `NotFound` outside its home region.
    pub fn workspace_policy(&mut self) -> Result<WorkspacePolicy, DriveError> {
        let row = self
            .tx
            .query_opt(
                "SELECT acl_epoch, ceiling_bits, legal_hold, reconcile_pending FROM workspaces \
                  WHERE tenant_id = $1 AND workspace_id = $2",
                &[&self.scope.tenant_id.0, &self.scope.workspace_id.0],
            )
            .map_err(map_pg_err)?
            .ok_or_else(|| DriveError::new(DriveErrorCode::NotFound))?;
        if row.get::<_, bool>(3) {
            return Err(DriveError::restore_pending());
        }
        Ok(WorkspacePolicy {
            acl_epoch: AclEpoch(row.get(0)),
            ceiling: permissions(row.get(1))?,
            legal_hold: row.get(2),
        })
    }

    /// Admin role: set the organization ceiling and the workspace legal hold. A ceiling
    /// change moves `acl_epoch` in the same statement, so every cached decision and every
    /// outstanding gateway grant issued under the old ceiling stops working
    /// (`workspaces_ceiling_moves_epoch` refuses a ceiling change that does not). Taking a
    /// permission out of the ceiling is a revocation for the whole workspace: it appends a
    /// revocation ledger entry through `authority` in this transaction, so a restore
    /// cannot bring the wider ceiling back.
    pub fn set_workspace_policy(
        &mut self,
        authority: &AclAuthority,
        ceiling: Permissions,
        legal_hold: bool,
    ) -> Result<(), DriveError> {
        let bits = permission_bits(ceiling)?;
        let scope = self.scope;
        let before = self
            .tx
            .query_opt(
                "SELECT ceiling_bits FROM workspaces \
                  WHERE tenant_id = $1 AND workspace_id = $2 FOR UPDATE",
                &[&scope.tenant_id.0, &scope.workspace_id.0],
            )
            .map_err(map_pg_err)?
            .ok_or_else(|| DriveError::new(DriveErrorCode::NotFound))?;
        let before = permissions(before.get(0))?;
        let updated = self
            .tx
            .query_opt(
                "UPDATE workspaces SET ceiling_bits = $3, legal_hold = $4, \
                        acl_epoch = acl_epoch + CASE WHEN ceiling_bits = $3 THEN 0 ELSE 1 END \
                  WHERE tenant_id = $1 AND workspace_id = $2 \
                 RETURNING acl_epoch",
                &[
                    &self.scope.tenant_id.0,
                    &self.scope.workspace_id.0,
                    &bits,
                    &legal_hold,
                ],
            )
            .map_err(map_pg_err)?
            .ok_or_else(|| DriveError::new(DriveErrorCode::NotFound))?;
        if ceiling.contains(before) {
            return Ok(());
        }
        let revocation = AclRevocation::CeilingLowered { ceiling };
        authority.ledger_change(scope, revocation, AclEpoch(updated.get(0)), || {
            self.tx
                .query_one(
                    "INSERT INTO drive_ledger_applied (tenant_id, workspace_id) \
                     VALUES ($1, $2) RETURNING entry_id",
                    &[&scope.tenant_id.0, &scope.workspace_id.0],
                )
                .map(|row| row.get(0))
                .map_err(map_pg_err)
        })
    }

    /// Create an item with its closure rows, creator grant and idempotency record.
    /// Returns `false` when the same key and body were already applied. The mode is
    /// explicit and fixed here; an item ID that was ever used keeps its first mode.
    #[allow(clippy::too_many_arguments)]
    pub fn create_object(
        &mut self,
        item_id: ItemId,
        vault: bool,
        parent_id: ItemId,
        kind: ItemKind,
        name: &str,
        idempotency_key: &str,
        body_digest: &[u8; 32],
    ) -> Result<bool, DriveError> {
        let mode = if vault { "vault" } else { "standard" };
        let kind_s = kind.as_str();
        let digest: &[u8] = body_digest;
        let row = self
            .tx
            .query_one(
                "SELECT storage_create_object($1, $2::text::encryption_mode, $3, $4, $5, $6, $7)",
                &[
                    &item_id.0,
                    &mode,
                    &parent_id.0,
                    &kind_s,
                    &name,
                    &idempotency_key,
                    &digest,
                ],
            )
            .map_err(map_pg_err)?;
        Ok(row.get(0))
    }

    /// The fixed mode of an item, or `None` when it is not visible.
    pub fn item_mode(&mut self, item_id: ItemId) -> Result<Option<ItemMode>, DriveError> {
        let row = self
            .tx
            .query_opt(
                "SELECT encryption_mode = 'vault'::encryption_mode \
                   FROM drive_items \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND item_id = $3",
                &[
                    &self.scope.tenant_id.0,
                    &self.scope.workspace_id.0,
                    &item_id.0,
                ],
            )
            .map_err(map_pg_err)?;
        Ok(row.map(|row| ItemMode { vault: row.get(0) }))
    }

    /// One key generation of the bound workspace.
    pub fn key(&mut self, dek_id: DekId) -> Result<Option<StoredKey>, DriveError> {
        let query = format!(
            "SELECT {KEY_COLS} FROM workspace_keys \
              WHERE tenant_id = $1 AND workspace_id = $2 AND dek_id = $3"
        );
        let row = self
            .tx
            .query_opt(
                &query,
                &[
                    &self.scope.tenant_id.0,
                    &self.scope.workspace_id.0,
                    &dek_id.0,
                ],
            )
            .map_err(map_pg_err)?;
        row.as_ref().map(row_to_key).transpose()
    }

    /// The single generation new writes use.
    pub fn active_key(&mut self) -> Result<Option<StoredKey>, DriveError> {
        let query = format!(
            "SELECT {KEY_COLS} FROM workspace_keys \
              WHERE tenant_id = $1 AND workspace_id = $2 AND status = 'active'"
        );
        let row = self
            .tx
            .query_opt(
                &query,
                &[&self.scope.tenant_id.0, &self.scope.workspace_id.0],
            )
            .map_err(map_pg_err)?;
        row.as_ref().map(row_to_key).transpose()
    }

    /// Admin role: install `key` as the only active generation. The previous active
    /// generation becomes decrypt-only until `retain_old_until`. `key.generation` must be
    /// exactly one above the latest generation (1 for the first key of a workspace).
    pub fn rotate_active_key(
        &mut self,
        key: &NewKey<'_>,
        retain_old_until: UnixTime,
    ) -> Result<(), DriveError> {
        let retain = retain_old_until.secs() as f64;
        self.tx
            .query_one(
                "SELECT storage_rotate_active_key($1, $2, $3, $4, $5, to_timestamp($6::float8))",
                &[
                    &key.dek_id.0,
                    &key.generation,
                    &key.kek_ref,
                    &key.kek_version,
                    &key.wrapped_dek,
                    &retain,
                ],
            )
            .map_err(map_pg_err)?;
        Ok(())
    }

    /// Admin role: store the key re-wrapped under a newer KMS key version. Applies only
    /// while the row still carries `from_version`, so racing workers succeed at most once.
    pub fn swap_wrapped_key(
        &mut self,
        dek_id: DekId,
        from_version: i32,
        to_version: i32,
        wrapped_dek: &[u8],
    ) -> Result<bool, DriveError> {
        let updated = self
            .tx
            .execute(
                "UPDATE workspace_keys SET wrapped_dek = $6, kek_version = $5 \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND dek_id = $3 \
                    AND kek_version = $4",
                &[
                    &self.scope.tenant_id.0,
                    &self.scope.workspace_id.0,
                    &dek_id.0,
                    &from_version,
                    &to_version,
                    &wrapped_dek,
                ],
            )
            .map_err(map_pg_err)?;
        Ok(updated == 1)
    }

    /// Admin role: move a generation from `from` to `to`. The database allows only
    /// active -> retiring or disabled, and retiring -> disabled or retired.
    pub fn set_key_status(
        &mut self,
        dek_id: DekId,
        from: KeyStatus,
        to: KeyStatus,
    ) -> Result<bool, DriveError> {
        let from_s = from.as_str();
        let to_s = to.as_str();
        let updated = self
            .tx
            .execute(
                "UPDATE workspace_keys SET status = $5::text::workspace_key_status \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND dek_id = $3 \
                    AND status = $4::text::workspace_key_status",
                &[
                    &self.scope.tenant_id.0,
                    &self.scope.workspace_id.0,
                    &dek_id.0,
                    &from_s,
                    &to_s,
                ],
            )
            .map_err(map_pg_err)?;
        Ok(updated == 1)
    }

    /// Reserve `(dek_id, salt)` and the write dimensions of a Standard envelope. Reuse is
    /// a conflict, and a Vault item can never reserve a server-side write.
    pub fn reserve_write(&mut self, reservation: &NewReservation) -> Result<(), DriveError> {
        let purpose = i16::try_from(reservation.purpose.code()).map_err(|_| invalid())?;
        let salt: &[u8] = &reservation.salt;
        self.tx
            .execute(
                "INSERT INTO write_reservations \
                    (tenant_id, workspace_id, item_id, object_id, version, purpose, dek_id, \
                     salt, chunk_count, total_len) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
                &[
                    &self.scope.tenant_id.0,
                    &self.scope.workspace_id.0,
                    &reservation.item_id.0,
                    &reservation.object_id.0,
                    &reservation.object_version,
                    &purpose,
                    &reservation.dek_id.0,
                    &salt,
                    &reservation.chunk_count,
                    &reservation.total_len,
                ],
            )
            .map_err(map_pg_err)?;
        Ok(())
    }

    /// Admin role: ready Standard blobs still sealed under `dek_id`, for re-encryption.
    pub fn blobs_for_key(&mut self, dek_id: DekId, limit: u32) -> Result<Vec<BlobId>, DriveError> {
        let lim = i64::from(limit);
        let rows = self
            .tx
            .query(
                "SELECT blob_id FROM blobs \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND dek_id = $3 \
                    AND state = 'ready' \
                  ORDER BY blob_id ASC \
                  LIMIT $4",
                &[
                    &self.scope.tenant_id.0,
                    &self.scope.workspace_id.0,
                    &dek_id.0,
                    &lim,
                ],
            )
            .map_err(map_pg_err)?;
        let mut out = Vec::with_capacity(rows.len());
        for row in &rows {
            let bytes: Vec<u8> = row.get(0);
            let id = <[u8; 32]>::try_from(bytes.as_slice()).map_err(|_| unavailable())?;
            out.push(BlobId::from_bytes(id));
        }
        Ok(out)
    }

    /// Admin role: compare-and-swap the physical envelope of an unchanged logical
    /// Standard blob. The new `(dek_id, salt)` must be reserved for the same envelope
    /// scope and the target generation must be active or retiring. Returns `false` when
    /// `old_digest` is no longer the stored envelope.
    pub fn swap_envelope(
        &mut self,
        blob_id: BlobId,
        old_digest: &[u8; 32],
        new: &NewEnvelope,
    ) -> Result<bool, DriveError> {
        let id: &[u8] = blob_id.as_bytes();
        let old: &[u8] = old_digest;
        let salt: &[u8] = &new.salt;
        let mac: &[u8] = new.storage_mac.as_bytes();
        let digest: &[u8] = &new.sealed_digest;
        let row = self
            .tx
            .query_one(
                "SELECT storage_swap_envelope($1, $2, $3, $4, $5, $6, $7)",
                &[
                    &id,
                    &old,
                    &new.dek_id.0,
                    &new.key_version,
                    &salt,
                    &mac,
                    &digest,
                ],
            )
            .map_err(map_pg_err)?;
        Ok(row.get(0))
    }
}

/// `workspace_keys` on PostgreSQL as the key broker's directory.
///
/// It owns one pooled connection of the request role. Every lookup is its own short,
/// scoped transaction, so the key row is read from the primary each time and a disabled
/// or retired generation is seen at once. Nothing is cached here.
pub struct PgKeyDirectory {
    region: HomeRegion,
    conn: Mutex<(Client, VerifiedLogin)>,
}

impl PgKeyDirectory {
    pub fn new(region: HomeRegion, client: Client, verified: VerifiedLogin) -> Self {
        Self {
            region,
            conn: Mutex::new((client, verified)),
        }
    }

    fn conn(&self) -> MutexGuard<'_, (Client, VerifiedLogin)> {
        self.conn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn scope(&self, tx: &TxScope, workspace: WorkspaceId) -> Result<DriveScope, StoreError> {
        let tenant_id = tx.tenant.ok_or(StoreError::NoScope)?;
        Ok(DriveScope {
            tenant_id,
            workspace_id: workspace,
            region: self.region,
        })
    }

    /// Run `work` in one scoped transaction and commit it.
    fn with<T>(
        &self,
        scope: DriveScope,
        actor: Option<ActorId>,
        work: impl FnOnce(&mut PgStorageTx<'_>) -> Result<T, DriveError>,
    ) -> Result<T, DriveError> {
        if scope.region != self.region {
            // No cross-region access and no remote fallback.
            return Err(DriveError::new(DriveErrorCode::NotFound));
        }
        let mut guard = self.conn();
        let (client, verified) = &mut *guard;
        let mut tx = PgStorageTx::begin(client, verified, scope, actor)?;
        let out = work(&mut tx)?;
        tx.commit()?;
        Ok(out)
    }

    fn row(&self, scope: DriveScope, key: StoredKey) -> Result<WorkspaceKeyRow, StoreError> {
        Ok(WorkspaceKeyRow {
            tenant_id: scope.tenant_id,
            workspace_id: scope.workspace_id,
            dek_id: KeyId(key.dek_id.0),
            generation: u64::try_from(key.generation).map_err(|_| StoreError::Constraint)?,
            kek_ref: key.kek_ref,
            kek_version: u32::try_from(key.kek_version).map_err(|_| StoreError::Constraint)?,
            wrapped_dek: key.wrapped_dek,
            status: key.status,
            retain_until: key.retain_until,
        })
    }
}

/// A key lookup fails closed: anything but a clean answer is `Unavailable`.
fn directory_error(_: DriveError) -> StoreError {
    StoreError::Unavailable
}

impl KeyDirectory for PgKeyDirectory {
    fn key(
        &self,
        tx: &TxScope,
        workspace: WorkspaceId,
        dek_id: KeyId,
    ) -> Result<Option<WorkspaceKeyRow>, StoreError> {
        let scope = self.scope(tx, workspace)?;
        let found = self
            .with(scope, tx.actor, |pg| pg.key(DekId(dek_id.0)))
            .map_err(directory_error)?;
        found.map(|key| self.row(scope, key)).transpose()
    }

    fn active_key(
        &self,
        tx: &TxScope,
        workspace: WorkspaceId,
    ) -> Result<Option<WorkspaceKeyRow>, StoreError> {
        let scope = self.scope(tx, workspace)?;
        let found = self
            .with(scope, tx.actor, |pg| pg.active_key())
            .map_err(directory_error)?;
        found.map(|key| self.row(scope, key)).transpose()
    }
}

/// Workspace keys of the Drive blob path on PostgreSQL.
///
/// Key rows come from [`PgKeyDirectory`] and plaintext keys from the S04-04
/// [`StandardKeyBroker`], which rechecks the row on every call, keeps a key in zeroizing
/// memory for at most 60 seconds and never shares it across workspaces. Reservations are
/// committed in their own transaction before the blob service seals anything.
pub struct PgWorkspaceKeys {
    directory: Arc<PgKeyDirectory>,
    broker: Arc<StandardKeyBroker>,
}

impl PgWorkspaceKeys {
    pub fn new(
        region: HomeRegion,
        client: Client,
        verified: VerifiedLogin,
        kms: Arc<dyn Kms>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        let directory = Arc::new(PgKeyDirectory::new(region, client, verified));
        let broker = Arc::new(StandardKeyBroker::new(
            region,
            directory.clone(),
            kms,
            clock,
        ));
        Self { directory, broker }
    }

    /// The broker, for cache inspection and eviction on key disable or rotation.
    pub fn broker(&self) -> &Arc<StandardKeyBroker> {
        &self.broker
    }
}

fn key_error(error: KeyError) -> DriveError {
    match error {
        // A missing, disabled or retired generation cannot serve the request.
        KeyError::Missing | KeyError::Disabled | KeyError::Denied => {
            DriveError::new(DriveErrorCode::Conflict)
        }
        // The KMS or the regional database is down: retry later, never fall back.
        KeyError::Unavailable => unavailable(),
    }
}

impl WorkspaceKeys for PgWorkspaceKeys {
    fn active(&self, scope: DriveScope, actor: ActorId) -> Result<ActiveWorkspaceKey, DriveError> {
        let tx = TxScope::bound(scope.tenant_id, actor);
        if scope.region != self.directory.region {
            return Err(DriveError::new(DriveErrorCode::NotFound));
        }
        let row = self
            .directory
            .active_key(&tx, scope.workspace_id)
            .map_err(|_| unavailable())?
            // No active generation (disabled or never provisioned): deny new work.
            .ok_or_else(unavailable)?;
        let dek_id = DekId(row.dek_id.0);
        let key = self
            .broker
            .unwrap_for_blob(&BlobKeyUse::new(scope, actor, dek_id, true))
            .map_err(key_error)?;
        Ok(ActiveWorkspaceKey {
            dek_id,
            key_version: i32::try_from(row.generation).map_err(|_| unavailable())?,
            key: SecretBytes::from_slice(key.as_slice()),
        })
    }

    fn for_blob(
        &self,
        scope: DriveScope,
        actor: ActorId,
        dek_id: DekId,
    ) -> Result<SecretBytes, DriveError> {
        if scope.region != self.directory.region {
            return Err(DriveError::new(DriveErrorCode::NotFound));
        }
        let key = self
            .broker
            .unwrap_for_blob(&BlobKeyUse::new(scope, actor, dek_id, false))
            .map_err(key_error)?;
        Ok(SecretBytes::from_slice(key.as_slice()))
    }

    fn reserve(
        &self,
        scope: DriveScope,
        actor: ActorId,
        reservation: &NewReservation,
    ) -> Result<(), DriveError> {
        self.directory
            .with(scope, Some(actor), |pg| pg.reserve_write(reservation))
    }
}
