//! RFC 8628 device authorization brokered by the region for approved desktop headless
//! sessions only.
//!
//! The region starts `/device_authorization` as the public `maktab-desktop` client, keeps
//! the device code sealed, and shows only the user code and the trusted issuer
//! `/activate` URI. Each installation poll (with a fresh proof from the initiating key)
//! triggers at most one upstream token poll, and only when the broker's pacing allows:
//! the advertised interval or 5 s, plus 5 s permanently per `slow_down`, doubled after a
//! transport failure. Denial, cancellation and expiry end the transaction. Tokens are
//! released once, to the initiating proof key. Sovereign tenants and mobile clients never
//! reach this path, and it is disabled when the issuer advertises no device endpoint.

use super::store::{NativeFlow, NativeTxRecord};
use super::{native_event, NativeAuthority, NativeLogin, UpstreamReply};
use crate::auth::OrgHandle;
use crate::http::{Method, RequestHead};
use maktab_crypto::dpop::Thumbprint;
use maktab_crypto::{KeyPurpose, SealedBox, SecretString};
use maktab_protocol::auth::UnixTime;
use maktab_protocol::native::{
    DeviceAuthorization, NativeClientKind, NativeError, NativeOutcome, NativeTokenResponse,
    PollState, DEVICE_MAX_LIFETIME_SECS, DEVICE_MAX_POLL_INTERVAL_SECS,
    DEVICE_POLL_DEFAULT_INTERVAL_SECS, DEVICE_SLOW_DOWN_INCREMENT_SECS,
};
use maktab_protocol::HomeRegion;
use serde::Deserialize;
use uuid::Uuid;

pub const DEVICE_AUTHORIZATION_PATH: &str = "/auth/native/device_authorization";
pub const DEVICE_TOKEN_PATH: &str = "/auth/native/device_token";
pub const DEVICE_CANCEL_PATH: &str = "/auth/native/device_cancel";
pub const DEVICE_CODE_GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";
const MAX_USER_CODE_CHARS: usize = 32;
const MAX_DEVICE_CODE_BYTES: usize = 512;

pub struct DeviceStartRequest<'a> {
    pub head: &'a RequestHead,
    pub org: &'a OrgHandle,
    pub client: NativeClientKind,
}

pub struct DevicePollRequest<'a> {
    pub head: &'a RequestHead,
    pub tx: Uuid,
}

/// What the installation learns from one poll.
#[derive(Debug)]
pub enum DevicePoll {
    /// Keep waiting at least `interval` seconds (`Pending` or `SlowDown`).
    Waiting { state: PollState, interval: u64 },
    /// Delivered exactly once, to the initiating proof key.
    Approved(NativeTokenResponse),
    /// `Denied` or `Expired`; the transaction is finished.
    Finished(PollState),
}

impl DevicePoll {
    pub fn state(&self) -> PollState {
        match self {
            Self::Waiting { state, .. } | Self::Finished(state) => *state,
            Self::Approved(_) => PollState::Approved,
        }
    }
}

#[derive(Deserialize)]
struct RawDeviceAuthorization {
    device_code: Option<String>,
    user_code: Option<String>,
    verification_uri: Option<String>,
    expires_in: Option<u64>,
    interval: Option<u64>,
}

fn valid_user_code(code: &str) -> bool {
    (1..=MAX_USER_CODE_CHARS).contains(&code.len())
        && code
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

/// AAD for the sealed device code: purpose (via the keyring), region, transaction,
/// tenant and the initiating proof-key thumbprint.
fn device_code_context(
    region: HomeRegion,
    tx: Uuid,
    record_tenant: &[u8],
    jkt: &Thumbprint,
) -> [Vec<u8>; 4] {
    [
        region.as_str().as_bytes().to_vec(),
        tx.as_bytes().to_vec(),
        record_tenant.to_vec(),
        jkt.as_bytes().to_vec(),
    ]
}

impl NativeAuthority {
    /// `POST /auth/native/device_authorization`.
    pub fn device_authorize(
        &self,
        request: &DeviceStartRequest<'_>,
    ) -> Result<DeviceAuthorization, NativeError> {
        let _span = tracing::info_span!("native.device").entered();
        let result = self.device_authorize_inner(request);
        match &result {
            Ok(_) => native_event!(
                "native.device",
                NativeOutcome::Started,
                "none",
                self.config.region()
            ),
            Err(error) => native_event!(
                "native.device",
                NativeOutcome::Rejected,
                error.as_str(),
                self.config.region()
            ),
        }
        result
    }

    fn device_authorize_inner(
        &self,
        request: &DeviceStartRequest<'_>,
    ) -> Result<DeviceAuthorization, NativeError> {
        let head = request.head;
        self.check_request(head, Method::Post, DEVICE_AUTHORIZATION_PATH)?;
        if !self.config.policy.permits_device_code(request.client) {
            return Err(NativeError::PolicyDenied);
        }
        let client_id = self
            .config
            .client_id(request.client)
            .ok_or(NativeError::PolicyDenied)?
            .clone();
        let binding = self.org_binding(request.org)?;
        let now = self.now();
        let proof = self.proofs.check(head, None, now)?;

        let environment = self.config.environment();
        let metadata = self
            .discovery
            .metadata(environment, &self.config.issuer)
            .map_err(|_| NativeError::Unavailable)?;
        // No advertised endpoint means the grant profile cannot be verified: disabled.
        let endpoint = metadata
            .device_authorization_endpoint
            .ok_or(NativeError::PolicyDenied)?;
        let request_out = self.public_post(
            &endpoint,
            &[("client_id", client_id.as_str()), ("scope", "openid")],
        );
        let response = self
            .runtime
            .auth
            .backchannel
            .send(&request_out)
            .map_err(|_| NativeError::Unavailable)?;
        if response.status != 200
            || response.body.len() > super::MAX_DOCUMENT_BYTES
            || response.body.first() != Some(&b'{')
        {
            return Err(NativeError::Unavailable);
        }
        let raw: RawDeviceAuthorization =
            serde_json::from_slice(&response.body).map_err(|_| NativeError::Unavailable)?;
        let trusted_uri = format!("{}/activate", self.config.issuer.as_str());
        let device_code = raw
            .device_code
            .filter(|code| !code.is_empty() && code.len() <= MAX_DEVICE_CODE_BYTES)
            .ok_or(NativeError::Unavailable)?;
        let user_code = raw
            .user_code
            .filter(|code| valid_user_code(code))
            .ok_or(NativeError::Unavailable)?;
        if raw.verification_uri.as_deref() != Some(trusted_uri.as_str()) {
            return Err(NativeError::Unavailable);
        }
        let expires_in = raw
            .expires_in
            .filter(|secs| (1..=DEVICE_MAX_LIFETIME_SECS).contains(secs))
            .ok_or(NativeError::Unavailable)?;
        let interval = match raw.interval {
            None | Some(0) => DEVICE_POLL_DEFAULT_INTERVAL_SECS,
            Some(secs) => secs.min(DEVICE_MAX_POLL_INTERVAL_SECS),
        };

        let tx = self.random_uuid()?;
        let context = device_code_context(
            self.config.region(),
            tx,
            binding.tenant.0.as_bytes(),
            &proof.jkt,
        );
        let parts: Vec<&[u8]> = context.iter().map(Vec::as_slice).collect();
        let device_code_box = self
            .runtime
            .auth
            .keys
            .key(KeyPurpose::DeviceCodeBox)
            .seal(
                self.runtime.auth.rng.as_ref(),
                &parts,
                SecretString::new(device_code).expose().as_bytes(),
            )
            .map_err(|_| NativeError::Unavailable)?;
        self.runtime
            .store
            .insert_native_tx(NativeTxRecord {
                id: tx,
                tenant_id: binding.tenant,
                region: self.config.region(),
                client: request.client,
                client_id,
                issuer: self.config.issuer.clone(),
                jkt: proof.jkt,
                binding_ver: binding.binding_ver,
                flow: NativeFlow::DeviceCode {
                    device_code_box,
                    interval_secs: interval,
                    next_poll: now,
                },
                expires_at: now.plus(expires_in),
                used_at: None,
            })
            .map_err(|_| NativeError::Unavailable)?;
        Ok(DeviceAuthorization {
            tx,
            user_code,
            verification_uri: trusted_uri,
            expires_in,
            interval,
        })
    }

    /// `POST /auth/native/device_token`.
    pub fn device_poll(&self, request: &DevicePollRequest<'_>) -> Result<DevicePoll, NativeError> {
        let _span = tracing::info_span!("native.poll").entered();
        let result = self.device_poll_inner(request);
        match &result {
            Ok(poll) => native_event!(
                "native.poll",
                NativeOutcome::from(poll.state()),
                "none",
                self.config.region()
            ),
            Err(error) => native_event!(
                "native.poll",
                NativeOutcome::Rejected,
                error.as_str(),
                self.config.region()
            ),
        }
        result
    }

    /// Load a live device-code transaction for the initiating key.
    fn device_tx(
        &self,
        head: &RequestHead,
        path: &str,
        tx: Uuid,
        now: UnixTime,
    ) -> Result<(NativeTxRecord, Thumbprint), NativeError> {
        self.check_request(head, Method::Post, path)?;
        let proof = self.proofs.check(head, None, now)?;
        let record = self
            .runtime
            .store
            .find_native_tx(tx)
            .map_err(|_| NativeError::Unavailable)?
            .ok_or(NativeError::InvalidGrant)?;
        if !matches!(record.flow, NativeFlow::DeviceCode { .. })
            || record.jkt != proof.jkt
            || record.used_at.is_some()
            || record.region != self.config.region()
        {
            return Err(NativeError::InvalidGrant);
        }
        Ok((record, proof.jkt))
    }

    fn finish(
        &self,
        record: &NativeTxRecord,
        jkt: &Thumbprint,
        state: PollState,
    ) -> Result<DevicePoll, NativeError> {
        self.runtime
            .store
            .consume_native_tx(record.id, jkt, self.now())
            .map_err(|_| NativeError::Unavailable)?;
        Ok(DevicePoll::Finished(state))
    }

    fn wait(
        &self,
        record: &NativeTxRecord,
        state: PollState,
        interval: u64,
        next_poll: UnixTime,
    ) -> Result<DevicePoll, NativeError> {
        self.runtime
            .store
            .set_device_poll(record.id, interval, next_poll)
            .map_err(|_| NativeError::Unavailable)?;
        Ok(DevicePoll::Waiting { state, interval })
    }

    fn device_poll_inner(
        &self,
        request: &DevicePollRequest<'_>,
    ) -> Result<DevicePoll, NativeError> {
        let now = self.now();
        let (record, jkt) = self.device_tx(request.head, DEVICE_TOKEN_PATH, request.tx, now)?;
        let NativeFlow::DeviceCode {
            device_code_box,
            interval_secs,
            next_poll,
        } = &record.flow
        else {
            return Err(NativeError::InvalidGrant);
        };
        let (interval, next_poll) = (*interval_secs, *next_poll);
        if now >= record.expires_at {
            return self.finish(&record, &jkt, PollState::Expired);
        }
        if now < next_poll {
            // Too early: the issuer is not contacted.
            return Ok(DevicePoll::Waiting {
                state: PollState::Pending,
                interval,
            });
        }
        // Claim the slot atomically so concurrent polls (on any replica) contact the
        // issuer at most once per interval.
        let claimed = self
            .runtime
            .store
            .claim_device_poll(record.id, &jkt, now)
            .map_err(|_| NativeError::Unavailable)?;
        if !claimed {
            return Ok(DevicePoll::Waiting {
                state: PollState::Pending,
                interval,
            });
        }
        self.recheck_binding(record.tenant_id, record.binding_ver)?;
        let device_code = self.open_device_code(&record, device_code_box)?;
        let metadata = self
            .discovery
            .metadata(self.config.environment(), &self.config.issuer)
            .map_err(|_| NativeError::Unavailable)?;
        let reply = self.upstream_token_call(
            &metadata.token_endpoint,
            &[
                ("grant_type", DEVICE_CODE_GRANT),
                ("device_code", device_code.expose()),
                ("client_id", record.client_id.as_str()),
            ],
        );
        match reply {
            UpstreamReply::Unreachable => {
                let backoff = (interval * 2).min(DEVICE_MAX_POLL_INTERVAL_SECS);
                self.wait(&record, PollState::Pending, interval, now.plus(backoff))
            }
            UpstreamReply::Error("authorization_pending") => {
                self.wait(&record, PollState::Pending, interval, now.plus(interval))
            }
            UpstreamReply::Error("slow_down") => {
                let slower =
                    (interval + DEVICE_SLOW_DOWN_INCREMENT_SECS).min(DEVICE_MAX_POLL_INTERVAL_SECS);
                self.wait(&record, PollState::SlowDown, slower, now.plus(slower))
            }
            UpstreamReply::Error("expired_token") => self.finish(&record, &jkt, PollState::Expired),
            UpstreamReply::Error(_) => self.finish(&record, &jkt, PollState::Denied),
            UpstreamReply::Tokens(tokens) => {
                // No browser nonce exists for this grant; every other check applies.
                let subject = self.verify_id_token(&tokens, &record.client_id, None, None)?;
                let consumed = self
                    .runtime
                    .store
                    .consume_native_tx(record.id, &jkt, now)
                    .map_err(|_| NativeError::Unavailable)?
                    .ok_or(NativeError::InvalidGrant)?;
                let actor =
                    self.resolve_member(consumed.tenant_id, consumed.binding_ver, &subject)?;
                let upstream_refresh = tokens.refresh_token;
                self.issue_grant(NativeLogin {
                    tenant: consumed.tenant_id,
                    actor,
                    client: consumed.client,
                    jkt,
                    binding_ver: consumed.binding_ver,
                    subject,
                    upstream_refresh,
                })
                .map(DevicePoll::Approved)
            }
        }
    }

    fn open_device_code(
        &self,
        record: &NativeTxRecord,
        sealed: &SealedBox,
    ) -> Result<SecretString, NativeError> {
        let context = device_code_context(
            record.region,
            record.id,
            record.tenant_id.0.as_bytes(),
            &record.jkt,
        );
        let parts: Vec<&[u8]> = context.iter().map(Vec::as_slice).collect();
        let opened = self
            .runtime
            .auth
            .keys
            .key(KeyPurpose::DeviceCodeBox)
            .open(&parts, sealed)
            .map_err(|_| NativeError::InvalidGrant)?;
        String::from_utf8(opened.expose().to_vec())
            .map(SecretString::new)
            .map_err(|_| NativeError::InvalidGrant)
    }

    /// `POST /auth/native/device_cancel`: the initiating installation stops waiting.
    pub fn device_cancel(&self, request: &DevicePollRequest<'_>) -> Result<(), NativeError> {
        let _span = tracing::info_span!("native.poll").entered();
        let now = self.now();
        let result = self
            .device_tx(request.head, DEVICE_CANCEL_PATH, request.tx, now)
            .and_then(|(record, jkt)| self.finish(&record, &jkt, PollState::Denied).map(|_| ()));
        let outcome = if result.is_ok() {
            NativeOutcome::Cancelled
        } else {
            NativeOutcome::Rejected
        };
        native_event!(
            "native.poll",
            outcome,
            super::reason_of(&result),
            self.config.region()
        );
        result
    }
}
