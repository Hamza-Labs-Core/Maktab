//! Inactive offline operations. The private entry points have no runtime grant.

use super::{apply, begin, unavailable, PgIdentityRestore, BEGIN_IDENTITY_RESTORE_TRANSACTION_SQL};
use crate::auth::ledger::{
    IdentityLedgerEntry, IdentityRecorder, IdentityRevocation, RegionalBindingRemoval,
    RegionalBindingScope,
};
use crate::auth::regional_identity::VerifiedRegionalIdentity;
use crate::auth::store::StoreError;
use crate::clock::Clock;
use maktab_crypto::OsRandom;
use maktab_protocol::auth::{registered_client, ClientId, Issuer, RegisteredClient, UnixTime};
use maktab_protocol::drive::DriveScope;
use maktab_protocol::{ActorId, TenantId};
use postgres::Transaction;
use std::sync::Arc;
use uuid::Uuid;

const UNAVAILABLE: StoreError = StoreError::Unavailable;

impl PgIdentityRestore {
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
    /// trusted state. Independently verify the membership and Drive histories.
    /// Success describes one database snapshot only. Never use it for admission.
    pub fn check_regional_membership(
        &self,
        scope: DriveScope,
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
        // Serialize with removal and recovery without advancing the checkpoint.
        // Read the histories only after acquiring the fence lock.
        let ready: bool = tx
            .query_one(
                "SELECT current_setting('transaction_isolation') = 'read committed'
                AND public.auth_restore_advance(NULL)",
                &[],
            )
            .map_err(unavailable)?
            .get(0);
        if !ready {
            return Err(UNAVAILABLE);
        }
        let (newest, removed) = self.membership_history(&mut tx, tenant, client, binding_ver)?;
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
        tx.commit().map_err(unavailable)?;
        if !matched || !evidence.current_at(clock.now()) {
            return Err(UNAVAILABLE);
        }
        Ok(())
    }

    // Applied receipts alone cannot rule out restored settings older than
    // their binding version or an enrollment resurrected with its old ID.
    fn membership_history(
        &self,
        tx: &mut Transaction<'_>,
        tenant: TenantId,
        client: RegisteredClient,
        binding_ver: u64,
    ) -> Result<(i64, Vec<Uuid>), StoreError> {
        let history = self.ledger.read_all().map_err(unavailable)?;
        Self::require_applied(tx, &history)?;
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
        // Both histories must still be readable and fully replayed under
        // the fence lock. After an ambiguous append run startup before retry.
        let history = self.ledger.read_all()?;
        let recorded = Self::already_removed(&mut tx, &history, &binding)?;
        if exists == recorded {
            // An unknown enrollment or a row resurrected despite an applied receipt.
            return Err(UNAVAILABLE);
        }
        if exists {
            // Use the very same ledger the restore handle opened and checked.
            let recorder = IdentityRecorder::new(self.ledger.clone(), Arc::new(OsRandom));
            let revocation = IdentityRevocation::RegionalBinding(binding);
            let id = recorder.entry_id()?;
            if !Self::applied(&mut tx, &[id])?.is_empty() {
                return Err(UNAVAILABLE);
            }
            recorder.append(id, revocation.clone(), now)?;
            // A full replay must see exactly the previous history plus this
            // receipt before the database can consume it. Writers are offline.
            let mut confirmed = self.ledger.read_all()?;
            let index = confirmed
                .iter()
                .position(|entry| entry.entry_id == id)
                .ok_or(UNAVAILABLE)?;
            let receipt = confirmed.remove(index);
            if confirmed != history
                || receipt.region != self.region
                || receipt.revoked_at != now
                || receipt.revocation != revocation
            {
                return Err(UNAVAILABLE);
            }
            apply(&mut tx, id, &revocation)?;
            if present(&mut tx)? {
                return Err(UNAVAILABLE);
            }
        }
        tx.commit().map_err(unavailable)
    }

    fn require_applied(
        tx: &mut Transaction<'_>,
        history: &[IdentityLedgerEntry],
    ) -> Result<(), StoreError> {
        let ids: Vec<_> = history.iter().map(|entry| entry.entry_id).collect();
        if Self::applied(tx, &ids)?.len() != ids.len() {
            return Err(UNAVAILABLE);
        }
        Ok(())
    }

    fn already_removed(
        tx: &mut Transaction<'_>,
        history: &[IdentityLedgerEntry],
        binding: &RegionalBindingRemoval,
    ) -> Result<bool, StoreError> {
        Self::require_applied(tx, history)?;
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
