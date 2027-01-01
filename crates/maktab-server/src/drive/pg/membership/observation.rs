//! Private read-only bridge for the identity restore transaction.
use super::{unavailable, validate_snapshot, MembershipLedger, Snapshot, UNAVAILABLE};
use crate::auth::inventory::HistoryInventory;
use crate::drive::DriveError;
use maktab_protocol::drive::DriveScope;
use postgres::Transaction;
use std::fs::File;

pub(crate) struct Observation<'a> {
    ledger: &'a MembershipLedger,
    _lock: File,
    before: Snapshot,
}

impl MembershipLedger {
    // Hold the directory lock through the caller's commit, in the same order
    // as the Drive writer. A previously opened handle may already be stale.
    pub(crate) fn observe(
        &self,
        tx: &mut Transaction<'_>,
        scope: DriveScope,
        expected: &HistoryInventory,
    ) -> Result<Observation<'_>, DriveError> {
        if scope != self.scope {
            return Err(UNAVAILABLE);
        }
        let lock = self.lock()?;
        let before = self.applied_snapshot(tx, expected)?;
        Ok(Observation {
            ledger: self,
            _lock: lock,
            before,
        })
    }

    fn applied_snapshot(
        &self,
        tx: &mut Transaction<'_>,
        expected: &HistoryInventory,
    ) -> Result<Snapshot, DriveError> {
        let scope = self.scope;
        let params: &[&(dyn postgres::types::ToSql + Sync)] = &[
            &scope.tenant_id.0,
            &scope.workspace_id.0,
            &scope.region.as_str(),
        ];
        // Acquire the serialization lock in a separate statement before
        // reading either inventory, including for an empty history.
        let epoch = tx
            .query_one("SELECT public.auth_lock_drive_workspace($1,$2,$3)", params)
            .map_err(unavailable)?
            .get::<_, Option<i64>>(0)
            .ok_or(UNAVAILABLE)?;
        if self
            .current()?
            .as_ref()
            .is_some_and(|active| active != expected)
        {
            return Err(UNAVAILABLE);
        }
        let history = self.scan_inventory(Some(expected))?;
        let applied = tx
            .query("SELECT * FROM public.auth_drive_receipts($1,$2,$3)", params)
            .map_err(unavailable)?;
        let members = tx
            .query("SELECT * FROM public.auth_drive_members($1,$2,$3)", params)
            .map_err(unavailable)?;
        let state = validate_snapshot(&history, epoch, false, applied, members)?;
        if state.applied != history.len() {
            return Err(UNAVAILABLE);
        }
        Ok(state)
    }
}

impl Observation<'_> {
    pub(crate) fn recheck(
        &self,
        tx: &mut Transaction<'_>,
        expected: &HistoryInventory,
    ) -> Result<(), DriveError> {
        if self.ledger.applied_snapshot(tx, expected)? != self.before {
            return Err(UNAVAILABLE);
        }
        Ok(())
    }
}
