//! `DELETE /auth/devices/{id}`, native logout and the device list.
//!
//! Removal requires the device's owner or a tenant owner/administrator, with recent
//! (five-minute) passkey or MFA assurance. Browser callers also need the exact regional
//! `Origin`, a live session and the CSRF token; native callers need a fresh DPoP proof on
//! a valid access token. One transaction revokes the device, its grant families and any
//! pending transaction for its key. The audit entry is written before any upstream
//! cleanup, which is best effort and can never delay or undo the denial.
//!
//! Live native streams: the stream registry is told to close streams keyed by each
//! revoked family id, and [`NativeAuthority::recheck_lease`] denies any lease renewal.
//! Native WebSocket admission (registering streams by family id) arrives with the
//! realtime gateway; until then no native stream exists to close.

use super::resource::AuthorizedDevice;
use super::store::GrantFamilyRecord;
use super::{native_event, AuditRecord, NativeAuthority};
use crate::auth::session::{SessionError, SessionManager};
use crate::http::{Method, RequestHead, ResponseHead};
use maktab_protocol::auth::{Assurance, UnixTime};
use maktab_protocol::native::{DeviceSummary, NativeClientKind, NativeError, NativeOutcome};
use maktab_protocol::{ActorId, AuditEvent, DeviceId, TenantId, WorkspaceRole};
use uuid::Uuid;

pub const DEVICES_PATH_PREFIX: &str = "/auth/devices/";
pub const NATIVE_LOGOUT_PATH: &str = "/auth/native/logout";
/// Best-effort upstream revocation attempts after local revocation committed.
pub const MAX_UPSTREAM_REVOKE_ATTEMPTS: usize = 3;

/// Who is asking, and how recently they proved strong authentication.
struct Caller {
    tenant: TenantId,
    actor: ActorId,
    assurance: Assurance,
    auth_time: UnixTime,
}

fn session_error(error: SessionError) -> NativeError {
    match error {
        SessionError::Unavailable => NativeError::Unavailable,
        SessionError::Forbidden => NativeError::Forbidden,
        SessionError::Unauthenticated => NativeError::InvalidToken,
    }
}

impl NativeAuthority {
    fn browser_caller(
        &self,
        head: &RequestHead,
        sessions: &SessionManager,
    ) -> Result<Caller, NativeError> {
        self.config
            .site
            .verify_origin(head)
            .map_err(|_| NativeError::Forbidden)?;
        let session = sessions.authenticate(head).map_err(session_error)?;
        sessions
            .csrf()
            .verify_request(head, &session.record.csrf_mac)
            .map_err(|_| NativeError::Forbidden)?;
        Ok(Caller {
            tenant: session.tenant(),
            actor: session.actor(),
            assurance: session.record.assurance,
            auth_time: session.record.auth_time,
        })
    }

    fn native_caller(&self, head: &RequestHead) -> Result<Caller, NativeError> {
        let device = self.authorize(head)?;
        Ok(Caller {
            tenant: device.tenant,
            actor: device.actor,
            assurance: device.assurance,
            auth_time: device.auth_time,
        })
    }

    /// `DELETE /auth/devices/{id}` from a browser session or a native installation.
    pub fn remove_device(
        &self,
        head: &RequestHead,
        sessions: &SessionManager,
    ) -> Result<ResponseHead, NativeError> {
        let _span = tracing::info_span!("native.revoke").entered();
        let result = self.remove_device_inner(head, sessions);
        match &result {
            Ok((tenant, actor)) => native_event!(
                "native.revoke",
                NativeOutcome::Revoked,
                "none",
                self.config.region(),
                *tenant,
                *actor
            ),
            Err(error) => native_event!(
                "native.revoke",
                NativeOutcome::Rejected,
                error.as_str(),
                self.config.region()
            ),
        }
        result.map(|_| self.response(204))
    }

    fn remove_device_inner(
        &self,
        head: &RequestHead,
        sessions: &SessionManager,
    ) -> Result<(TenantId, ActorId), NativeError> {
        if head.method != Method::Delete || head.query().is_some() {
            return Err(NativeError::InvalidRequest);
        }
        let target = head
            .path()
            .strip_prefix(DEVICES_PATH_PREFIX)
            .and_then(|id| Uuid::parse_str(id).ok())
            .map(DeviceId)
            .ok_or(NativeError::NotFound)?;
        self.config
            .site
            .verify_host(head)
            .map_err(|_| NativeError::InvalidRequest)?;
        let native = head
            .single_header("authorization")
            .map_err(|_| NativeError::InvalidRequest)?
            .is_some();
        let caller = if native {
            self.native_caller(head)?
        } else {
            self.browser_caller(head, sessions)?
        };
        let now = self.now();
        let role = self
            .runtime
            .auth
            .store
            .membership(caller.tenant, caller.actor)
            .map_err(|_| NativeError::Unavailable)?
            .filter(|membership| membership.is_active())
            .map(|membership| membership.role)
            .ok_or(NativeError::Forbidden)?;
        let device = self
            .runtime
            .store
            .find_device(caller.tenant, target)
            .map_err(|_| NativeError::Unavailable)?
            .ok_or(NativeError::NotFound)?;
        let administrator = matches!(role, WorkspaceRole::Owner | WorkspaceRole::Admin);
        if device.actor_id != caller.actor && !administrator {
            return Err(NativeError::Forbidden);
        }
        if !caller.assurance.satisfies_step_up(caller.auth_time, now) {
            return Err(NativeError::StepUp);
        }
        let revoked = self
            .runtime
            .store
            .revoke_device(caller.tenant, target, now)
            .map_err(|_| NativeError::Unavailable)?
            .ok_or(NativeError::NotFound)?;
        for family in &revoked.families {
            self.runtime.auth.streams.close_session_streams(family.id);
        }
        self.runtime.audit.record(AuditRecord {
            event: AuditEvent::AccessRevoked,
            tenant: caller.tenant,
            actor: caller.actor,
            device: target,
            at: now,
        });
        // Local denial is committed; upstream cleanup cannot change it.
        for family in &revoked.families {
            self.revoke_upstream(family, revoked.device.client);
        }
        Ok((caller.tenant, caller.actor))
    }

    /// `POST /auth/native/logout`: end the calling installation's grant family.
    pub fn logout(&self, head: &RequestHead) -> Result<ResponseHead, NativeError> {
        let _span = tracing::info_span!("native.revoke").entered();
        let result = self.logout_inner(head);
        match &result {
            Ok(device) => native_event!(
                "native.revoke",
                NativeOutcome::Revoked,
                "none",
                self.config.region(),
                device.tenant,
                device.actor
            ),
            Err(error) => native_event!(
                "native.revoke",
                NativeOutcome::Rejected,
                error.as_str(),
                self.config.region()
            ),
        }
        result.map(|_| self.response(204))
    }

    fn logout_inner(&self, head: &RequestHead) -> Result<AuthorizedDevice, NativeError> {
        if head.method != Method::Post || head.path() != NATIVE_LOGOUT_PATH {
            return Err(NativeError::InvalidRequest);
        }
        let device: AuthorizedDevice = self.authorize(head)?;
        let now = self.now();
        let family = self
            .runtime
            .store
            .find_family(device.family_id)
            .map_err(|_| NativeError::Unavailable)?;
        self.runtime
            .store
            .revoke_family(device.family_id, now)
            .map_err(|_| NativeError::Unavailable)?;
        self.runtime
            .auth
            .streams
            .close_session_streams(device.family_id);
        if let Some(family) = family {
            let client = self
                .runtime
                .store
                .find_device(device.tenant, device.device_id)
                .ok()
                .flatten()
                .map(|record| record.client);
            if let Some(client) = client {
                self.revoke_upstream(&family, client);
            }
        }
        Ok(device)
    }

    /// Devices of one member for the removal screen.
    pub fn list_devices(
        &self,
        tenant: TenantId,
        actor: ActorId,
    ) -> Result<Vec<DeviceSummary>, NativeError> {
        Ok(self
            .runtime
            .store
            .devices_for_actor(tenant, actor)
            .map_err(|_| NativeError::Unavailable)?
            .into_iter()
            .map(|device| DeviceSummary {
                device_id: device.device_id,
                client: device.client,
                created_at: device.created_at,
                active: device.is_active(),
            })
            .collect())
    }

    /// Best-effort RFC 7009 revocation of a retained upstream refresh token as the public
    /// client. Returns a fixed outcome code.
    fn revoke_upstream(
        &self,
        family: &GrantFamilyRecord,
        client: NativeClientKind,
    ) -> &'static str {
        let Some(token) = self.open_upstream(family) else {
            return "none";
        };
        let Ok(metadata) = self
            .discovery
            .metadata(self.config.environment(), &self.config.issuer)
        else {
            return "failed";
        };
        let Some(endpoint) = metadata.revocation_endpoint else {
            return "unsupported";
        };
        let Some(client_id) = self.config.client_id(client) else {
            return "unsupported";
        };
        let request = self.public_post(
            &endpoint,
            &[
                ("token", token.expose()),
                ("token_type_hint", "refresh_token"),
                ("client_id", client_id.as_str()),
            ],
        );
        for _ in 0..MAX_UPSTREAM_REVOKE_ATTEMPTS {
            if self
                .runtime
                .auth
                .backchannel
                .send(&request)
                .is_ok_and(|response| response.status == 200)
            {
                return "revoked";
            }
        }
        "failed"
    }
}
