//! The regional rate buckets on PostgreSQL (`migrations/0606_quarantine_audit.sql`).
//!
//! Every replica charges the same `rate_buckets` rows through `quota_charge`, on the
//! database clock. One request charges all of its dimensions in one transaction: either
//! every bucket pays or the transaction rolls back and none does. No runtime role can
//! read or write the table itself.
//!
//! Parse-job slots are not kept here. `quarantine_lease` takes the slot in the same
//! transaction as the lease, under a per-tenant lock, so [`QuotaStore::acquire_job`] and
//! [`QuotaStore::release_job`] have nothing to do and [`QuotaStore::active_jobs`] reads
//! the live leases.

use super::limits::{Charge, QuotaError, QuotaStore, MAX_RETRY_AFTER_SECS};
use crate::drive::pg::{begin_scoped, verify_runtime_login_role, VerifiedLogin};
use crate::drive::{DriveDbRole, DriveError};
use maktab_protocol::auth::UnixTime;
use maktab_protocol::drive::DriveScope;
use maktab_protocol::{HomeRegion, TenantId, WorkspaceId};
use postgres::{Client, Transaction};
use std::sync::{Mutex, MutexGuard};
use uuid::Uuid;

struct Conn {
    client: Client,
    verified: VerifiedLogin,
}

/// Regional quota store backed by PostgreSQL.
pub struct PgQuotaStore {
    region: HomeRegion,
    conn: Mutex<Conn>,
}

fn down<E>(_: E) -> QuotaError {
    QuotaError::Unavailable
}

impl PgQuotaStore {
    /// `client` must be a login of `maktab_drive_app` only.
    pub fn new(region: HomeRegion, mut client: Client) -> Result<Self, DriveError> {
        let verified = verify_runtime_login_role(&mut client, DriveDbRole::App)?;
        Ok(Self {
            region,
            conn: Mutex::new(Conn { client, verified }),
        })
    }

    fn conn(&self) -> MutexGuard<'_, Conn> {
        self.conn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn begin<'a>(
        &self,
        conn: &'a mut Conn,
        tenant: TenantId,
    ) -> Result<Transaction<'a>, QuotaError> {
        let verified = conn.verified;
        let scope = DriveScope {
            tenant_id: tenant,
            workspace_id: WorkspaceId(Uuid::nil()),
            region: self.region,
        };
        begin_scoped(&mut conn.client, &verified, scope, None).map_err(down)
    }
}

/// Buckets are always locked in one order, so two requests never wait on each other.
fn ordered(charges: &[Charge]) -> Vec<Charge> {
    let mut ordered = charges.to_vec();
    ordered.sort_by(|a, b| {
        (a.key.dimension.as_str(), a.key.subject).cmp(&(b.key.dimension.as_str(), b.key.subject))
    });
    ordered
}

impl QuotaStore for PgQuotaStore {
    /// `now_ms` is not used: the database charges on its own clock.
    fn charge(&self, _now_ms: u64, charges: &[Charge], priority: bool) -> Result<(), QuotaError> {
        let mut conn = self.conn();
        let mut tx = self.begin(&mut conn, TenantId(Uuid::nil()))?;
        let mut wait_ms: i64 = 0;
        for charge in ordered(charges) {
            let dimension = charge.key.dimension;
            let subject: &[u8] = &charge.key.subject;
            let reserved = if priority { 0 } else { dimension.reserved() };
            let waited: i64 = tx
                .query_one(
                    "SELECT public.quota_charge($1, $2, $3, $4, $5)",
                    &[
                        &dimension.as_str(),
                        &subject,
                        &i64::try_from(charge.cost).map_err(down)?,
                        &i64::try_from(dimension.per_minute()).map_err(down)?,
                        &i64::try_from(reserved).map_err(down)?,
                    ],
                )
                .map_err(down)?
                .get(0);
            wait_ms = wait_ms.max(waited);
        }
        if wait_ms > 0 {
            tx.rollback().map_err(down)?;
            let secs = u64::try_from(wait_ms).unwrap_or(u64::MAX).div_ceil(1_000);
            return Err(QuotaError::Throttled {
                retry_after_secs: secs.clamp(1, MAX_RETRY_AFTER_SECS),
            });
        }
        tx.commit().map_err(down)
    }

    fn refund(&self, _now_ms: u64, charges: &[Charge]) -> Result<(), QuotaError> {
        let mut conn = self.conn();
        let mut tx = self.begin(&mut conn, TenantId(Uuid::nil()))?;
        for charge in ordered(charges) {
            let dimension = charge.key.dimension;
            let subject: &[u8] = &charge.key.subject;
            tx.execute(
                "SELECT public.quota_refund($1, $2, $3, $4)",
                &[
                    &dimension.as_str(),
                    &subject,
                    &i64::try_from(charge.cost).map_err(down)?,
                    &i64::try_from(dimension.per_minute()).map_err(down)?,
                ],
            )
            .map_err(down)?;
        }
        tx.commit().map_err(down)
    }

    fn acquire_job(
        &self,
        _now: UnixTime,
        _tenant: TenantId,
        _job: Uuid,
        _lease_until: UnixTime,
    ) -> Result<(), QuotaError> {
        Ok(())
    }

    fn release_job(&self, _tenant: TenantId, _job: Uuid) -> Result<(), QuotaError> {
        Ok(())
    }

    /// Live leases of the tenant on the database clock.
    fn active_jobs(&self, _now: UnixTime, tenant: TenantId) -> Result<usize, QuotaError> {
        let mut conn = self.conn();
        let mut tx = self.begin(&mut conn, tenant)?;
        let count: i64 = tx
            .query_one("SELECT public.quarantine_active_jobs()", &[])
            .map_err(down)?
            .get(0);
        tx.commit().map_err(down)?;
        usize::try_from(count).map_err(down)
    }
}
