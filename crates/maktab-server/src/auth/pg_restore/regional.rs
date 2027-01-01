//! Inactive offline operations. The private entry points have no runtime grant.

use super::{apply, begin, unavailable, PgIdentityRestore, BEGIN_IDENTITY_RESTORE_TRANSACTION_SQL};
#[cfg(unix)]
use crate::auth::inventory::{HistoryInventory, Inventories, TrustedInventories};
use crate::auth::ledger::{
    validate_regional_history, IdentityLedgerEntry, IdentityRecorder, IdentityRevocation,
    RegionalBindingRemoval, RegionalBindingScope,
};
use crate::auth::regional_identity::VerifiedRegionalIdentity;
use crate::auth::store::StoreError;
use crate::auth::MemberStatus;
#[cfg(unix)]
use crate::clock::Clock;
#[cfg(unix)]
use crate::drive::pg::membership::MembershipLedger;
use maktab_crypto::OsRandom;
use maktab_protocol::auth::{registered_client, ClientId, Issuer, RegisteredClient, UnixTime};
#[cfg(unix)]
use maktab_protocol::drive::DriveScope;
use maktab_protocol::{ActorId, TenantId};
use postgres::Transaction;
use std::sync::Arc;
use uuid::Uuid;

const UNAVAILABLE: StoreError = StoreError::Unavailable;

pub(super) fn transition(
    tx: &mut Transaction<'_>,
    tenant: TenantId,
    actor: ActorId,
    tenure: Uuid,
    status: MemberStatus,
    applied: bool,
) -> Result<(), StoreError> {
    let valid: bool = tx
        .query_one(
            "SELECT public.auth_org_transition($1,$2,$3,$4,$5)",
            &[&tenant.0, &actor.0, &tenure, &status.as_str(), &applied],
        )
        .map_err(unavailable)?
        .get(0);
    valid.then_some(()).ok_or(UNAVAILABLE)
}

impl PgIdentityRestore {
    // Acquire the restore lock before the listing, even during fenced replay.
    // Only replay may consume an unapplied suffix. No cursor advances here.
    pub(super) fn regional_history(
        &self,
        tx: &mut Transaction<'_>,
        tenant: TenantId,
        replay: bool,
    ) -> Result<Vec<IdentityLedgerEntry>, StoreError> {
        self.locked_history(tx, tenant, replay, || self.ledger.read_all())
    }

    fn locked_history(
        &self,
        tx: &mut Transaction<'_>,
        tenant: TenantId,
        replay: bool,
        read: impl FnOnce() -> Result<Vec<IdentityLedgerEntry>, StoreError>,
    ) -> Result<Vec<IdentityLedgerEntry>, StoreError> {
        let RegionalBindingScope::SingleTenant {
            tenant: org,
            client,
        } = self.ledger.regional_binding_scope()
        else {
            return Err(UNAVAILABLE);
        };
        if org != tenant
            || tenant.0.is_nil()
            || self.ledger.region() != self.region
            || registered_client(client.environment, self.region) != Some(client)
            || !self.ledger.requires_full_replay()
            || !self.ledger.supports_regional_bindings()
        {
            return Err(UNAVAILABLE);
        }
        let ready: bool = tx
            .query_one("SELECT public.auth_restore_advance(NULL)", &[])
            .map_err(unavailable)?
            .get(0);
        if !ready && !replay {
            return Err(UNAVAILABLE);
        }
        let history = read()?;
        validate_regional_history(&history, tenant, client)?;
        let ids: Vec<_> = history.iter().map(|entry| entry.entry_id).collect();
        let applied = Self::applied(tx, &ids)?;
        if !replay && applied.len() != ids.len() {
            return Err(UNAVAILABLE);
        }
        let mut members = Vec::new();
        let mut removed = Vec::new();
        let mut newest = 0_i64;
        let mut disabled = 0_i64;
        for entry in &history {
            let done = applied.contains(&entry.entry_id);
            match &entry.revocation {
                IdentityRevocation::RegionalMember {
                    actor,
                    tenure,
                    sequence,
                    ..
                } => {
                    members.push((*sequence, actor.0, *tenure, done));
                }
                IdentityRevocation::RegionalBinding(prior) if done => {
                    removed.push(prior.enrollment_id)
                }
                IdentityRevocation::Binding {
                    binding_ver,
                    enabled,
                    ..
                } if done => {
                    let version = i64::try_from(*binding_ver).map_err(unavailable)?;
                    newest = newest.max(version);
                    if !enabled {
                        disabled = disabled.max(version);
                    }
                }
                _ => {}
            }
        }
        members.sort_unstable_by_key(|m| m.0);
        let mut revoked = Vec::new();
        let mut pending_actors = Vec::new();
        let mut pending_tenures = Vec::new();
        for (_, actor, tenure, done) in members {
            if done {
                if !pending_actors.is_empty() {
                    return Err(UNAVAILABLE);
                }
                revoked.push(tenure);
            } else {
                pending_actors.push(actor);
                pending_tenures.push(tenure);
            }
        }
        let covered: bool = tx
            .query_one(
                "SELECT public.auth_lock_org_history($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12)",
                &[
                    &tenant.0,
                    &self.region.as_str(),
                    &client.environment.as_str(),
                    &client.issuer,
                    &client.client_id,
                    &ids,
                    &revoked,
                    &pending_actors,
                    &pending_tenures,
                    &removed,
                    &newest,
                    &disabled,
                ],
            )
            .map_err(unavailable)?
            .get(0);
        covered.then_some(history).ok_or(UNAVAILABLE)
    }

    /// End one independently authorized organization tenure during exclusive
    /// offline maintenance. After an ambiguous append run startup before retry.
    pub fn revoke_org_membership(
        &self,
        tenant: TenantId,
        actor: ActorId,
        tenure: Uuid,
        status: MemberStatus,
        now: UnixTime,
    ) -> Result<(), StoreError> {
        if actor.0.is_nil() || tenure.is_nil() || status == MemberStatus::Active {
            return Err(UNAVAILABLE);
        }
        let mut connection = self.client();
        let mut tx = begin(&mut connection, BEGIN_IDENTITY_RESTORE_TRANSACTION_SQL)?;
        let history = self.regional_history(&mut tx, tenant, false)?;
        let mut sequence = 1;
        for entry in &history {
            if let IdentityRevocation::RegionalMember {
                actor: prior,
                tenure: old,
                status: target,
                ..
            } = entry.revocation
            {
                if old == tenure {
                    if prior != actor || target != status {
                        return Err(UNAVAILABLE);
                    }
                    transition(&mut tx, tenant, actor, tenure, status, true)?;
                    return tx.commit().map_err(unavailable);
                }
                sequence += 1;
            }
        }
        transition(&mut tx, tenant, actor, tenure, status, false)?;
        let revocation = IdentityRevocation::RegionalMember {
            tenant,
            actor,
            tenure,
            status,
            sequence,
        };
        self.append_and_apply(&mut tx, tenant, &history, revocation, now)?;
        tx.commit().map_err(unavailable)
    }

    fn append_and_apply(
        &self,
        tx: &mut Transaction<'_>,
        tenant: TenantId,
        history: &[IdentityLedgerEntry],
        revocation: IdentityRevocation,
        now: UnixTime,
    ) -> Result<(), StoreError> {
        let recorder = IdentityRecorder::new(self.ledger.clone(), Arc::new(OsRandom));
        let id = recorder.entry_id()?;
        if !Self::applied(tx, &[id])?.is_empty() {
            return Err(UNAVAILABLE);
        }
        recorder.append(id, revocation.clone(), now)?;
        let confirmed = self.regional_history(tx, tenant, true)?;
        let receipt = confirmed
            .iter()
            .find(|entry| entry.entry_id == id)
            .ok_or(UNAVAILABLE)?;
        if receipt.region != self.region
            || receipt.revoked_at != now
            || receipt.revocation != revocation
            || !confirmed.iter().filter(|e| e.entry_id != id).eq(history)
        {
            return Err(UNAVAILABLE);
        }
        apply(tx, id, &revocation)?;
        if self.regional_history(tx, tenant, false)? != confirmed {
            return Err(UNAVAILABLE);
        }
        Ok(())
    }

    fn regional_client(
        &self,
        tenant: TenantId,
        evidence: &VerifiedRegionalIdentity,
        now: UnixTime,
    ) -> Result<RegisteredClient, StoreError> {
        let client = evidence.registration();
        let expected = RegionalBindingScope::SingleTenant { tenant, client };
        if tenant.0.is_nil()
            || !evidence.current_at(now)
            || registered_client(client.environment, self.region) != Some(client)
            || self.ledger.region() != self.region
            || self.ledger.regional_binding_scope() != expected
            || !self.ledger.requires_full_replay()
            || !self.ledger.supports_regional_bindings()
        {
            return Err(UNAVAILABLE);
        }
        Ok(client)
    }

    /// Observe one existing membership during exclusive offline maintenance.
    /// Supply the deployment scope and original sign-in binding version from
    /// trusted state, the dedicated Drive ledger and a rollback-independent
    /// authority covering both inventories through the last durable append.
    /// Success describes one database snapshot only. Never use it for admission.
    #[cfg(unix)]
    pub fn check_regional_membership(
        &self,
        scope: DriveScope,
        drive: &MembershipLedger,
        inventories: &dyn TrustedInventories,
        binding_ver: u64,
        evidence: &VerifiedRegionalIdentity,
        clock: &dyn Clock,
    ) -> Result<(), StoreError> {
        let tenant = scope.tenant_id;
        let client = self.regional_client(tenant, evidence, clock.now())?;
        let version = i64::try_from(binding_ver).map_err(unavailable)?;
        if scope.region != self.region || scope.workspace_id.0.is_nil() || version == 0 {
            return Err(UNAVAILABLE);
        }
        let mut connection = self.client();
        let mut tx = begin(&mut connection, BEGIN_IDENTITY_RESTORE_TRANSACTION_SQL)?;
        let current = || {
            let pair = Inventories::read(inventories, client.environment, scope)?;
            let now = clock.now();
            if !evidence.current_at(now) || !pair.current_at(now) {
                return Err(UNAVAILABLE);
            }
            Ok(pair)
        };
        let before = current()?;
        let identity = self.membership_history(
            &mut tx,
            tenant,
            client,
            binding_ver,
            &before.identity.inventory,
        )?;
        tx.query_one(
            "SELECT pg_catalog.set_config('maktab.tenant_id', $1, true),
                    pg_catalog.set_config('maktab.workspace_id', $2, true),
                    pg_catalog.set_config('maktab.region', $3, true)",
            &[
                &tenant.0.to_string(),
                &scope.workspace_id.0.to_string(),
                &scope.region.as_str(),
            ],
        )
        .map_err(unavailable)?;
        let observation = drive
            .observe(&mut tx, scope, &before.drive.inventory)
            .map_err(unavailable)?;
        // Either scan may have taken us past the exchange lifetime. Recheck
        // both inventories under their locks, then resolve the actor and
        // check both live memberships (including expiry) in one statement.
        let after = current()?;
        if !before.matches(&after)
            || self.membership_history(
                &mut tx,
                tenant,
                client,
                binding_ver,
                &after.identity.inventory,
            )? != identity
        {
            return Err(UNAVAILABLE);
        }
        observation
            .recheck(&mut tx, &after.drive.inventory)
            .map_err(unavailable)?;
        let (newest, removed) = identity;
        let matched: bool = tx
            .query_one(
                "SELECT public.auth_matches_regional_member($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)",
                &[
                    &tenant.0,
                    &scope.workspace_id.0,
                    &scope.region.as_str(),
                    &client.environment.as_str(),
                    &client.issuer,
                    &client.client_id,
                    &evidence.auth_user_id().expose(),
                    &evidence.subject().as_str(),
                    &version,
                    &newest,
                    &removed,
                ],
            )
            .map_err(unavailable)?
            .get(0);
        if !matched {
            return Err(UNAVAILABLE);
        }
        tx.commit().map_err(unavailable)?;
        let now = clock.now();
        if !evidence.current_at(now) || !before.current_at(now) || !after.current_at(now) {
            return Err(UNAVAILABLE);
        }
        Ok(())
    }

    // Applied receipts alone cannot rule out restored settings older than
    // their binding version or an enrollment resurrected with its old ID.
    #[cfg(unix)]
    fn membership_history(
        &self,
        tx: &mut Transaction<'_>,
        tenant: TenantId,
        client: RegisteredClient,
        binding_ver: u64,
        expected: &HistoryInventory,
    ) -> Result<(i64, Vec<Uuid>), StoreError> {
        let history = self.locked_history(tx, tenant, false, || {
            self.ledger.read_verified(expected).map_err(unavailable)
        })?;
        let mut newest = 0;
        let mut removed = Vec::new();
        for entry in history {
            if entry.region != client.region {
                return Err(UNAVAILABLE);
            }
            match entry.revocation {
                IdentityRevocation::Binding {
                    tenant: org,
                    binding_ver: recorded,
                    enabled,
                } if org == tenant => {
                    if recorded > binding_ver || (recorded == binding_ver && !enabled) {
                        return Err(UNAVAILABLE);
                    }
                    newest = newest.max(i64::try_from(recorded).map_err(unavailable)?);
                }
                IdentityRevocation::RegionalMember { .. } => {}
                IdentityRevocation::RegionalBinding(prior)
                    if prior.issuer.as_str() == client.issuer
                        && prior.client_id.as_str() == client.client_id =>
                {
                    removed.push(prior.enrollment_id);
                }
                _ => return Err(UNAVAILABLE),
            }
        }
        Ok((newest, removed))
    }

    /// Remove exactly one previously authorized enrollment. The offline caller
    /// supplies the deployment tenant and the original actor and enrollment IDs
    /// independently of a current verified exchange. No lookup by subject alone.
    /// Requires exclusive maintenance and independent inventory verification.
    pub fn remove_regional_binding(
        &self,
        tenant: TenantId,
        actor: ActorId,
        enrollment_id: Uuid,
        evidence: &VerifiedRegionalIdentity,
        now: UnixTime,
    ) -> Result<(), StoreError> {
        let client = self.regional_client(tenant, evidence, now)?;
        if actor.0.is_nil() || enrollment_id.is_nil() {
            return Err(UNAVAILABLE);
        }
        let binding = RegionalBindingRemoval {
            enrollment_id,
            issuer: Issuer::registered(client.environment),
            client_id: ClientId::configured(client.client_id).map_err(unavailable)?,
            auth_user_id: evidence.auth_user_id().expose().to_owned(),
            actor,
            oidc_sub: evidence.subject().clone(),
        };
        let mut connection = self.client();
        let mut tx = begin(&mut connection, BEGIN_IDENTITY_RESTORE_TRANSACTION_SQL)?;
        let present = |tx: &mut Transaction<'_>| {
            tx.query_one(
                "SELECT public.auth_lock_regional_removal($1,$2,$3,$4,$5,$6,$7,$8,$9)",
                &[
                    &tenant.0,
                    &client.region.as_str(),
                    &client.environment.as_str(),
                    &enrollment_id,
                    &client.issuer,
                    &client.client_id,
                    &evidence.auth_user_id().expose(),
                    &actor.0,
                    &evidence.subject().as_str(),
                ],
            )
            .map(|row| row.get::<_, bool>(0))
            .map_err(unavailable)
        };
        let exists = present(&mut tx)?;
        let history = self.regional_history(&mut tx, tenant, false)?;
        let recorded = Self::already_removed(&history, &binding)?;
        if exists == recorded {
            // An unknown enrollment or a row resurrected despite an applied receipt.
            return Err(UNAVAILABLE);
        }
        if exists {
            self.append_and_apply(
                &mut tx,
                tenant,
                &history,
                IdentityRevocation::RegionalBinding(binding),
                now,
            )?;
            if present(&mut tx)? {
                return Err(UNAVAILABLE);
            }
        }
        tx.commit().map_err(unavailable)
    }

    fn already_removed(
        history: &[IdentityLedgerEntry],
        binding: &RegionalBindingRemoval,
    ) -> Result<bool, StoreError> {
        let mut recorded = false;
        for entry in history {
            let IdentityRevocation::RegionalBinding(prior) = &entry.revocation else {
                continue;
            };
            if prior.enrollment_id != binding.enrollment_id {
                continue;
            }
            if prior != binding {
                return Err(UNAVAILABLE);
            }
            recorded = true;
        }
        Ok(recorded)
    }
}
