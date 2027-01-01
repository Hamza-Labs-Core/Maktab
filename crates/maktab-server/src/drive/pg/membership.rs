//! Offline, dedicated workspace membership recovery. There is no serving
//! caller. Stop all other writers and restore jobs through the final commit.
mod history;
mod observation;

use super::{verify_runtime_login_role, PgDriveTx};
use crate::drive::acl::AclTxBackend;
use crate::drive::{DriveDbRole, DriveError, DriveTxBackend};
pub use history::MembershipLedger;
use history::Receipt;
use maktab_protocol::{auth::UnixTime, drive::DriveErrorCode, ActorId};
use postgres::{Client, Row};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::time::{Duration, SystemTime};
use uuid::Uuid;

const UNAVAILABLE: DriveError = DriveError::new(DriveErrorCode::Unavailable);
fn unavailable<E>(_: E) -> DriveError {
    UNAVAILABLE
}

/// A single narrowing operation. Keep both effects of a guest conversion
/// together even if PostgreSQL rolls back after the file is durable.
#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Restriction {
    Remove,
    Deactivate,
    ToGuest { shorten_to: Option<UnixTime> },
    Ends(UnixTime),
}

impl Restriction {
    fn end(self) -> Option<UnixTime> {
        match self {
            Self::ToGuest { shorten_to } => shorten_to,
            Self::Ends(end) => Some(end),
            _ => None,
        }
    }

    fn valid(self) -> bool {
        self.end().is_none_or(|time| time.secs() <= 253_402_300_799)
    }

    fn shortens(self, row: &Member) -> bool {
        self.end().is_some_and(|end| {
            row.expires
                .is_none_or(|old| SystemTime::UNIX_EPOCH + Duration::from_secs(end.secs()) < old)
        })
    }

    fn permitted(self, row: &Member) -> bool {
        match self {
            Self::Remove => true,
            Self::Deactivate => row.active,
            Self::ToGuest { shorten_to } => {
                !row.guest && (shorten_to.is_none() || self.shortens(row))
            }
            Self::Ends(_) => self.shortens(row),
        }
    }

    fn satisfied(self, row: &Member) -> bool {
        match self {
            Self::Remove => false,
            Self::Deactivate => !row.active,
            Self::ToGuest { .. } => row.guest && !self.shortens(row),
            Self::Ends(_) => !self.shortens(row),
        }
    }
}

#[derive(PartialEq)]
struct Member {
    tenure: Uuid,
    active: bool,
    guest: bool,
    expires: Option<SystemTime>,
    predecessor: Option<Uuid>,
}

struct Applied {
    audit: bool,
    after: Option<Uuid>,
    limit: Option<i64>,
    checksum: Option<Vec<u8>>,
}

#[derive(PartialEq)]
struct Snapshot {
    epoch: i64,
    pending: bool,
    applied: usize,
    owed: usize,
    members: HashMap<ActorId, Member>,
}

// The workspace row serializes both roles. Also bind the physical home on
// each pass. A missing workspace, mixed history or unowned fence is fatal.
fn snapshot(tx: &mut PgDriveTx<'_>, history: &[Receipt]) -> Result<Snapshot, DriveError> {
    let scope = tx.scope;
    let row = tx
        .raw()
        .query_one(
            "SELECT acl_epoch, reconcile_pending FROM workspaces
         WHERE tenant_id=$1 AND workspace_id=$2 AND home_region=$3
           AND current_setting('transaction_isolation')='read committed'
         FOR UPDATE",
            &[
                &scope.tenant_id.0,
                &scope.workspace_id.0,
                &scope.region.as_str(),
            ],
        )
        .map_err(unavailable)?;
    let epoch: i64 = row.get(0);
    let pending: bool = row.get(1);
    let applied = tx
        .raw()
        .query(
            "SELECT entry_id, audit_pending, membership_after, membership_limit, membership_checksum
         FROM drive_ledger_applied
         WHERE tenant_id=$1 AND workspace_id=$2",
            &[&scope.tenant_id.0, &scope.workspace_id.0],
        )
        .map_err(unavailable)?;

    // The admin holds the rows through validation and mutation. The app
    // can only read them. All ordinary writers must lock the workspace first.
    if tx.role == DriveDbRole::Admin {
        tx.raw()
            .query(
                "SELECT principal_id FROM workspace_members WHERE tenant_id=$1 AND workspace_id=$2
             ORDER BY principal_id FOR UPDATE",
                &[&scope.tenant_id.0, &scope.workspace_id.0],
            )
            .map_err(unavailable)?;
    }
    let members = tx
        .raw()
        .query(
            "SELECT principal_id, tenure, active, kind='guest', expires_at FROM workspace_members
         WHERE tenant_id=$1 AND workspace_id=$2",
            &[&scope.tenant_id.0, &scope.workspace_id.0],
        )
        .map_err(unavailable)?;
    validate_snapshot(history, epoch, pending, applied, members)
}

// Recovery and private identity observation use different database roles.
// Keep one interpretation of applied outcomes, tenure chains and expiry caps.
fn validate_snapshot(
    history: &[Receipt],
    epoch: i64,
    pending: bool,
    applied_rows: Vec<Row>,
    member_rows: Vec<Row>,
) -> Result<Snapshot, DriveError> {
    let mut ids: HashMap<Uuid, Applied> = applied_rows
        .iter()
        .map(|r| {
            let record = Applied {
                audit: r.get(1),
                after: r.get(2),
                limit: r.get(3),
                checksum: r.get(4),
            };
            (r.get(0), record)
        })
        .collect();

    let mut members = HashMap::new();
    let mut tenures = HashMap::new();
    for row in member_rows {
        let actor = ActorId(row.get(0));
        let tenure: Uuid = row.get(1);
        if actor.0.is_nil() || tenure.is_nil() || tenures.insert(tenure, actor).is_some() {
            return Err(UNAVAILABLE);
        }
        members.insert(
            actor,
            Member {
                tenure,
                active: row.get(2),
                guest: row.get(3),
                expires: row.try_get(4).map_err(unavailable)?,
                predecessor: None,
            },
        );
    }

    // Only a replay can have a different result UUID from the original write.
    let replayed_through = history.iter().rposition(|e| ids.contains_key(&e.fence_id));
    let mut applied = 0;
    let mut owed = 0;
    let mut owned = false;
    for (i, entry) in history.iter().enumerate() {
        if [Some(entry.tenure), entry.after]
            .into_iter()
            .flatten()
            .any(|id| tenures.get(&id).is_some_and(|actor| *actor != entry.member))
        {
            return Err(UNAVAILABLE);
        }
        if let Some(record) = ids.remove(&entry.id) {
            let audit = record.audit;
            let actual = record.after.ok_or(UNAVAILABLE)?;
            if i != applied
                || (audit && !pending)
                || (!audit && (owed != 0 || epoch < entry.epoch))
                || record.checksum.as_deref() != Some(entry.outcome_checksum(actual).as_slice())
                || record.limit != entry.restriction.end().map(|end| end.secs() as i64)
                || (entry.after.is_none() && !actual.is_nil())
                || (actual != entry.after.unwrap_or_default()
                    && replayed_through.is_none_or(|last| i > last))
                || tenures
                    .get(&actual)
                    .is_some_and(|actor| *actor != entry.member)
            {
                return Err(UNAVAILABLE);
            }
            applied += 1;
            owed += usize::from(audit);
            if let Some(row) = members.get_mut(&entry.member) {
                // Check the original and replayed inputs. A later removal must
                // also reject a resurrected tenure created on this timeline.
                let input = row.tenure == entry.tenure
                    || (row.predecessor.is_some() && row.predecessor == entry.predecessor);
                if (input && !matches!(entry.restriction, Restriction::Ends(_)))
                    || (Some(row.tenure) == entry.after && row.tenure != actual)
                {
                    return Err(UNAVAILABLE);
                }
                if (audit || input || row.tenure == actual) && !entry.restriction.satisfied(row) {
                    return Err(UNAVAILABLE);
                }
                row.predecessor = (row.tenure == actual).then_some(entry.id);
            }
        }
        if let Some(marker) = ids.remove(&entry.fence_id) {
            if marker.after.is_some() || marker.limit.is_some() || marker.checksum.is_some() {
                return Err(UNAVAILABLE);
            }
            match marker.audit {
                true if pending && i + 1 == history.len() => owned = true,
                false if i < applied && owed == 0 => (),
                _ => return Err(UNAVAILABLE),
            }
        }
    }
    if !ids.is_empty()
        || pending != owned
        || (owed > 0 && applied != history.len())
        || (pending && applied == history.len() && owed == 0)
    {
        return Err(UNAVAILABLE);
    }
    Ok(Snapshot {
        epoch,
        pending,
        applied,
        owed,
        members,
    })
}

// No upsert. Missing rows stay absent. Preserve subsecond timestamps and
// never widen a shorter expiry, promote a guest or reactivate an account.
fn restrict_member(
    tx: &mut PgDriveTx<'_>,
    entry: &Receipt,
    replay: bool,
) -> Result<Option<Uuid>, DriveError> {
    let scope = tx.scope;
    if matches!(entry.restriction, Restriction::Remove) {
        tx.acl_remove_member(scope, entry.member)?;
    } else {
        let guest = matches!(entry.restriction, Restriction::ToGuest { .. });
        let deactivate = matches!(entry.restriction, Restriction::Deactivate);
        let end = entry.restriction.end().map(|time| time.secs() as f64);
        tx.raw()
            .execute(
                "UPDATE workspace_members SET
                 kind = CASE WHEN $4 THEN 'guest' ELSE kind END,
                 active = active AND NOT $5,
                 expires_at = least(expires_at, to_timestamp($6::float8))
             WHERE tenant_id=$1 AND workspace_id=$2 AND principal_id=$3",
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &entry.member.0,
                    &guest,
                    &deactivate,
                    &end,
                ],
            )
            .map_err(unavailable)?;
    }
    let after: Option<Uuid> = tx.raw().query_opt(
        "SELECT tenure FROM workspace_members WHERE tenant_id=$1 AND workspace_id=$2 AND principal_id=$3",
        &[&scope.tenant_id.0, &scope.workspace_id.0, &entry.member.0],
    ).map_err(unavailable)?.map(|row| row.get(0));
    let actual = after.unwrap_or_default();
    let checksum = entry.outcome_checksum(actual);
    let limit = entry.restriction.end().map(|end| end.secs() as i64);
    tx.raw()
        .execute(
            "INSERT INTO drive_ledger_applied(tenant_id,workspace_id,entry_id,audit_pending,
                                          membership_after,membership_limit,membership_checksum)
         VALUES ($1,$2,$3,$4,$5,$6,$7)",
            &[
                &scope.tenant_id.0,
                &scope.workspace_id.0,
                &entry.id,
                &replay,
                &actual,
                &limit,
                &checksum.as_slice(),
            ],
        )
        .map_err(unavailable)?;
    Ok(after)
}

fn record_pending(tx: &mut PgDriveTx<'_>, id: Uuid) -> Result<(), DriveError> {
    let scope = tx.scope;
    tx.raw()
        .execute(
            "INSERT INTO drive_ledger_applied(tenant_id,workspace_id,entry_id,audit_pending)
         VALUES ($1,$2,$3,true)",
            &[&scope.tenant_id.0, &scope.workspace_id.0, &id],
        )
        .map_err(unavailable)?;
    Ok(())
}

impl MembershipLedger {
    /// Restrict one exact, independently authorized tenure. Retain the new
    /// head even on an ambiguous SQL commit and reconcile before retrying.
    pub fn revoke_membership(
        &mut self,
        admin: &mut Client,
        member: ActorId,
        tenure: Uuid,
        restriction: Restriction,
    ) -> Result<[u8; 32], DriveError> {
        let _lock = self.lock()?;
        let current = self.current()?;
        let history = self.scan_inventory(current.as_ref())?;
        let login = verify_runtime_login_role(admin, DriveDbRole::Admin)?;
        let mut tx = PgDriveTx::begin(admin, &login, self.scope, true)?;
        let before = snapshot(&mut tx, &history)?;
        let row = before.members.get(&member).ok_or(UNAVAILABLE)?;
        if before.pending
            || before.applied != history.len()
            || row.tenure != tenure
            || !restriction.valid()
            || !restriction.permitted(row)
        {
            return Err(UNAVAILABLE);
        }
        let ids = tx
            .raw()
            .query_one("SELECT gen_random_uuid(), gen_random_uuid()", &[])
            .map_err(unavailable)?;
        let mut entry = Receipt {
            previous: self.head(),
            id: ids.get(0),
            fence_id: ids.get(1),
            predecessor: row.predecessor,
            member,
            tenure,
            after: None,
            restriction,
            epoch: tx.bump_acl_epoch(self.scope)?.0,
        };
        entry.after = restrict_member(&mut tx, &entry, false)?;
        if !entry.valid_transition() {
            return Err(UNAVAILABLE);
        }
        self.append(history.len() + 1, &entry, current.as_ref())?;
        let verified = self.scan()?;
        let after = snapshot(&mut tx, &verified)?;
        if after.pending
            || after.applied != history.len() + 1
            || after
                .members
                .get(&member)
                .is_some_and(|row| !restriction.satisfied(row))
        {
            return Err(UNAVAILABLE);
        }
        tx.commit()?;
        Ok(self.head())
    }

    /// Reconcile a dedicated membership-only workspace. The two verified
    /// logins must point at the same offline regional primary. Never lift
    /// another subsystem's fence or accept an unknown applied ID.
    pub fn reconcile_membership(
        &self,
        app: &mut Client,
        admin: &mut Client,
        operator: ActorId,
        now: UnixTime,
    ) -> Result<(), DriveError> {
        if operator.0.is_nil() || now.secs() > 253_402_300_799 {
            return Err(UNAVAILABLE);
        }
        let _lock = self.lock()?;
        let history = self.scan()?;
        let last = history.last().ok_or(UNAVAILABLE)?;
        let app_login = verify_runtime_login_role(app, DriveDbRole::App)?;
        let admin_login = verify_runtime_login_role(admin, DriveDbRole::Admin)?;
        let scope = self.scope;
        let mut tx = PgDriveTx::begin(app, &app_login, scope, true)?;
        let before = snapshot(&mut tx, &history)?;
        if !before.pending {
            if before.applied == history.len() {
                return tx.commit();
            }
            if !tx
                .raw()
                .query_one(
                    "SELECT drive_reconcile_fence($1,$2)",
                    &[&scope.tenant_id.0, &scope.workspace_id.0],
                )
                .map_err(unavailable)?
                .get::<_, bool>(0)
            {
                return Err(UNAVAILABLE);
            }
            // This marker and the fence commit together. A retry can prove
            // ownership even if no correction has committed yet.
            record_pending(&mut tx, last.fence_id)?;
        }
        tx.commit()?;

        let mut tx = PgDriveTx::begin(admin, &admin_login, scope, true)?;
        let state = snapshot(&mut tx, &history)?;
        if !state.pending || state.applied != before.applied || state.epoch != before.epoch {
            return Err(UNAVAILABLE);
        }
        let mut expected: HashMap<_, _> = state
            .members
            .iter()
            .map(|(&actor, row)| (actor, (row.tenure, row.predecessor)))
            .collect();
        for entry in &history[state.applied..] {
            // A root requires the exact UUID. A successor requires proof
            // that the row came from the same preceding receipt, whether
            // applied by the writer, this replay or a previous replay.
            // A removal leaves no row for a later restriction to affect.
            if let Some((tenure, predecessor)) = expected.remove(&entry.member) {
                if predecessor != entry.predecessor
                    || (predecessor.is_none() && tenure != entry.tenure)
                {
                    return Err(UNAVAILABLE);
                }
            }
            if let Some(next) = restrict_member(&mut tx, entry, true)? {
                expected.insert(entry.member, (next, Some(entry.id)));
            }
        }
        let corrected = snapshot(&mut tx, &history)?;
        if corrected.applied != history.len() || corrected.owed == 0 {
            return Err(UNAVAILABLE);
        }
        tx.commit()?;

        // The corrections and audit debts survive a failed lift. Check the
        // full inventory again and settle the chain in the lift transaction.
        let mut tx = PgDriveTx::begin(app, &app_login, scope, true)?;
        let verified = self.scan()?;
        let state = snapshot(&mut tx, &verified)?;
        if !state.pending
            || state.applied != history.len()
            || state.owed != corrected.owed
            || state.epoch != before.epoch
        {
            return Err(UNAVAILABLE);
        }
        let epoch = state
            .epoch
            .max(last.epoch)
            .checked_add(1)
            .ok_or(UNAVAILABLE)?;
        let mut ids: Vec<_> = history.iter().map(|entry| entry.id).collect();
        ids.push(last.fence_id);
        tx.raw()
            .query_one(
                "SELECT drive_reconcile_lift($1,$2,$3,$4)",
                &[&scope.tenant_id.0, &scope.workspace_id.0, &epoch, &ids],
            )
            .map_err(unavailable)?;
        for _ in 0..state.owed {
            tx.audit_chain_append(scope, "drive.epoch_reconcile", Some(operator), None, now)?;
        }
        tx.commit()
    }
}
