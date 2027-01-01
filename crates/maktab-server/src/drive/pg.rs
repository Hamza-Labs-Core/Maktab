//! Real PostgreSQL transactional backend for Maktab Drive (S06-01).
//!
//! Binds transaction-local `maktab.tenant_id`, `maktab.workspace_id` and `maktab.region` via
//! parameterized `set_config(..., true)`, verifies the runtime login role is `NOINHERIT`,
//! non-owner, `NOSUPERUSER`, `NOBYPASSRLS` and a member of only its single service role,
//! switches to that service role (`maktab_drive_app`, `maktab_drive_purge`, or
//! `maktab_drive_admin`), verifies workspace existence and rolls back automatically on drop.

use crate::drive::{
    BlobRow, CounterReconciliation, DriveDbRole, DriveError, DriveItemRow, DriveTxBackend,
    NewDriveItem, NewVersionRow, OutboxInsert, PurgeCascadeOutcome, ScopedTx, UploadRow,
    VersionRow, WorkspaceRow,
};
use maktab_crypto::Mac32;
use maktab_protocol::auth::UnixTime;
use maktab_protocol::drive::{
    AccessBoundary, AclEpoch, BlobId, BlobPurpose, BlobState, Deadline, DekId, DocEpoch,
    DriveErrorCode, DriveScope, ItemId, ItemKind, ObjectId, Revision, StorageMac, UploadState,
    VersionId, VersionKind,
};
use maktab_protocol::{ActorId, HomeRegion, OperationId, TenantId};
use postgres::error::SqlState;
use postgres::{Client, Row, Transaction};
use std::collections::BTreeSet;
use uuid::Uuid;

pub mod live;
#[cfg(unix)]
pub mod membership;
mod search;
mod share;
mod templates;

pub use search::apply_search_templates_migration;
pub use share::{
    apply_acl_migration, apply_share_hardening_migration, verify_locator_login, PgShareLocator,
    VerifiedLocator,
};
pub use templates::{PgTemplates, TemplateProgress};

/// Apply the S06-01 Drive migration DDL on a PostgreSQL connection.
pub fn apply_drive_migration(client: &mut Client) -> Result<(), postgres::Error> {
    if let Err(err) = client.batch_execute(crate::DRIVE_MIGRATION_SQL) {
        let _ = client.batch_execute("ROLLBACK;");
        return Err(err);
    }
    Ok(())
}

/// Why the migrations stopped, and at which one.
#[derive(Debug)]
pub struct MigrationError {
    /// `None` while the list of applied migrations itself was made ready.
    pub migration: Option<&'static str>,
    pub error: postgres::Error,
}

impl core::fmt::Display for MigrationError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self.migration {
            Some(id) => write!(f, "migration {id} did not finish: {}", self.error)?,
            None => write!(f, "could not prepare the migrations: {}", self.error)?,
        }
        // The driver keeps what the database said in the source.
        match std::error::Error::source(&self.error) {
            Some(source) => write!(f, ": {source}"),
            None => Ok(()),
        }
    }
}

impl std::error::Error for MigrationError {}

/// Apply all regional migrations in the explicit [`crate::MIGRATIONS`] order (never lexical).
///
/// Tracks applied migrations in `public.schema_migrations` (with forced RLS and no runtime
/// grants) so rerunning `apply_all_migrations` on an already-migrated database verifies
/// checksums and skips already-applied migrations safely without re-executing earlier DDL
/// or re-opening grants revoked by later migrations.
pub fn apply_all_migrations(client: &mut Client) -> Result<(), MigrationError> {
    prepare_migration_record(client)?;
    for migration in crate::MIGRATIONS {
        apply_migration(client, migration)?;
    }
    Ok(())
}

/// Create `public.schema_migrations` if it is missing. Comes before [`apply_migration`].
pub fn prepare_migration_record(client: &mut Client) -> Result<(), MigrationError> {
    client
        .batch_execute(
            "CREATE TABLE IF NOT EXISTS public.schema_migrations ( \
             id         text COLLATE \"C\" PRIMARY KEY, \
             sha256     text COLLATE \"C\" NOT NULL CHECK (octet_length(sha256) = 64), \
             applied_at timestamptz NOT NULL DEFAULT now() \
         ); \
         ALTER TABLE public.schema_migrations ENABLE ROW LEVEL SECURITY; \
         ALTER TABLE public.schema_migrations FORCE ROW LEVEL SECURITY; \
         REVOKE ALL ON public.schema_migrations FROM PUBLIC; \
         DO $$ BEGIN \
             IF NOT EXISTS ( \
                 SELECT 1 FROM pg_catalog.pg_policies \
                  WHERE schemaname = 'public' AND tablename = 'schema_migrations' \
                    AND policyname = 'schema_migrations_owner' \
             ) THEN \
                 CREATE POLICY schema_migrations_owner ON public.schema_migrations \
                     USING (current_user = ( \
                         SELECT pg_catalog.pg_get_userbyid(relowner) \
                           FROM pg_catalog.pg_class \
                          WHERE oid = 'public.schema_migrations'::pg_catalog.regclass)) \
                     WITH CHECK (current_user = ( \
                         SELECT pg_catalog.pg_get_userbyid(relowner) \
                           FROM pg_catalog.pg_class \
                          WHERE oid = 'public.schema_migrations'::pg_catalog.regclass)); \
             END IF; \
         END $$;",
        )
        .map_err(|error| MigrationError {
            migration: None,
            error,
        })
}

/// Apply `migration` and record it, or check its checksum if it is recorded already.
///
/// The migration and its record are committed together ([`with_record`]), so a cut leaves
/// both or neither.
pub fn apply_migration(
    client: &mut Client,
    migration: &crate::Migration,
) -> Result<(), MigrationError> {
    apply_and_record(client, migration).map_err(|error| MigrationError {
        migration: Some(migration.id),
        error,
    })
}

fn apply_and_record(
    client: &mut Client,
    migration: &crate::Migration,
) -> Result<(), postgres::Error> {
    let normalized = migration.sql.replace("\r\n", "\n");
    let checksum = maktab_crypto::blob_grant::sha256_hex(normalized.as_bytes());
    if let Some(row) = client.query_opt(
        "SELECT sha256 FROM public.schema_migrations WHERE id = $1",
        &[&migration.id],
    )? {
        let recorded: String = row.get(0);
        if recorded != checksum {
            client.execute(
                "DO $$ BEGIN \
                     RAISE EXCEPTION 'migration checksum mismatch' USING ERRCODE = 'MK409'; \
                 END $$",
                &[],
            )?;
        }
        return Ok(());
    }
    if let Err(err) = client.batch_execute(&with_record(migration.id, &normalized, &checksum)) {
        let _ = client.batch_execute("ROLLBACK;");
        return Err(err);
    }
    Ok(())
}

/// The migration file with its own record inside its last transaction.
///
/// Every file is one `BEGIN;` ... `COMMIT;`. `0604_share_audit_regions` also has a statement
/// after its commit, on purpose: together they would hold a strong table lock for a whole
/// table scan. There the record goes with that last statement, and a cut before it is
/// harmless because the first transaction of that file can run twice.
/// `scripts/db/migrate.sh` does the same.
fn with_record(id: &str, sql: &str, checksum: &str) -> String {
    let record =
        format!("INSERT INTO public.schema_migrations (id, sha256) VALUES ('{id}', '{checksum}');");
    let after_commit = sql.split_once("\nCOMMIT;\n").map_or("", |(_, rest)| rest);
    if after_commit.lines().any(is_statement) {
        let first = sql.replacen("\nCOMMIT;\n", &format!("\nCOMMIT; BEGIN; {record}\n"), 1);
        format!("{first}\nCOMMIT;\n")
    } else {
        sql.replacen("\nBEGIN;\n", &format!("\nBEGIN; {record}\n"), 1)
    }
}

fn is_statement(line: &str) -> bool {
    let line = line.trim();
    !line.is_empty() && !line.starts_with("--")
}

/// Proof that a pooled PostgreSQL connection passed full startup verification:
/// login role is `NOINHERIT`, non-owner, `NOSUPERUSER`, `NOBYPASSRLS`, has zero
/// `pg_auth_members.inherit_option` grants, is a member of ONLY `role`, and `role` itself
/// is `NOLOGIN`/`NOSUPERUSER`/`NOBYPASSRLS`/`NOCREATEROLE`/`NOCREATEDB`/`NOREPLICATION`
/// with zero memberships in other roles.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct VerifiedLogin {
    role: DriveDbRole,
}

impl VerifiedLogin {
    /// Service role this connection is exclusively authorized to assume via `SET LOCAL ROLE`.
    pub fn role(self) -> DriveDbRole {
        self.role
    }
}

/// Shared security predicate executed both at startup ([`verify_runtime_login_role`]) and
/// inside every transaction ([`PgDriveTx::begin`]):
///
/// 1. `current_user` (runtime login) is `NOSUPERUSER`, `NOBYPASSRLS`, `NOINHERIT`, has zero
///    PG16 per-grant `inherit_option` memberships, and is a member of ONLY `$1` (the
///    expected service role).
/// 2. `$1` (the service role) exists and is `NOLOGIN`, `NOSUPERUSER`, `NOBYPASSRLS`,
///    `NOCREATEROLE`, `NOCREATEDB`, `NOREPLICATION`, and belongs to zero parent roles.
/// 3. Neither `current_user` nor `$1` owns the current database (`pg_database.datdba`) or
///    any object in the current database or cluster (`pg_shdepend` with `deptype = 'o'`).
pub(crate) const VERIFY_RUNTIME_LOGIN_SQL: &str = "\
SELECT EXISTS ( \
    SELECT 1 \
      FROM pg_catalog.pg_roles r \
      JOIN pg_catalog.pg_roles s ON s.rolname::text = $1::text \
      JOIN pg_catalog.pg_database d ON d.datname = pg_catalog.current_database() \
     WHERE r.rolname = current_user \
       AND NOT r.rolsuper \
       AND NOT r.rolbypassrls \
       AND NOT r.rolinherit \
       AND NOT EXISTS ( \
           SELECT 1 \
             FROM pg_catalog.pg_auth_members m \
            WHERE m.member = r.oid \
              AND m.inherit_option \
       ) \
       AND ARRAY( \
           SELECT g.rolname::text \
             FROM pg_catalog.pg_auth_members m \
             JOIN pg_catalog.pg_roles g ON g.oid = m.roleid \
            WHERE m.member = r.oid \
            ORDER BY g.rolname \
       ) = ARRAY[$1::text] \
       AND NOT s.rolsuper \
       AND NOT s.rolbypassrls \
       AND NOT s.rolcanlogin \
       AND NOT s.rolcreaterole \
       AND NOT s.rolcreatedb \
       AND NOT s.rolreplication \
       AND NOT EXISTS ( \
           SELECT 1 \
             FROM pg_catalog.pg_auth_members sm \
            WHERE sm.member = s.oid \
       ) \
       AND d.datdba NOT IN (r.oid, s.oid) \
       AND NOT EXISTS ( \
           SELECT 1 \
             FROM pg_catalog.pg_shdepend sd \
            WHERE sd.refclassid = 'pg_catalog.pg_authid'::pg_catalog.regclass \
              AND sd.refobjid IN (r.oid, s.oid) \
              AND sd.deptype = 'o' \
              AND sd.dbid IN (0::pg_catalog.oid, d.oid) \
       ) \
)";

/// Startup assertion verifying that the connected runtime login role is `NOINHERIT`,
/// `NOSUPERUSER`, `NOBYPASSRLS`, owns neither the database nor any object in it, has zero
/// PG16 per-grant `inherit_option` memberships, is a member of ONLY `expected_role`, and
/// `expected_role` itself has no privileged attributes, ownership or memberships.
///
/// Call once per pooled connection at startup and pass the resulting [`VerifiedLogin`] token
/// into [`PgDriveTx::begin`].
pub fn verify_runtime_login_role(
    client: &mut Client,
    expected_role: DriveDbRole,
) -> Result<VerifiedLogin, DriveError> {
    let expected_name = expected_role.pg_role_name();
    let ok: bool = client
        .query_one(VERIFY_RUNTIME_LOGIN_SQL, &[&expected_name])
        .map_err(map_pg_err)?
        .get(0);
    if !ok {
        return Err(DriveError::new(DriveErrorCode::Forbidden));
    }
    Ok(VerifiedLogin {
        role: expected_role,
    })
}

/// Scoped PostgreSQL transaction executing under a non-owner `NOBYPASSRLS` service role.
pub struct PgDriveTx<'a> {
    scope: DriveScope,
    role: DriveDbRole,
    tx: Transaction<'a>,
}

impl<'a> PgDriveTx<'a> {
    /// Start a transaction under `READ COMMITTED`, require a [`VerifiedLogin`] token from
    /// [`verify_runtime_login_role`], re-run the full [`VERIFY_RUNTIME_LOGIN_SQL`] predicate,
    /// switch to `verified.role()`, lock `search_path = pg_catalog, public, pg_temp` and bind
    /// transaction-local `maktab.tenant_id`, `maktab.workspace_id` and `maktab.region` via
    /// parameterized `pg_catalog.set_config(..., true)`, and optionally verify workspace existence.
    pub fn begin(
        client: &'a mut Client,
        verified: &VerifiedLogin,
        scope: DriveScope,
        require_workspace_exists: bool,
    ) -> Result<Self, DriveError> {
        let role = verified.role();
        let mut tx = begin_scoped(client, verified, scope, None)?;

        if require_workspace_exists {
            let exists = tx
                .query_opt(
                    "SELECT 1 FROM workspaces WHERE tenant_id = $1 AND workspace_id = $2",
                    &[&scope.tenant_id.0, &scope.workspace_id.0],
                )
                .map_err(map_pg_err)?;
            if exists.is_none() {
                // Transaction rolls back automatically on drop.
                return Err(DriveError::new(DriveErrorCode::NotFound));
            }
        }

        Ok(Self { scope, role, tx })
    }

    /// The same transaction with the acting user bound as `maktab.actor_id`, which the
    /// restricted upload functions read. The workspace must exist in this region.
    pub fn begin_as(
        client: &'a mut Client,
        verified: &VerifiedLogin,
        scope: DriveScope,
        actor: ActorId,
    ) -> Result<Self, DriveError> {
        let role = verified.role();
        let mut tx = begin_scoped(client, verified, scope, Some(actor))?;
        let exists = tx
            .query_opt(
                "SELECT 1 FROM workspaces WHERE tenant_id = $1 AND workspace_id = $2",
                &[&scope.tenant_id.0, &scope.workspace_id.0],
            )
            .map_err(map_pg_err)?;
        if exists.is_none() {
            return Err(DriveError::new(DriveErrorCode::NotFound));
        }
        Ok(Self { scope, role, tx })
    }

    /// A transaction of the scanner worker, with the uploader bound as `maktab.actor_id`.
    /// The scanner reads no table, so the workspace is not looked up here: the restricted
    /// functions check the bound scope themselves. Only a [`DriveDbRole::Scanner`] login
    /// may open one.
    pub fn begin_scanner(
        client: &'a mut Client,
        verified: &VerifiedLogin,
        scope: DriveScope,
        actor: Option<ActorId>,
    ) -> Result<Self, DriveError> {
        let role = verified.role();
        if role != DriveDbRole::Scanner {
            return Err(DriveError::new(DriveErrorCode::Forbidden));
        }
        let tx = begin_scoped(client, verified, scope, actor)?;
        Ok(Self { scope, role, tx })
    }

    /// The underlying transaction, for the restricted functions of other modules and the
    /// blob gateway's own statements in the same unit of work (the restore reconcile).
    pub(crate) fn raw(&mut self) -> &mut Transaction<'a> {
        &mut self.tx
    }

    /// Borrow as a domain [`ScopedTx`] for Drive service calls.
    pub fn scoped(&mut self) -> ScopedTx<'_> {
        ScopedTx::new(self.scope, self.role, self)
    }

    /// Commit the transaction.
    pub fn commit(self) -> Result<(), DriveError> {
        self.tx.commit().map_err(map_pg_err)
    }

    /// Explicitly roll back the transaction.
    pub fn rollback(self) -> Result<(), DriveError> {
        self.tx.rollback().map_err(map_pg_err)
    }
}

/// The preamble shared by every Drive and storage transaction: re-run the full
/// [`VERIFY_RUNTIME_LOGIN_SQL`] predicate, `SET LOCAL ROLE` to the verified service role,
/// pin `search_path = pg_catalog, public, pg_temp` and bind the transaction-local
/// `maktab.tenant_id`, `maktab.workspace_id`, `maktab.region` and `maktab.actor_id`
/// through parameterized `pg_catalog.set_config(..., true)`. No actor binds an empty
/// actor, which the schema reads as unbound.
pub(crate) fn begin_scoped<'a>(
    client: &'a mut Client,
    verified: &VerifiedLogin,
    scope: DriveScope,
    actor: Option<ActorId>,
) -> Result<Transaction<'a>, DriveError> {
    let role = verified.role();
    let role_name = role.pg_role_name();
    let mut tx = client.transaction().map_err(map_pg_err)?;
    let login_ok: bool = tx
        .query_one(VERIFY_RUNTIME_LOGIN_SQL, &[&role_name])
        .map_err(map_pg_err)?
        .get(0);
    if !login_ok {
        return Err(DriveError::new(DriveErrorCode::Forbidden));
    }

    let role_stmt = match role {
        DriveDbRole::App => "SET LOCAL ROLE maktab_drive_app",
        DriveDbRole::Purge => "SET LOCAL ROLE maktab_drive_purge",
        DriveDbRole::Admin => "SET LOCAL ROLE maktab_drive_admin",
        DriveDbRole::AuditSigner => "SET LOCAL ROLE maktab_audit_signer",
        DriveDbRole::Scanner => "SET LOCAL ROLE maktab_scanner",
    };
    tx.batch_execute(role_stmt).map_err(map_pg_err)?;

    let tenant_s = scope.tenant_id.0.to_string();
    let ws_s = scope.workspace_id.0.to_string();
    let region_s = scope.region.as_str();
    let actor_s = actor.map(|a| a.0.to_string()).unwrap_or_default();
    tx.query_one(
        "SELECT pg_catalog.set_config('search_path', 'pg_catalog, public, pg_temp', true), \
                pg_catalog.set_config('maktab.tenant_id', $1, true), \
                pg_catalog.set_config('maktab.workspace_id', $2, true), \
                pg_catalog.set_config('maktab.region', $3, true), \
                pg_catalog.set_config('maktab.actor_id', $4, true)",
        &[&tenant_s, &ws_s, &region_s, &actor_s],
    )
    .map_err(map_pg_err)?;
    Ok(tx)
}

pub(crate) fn map_pg_err(err: postgres::Error) -> DriveError {
    if let Some(db_err) = err.as_db_error() {
        let state = db_err.code();
        // Storage guards of 0605_storage.sql.
        match state.code() {
            "MS001" | "MS002" => {
                let mut e = DriveError::new(if state.code() == "MS001" {
                    DriveErrorCode::QuotaExceeded
                } else {
                    DriveErrorCode::PayloadTooLarge
                });
                e.limit = db_err.detail().and_then(|s| s.parse().ok());
                return e;
            }
            "MK401" => return DriveError::new(DriveErrorCode::Forbidden),
            "MK404" => return DriveError::new(DriveErrorCode::NotFound),
            "MK409" => return DriveError::new(DriveErrorCode::Conflict),
            // The restore fence of 0607_restore_reconcile_fence.sql.
            "MK503" => return DriveError::restore_pending(),
            // Upload intake guards of 0606_quarantine_audit.sql.
            "MK412" => return DriveError::new(DriveErrorCode::RevisionConflict),
            "MK422" => return DriveError::new(DriveErrorCode::InvalidInput),
            "MK429" => return DriveError::new(DriveErrorCode::RateLimited),
            _ => {}
        }
        if *state == SqlState::UNIQUE_VIOLATION
            || *state == SqlState::T_R_SERIALIZATION_FAILURE
            || *state == SqlState::T_R_DEADLOCK_DETECTED
        {
            return DriveError::new(DriveErrorCode::Conflict);
        }
        if *state == SqlState::INSUFFICIENT_PRIVILEGE {
            return DriveError::new(DriveErrorCode::Forbidden);
        }
        if *state == SqlState::CHECK_VIOLATION {
            if let Some(constraint) = db_err.constraint() {
                if constraint.contains("depth") {
                    return DriveError::new(DriveErrorCode::MaxDepthExceeded);
                }
                if constraint.contains("used_bytes") || constraint.contains("quota") {
                    return DriveError::new(DriveErrorCode::QuotaExceeded);
                }
            }
            return DriveError::new(DriveErrorCode::InvalidInput);
        }
        if *state == SqlState::FOREIGN_KEY_VIOLATION {
            return DriveError::new(DriveErrorCode::InvalidInput);
        }
        if *state == SqlState::RAISE_EXCEPTION {
            let msg = db_err.message();
            if msg.contains("immutable workspace binding") {
                return DriveError::new(DriveErrorCode::ImmutableHomeRegion);
            }
            if msg.contains("vault boundary") {
                return DriveError::new(DriveErrorCode::VaultBoundaryViolation);
            }
            return DriveError::new(DriveErrorCode::InvalidInput);
        }
    }
    DriveError::new(DriveErrorCode::Unavailable)
}

fn parse_region(s: &str) -> Result<HomeRegion, DriveError> {
    match s {
        "me-ksa" => Ok(HomeRegion::MeKsa),
        "eu" => Ok(HomeRegion::Eu),
        "us" => Ok(HomeRegion::Us),
        "ae" => Ok(HomeRegion::Ae),
        _ => Err(DriveError::new(DriveErrorCode::Unavailable)),
    }
}

fn parse_bytes32(slice: &[u8]) -> Result<[u8; 32], DriveError> {
    <[u8; 32]>::try_from(slice).map_err(|_| DriveError::new(DriveErrorCode::Unavailable))
}

/// A workspace row, refused while the workspace's restore reconcile is pending: until
/// then its ACL may still grant what the revocation ledger took away.
fn row_to_workspace(row: &Row) -> Result<WorkspaceRow, DriveError> {
    if row.get::<_, bool>(8) {
        return Err(DriveError::restore_pending());
    }
    let tenant: Uuid = row.get(0);
    let workspace: Uuid = row.get(1);
    let region_str: String = row.get(2);
    Ok(WorkspaceRow {
        scope: DriveScope {
            tenant_id: TenantId(tenant),
            workspace_id: maktab_protocol::WorkspaceId(workspace),
            region: parse_region(&region_str)?,
        },
        acl_epoch: AclEpoch(row.get(3)),
        quota_bytes: row.get(4),
        used_bytes: row.get(5),
        reserved_bytes: row.get(6),
        // An unknown bit pattern is a corrupt row: fail closed.
        ceiling: u32::try_from(row.get::<_, i32>(7))
            .ok()
            .and_then(maktab_protocol::acl::Permissions::from_bits)
            .ok_or_else(|| DriveError::new(DriveErrorCode::Unavailable))?,
        restore_generation: row.get(9),
    })
}

const DRIVE_ITEM_COLS: &str = "item_id, parent_id, kind, name, owner_id, boundary, vault, \
     head_id, doc_epoch, revision, \
     EXTRACT(EPOCH FROM trashed_at)::bigint, \
     EXTRACT(EPOCH FROM purge_after)::bigint, \
     legal_hold";

fn row_to_item(row: &Row) -> Result<DriveItemRow, DriveError> {
    let kind_s: String = row.get(2);
    let boundary_s: String = row.get(5);
    let trashed_secs: Option<i64> = row.get(10);
    let purge_secs: Option<i64> = row.get(11);
    Ok(DriveItemRow {
        item_id: ItemId(row.get(0)),
        parent_id: row.get::<_, Option<Uuid>>(1).map(ItemId),
        kind: ItemKind::from_code(&kind_s)
            .ok_or_else(|| DriveError::new(DriveErrorCode::Unavailable))?,
        name: row.get(3),
        owner_id: ActorId(row.get(4)),
        boundary: AccessBoundary::from_code(&boundary_s)
            .ok_or_else(|| DriveError::new(DriveErrorCode::Unavailable))?,
        vault: row.get(6),
        head_id: row.get::<_, Option<Uuid>>(7).map(VersionId),
        doc_epoch: DocEpoch(row.get(8)),
        revision: Revision(row.get(9)),
        trashed_at: trashed_secs.map(|s| UnixTime(u64::try_from(s).unwrap_or(0))),
        purge_after: purge_secs.map(|s| Deadline(UnixTime(u64::try_from(s).unwrap_or(0)))),
        legal_hold: row.get(12),
    })
}

const BLOB_COLS: &str = "blob_id, object_id, dek_id, key_version, salt, purpose, object_version, \
     storage_mac, size_bytes, state, item_id, \
     (encryption_mode = 'vault'::encryption_mode), schema_ver, sealed_digest";

fn row_to_blob(row: &Row) -> Result<BlobRow, DriveError> {
    let blob_bytes: Vec<u8> = row.get(0);
    let salt_bytes: Option<Vec<u8>> = row.get(4);
    let purpose_s: String = row.get(5);
    let mac_bytes: Vec<u8> = row.get(7);
    let state_s: String = row.get(9);
    let digest_bytes: Vec<u8> = row.get(13);
    Ok(BlobRow {
        blob_id: BlobId::from_bytes(parse_bytes32(&blob_bytes)?),
        object_id: ObjectId(row.get(1)),
        item_id: ItemId(row.get(10)),
        vault: row.get(11),
        dek_id: row.get::<_, Option<Uuid>>(2).map(DekId),
        key_version: row.get(3),
        salt: salt_bytes.as_deref().map(parse_bytes32).transpose()?,
        purpose: BlobPurpose::from_code(&purpose_s)
            .ok_or_else(|| DriveError::new(DriveErrorCode::Unavailable))?,
        object_version: row.get(6),
        storage_mac: StorageMac::from_bytes(parse_bytes32(&mac_bytes)?),
        size_bytes: row.get(8),
        state: BlobState::from_code(&state_s)
            .ok_or_else(|| DriveError::new(DriveErrorCode::Unavailable))?,
        schema_ver: row.get(12),
        sealed_digest: parse_bytes32(&digest_bytes)?,
    })
}

fn row_to_upload(row: &Row) -> Result<UploadRow, DriveError> {
    let exp_secs: i64 = row.get(4);
    let mac_bytes: Vec<u8> = row.get(5);
    let state_s: String = row.get(6);
    Ok(UploadRow {
        op_id: OperationId(row.get(0)),
        actor_id: ActorId(row.get(1)),
        item_id: ItemId(row.get(2)),
        reserved: row.get(3),
        expires_at: UnixTime(u64::try_from(exp_secs).unwrap_or(0)),
        request_mac: Mac32::from_bytes(parse_bytes32(&mac_bytes)?),
        state: UploadState::from_code(&state_s)
            .ok_or_else(|| DriveError::new(DriveErrorCode::Unavailable))?,
    })
}

fn row_to_version(row: &Row) -> Result<VersionRow, DriveError> {
    let kind_s: String = row.get(7);
    let orig: Vec<u8> = row.get(8);
    let snap: Vec<u8> = row.get(9);
    let mani: Vec<u8> = row.get(10);
    let proj: Vec<u8> = row.get(11);
    Ok(VersionRow {
        item_id: ItemId(row.get(0)),
        version_id: VersionId(row.get(1)),
        parent_version: row.get::<_, Option<Uuid>>(2).map(VersionId),
        restored_from: row.get::<_, Option<Uuid>>(3).map(VersionId),
        seq: row.get(4),
        author_id: ActorId(row.get(5)),
        op_id: OperationId(row.get(6)),
        frontier: row.get(12),
        kind: VersionKind::from_code(&kind_s)
            .ok_or_else(|| DriveError::new(DriveErrorCode::Unavailable))?,
        original: BlobId::from_bytes(parse_bytes32(&orig)?),
        snapshot: BlobId::from_bytes(parse_bytes32(&snap)?),
        manifest: BlobId::from_bytes(parse_bytes32(&mani)?),
        projection: BlobId::from_bytes(parse_bytes32(&proj)?),
    })
}

impl DriveTxBackend for PgDriveTx<'_> {
    fn ensure_organization(&mut self, tenant_id: TenantId) -> Result<(), DriveError> {
        self.tx
            .execute(
                "INSERT INTO organizations (tenant_id) VALUES ($1) ON CONFLICT (tenant_id) DO NOTHING",
                &[&tenant_id.0],
            )
            .map_err(map_pg_err)?;
        Ok(())
    }

    fn insert_workspace(&mut self, scope: DriveScope, quota_bytes: i64) -> Result<(), DriveError> {
        let region_s = scope.region.as_str();
        self.tx
            .execute(
                "INSERT INTO workspaces (tenant_id, workspace_id, home_region, quota_bytes) \
                 VALUES ($1, $2, $3, $4)",
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &region_s,
                    &quota_bytes,
                ],
            )
            .map_err(map_pg_err)?;
        Ok(())
    }

    fn lock_workspace(&mut self, scope: DriveScope) -> Result<WorkspaceRow, DriveError> {
        let row = self
            .tx
            .query_opt(
                "SELECT tenant_id, workspace_id, home_region, acl_epoch, quota_bytes, used_bytes, reserved_bytes, ceiling_bits, reconcile_pending, restore_generation \
                   FROM workspaces \
                  WHERE tenant_id = $1 AND workspace_id = $2 \
                  FOR UPDATE",
                &[&scope.tenant_id.0, &scope.workspace_id.0],
            )
            .map_err(map_pg_err)?
            .ok_or_else(|| DriveError::new(DriveErrorCode::NotFound))?;
        row_to_workspace(&row)
    }

    fn get_workspace(&mut self, scope: DriveScope) -> Result<WorkspaceRow, DriveError> {
        let row = self
            .tx
            .query_opt(
                "SELECT tenant_id, workspace_id, home_region, acl_epoch, quota_bytes, used_bytes, reserved_bytes, ceiling_bits, reconcile_pending, restore_generation \
                   FROM workspaces \
                  WHERE tenant_id = $1 AND workspace_id = $2",
                &[&scope.tenant_id.0, &scope.workspace_id.0],
            )
            .map_err(map_pg_err)?
            .ok_or_else(|| DriveError::new(DriveErrorCode::NotFound))?;
        row_to_workspace(&row)
    }

    fn bump_acl_epoch(&mut self, scope: DriveScope) -> Result<AclEpoch, DriveError> {
        let row = self
            .tx
            .query_one(
                "UPDATE workspaces SET acl_epoch = acl_epoch + 1 \
                  WHERE tenant_id = $1 AND workspace_id = $2 \
                 RETURNING acl_epoch",
                &[&scope.tenant_id.0, &scope.workspace_id.0],
            )
            .map_err(map_pg_err)?;
        Ok(AclEpoch(row.get(0)))
    }

    fn try_reserve_quota(
        &mut self,
        scope: DriveScope,
        delta: i64,
    ) -> Result<Option<i64>, DriveError> {
        let row = self
            .tx
            .query_opt(
                "UPDATE workspaces SET reserved_bytes = reserved_bytes + $3::bigint \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND $3::bigint >= 0 \
                    AND $3::bigint <= quota_bytes - used_bytes - reserved_bytes \
                 RETURNING reserved_bytes",
                &[&scope.tenant_id.0, &scope.workspace_id.0, &delta],
            )
            .map_err(map_pg_err)?;
        Ok(row.map(|r| r.get(0)))
    }

    fn adjust_workspace_counters(
        &mut self,
        scope: DriveScope,
        used_delta: i64,
        reserved_delta: i64,
    ) -> Result<(), DriveError> {
        self.tx
            .execute(
                "UPDATE workspaces \
                    SET used_bytes = used_bytes + $3, \
                        reserved_bytes = reserved_bytes + $4 \
                  WHERE tenant_id = $1 AND workspace_id = $2",
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &used_delta,
                    &reserved_delta,
                ],
            )
            .map_err(map_pg_err)?;
        Ok(())
    }

    fn set_workspace_quota(
        &mut self,
        scope: DriveScope,
        quota_bytes: i64,
    ) -> Result<(), DriveError> {
        self.tx
            .execute(
                "UPDATE workspaces SET quota_bytes = $3 \
                  WHERE tenant_id = $1 AND workspace_id = $2",
                &[&scope.tenant_id.0, &scope.workspace_id.0, &quota_bytes],
            )
            .map_err(map_pg_err)?;
        Ok(())
    }

    fn reconcile_workspace_counters(
        &mut self,
        scope: DriveScope,
        repair: bool,
    ) -> Result<CounterReconciliation, DriveError> {
        let ws = self.get_workspace(scope)?;
        let actual_used: i64 = self
            .tx
            .query_one(
                "SELECT COALESCE(SUM(size_bytes), 0)::bigint \
                   FROM blobs \
                  WHERE tenant_id = $1 AND workspace_id = $2 \
                    AND state IN ('ready', 'deleting')",
                &[&scope.tenant_id.0, &scope.workspace_id.0],
            )
            .map_err(map_pg_err)?
            .get(0);
        let actual_reserved: i64 = self
            .tx
            .query_one(
                "SELECT COALESCE(SUM(reserved), 0)::bigint \
                   FROM uploads \
                  WHERE tenant_id = $1 AND workspace_id = $2 \
                    AND state = 'open'",
                &[&scope.tenant_id.0, &scope.workspace_id.0],
            )
            .map_err(map_pg_err)?
            .get(0);

        let needs_repair = ws.used_bytes != actual_used || ws.reserved_bytes != actual_reserved;
        if repair && needs_repair {
            self.tx
                .execute(
                    "UPDATE workspaces SET used_bytes = $3, reserved_bytes = $4 \
                      WHERE tenant_id = $1 AND workspace_id = $2",
                    &[
                        &scope.tenant_id.0,
                        &scope.workspace_id.0,
                        &actual_used,
                        &actual_reserved,
                    ],
                )
                .map_err(map_pg_err)?;
        }
        Ok(CounterReconciliation {
            recorded_used: ws.used_bytes,
            actual_used,
            recorded_reserved: ws.reserved_bytes,
            actual_reserved,
            repaired: repair && needs_repair,
        })
    }

    fn insert_root_folder(
        &mut self,
        scope: DriveScope,
        root_id: ItemId,
        owner_id: ActorId,
        name: &str,
        vault: bool,
    ) -> Result<DriveItemRow, DriveError> {
        let query = format!(
            "INSERT INTO drive_items \
                (tenant_id, workspace_id, item_id, parent_id, kind, name, owner_id, boundary, \
                 encryption_mode) \
             VALUES ($1, $2, $3, NULL, 'folder', $4, $5, 'restricted', \
                     CASE WHEN $6 THEN 'vault' ELSE 'standard' END::encryption_mode) \
             RETURNING {DRIVE_ITEM_COLS}"
        );
        let row = self
            .tx
            .query_one(
                &query,
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &root_id.0,
                    &name,
                    &owner_id.0,
                    &vault,
                ],
            )
            .map_err(map_pg_err)?;
        self.tx
            .execute(
                "INSERT INTO item_ancestors (tenant_id, workspace_id, ancestor_id, descendant_id, depth) \
                 VALUES ($1, $2, $3, $3, 0)",
                &[&scope.tenant_id.0, &scope.workspace_id.0, &root_id.0],
            )
            .map_err(map_pg_err)?;
        row_to_item(&row)
    }

    fn get_root_id(&mut self, scope: DriveScope) -> Result<ItemId, DriveError> {
        let row = self
            .tx
            .query_opt(
                "SELECT item_id FROM drive_items \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND parent_id IS NULL",
                &[&scope.tenant_id.0, &scope.workspace_id.0],
            )
            .map_err(map_pg_err)?
            .ok_or_else(|| DriveError::new(DriveErrorCode::NotFound))?;
        Ok(ItemId(row.get(0)))
    }

    fn insert_child_item(
        &mut self,
        scope: DriveScope,
        item: &NewDriveItem,
    ) -> Result<DriveItemRow, DriveError> {
        let kind_s = item.kind.as_str();
        let boundary_s = item.boundary.as_str();
        let query = format!(
            "INSERT INTO drive_items \
                (tenant_id, workspace_id, item_id, parent_id, kind, name, owner_id, boundary, \
                 encryption_mode) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, \
                     CASE WHEN $9 THEN 'vault' ELSE 'standard' END::encryption_mode) \
             RETURNING {DRIVE_ITEM_COLS}"
        );
        let row = self
            .tx
            .query_one(
                &query,
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &item.item_id.0,
                    &item.parent_id.0,
                    &kind_s,
                    &item.name,
                    &item.owner_id.0,
                    &boundary_s,
                    &item.vault,
                ],
            )
            .map_err(map_pg_err)?;
        self.tx
            .execute(
                "INSERT INTO item_ancestors (tenant_id, workspace_id, ancestor_id, descendant_id, depth) \
                 SELECT $1::uuid, $2::uuid, ancestor_id, $3::uuid, depth + 1 \
                   FROM item_ancestors \
                  WHERE tenant_id = $1::uuid AND workspace_id = $2::uuid AND descendant_id = $4::uuid \
                 UNION ALL \
                 SELECT $1::uuid, $2::uuid, $3::uuid, $3::uuid, 0",
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &item.item_id.0,
                    &item.parent_id.0,
                ],
            )
            .map_err(map_pg_err)?;
        row_to_item(&row)
    }

    fn lock_items_sorted(
        &mut self,
        scope: DriveScope,
        item_ids: &[ItemId],
    ) -> Result<Vec<DriveItemRow>, DriveError> {
        let mut sorted: Vec<Uuid> = item_ids.iter().map(|id| id.0).collect();
        sorted.sort();
        sorted.dedup();
        let query = format!(
            "SELECT {DRIVE_ITEM_COLS} FROM drive_items \
              WHERE tenant_id = $1 AND workspace_id = $2 AND item_id = ANY($3) \
              ORDER BY item_id ASC \
              FOR UPDATE"
        );
        let rows = self
            .tx
            .query(
                &query,
                &[&scope.tenant_id.0, &scope.workspace_id.0, &sorted],
            )
            .map_err(map_pg_err)?;
        rows.iter().map(row_to_item).collect()
    }

    fn get_item(
        &mut self,
        scope: DriveScope,
        item_id: ItemId,
    ) -> Result<Option<DriveItemRow>, DriveError> {
        let query = format!(
            "SELECT {DRIVE_ITEM_COLS} FROM drive_items \
              WHERE tenant_id = $1 AND workspace_id = $2 AND item_id = $3"
        );
        let row = self
            .tx
            .query_opt(
                &query,
                &[&scope.tenant_id.0, &scope.workspace_id.0, &item_id.0],
            )
            .map_err(map_pg_err)?;
        row.as_ref().map(row_to_item).transpose()
    }

    fn is_item_live(&mut self, scope: DriveScope, item_id: ItemId) -> Result<bool, DriveError> {
        let row = self
            .tx
            .query_one(
                "SELECT EXISTS ( \
                    SELECT 1 FROM drive_items \
                     WHERE tenant_id = $1 AND workspace_id = $2 AND item_id = $3 \
                 ) AND NOT EXISTS ( \
                    SELECT 1 \
                      FROM item_ancestors ia \
                      JOIN drive_items anc \
                        ON anc.tenant_id = ia.tenant_id \
                       AND anc.workspace_id = ia.workspace_id \
                       AND anc.item_id = ia.ancestor_id \
                     WHERE ia.tenant_id = $1 \
                       AND ia.workspace_id = $2 \
                       AND ia.descendant_id = $3 \
                       AND anc.trashed_at IS NOT NULL \
                 )",
                &[&scope.tenant_id.0, &scope.workspace_id.0, &item_id.0],
            )
            .map_err(map_pg_err)?;
        Ok(row.get(0))
    }

    fn is_ancestor(
        &mut self,
        scope: DriveScope,
        ancestor_id: ItemId,
        descendant_id: ItemId,
    ) -> Result<bool, DriveError> {
        let row = self
            .tx
            .query_opt(
                "SELECT 1 FROM item_ancestors \
                  WHERE tenant_id = $1 AND workspace_id = $2 \
                    AND ancestor_id = $3 AND descendant_id = $4",
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &ancestor_id.0,
                    &descendant_id.0,
                ],
            )
            .map_err(map_pg_err)?;
        Ok(row.is_some())
    }

    fn item_depth(&mut self, scope: DriveScope, item_id: ItemId) -> Result<u32, DriveError> {
        let row = self
            .tx
            .query_one(
                "SELECT COALESCE(MAX(depth), 0) FROM item_ancestors \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND descendant_id = $3",
                &[&scope.tenant_id.0, &scope.workspace_id.0, &item_id.0],
            )
            .map_err(map_pg_err)?;
        let depth: i32 = row.get(0);
        u32::try_from(depth).map_err(|_| DriveError::new(DriveErrorCode::Unavailable))
    }

    fn subtree_height(&mut self, scope: DriveScope, root_id: ItemId) -> Result<u32, DriveError> {
        let row = self
            .tx
            .query_one(
                "SELECT COALESCE(MAX(depth), 0) FROM item_ancestors \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND ancestor_id = $3",
                &[&scope.tenant_id.0, &scope.workspace_id.0, &root_id.0],
            )
            .map_err(map_pg_err)?;
        let height: i32 = row.get(0);
        u32::try_from(height).map_err(|_| DriveError::new(DriveErrorCode::Unavailable))
    }

    fn move_subtree_closure(
        &mut self,
        scope: DriveScope,
        item_id: ItemId,
        dest_id: ItemId,
    ) -> Result<Revision, DriveError> {
        let revision = self.move_subtree_fenced(scope, item_id, dest_id)?;
        self.bump_acl_epoch(scope)?;
        Ok(revision)
    }

    fn move_subtree_fenced(
        &mut self,
        scope: DriveScope,
        item_id: ItemId,
        dest_id: ItemId,
    ) -> Result<Revision, DriveError> {
        self.tx
            .execute(
                "DELETE FROM item_ancestors e USING item_ancestors a, item_ancestors d \
                  WHERE a.tenant_id = $1 AND a.workspace_id = $2 AND a.descendant_id = $3 AND a.depth > 0 \
                    AND d.tenant_id = $1 AND d.workspace_id = $2 AND d.ancestor_id = $3 \
                    AND (e.tenant_id, e.workspace_id, e.ancestor_id, e.descendant_id) \
                      = ($1, $2, a.ancestor_id, d.descendant_id)",
                &[&scope.tenant_id.0, &scope.workspace_id.0, &item_id.0],
            )
            .map_err(map_pg_err)?;
        let rev_row = self
            .tx
            .query_one(
                "UPDATE drive_items SET parent_id = $4, revision = revision + 1 \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND item_id = $3 \
                 RETURNING revision",
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &item_id.0,
                    &dest_id.0,
                ],
            )
            .map_err(map_pg_err)?;
        self.tx
            .execute(
                "INSERT INTO item_ancestors (tenant_id, workspace_id, ancestor_id, descendant_id, depth) \
                 SELECT $1::uuid, $2::uuid, a.ancestor_id, d.descendant_id, a.depth + 1 + d.depth \
                   FROM item_ancestors a CROSS JOIN item_ancestors d \
                  WHERE a.tenant_id = $1::uuid AND a.workspace_id = $2::uuid AND a.descendant_id = $4::uuid \
                    AND d.tenant_id = $1::uuid AND d.workspace_id = $2::uuid AND d.ancestor_id = $3::uuid",
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &item_id.0,
                    &dest_id.0,
                ],
            )
            .map_err(map_pg_err)?;
        Ok(Revision(rev_row.get(0)))
    }

    fn rename_item(
        &mut self,
        scope: DriveScope,
        item_id: ItemId,
        name: &str,
    ) -> Result<Revision, DriveError> {
        let row = self
            .tx
            .query_one(
                "UPDATE drive_items SET name = $4, revision = revision + 1 \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND item_id = $3 \
                 RETURNING revision",
                &[&scope.tenant_id.0, &scope.workspace_id.0, &item_id.0, &name],
            )
            .map_err(map_pg_err)?;
        Ok(Revision(row.get(0)))
    }

    fn list_live_children(
        &mut self,
        scope: DriveScope,
        parent_id: ItemId,
        after_item: Option<ItemId>,
        limit: u32,
    ) -> Result<Vec<DriveItemRow>, DriveError> {
        let lim = i64::from(limit);
        let after_uuid = after_item.map(|id| id.0);
        let query = format!(
            "SELECT {DRIVE_ITEM_COLS} FROM drive_items \
              WHERE tenant_id = $1 AND workspace_id = $2 \
                AND parent_id = $3 \
                AND trashed_at IS NULL \
                AND ($4::uuid IS NULL OR item_id > $4) \
              ORDER BY item_id ASC \
              LIMIT $5"
        );
        let rows = self
            .tx
            .query(
                &query,
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &parent_id.0,
                    &after_uuid,
                    &lim,
                ],
            )
            .map_err(map_pg_err)?;
        rows.iter().map(row_to_item).collect()
    }

    fn mark_item_trashed(
        &mut self,
        scope: DriveScope,
        item_id: ItemId,
        _trashed_at: UnixTime,
        _purge_after: Deadline,
    ) -> Result<(Revision, Deadline), DriveError> {
        // `freeze_drive_item` overwrites trashed_at/purge_after from server statement_timestamp()
        // on NULL -> non-NULL transitions; return the authoritative server-stamped deadline.
        let row = self
            .tx
            .query_one(
                "UPDATE drive_items \
                    SET trashed_at = pg_catalog.date_trunc('second', pg_catalog.statement_timestamp()), \
                        purge_after = pg_catalog.date_trunc('second', pg_catalog.statement_timestamp()) + interval '720 hours', \
                        revision = revision + 1 \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND item_id = $3 \
                 RETURNING revision, EXTRACT(EPOCH FROM purge_after)::bigint",
                &[&scope.tenant_id.0, &scope.workspace_id.0, &item_id.0],
            )
            .map_err(map_pg_err)?;
        let rev: i64 = row.get(0);
        let purge_secs: i64 = row.get(1);
        let deadline = Deadline(UnixTime(u64::try_from(purge_secs).unwrap_or(0)));
        Ok((Revision(rev), deadline))
    }

    fn list_trashed_roots(&mut self, scope: DriveScope) -> Result<Vec<DriveItemRow>, DriveError> {
        let query = format!(
            "SELECT {DRIVE_ITEM_COLS} FROM drive_items \
              WHERE tenant_id = $1 AND workspace_id = $2 AND trashed_at IS NOT NULL \
              ORDER BY purge_after ASC, item_id ASC"
        );
        let rows = self
            .tx
            .query(&query, &[&scope.tenant_id.0, &scope.workspace_id.0])
            .map_err(map_pg_err)?;
        rows.iter().map(row_to_item).collect()
    }

    fn clear_item_trashed(
        &mut self,
        scope: DriveScope,
        item_id: ItemId,
    ) -> Result<Revision, DriveError> {
        let row = self
            .tx
            .query_one(
                "UPDATE drive_items \
                    SET trashed_at = NULL, purge_after = NULL, revision = revision + 1 \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND item_id = $3 \
                 RETURNING revision",
                &[&scope.tenant_id.0, &scope.workspace_id.0, &item_id.0],
            )
            .map_err(map_pg_err)?;
        Ok(Revision(row.get(0)))
    }

    fn set_legal_hold(
        &mut self,
        scope: DriveScope,
        item_id: ItemId,
        held: bool,
    ) -> Result<(), DriveError> {
        self.tx
            .execute(
                "UPDATE drive_items SET legal_hold = $4 \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND item_id = $3",
                &[&scope.tenant_id.0, &scope.workspace_id.0, &item_id.0, &held],
            )
            .map_err(map_pg_err)?;
        Ok(())
    }

    fn find_due_trash_roots(
        &mut self,
        scope: DriveScope,
        now: UnixTime,
    ) -> Result<Vec<DriveItemRow>, DriveError> {
        let now_f64 = now.secs() as f64;
        let query = format!(
            "SELECT {DRIVE_ITEM_COLS} FROM drive_items \
              WHERE tenant_id = $1 AND workspace_id = $2 \
                AND purge_after IS NOT NULL \
                AND purge_after <= to_timestamp($3::float8) \
              ORDER BY purge_after ASC, item_id ASC \
              FOR UPDATE"
        );
        let rows = self
            .tx
            .query(
                &query,
                &[&scope.tenant_id.0, &scope.workspace_id.0, &now_f64],
            )
            .map_err(map_pg_err)?;
        rows.iter().map(row_to_item).collect()
    }

    fn subtree_items_by_depth_desc(
        &mut self,
        scope: DriveScope,
        root_id: ItemId,
    ) -> Result<Vec<(DriveItemRow, u32)>, DriveError> {
        let query =
            "SELECT i.item_id, i.parent_id, i.kind, i.name, i.owner_id, i.boundary, i.vault, \
                    i.head_id, i.doc_epoch, i.revision, \
                    EXTRACT(EPOCH FROM i.trashed_at)::bigint, \
                    EXTRACT(EPOCH FROM i.purge_after)::bigint, \
                    i.legal_hold, ia.depth \
               FROM item_ancestors ia \
               JOIN drive_items i \
                 ON i.tenant_id = ia.tenant_id \
                AND i.workspace_id = ia.workspace_id \
                AND i.item_id = ia.descendant_id \
              WHERE ia.tenant_id = $1 AND ia.workspace_id = $2 AND ia.ancestor_id = $3 \
              ORDER BY ia.depth DESC, i.item_id ASC";
        let rows = self
            .tx
            .query(
                query,
                &[&scope.tenant_id.0, &scope.workspace_id.0, &root_id.0],
            )
            .map_err(map_pg_err)?;
        let mut out = Vec::with_capacity(rows.len());
        for row in &rows {
            let item = row_to_item(row)?;
            let depth_i32: i32 = row.get(13);
            let depth = u32::try_from(depth_i32).unwrap_or(0);
            out.push((item, depth));
        }
        Ok(out)
    }

    fn ancestors_of_item(
        &mut self,
        scope: DriveScope,
        item_id: ItemId,
    ) -> Result<Vec<DriveItemRow>, DriveError> {
        let query =
            "SELECT i.item_id, i.parent_id, i.kind, i.name, i.owner_id, i.boundary, i.vault, \
                    i.head_id, i.doc_epoch, i.revision, \
                    EXTRACT(EPOCH FROM i.trashed_at)::bigint, \
                    EXTRACT(EPOCH FROM i.purge_after)::bigint, \
                    i.legal_hold \
               FROM item_ancestors ia \
               JOIN drive_items i \
                 ON i.tenant_id = ia.tenant_id \
                AND i.workspace_id = ia.workspace_id \
                AND i.item_id = ia.ancestor_id \
              WHERE ia.tenant_id = $1 AND ia.workspace_id = $2 \
                AND ia.descendant_id = $3 \
                AND ia.depth > 0 \
              ORDER BY ia.depth ASC";
        let rows = self
            .tx
            .query(
                query,
                &[&scope.tenant_id.0, &scope.workspace_id.0, &item_id.0],
            )
            .map_err(map_pg_err)?;
        rows.iter().map(row_to_item).collect()
    }

    fn reparent_subtree_for_purge(
        &mut self,
        scope: DriveScope,
        subtree_root: ItemId,
        new_parent: ItemId,
    ) -> Result<(), DriveError> {
        let _ = self.move_subtree_closure(scope, subtree_root, new_parent)?;
        Ok(())
    }

    fn purge_items_cascade(
        &mut self,
        scope: DriveScope,
        item_ids_desc: &[ItemId],
    ) -> Result<PurgeCascadeOutcome, DriveError> {
        if item_ids_desc.is_empty() {
            return Ok(PurgeCascadeOutcome::default());
        }
        let uuids: Vec<Uuid> = item_ids_desc.iter().map(|id| id.0).collect();

        // 1. Delete uploads for purged items and release any still-open reservations.
        let released: i64 = self
            .tx
            .query_one(
                "WITH gone AS ( \
                    DELETE FROM uploads \
                     WHERE tenant_id = $1 AND workspace_id = $2 AND item_id = ANY($3) \
                     RETURNING CASE WHEN state = 'open' THEN reserved ELSE 0 END AS rel \
                 ) SELECT COALESCE(SUM(rel), 0)::bigint FROM gone",
                &[&scope.tenant_id.0, &scope.workspace_id.0, &uuids],
            )
            .map_err(map_pg_err)?
            .get(0);
        if released > 0 {
            self.adjust_workspace_counters(scope, 0, -released)?;
        }

        // 2. Null heads on purged items before removing versions.
        self.tx
            .execute(
                "UPDATE drive_items SET head_id = NULL \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND item_id = ANY($3)",
                &[&scope.tenant_id.0, &scope.workspace_id.0, &uuids],
            )
            .map_err(map_pg_err)?;

        // 2b. Remove search chunks when S06-03 tables are present (`templates` rows bound to
        // purged versions are removed via the `versions` ON DELETE CASCADE foreign key).
        let has_search_chunks: bool = self
            .tx
            .query_one(
                "SELECT pg_catalog.to_regclass('public.search_chunks') IS NOT NULL",
                &[],
            )
            .map_err(map_pg_err)?
            .get(0);
        if has_search_chunks {
            self.tx
                .execute(
                    "DELETE FROM search_chunks \
                      WHERE tenant_id = $1 AND workspace_id = $2 AND item_id = ANY($3)",
                    &[&scope.tenant_id.0, &scope.workspace_id.0, &uuids],
                )
                .map_err(map_pg_err)?;
        }

        // 3. Delete all versions of purged items as a single set (satisfying self-FKs).
        let ver_rows = self
            .tx
            .query(
                "DELETE FROM versions \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND item_id = ANY($3) \
                 RETURNING original, snapshot, manifest, projection",
                &[&scope.tenant_id.0, &scope.workspace_id.0, &uuids],
            )
            .map_err(map_pg_err)?;
        let deleted_versions = ver_rows.len();
        let mut candidates: BTreeSet<BlobId> = BTreeSet::new();
        for row in &ver_rows {
            for col in 0..4 {
                let b: Vec<u8> = row.get(col);
                candidates.insert(BlobId::from_bytes(parse_bytes32(&b)?));
            }
        }
        // The watermarked tiles rendered for the items. Their rows go with the items below
        // (ON DELETE CASCADE), and nothing else names the tile blobs.
        let tile_rows = self
            .tx
            .query(
                "SELECT tile FROM drive_tile_derivatives \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND item_id = ANY($3)",
                &[&scope.tenant_id.0, &scope.workspace_id.0, &uuids],
            )
            .map_err(map_pg_err)?;
        for row in &tile_rows {
            let b: Vec<u8> = row.get(0);
            candidates.insert(BlobId::from_bytes(parse_bytes32(&b)?));
        }

        // 4. Delete closure rows for purged items.
        self.tx
            .execute(
                "DELETE FROM item_ancestors \
                  WHERE tenant_id = $1 AND workspace_id = $2 \
                    AND (descendant_id = ANY($3) OR ancestor_id = ANY($3))",
                &[&scope.tenant_id.0, &scope.workspace_id.0, &uuids],
            )
            .map_err(map_pg_err)?;

        // 5. Delete drive_items child-first.
        let mut deleted_items = 0usize;
        for id in item_ids_desc {
            let count = self
                .tx
                .execute(
                    "DELETE FROM drive_items \
                      WHERE tenant_id = $1 AND workspace_id = $2 AND item_id = $3",
                    &[&scope.tenant_id.0, &scope.workspace_id.0, &id.0],
                )
                .map_err(map_pg_err)?;
            deleted_items += count as usize;
        }

        Ok(PurgeCascadeOutcome {
            deleted_items,
            deleted_versions,
            candidate_blobs: candidates.into_iter().collect(),
            released_reserved_bytes: released,
        })
    }

    fn get_upload_for_update(
        &mut self,
        scope: DriveScope,
        op_id: OperationId,
    ) -> Result<Option<UploadRow>, DriveError> {
        let row = self
            .tx
            .query_opt(
                "SELECT op_id, actor_id, item_id, reserved, \
                        EXTRACT(EPOCH FROM expires_at)::bigint, request_mac, state \
                   FROM uploads \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND op_id = $3 \
                  FOR UPDATE",
                &[&scope.tenant_id.0, &scope.workspace_id.0, &op_id.0],
            )
            .map_err(map_pg_err)?;
        row.as_ref().map(row_to_upload).transpose()
    }

    fn insert_upload(&mut self, scope: DriveScope, upload: &UploadRow) -> Result<(), DriveError> {
        let exp = upload.expires_at.secs() as f64;
        let mac: &[u8] = upload.request_mac.as_bytes();
        let state_s = upload.state.as_str();
        self.tx
            .execute(
                "INSERT INTO uploads \
                    (tenant_id, workspace_id, op_id, actor_id, item_id, reserved, expires_at, request_mac, state) \
                 VALUES ($1, $2, $3, $4, $5, $6, to_timestamp($7::float8), $8, $9)",
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &upload.op_id.0,
                    &upload.actor_id.0,
                    &upload.item_id.0,
                    &upload.reserved,
                    &exp,
                    &mac,
                    &state_s,
                ],
            )
            .map_err(map_pg_err)?;
        Ok(())
    }

    fn extend_upload_reservation(
        &mut self,
        scope: DriveScope,
        op_id: OperationId,
        delta: i64,
    ) -> Result<(), DriveError> {
        self.tx
            .execute(
                "UPDATE uploads SET reserved = reserved + $4 \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND op_id = $3 AND state = 'open'",
                &[&scope.tenant_id.0, &scope.workspace_id.0, &op_id.0, &delta],
            )
            .map_err(map_pg_err)?;
        Ok(())
    }

    fn mark_upload_committed(
        &mut self,
        scope: DriveScope,
        op_id: OperationId,
    ) -> Result<(), DriveError> {
        self.tx
            .execute(
                "UPDATE uploads SET state = 'committed' \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND op_id = $3",
                &[&scope.tenant_id.0, &scope.workspace_id.0, &op_id.0],
            )
            .map_err(map_pg_err)?;
        Ok(())
    }

    fn reap_expired_uploads(
        &mut self,
        scope: DriveScope,
        now: UnixTime,
    ) -> Result<(u64, i64), DriveError> {
        let now_f64 = now.secs() as f64;
        let row = self
            .tx
            .query_one(
                "WITH expired AS ( \
                    UPDATE uploads SET state = 'expired' \
                     WHERE tenant_id = $1 AND workspace_id = $2 \
                       AND state = 'open' \
                       AND expires_at <= to_timestamp($3::float8) \
                     RETURNING reserved \
                 ) SELECT COUNT(*)::bigint, COALESCE(SUM(reserved), 0)::bigint FROM expired",
                &[&scope.tenant_id.0, &scope.workspace_id.0, &now_f64],
            )
            .map_err(map_pg_err)?;
        let count: i64 = row.get(0);
        let freed: i64 = row.get(1);
        if freed > 0 {
            self.adjust_workspace_counters(scope, 0, -freed)?;
        }
        Ok((u64::try_from(count).unwrap_or(0), freed))
    }

    fn get_blob(
        &mut self,
        scope: DriveScope,
        blob_id: BlobId,
    ) -> Result<Option<BlobRow>, DriveError> {
        let id_bytes: &[u8] = blob_id.as_bytes();
        let query = format!(
            "SELECT {BLOB_COLS} FROM blobs \
              WHERE tenant_id = $1 AND workspace_id = $2 AND blob_id = $3"
        );
        let row = self
            .tx
            .query_opt(
                &query,
                &[&scope.tenant_id.0, &scope.workspace_id.0, &id_bytes],
            )
            .map_err(map_pg_err)?;
        row.as_ref().map(row_to_blob).transpose()
    }

    fn reserve_write(
        &mut self,
        scope: DriveScope,
        reservation: &crate::drive::NewReservation,
    ) -> Result<(), DriveError> {
        let purpose = i16::try_from(reservation.purpose.code())
            .map_err(|_| DriveError::new(DriveErrorCode::Unavailable))?;
        let salt: &[u8] = &reservation.salt;
        self.tx
            .execute(
                "INSERT INTO write_reservations \
                    (tenant_id, workspace_id, item_id, object_id, version, purpose, dek_id, \
                     salt, chunk_count, total_len) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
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

    fn insert_blob_ready(&mut self, scope: DriveScope, blob: &BlobRow) -> Result<bool, DriveError> {
        let id_bytes: &[u8] = blob.blob_id.as_bytes();
        let dek_id: Option<Uuid> = blob.dek_id.map(|dek| dek.0);
        let salt_bytes: Option<&[u8]> = blob.salt.as_ref().map(|salt| salt.as_slice());
        let purpose_s = blob.purpose.as_str();
        let purpose_code = i16::try_from(blob.purpose.code())
            .map_err(|_| DriveError::new(DriveErrorCode::Unavailable))?;
        let mac_bytes: &[u8] = blob.storage_mac.as_bytes();
        let digest_bytes: &[u8] = &blob.sealed_digest;
        let state_s = blob.state.as_str();

        // A Standard envelope was reserved before it was sealed: `blobs_reservation_fk`
        // accepts the blob only with the exact `(dek_id, salt)` and scope of that
        // reservation, which exists only for an item whose identity is Standard.
        if !blob.vault && (dek_id.is_none() || salt_bytes.is_none()) {
            return Err(DriveError::new(DriveErrorCode::InvalidInput));
        }

        let inserted = self
            .tx
            .execute(
                "INSERT INTO blobs \
                    (tenant_id, workspace_id, blob_id, object_id, dek_id, key_version, salt, \
                     purpose, object_version, storage_mac, size_bytes, state, item_id, \
                     encryption_mode, purpose_code, schema_ver, sealed_digest) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, \
                         CASE WHEN $14 THEN 'vault' ELSE 'standard' END::encryption_mode, \
                         $15, $16, $17) \
                 ON CONFLICT (tenant_id, workspace_id, blob_id) DO NOTHING",
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &id_bytes,
                    &blob.object_id.0,
                    &dek_id,
                    &blob.key_version,
                    &salt_bytes,
                    &purpose_s,
                    &blob.object_version,
                    &mac_bytes,
                    &blob.size_bytes,
                    &state_s,
                    &blob.item_id.0,
                    &blob.vault,
                    &purpose_code,
                    &blob.schema_ver,
                    &digest_bytes,
                ],
            )
            .map_err(map_pg_err)?;
        Ok(inserted == 1)
    }

    fn insert_version_and_advance_head(
        &mut self,
        scope: DriveScope,
        version: &NewVersionRow,
    ) -> Result<(i64, Revision), DriveError> {
        let next_seq: i64 = self
            .tx
            .query_one(
                "SELECT COALESCE(MAX(seq), 0) + 1 \
                   FROM versions \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND item_id = $3",
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &version.item_id.0,
                ],
            )
            .map_err(map_pg_err)?
            .get(0);
        let parent_v = version.parent_version.map(|v| v.0);
        let restored_v = version.restored_from.map(|v| v.0);
        let kind_s = version.kind.as_str();
        let orig: &[u8] = version.original.as_bytes();
        let snap: &[u8] = version.snapshot.as_bytes();
        let mani: &[u8] = version.manifest.as_bytes();
        let proj: &[u8] = version.projection.as_bytes();
        let frontier: &[u8] = &version.frontier;

        self.tx
            .execute(
                "INSERT INTO versions \
                    (tenant_id, workspace_id, item_id, version_id, parent_version, restored_from, \
                     seq, author_id, op_id, frontier, kind, original, snapshot, manifest, projection) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15)",
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &version.item_id.0,
                    &version.version_id.0,
                    &parent_v,
                    &restored_v,
                    &next_seq,
                    &version.author_id.0,
                    &version.op_id.0,
                    &frontier,
                    &kind_s,
                    &orig,
                    &snap,
                    &mani,
                    &proj,
                ],
            )
            .map_err(map_pg_err)?;

        let rev_row = self
            .tx
            .query_one(
                "UPDATE drive_items SET head_id = $4, revision = revision + 1 \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND item_id = $3 \
                 RETURNING revision",
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &version.item_id.0,
                    &version.version_id.0,
                ],
            )
            .map_err(map_pg_err)?;
        Ok((next_seq, Revision(rev_row.get(0))))
    }

    fn find_version_by_op(
        &mut self,
        scope: DriveScope,
        op_id: OperationId,
    ) -> Result<Option<VersionRow>, DriveError> {
        let row = self
            .tx
            .query_opt(
                "SELECT item_id, version_id, parent_version, restored_from, seq, author_id, op_id, \
                        kind, original, snapshot, manifest, projection, frontier \
                   FROM versions \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND op_id = $3",
                &[&scope.tenant_id.0, &scope.workspace_id.0, &op_id.0],
            )
            .map_err(map_pg_err)?;
        row.as_ref().map(row_to_version).transpose()
    }

    fn get_version(
        &mut self,
        scope: DriveScope,
        item_id: ItemId,
        version_id: VersionId,
    ) -> Result<Option<VersionRow>, DriveError> {
        let row = self
            .tx
            .query_opt(
                "SELECT item_id, version_id, parent_version, restored_from, seq, author_id, op_id, \
                        kind, original, snapshot, manifest, projection, frontier \
                   FROM versions \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND item_id = $3 AND version_id = $4",
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &item_id.0,
                    &version_id.0,
                ],
            )
            .map_err(map_pg_err)?;
        row.as_ref().map(row_to_version).transpose()
    }

    fn is_blob_referenced(
        &mut self,
        scope: DriveScope,
        blob_id: BlobId,
    ) -> Result<bool, DriveError> {
        let id_bytes: &[u8] = blob_id.as_bytes();
        let row = self
            .tx
            .query_one(
                "SELECT EXISTS ( \
                    SELECT 1 FROM versions v \
                     WHERE v.tenant_id = $1 AND v.workspace_id = $2 \
                       AND (v.original = $3 OR v.snapshot = $3 OR v.manifest = $3 OR v.projection = $3) \
                 )",
                &[&scope.tenant_id.0, &scope.workspace_id.0, &id_bytes],
            )
            .map_err(map_pg_err)?;
        Ok(row.get(0))
    }

    fn mark_blob_deleting(
        &mut self,
        scope: DriveScope,
        blob_id: BlobId,
    ) -> Result<Option<BlobRow>, DriveError> {
        let id_bytes: &[u8] = blob_id.as_bytes();
        let query = format!(
            "UPDATE blobs SET state = 'deleting' \
              WHERE tenant_id = $1 AND workspace_id = $2 AND blob_id = $3 AND state = 'ready' \
             RETURNING {BLOB_COLS}"
        );
        let row = self
            .tx
            .query_opt(
                &query,
                &[&scope.tenant_id.0, &scope.workspace_id.0, &id_bytes],
            )
            .map_err(map_pg_err)?;
        row.as_ref().map(row_to_blob).transpose()
    }

    fn delete_deleting_blob_and_free_used(
        &mut self,
        scope: DriveScope,
        blob_id: BlobId,
    ) -> Result<Option<i64>, DriveError> {
        let id_bytes: &[u8] = blob_id.as_bytes();
        let row = self
            .tx
            .query_opt(
                "DELETE FROM blobs \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND blob_id = $3 AND state = 'deleting' \
                 RETURNING size_bytes",
                &[&scope.tenant_id.0, &scope.workspace_id.0, &id_bytes],
            )
            .map_err(map_pg_err)?;
        if let Some(r) = row {
            let freed: i64 = r.get(0);
            self.adjust_workspace_counters(scope, -freed, 0)?;
            Ok(Some(freed))
        } else {
            Ok(None)
        }
    }

    fn list_active_storage_macs(
        &mut self,
        scope: DriveScope,
    ) -> Result<Vec<StorageMac>, DriveError> {
        let rows = self
            .tx
            .query(
                "SELECT storage_mac FROM blobs WHERE tenant_id = $1 AND workspace_id = $2",
                &[&scope.tenant_id.0, &scope.workspace_id.0],
            )
            .map_err(map_pg_err)?;
        let mut out = Vec::with_capacity(rows.len());
        for row in &rows {
            let b: Vec<u8> = row.get(0);
            out.push(StorageMac::from_bytes(parse_bytes32(&b)?));
        }
        Ok(out)
    }

    fn enqueue_outbox(
        &mut self,
        scope: DriveScope,
        event: &OutboxInsert,
    ) -> Result<(), DriveError> {
        let due = event.due_at.secs() as f64;
        let dedupe: &[u8] = &event.dedupe;
        let payload: &[u8] = &event.payload_cipher;
        self.tx
            .execute(
                "INSERT INTO outbox \
                    (tenant_id, workspace_id, event_id, topic, dedupe, payload_cipher, due_at) \
                 VALUES ($1, $2, $3, $4, $5, $6, to_timestamp($7::float8)) \
                 ON CONFLICT (tenant_id, workspace_id, topic, dedupe) DO NOTHING",
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &event.event_id.0,
                    &event.topic,
                    &dedupe,
                    &payload,
                    &due,
                ],
            )
            .map_err(map_pg_err)?;
        Ok(())
    }
}

#[cfg(test)]
mod migration_record_tests {
    use super::{is_statement, with_record};

    #[test]
    fn every_migration_commits_together_with_its_record() {
        for migration in crate::MIGRATIONS {
            let id = migration.id;
            let sql = migration.sql.replace("\r\n", "\n");
            for mark in ["BEGIN;", "COMMIT;"] {
                let found = sql.lines().filter(|line| *line == mark).count();
                assert_eq!(found, 1, "{id} needs exactly one line {mark}");
            }
            let recorded = with_record(id, &sql, "checksum");
            let record = "BEGIN; INSERT INTO public.schema_migrations (id, sha256) VALUES";
            assert_eq!(recorded.matches(record).count(), 1, "{id}");
            let (before, last) = recorded.split_once(record).unwrap();
            // Before the last transaction: only 0604, whose first one can run twice.
            assert_eq!(
                before.lines().any(is_statement),
                id == "0604_share_audit_regions",
                "{id}"
            );
            let (_, rest) = last.split_once("\nCOMMIT;\n").unwrap();
            assert!(!rest.lines().any(is_statement), "{id}");
        }
    }
}
