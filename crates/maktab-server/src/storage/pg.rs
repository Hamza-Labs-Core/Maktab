//! PostgreSQL path of Standard envelope storage (S04-04) on the unified Drive schema.
//!
//! [`PgStorageTx`] runs every statement of `migrations/0603_storage.sql` under the same
//! runtime database rules as Drive. It starts through [`crate::drive::pg`]: the full
//! runtime-login predicate is re-run, the transaction does `SET LOCAL ROLE` to the
//! verified Drive service role, pins `search_path = pg_catalog, public, pg_temp`, and
//! binds `maktab.tenant_id`, `maktab.workspace_id`, `maktab.region` and
//! `maktab.actor_id` through parameterized `pg_catalog.set_config(..., true)`. Nothing
//! is bound with `SET LOCAL` and no value is interpolated into SQL.
//!
//! The request role (`maktab_drive_app`) creates items, reads keys, reserves writes and
//! changes sharing through the restricted functions. The admin role
//! (`maktab_drive_admin`) owns key generations, rotation, envelope swaps and workspace
//! policy. The database enforces that split; this type only issues the statements.
//!
//! The mode of an item lives in one place, `drive_items.encryption_mode`. Nothing here
//! takes a mode for an existing item.

use crate::drive::pg::{begin_scoped, map_pg_err, VerifiedLogin};
use crate::drive::DriveError;
use maktab_protocol::acl::{AclEntry, Permissions, PrincipalType};
use maktab_protocol::auth::UnixTime;
use maktab_protocol::drive::{
    AclEpoch, BlobId, BlobPurpose, DekId, DriveErrorCode, DriveScope, ItemId, ItemKind, ObjectId,
    StorageMac,
};
use maktab_protocol::objects::KeyStatus;
use maktab_protocol::ActorId;
use postgres::{Client, Row, Transaction};
use uuid::Uuid;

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

/// The fixed mode and the link generation of one item.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ItemMode {
    pub vault: bool,
    pub link_generation: i64,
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

/// Salt and complete write dimensions reserved before an envelope is published.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NewReservation {
    pub item_id: ItemId,
    pub object_id: ObjectId,
    pub object_version: i64,
    pub purpose: BlobPurpose,
    pub dek_id: DekId,
    pub salt: [u8; 32],
    pub chunk_count: i32,
    pub total_len: i64,
}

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

fn principal_type(code: &str) -> Result<PrincipalType, DriveError> {
    match code {
        "actor" => Ok(PrincipalType::Actor),
        "group" => Ok(PrincipalType::Group),
        "link" => Ok(PrincipalType::Link),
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
                "SELECT acl_epoch, ceiling_bits, legal_hold FROM workspaces \
                  WHERE tenant_id = $1 AND workspace_id = $2",
                &[&self.scope.tenant_id.0, &self.scope.workspace_id.0],
            )
            .map_err(map_pg_err)?
            .ok_or_else(|| DriveError::new(DriveErrorCode::NotFound))?;
        Ok(WorkspacePolicy {
            acl_epoch: AclEpoch(row.get(0)),
            ceiling: permissions(row.get(1))?,
            legal_hold: row.get(2),
        })
    }

    /// Admin role: set the organization ceiling and the workspace legal hold.
    pub fn set_workspace_policy(
        &mut self,
        ceiling: Permissions,
        legal_hold: bool,
    ) -> Result<(), DriveError> {
        let bits = permission_bits(ceiling)?;
        let updated = self
            .tx
            .execute(
                "UPDATE workspaces SET ceiling_bits = $3, legal_hold = $4 \
                  WHERE tenant_id = $1 AND workspace_id = $2",
                &[
                    &self.scope.tenant_id.0,
                    &self.scope.workspace_id.0,
                    &bits,
                    &legal_hold,
                ],
            )
            .map_err(map_pg_err)?;
        if updated == 1 {
            Ok(())
        } else {
            Err(DriveError::new(DriveErrorCode::NotFound))
        }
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

    /// The mode and link generation of an item, or `None` when it is not visible.
    pub fn item_mode(&mut self, item_id: ItemId) -> Result<Option<ItemMode>, DriveError> {
        let row = self
            .tx
            .query_opt(
                "SELECT encryption_mode = 'vault'::encryption_mode, link_generation \
                   FROM drive_items \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND item_id = $3",
                &[
                    &self.scope.tenant_id.0,
                    &self.scope.workspace_id.0,
                    &item_id.0,
                ],
            )
            .map_err(map_pg_err)?;
        Ok(row.map(|row| ItemMode {
            vault: row.get(0),
            link_generation: row.get(1),
        }))
    }

    /// Invalidate every link grant of an item. Returns the new link generation.
    pub fn bump_link_generation(&mut self, item_id: ItemId) -> Result<i64, DriveError> {
        let row = self
            .tx
            .query_opt(
                "UPDATE drive_items SET link_generation = link_generation + 1 \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND item_id = $3 \
                 RETURNING link_generation",
                &[
                    &self.scope.tenant_id.0,
                    &self.scope.workspace_id.0,
                    &item_id.0,
                ],
            )
            .map_err(map_pg_err)?
            .ok_or_else(|| DriveError::new(DriveErrorCode::NotFound))?;
        Ok(row.get(0))
    }

    /// Grants on one item.
    pub fn list_acl(&mut self, item_id: ItemId) -> Result<Vec<AclEntry>, DriveError> {
        let rows = self
            .tx
            .query(
                "SELECT principal_type, principal_id, allow_bits, deny_bits, \
                        EXTRACT(EPOCH FROM expires_at)::bigint, link_generation, watermark_only \
                   FROM doc_acl \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND item_id = $3 \
                  ORDER BY principal_type, principal_id",
                &[
                    &self.scope.tenant_id.0,
                    &self.scope.workspace_id.0,
                    &item_id.0,
                ],
            )
            .map_err(map_pg_err)?;
        let mut out = Vec::with_capacity(rows.len());
        for row in &rows {
            let kind: String = row.get(0);
            let link_generation: Option<i64> = row.get(5);
            out.push(AclEntry {
                principal_type: principal_type(&kind)?,
                principal_id: row.get::<_, Uuid>(1),
                allow: permissions(row.get(2))?,
                deny: permissions(row.get(3))?,
                expires_at: unix_time(row.get(4)),
                link_generation: link_generation.map(|value| u64::try_from(value).unwrap_or(0)),
                watermark_only: row.get(6),
            });
        }
        Ok(out)
    }

    /// Add or replace one grant and invalidate outstanding grants. Returns the new
    /// epoch. The caller has already authorized the change.
    pub fn put_acl(&mut self, item_id: ItemId, entry: &AclEntry) -> Result<AclEpoch, DriveError> {
        let kind = entry.principal_type.as_str();
        let allow = permission_bits(entry.allow)?;
        let deny = permission_bits(entry.deny)?;
        let expires: Option<f64> = entry.expires_at.map(|at| at.secs() as f64);
        let link_generation: Option<i64> = entry
            .link_generation
            .map(i64::try_from)
            .transpose()
            .map_err(|_| invalid())?;
        let row = self
            .tx
            .query_one(
                "SELECT storage_put_acl($1, $2, $3, $4, $5, to_timestamp($6::float8), $7, $8)",
                &[
                    &item_id.0,
                    &kind,
                    &entry.principal_id,
                    &allow,
                    &deny,
                    &expires,
                    &link_generation,
                    &entry.watermark_only,
                ],
            )
            .map_err(map_pg_err)?;
        Ok(AclEpoch(row.get(0)))
    }

    /// Remove one grant and invalidate outstanding grants. Returns the new epoch.
    pub fn delete_acl(
        &mut self,
        item_id: ItemId,
        principal: PrincipalType,
        principal_id: Uuid,
    ) -> Result<AclEpoch, DriveError> {
        let kind = principal.as_str();
        let row = self
            .tx
            .query_one(
                "SELECT storage_delete_acl($1, $2, $3)",
                &[&item_id.0, &kind, &principal_id],
            )
            .map_err(map_pg_err)?;
        Ok(AclEpoch(row.get(0)))
    }

    /// Add an actor to a tenant group. Every workspace of the tenant gets a new epoch.
    pub fn add_group_member(&mut self, group_id: Uuid, actor: ActorId) -> Result<(), DriveError> {
        self.tx
            .execute(
                "INSERT INTO group_members (tenant_id, group_id, actor_id) VALUES ($1, $2, $3)",
                &[&self.scope.tenant_id.0, &group_id, &actor.0],
            )
            .map_err(map_pg_err)?;
        Ok(())
    }

    /// Remove an actor from a tenant group. Returns whether a membership was removed.
    pub fn remove_group_member(
        &mut self,
        group_id: Uuid,
        actor: ActorId,
    ) -> Result<bool, DriveError> {
        let removed = self
            .tx
            .execute(
                "DELETE FROM group_members \
                  WHERE tenant_id = $1 AND group_id = $2 AND actor_id = $3",
                &[&self.scope.tenant_id.0, &group_id, &actor.0],
            )
            .map_err(map_pg_err)?;
        Ok(removed == 1)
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
