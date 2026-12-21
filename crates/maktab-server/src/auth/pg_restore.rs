//! The identity restore reconcile on a regional PostgreSQL primary
//! (`migrations/0609_identity_restore.sql`).
//!
//! Runs as the identity service role `maktab_app` through the restricted functions of
//! 0609: it never writes an identity table directly. One transaction fences the store if
//! it is not fenced yet, makes every ledger entry the database lacks again (each function
//! records its entry as applied), signs out what was issued before the restore point, and
//! lifts the fence. A failure rolls all of it back and leaves the store fenced, so the
//! reconcile can simply run again.

use super::ledger::{
    newest, IdentityLedgerEntry, IdentityReconcile, IdentityRestore, IdentityRevocation,
};
use super::store::StoreError;
use crate::db::BEGIN_APP_TRANSACTION_SQL;
use maktab_protocol::auth::UnixTime;
use maktab_protocol::{HomeRegion, TenantId};
use postgres::{Client, Transaction};
use std::collections::{BTreeSet, HashSet};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, SystemTime};
use uuid::Uuid;

/// The identity tables of one region's primary, for the restore path.
pub struct PgIdentityRestore {
    region: HomeRegion,
    client: Mutex<Client>,
}

fn unavailable<E>(_: E) -> StoreError {
    StoreError::Unavailable
}

impl PgIdentityRestore {
    /// `client` is a runtime login whose posture the caller verified for `maktab_app`
    /// (`crate::db::RolePosture`).
    pub fn new(region: HomeRegion, client: Client) -> Self {
        Self {
            region,
            client: Mutex::new(client),
        }
    }

    fn client(&self) -> MutexGuard<'_, Client> {
        self.client
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn begin(client: &mut Client) -> Result<Transaction<'_>, StoreError> {
        let mut tx = client.transaction().map_err(unavailable)?;
        tx.batch_execute(BEGIN_APP_TRANSACTION_SQL)
            .map_err(unavailable)?;
        Ok(tx)
    }

    /// This region's entries, each id once.
    fn ids(&self, ledger: &[IdentityLedgerEntry]) -> Vec<Uuid> {
        ledger
            .iter()
            .filter(|entry| entry.region == self.region)
            .map(|entry| entry.entry_id)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }

    fn applied(tx: &mut Transaction<'_>, ids: &[Uuid]) -> Result<HashSet<Uuid>, StoreError> {
        let ids = ids.to_vec();
        tx.query("SELECT * FROM auth_ledger_applied_ids($1)", &[&ids])
            .map(|rows| rows.iter().map(|row| row.get(0)).collect())
            .map_err(unavailable)
    }

    fn pending(tx: &mut Transaction<'_>) -> Result<bool, StoreError> {
        tx.query_one("SELECT auth_restore_pending()", &[])
            .map(|row| row.get(0))
            .map_err(unavailable)
    }

    fn bind(tx: &mut Transaction<'_>, tenant: TenantId) -> Result<(), StoreError> {
        tx.execute(
            "SELECT pg_catalog.set_config('maktab.tenant_id', $1, true)",
            &[&tenant.0.to_string()],
        )
        .map(|_| ())
        .map_err(unavailable)
    }

    /// Make one entry again through its restricted function, which records it applied.
    fn redo(tx: &mut Transaction<'_>, entry: &IdentityLedgerEntry) -> Result<(), StoreError> {
        let id = entry.entry_id;
        let done = match &entry.revocation {
            IdentityRevocation::Session { tenant, handle_mac } => {
                Self::bind(tx, *tenant)?;
                tx.execute(
                    "SELECT count(*) FROM auth_revoke_session($1, $2)",
                    &[&handle_mac.as_bytes().as_slice(), &id],
                )
            }
            IdentityRevocation::SessionsForSid { issuer, sid_mac } => tx.execute(
                "SELECT count(*) FROM auth_revoke_sessions_for_sid($1, $2, $3)",
                &[&issuer.as_str(), &sid_mac.as_bytes().as_slice(), &id],
            ),
            IdentityRevocation::Member {
                tenant,
                actor,
                status,
            } => {
                Self::bind(tx, *tenant)?;
                tx.execute(
                    "SELECT auth_end_membership($1, $2, $3, $4)",
                    &[&tenant.0, &actor.0, &status.as_str(), &id],
                )
            }
            IdentityRevocation::Binding {
                tenant,
                binding_ver,
                enabled,
            } => {
                Self::bind(tx, *tenant)?;
                let version = i64::try_from(*binding_ver).map_err(unavailable)?;
                tx.execute(
                    "SELECT auth_lower_binding($1, $2, $3, $4)",
                    &[&tenant.0, &version, enabled, &id],
                )
            }
            IdentityRevocation::Family { tenant, family } => {
                Self::bind(tx, *tenant)?;
                tx.execute(
                    "SELECT auth_revoke_family($1, $2, $3)",
                    &[&tenant.0, family, &id],
                )
            }
            IdentityRevocation::FamiliesForSid { sid_mac } => tx.execute(
                "SELECT count(*) FROM auth_revoke_families_for_sid($1, $2)",
                &[&sid_mac.as_bytes().as_slice(), &id],
            ),
            IdentityRevocation::Device { tenant, device } => {
                Self::bind(tx, *tenant)?;
                tx.execute(
                    "SELECT count(*) FROM auth_revoke_device($1, $2, $3)",
                    &[&tenant.0, &device.0, &id],
                )
            }
        };
        done.map(|_| ()).map_err(unavailable)
    }
}

fn timestamp(at: UnixTime) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(at.secs())
}

impl IdentityRestore for PgIdentityRestore {
    fn mark_restored(&self) -> Result<(), StoreError> {
        let mut client = self.client();
        let mut tx = Self::begin(&mut client)?;
        tx.execute("SELECT auth_restore_fence()", &[])
            .map_err(unavailable)?;
        tx.commit().map_err(unavailable)
    }

    fn fence_unreconciled(&self, ledger: &[IdentityLedgerEntry]) -> Result<bool, StoreError> {
        let ids = self.ids(ledger);
        let mut client = self.client();
        let mut tx = Self::begin(&mut client)?;
        if Self::applied(&mut tx, &ids)?.len() < ids.len() {
            tx.execute("SELECT auth_restore_fence()", &[])
                .map_err(unavailable)?;
            tracing::warn!(
                name: "auth.restore_fence_set",
                region = self.region.as_str(),
                "identity store fenced until the restore reconcile applies the ledger"
            );
        }
        let pending = Self::pending(&mut tx)?;
        tx.commit().map_err(unavailable)?;
        Ok(pending)
    }

    fn reconcile_identity(
        &self,
        ledger: &[IdentityLedgerEntry],
        _now: UnixTime,
    ) -> Result<IdentityReconcile, StoreError> {
        let ids = self.ids(ledger);
        let mut client = self.client();
        let mut tx = Self::begin(&mut client)?;
        let applied = Self::applied(&mut tx, &ids)?;
        let pending = Self::pending(&mut tx)?;
        if !pending && applied.len() == ids.len() {
            return Ok(IdentityReconcile::default());
        }
        if !pending {
            tx.execute("SELECT auth_restore_fence()", &[])
                .map_err(unavailable)?;
        }
        let mut entries: Vec<&IdentityLedgerEntry> = ledger
            .iter()
            .filter(|entry| entry.region == self.region)
            .collect();
        entries.sort_by_key(|entry| entry.revoked_at);
        let mut done = IdentityReconcile::default();
        let mut seen = HashSet::new();
        for entry in entries {
            if applied.contains(&entry.entry_id) || !seen.insert(entry.entry_id) {
                continue;
            }
            Self::redo(&mut tx, entry)?;
            done.redone += 1;
        }
        let newest = newest(ledger).map(timestamp);
        let signed_out: i64 = tx
            .query_one("SELECT auth_restore_lift($1, $2)", &[&newest, &ids])
            .map_err(unavailable)?
            .get(0);
        tx.commit().map_err(unavailable)?;
        done.signed_out = usize::try_from(signed_out).unwrap_or(usize::MAX);
        done.lifted = true;
        tracing::info!(
            name: "auth.restore_reconcile",
            region = self.region.as_str(),
            redone = done.redone,
            signed_out = done.signed_out,
            outcome = "reconciled",
            "identity ledger applied to the restored primary"
        );
        Ok(done)
    }
}
