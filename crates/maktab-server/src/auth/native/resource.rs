//! Resource guard for every native API request and stream lease.
//!
//! `Authorization: DPoP <regional-access-jwt>` plus `DPoP: <proof>` are both mandatory.
//! `Bearer` is never accepted, so a DPoP token cannot be downgraded. The access token is
//! verified (Ed25519, pinned issuer and audience, five-minute lifetime), the proof must
//! carry `ath` for that exact token and the same `jkt` as `cnf`, the `(jkt, jti)` pair is
//! reserved region-wide, and authoritative device, family, membership and binding state is
//! read on every request, so a removed device is refused even with an unexpired token.

use super::store::{DeviceRecord, GrantFamilyRecord};
use super::{native_event, NativeAuthority};
use crate::http::RequestHead;
use maktab_crypto::dpop::Thumbprint;
use maktab_protocol::auth::{Assurance, OrgIdentityMode, UnixTime};
use maktab_protocol::native::{NativeError, NativeOutcome};
use maktab_protocol::{ActorId, DeviceId, TenantId, WorkspaceRole};
use uuid::Uuid;

/// A request that passed token, proof and live-state checks.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AuthorizedDevice {
    pub tenant: TenantId,
    pub actor: ActorId,
    pub device_id: DeviceId,
    pub family_id: Uuid,
    pub role: WorkspaceRole,
    pub policy_ver: u64,
    pub assurance: Assurance,
    pub auth_time: UnixTime,
}

impl NativeAuthority {
    /// Authorize one native API request.
    pub fn authorize(&self, head: &RequestHead) -> Result<AuthorizedDevice, NativeError> {
        let _span = tracing::info_span!("native.proof").entered();
        let result = self.authorize_inner(head);
        match &result {
            Ok(device) => native_event!(
                "native.proof",
                NativeOutcome::Authorized,
                "none",
                self.config.region(),
                device.tenant,
                device.actor
            ),
            Err(error) => native_event!(
                "native.proof",
                NativeOutcome::Rejected,
                error.as_str(),
                self.config.region()
            ),
        }
        result
    }

    fn authorize_inner(&self, head: &RequestHead) -> Result<AuthorizedDevice, NativeError> {
        self.config
            .site
            .verify_host(head)
            .map_err(|_| NativeError::InvalidRequest)?;
        let authorization = head
            .single_header("authorization")
            .map_err(|_| NativeError::InvalidRequest)?
            .ok_or(NativeError::InvalidToken)?;
        let (scheme, token) = authorization
            .split_once(' ')
            .ok_or(NativeError::InvalidToken)?;
        if !scheme.eq_ignore_ascii_case("DPoP") || token.is_empty() || token.contains(' ') {
            return Err(NativeError::InvalidToken);
        }
        let now = self.now();
        let claims = self
            .runtime
            .access
            .verify(token, now.secs())
            .map_err(|_| NativeError::InvalidToken)?;
        if claims.region != self.config.region() {
            return Err(NativeError::InvalidToken);
        }
        let bound = Thumbprint::parse(&claims.cnf.jkt).ok_or(NativeError::InvalidToken)?;
        let proof = self.proofs.check(head, Some(token), now)?;
        if proof.jkt != bound {
            return Err(NativeError::InvalidDpopProof);
        }
        let (device, family, role) = self.live_state(
            claims.tenant_id,
            claims.sub,
            claims.device_id,
            claims.sid,
            &bound,
            claims.policy_ver,
            now,
        )?;
        Ok(AuthorizedDevice {
            tenant: device.tenant_id,
            actor: device.actor_id,
            device_id: device.device_id,
            family_id: family.id,
            role,
            policy_ver: family.policy_ver,
            assurance: family.assurance,
            auth_time: family.auth_time,
        })
    }

    /// Stream lease renewal: re-read authoritative state for an already authorized device.
    pub fn recheck_lease(&self, device: &AuthorizedDevice) -> Result<(), NativeError> {
        let now = self.now();
        let record = self
            .runtime
            .store
            .find_device(device.tenant, device.device_id)
            .map_err(|_| NativeError::Unavailable)?
            .ok_or(NativeError::InvalidToken)?;
        self.live_state(
            device.tenant,
            device.actor,
            device.device_id,
            device.family_id,
            &record.jkt,
            device.policy_ver,
            now,
        )
        .map(|_| ())
    }

    /// Device active with this key, family live for this device and key, membership
    /// active, binding current. Storage failure is `Unavailable`, never a pass.
    #[allow(clippy::too_many_arguments)]
    fn live_state(
        &self,
        tenant: TenantId,
        actor: ActorId,
        device_id: DeviceId,
        family_id: Uuid,
        jkt: &Thumbprint,
        policy_ver: u64,
        now: UnixTime,
    ) -> Result<(DeviceRecord, GrantFamilyRecord, WorkspaceRole), NativeError> {
        let store = &self.runtime.store;
        let device = store
            .find_device(tenant, device_id)
            .map_err(|_| NativeError::Unavailable)?
            .filter(|device| device.is_active() && device.actor_id == actor && device.jkt == *jkt)
            .ok_or(NativeError::InvalidToken)?;
        let family = store
            .find_family(family_id)
            .map_err(|_| NativeError::Unavailable)?
            .filter(|family| {
                family.is_active(now)
                    && family.tenant_id == tenant
                    && family.device_id == device_id
                    && family.jkt == *jkt
                    && family.policy_ver == policy_ver
            })
            .ok_or(NativeError::InvalidToken)?;
        let auth_store = &self.runtime.auth.store;
        let membership = auth_store
            .membership(tenant, actor)
            .map_err(|_| NativeError::Unavailable)?
            .filter(|membership| membership.is_active())
            .ok_or(NativeError::InvalidToken)?;
        let binding_current = auth_store
            .binding_for_tenant(tenant)
            .map_err(|_| NativeError::Unavailable)?
            .is_some_and(|binding| {
                binding.enabled
                    && binding.binding_ver == policy_ver
                    && binding.region == self.config.region()
                    && binding.environment == self.config.environment()
                    && binding.mode == OrgIdentityMode::DefaultHamzaSso
            });
        if !binding_current {
            return Err(NativeError::InvalidToken);
        }
        Ok((device, family, membership.role))
    }
}
