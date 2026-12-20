//! `POST /auth/native/refresh`: single-use regional refresh secrets.
//!
//! The opaque 32-byte secret travels only in the TLS request body together with a fresh
//! DPoP proof. Storage keeps its HMAC-SHA256 digest. Device, family, membership and
//! binding are checked first; then one locked transaction spends the presented digest and
//! inserts its successor. A spent secret presented with the family's own proof key
//! revokes the family in that same transaction. A proof from any other key is simply
//! invalid and can never revoke another device's family.

use super::store::RotationOutcome;
use super::{native_event, NativeAuthority};
use crate::http::origin::decode_handle;
use crate::http::{Method, RequestHead};
use maktab_protocol::native::{NativeError, NativeOutcome, NativeTokenResponse, REFRESH_IDLE_SECS};

pub const NATIVE_REFRESH_PATH: &str = "/auth/native/refresh";

pub struct NativeRefreshRequest<'a> {
    pub head: &'a RequestHead,
    pub refresh_token: &'a str,
}

/// Internal outcome kept for telemetry.
enum Refreshed {
    Issued(NativeTokenResponse),
    Reused,
}

impl NativeAuthority {
    pub fn refresh(
        &self,
        request: &NativeRefreshRequest<'_>,
    ) -> Result<NativeTokenResponse, NativeError> {
        let _span = tracing::info_span!("native.refresh").entered();
        match self.refresh_inner(request) {
            Ok(Refreshed::Issued(response)) => {
                native_event!(
                    "native.refresh",
                    NativeOutcome::Rotated,
                    "none",
                    self.config.region()
                );
                Ok(response)
            }
            Ok(Refreshed::Reused) => {
                native_event!(
                    "native.refresh",
                    NativeOutcome::Reused,
                    NativeError::InvalidGrant.as_str(),
                    self.config.region()
                );
                Err(NativeError::InvalidGrant)
            }
            Err(error) => {
                native_event!(
                    "native.refresh",
                    NativeOutcome::Rejected,
                    error.as_str(),
                    self.config.region()
                );
                Err(error)
            }
        }
    }

    fn refresh_inner(&self, request: &NativeRefreshRequest<'_>) -> Result<Refreshed, NativeError> {
        let head = request.head;
        self.check_request(head, Method::Post, NATIVE_REFRESH_PATH)?;
        let secret = decode_handle(request.refresh_token).ok_or(NativeError::InvalidGrant)?;
        let now = self.now();
        let proof = self.proofs.check(head, None, now)?;
        let presented = self.refresh_mac(&secret);
        let store = &self.runtime.store;
        let (_, family) = store
            .find_refresh(&presented)
            .map_err(|_| NativeError::Unavailable)?
            .ok_or(NativeError::InvalidGrant)?;
        if family.jkt != proof.jkt {
            return Err(NativeError::InvalidGrant);
        }
        let device = store
            .find_device(family.tenant_id, family.device_id)
            .map_err(|_| NativeError::Unavailable)?
            .filter(|device| device.is_active() && device.jkt == proof.jkt)
            .ok_or(NativeError::InvalidGrant)?;
        let member = self
            .runtime
            .auth
            .store
            .membership(family.tenant_id, device.actor_id)
            .map_err(|_| NativeError::Unavailable)?
            .is_some_and(|membership| membership.is_active());
        let binding = self.recheck_binding(family.tenant_id, family.policy_ver);
        if matches!(binding, Err(NativeError::Unavailable)) {
            return Err(NativeError::Unavailable);
        }
        if !member || binding.is_err() {
            store
                .revoke_family(family.id, now)
                .map_err(|_| NativeError::Unavailable)?;
            self.runtime.auth.streams.close_session_streams(family.id);
            return Err(NativeError::InvalidGrant);
        }

        // Everything that can fail happens before the rotation commits: once the
        // presented secret is spent the client must receive its successor.
        let successor = self.random_secret()?;
        let successor_mac = self.refresh_mac(&successor);
        let access = self.mint_access(&family, device.actor_id, now)?;
        let outcome = store
            .rotate_refresh(
                &presented,
                &proof.jkt,
                successor_mac,
                REFRESH_IDLE_SECS,
                now,
            )
            .map_err(|_| NativeError::Unavailable)?;
        match outcome {
            RotationOutcome::Rotated { family, .. } => Ok(Refreshed::Issued(
                Self::token_response_with(&access, &family, &successor),
            )),
            RotationOutcome::ReusedFamilyRevoked { family } => {
                self.runtime.auth.streams.close_session_streams(family.id);
                Ok(Refreshed::Reused)
            }
            RotationOutcome::Invalid => Err(NativeError::InvalidGrant),
        }
    }
}
