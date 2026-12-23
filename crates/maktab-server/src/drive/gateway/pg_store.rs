//! Real PostgreSQL-backed [`DriveStore`] (`S03-01`).
//!
//! Enforces the platform PostgreSQL runtime posture:
//! - Startup verification via [`RUNTIME_ROLE_POSTURE_SQL`] and
//!   [`RolePosture::verify(DRIVE_APP_SERVICE_ROLE)`]: runtime login MUST be `NOINHERIT`,
//!   non-owner, `NOSUPERUSER`, `NOBYPASSRLS`, hold zero direct grants, and belong ONLY to
//!   `maktab_drive_app` (`WITH INHERIT FALSE, SET TRUE`).
//! - Every transaction begins with `SET LOCAL ROLE maktab_drive_app` ([`SET_DRIVE_APP_ROLE_SQL`])
//!   and `SELECT pg_catalog.set_config('search_path', 'pg_catalog, public, pg_temp', true)`
//!   ([`PIN_DRIVE_SEARCH_PATH_SQL`]).
//! - Tenant/workspace queries bind transaction-local `maktab.tenant_id`, `maktab.workspace_id`,
//!   and `maktab.region` via parameterized `pg_catalog.set_config(..., true)`.
//! - Row-level locking (`SELECT ... FOR UPDATE`) on `drive_access_grants` and
//!   `drive_blob_authorizations` during authorize, commit, and revoke.
//! - Atomic single-use nonce consumption via `INSERT INTO drive_blob_nonces ... ON CONFLICT DO NOTHING`.
//! - Workspace-private `blob_id` / `storage_mac` and S06-01 `workspaces/{ws}/blobs/{storage_mac}`
//!   object keys (never plain SHA-256).
//! - External regional object-locked revocation ledger ([`RevocationLedgerSink`]) written on revoke.
//! - Per-tenant tamper-evident hash-chained audit events verified by PostgreSQL triggers.
//! - Prune-only `drive_prune_expired_nonces` (`maktab_drive_app` has no `DELETE` on nonces).

use super::{
    compute_audit_hash, workspace_handle_for, AccessGrantRow, BlobDocumentRow, DriveStore,
    HashChainedAuditEntry, IssuedGrantBinding, LockedAuthorizeDecision, LockedAuthorizeParams,
    LockedCommitDecision, LockedCommitParams, MarkedPublishedObject, RevocationLedgerEntry,
    RevocationLedgerSink, RlsScope, StagedPartRecord, GENESIS_AUDIT_HASH,
};
use crate::db::{
    RolePosture, RolePostureError, DRIVE_APP_SERVICE_ROLE, DRIVE_PURGE_SERVICE_ROLE,
    PIN_DRIVE_SEARCH_PATH_SQL, RESET_ON_RETURN_SQL, RUNTIME_ROLE_POSTURE_SQL,
    SET_DRIVE_APP_ROLE_SQL, SET_DRIVE_PURGE_ROLE_SQL,
};
use crate::drive::acl::{
    AclAuthority, AclEntryRow, AclRevocation, MemberRow, PathNode, RowLock, Standing,
};
use crate::drive::pg::{verify_runtime_login_role, PgDriveTx, VerifiedLogin};
use crate::drive::share_blob::{link_of_subject, project_blob_access};
use crate::drive::{DriveDbRole, DriveError, ScopedTx};
use maktab_crypto::blob::WorkspaceBlobKeys;
use maktab_crypto::blob_grant::{
    compute_parts_manifest_sha256, derive_staged_part_key as crypto_derive_staged_part_key,
    workspace_blob_object_key,
};
use maktab_crypto::SecretBytes;
use maktab_protocol::auth::UnixTime;
use maktab_protocol::drive::{
    AccessBoundary, BlobId, BlobPurpose, Deadline, DriveErrorCode, DriveScope, ItemId, StorageMac,
    MAX_TREE_DEPTH,
};
use maktab_protocol::drive_gateway::{
    pending_finalize_ttl_secs, BlobDenyReason, BlobMethod, BlobRegion, BlobRepresentation,
    ByteInterval, R2CostCounters, RolloutMode, MAX_BLOB_OBJECT_BYTES, MAX_STAGED_PARTS,
};
use maktab_protocol::sharing::ShareRole;
use maktab_protocol::{ActorId, DocumentId, DocumentRole, HomeRegion, TenantId, WorkspaceId};
use postgres::{Client, NoTls, Transaction};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};
use uuid::Uuid;

/// One record for a tenant's hash-chained audit trail.
pub(crate) struct AuditRecord<'a> {
    pub(crate) scope: &'a RlsScope,
    pub(crate) doc_id: DocumentId,
    pub(crate) actor_id: ActorId,
    pub(crate) event: &'a str,
    pub(crate) generation: u64,
    pub(crate) epoch: u64,
    pub(crate) now: UnixTime,
}

/// The Drive ACL resolver and the verified login it runs under.
struct AclProjection {
    authority: Arc<AclAuthority>,
    login: VerifiedLogin,
}

/// Startup connection error when opening [`PgDriveStore`].
#[derive(Debug)]
pub enum PgGatewayConnectError {
    Postgres(postgres::Error),
    Posture(RolePostureError),
    InvalidRootSecret,
    /// The login could not be verified for the Drive ACL resolver.
    AclLogin,
    /// The revocation ledger could not be read, or the workspaces it names could not be
    /// fenced, at startup.
    RestoreFence(BlobDenyReason),
}

/// Verify that `client`'s session login satisfies the platform runtime posture for
/// `maktab_drive_app` using [`RUNTIME_ROLE_POSTURE_SQL`] and [`RolePosture::verify`].
pub fn verify_gateway_role_posture(client: &mut Client) -> Result<(), PgGatewayConnectError> {
    verify_service_role_posture(client, DRIVE_APP_SERVICE_ROLE)
}

fn verify_service_role_posture(
    client: &mut Client,
    service_role: &str,
) -> Result<(), PgGatewayConnectError> {
    let row = client
        .query_one(RUNTIME_ROLE_POSTURE_SQL, &[&service_role])
        .map_err(PgGatewayConnectError::Postgres)?;
    let posture = RolePosture {
        login_privileged: row.get(0),
        login_inherits: row.get(1),
        member_of: row.get(2),
        disallowed_grants: row.get(3),
        direct_grants: row.get(4),
        login_owns: row.get(5),
        service_privileged: row.get(6),
        service_memberships: row.get(7),
        service_owns: row.get(8),
    };
    posture
        .verify(service_role)
        .map_err(PgGatewayConnectError::Posture)
}

/// Real PostgreSQL primary store for EU/US regional Drive blob authorization. Built only
/// through [`PgDriveStore::connect`] and [`PgDriveStoreBuilder::with_acl_authority`].
pub struct PgDriveStore {
    region: BlobRegion,
    regional_root: SecretBytes,
    client: Mutex<Client>,
    /// Separate single-role `NOINHERIT` connection pool for `maktab_drive_purge` (orphan GC).
    gc_client: Option<Mutex<Client>>,
    /// Every access row is derived from the Drive ACL and the share links. `None` only in
    /// a standalone store of the gateway's own tests ([`PgDriveStoreBuilder::standalone`]).
    acl: Option<AclProjection>,
    /// Single-role `NOINHERIT` login bound to `maktab_drive_admin`, for the restore
    /// reconcile's identity corrections (members, groups and memberships).
    admin: Option<Mutex<(Client, VerifiedLogin)>>,
    ledger: Arc<dyn RevocationLedgerSink>,
    canary_workspaces: Mutex<HashSet<String>>,
    known_scopes: Mutex<HashSet<(TenantId, WorkspaceId)>>,
    counters: Mutex<R2CostCounters>,
    denials_by_reason: Mutex<BTreeMap<BlobDenyReason, u64>>,
    /// The last stale-grant verdict per subject, with the ACL epoch it was reached at.
    stale_verdicts: Mutex<HashMap<StaleKey, (u64, BlobDenyReason)>>,
}

/// A subject's access to one document: scope, document and subject id.
type StaleKey = (RlsScope, Uuid, String);

/// Stale-grant verdicts kept before the cache starts over.
const MAX_STALE_VERDICTS: usize = 4096;

/// A connected regional store that does not serve yet.
///
/// It does not implement [`DriveStore`], so nothing can issue or authorize a blob grant
/// through it. [`Self::with_acl_authority`] makes it a [`PgDriveStore`] whose access rows
/// come from the Drive ACL and the share links. A store whose rows stand alone exists only
/// for the gateway's own tests ([`Self::standalone`], behind the `test-support` feature).
pub struct PgDriveStoreBuilder {
    store: PgDriveStore,
}

impl PgDriveStoreBuilder {
    /// Attach a separate `NOINHERIT` single-role connection pool bound exclusively to
    /// `maktab_drive_purge` (`WITH INHERIT FALSE, SET TRUE`) for orphan GC scope discovery,
    /// sweeping, and confirmation.
    pub fn with_gc_connection(mut self, gc_dsn: &str) -> Result<Self, PgGatewayConnectError> {
        let mut gc = Client::connect(gc_dsn, NoTls).map_err(PgGatewayConnectError::Postgres)?;
        verify_service_role_posture(&mut gc, DRIVE_PURGE_SERVICE_ROLE)?;
        self.store.gc_client = Some(Mutex::new(gc));
        Ok(self)
    }

    /// Attach a `NOINHERIT` single-role login bound to `maktab_drive_admin`. The restore
    /// reconcile needs it to remove members, groups and memberships again, or to
    /// deactivate a member or make one a guest again, on a database restored from before
    /// that change. Without it such a reconcile fails closed.
    pub fn with_admin_connection(mut self, admin_dsn: &str) -> Result<Self, PgGatewayConnectError> {
        let mut admin =
            Client::connect(admin_dsn, NoTls).map_err(PgGatewayConnectError::Postgres)?;
        let login = verify_runtime_login_role(&mut admin, DriveDbRole::Admin)
            .map_err(|_| PgGatewayConnectError::AclLogin)?;
        self.store.admin = Some(Mutex::new((admin, login)));
        Ok(self)
    }

    /// Make the Drive ACL resolver and the share links the one authority for access, and
    /// hand out the store.
    ///
    /// From then on `drive_access_grants` is a projection: before a grant is issued the
    /// row for its subject is rewritten from the resolver (`user:<actor>`) or from the
    /// live share link (`share:<link>`), with the workspace ACL epoch as its generation.
    /// Authorizing a grant also requires that epoch to be unchanged, so revoking an ACL
    /// entry, a membership or a link stops both new and outstanding grants. Rows can no
    /// longer be written by hand.
    pub fn with_acl_authority(
        self,
        authority: Arc<AclAuthority>,
    ) -> Result<PgDriveStore, PgGatewayConnectError> {
        let mut store = self.store;
        let login = {
            let mut client = store.client();
            verify_runtime_login_role(&mut client, DriveDbRole::App)
                .map_err(|_| PgGatewayConnectError::AclLogin)?
        };
        store.acl = Some(AclProjection { authority, login });
        // Startup: a workspace whose database has not applied every ledgered change
        // (restored from before it, or a commit that failed after the append) serves
        // nothing until the restore reconcile has run.
        let ledger = store
            .ledger
            .read_all()
            .map_err(PgGatewayConnectError::RestoreFence)?;
        store
            .fence_unreconciled_workspaces(&ledger)
            .map_err(PgGatewayConnectError::RestoreFence)?;
        Ok(store)
    }

    /// A store whose `drive_access_grants` rows are written by hand through
    /// [`PgDriveStore::upsert_access_grant`] and decide alone. For the blob gateway's own
    /// tests only: it is not built without the `test-support` feature.
    #[cfg(any(test, feature = "test-support"))]
    pub fn standalone(self) -> PgDriveStore {
        self.store
    }
}

impl PgDriveStore {
    /// Connect to a regional PostgreSQL instance using a `NOINHERIT` single-role login bound
    /// exclusively to `maktab_drive_app` (`WITH INHERIT FALSE, SET TRUE`).
    ///
    /// The result serves nothing until [`PgDriveStoreBuilder::with_acl_authority`] wires
    /// the Drive ACL to it.
    pub fn connect(
        region: BlobRegion,
        dsn: &str,
        regional_root: SecretBytes,
        ledger: Arc<dyn RevocationLedgerSink>,
    ) -> Result<PgDriveStoreBuilder, PgGatewayConnectError> {
        if regional_root.len() < 32 {
            return Err(PgGatewayConnectError::InvalidRootSecret);
        }
        let mut client = Client::connect(dsn, NoTls).map_err(PgGatewayConnectError::Postgres)?;
        verify_service_role_posture(&mut client, DRIVE_APP_SERVICE_ROLE)?;
        Ok(PgDriveStoreBuilder {
            store: Self {
                region,
                regional_root,
                client: Mutex::new(client),
                gc_client: None,
                acl: None,
                admin: None,
                ledger,
                canary_workspaces: Mutex::new(HashSet::new()),
                known_scopes: Mutex::new(HashSet::new()),
                counters: Mutex::new(R2CostCounters::default()),
                denials_by_reason: Mutex::new(BTreeMap::new()),
                stale_verdicts: Mutex::new(HashMap::new()),
            },
        })
    }

    /// Rewrite the access row of `subject_id` on `doc_id` from the Drive ACL and the
    /// share links. `Ok(false)` means the subject has no access now. A store without an
    /// ACL authority keeps its rows as they are.
    fn project_access(
        &self,
        scope: &RlsScope,
        doc_id: DocumentId,
        subject_id: &str,
    ) -> Result<bool, BlobDenyReason> {
        let Some(acl) = self.acl.as_ref() else {
            // Only a standalone store of the gateway's own tests has no authority. Any
            // other build fails closed, though no constructor can produce one.
            return if cfg!(any(test, feature = "test-support")) {
                Ok(true)
            } else {
                Err(BlobDenyReason::AuthorityUnavailable)
            };
        };
        let drive_scope = DriveScope {
            tenant_id: scope.tenant_id,
            workspace_id: scope.workspace_id,
            region: scope.region,
        };
        let mut client = self.client();
        let mut tx = match PgDriveTx::begin(&mut client, &acl.login, drive_scope, true) {
            Ok(tx) => tx,
            Err(err) if err.code == DriveErrorCode::NotFound => return Ok(false),
            Err(_) => return Err(BlobDenyReason::AuthorityUnavailable),
        };
        let projected = project_blob_access(
            &acl.authority,
            &mut tx.scoped(),
            ItemId(doc_id.0),
            subject_id,
        );
        match projected {
            Ok(found) => {
                tx.commit()
                    .map_err(|_| BlobDenyReason::AuthorityUnavailable)?;
                Ok(found)
            }
            Err(_) => {
                let _ = tx.rollback();
                Err(BlobDenyReason::AuthorityUnavailable)
            }
        }
    }

    /// The workspace ACL epoch on the primary, read inside the caller's transaction. A
    /// workspace whose restore reconcile is pending authorizes nothing: its restored
    /// access rows may still grant what the revocation ledger took away.
    fn acl_epoch_tx(
        tx: &mut Transaction<'_>,
        scope: &RlsScope,
    ) -> Result<Option<u64>, BlobDenyReason> {
        let row = tx
            .query_opt(
                "SELECT acl_epoch, reconcile_pending FROM workspaces \
                  WHERE tenant_id = $1 AND workspace_id = $2",
                &[&scope.tenant_id.0, &scope.workspace_id.0],
            )
            .map_err(|_| BlobDenyReason::AuthorityUnavailable)?;
        match row {
            Some(row) if row.get::<_, bool>(1) => Err(BlobDenyReason::AuthorityUnavailable),
            row => Ok(row.and_then(|row| u64::try_from(row.get::<_, i64>(0)).ok())),
        }
    }

    /// Why a grant issued at an older generation is refused. Without the ACL authority a
    /// raised generation is a revocation. With it the generation is the workspace ACL
    /// epoch, which every access change in the workspace raises. The subject's row is
    /// projected again from the ACL: a subject that lost its access is `Revoked`, and
    /// anyone else gets the retryable `EpochMismatch` and asks for a fresh grant. Call it
    /// with no transaction of this store open.
    ///
    /// The verdict is kept per subject and ACL epoch (`acl_epoch`, read by the caller), so
    /// the grants still in flight after one unrelated change run the resolver once, not
    /// once each. Both verdicts refuse the grant, so a kept one never lets anything in,
    /// and any later access change raises the epoch and asks the resolver again.
    fn stale_grant(
        &self,
        scope: &RlsScope,
        doc_id: DocumentId,
        subject_id: &str,
        acl_epoch: Option<u64>,
    ) -> BlobDenyReason {
        if self.acl.is_none() {
            return BlobDenyReason::Revoked;
        }
        let key = (*scope, doc_id.0, subject_id.to_owned());
        if let Some(epoch) = acl_epoch {
            let verdicts = self.stale_verdicts();
            if let Some(&(seen, reason)) = verdicts.get(&key) {
                if seen == epoch {
                    return reason;
                }
            }
        }
        let reason = match self.project_access(scope, doc_id, subject_id) {
            Ok(true) => BlobDenyReason::EpochMismatch,
            Ok(false) => BlobDenyReason::Revoked,
            Err(reason) => return reason,
        };
        if let Some(epoch) = acl_epoch {
            let mut verdicts = self.stale_verdicts();
            if verdicts.len() >= MAX_STALE_VERDICTS {
                verdicts.clear();
            }
            verdicts.insert(key, (epoch, reason));
        }
        reason
    }

    fn stale_verdicts(&self) -> MutexGuard<'_, HashMap<StaleKey, (u64, BlobDenyReason)>> {
        self.stale_verdicts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Lock the workspace row (`FOR UPDATE`). Every sharing change takes it first.
    fn lock_workspace_tx(tx: &mut Transaction<'_>, scope: &RlsScope) -> Result<(), BlobDenyReason> {
        if Self::lock_workspace_if_present_tx(tx, scope)? {
            Ok(())
        } else {
            Err(BlobDenyReason::AccessDenied)
        }
    }

    /// Lock the workspace row (`FOR UPDATE`) if it exists. `false` means there is none.
    fn lock_workspace_if_present_tx(
        tx: &mut Transaction<'_>,
        scope: &RlsScope,
    ) -> Result<bool, BlobDenyReason> {
        tx.query_opt(
            "SELECT 1 FROM workspaces WHERE tenant_id = $1 AND workspace_id = $2 FOR UPDATE",
            &[&scope.tenant_id.0, &scope.workspace_id.0],
        )
        .map(|row| row.is_some())
        .map_err(|_| BlobDenyReason::AuthorityUnavailable)
    }

    /// Revoke the share link itself and raise the workspace ACL epoch, so the sharing
    /// side and the blob side agree. A link that is already revoked is left as it is;
    /// the result says whether this call revoked it.
    ///
    /// The workspace row is locked before the link row, as `LinkService::revoke` does, so
    /// the two revocations wait for each other instead of deadlocking. A caller that
    /// raises the epoch itself (the reconcile of a fenced workspace) passes
    /// `raise_epoch: false`.
    fn revoke_link_tx(
        tx: &mut Transaction<'_>,
        scope: &RlsScope,
        link_id: Uuid,
        now: UnixTime,
        raise_epoch: bool,
    ) -> Result<bool, BlobDenyReason> {
        Self::lock_workspace_tx(tx, scope)?;
        let at = now.secs() as f64;
        let changed = tx
            .execute(
                "UPDATE share_links \
                    SET revoked_at = to_timestamp($4::double precision), \
                        generation = generation + 1 \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND link_id = $3 \
                    AND revoked_at IS NULL",
                &[&scope.tenant_id.0, &scope.workspace_id.0, &link_id, &at],
            )
            .map_err(|_| BlobDenyReason::AuthorityUnavailable)?;
        if changed > 0 && raise_epoch {
            tx.execute(
                "UPDATE workspaces SET acl_epoch = acl_epoch + 1 \
                  WHERE tenant_id = $1 AND workspace_id = $2",
                &[&scope.tenant_id.0, &scope.workspace_id.0],
            )
            .map_err(|_| BlobDenyReason::AuthorityUnavailable)?;
        }
        Ok(changed > 0)
    }

    /// The links on an item itself that are not revoked.
    fn links_of_item_tx(
        tx: &mut Transaction<'_>,
        scope: &RlsScope,
        item_id: ItemId,
    ) -> Result<Vec<Uuid>, BlobDenyReason> {
        tx.query(
            "SELECT link_id FROM share_links \
              WHERE tenant_id = $1 AND workspace_id = $2 AND item_id = $3 \
                AND revoked_at IS NULL \
              ORDER BY link_id",
            &[&scope.tenant_id.0, &scope.workspace_id.0, &item_id.0],
        )
        .map(|rows| rows.iter().map(|row| row.get(0)).collect())
        .map_err(|_| BlobDenyReason::AuthorityUnavailable)
    }

    /// Apply one revocation ledger entry of a store without the Drive ACL (the gateway's
    /// own tests) in a transaction of its own: revoke the access row at `floor`, the
    /// highest generation of any entry of the same workspace. Lock order as in
    /// `append_audit_tx`: the workspace, the access row, then the chain.
    ///
    /// An entry that changes nothing, such as one already applied by an earlier attempt,
    /// writes no audit record, so a retry does not repeat them.
    fn reconcile_standalone_entry(
        &self,
        entry: &RevocationLedgerEntry,
        floor: u64,
        actor_id: ActorId,
        next_epoch: u64,
        now: UnixTime,
    ) -> Result<(), BlobDenyReason> {
        let scope = RlsScope {
            tenant_id: entry.tenant_id,
            workspace_id: entry.workspace_id,
            region: self.region.home_region(),
        };
        let mut client = self.client();
        let mut tx = begin_drive_tx(&mut client, Some(&scope))?;
        Self::lock_workspace_if_present_tx(&mut tx, &scope)?;
        let revoke_at = i64::try_from(floor.max(entry.min_generation))
            .map_err(|_| BlobDenyReason::AuthorityUnavailable)?;
        let changed = Self::revoke_row_tx(&mut tx, entry, revoke_at)?;
        if changed {
            Self::append_audit_tx(
                &mut tx,
                &AuditRecord {
                    scope: &scope,
                    doc_id: entry.doc_id,
                    actor_id,
                    event: "drive.epoch_reconcile",
                    generation: entry.min_generation,
                    epoch: next_epoch,
                    now,
                },
            )?;
        }
        tx.commit()
            .map_err(|_| BlobDenyReason::AuthorityUnavailable)
    }

    /// Revoke the access row an entry names at `revoke_at`. A live row, or one already
    /// revoked at a lower generation (raised so the projection cannot lift it at the
    /// current epoch), is a change.
    fn revoke_row_tx(
        tx: &mut Transaction<'_>,
        entry: &RevocationLedgerEntry,
        revoke_at: i64,
    ) -> Result<bool, BlobDenyReason> {
        let revoked = tx
            .execute(
                "UPDATE drive_access_grants \
                 SET revoked = true, generation = GREATEST(generation, $5), updated_at = now() \
                 WHERE tenant_id = $1 AND workspace_id = $2 AND doc_id = $3 AND subject_id = $4 \
                   AND (NOT revoked OR generation < $5)",
                &[
                    &entry.tenant_id.0,
                    &entry.workspace_id.0,
                    &entry.doc_id.0,
                    &entry.subject_id,
                    &revoke_at,
                ],
            )
            .map_err(|_| BlobDenyReason::AuthorityUnavailable)?;
        Ok(revoked > 0)
    }

    /// Reconcile the ledger entries of one workspace against the Drive ACL: make every
    /// ledgered change again that the restored database does not have, so the restored
    /// state itself is right and no later, unrelated change can bring access back.
    ///
    /// Whether the database has a change is read from `drive_ledger_applied`, which the
    /// change's own transaction wrote: an entry whose id is missing there is applied and
    /// recorded, any other is skipped. Epochs decide nothing here. Entries are applied in
    /// the order they were made.
    ///
    /// 1. A workspace with an entry to apply is fenced (`reconcile_pending`) if it is not
    ///    yet, in a transaction of its own, so nothing decides on the half-corrected state
    ///    and an attempt that stops partway is taken up again.
    /// 2. Identity entries (a member, group or membership removed, a member deactivated,
    ///    made a guest or given an earlier end date) and a lowered organization ceiling
    ///    run first, through the `maktab_drive_admin` connection, in one
    ///    transaction that records them applied, and which of them still owe an audit
    ///    record. With none left to apply, no admin connection is needed.
    /// 3. One `maktab_drive_app` transaction then removes or lowers ACL entries, restricts
    ///    boundaries, moves items to the folder they were moved to, puts items back in the
    ///    Trash, leaves permanently deleted ones there for their owner alone, gives transferred items back to their new owner and revokes links:
    ///    every `share:` link revoked or blob-side revoked, and every link narrowed or
    ///    rotated that the database does not have. In a fenced workspace it also cancels
    ///    every pending invitation and ownership transfer: the restored one may have been
    ///    used, and the access it gave removed, since the backup, and the ledger does not
    ///    say which. Owners can send them again. It lifts the fence (seen by others only
    ///    when it commits) in the statement that raises the workspace epoch past every
    ///    decision made on the restored state and to at least the highest generation of
    ///    the workspace's entries, revokes the access rows of the entries applied now at
    ///    that epoch, and writes one `drive.epoch_reconcile` record per entry that changed
    ///    something, in this attempt or an earlier one, last (lock order of
    ///    `append_audit_tx`).
    ///
    /// A workspace the restored database does not have has nothing to undo: it is logged
    /// and skipped.
    fn reconcile_workspace(
        &self,
        acl: &AclProjection,
        entries: &[&RevocationLedgerEntry],
        actor_id: ActorId,
        next_epoch: u64,
        now: UnixTime,
    ) -> Result<(), BlobDenyReason> {
        let Some(first) = entries.first() else {
            return Ok(());
        };
        let scope = RlsScope {
            tenant_id: first.tenant_id,
            workspace_id: first.workspace_id,
            region: self.region.home_region(),
        };
        let drive_scope = DriveScope {
            tenant_id: scope.tenant_id,
            workspace_id: scope.workspace_id,
            region: scope.region,
        };
        let floor = entries
            .iter()
            .map(|entry| entry.min_generation)
            .max()
            .unwrap_or(0);
        let floor = i64::try_from(floor).map_err(|_| BlobDenyReason::AuthorityUnavailable)?;
        let ids: Vec<Uuid> = entries.iter().map(|entry| entry.entry_id).collect();
        let unavailable = |_| BlobDenyReason::AuthorityUnavailable;
        let missing = || {
            tracing::warn!(
                name: "drive.blob_reconcile_missing_workspace",
                region = self.region.as_str(),
                tenant_id = %scope.tenant_id.0,
                workspace_id = %scope.workspace_id.0,
                "revocation ledger names a workspace this database does not have; nothing to undo"
            );
        };
        let applied = {
            let mut client = self.client();
            let mut tx = PgDriveTx::begin(&mut client, &acl.login, drive_scope, false)
                .map_err(unavailable)?;
            let Some((_, pending)) = Self::lock_workspace_state_tx(tx.raw(), &scope)? else {
                missing();
                return tx.commit().map_err(unavailable);
            };
            let applied = Self::applied_entries_tx(tx.raw(), &scope, &ids)?;
            if !pending && ids.iter().any(|id| !applied.contains(id)) {
                Self::fence_workspace_tx(tx.raw(), &scope)?;
            }
            tx.commit().map_err(unavailable)?;
            applied
        };

        let is_identity =
            |entry: &RevocationLedgerEntry| entry.acl.is_some_and(AclRevocation::is_identity);
        if entries
            .iter()
            .any(|entry| is_identity(entry) && !applied.contains(&entry.entry_id))
        {
            let admin = self
                .admin
                .as_ref()
                .ok_or(BlobDenyReason::AuthorityUnavailable)?;
            let mut guard = admin.lock().unwrap_or_else(|p| p.into_inner());
            let (client, login) = &mut *guard;
            let mut tx =
                PgDriveTx::begin(client, login, drive_scope, false).map_err(unavailable)?;
            Self::lock_workspace_tx(tx.raw(), &scope)?;
            let mut applied = Self::applied_entries_tx(tx.raw(), &scope, &ids)?;
            for entry in entries {
                let Some(revocation) = entry.acl.filter(|acl| acl.is_identity()) else {
                    continue;
                };
                if !applied.insert(entry.entry_id) {
                    continue;
                }
                let redone = redo_identity(&mut tx.scoped(), revocation).map_err(unavailable)?;
                Self::record_applied_tx(tx.raw(), &scope, entry.entry_id, redone)?;
            }
            tx.commit().map_err(unavailable)?;
        }

        let mut client = self.client();
        let mut tx =
            PgDriveTx::begin(&mut client, &acl.login, drive_scope, false).map_err(unavailable)?;
        let Some((restored, pending)) = Self::lock_workspace_state_tx(tx.raw(), &scope)? else {
            missing();
            return tx.commit().map_err(unavailable);
        };
        let mut applied = Self::applied_entries_tx(tx.raw(), &scope, &ids)?;
        // Corrections of the identity step, of this attempt or one that stopped after it.
        let mut owed = Self::audit_owed_tx(tx.raw(), &scope)?;
        let mut changed: Vec<bool> = entries
            .iter()
            .map(|entry| owed.remove(&entry.entry_id))
            .collect();
        // Entries applied here: their access rows are revoked below. An identity entry
        // names no document, so it has no row.
        let mut applied_now = vec![false; entries.len()];
        for (index, entry) in entries.iter().enumerate() {
            let new = applied.insert(entry.entry_id);
            if new && !pending {
                // The fence of step 1 is gone while an entry is not applied: another
                // reconcile ran with an older ledger. The next attempt fences again.
                return Err(BlobDenyReason::AuthorityUnavailable);
            }
            if let Some(revocation) = entry.acl.filter(|acl| !acl.is_identity()) {
                if new {
                    for revocation in expand(entry, revocation) {
                        changed[index] |=
                            redo_acl(&mut tx.scoped(), revocation, now).map_err(unavailable)?;
                    }
                    if let AclRevocation::SharingStopped { item_id } = revocation {
                        changed[index] |= crate::drive::sharing::revoke_sharing(tx.raw(), item_id)
                            .map_err(|_| BlobDenyReason::AuthorityUnavailable)?;
                    }
                    changed[index] |= Self::redo_counter_tx(tx.raw(), &scope, revocation)?;
                }
            }
            let link = match entry.acl {
                Some(AclRevocation::LinkRevoked { link, .. }) => Some(link.0),
                Some(AclRevocation::LinkChanged { link, .. }) if new => Some(link.0),
                Some(_) => None,
                None => link_of_subject(&entry.subject_id),
            };
            if let Some(revocation @ AclRevocation::Purged { .. }) = entry.acl.filter(|_| new) {
                for purged in expand(entry, revocation) {
                    let Some(item_id) = purged.item() else {
                        continue;
                    };
                    for link in Self::links_of_item_tx(tx.raw(), &scope, item_id)? {
                        changed[index] |=
                            Self::revoke_link_tx(tx.raw(), &scope, link, now, !pending)?;
                    }
                }
            }
            if let Some(link) = link {
                changed[index] |= Self::revoke_link_tx(tx.raw(), &scope, link, now, !pending)?;
            }
            if new {
                Self::record_applied_tx(tx.raw(), &scope, entry.entry_id, false)?;
                applied_now[index] = true;
            }
        }
        let epoch = if pending {
            let invites = tx
                .scoped()
                .backend()
                .invites_cancel_pending(drive_scope, now)
                .map_err(unavailable)?;
            let transfers = tx
                .scoped()
                .backend()
                .transfers_delete_all(drive_scope)
                .map_err(unavailable)?;
            if invites > 0 || transfers > 0 {
                tracing::warn!(
                    name: "drive.restore_offers_cancelled",
                    region = self.region.as_str(),
                    tenant_id = %scope.tenant_id.0,
                    workspace_id = %scope.workspace_id.0,
                    invites = invites,
                    transfers = transfers,
                    "pending invitations and ownership transfers cancelled after a restore; \
                     their owners can send them again"
                );
            }
            // A one-time code used, or guessed at, after the backup is open again in the
            // restored database, and so is a link session ended after it: every visitor
            // opens the link again.
            let (challenges, sessions) = tx
                .scoped()
                .backend()
                .link_visits_end_all(drive_scope, now)
                .map_err(unavailable)?;
            if challenges > 0 || sessions > 0 {
                tracing::warn!(
                    name: "drive.restore_link_visits_ended",
                    region = self.region.as_str(),
                    tenant_id = %scope.tenant_id.0,
                    workspace_id = %scope.workspace_id.0,
                    challenges = challenges,
                    sessions = sessions,
                    "one-time codes and link sessions ended after a restore; visitors open \
                     the link again"
                );
            }
            // Any decision cached or granted on the restored state must not outlive this
            // transaction, so the epoch always moves.
            let epoch = floor.max(restored.saturating_add(1));
            tx.raw()
                .execute(
                    "SELECT drive_reconcile_lift($1, $2, $3, $4)",
                    &[&scope.tenant_id.0, &scope.workspace_id.0, &epoch, &ids],
                )
                .map_err(|_| BlobDenyReason::AuthorityUnavailable)?;
            changed[0] = true;
            epoch
        } else {
            let current: i64 = tx
                .raw()
                .query_one(
                    "SELECT acl_epoch FROM workspaces WHERE tenant_id = $1 AND workspace_id = $2",
                    &[&scope.tenant_id.0, &scope.workspace_id.0],
                )
                .map_err(|_| BlobDenyReason::AuthorityUnavailable)?
                .get(0);
            if floor > current {
                tx.raw()
                    .execute(
                        "UPDATE workspaces SET acl_epoch = $3 \
                          WHERE tenant_id = $1 AND workspace_id = $2",
                        &[&scope.tenant_id.0, &scope.workspace_id.0, &floor],
                    )
                    .map_err(|_| BlobDenyReason::AuthorityUnavailable)?;
                changed[0] = true;
            }
            current.max(floor)
        };
        for (index, entry) in entries.iter().enumerate() {
            let revoked_link = matches!(entry.acl, Some(AclRevocation::LinkRevoked { .. }));
            if applied_now[index] || revoked_link {
                changed[index] |= Self::revoke_row_tx(tx.raw(), entry, epoch)?;
            }
        }
        // Last: the chain's advisory lock comes after every row lock.
        for (index, entry) in entries.iter().enumerate() {
            if !changed[index] {
                continue;
            }
            Self::append_audit_tx(
                tx.raw(),
                &AuditRecord {
                    scope: &scope,
                    doc_id: entry.doc_id,
                    actor_id,
                    event: "drive.epoch_reconcile",
                    generation: entry.min_generation,
                    epoch: next_epoch,
                    now,
                },
            )?;
        }
        tx.commit().map_err(unavailable)
    }

    /// Keep a lockout or a link's daily ceiling that the restored database lost: the
    /// higher count, the later day and the later wait. Nothing for a link the database
    /// does not have. Returns whether anything changed.
    fn redo_counter_tx(
        tx: &mut Transaction<'_>,
        scope: &RlsScope,
        revocation: AclRevocation,
    ) -> Result<bool, BlobDenyReason> {
        let unavailable = |_| BlobDenyReason::AuthorityUnavailable;
        let day = |day: u64| i64::try_from(day).map_err(|_| BlobDenyReason::AuthorityUnavailable);
        let count = |n: u32| i32::try_from(n).map_err(|_| BlobDenyReason::AuthorityUnavailable);
        let changed = match revocation {
            AclRevocation::LinkLockout {
                link,
                source,
                failures,
                day: on,
                day_failures,
                until,
                ..
            } => tx
                .execute(
                    "INSERT INTO link_failures AS f (tenant_id, workspace_id, link_id, \
                        source_mac, failures, day, day_failures, blocked_until) \
                     SELECT $1, $2, $3, $4, $5, $6, $7, to_timestamp($8::float8) \
                      WHERE EXISTS (SELECT 1 FROM share_links l WHERE l.tenant_id = $1 \
                                       AND l.workspace_id = $2 AND l.link_id = $3) \
                     ON CONFLICT (tenant_id, workspace_id, link_id, source_mac) DO UPDATE SET \
                        failures = GREATEST(f.failures, EXCLUDED.failures), \
                        day_failures = CASE WHEN f.day = EXCLUDED.day \
                                            THEN GREATEST(f.day_failures, EXCLUDED.day_failures) \
                                            WHEN f.day > EXCLUDED.day THEN f.day_failures \
                                            ELSE EXCLUDED.day_failures END, \
                        day = GREATEST(f.day, EXCLUDED.day), \
                        blocked_until = GREATEST(f.blocked_until, EXCLUDED.blocked_until) \
                      WHERE f.failures < EXCLUDED.failures OR f.day < EXCLUDED.day \
                         OR (f.day = EXCLUDED.day AND f.day_failures < EXCLUDED.day_failures) \
                         OR f.blocked_until IS NULL OR f.blocked_until < EXCLUDED.blocked_until",
                    &[
                        &scope.tenant_id.0,
                        &scope.workspace_id.0,
                        &link.0,
                        &source.as_bytes().as_slice(),
                        &count(failures)?,
                        &day(on)?,
                        &count(day_failures)?,
                        &(until.secs() as f64),
                    ],
                )
                .map_err(unavailable)?,
            AclRevocation::LinkCeiling {
                link,
                day: on,
                failures,
                ..
            } => tx
                .execute(
                    "INSERT INTO link_pressure AS p \
                        (tenant_id, workspace_id, link_id, day, day_failures, alerted_day) \
                     SELECT $1, $2, $3, $4, $5, $4 \
                      WHERE EXISTS (SELECT 1 FROM share_links l WHERE l.tenant_id = $1 \
                                       AND l.workspace_id = $2 AND l.link_id = $3) \
                     ON CONFLICT (tenant_id, workspace_id, link_id) DO UPDATE SET \
                        day_failures = CASE WHEN p.day = EXCLUDED.day \
                                            THEN GREATEST(p.day_failures, EXCLUDED.day_failures) \
                                            WHEN p.day > EXCLUDED.day THEN p.day_failures \
                                            ELSE EXCLUDED.day_failures END, \
                        day = GREATEST(p.day, EXCLUDED.day), \
                        alerted_day = GREATEST(p.alerted_day, EXCLUDED.alerted_day) \
                      WHERE p.day < EXCLUDED.day \
                         OR (p.day = EXCLUDED.day AND p.day_failures < EXCLUDED.day_failures) \
                         OR p.alerted_day IS NULL OR p.alerted_day < EXCLUDED.alerted_day",
                    &[
                        &scope.tenant_id.0,
                        &scope.workspace_id.0,
                        &link.0,
                        &day(on)?,
                        &count(failures)?,
                    ],
                )
                .map_err(unavailable)?,
            _ => 0,
        };
        Ok(changed > 0)
    }

    /// Lock the workspace row and read its ACL epoch and restore fence; `None` for a
    /// workspace the database does not have.
    fn lock_workspace_state_tx(
        tx: &mut Transaction<'_>,
        scope: &RlsScope,
    ) -> Result<Option<(i64, bool)>, BlobDenyReason> {
        tx.query_opt(
            "SELECT acl_epoch, reconcile_pending FROM workspaces \
              WHERE tenant_id = $1 AND workspace_id = $2 FOR UPDATE",
            &[&scope.tenant_id.0, &scope.workspace_id.0],
        )
        .map(|row| row.map(|row| (row.get(0), row.get(1))))
        .map_err(|_| BlobDenyReason::AuthorityUnavailable)
    }

    /// Set the restore fence of a workspace. Only `drive_reconcile_lift` clears it.
    fn fence_workspace_tx(
        tx: &mut Transaction<'_>,
        scope: &RlsScope,
    ) -> Result<(), BlobDenyReason> {
        tx.execute(
            "SELECT drive_reconcile_fence($1, $2)",
            &[&scope.tenant_id.0, &scope.workspace_id.0],
        )
        .map(|_| ())
        .map_err(|_| BlobDenyReason::AuthorityUnavailable)
    }

    /// The applied entries whose correction has no audit record yet.
    fn audit_owed_tx(
        tx: &mut Transaction<'_>,
        scope: &RlsScope,
    ) -> Result<HashSet<Uuid>, BlobDenyReason> {
        tx.query(
            "SELECT entry_id FROM drive_ledger_applied \
              WHERE tenant_id = $1 AND workspace_id = $2 AND audit_pending",
            &[&scope.tenant_id.0, &scope.workspace_id.0],
        )
        .map(|rows| rows.iter().map(|row| row.get(0)).collect())
        .map_err(|_| BlobDenyReason::AuthorityUnavailable)
    }

    /// The ids among `ids` this database has applied (`drive_ledger_applied`).
    fn applied_entries_tx(
        tx: &mut Transaction<'_>,
        scope: &RlsScope,
        ids: &[Uuid],
    ) -> Result<HashSet<Uuid>, BlobDenyReason> {
        let ids = ids.to_vec();
        tx.query(
            "SELECT entry_id FROM drive_ledger_applied \
              WHERE tenant_id = $1 AND workspace_id = $2 AND entry_id = ANY($3)",
            &[&scope.tenant_id.0, &scope.workspace_id.0, &ids],
        )
        .map(|rows| rows.iter().map(|row| row.get(0)).collect())
        .map_err(|_| BlobDenyReason::AuthorityUnavailable)
    }

    /// Record an entry as applied. `audit_owed`: its correction is committed before the
    /// audit record is written.
    fn record_applied_tx(
        tx: &mut Transaction<'_>,
        scope: &RlsScope,
        entry_id: Uuid,
        audit_owed: bool,
    ) -> Result<(), BlobDenyReason> {
        tx.execute(
            "INSERT INTO drive_ledger_applied \
                (tenant_id, workspace_id, entry_id, audit_pending) \
             VALUES ($1, $2, $3, $4) ON CONFLICT DO NOTHING",
            &[
                &scope.tenant_id.0,
                &scope.workspace_id.0,
                &entry_id,
                &audit_owed,
            ],
        )
        .map(|_| ())
        .map_err(|_| BlobDenyReason::AuthorityUnavailable)
    }

    /// Fence every workspace of this region that `ledger` names and whose database has
    /// not applied all of its entries: the database was restored from before them, or a
    /// change's commit failed after its append. Call it at startup, before serving, with
    /// the region's whole ledger. Returns the number of workspaces fenced.
    ///
    /// While a workspace is fenced (`workspaces.reconcile_pending`) nothing in it is
    /// decided or changed: reads are refused with a retryable error, and the database
    /// refuses every change that moves the ACL epoch. The restore reconcile
    /// ([`DriveStore::reconcile_after_restore`]) lifts the fence.
    pub fn fence_unreconciled_workspaces(
        &self,
        ledger: &[RevocationLedgerEntry],
    ) -> Result<usize, BlobDenyReason> {
        self.fence_workspaces(ledger, true)
    }

    /// Fence every workspace of this region that `ledger` names, applied or not: the
    /// restore and DR path calls it right after restoring the database, before anything
    /// serves from it. See [`Self::fence_unreconciled_workspaces`].
    pub fn mark_reconcile_pending(
        &self,
        ledger: &[RevocationLedgerEntry],
    ) -> Result<usize, BlobDenyReason> {
        self.fence_workspaces(ledger, false)
    }

    fn fence_workspaces(
        &self,
        ledger: &[RevocationLedgerEntry],
        only_unapplied: bool,
    ) -> Result<usize, BlobDenyReason> {
        // Distinct ids: an entry the ledger holds twice is applied once.
        let mut by_workspace: BTreeMap<(Uuid, Uuid), BTreeSet<Uuid>> = BTreeMap::new();
        for entry in ledger.iter().filter(|entry| entry.region == self.region) {
            by_workspace
                .entry((entry.tenant_id.0, entry.workspace_id.0))
                .or_default()
                .insert(entry.entry_id);
        }
        let mut fenced = 0;
        for ((tenant, workspace), ids) in by_workspace {
            let ids: Vec<Uuid> = ids.into_iter().collect();
            let scope = RlsScope {
                tenant_id: TenantId(tenant),
                workspace_id: WorkspaceId(workspace),
                region: self.region.home_region(),
            };
            let mut client = self.client();
            let mut tx = begin_drive_tx(&mut client, Some(&scope))?;
            let Some((_, pending)) = Self::lock_workspace_state_tx(&mut tx, &scope)? else {
                continue;
            };
            let fence = !pending
                && (!only_unapplied
                    || Self::applied_entries_tx(&mut tx, &scope, &ids)?.len() < ids.len());
            if fence {
                Self::fence_workspace_tx(&mut tx, &scope)?;
                tracing::warn!(
                    name: "drive.restore_fence_set",
                    region = self.region.as_str(),
                    tenant_id = %tenant,
                    workspace_id = %workspace,
                    "workspace fenced until the restore reconcile applies the revocation ledger"
                );
                fenced += 1;
            }
            tx.commit()
                .map_err(|_| BlobDenyReason::AuthorityUnavailable)?;
        }
        Ok(fenced)
    }

    fn client(&self) -> MutexGuard<'_, Client> {
        self.client
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn gc_client(&self) -> Result<MutexGuard<'_, Client>, BlobDenyReason> {
        let pool = self
            .gc_client
            .as_ref()
            .ok_or(BlobDenyReason::AuthorityUnavailable)?;
        Ok(pool.lock().unwrap_or_else(|poisoned| poisoned.into_inner()))
    }

    /// Execute [`RESET_ON_RETURN_SQL`] (`DISCARD ALL`) outside any transaction when returning
    /// the connection to a pool.
    pub fn reset_connection(&self) -> Result<(), BlobDenyReason> {
        let mut client = self.client();
        client
            .batch_execute(RESET_ON_RETURN_SQL)
            .map_err(|_| BlobDenyReason::AuthorityUnavailable)
    }

    pub fn ledger(&self) -> &Arc<dyn RevocationLedgerSink> {
        &self.ledger
    }

    pub fn workspace_keys(&self, scope: &RlsScope) -> Result<WorkspaceBlobKeys, BlobDenyReason> {
        WorkspaceBlobKeys::derive_from_regional_root(
            self.region.home_region(),
            scope.tenant_id,
            scope.workspace_id,
            &self.regional_root,
        )
        .map_err(|_| BlobDenyReason::AuthorityUnavailable)
    }

    pub fn add_canary_workspace(&self, workspace_handle: impl Into<String>) {
        self.canary_workspaces
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(workspace_handle.into());
    }

    /// Initialize or update rollout posture for this region (epoch is never lowered).
    pub fn ensure_region_epoch(
        &self,
        mode: RolloutMode,
        issuance_enabled: bool,
    ) -> Result<u64, BlobDenyReason> {
        let mut client = self.client();
        let mut tx = begin_drive_tx(&mut client, None)?;
        let mode_str = rollout_to_str(mode);
        let row = tx
            .query_one(
                "INSERT INTO drive_grant_epochs (region, epoch, rollout_mode, issuance_enabled) \
                 VALUES ($1, 1, $2, $3) \
                 ON CONFLICT (region) DO UPDATE \
                 SET rollout_mode = EXCLUDED.rollout_mode, \
                     issuance_enabled = EXCLUDED.issuance_enabled, \
                     updated_at = now() \
                 RETURNING epoch",
                &[&self.region.as_str(), &mode_str, &issuance_enabled],
            )
            .map_err(|_| BlobDenyReason::AuthorityUnavailable)?;
        let epoch: i64 = row.get(0);
        tx.commit()
            .map_err(|_| BlobDenyReason::AuthorityUnavailable)?;
        Ok(epoch as u64)
    }

    /// Upsert document metadata under forced RLS (requires matching `drive_items` row via FK).
    pub fn upsert_document(&self, doc: &BlobDocumentRow) -> Result<(), BlobDenyReason> {
        let scope = RlsScope {
            tenant_id: doc.tenant_id,
            workspace_id: doc.workspace_id,
            region: doc.home_region,
        };
        let mut client = self.client();
        let mut tx = begin_drive_tx(&mut client, Some(&scope))?;
        let total_bytes = doc.total_bytes as i64;
        let blob_id_bytes = doc.blob_id.as_bytes().as_slice();
        let storage_mac_bytes = doc.storage_mac.as_bytes().as_slice();
        let tile_blob_id = doc
            .watermarked_tile_blob_id
            .as_ref()
            .map(|b| b.as_bytes().as_slice());
        let tile_storage_mac = doc
            .watermarked_tile_storage_mac
            .as_ref()
            .map(|m| m.as_bytes().as_slice());
        let tile_bytes = doc.watermarked_tile_bytes.map(|v| v as i64);
        tx.execute(
            "INSERT INTO drive_blob_authorizations \
             (tenant_id, workspace_id, doc_id, home_region, object_version, blob_id, storage_mac, \
              total_bytes, watermarked_tile_blob_id, watermarked_tile_storage_mac, \
              watermarked_tile_bytes) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11) \
             ON CONFLICT (tenant_id, workspace_id, doc_id) DO UPDATE \
             SET object_version = EXCLUDED.object_version, \
                 blob_id = EXCLUDED.blob_id, \
                 storage_mac = EXCLUDED.storage_mac, \
                 total_bytes = EXCLUDED.total_bytes, \
                 watermarked_tile_blob_id = EXCLUDED.watermarked_tile_blob_id, \
                 watermarked_tile_storage_mac = EXCLUDED.watermarked_tile_storage_mac, \
                 watermarked_tile_bytes = EXCLUDED.watermarked_tile_bytes, \
                 updated_at = now()",
            &[
                &doc.tenant_id.0,
                &doc.workspace_id.0,
                &doc.doc_id.0,
                &doc.home_region.as_str(),
                &doc.object_version,
                &blob_id_bytes,
                &storage_mac_bytes,
                &total_bytes,
                &tile_blob_id,
                &tile_storage_mac,
                &tile_bytes,
            ],
        )
        .map_err(|_| BlobDenyReason::AuthorityUnavailable)?;
        tx.commit()
            .map_err(|_| BlobDenyReason::AuthorityUnavailable)?;
        self.known_scopes
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert((doc.tenant_id, doc.workspace_id));
        Ok(())
    }

    /// Upsert one per-share / per-actor access grant under forced RLS.
    pub fn upsert_access_grant(&self, grant: &AccessGrantRow) -> Result<(), BlobDenyReason> {
        if self.acl.is_some() {
            // The rows are a projection of the Drive ACL: nothing else may write them.
            return Err(BlobDenyReason::AccessDenied);
        }
        let scope = RlsScope {
            tenant_id: grant.tenant_id,
            workspace_id: grant.workspace_id,
            region: self.region.home_region(),
        };
        let mut client = self.client();
        let mut tx = begin_drive_tx(&mut client, Some(&scope))?;
        let role_str = role_to_str(grant.role);
        let gen_i64 = grant.generation as i64;
        let exp_secs = grant.share_expires_at.map(|t| t.secs() as f64);
        tx.execute(
            "INSERT INTO drive_access_grants \
             (tenant_id, workspace_id, doc_id, subject_id, actor_id, role, view_only, \
              generation, revoked, share_expires_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, to_timestamp($10::double precision)) \
             ON CONFLICT (tenant_id, workspace_id, doc_id, subject_id) DO UPDATE \
             SET actor_id = EXCLUDED.actor_id, \
                 role = EXCLUDED.role, \
                 view_only = EXCLUDED.view_only, \
                 generation = EXCLUDED.generation, \
                 revoked = EXCLUDED.revoked, \
                 share_expires_at = EXCLUDED.share_expires_at, \
                 updated_at = now()",
            &[
                &grant.tenant_id.0,
                &grant.workspace_id.0,
                &grant.doc_id.0,
                &grant.subject_id,
                &grant.actor_id.0,
                &role_str,
                &grant.view_only,
                &gen_i64,
                &grant.revoked,
                &exp_secs,
            ],
        )
        .map_err(|_| BlobDenyReason::AuthorityUnavailable)?;
        tx.commit()
            .map_err(|_| BlobDenyReason::AuthorityUnavailable)?;
        self.known_scopes
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert((grant.tenant_id, grant.workspace_id));
        Ok(())
    }

    /// Read one tenant's append-only hash-chained audit trail under forced RLS.
    pub fn tenant_audit_log(
        &self,
        tenant_id: TenantId,
    ) -> Result<Vec<HashChainedAuditEntry>, BlobDenyReason> {
        let mut client = self.client();
        let mut tx = begin_drive_tx(&mut client, None)?;
        let tenant_str = tenant_id.0.to_string();
        tx.execute(
            "SELECT pg_catalog.set_config('maktab.tenant_id', $1, true)",
            &[&tenant_str],
        )
        .map_err(|_| BlobDenyReason::AuthorityUnavailable)?;
        let rows = tx
            .query(
                "SELECT seq, occurred_at, region, tenant_id, workspace_id, doc_id, actor_id, \
                        event_code, generation, epoch, prev_hash, entry_hash \
                 FROM drive_audit_events \
                 WHERE tenant_id = $1 \
                 ORDER BY seq ASC",
                &[&tenant_id.0],
            )
            .map_err(|_| BlobDenyReason::AuthorityUnavailable)?;
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let region_str: String = row.get(2);
            let region = parse_home_region(&region_str)?;
            out.push(HashChainedAuditEntry {
                seq: row.get::<_, i64>(0) as u64,
                timestamp: UnixTime(row.get::<_, i64>(1) as u64),
                region,
                tenant_id: TenantId(row.get(3)),
                workspace_id: WorkspaceId(row.get(4)),
                doc_id: DocumentId(row.get(5)),
                actor_id: ActorId(row.get(6)),
                event: row.get(7),
                generation: row.get::<_, i64>(8) as u64,
                epoch: row.get::<_, i64>(9) as u64,
                prev_hash: row.get(10),
                entry_hash: row.get(11),
            });
        }
        tx.commit()
            .map_err(|_| BlobDenyReason::AuthorityUnavailable)?;
        Ok(out)
    }

    /// Expire uncommitted abandoned staged parts for one explicit RLS scope.
    pub fn expire_abandoned_parts_for_scope(
        &self,
        scope: &RlsScope,
        now: UnixTime,
    ) -> Result<Vec<String>, BlobDenyReason> {
        let mut client = self.client();
        let mut tx = begin_drive_tx(&mut client, Some(scope))?;
        let now_f64 = now.secs() as f64;
        let rows = tx
            .query(
                "DELETE FROM drive_staged_parts \
                 WHERE committed = false \
                   AND expires_at < to_timestamp($1::double precision) \
                 RETURNING storage_key",
                &[&now_f64],
            )
            .map_err(|_| BlobDenyReason::AuthorityUnavailable)?;
        tx.commit()
            .map_err(|_| BlobDenyReason::AuthorityUnavailable)?;
        Ok(rows.into_iter().map(|r| r.get(0)).collect())
    }

    fn read_epoch_state_tx(
        tx: &mut Transaction<'_>,
        region: BlobRegion,
    ) -> Result<(u64, RolloutMode, bool), BlobDenyReason> {
        let Some(row) = tx
            .query_opt(
                "SELECT epoch, rollout_mode, issuance_enabled \
                 FROM drive_grant_epochs WHERE region = $1",
                &[&region.as_str()],
            )
            .map_err(|_| BlobDenyReason::AuthorityUnavailable)?
        else {
            return Err(BlobDenyReason::RolloutClosed);
        };
        let epoch = row.get::<_, i64>(0) as u64;
        let mode_str: String = row.get(1);
        let mode = str_to_rollout(&mode_str)?;
        let enabled: bool = row.get(2);
        Ok((epoch, mode, enabled))
    }

    /// Append one record to the tenant's hash chain.
    ///
    /// Lock order. Every writer takes the locks it needs in this order, and takes no lock
    /// on an existing row once it holds the audit lock:
    /// 1. the workspace row (`workspaces ... FOR UPDATE`),
    /// 2. the Drive item rows, in id order (sharing mutations only),
    /// 3. the share link row,
    /// 4. the `drive_access_grants` row and the document's rows,
    /// 5. the tenant's audit-chain advisory lock (`maktab.drive.audit:<tenant>`), and under
    ///    it the chain's head (`ORDER BY seq DESC LIMIT 1`).
    ///
    /// So the audit record of a change is written last, in the change's transaction.
    pub(crate) fn append_audit_tx(
        tx: &mut Transaction<'_>,
        rec: &AuditRecord<'_>,
    ) -> Result<(), BlobDenyReason> {
        // One writer per tenant chain at a time: the blob gateway and Drive sharing both
        // append here, and two appenders reading the same tail would fork the chain.
        let chain = format!("maktab.drive.audit:{}", rec.scope.tenant_id.0);
        tx.execute(
            "SELECT pg_catalog.pg_advisory_xact_lock(pg_catalog.hashtextextended($1, 0))",
            &[&chain],
        )
        .map_err(|_| BlobDenyReason::AuthorityUnavailable)?;
        let last = tx
            .query_opt(
                "SELECT seq, entry_hash \
                 FROM drive_audit_events \
                 WHERE tenant_id = $1 \
                 ORDER BY seq DESC \
                 LIMIT 1",
                &[&rec.scope.tenant_id.0],
            )
            .map_err(|_| BlobDenyReason::AuthorityUnavailable)?;
        let (seq, prev_hash) = match last {
            Some(row) => ((row.get::<_, i64>(0) as u64) + 1, row.get::<_, String>(1)),
            None => (1, String::from(GENESIS_AUDIT_HASH)),
        };
        let mut entry = HashChainedAuditEntry {
            seq,
            timestamp: rec.now,
            region: rec.scope.region,
            tenant_id: rec.scope.tenant_id,
            workspace_id: rec.scope.workspace_id,
            doc_id: rec.doc_id,
            actor_id: rec.actor_id,
            event: rec.event.to_owned(),
            generation: rec.generation,
            epoch: rec.epoch,
            prev_hash,
            entry_hash: String::new(),
        };
        entry.entry_hash = compute_audit_hash(&entry);
        let seq_i64 = entry.seq as i64;
        let ts_i64 = rec.now.secs() as i64;
        let gen_i64 = rec.generation as i64;
        let epoch_i64 = rec.epoch as i64;
        tx.execute(
            "INSERT INTO drive_audit_events \
             (tenant_id, seq, occurred_at, region, workspace_id, doc_id, actor_id, \
              event_code, generation, epoch, prev_hash, entry_hash) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)",
            &[
                &entry.tenant_id.0,
                &seq_i64,
                &ts_i64,
                &entry.region.as_str(),
                &entry.workspace_id.0,
                &entry.doc_id.0,
                &entry.actor_id.0,
                &entry.event,
                &gen_i64,
                &epoch_i64,
                &entry.prev_hash,
                &entry.entry_hash,
            ],
        )
        .map_err(|_| BlobDenyReason::AuthorityUnavailable)?;
        Ok(())
    }

    fn consume_nonce_tx(
        tx: &mut Transaction<'_>,
        region: BlobRegion,
        kind: &str,
        nonce_id: &str,
        expires_at: UnixTime,
    ) -> Result<(), BlobDenyReason> {
        let exp_f64 = expires_at.secs() as f64;
        let inserted = tx
            .query_opt(
                "INSERT INTO drive_blob_nonces (region, nonce_kind, nonce_id, expires_at) \
                 VALUES ($1, $2, $3, to_timestamp($4::double precision)) \
                 ON CONFLICT DO NOTHING \
                 RETURNING nonce_id",
                &[&region.as_str(), &kind, &nonce_id, &exp_f64],
            )
            .map_err(|_| BlobDenyReason::AuthorityUnavailable)?;
        if inserted.is_none() {
            return Err(BlobDenyReason::ReplayedNonce);
        }
        Ok(())
    }
}

impl DriveStore for PgDriveStore {
    fn grant_epoch(&self) -> Result<u64, BlobDenyReason> {
        let mut client = self.client();
        let mut tx = begin_drive_tx(&mut client, None)?;
        let Some(row) = tx
            .query_opt(
                "SELECT epoch FROM drive_grant_epochs WHERE region = $1",
                &[&self.region.as_str()],
            )
            .map_err(|_| BlobDenyReason::AuthorityUnavailable)?
        else {
            return Err(BlobDenyReason::AuthorityUnavailable);
        };
        let epoch = row.get::<_, i64>(0);
        tx.commit()
            .map_err(|_| BlobDenyReason::AuthorityUnavailable)?;
        u64::try_from(epoch).map_err(|_| BlobDenyReason::AuthorityUnavailable)
    }

    fn rollout_mode(&self) -> Result<RolloutMode, BlobDenyReason> {
        let mut client = self.client();
        let mut tx = begin_drive_tx(&mut client, None)?;
        let row = tx
            .query_opt(
                "SELECT rollout_mode FROM drive_grant_epochs WHERE region = $1",
                &[&self.region.as_str()],
            )
            .map_err(|_| BlobDenyReason::AuthorityUnavailable)?;
        let out = match row {
            Some(r) => str_to_rollout(&r.get::<_, String>(0))?,
            None => RolloutMode::DenyFirst,
        };
        tx.commit()
            .map_err(|_| BlobDenyReason::AuthorityUnavailable)?;
        Ok(out)
    }

    fn issuance_enabled(&self) -> Result<bool, BlobDenyReason> {
        let mut client = self.client();
        let mut tx = begin_drive_tx(&mut client, None)?;
        let row = tx
            .query_opt(
                "SELECT issuance_enabled FROM drive_grant_epochs WHERE region = $1",
                &[&self.region.as_str()],
            )
            .map_err(|_| BlobDenyReason::AuthorityUnavailable)?;
        let out = row.is_some_and(|r| r.get::<_, bool>(0));
        tx.commit()
            .map_err(|_| BlobDenyReason::AuthorityUnavailable)?;
        Ok(out)
    }

    fn acl_authoritative(&self) -> bool {
        self.acl.is_some()
    }

    fn is_canary_workspace(&self, workspace_handle: &str) -> bool {
        self.canary_workspaces
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .contains(workspace_handle)
    }

    fn accepts_direct_upload(
        &self,
        scope: &RlsScope,
        doc_id: DocumentId,
    ) -> Result<bool, BlobDenyReason> {
        if scope.region != self.region.home_region() {
            return Err(BlobDenyReason::ResidencyViolation);
        }
        let mut client = self.client();
        let mut tx = begin_drive_tx(&mut client, Some(scope))?;
        let vault = tx
            .query_opt(
                "SELECT encryption_mode = 'vault' FROM drive_items \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND item_id = $3",
                &[&scope.tenant_id.0, &scope.workspace_id.0, &doc_id.0],
            )
            .map_err(|_| BlobDenyReason::AuthorityUnavailable)?
            .is_some_and(|row| row.get::<_, bool>(0));
        tx.commit()
            .map_err(|_| BlobDenyReason::AuthorityUnavailable)?;
        Ok(vault)
    }

    fn read_document_and_grant_rls(
        &self,
        scope: &RlsScope,
        doc_id: DocumentId,
        subject_id: &str,
    ) -> Result<Option<(BlobDocumentRow, AccessGrantRow)>, BlobDenyReason> {
        if scope.region != self.region.home_region() {
            return Err(BlobDenyReason::ResidencyViolation);
        }
        // The Drive ACL decides. The row read below is what it just wrote.
        if !self.project_access(scope, doc_id, subject_id)? {
            return Ok(None);
        }
        let mut client = self.client();
        let mut tx = begin_drive_tx(&mut client, Some(scope))?;
        let Some(doc_row) = tx
            .query_opt(
                "SELECT object_version, home_region, blob_id, storage_mac, total_bytes, \
                        watermarked_tile_blob_id, watermarked_tile_storage_mac, \
                        watermarked_tile_bytes \
                 FROM drive_blob_authorizations \
                 WHERE tenant_id = $1 AND workspace_id = $2 AND doc_id = $3 \
                   AND public.drive_blob_servable(tenant_id, workspace_id, doc_id, blob_id, \
                                                  storage_mac, watermarked_tile_blob_id, \
                                                  watermarked_tile_storage_mac)",
                &[&scope.tenant_id.0, &scope.workspace_id.0, &doc_id.0],
            )
            .map_err(|_| BlobDenyReason::AuthorityUnavailable)?
        else {
            return Ok(None);
        };
        let Some(grant_row) = tx
            .query_opt(
                "SELECT actor_id, role, view_only, generation, revoked, \
                        EXTRACT(EPOCH FROM share_expires_at)::bigint \
                 FROM drive_access_grants \
                 WHERE tenant_id = $1 AND workspace_id = $2 AND doc_id = $3 AND subject_id = $4",
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &doc_id.0,
                    &subject_id,
                ],
            )
            .map_err(|_| BlobDenyReason::AuthorityUnavailable)?
        else {
            return Ok(None);
        };
        tx.commit()
            .map_err(|_| BlobDenyReason::AuthorityUnavailable)?;

        let home_str: String = doc_row.get(1);
        let blob_id = parse_blob_id(doc_row.get(2))?;
        let storage_mac = parse_storage_mac(doc_row.get(3))?;
        let tile_blob_id = doc_row
            .get::<_, Option<Vec<u8>>>(5)
            .map(parse_blob_id)
            .transpose()?;
        let tile_storage_mac = doc_row
            .get::<_, Option<Vec<u8>>>(6)
            .map(parse_storage_mac)
            .transpose()?;
        let doc = BlobDocumentRow {
            tenant_id: scope.tenant_id,
            workspace_id: scope.workspace_id,
            doc_id,
            object_version: doc_row.get(0),
            home_region: parse_home_region(&home_str)?,
            blob_id,
            storage_mac,
            total_bytes: doc_row.get::<_, i64>(4) as u64,
            watermarked_tile_blob_id: tile_blob_id,
            watermarked_tile_storage_mac: tile_storage_mac,
            watermarked_tile_bytes: doc_row.get::<_, Option<i64>>(7).map(|v| v as u64),
        };
        let role_str: String = grant_row.get(1);
        let grant = AccessGrantRow {
            tenant_id: scope.tenant_id,
            workspace_id: scope.workspace_id,
            doc_id,
            subject_id: subject_id.to_owned(),
            actor_id: ActorId(grant_row.get(0)),
            role: str_to_role(&role_str)?,
            view_only: grant_row.get(2),
            generation: grant_row.get::<_, i64>(3) as u64,
            revoked: grant_row.get(4),
            share_expires_at: grant_row
                .get::<_, Option<i64>>(5)
                .map(|secs| UnixTime(secs as u64)),
        };
        Ok(Some((doc, grant)))
    }

    fn register_issued_grant(
        &self,
        grant_jti: String,
        binding: IssuedGrantBinding,
    ) -> Result<(), BlobDenyReason> {
        let mut client = self.client();
        let mut tx = begin_drive_tx(&mut client, Some(&binding.scope))?;
        let part_idx = binding.staged_part_index.map(|i| i as i32);
        let exp_f64 = binding.expires_at.secs() as f64;
        tx.execute(
            "INSERT INTO drive_issued_grants \
             (grant_jti, region, tenant_id, workspace_id, doc_id, subject_id, actor_id, \
              upload_id, staged_part_index, target_version, expires_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, to_timestamp($11::double precision))",
            &[
                &grant_jti,
                &self.region.as_str(),
                &binding.scope.tenant_id.0,
                &binding.scope.workspace_id.0,
                &binding.doc_id.0,
                &binding.subject_id,
                &binding.actor_id.0,
                &binding.upload_id,
                &part_idx,
                &binding.target_version,
                &exp_f64,
            ],
        )
        .map_err(|_| BlobDenyReason::AuthorityUnavailable)?;
        tx.commit()
            .map_err(|_| BlobDenyReason::AuthorityUnavailable)?;
        Ok(())
    }

    fn register_staged_part(&self, part: StagedPartRecord) -> Result<(), BlobDenyReason> {
        let scope = RlsScope {
            tenant_id: part.tenant_id,
            workspace_id: part.workspace_id,
            region: self.region.home_region(),
        };
        let mut client = self.client();
        let mut tx = begin_drive_tx(&mut client, Some(&scope))?;
        let part_index = part.part_index as i32;
        let range_start = part.range.start as i64;
        let range_end = part.range.end_inclusive as i64;
        let size_bytes = part.size_bytes as i64;
        let exp_f64 = part.expires_at.secs() as f64;
        tx.execute(
            "INSERT INTO drive_staged_parts \
             (tenant_id, workspace_id, upload_id, doc_id, target_version, part_index, \
              range_start, range_end, storage_key, expected_sha256, size_bytes, uploaded, \
              committed, expires_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, to_timestamp($14::double precision)) \
             ON CONFLICT (tenant_id, workspace_id, upload_id, part_index) DO UPDATE \
             SET storage_key = EXCLUDED.storage_key, \
                 expected_sha256 = EXCLUDED.expected_sha256, \
                 size_bytes = EXCLUDED.size_bytes, \
                 uploaded = EXCLUDED.uploaded, \
                 committed = EXCLUDED.committed, \
                 expires_at = EXCLUDED.expires_at",
            &[
                &part.tenant_id.0,
                &part.workspace_id.0,
                &part.upload_id,
                &part.doc_id.0,
                &part.target_version,
                &part_index,
                &range_start,
                &range_end,
                &part.storage_key,
                &part.expected_sha256,
                &size_bytes,
                &part.uploaded,
                &part.committed,
                &exp_f64,
            ],
        )
        .map_err(|_| BlobDenyReason::AuthorityUnavailable)?;
        tx.commit()
            .map_err(|_| BlobDenyReason::AuthorityUnavailable)?;
        self.known_scopes
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert((part.tenant_id, part.workspace_id));
        Ok(())
    }

    fn derive_staged_part_key(
        &self,
        scope: &RlsScope,
        upload_id: &str,
        part_index: u32,
        nonce: &[u8; 16],
    ) -> Result<String, BlobDenyReason> {
        let ws_keys = self.workspace_keys(scope)?;
        crypto_derive_staged_part_key(&ws_keys, self.region, upload_id, part_index, nonce)
            .map_err(|_| BlobDenyReason::AuthorityUnavailable)
    }

    fn authorize_locked(
        &self,
        params: &LockedAuthorizeParams<'_>,
    ) -> Result<LockedAuthorizeDecision, BlobDenyReason> {
        if params.region != self.region {
            return Err(BlobDenyReason::WrongRegion);
        }
        let mut client = self.client();
        let mut tx = begin_drive_tx(&mut client, None)?;

        let (current_epoch, rollout, _) = Self::read_epoch_state_tx(&mut tx, self.region)?;
        match rollout {
            RolloutMode::DenyFirst => return Err(BlobDenyReason::RolloutClosed),
            RolloutMode::Canary => {
                if !self.is_canary_workspace(params.workspace_handle) {
                    return Err(BlobDenyReason::RolloutClosed);
                }
            }
            RolloutMode::Enabled => {}
        }
        if params.epoch != current_epoch {
            return Err(BlobDenyReason::EpochMismatch);
        }

        // Pre-auth narrow SECURITY DEFINER lookup maps `grant_jti` -> RLS scope.
        let Some(issued) = tx
            .query_opt(
                "SELECT tenant_id, workspace_id, doc_id, subject_id, actor_id, \
                        upload_id, staged_part_index, target_version \
                 FROM drive_lookup_issued_grant($1, $2)",
                &[&self.region.as_str(), &params.grant_jti],
            )
            .map_err(|_| BlobDenyReason::AuthorityUnavailable)?
        else {
            return Err(BlobDenyReason::InvalidGrant);
        };

        let scope = RlsScope {
            tenant_id: TenantId(issued.get(0)),
            workspace_id: WorkspaceId(issued.get(1)),
            region: self.region.home_region(),
        };
        let doc_id = DocumentId(issued.get(2));
        let subject_id: String = issued.get(3);
        let actor_id = ActorId(issued.get(4));
        let upload_id: Option<String> = issued.get(5);
        let staged_part_index: Option<i32> = issued.get(6);
        let target_version: Option<String> = issued.get(7);

        if subject_id != params.subject_id {
            return Err(BlobDenyReason::AccessDenied);
        }

        // Bind transaction-local forced RLS BEFORE reading any tenant/workspace tables!
        set_rls_scope(&mut tx, &scope)?;

        // Lock per-share access grant row (`SELECT ... FOR UPDATE`) and document row.
        let Some(access_row) = tx
            .query_opt(
                "SELECT actor_id, role, view_only, generation, revoked, \
                        EXTRACT(EPOCH FROM share_expires_at)::bigint \
                 FROM drive_access_grants \
                 WHERE tenant_id = $1 AND workspace_id = $2 AND doc_id = $3 AND subject_id = $4 \
                 FOR UPDATE",
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &doc_id.0,
                    &subject_id,
                ],
            )
            .map_err(|_| BlobDenyReason::AuthorityUnavailable)?
        else {
            return Err(BlobDenyReason::AccessDenied);
        };

        let Some(doc_row) = tx
            .query_opt(
                "SELECT d.object_version, d.home_region, d.storage_mac, d.total_bytes, \
                        d.watermarked_tile_storage_mac, d.watermarked_tile_bytes, \
                        public.drive_blob_servable(d.tenant_id, d.workspace_id, d.doc_id, \
                                                   d.blob_id, d.storage_mac, \
                                                   d.watermarked_tile_blob_id, \
                                                   d.watermarked_tile_storage_mac), \
                        (SELECT i.encryption_mode = 'vault' \
                           FROM drive_items i \
                          WHERE i.tenant_id = d.tenant_id AND i.workspace_id = d.workspace_id \
                            AND i.item_id = d.doc_id) \
                 FROM drive_blob_authorizations d \
                 WHERE d.tenant_id = $1 AND d.workspace_id = $2 AND d.doc_id = $3 \
                 FOR UPDATE OF d",
                &[&scope.tenant_id.0, &scope.workspace_id.0, &doc_id.0],
            )
            .map_err(|_| BlobDenyReason::AuthorityUnavailable)?
        else {
            return Err(BlobDenyReason::AccessDenied);
        };

        let row_actor = ActorId(access_row.get(0));
        let role = str_to_role(&access_row.get::<_, String>(1))?;
        let view_only: bool = access_row.get(2);
        let generation = access_row.get::<_, i64>(3) as u64;
        let revoked: bool = access_row.get(4);
        let share_expires_at = access_row
            .get::<_, Option<i64>>(5)
            .map(|secs| UnixTime(secs as u64));

        let object_version: String = doc_row.get(0);
        let home_region = parse_home_region(&doc_row.get::<_, String>(1))?;
        let storage_mac = parse_storage_mac(doc_row.get(2))?;
        let total_bytes = doc_row.get::<_, i64>(3) as u64;
        let tile_storage_mac = doc_row
            .get::<_, Option<Vec<u8>>>(4)
            .map(parse_storage_mac)
            .transpose()?;
        let tile_bytes = doc_row.get::<_, Option<i64>>(5).map(|v| v as u64);
        let servable: bool = doc_row.get(6);
        let direct_upload = doc_row.get::<_, Option<bool>>(7).unwrap_or(false);
        // A Standard item is read only from the original of a committed version that left
        // quarantine, and is written only through quarantine: the gateway's own upload
        // path is for Vault ciphertext, which the client sealed and nobody can scan.
        let allowed = match params.method {
            BlobMethod::Get | BlobMethod::Head => servable,
            BlobMethod::PutPart | BlobMethod::FinalizeUpload => direct_upload,
        };
        if !allowed {
            return Err(BlobDenyReason::AccessDenied);
        }

        if row_actor != actor_id
            || home_region != self.region.home_region()
            || workspace_handle_for(scope.workspace_id) != params.workspace_handle
        {
            return Err(BlobDenyReason::AccessDenied);
        }
        if revoked || share_expires_at.is_some_and(|exp| params.now.secs() > exp.secs()) {
            return Err(BlobDenyReason::Revoked);
        }
        // The grant holds only while the workspace ACL epoch it was issued at stands:
        // revoking an ACL entry, a membership or a share link raises it.
        let acl_epoch = match self.acl {
            Some(_) => Self::acl_epoch_tx(&mut tx, &scope)?,
            None => None,
        };
        let stale = generation != params.generation
            || (self.acl.is_some() && acl_epoch != Some(generation));
        if stale {
            drop(tx);
            drop(client);
            return Err(self.stale_grant(&scope, doc_id, &subject_id, acl_epoch));
        }
        if !params
            .representation
            .is_allowed_for(role, view_only, params.method)
        {
            return Err(
                if params.representation == BlobRepresentation::CiphertextChunk {
                    BlobDenyReason::ViewerSourceForbidden
                } else {
                    BlobDenyReason::AccessDenied
                },
            );
        }

        // Atomic single-use nonce consumption (`INSERT ... ON CONFLICT DO NOTHING`).
        Self::consume_nonce_tx(
            &mut tx,
            self.region,
            "proof",
            params.proof_jti,
            params.grant_expires_at,
        )?;
        Self::consume_nonce_tx(
            &mut tx,
            self.region,
            "grant",
            params.grant_jti,
            params.grant_expires_at,
        )?;

        let decision = match params.method {
            BlobMethod::Get | BlobMethod::Head => {
                if object_version != params.object_version {
                    return Err(BlobDenyReason::VersionMismatch);
                }
                let (mac, bytes) = match params.representation {
                    BlobRepresentation::CiphertextChunk => (storage_mac, total_bytes),
                    BlobRepresentation::WatermarkedTile => (
                        tile_storage_mac.ok_or(BlobDenyReason::AccessDenied)?,
                        tile_bytes.ok_or(BlobDenyReason::AccessDenied)?,
                    ),
                    BlobRepresentation::StagedPart => return Err(BlobDenyReason::AccessDenied),
                };
                if bytes == 0
                    || bytes > MAX_BLOB_OBJECT_BYTES
                    || params.range.end_inclusive >= bytes
                {
                    return Err(BlobDenyReason::RangeMismatch);
                }
                let storage_key = workspace_blob_object_key(scope.workspace_id, &mac);
                LockedAuthorizeDecision {
                    scope,
                    doc_id,
                    actor_id,
                    storage_key,
                    staged_storage_keys: None,
                    total_bytes: bytes,
                    expected_sha256: None,
                    chunk_sha256: None,
                    finalize_expires_at: None,
                    max_bytes: params.range.len(),
                }
            }
            BlobMethod::PutPart => {
                let up_id = upload_id.as_deref().ok_or(BlobDenyReason::InvalidGrant)?;
                let part_idx = staged_part_index.ok_or(BlobDenyReason::InvalidGrant)?;
                if part_idx < 0
                    || (part_idx as u32) >= MAX_STAGED_PARTS
                    || params.range.end_inclusive >= MAX_BLOB_OBJECT_BYTES
                {
                    return Err(BlobDenyReason::OversizedBody);
                }
                let Some(part_row) = tx
                    .query_opt(
                        "SELECT doc_id, target_version, range_start, range_end, storage_key, \
                                expected_sha256, size_bytes, committed, \
                                EXTRACT(EPOCH FROM expires_at)::bigint \
                         FROM drive_staged_parts \
                         WHERE tenant_id = $1 AND workspace_id = $2 \
                           AND upload_id = $3 AND part_index = $4 \
                         FOR UPDATE",
                        &[&scope.tenant_id.0, &scope.workspace_id.0, &up_id, &part_idx],
                    )
                    .map_err(|_| BlobDenyReason::AuthorityUnavailable)?
                else {
                    return Err(BlobDenyReason::InvalidGrant);
                };
                let p_doc = DocumentId(part_row.get(0));
                let p_ver: String = part_row.get(1);
                let p_range = ByteInterval::new(
                    part_row.get::<_, i64>(2) as u64,
                    part_row.get::<_, i64>(3) as u64,
                )?;
                let storage_key: String = part_row.get(4);
                let expected_sha: String = part_row.get(5);
                let size_bytes = part_row.get::<_, i64>(6) as u64;
                let committed: bool = part_row.get(7);
                let expires_at = UnixTime(part_row.get::<_, i64>(8) as u64);

                if p_doc != doc_id || p_ver != params.object_version {
                    return Err(BlobDenyReason::VersionMismatch);
                }
                if committed || params.now.secs() > expires_at.secs() {
                    return Err(BlobDenyReason::ExpiredGrant);
                }
                if p_range != params.range {
                    return Err(BlobDenyReason::RangeMismatch);
                }
                if params.expected_sha256 != Some(expected_sha.as_str())
                    || params
                        .content_sha256
                        .is_some_and(|actual| actual != expected_sha)
                {
                    return Err(BlobDenyReason::DigestMismatch);
                }
                tx.execute(
                    "UPDATE drive_staged_parts SET uploaded = true \
                     WHERE tenant_id = $1 AND workspace_id = $2 \
                       AND upload_id = $3 AND part_index = $4",
                    &[&scope.tenant_id.0, &scope.workspace_id.0, &up_id, &part_idx],
                )
                .map_err(|_| BlobDenyReason::AuthorityUnavailable)?;

                LockedAuthorizeDecision {
                    scope,
                    doc_id,
                    actor_id,
                    storage_key,
                    staged_storage_keys: None,
                    total_bytes: size_bytes,
                    expected_sha256: Some(expected_sha),
                    chunk_sha256: None,
                    finalize_expires_at: None,
                    max_bytes: size_bytes,
                }
            }
            BlobMethod::FinalizeUpload => {
                let up_id = upload_id.as_deref().ok_or(BlobDenyReason::InvalidGrant)?;
                let target_ver = target_version
                    .as_deref()
                    .ok_or(BlobDenyReason::InvalidGrant)?;
                if target_ver != params.object_version {
                    return Err(BlobDenyReason::VersionMismatch);
                }
                let requested_parts = params.staged_parts.ok_or(BlobDenyReason::InvalidGrant)?;
                if requested_parts.is_empty() {
                    return Err(BlobDenyReason::InvalidGrant);
                }
                if requested_parts.len() > MAX_STAGED_PARTS as usize {
                    return Err(BlobDenyReason::OversizedBody);
                }

                let mut staged_keys = Vec::with_capacity(requested_parts.len());
                let mut expected_offset: u64 = 0;
                for (idx, part_ref) in requested_parts.iter().enumerate() {
                    if part_ref.part_index >= MAX_STAGED_PARTS {
                        return Err(BlobDenyReason::OversizedBody);
                    }
                    if part_ref.part_index != idx as u32 {
                        return Err(BlobDenyReason::RangeMismatch);
                    }
                    let p_idx = part_ref.part_index as i32;
                    let Some(staged) = tx
                        .query_opt(
                            "SELECT doc_id, target_version, range_start, range_end, storage_key, \
                                    expected_sha256, uploaded, committed, \
                                    EXTRACT(EPOCH FROM expires_at)::bigint \
                             FROM drive_staged_parts \
                             WHERE tenant_id = $1 AND workspace_id = $2 \
                               AND upload_id = $3 AND part_index = $4 \
                             FOR UPDATE",
                            &[&scope.tenant_id.0, &scope.workspace_id.0, &up_id, &p_idx],
                        )
                        .map_err(|_| BlobDenyReason::AuthorityUnavailable)?
                    else {
                        return Err(BlobDenyReason::InvalidGrant);
                    };
                    let s_doc = DocumentId(staged.get(0));
                    let s_ver: String = staged.get(1);
                    let s_range = ByteInterval::new(
                        staged.get::<_, i64>(2) as u64,
                        staged.get::<_, i64>(3) as u64,
                    )?;
                    let s_key: String = staged.get(4);
                    let s_sha: String = staged.get(5);
                    let s_uploaded: bool = staged.get(6);
                    let s_committed: bool = staged.get(7);
                    let s_exp = UnixTime(staged.get::<_, i64>(8) as u64);

                    if s_doc != doc_id || s_ver != target_ver {
                        return Err(BlobDenyReason::VersionMismatch);
                    }
                    if !s_uploaded || s_committed || params.now.secs() > s_exp.secs() {
                        return Err(BlobDenyReason::InvalidGrant);
                    }
                    if s_range != part_ref.range
                        || s_sha != part_ref.sha256
                        || s_range.start != expected_offset
                    {
                        return Err(BlobDenyReason::DigestMismatch);
                    }
                    expected_offset = s_range
                        .end_inclusive
                        .checked_add(1)
                        .ok_or(BlobDenyReason::OversizedBody)?;
                    if expected_offset > MAX_BLOB_OBJECT_BYTES {
                        return Err(BlobDenyReason::OversizedBody);
                    }
                    staged_keys.push(s_key);
                }

                let server_manifest_sha = compute_parts_manifest_sha256(requested_parts);
                if params.expected_sha256 != Some(server_manifest_sha.as_str()) {
                    return Err(BlobDenyReason::DigestMismatch);
                }

                let ws_keys = self.workspace_keys(&scope)?;
                let published_blob_id =
                    ws_keys.compute_blob_id(BlobPurpose::Original, server_manifest_sha.as_bytes());
                let published_storage_mac =
                    ws_keys.compute_storage_mac(server_manifest_sha.as_bytes());
                let published_key = ws_keys.storage_object_key(&published_storage_mac);

                let total_i64 = expected_offset as i64;
                let gen_i64 = generation as i64;
                let epoch_i64 = current_epoch as i64;
                let finalize_expires_at = params
                    .now
                    .plus(pending_finalize_ttl_secs(requested_parts.len()));
                let pending_exp = finalize_expires_at.secs() as f64;
                let created_f64 = params.now.secs() as f64;
                let blob_id_bytes = published_blob_id.as_bytes().as_slice();
                let storage_mac_bytes = published_storage_mac.as_bytes().as_slice();
                // Coordinate with concurrent orphan GC sweeps/confirmations on the same
                // content-derived `(tenant_id, workspace_id, storage_mac)`:
                // 1. Insert the tracking row if absent (`ON CONFLICT DO NOTHING`).
                // 2. Acquire `FOR KEY SHARE` so a concurrent sweep (`FOR UPDATE`) cannot mark
                //    or delete it before our `drive_pending_finalizes` row commits.
                // 3. If a concurrent `drive_confirm_published_object_deleted` deleted the row
                //    between step 1 and step 2, 0 rows return -> re-insert and retry.
                // 4. If `pending_delete_at IS NOT NULL`, an R2 DELETE is already in flight for
                //    this content-derived key -> fail closed with retryable `StorageUnavailable`.
                let mut locked_published = false;
                for _ in 0..4 {
                    tx.execute(
                        "INSERT INTO drive_published_objects \
                         (tenant_id, workspace_id, storage_mac, storage_key, created_at) \
                         VALUES ($1, $2, $3, $4, to_timestamp($5::double precision)) \
                         ON CONFLICT (tenant_id, workspace_id, storage_mac) DO NOTHING",
                        &[
                            &scope.tenant_id.0,
                            &scope.workspace_id.0,
                            &storage_mac_bytes,
                            &published_key,
                            &created_f64,
                        ],
                    )
                    .map_err(|_| BlobDenyReason::AuthorityUnavailable)?;
                    if let Some(pub_row) = tx
                        .query_opt(
                            "SELECT pending_delete_at IS NOT NULL \
                             FROM drive_published_objects \
                             WHERE tenant_id = $1 AND workspace_id = $2 AND storage_mac = $3 \
                             FOR KEY SHARE",
                            &[
                                &scope.tenant_id.0,
                                &scope.workspace_id.0,
                                &storage_mac_bytes,
                            ],
                        )
                        .map_err(|_| BlobDenyReason::AuthorityUnavailable)?
                    {
                        let pending_delete: bool = pub_row.get(0);
                        if pending_delete {
                            return Err(BlobDenyReason::StorageUnavailable);
                        }
                        locked_published = true;
                        break;
                    }
                }
                if !locked_published {
                    return Err(BlobDenyReason::StorageUnavailable);
                }
                tx.execute(
                    "INSERT INTO drive_pending_finalizes \
                     (decision_id, region, tenant_id, workspace_id, doc_id, subject_id, actor_id, \
                      upload_id, target_version, manifest_sha256, blob_id, storage_mac, \
                      published_key, total_bytes, expected_generation, expected_epoch, expires_at) \
                     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, \
                             to_timestamp($17::double precision))",
                    &[
                        &params.decision_id,
                        &self.region.as_str(),
                        &scope.tenant_id.0,
                        &scope.workspace_id.0,
                        &doc_id.0,
                        &subject_id,
                        &actor_id.0,
                        &up_id,
                        &target_ver,
                        &server_manifest_sha,
                        &blob_id_bytes,
                        &storage_mac_bytes,
                        &published_key,
                        &total_i64,
                        &gen_i64,
                        &epoch_i64,
                        &pending_exp,
                    ],
                )
                .map_err(|_| BlobDenyReason::AuthorityUnavailable)?;

                LockedAuthorizeDecision {
                    scope,
                    doc_id,
                    actor_id,
                    storage_key: published_key,
                    staged_storage_keys: Some(staged_keys),
                    total_bytes: expected_offset,
                    expected_sha256: Some(server_manifest_sha),
                    chunk_sha256: None,
                    finalize_expires_at: Some(finalize_expires_at),
                    max_bytes: expected_offset,
                }
            }
        };

        tx.commit()
            .map_err(|_| BlobDenyReason::AuthorityUnavailable)?;
        Ok(decision)
    }

    fn commit_finalize_locked(
        &self,
        params: &LockedCommitParams<'_>,
    ) -> Result<LockedCommitDecision, BlobDenyReason> {
        if params.region != self.region {
            return Err(BlobDenyReason::WrongRegion);
        }
        let mut client = self.client();
        let mut tx = begin_drive_tx(&mut client, None)?;

        let (current_epoch, _, _) = Self::read_epoch_state_tx(&mut tx, self.region)?;
        let Some(pending) = tx
            .query_opt(
                "SELECT tenant_id, workspace_id, doc_id, subject_id, actor_id, upload_id, \
                        target_version, manifest_sha256, blob_id, storage_mac, published_key, \
                        total_bytes, expected_generation, expected_epoch, \
                        EXTRACT(EPOCH FROM expires_at)::bigint \
                 FROM drive_lookup_pending_finalize($1, $2)",
                &[&self.region.as_str(), &params.decision_id],
            )
            .map_err(|_| BlobDenyReason::AuthorityUnavailable)?
        else {
            return Err(BlobDenyReason::InvalidGrant);
        };

        let scope = RlsScope {
            tenant_id: TenantId(pending.get(0)),
            workspace_id: WorkspaceId(pending.get(1)),
            region: self.region.home_region(),
        };
        let doc_id = DocumentId(pending.get(2));
        let subject_id: String = pending.get(3);
        let actor_id = ActorId(pending.get(4));
        let upload_id: String = pending.get(5);
        let target_version: String = pending.get(6);
        let manifest_sha256: String = pending.get(7);
        let blob_id_raw: Vec<u8> = pending.get(8);
        let storage_mac_raw: Vec<u8> = pending.get(9);
        let published_key: String = pending.get(10);
        let total_bytes = pending.get::<_, i64>(11) as u64;
        let expected_gen = pending.get::<_, i64>(12) as u64;
        let expected_epoch = pending.get::<_, i64>(13) as u64;
        let expires_at = UnixTime(pending.get::<_, i64>(14) as u64);

        set_rls_scope(&mut tx, &scope)?;

        // Consume pending finalize row atomically under RLS.
        let deleted = tx
            .execute(
                "DELETE FROM drive_pending_finalizes WHERE decision_id = $1",
                &[&params.decision_id],
            )
            .map_err(|_| BlobDenyReason::AuthorityUnavailable)?;
        if deleted != 1 {
            return Err(BlobDenyReason::InvalidGrant);
        }
        if params.now.secs() > expires_at.secs() {
            return Err(BlobDenyReason::ExpiredGrant);
        }
        if current_epoch != expected_epoch {
            return Err(BlobDenyReason::EpochMismatch);
        }
        if published_key != params.storage_key
            || total_bytes != params.total_bytes
            || manifest_sha256 != params.manifest_sha256
        {
            return Err(BlobDenyReason::DigestMismatch);
        }

        // Re-lock access grant row and confirm not revoked while Worker was assembling parts.
        let Some(access) = tx
            .query_opt(
                "SELECT generation, revoked, EXTRACT(EPOCH FROM share_expires_at)::bigint \
                 FROM drive_access_grants \
                 WHERE tenant_id = $1 AND workspace_id = $2 AND doc_id = $3 AND subject_id = $4 \
                 FOR UPDATE",
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &doc_id.0,
                    &subject_id,
                ],
            )
            .map_err(|_| BlobDenyReason::AuthorityUnavailable)?
        else {
            return Err(BlobDenyReason::AccessDenied);
        };
        let generation = access.get::<_, i64>(0) as u64;
        let revoked: bool = access.get(1);
        let share_exp = access
            .get::<_, Option<i64>>(2)
            .map(|secs| UnixTime(secs as u64));
        if revoked || share_exp.is_some_and(|exp| params.now.secs() > exp.secs()) {
            return Err(BlobDenyReason::Revoked);
        }
        let acl_epoch = match self.acl {
            Some(_) => Self::acl_epoch_tx(&mut tx, &scope)?,
            None => None,
        };
        let stale =
            generation != expected_gen || (self.acl.is_some() && acl_epoch != Some(generation));
        if stale {
            // Nothing is committed: the pending finalize comes back with the rollback.
            drop(tx);
            drop(client);
            return Err(self.stale_grant(&scope, doc_id, &subject_id, acl_epoch));
        }

        // The document row, locked before the audit chain (see `append_audit_tx`). Only a
        // Vault item takes the gateway's direct upload: a Standard original reaches the
        // document only through quarantine and a committed Drive version.
        let direct_upload = tx
            .query_opt(
                "SELECT (SELECT i.encryption_mode = 'vault' \
                           FROM drive_items i \
                          WHERE i.tenant_id = d.tenant_id AND i.workspace_id = d.workspace_id \
                            AND i.item_id = d.doc_id) \
                 FROM drive_blob_authorizations d \
                 WHERE d.tenant_id = $1 AND d.workspace_id = $2 AND d.doc_id = $3 \
                 FOR UPDATE OF d",
                &[&scope.tenant_id.0, &scope.workspace_id.0, &doc_id.0],
            )
            .map_err(|_| BlobDenyReason::AuthorityUnavailable)?
            .and_then(|row| row.get::<_, Option<bool>>(0))
            .unwrap_or(false);
        if !direct_upload {
            return Err(BlobDenyReason::AccessDenied);
        }

        // Mark staged parts committed so `expire_abandoned_parts` never expires them.
        tx.execute(
            "UPDATE drive_staged_parts SET committed = true \
             WHERE tenant_id = $1 AND workspace_id = $2 \
               AND upload_id = $3 AND doc_id = $4 AND target_version = $5",
            &[
                &scope.tenant_id.0,
                &scope.workspace_id.0,
                &upload_id,
                &doc_id.0,
                &target_version,
            ],
        )
        .map_err(|_| BlobDenyReason::AuthorityUnavailable)?;

        // Flip live document version pointer ONLY now that R2 storage confirmed write.
        let total_i64 = total_bytes as i64;
        tx.execute(
            "UPDATE drive_blob_authorizations \
             SET object_version = $4, blob_id = $5, storage_mac = $6, total_bytes = $7, \
                 updated_at = now() \
             WHERE tenant_id = $1 AND workspace_id = $2 AND doc_id = $3",
            &[
                &scope.tenant_id.0,
                &scope.workspace_id.0,
                &doc_id.0,
                &target_version,
                &blob_id_raw,
                &storage_mac_raw,
                &total_i64,
            ],
        )
        .map_err(|_| BlobDenyReason::AuthorityUnavailable)?;

        // The audit record comes last (see `append_audit_tx`): once the tenant's audit
        // lock is held, this transaction locks no other row.
        // Append the per-tenant hash-chained audit record (verified by PostgreSQL BEFORE INSERT trigger).
        Self::append_audit_tx(
            &mut tx,
            &AuditRecord {
                scope: &scope,
                doc_id,
                actor_id,
                event: "drive.blob_finalize",
                generation,
                epoch: current_epoch,
                now: params.now,
            },
        )?;

        tx.commit()
            .map_err(|_| BlobDenyReason::AuthorityUnavailable)?;

        Ok(LockedCommitDecision {
            scope,
            doc_id,
            actor_id,
            object_version: target_version,
            total_bytes,
            generation,
            epoch: current_epoch,
        })
    }

    fn revoke_subject_locked(
        &self,
        scope: &RlsScope,
        doc_id: DocumentId,
        subject_id: &str,
        actor_id: ActorId,
        now: UnixTime,
    ) -> Result<u64, BlobDenyReason> {
        if scope.region != self.region.home_region() {
            return Err(BlobDenyReason::ResidencyViolation);
        }
        let acl_link = match (self.acl.is_some(), link_of_subject(subject_id)) {
            (false, _) => None,
            (true, Some(link)) => Some(link),
            // An account's access changes through the Drive permissions service only.
            (true, None) => return Err(BlobDenyReason::AccessDenied),
        };
        if acl_link.is_some() {
            self.project_access(scope, doc_id, subject_id)?;
        }
        let mut client = self.client();
        let mut tx = begin_drive_tx(&mut client, Some(scope))?;
        let (current_epoch, _, _) = Self::read_epoch_state_tx(&mut tx, self.region)?;
        // Lock order (see `append_audit_tx`): the workspace and the link before the access
        // row. Nothing is kept if the access row turns out to be missing: the transaction
        // rolls back.
        if let Some(link) = acl_link {
            Self::revoke_link_tx(&mut tx, scope, link, now, true)?;
        }

        let Some(row) = tx
            .query_opt(
                "SELECT generation \
                 FROM drive_access_grants \
                 WHERE tenant_id = $1 AND workspace_id = $2 AND doc_id = $3 AND subject_id = $4 \
                 FOR UPDATE",
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &doc_id.0,
                    &subject_id,
                ],
            )
            .map_err(|_| BlobDenyReason::AuthorityUnavailable)?
        else {
            return Err(BlobDenyReason::AccessDenied);
        };
        let next_gen = (row.get::<_, i64>(0) as u64).saturating_add(1);

        // The entry's id, recorded as applied in this transaction when the Drive ACL is
        // wired, so a restored database knows whether it has this revocation (a store
        // without it keeps no such record).
        let entry_id: Uuid = if self.acl.is_some() {
            tx.query_one(
                "INSERT INTO drive_ledger_applied (tenant_id, workspace_id) \
                 VALUES ($1, $2) RETURNING entry_id",
                &[&scope.tenant_id.0, &scope.workspace_id.0],
            )
        } else {
            tx.query_one("SELECT pg_catalog.gen_random_uuid()", &[])
        }
        .map_err(|_| BlobDenyReason::AuthorityUnavailable)?
        .get(0);

        // Write external object-locked regional WORM ledger FIRST (survives DB restore!).
        self.ledger.append_locked(&RevocationLedgerEntry {
            entry_id,
            region: self.region,
            tenant_id: scope.tenant_id,
            workspace_id: scope.workspace_id,
            doc_id,
            subject_id: subject_id.to_owned(),
            min_generation: next_gen,
            revoked_at: now,
            acl: None,
            items: Vec::new(),
        })?;

        let next_gen_i64 = next_gen as i64;
        tx.execute(
            "UPDATE drive_access_grants \
             SET generation = $5, revoked = true, updated_at = now() \
             WHERE tenant_id = $1 AND workspace_id = $2 AND doc_id = $3 AND subject_id = $4",
            &[
                &scope.tenant_id.0,
                &scope.workspace_id.0,
                &doc_id.0,
                &subject_id,
                &next_gen_i64,
            ],
        )
        .map_err(|_| BlobDenyReason::AuthorityUnavailable)?;

        // Last: the chain's advisory lock comes after every row lock.
        Self::append_audit_tx(
            &mut tx,
            &AuditRecord {
                scope,
                doc_id,
                actor_id,
                event: "drive.blob_revoke",
                generation: next_gen,
                epoch: current_epoch,
                now,
            },
        )?;

        tx.commit()
            .map_err(|_| BlobDenyReason::AuthorityUnavailable)?;
        Ok(next_gen)
    }

    fn reconcile_revocations_and_rotate_epoch(
        &self,
        ledger: &[RevocationLedgerEntry],
        actor_id: ActorId,
        now: UnixTime,
    ) -> Result<u64, BlobDenyReason> {
        // The grant epoch is rotated first, in a transaction of its own: from then on no
        // grant issued before the restore is honored, whatever happens to the entries.
        let next_epoch = {
            let mut client = self.client();
            let mut tx = begin_drive_tx(&mut client, None)?;
            let row = tx
                .query_one(
                    "UPDATE drive_grant_epochs \
                     SET epoch = epoch + 1, updated_at = now() \
                     WHERE region = $1 \
                     RETURNING epoch",
                    &[&self.region.as_str()],
                )
                .map_err(|_| BlobDenyReason::AuthorityUnavailable)?;
            tx.commit()
                .map_err(|_| BlobDenyReason::AuthorityUnavailable)?;
            row.get::<_, i64>(0) as u64
        };

        // Each workspace is reconciled on its own (one transaction with the Drive ACL,
        // one per entry without it), in order of tenant and workspace. A transaction ends
        // with its audit records, so none holds the tenant's audit lock while it takes
        // the row locks of the next workspace (see `append_audit_tx`). A workspace that
        // fails is rolled back alone and the others are still applied. Within a
        // workspace the entries keep the order they were made in: by generation, then by
        // their place in the ledger (a stable sort).
        let mut entries: Vec<&RevocationLedgerEntry> = ledger.iter().collect();
        entries.sort_by(|a, b| {
            a.tenant_id
                .0
                .cmp(&b.tenant_id.0)
                .then_with(|| a.workspace_id.0.cmp(&b.workspace_id.0))
                .then_with(|| a.min_generation.cmp(&b.min_generation))
        });
        let mut first_failure = None;
        let mut start = 0;
        while start < entries.len() {
            let key = (entries[start].tenant_id, entries[start].workspace_id);
            let end = entries[start..]
                .iter()
                .position(|entry| (entry.tenant_id, entry.workspace_id) != key)
                .map_or(entries.len(), |offset| start + offset);
            // An entry of another region cannot be applied here; the others still are.
            let (here, elsewhere): (Vec<&RevocationLedgerEntry>, Vec<_>) = entries[start..end]
                .iter()
                .copied()
                .partition(|entry| entry.region == self.region);
            if !elsewhere.is_empty() {
                first_failure.get_or_insert(BlobDenyReason::ResidencyViolation);
            }
            let result = match self.acl.as_ref() {
                Some(acl) => self.reconcile_workspace(acl, &here, actor_id, next_epoch, now),
                None => {
                    let floor = here
                        .iter()
                        .map(|entry| entry.min_generation)
                        .max()
                        .unwrap_or(0);
                    here.iter().try_for_each(|entry| {
                        self.reconcile_standalone_entry(entry, floor, actor_id, next_epoch, now)
                    })
                }
            };
            if let Err(reason) = result {
                first_failure.get_or_insert(reason);
            }
            start = end;
        }
        // The entries that could be applied are. The caller still learns that the ledger
        // is not fully reconciled, and keeps the gateway closed until a retry succeeds.
        match first_failure {
            Some(reason) => Err(reason),
            None => Ok(next_epoch),
        }
    }

    fn expire_abandoned_parts(&self, now: UnixTime) -> Vec<String> {
        let scopes: Vec<(TenantId, WorkspaceId)> = self
            .known_scopes
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .copied()
            .collect();
        let mut expired = Vec::new();
        for (tenant_id, workspace_id) in scopes {
            let scope = RlsScope {
                tenant_id,
                workspace_id,
                region: self.region.home_region(),
            };
            if let Ok(mut keys) = self.expire_abandoned_parts_for_scope(&scope, now) {
                expired.append(&mut keys);
            }
        }
        expired
    }

    fn prune_expired_nonces(&self, now: UnixTime) -> usize {
        let mut client = self.client();
        let Ok(mut tx) = begin_drive_tx(&mut client, None) else {
            return 0;
        };
        let now_f64 = now.secs() as f64;
        let deleted = tx
            .query_one(
                "SELECT drive_prune_expired_nonces(to_timestamp($1::double precision))",
                &[&now_f64],
            )
            .map_or(0, |row| row.get::<_, i64>(0).max(0) as usize);
        let _ = tx.commit();
        deleted
    }

    fn sweep_orphaned_published_objects(
        &self,
        scope: &RlsScope,
        older_than: UnixTime,
        _now: UnixTime,
        limit: usize,
    ) -> Result<Vec<MarkedPublishedObject>, BlobDenyReason> {
        if scope.region != self.region.home_region() {
            return Err(BlobDenyReason::ResidencyViolation);
        }
        let mut client = self.gc_client()?;
        let mut tx = begin_gc_tx(&mut client, Some(scope))?;
        let cutoff_f64 = older_than.secs() as f64;
        let limit_i32 = limit.clamp(1, 1000) as i32;
        let rows = tx
            .query(
                "SELECT storage_key, pending_delete_at_secs \
                 FROM drive_sweep_orphaned_published_objects(to_timestamp($1::double precision), $2)",
                &[&cutoff_f64, &limit_i32],
            )
            .map_err(|_| BlobDenyReason::AuthorityUnavailable)?;
        tx.commit()
            .map_err(|_| BlobDenyReason::AuthorityUnavailable)?;
        Ok(rows
            .into_iter()
            .map(|r| MarkedPublishedObject {
                scope: *scope,
                storage_key: r.get(0),
                pending_delete_at: UnixTime(r.get::<_, i64>(1) as u64),
            })
            .collect())
    }

    fn list_gc_candidate_scopes(
        &self,
        older_than: UnixTime,
        _now: UnixTime,
        limit: usize,
    ) -> Result<Vec<RlsScope>, BlobDenyReason> {
        let mut client = self.gc_client()?;
        let mut tx = begin_gc_tx(&mut client, None)?;
        let cutoff_f64 = older_than.secs() as f64;
        let limit_i32 = limit.clamp(1, 100) as i32;
        let rows = tx
            .query(
                "SELECT tenant_id, workspace_id \
                 FROM drive_list_gc_candidate_scopes(to_timestamp($1::double precision), $2)",
                &[&cutoff_f64, &limit_i32],
            )
            .map_err(|_| BlobDenyReason::AuthorityUnavailable)?;
        tx.commit()
            .map_err(|_| BlobDenyReason::AuthorityUnavailable)?;
        Ok(rows
            .into_iter()
            .map(|r| RlsScope {
                tenant_id: TenantId(r.get(0)),
                workspace_id: WorkspaceId(r.get(1)),
                region: self.region.home_region(),
            })
            .collect())
    }

    fn confirm_published_object_deleted(
        &self,
        scope: &RlsScope,
        storage_key: &str,
        expected_pending_delete_at: UnixTime,
        _now: UnixTime,
    ) -> Result<bool, BlobDenyReason> {
        if scope.region != self.region.home_region() {
            return Err(BlobDenyReason::ResidencyViolation);
        }
        let mut client = self.gc_client()?;
        let mut tx = begin_gc_tx(&mut client, Some(scope))?;
        let expected_f64 = expected_pending_delete_at.secs() as f64;
        let deleted: bool = tx
            .query_one(
                "SELECT drive_confirm_published_object_deleted($1, to_timestamp($2::double precision))",
                &[&storage_key, &expected_f64],
            )
            .map_err(|_| BlobDenyReason::AuthorityUnavailable)?
            .get(0);
        tx.commit()
            .map_err(|_| BlobDenyReason::AuthorityUnavailable)?;
        Ok(deleted)
    }

    fn record_grant_issued(&self) {
        self.counters
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .grants_issued += 1;
    }

    fn record_authorize_metric(
        &self,
        allowed: bool,
        reason: BlobDenyReason,
        method: BlobMethod,
        bytes: u64,
        latency_ms: u64,
    ) {
        let mut c = self.counters.lock().unwrap_or_else(|p| p.into_inner());
        c.origin_control_calls += 1;
        c.total_decision_latency_ms = c.total_decision_latency_ms.saturating_add(latency_ms);
        if allowed {
            c.authorize_allowed += 1;
            c.chunks_transferred += 1;
            c.bytes_transferred = c.bytes_transferred.saturating_add(bytes);
            if method.is_write() {
                c.r2_class_a_ops += 1;
            } else {
                c.r2_class_b_ops += 1;
            }
        } else {
            c.authorize_denied += 1;
            *self
                .denials_by_reason
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .entry(reason)
                .or_insert(0) += 1;
        }
    }

    fn counters(&self) -> R2CostCounters {
        self.counters
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }
}

/// Begin a transaction with the mandatory platform prelude:
/// 1. `SET LOCAL ROLE maktab_drive_app` ([`SET_DRIVE_APP_ROLE_SQL`])
/// 2. `SELECT pg_catalog.set_config('search_path', 'pg_catalog, public, pg_temp', true)`
///    ([`PIN_DRIVE_SEARCH_PATH_SQL`])
/// 3. Optional transaction-local `maktab.*` RLS scope GUCs.
fn begin_drive_tx<'a>(
    client: &'a mut Client,
    scope: Option<&RlsScope>,
) -> Result<Transaction<'a>, BlobDenyReason> {
    let mut tx = client
        .transaction()
        .map_err(|_| BlobDenyReason::AuthorityUnavailable)?;
    tx.batch_execute(SET_DRIVE_APP_ROLE_SQL)
        .map_err(|_| BlobDenyReason::AuthorityUnavailable)?;
    tx.execute(PIN_DRIVE_SEARCH_PATH_SQL, &[])
        .map_err(|_| BlobDenyReason::AuthorityUnavailable)?;
    if let Some(s) = scope {
        set_rls_scope(&mut tx, s)?;
    }
    Ok(tx)
}

fn begin_gc_tx<'a>(
    client: &'a mut Client,
    scope: Option<&RlsScope>,
) -> Result<Transaction<'a>, BlobDenyReason> {
    let mut tx = client
        .transaction()
        .map_err(|_| BlobDenyReason::AuthorityUnavailable)?;
    tx.batch_execute(SET_DRIVE_PURGE_ROLE_SQL)
        .map_err(|_| BlobDenyReason::AuthorityUnavailable)?;
    tx.execute(PIN_DRIVE_SEARCH_PATH_SQL, &[])
        .map_err(|_| BlobDenyReason::AuthorityUnavailable)?;
    tx.batch_execute("SET LOCAL statement_timeout = '5s'")
        .map_err(|_| BlobDenyReason::AuthorityUnavailable)?;
    if let Some(s) = scope {
        set_rls_scope(&mut tx, s)?;
    }
    Ok(tx)
}

fn set_rls_scope(tx: &mut Transaction<'_>, scope: &RlsScope) -> Result<(), BlobDenyReason> {
    let tenant = scope.tenant_id.0.to_string();
    let workspace = scope.workspace_id.0.to_string();
    let region = scope.region.as_str();
    tx.query_one(
        "SELECT pg_catalog.set_config('maktab.tenant_id', $1, true), \
                pg_catalog.set_config('maktab.workspace_id', $2, true), \
                pg_catalog.set_config('maktab.region', $3, true)",
        &[&tenant, &workspace, &region],
    )
    .map_err(|_| BlobDenyReason::AuthorityUnavailable)?;
    Ok(())
}

fn parse_blob_id(bytes: Vec<u8>) -> Result<BlobId, BlobDenyReason> {
    let arr =
        <[u8; 32]>::try_from(bytes.as_slice()).map_err(|_| BlobDenyReason::AuthorityUnavailable)?;
    Ok(BlobId::from_bytes(arr))
}

fn parse_storage_mac(bytes: Vec<u8>) -> Result<StorageMac, BlobDenyReason> {
    let arr =
        <[u8; 32]>::try_from(bytes.as_slice()).map_err(|_| BlobDenyReason::AuthorityUnavailable)?;
    Ok(StorageMac::from_bytes(arr))
}

fn rollout_to_str(mode: RolloutMode) -> &'static str {
    match mode {
        RolloutMode::DenyFirst => "deny_first",
        RolloutMode::Canary => "canary",
        RolloutMode::Enabled => "enabled",
    }
}

fn str_to_rollout(s: &str) -> Result<RolloutMode, BlobDenyReason> {
    match s {
        "deny_first" => Ok(RolloutMode::DenyFirst),
        "canary" => Ok(RolloutMode::Canary),
        "enabled" => Ok(RolloutMode::Enabled),
        _ => Err(BlobDenyReason::AuthorityUnavailable),
    }
}

fn role_to_str(role: DocumentRole) -> &'static str {
    match role {
        DocumentRole::Owner => "owner",
        DocumentRole::Editor => "editor",
        DocumentRole::Commenter => "commenter",
        DocumentRole::Viewer => "viewer",
    }
}

fn str_to_role(s: &str) -> Result<DocumentRole, BlobDenyReason> {
    match s {
        "owner" => Ok(DocumentRole::Owner),
        "editor" => Ok(DocumentRole::Editor),
        "commenter" => Ok(DocumentRole::Commenter),
        "viewer" => Ok(DocumentRole::Viewer),
        _ => Err(BlobDenyReason::AccessDenied),
    }
}

fn parse_home_region(s: &str) -> Result<HomeRegion, BlobDenyReason> {
    match s {
        "me-ksa" => Ok(HomeRegion::MeKsa),
        "eu" => Ok(HomeRegion::Eu),
        "us" => Ok(HomeRegion::Us),
        "ae" => Ok(HomeRegion::Ae),
        _ => Err(BlobDenyReason::ResidencyViolation),
    }
}

/// Make an identity revocation again on the restored projection
/// (`maktab_drive_admin`). Returns whether anything changed.
fn redo_identity(tx: &mut ScopedTx<'_>, revocation: AclRevocation) -> Result<bool, DriveError> {
    let scope = tx.scope();
    let backend = tx.backend();
    Ok(match revocation {
        AclRevocation::GroupRemoved { group } => backend.acl_remove_group(scope, group)?,
        AclRevocation::GroupMemberRemoved { group, member } => {
            backend.acl_remove_group_member(scope, group, member)?
        }
        AclRevocation::MemberRemoved { member } => backend.acl_remove_member(scope, member)?,
        AclRevocation::MemberDeactivated { member } => match backend.acl_member(scope, member)? {
            Some(row) if row.active => {
                let row = MemberRow {
                    active: false,
                    ..row
                };
                backend.acl_put_member(scope, member, &row)?;
                true
            }
            _ => false,
        },
        AclRevocation::MemberToGuest { member } => match backend.acl_member(scope, member)? {
            Some(row) if row.standing == Standing::Member => {
                let row = MemberRow {
                    standing: Standing::Guest,
                    ..row
                };
                backend.acl_put_member(scope, member, &row)?;
                true
            }
            _ => false,
        },
        AclRevocation::MemberEnds { member, ends_at } => match backend.acl_member(scope, member)? {
            Some(row)
                if row
                    .expires_at
                    .is_none_or(|current| ends_at.secs() < current.secs()) =>
            {
                let row = MemberRow {
                    expires_at: Some(ends_at),
                    ..row
                };
                backend.acl_put_member(scope, member, &row)?;
                true
            }
            _ => false,
        },
        AclRevocation::CeilingLowered { ceiling } => backend.ceiling_narrow(scope, ceiling)?,
        _ => false,
    })
}

/// The changes an entry stands for: every item of a permanent deletion, top down (an
/// entry written before deletions were one entry names only its item), or the entry's own.
fn expand(entry: &RevocationLedgerEntry, revocation: AclRevocation) -> Vec<AclRevocation> {
    match revocation {
        AclRevocation::Purged { .. } if !entry.items.is_empty() => entry
            .items
            .iter()
            .map(|&item_id| AclRevocation::Purged { item_id })
            .collect(),
        revocation => vec![revocation],
    }
}

/// The closure path of an item, or nothing for an item the restored database does not
/// have.
fn path_of(tx: &mut ScopedTx<'_>, item_id: ItemId) -> Result<Vec<PathNode>, DriveError> {
    let scope = tx.scope();
    match tx.backend().acl_path(scope, item_id) {
        Ok(path) => Ok(path),
        Err(err) if err.code == DriveErrorCode::NotFound => Ok(Vec::new()),
        Err(err) => Err(err),
    }
}

/// Put `item_id` under `parent` again, as the ledgered move did. If the restored database
/// does not have that folder, or has it in the Trash, the item goes to the workspace root,
/// restricted: what it inherited before the move must not come back, and it must not go
/// to the Trash with its old folder. Where even that move is not allowed (a Private Vault
/// item), it is restricted where it is.
fn redo_move(
    tx: &mut ScopedTx<'_>,
    item_id: ItemId,
    parent: ItemId,
    now: UnixTime,
) -> Result<bool, DriveError> {
    let scope = tx.scope();
    let backend = tx.backend();
    let Some(item) = backend.get_item(scope, item_id)? else {
        return Ok(false);
    };
    // The workspace root has no parent and never moves.
    if item.parent_id.is_none() || item.parent_id == Some(parent) {
        return Ok(false);
    }
    let height = backend.subtree_height(scope, item_id)?;
    let root = backend.get_root_id(scope)?;
    for dest_id in [parent, root] {
        let Some(dest) = backend.get_item(scope, dest_id)? else {
            continue;
        };
        // The rules of `DriveTreeService::move_item` and `DriveTrashService::restore`.
        let vault_ok = item.vault == dest.vault
            || (item.vault && item.trashed_at.is_some() && dest.parent_id.is_none());
        let allowed = dest.kind.is_folder()
            && vault_ok
            && backend.is_item_live(scope, dest_id)?
            && !backend.is_ancestor(scope, item_id, dest_id)?
            && backend
                .item_depth(scope, dest_id)?
                .saturating_add(1)
                .saturating_add(height)
                <= MAX_TREE_DEPTH;
        if !allowed {
            continue;
        }
        if item.parent_id != Some(dest_id) {
            // The backup may have the old folder in the Trash. Leaving it makes the item live
            // again, and only taking it out of the Trash counts its shared documents.
            let hidden = item.trashed_at.is_none() && !backend.is_item_live(scope, item_id)?;
            if hidden {
                backend.mark_item_trashed(scope, item_id, now, Deadline::from_trashed_at(now))?;
            }
            backend.move_subtree_fenced(scope, item_id, dest_id)?;
            if hidden {
                backend.clear_item_trashed(scope, item_id)?;
            }
        }
        if dest_id == parent {
            return Ok(true);
        }
        break;
    }
    if item.boundary != AccessBoundary::Restricted {
        backend.acl_set_boundary(scope, item_id, AccessBoundary::Restricted)?;
    }
    tracing::warn!(
        name: "drive.restore_move_restricted",
        tenant_id = %scope.tenant_id.0,
        workspace_id = %scope.workspace_id.0,
        doc_id = %item_id.0,
        "the folder an item was moved to is not in the restored database; the item is \
         restricted, for its owner to share again"
    );
    Ok(true)
}

/// Put `item_id` in the Trash, unless it or a folder above it is there already. Its 30
/// days start again.
fn redo_trash(tx: &mut ScopedTx<'_>, item_id: ItemId, now: UnixTime) -> Result<bool, DriveError> {
    let scope = tx.scope();
    let backend = tx.backend();
    let trashable = backend
        .get_item(scope, item_id)?
        .is_some_and(|item| item.parent_id.is_some() && item.trashed_at.is_none());
    if !trashable {
        return Ok(false);
    }
    backend.mark_item_trashed(scope, item_id, now, Deadline::from_trashed_at(now))?;
    Ok(true)
}

/// Make an ACL, boundary or ownership revocation again on the restored state
/// (`maktab_drive_app`), or withdraw an invitation or an ownership transfer again. Returns
/// whether anything changed. Links are revoked by the caller.
fn redo_acl(
    tx: &mut ScopedTx<'_>,
    revocation: AclRevocation,
    now: UnixTime,
) -> Result<bool, DriveError> {
    let scope = tx.scope();
    match revocation {
        AclRevocation::Grant {
            item_id,
            subject,
            kept,
        } => {
            if path_of(tx, item_id)?.is_empty() {
                return Ok(false);
            }
            let Some(current) = tx
                .backend()
                .acl_path_entries(scope, item_id)?
                .into_iter()
                .find(|entry| entry.item_id == item_id && entry.subject == subject)
            else {
                return Ok(false);
            };
            let (role, signer) = match kept {
                None => (ShareRole::None, false),
                Some((role, signer)) => (
                    if role < current.role {
                        role
                    } else {
                        current.role
                    },
                    current.signer && signer,
                ),
            };
            if (role, signer) == (current.role, current.signer) {
                return Ok(false);
            }
            if role == ShareRole::None && !signer {
                return tx.backend().acl_delete_entry(scope, item_id, subject);
            }
            tx.backend().acl_upsert_entry(
                scope,
                &AclEntryRow {
                    item_id,
                    subject,
                    role,
                    signer,
                },
                false,
            )?;
            Ok(true)
        }
        AclRevocation::Restricted { item_id } => match path_of(tx, item_id)?.first() {
            Some(node) if node.boundary != AccessBoundary::Restricted => {
                tx.backend()
                    .acl_set_boundary(scope, item_id, AccessBoundary::Restricted)?;
                Ok(true)
            }
            _ => Ok(false),
        },
        AclRevocation::Moved { item_id, parent } => redo_move(tx, item_id, parent, now),
        AclRevocation::Trashed { item_id } | AclRevocation::SharingStopped { item_id } => {
            redo_trash(tx, item_id, now)
        }
        AclRevocation::Purged { item_id } => {
            // The database has the deleted item again. It goes back to the Trash, to be
            // purged again, and nothing on it opens it to anyone but its owner, also if
            // the owner takes it out. The caller revokes its links.
            let Some(item) = tx.backend().get_item(scope, item_id)? else {
                return Ok(false);
            };
            if item.parent_id.is_none() {
                return Ok(false);
            }
            let mut changed = false;
            if tx.backend().is_item_live(scope, item_id)? {
                changed |= redo_trash(tx, item_id, now)?;
            }
            if item.boundary != AccessBoundary::Restricted {
                tx.backend()
                    .acl_set_boundary(scope, item_id, AccessBoundary::Restricted)?;
                changed = true;
            }
            let entries = tx.backend().acl_path_entries(scope, item_id)?;
            for entry in entries.iter().filter(|entry| entry.item_id == item_id) {
                changed |= tx
                    .backend()
                    .acl_delete_entry(scope, item_id, entry.subject)?;
            }
            Ok(changed)
        }
        AclRevocation::OwnerTransferred { item_id, from, to } => {
            match path_of(tx, item_id)?.first() {
                Some(node) if node.owner_id == from => {
                    tx.backend().acl_set_owner(scope, item_id, to)?;
                    Ok(true)
                }
                _ => Ok(false),
            }
        }
        AclRevocation::InviteCancelled { invite, .. } => {
            let pending = tx
                .backend()
                .invite_get(scope, invite, RowLock::Exclusive)?
                .is_some_and(|row| row.accepted_by.is_none() && row.revoked_at.is_none());
            if pending {
                tx.backend().invite_mark_revoked(scope, invite, now)?;
            }
            Ok(pending)
        }
        AclRevocation::TransferWithdrawn { item_id, .. } => {
            Ok(tx.backend().transfer_delete(scope, item_id)?.is_some())
        }
        _ => Ok(false),
    }
}
