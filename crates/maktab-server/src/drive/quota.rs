//! Workspace quota reservation, top-up, expiry reaping and counter reconciliation (S06-01).

use crate::clock::Clock;
use crate::drive::{
    CounterReconciliation, DriveAuthorizer, DriveDbRole, DriveError, ScopedTx, UploadRow,
};
use maktab_crypto::blob::WorkspaceBlobKeys;
use maktab_protocol::auth::UnixTime;
use maktab_protocol::drive::{
    ByteBucket, CreateUploadResponse, DriveErrorCode, DriveOutcome, ItemId, QuotaSummary,
    UploadState, DEFAULT_MAX_UPLOAD_BYTES, DEFAULT_UPLOAD_LEASE_SECS,
};
use maktab_protocol::{ActorId, OperationId};
use std::sync::Arc;

/// Request to open an upload reservation (`POST I/uploads {max_bytes}`).
#[derive(Clone, Copy, Debug)]
pub struct ReserveUpload {
    pub actor_id: ActorId,
    pub op_id: OperationId,
    pub item_id: ItemId,
    pub max_bytes: u64,
    pub lease_ttl_secs: Option<u64>,
}

/// Request to grow an open upload reservation before staging additional bytes.
#[derive(Clone, Copy, Debug)]
pub struct ExtendReservation {
    pub actor_id: ActorId,
    pub op_id: OperationId,
    pub additional_bytes: u64,
}

/// Workspace quota and upload reservation service.
pub struct DriveQuotaService {
    authorizer: Arc<dyn DriveAuthorizer>,
    clock: Arc<dyn Clock>,
    keys: WorkspaceBlobKeys,
    policy_max_upload_bytes: u64,
}

impl DriveQuotaService {
    pub fn new(
        authorizer: Arc<dyn DriveAuthorizer>,
        clock: Arc<dyn Clock>,
        keys: WorkspaceBlobKeys,
        policy_max_upload_bytes: u64,
    ) -> Self {
        Self {
            authorizer,
            clock,
            keys,
            policy_max_upload_bytes: if policy_max_upload_bytes == 0 {
                DEFAULT_MAX_UPLOAD_BYTES
            } else {
                policy_max_upload_bytes
            },
        }
    }

    pub fn policy_max_upload_bytes(&self) -> u64 {
        self.policy_max_upload_bytes
    }

    /// Return member-visible workspace quota counters (`GET W/quota`).
    /// Trash is never counted as free space; encryption overhead is tracked separately.
    pub fn get_quota(
        &self,
        tx: &mut ScopedTx<'_>,
        encryption_overhead_bytes: u64,
    ) -> Result<QuotaSummary, DriveError> {
        let scope = tx.scope();
        let ws = tx.backend().get_workspace(scope)?;
        Ok(QuotaSummary::new(
            u64::try_from(ws.quota_bytes).unwrap_or(0),
            u64::try_from(ws.used_bytes).unwrap_or(0),
            u64::try_from(ws.reserved_bytes).unwrap_or(0),
            encryption_overhead_bytes,
        ))
    }

    /// Reserve an upper bound of quota bytes atomically with inserting the `uploads` row.
    ///
    /// Enforces Editor rights, policy upload ceiling (413), idempotency key binding (409 on
    /// mismatched input, replay after fresh authorization on identical input) and conditional
    /// workspace quota reservation (409 `quota_exceeded`).
    pub fn reserve_upload(
        &self,
        tx: &mut ScopedTx<'_>,
        cmd: ReserveUpload,
    ) -> Result<CreateUploadResponse, DriveError> {
        let scope = tx.scope();
        let bucket = ByteBucket::from_bytes(cmd.max_bytes);
        let _span = tracing::info_span!(
            "quota.reserve",
            tenant_id = scope.tenant_id.0.as_u128(),
            workspace_id = scope.workspace_id.0.as_u128(),
            doc_id = cmd.item_id.0.as_u128(),
            region = scope.region.as_str(),
            op_id = cmd.op_id.0.as_u128(),
        )
        .entered();

        if tx.role() != DriveDbRole::App {
            tracing::warn!(
                name: "quota.reserve",
                byte_bucket = bucket.as_str(),
                outcome = "denied",
                reason = DriveErrorCode::Forbidden.as_str()
            );
            return Err(DriveError::new(DriveErrorCode::Forbidden));
        }

        if cmd.max_bytes > self.policy_max_upload_bytes {
            tracing::warn!(
                name: "quota.reserve",
                byte_bucket = bucket.as_str(),
                outcome = "rejected",
                reason = DriveErrorCode::PayloadTooLarge.as_str()
            );
            return Err(DriveError::new(DriveErrorCode::PayloadTooLarge));
        }

        let reserve_i64 = i64::try_from(cmd.max_bytes)
            .map_err(|_| DriveError::new(DriveErrorCode::PayloadTooLarge))?;
        let request_mac = self.keys.compute_request_mac(
            "drive.upload.create.v1",
            &[
                cmd.actor_id.0.as_bytes(),
                cmd.item_id.0.as_bytes(),
                &cmd.max_bytes.to_be_bytes(),
            ],
        );

        // Lock workspace first, then target item.
        let _ws = tx.backend().lock_workspace(scope)?;
        let locked = tx.backend().lock_items_sorted(scope, &[cmd.item_id])?;
        let Some(item) = locked.into_iter().next() else {
            return Err(DriveError::new(DriveErrorCode::NotFound));
        };

        // Always perform fresh authorization before replay or new reservation.
        if !tx.backend().is_item_live(scope, item.item_id)? {
            return Err(DriveError::new(DriveErrorCode::NotFound));
        }
        if !self
            .authorizer
            .can_edit_in(tx.backend(), scope, cmd.actor_id, &item)
        {
            let code = if self
                .authorizer
                .can_read_in(tx.backend(), scope, cmd.actor_id, &item)
            {
                DriveErrorCode::Forbidden
            } else {
                DriveErrorCode::NotFound
            };
            tracing::warn!(
                name: "quota.reserve",
                byte_bucket = bucket.as_str(),
                outcome = "denied",
                reason = code.as_str()
            );
            return Err(DriveError::new(code));
        }
        if item.kind.is_folder() {
            return Err(DriveError::new(DriveErrorCode::InvalidInput));
        }

        // Check idempotency receipt after fresh authorization.
        if let Some(existing) = tx.backend().get_upload_for_update(scope, cmd.op_id)? {
            if existing.actor_id == cmd.actor_id
                && existing.item_id == cmd.item_id
                && existing.request_mac == request_mac
            {
                tracing::info!(
                    name: "quota.reserve",
                    byte_bucket = bucket.as_str(),
                    outcome = DriveOutcome::Replayed.as_str()
                );
                return Ok(CreateUploadResponse {
                    op_id: existing.op_id,
                    expires_at: existing.expires_at,
                });
            }
            tracing::warn!(
                name: "quota.reserve",
                byte_bucket = bucket.as_str(),
                outcome = "rejected",
                reason = DriveErrorCode::IdempotencyConflict.as_str()
            );
            return Err(DriveError::new(DriveErrorCode::IdempotencyConflict));
        }

        // Atomic conditional quota reservation: no row returned => insufficient quota.
        if tx
            .backend()
            .try_reserve_quota(scope, reserve_i64)?
            .is_none()
        {
            tracing::warn!(
                name: "quota.reserve",
                byte_bucket = bucket.as_str(),
                outcome = DriveOutcome::QuotaExceeded.as_str(),
                reason = DriveErrorCode::QuotaExceeded.as_str()
            );
            return Err(DriveError::new(DriveErrorCode::QuotaExceeded));
        }

        let ttl = cmd
            .lease_ttl_secs
            .unwrap_or(DEFAULT_UPLOAD_LEASE_SECS)
            .max(1);
        let expires_at = self.clock.now().plus(ttl);
        let upload = UploadRow {
            op_id: cmd.op_id,
            actor_id: cmd.actor_id,
            item_id: cmd.item_id,
            reserved: reserve_i64,
            expires_at,
            request_mac,
            state: UploadState::Open,
        };
        tx.backend().insert_upload(scope, &upload)?;

        tracing::info!(
            name: "quota.reserve",
            byte_bucket = bucket.as_str(),
            outcome = DriveOutcome::Reserved.as_str()
        );
        Ok(CreateUploadResponse {
            op_id: cmd.op_id,
            expires_at,
        })
    }

    /// Reserve the difference if a staging size estimate grows before commit.
    pub fn extend_reservation(
        &self,
        tx: &mut ScopedTx<'_>,
        cmd: ExtendReservation,
    ) -> Result<i64, DriveError> {
        if tx.role() != DriveDbRole::App {
            return Err(DriveError::new(DriveErrorCode::Forbidden));
        }
        let scope = tx.scope();
        let delta = i64::try_from(cmd.additional_bytes)
            .map_err(|_| DriveError::new(DriveErrorCode::PayloadTooLarge))?;
        let _ws = tx.backend().lock_workspace(scope)?;
        let Some(upload) = tx.backend().get_upload_for_update(scope, cmd.op_id)? else {
            return Err(DriveError::new(DriveErrorCode::NotFound));
        };
        if upload.actor_id != cmd.actor_id {
            return Err(DriveError::new(DriveErrorCode::Forbidden));
        }
        if upload.state != UploadState::Open || self.clock.now() > upload.expires_at {
            return Err(DriveError::new(DriveErrorCode::UploadExpired));
        }
        let new_total = upload
            .reserved
            .checked_add(delta)
            .ok_or_else(|| DriveError::new(DriveErrorCode::PayloadTooLarge))?;
        if (new_total as u64) > self.policy_max_upload_bytes {
            return Err(DriveError::new(DriveErrorCode::PayloadTooLarge));
        }
        if tx.backend().try_reserve_quota(scope, delta)?.is_none() {
            return Err(DriveError::new(DriveErrorCode::QuotaExceeded));
        }
        tx.backend()
            .extend_upload_reservation(scope, cmd.op_id, delta)?;
        Ok(new_total)
    }

    /// Reap all expired open reservations exactly once, returning `(reaped_count, freed_bytes)`.
    pub fn reap_expired(&self, tx: &mut ScopedTx<'_>) -> Result<(u64, i64), DriveError> {
        let scope = tx.scope();
        let _ws = tx.backend().lock_workspace(scope)?;
        let now: UnixTime = self.clock.now();
        tx.backend().reap_expired_uploads(scope, now)
    }

    /// Update `workspaces.quota_bytes` under the dedicated `maktab_drive_admin` role.
    pub fn set_quota_bytes(
        &self,
        tx: &mut ScopedTx<'_>,
        quota_bytes: u64,
    ) -> Result<(), DriveError> {
        if tx.role() != DriveDbRole::Admin {
            return Err(DriveError::new(DriveErrorCode::Forbidden));
        }
        let quota_i64 = i64::try_from(quota_bytes)
            .map_err(|_| DriveError::new(DriveErrorCode::InvalidInput))?;
        let scope = tx.scope();
        let _ws = tx.backend().lock_workspace(scope)?;
        tx.backend().set_workspace_quota(scope, quota_i64)
    }

    /// Reconcile `workspaces.{used_bytes, reserved_bytes}` against ready+deleting blobs
    /// and open reservations. Trash is never counted as free space.
    pub fn reconcile_counters(
        &self,
        tx: &mut ScopedTx<'_>,
        repair: bool,
    ) -> Result<CounterReconciliation, DriveError> {
        let scope = tx.scope();
        let _ws = tx.backend().lock_workspace(scope)?;
        tx.backend().reconcile_workspace_counters(scope, repair)
    }
}
