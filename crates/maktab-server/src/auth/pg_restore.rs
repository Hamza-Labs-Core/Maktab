//! The identity ledger on a regional PostgreSQL primary (`migrations/0609_identity_restore`
//! and `0610_identity_restore_fence`).
//!
//! * [`PgIdentityRestore`] is the restore path. It connects as `maktab_identity_restore`,
//!   the only role that may fence the identity store, read which entries it has applied
//!   and lift the fence. [`PgIdentityRestore::open`] runs [`startup`] before anything
//!   serves: a store the database found restored stays fenced; otherwise only the entries
//!   it lacks are made again. The reconcile runs in one transaction: it makes every entry
//!   the database lacks again (each function records its entry as applied), signs out
//!   what was issued before the restore point, moves the checkpoint and lifts the fence.
//!   A failure rolls all of it back and leaves the store fenced, so it can simply run
//!   again.
//! * [`PgIdentityRevocations`] ends a session, a native sign-in, a device, a membership or
//!   a binding as the application role `maktab_app`, under a ledger entry. A sign-out goes
//!   ahead when the ledger is down: it still gets an entry id, which no ledger entry
//!   names, because the database refuses a revocation without one. Its receipt is kept
//!   apart from the ones of lasting changes (`migrations/0913_signout_receipts`), so it
//!   can neither stand in for one nor look like one whose ledger entry was lost.
//!
//! Neither writes an identity table directly: every change goes through a restricted
//! function.

mod regional;

use super::ledger::{
    reconcile_region, startup, Durability, IdentityLedgerEntry, IdentityLedgerSink,
    IdentityReconcile, IdentityRecorder, IdentityRestore, IdentityRevocation, RegionalBindingScope,
    Startup, CHECKPOINT_MARGIN_SECS,
};
use super::store::StoreError;
use crate::db::{
    RolePosture, APP_SERVICE_ROLE, BEGIN_APP_TRANSACTION_SQL,
    BEGIN_IDENTITY_RESTORE_TRANSACTION_SQL, IDENTITY_RESTORE_SERVICE_ROLE,
    RUNTIME_ROLE_POSTURE_SQL,
};
use maktab_crypto::Mac32;
use maktab_protocol::auth::UnixTime;
use maktab_protocol::{HomeRegion, TenantId};
use postgres::{Client, Transaction};
use std::collections::{BTreeSet, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime};
use uuid::Uuid;

fn unavailable<E>(_: E) -> StoreError {
    StoreError::Unavailable
}

/// Refuse a login that is not an unprivileged, `NOINHERIT` member of exactly
/// `service_role` ([`RolePosture::verify`]).
fn verify_posture(client: &mut Client, service_role: &str) -> Result<(), StoreError> {
    let row = client
        .query_one(RUNTIME_ROLE_POSTURE_SQL, &[&service_role])
        .map_err(unavailable)?;
    RolePosture {
        login_privileged: row.get(0),
        login_inherits: row.get(1),
        member_of: row.get(2),
        disallowed_grants: row.get(3),
        direct_grants: row.get(4),
        login_owns: row.get(5),
        service_privileged: row.get(6),
        service_memberships: row.get(7),
        service_owns: row.get(8),
    }
    .verify(service_role)
    .map_err(unavailable)
}

fn begin<'a>(client: &'a mut Client, sql: &str) -> Result<Transaction<'a>, StoreError> {
    let mut tx = client.transaction().map_err(unavailable)?;
    tx.batch_execute(sql).map_err(unavailable)?;
    Ok(tx)
}

fn timestamp(at: UnixTime) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(at.secs())
}

fn unix(at: SystemTime) -> UnixTime {
    UnixTime(
        at.duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |since| since.as_secs()),
    )
}

fn bind(tx: &mut Transaction<'_>, tenant: TenantId) -> Result<(), StoreError> {
    tx.execute(
        "SELECT pg_catalog.set_config('maktab.tenant_id', $1, true)",
        &[&tenant.0.to_string()],
    )
    .map(|_| ())
    .map_err(unavailable)
}

/// Make `revocation` in the database under the ledger entry `entry_id`, through its
/// restricted function, which records the entry as applied.
fn apply(
    tx: &mut Transaction<'_>,
    entry_id: Uuid,
    revocation: &IdentityRevocation,
) -> Result<(), StoreError> {
    let id = entry_id;
    let done = match revocation {
        IdentityRevocation::Session { tenant, handle_mac } => {
            bind(tx, *tenant)?;
            tx.execute(
                "SELECT count(*) FROM auth_revoke_session($1, $2)",
                &[&handle_mac.as_bytes().as_slice(), &id],
            )
        }
        IdentityRevocation::SessionsForSid { issuer, sid_mac } => tx.execute(
            "SELECT count(*) FROM auth_revoke_sessions_for_sid($1, $2, $3)",
            &[&issuer.as_str(), &sid_mac.as_bytes().as_slice(), &id],
        ),
        IdentityRevocation::RegionalMember {
            tenant,
            actor,
            tenure,
            status,
            ..
        } => {
            bind(tx, *tenant)?;
            tx.execute(
                "SELECT public.auth_end_membership($1, $2, $3, $4)",
                &[&tenant.0, &actor.0, &status.as_str(), &id],
            )
            .map_err(unavailable)?;
            return regional::transition(tx, *tenant, *actor, *tenure, *status, true);
        }
        IdentityRevocation::Member {
            tenant,
            actor,
            status,
        } => {
            bind(tx, *tenant)?;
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
            bind(tx, *tenant)?;
            let version = i64::try_from(*binding_ver).map_err(unavailable)?;
            tx.execute(
                "SELECT auth_lower_binding($1, $2, $3, $4)",
                &[&tenant.0, &version, enabled, &id],
            )
        }
        IdentityRevocation::RegionalBinding(binding) => tx.execute(
            "SELECT public.auth_replay_regional_binding($1, $2, $3, $4, $5, $6, $7)",
            &[
                &id,
                &binding.enrollment_id,
                &binding.issuer.as_str(),
                &binding.client_id.as_str(),
                &binding.auth_user_id,
                &binding.actor.0,
                &binding.oidc_sub.as_str(),
            ],
        ),
        IdentityRevocation::Family { tenant, family } => {
            bind(tx, *tenant)?;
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
            bind(tx, *tenant)?;
            tx.execute(
                "SELECT count(*) FROM auth_revoke_device($1, $2, $3)",
                &[&tenant.0, &device.0, &id],
            )
        }
    };
    done.map(|_| ()).map_err(unavailable)
}

/// What the receipt of an entry is found by. A sign-out needs one of its own kind; `None`
/// is a lasting change, which only `auth_ledger_applied` accounts for.
type ReceiptKey = (Uuid, Option<&'static str>);

fn receipt_key(entry: &IdentityLedgerEntry) -> ReceiptKey {
    let kind = match entry.revocation.durability() {
        Durability::SignOut => Some(entry.revocation.kind()),
        Durability::Required => None,
    };
    (entry.entry_id, kind)
}

/// The ids of the lasting changes among `entries`.
fn lasting_ids(entries: &[&IdentityLedgerEntry]) -> Vec<Uuid> {
    entries
        .iter()
        .filter(|entry| entry.revocation.durability() == Durability::Required)
        .map(|entry| entry.entry_id)
        .collect()
}

/// The identity tables of one region's primary, for the restore path.
pub struct PgIdentityRestore {
    region: HomeRegion,
    client: Mutex<Client>,
    ledger: Arc<dyn IdentityLedgerSink>,
}

impl PgIdentityRestore {
    /// Open the restore path on `client`, a `NOINHERIT` login whose only membership is
    /// `maktab_identity_restore`, and run [`startup`] against the region's `ledger` before
    /// anything serves. A ledger that cannot be read fails it.
    pub fn open(
        region: HomeRegion,
        mut client: Client,
        ledger: Arc<dyn IdentityLedgerSink>,
        now: UnixTime,
    ) -> Result<(Self, Startup), StoreError> {
        verify_posture(&mut client, IDENTITY_RESTORE_SERVICE_ROLE)?;
        if ledger.region() != region {
            return Err(StoreError::Unavailable);
        }
        let this = Self {
            region,
            client: Mutex::new(client),
            ledger,
        };
        let started = startup(&this, this.ledger.as_ref(), now)?;
        Ok((this, started))
    }

    /// Run the restore reconcile against the region's ledger, from the checkpoint.
    pub fn reconcile(&self, now: UnixTime) -> Result<IdentityReconcile, StoreError> {
        reconcile_region(&[self as &dyn IdentityRestore], self.ledger.as_ref(), now)
    }

    fn client(&self) -> MutexGuard<'_, Client> {
        self.client
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// This region's entries, oldest first, each receipt once. A sign-out that shares an
    /// id with a lasting change must not hide it.
    fn entries<'a>(
        &self,
        ledger: &'a [IdentityLedgerEntry],
    ) -> Result<Vec<&'a IdentityLedgerEntry>, StoreError> {
        // IdentityRestore also accepts caller-provided slices. A stale or partial
        // slice must never borrow a complete ledger's ability to lift the fence.
        if self.ledger.requires_full_replay() && self.ledger.read_all()? != ledger {
            return Err(StoreError::Unavailable);
        }
        let mut seen = HashSet::new();
        let mut entries: Vec<&IdentityLedgerEntry> = ledger
            .iter()
            .filter(|entry| entry.region == self.region && seen.insert(receipt_key(entry)))
            .collect();
        entries.sort_by_key(|entry| entry.revoked_at);
        Ok(entries)
    }

    fn replay_checkpoint(&self, newest: Option<UnixTime>) -> Option<SystemTime> {
        newest
            .filter(|_| !self.ledger.requires_full_replay())
            .map(|at| timestamp(UnixTime(at.secs().saturating_sub(CHECKPOINT_MARGIN_SECS))))
    }

    fn applied(tx: &mut Transaction<'_>, ids: &[Uuid]) -> Result<HashSet<Uuid>, StoreError> {
        let ids = ids.to_vec();
        tx.query("SELECT * FROM auth_ledger_applied_ids($1)", &[&ids])
            .map(|rows| rows.iter().map(|row| row.get(0)).collect())
            .map_err(unavailable)
    }

    /// Which sign-outs of `entries` the database has made. Without any it asks nothing, so
    /// a ledger of lasting changes alone also works before migration 0913.
    fn signed_out(
        tx: &mut Transaction<'_>,
        entries: &[&IdentityLedgerEntry],
    ) -> Result<HashSet<ReceiptKey>, StoreError> {
        let wanted: HashSet<ReceiptKey> = entries
            .iter()
            .map(|entry| receipt_key(entry))
            .filter(|(_, kind)| kind.is_some())
            .collect();
        if wanted.is_empty() {
            return Ok(wanted);
        }
        let (ids, kinds): (Vec<Uuid>, Vec<&str>) = wanted
            .iter()
            .filter_map(|(id, kind)| kind.map(|kind| (*id, kind)))
            .unzip();
        let found: HashSet<(Uuid, String)> = tx
            .query(
                "SELECT entry_id, entry_kind FROM public.auth_signout_applied_ids($1, $2)",
                &[&ids, &kinds],
            )
            .map_err(unavailable)?
            .iter()
            .map(|row| (row.get(0), row.get(1)))
            .collect();
        Ok(wanted
            .into_iter()
            .filter(|(id, kind)| kind.is_some_and(|kind| found.contains(&(*id, kind.to_owned()))))
            .collect())
    }

    fn pending(tx: &mut Transaction<'_>) -> Result<bool, StoreError> {
        tx.query_one("SELECT auth_restore_pending()", &[])
            .map(|row| row.get(0))
            .map_err(unavailable)
    }

    /// Make every entry the database lacks again. How many.
    fn redo_missing(
        &self,
        tx: &mut Transaction<'_>,
        entries: &[&IdentityLedgerEntry],
    ) -> Result<usize, StoreError> {
        // The checkpoint and fence cover the whole primary. Check the snapshot
        // in this transaction before even the first replay, including on an
        // empty or already applied history.
        let scope = self.ledger.regional_binding_scope();
        if !matches!(scope, RegionalBindingScope::SingleTenant { .. })
            && entries
                .iter()
                .any(|e| matches!(e.revocation, IdentityRevocation::RegionalMember { .. }))
        {
            return Err(StoreError::Unavailable);
        }
        let covered: bool = match scope {
            RegionalBindingScope::Unsupported => {
                let present: bool = tx
                    .query_one("SELECT public.auth_has_regional_bindings()", &[])
                    .map_err(unavailable)?
                    .get(0);
                !present
                    && !entries.iter().any(|entry| {
                        matches!(entry.revocation, IdentityRevocation::RegionalBinding(_))
                    })
            }
            RegionalBindingScope::SingleTenant { tenant, .. } => {
                // Re-read under the restore lock, including for an empty history.
                self.regional_history(tx, tenant, true)?
                    .iter()
                    .eq(entries.iter().copied())
            }
            RegionalBindingScope::RegionWide => true,
        };
        if !covered {
            return Err(StoreError::Unavailable);
        }
        let ids = lasting_ids(entries);
        let mut applied = Self::signed_out(tx, entries)?;
        applied.extend(Self::applied(tx, &ids)?.into_iter().map(|id| (id, None)));
        let mut ordered;
        let replay = if matches!(scope, RegionalBindingScope::SingleTenant { .. }) {
            ordered = entries.to_vec();
            // Keep binding order stable. A clock adjustment must never put a
            // removal ahead of the suspension it escalates.
            ordered.sort_by_key(|entry| match entry.revocation {
                IdentityRevocation::RegionalMember { sequence, .. } => sequence,
                _ => 0,
            });
            ordered.as_slice()
        } else {
            entries
        };
        let mut redone = 0;
        for entry in replay {
            if !applied.contains(&receipt_key(entry)) {
                apply(tx, entry.entry_id, &entry.revocation)?;
                redone += 1;
            }
        }
        // `auth_restore_lift` checks the lasting changes. Every sign-out needs its own
        // receipt as well before the checkpoint may pass it.
        let signed_out = Self::signed_out(tx, entries)?;
        if entries
            .iter()
            .map(|entry| receipt_key(entry))
            .any(|key| key.1.is_some() && !signed_out.contains(&key))
        {
            return Err(StoreError::Unavailable);
        }
        if let RegionalBindingScope::SingleTenant { tenant, .. } = scope {
            let confirmed = self.regional_history(tx, tenant, true)?;
            if !confirmed.iter().eq(entries.iter().copied())
                || Self::applied(tx, &ids)?.len() != ids.len()
            {
                return Err(StoreError::Unavailable);
            }
        }
        Ok(redone)
    }
}

impl IdentityRestore for PgIdentityRestore {
    fn mark_restored(&self) -> Result<(), StoreError> {
        let mut client = self.client();
        let mut tx = begin(&mut client, BEGIN_IDENTITY_RESTORE_TRANSACTION_SQL)?;
        tx.execute("SELECT auth_restore_fence()", &[])
            .map_err(unavailable)?;
        tx.commit().map_err(unavailable)
    }

    fn fenced(&self) -> Result<bool, StoreError> {
        let mut client = self.client();
        let mut tx = begin(&mut client, BEGIN_IDENTITY_RESTORE_TRANSACTION_SQL)?;
        let pending = Self::pending(&mut tx)?;
        tx.commit().map_err(unavailable)?;
        Ok(pending)
    }

    fn checkpoint(&self) -> Result<Option<UnixTime>, StoreError> {
        let mut client = self.client();
        let mut tx = begin(&mut client, BEGIN_IDENTITY_RESTORE_TRANSACTION_SQL)?;
        let at: Option<SystemTime> = tx
            .query_one("SELECT auth_restore_checkpoint()", &[])
            .map_err(unavailable)?
            .get(0);
        tx.commit().map_err(unavailable)?;
        Ok(at.map(unix))
    }

    fn apply_missing(
        &self,
        ledger: &[IdentityLedgerEntry],
        _now: UnixTime,
    ) -> Result<Option<usize>, StoreError> {
        let entries = self.entries(ledger)?;
        let checkpoint = self.replay_checkpoint(entries.iter().map(|entry| entry.revoked_at).max());
        let mut client = self.client();
        let mut tx = begin(&mut client, BEGIN_IDENTITY_RESTORE_TRANSACTION_SQL)?;
        if Self::pending(&mut tx)? {
            return Ok(None);
        }
        let redone = self.redo_missing(&mut tx, &entries)?;
        let advanced: bool = tx
            .query_one("SELECT auth_restore_advance($1)", &[&checkpoint])
            .map_err(unavailable)?
            .get(0);
        if !advanced {
            return Ok(None);
        }
        tx.commit().map_err(unavailable)?;
        Ok(Some(redone))
    }

    fn reconcile_identity(
        &self,
        ledger: &[IdentityLedgerEntry],
        _now: UnixTime,
    ) -> Result<IdentityReconcile, StoreError> {
        let entries = self.entries(ledger)?;
        let newest = entries.iter().map(|entry| entry.revoked_at).max();
        let checkpoint = self.replay_checkpoint(newest);
        let newest = newest.map(timestamp);
        let mut client = self.client();
        let mut tx = begin(&mut client, BEGIN_IDENTITY_RESTORE_TRANSACTION_SQL)?;
        let redone = self.redo_missing(&mut tx, &entries)?;
        let advanced: bool = tx
            .query_one("SELECT auth_restore_advance($1)", &[&checkpoint])
            .map_err(unavailable)?
            .get(0);
        if advanced {
            tx.commit().map_err(unavailable)?;
            return Ok(IdentityReconcile {
                redone,
                ..IdentityReconcile::default()
            });
        }
        let ids: Vec<Uuid> = lasting_ids(&entries)
            .into_iter()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let signed_out: i64 = tx
            .query_one(
                "SELECT auth_restore_lift($1, $2, $3)",
                &[&newest, &ids, &checkpoint],
            )
            .map_err(unavailable)?
            .get(0);
        tx.commit().map_err(unavailable)?;
        Ok(IdentityReconcile {
            redone,
            signed_out: usize::try_from(signed_out).unwrap_or(usize::MAX),
            lifted: true,
        })
    }
}

/// What a refresh secret's rotation did (`auth_rotate_refresh`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RefreshRotation {
    Rotated,
    /// The secret was spent before: its native sign-in is ended.
    Reused,
    Invalid,
}

/// Ending sessions, native sign-ins, devices, memberships and bindings on a regional
/// primary, as `maktab_app`, each under an identity ledger entry.
pub struct PgIdentityRevocations {
    client: Mutex<Client>,
    recorder: IdentityRecorder,
}

impl PgIdentityRevocations {
    /// `client` is a `NOINHERIT` login whose only membership is `maktab_app`.
    pub fn new(mut client: Client, recorder: IdentityRecorder) -> Result<Self, StoreError> {
        verify_posture(&mut client, APP_SERVICE_ROLE)?;
        Ok(Self {
            client: Mutex::new(client),
            recorder,
        })
    }

    fn client(&self) -> MutexGuard<'_, Client> {
        self.client
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// End what `revocation` names: the ledger entry first, then the change, which
    /// records the entry as applied in the same transaction. A sign-out goes ahead when
    /// the ledger is down; anything else is refused until the ledger takes it.
    pub fn revoke(&self, revocation: IdentityRevocation, now: UnixTime) -> Result<(), StoreError> {
        // A failed SQL call would still leave a durable instruction for startup.
        // Never let the application writer append a regional removal.
        if matches!(
            revocation,
            IdentityRevocation::RegionalBinding(_) | IdentityRevocation::RegionalMember { .. }
        ) {
            return Err(StoreError::Unavailable);
        }
        let mut client = self.client();
        let mut tx = begin(&mut client, BEGIN_APP_TRANSACTION_SQL)?;
        let entry = self
            .recorder
            .record(&mut HashSet::new(), revocation.clone(), now)?;
        apply(&mut tx, entry, &revocation)?;
        tx.commit().map_err(unavailable)
    }

    /// Rotate the refresh secret `presented` of the installation `jkt` to `successor`. A
    /// secret spent before is reuse: its native sign-in ends, under a ledger entry when
    /// the ledger takes one.
    pub fn rotate_refresh(
        &self,
        presented: &Mac32,
        jkt: &[u8],
        successor: &Mac32,
        now: UnixTime,
    ) -> Result<RefreshRotation, StoreError> {
        let mut client = self.client();
        let mut tx = begin(&mut client, BEGIN_APP_TRANSACTION_SQL)?;
        let presented = presented.as_bytes().as_slice();
        let Some(found) = tx
            .query_opt(
                "SELECT tenant_id, family_id FROM auth_find_refresh($1)",
                &[&presented],
            )
            .map_err(unavailable)?
        else {
            return Ok(RefreshRotation::Invalid);
        };
        let (tenant, family): (Uuid, Uuid) = (found.get(0), found.get(1));
        let entry = self.recorder.entry_id()?;
        let outcome: String = tx
            .query_one(
                "SELECT auth_rotate_refresh($1, $2, $3, $4)",
                &[&presented, &jkt, &successor.as_bytes().as_slice(), &entry],
            )
            .map_err(unavailable)?
            .get(0);
        let rotation = match outcome.as_str() {
            "rotated" => RefreshRotation::Rotated,
            "reused" => {
                self.recorder.append(
                    entry,
                    IdentityRevocation::Family {
                        tenant: TenantId(tenant),
                        family,
                    },
                    now,
                )?;
                RefreshRotation::Reused
            }
            _ => RefreshRotation::Invalid,
        };
        tx.commit().map_err(unavailable)?;
        Ok(rotation)
    }
}
