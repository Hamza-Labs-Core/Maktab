//! Regional primary-backed `POST /internal/blob/authorize` and `POST /internal/blob/commit`
//! handlers (`S03-01`).
//!
//! - Phase 1 (`handle_authorize`): called before EVERY GET, HEAD, range, staged part PUT,
//!   or finalize prepare. Zero positive caching, zero object bytes, constant-time channel auth.
//! - Phase 2 (`handle_commit`): called ONLY after the Worker confirms writing the assembled
//!   bytes to the published R2 key. Rechecks revocation/generation/epoch, writes per-tenant
//!   hash-chained audit evidence, marks staged parts committed, and flips the live pointer.

use super::{
    DriveStore, GrantKeyRing, LockedAuthorizeParams, LockedCommitParams, MarkedPublishedObject,
    RevocationLedgerEntry, RlsScope,
};
use crate::clock::Clock;
use crate::http::{Method, RequestHead};
use maktab_crypto::blob_grant::{
    grant_token_hash, verify_blob_grant, verify_blob_proof, verify_gc_ticket,
};
use maktab_crypto::{constant_time_eq, SecretBytes};
use maktab_protocol::drive_gateway::{
    AuthorizeBlobRequest, AuthorizeBlobResponse, BlobDenyReason, BlobMethod, BlobRegion,
    CommitBlobRequest, CommitBlobResponse, ConfirmDeleteBlobRequest, ConfirmDeleteBlobResponse,
    GcDeleteTicket, GcSweepRequest, GcSweepResponse, GcTicketClaims, CHANNEL_AUTH_HEADER,
    GC_SWEEP_SERVER_BUDGET_MS, GC_TICKET_TTL_SECS, INTERNAL_AUTHORIZE_PATH, INTERNAL_COMMIT_PATH,
    INTERNAL_GC_CONFIRM_PATH, INTERNAL_GC_SWEEP_PATH, MAX_BLOB_CHUNK_BYTES,
    MAX_GRANT_CLOCK_SKEW_SECS, ORPHAN_SWEEP_MIN_GRACE_SECS,
};
use maktab_protocol::{ActorId, DocumentId, HomeRegion, MaktabErrorCode};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};
use uuid::Uuid;

/// Authoritative regional primary gate for EU/US Cloudflare R2 Workers.
pub struct BlobAuthorizer {
    region: BlobRegion,
    expected_host: &'static str,
    channel_secret: SecretBytes,
    keys: Arc<RwLock<GrantKeyRing>>,
    store: Arc<dyn DriveStore>,
    clock: Arc<dyn Clock>,
    gc_sweep_budget: Duration,
}

impl BlobAuthorizer {
    /// Rejects `HomeRegion::MeKsa` and `HomeRegion::Ae` (`ResidencyViolation`).
    pub fn new(
        region: HomeRegion,
        channel_secret: SecretBytes,
        keys: Arc<RwLock<GrantKeyRing>>,
        store: Arc<dyn DriveStore>,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, MaktabErrorCode> {
        let blob_region = BlobRegion::try_from(region)?;
        if channel_secret.len() < 32 {
            return Err(MaktabErrorCode::InvalidRequest);
        }
        Ok(Self {
            region: blob_region,
            expected_host: region.hostname(),
            channel_secret,
            keys,
            store,
            clock,
            gc_sweep_budget: Duration::from_millis(GC_SWEEP_SERVER_BUDGET_MS),
        })
    }

    /// Override server-side wall-clock budget for `POST /internal/blob/gc/sweep` (tests).
    pub fn with_gc_sweep_budget(mut self, budget: Duration) -> Self {
        self.gc_sweep_budget = budget;
        self
    }

    pub fn region(&self) -> BlobRegion {
        self.region
    }

    fn verify_channel(
        &self,
        head: &RequestHead,
        expected_path: &str,
    ) -> Result<(), BlobDenyReason> {
        if head.method != Method::Post || head.path() != expected_path {
            return Err(BlobDenyReason::AccessDenied);
        }
        let host_ok = head
            .single_header("host")
            .ok()
            .flatten()
            .is_some_and(|host| host == self.expected_host);
        if !host_ok {
            return Err(BlobDenyReason::WrongAudience);
        }
        let secret_ok = head
            .single_header(CHANNEL_AUTH_HEADER)
            .ok()
            .flatten()
            .is_some_and(|presented| {
                constant_time_eq(presented.as_bytes(), self.channel_secret.expose())
            });
        if !secret_ok {
            return Err(BlobDenyReason::AccessDenied);
        }
        Ok(())
    }

    /// Phase 1: Authenticate the Worker -> API channel and authorize one blob operation.
    /// Always returns an [`AuthorizeBlobResponse`] carrying zero object bytes.
    pub fn handle_authorize(
        &self,
        head: &RequestHead,
        request: &AuthorizeBlobRequest,
    ) -> AuthorizeBlobResponse {
        let decision_uuid = Uuid::parse_str(&request.decision_id).unwrap_or_else(|_| Uuid::nil());
        let _span = tracing::info_span!(
            "drive.blob_authorize",
            decision_id = decision_uuid.as_u128(),
            region = self.region.as_str(),
        )
        .entered();

        if let Err(reason) = self.verify_channel(head, INTERNAL_AUTHORIZE_PATH) {
            return self.denied(request, BlobMethod::Get, reason);
        }
        if request.region != self.region {
            return self.denied(request, BlobMethod::Get, BlobDenyReason::WrongRegion);
        }

        // Verify grant ES256 signature against active regional key ring before reading claims.
        let (_kid, grant) = {
            let guard = self
                .keys
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            match verify_blob_grant(&request.grant_token, guard.verify_keys()) {
                Ok(verified) => verified,
                Err(_) => {
                    return self.denied(request, BlobMethod::Get, BlobDenyReason::InvalidGrant);
                }
            }
        };

        let now = self.clock.now();
        let current_epoch = match self.store.grant_epoch() {
            Ok(epoch) => epoch,
            Err(reason) => return self.denied(request, grant.method, reason),
        };
        if let Err(reason) = grant.validate_for_region(self.region, current_epoch, now) {
            return self.denied(request, grant.method, reason);
        }

        if request.http_method != grant.method.http_method() {
            return self.denied(request, grant.method, BlobDenyReason::MethodMismatch);
        }
        if !matches!(grant.method, BlobMethod::FinalizeUpload) && request.range != Some(grant.range)
        {
            return self.denied(request, grant.method, BlobDenyReason::RangeMismatch);
        }
        if request
            .content_length
            .is_some_and(|len| len > grant.max_bytes || len > MAX_BLOB_CHUNK_BYTES)
        {
            return self.denied(request, grant.method, BlobDenyReason::OversizedBody);
        }

        // Verify ES256 proof-of-possession JWS bound to grant `cnf_jkt`, `grant_hash`, `htm`, `htu`.
        let proof = match verify_blob_proof(&request.proof_token, &grant.cnf_jkt) {
            Ok(proof) => proof,
            Err(_) => return self.denied(request, grant.method, BlobDenyReason::InvalidProof),
        };
        let expected_grant_hash = grant_token_hash(&request.grant_token);
        let expected_url = self.region.blob_url(grant.method);
        if proof.jti.is_empty()
            || !constant_time_eq(proof.grant_hash.as_bytes(), expected_grant_hash.as_bytes())
            || proof.htm != grant.method.http_method()
            || proof.htu != expected_url
            || proof.iat.secs() > now.secs().saturating_add(MAX_GRANT_CLOCK_SKEW_SECS)
            || now.secs().saturating_sub(proof.iat.secs())
                > maktab_protocol::drive_gateway::BLOB_GRANT_TTL_SECS + MAX_GRANT_CLOCK_SKEW_SECS
        {
            return self.denied(request, grant.method, BlobDenyReason::InvalidProof);
        }

        let decision = self.store.authorize_locked(&LockedAuthorizeParams {
            decision_id: &request.decision_id,
            region: self.region,
            grant_jti: &grant.jti,
            grant_expires_at: grant.exp,
            proof_jti: &proof.jti,
            workspace_handle: &grant.workspace_handle,
            subject_id: &grant.subject_id,
            object_version: &grant.object_version,
            representation: grant.representation,
            method: grant.method,
            range: grant.range,
            generation: grant.generation,
            epoch: grant.epoch,
            expected_sha256: grant.expected_sha256.as_deref(),
            content_sha256: request.content_sha256.as_deref(),
            staged_parts: request.staged_parts.as_deref(),
            now,
        });

        match decision {
            Ok(allowed) => {
                self.store.record_authorize_metric(
                    true,
                    BlobDenyReason::Allowed,
                    grant.method,
                    allowed.max_bytes,
                    1,
                );
                tracing::info!(
                    name: "drive.blob_authorize",
                    decision_id = decision_uuid.as_u128(),
                    region = self.region.as_str(),
                    tenant_id = allowed.scope.tenant_id.0.as_u128(),
                    workspace_id = allowed.scope.workspace_id.0.as_u128(),
                    doc_id = allowed.doc_id.0.as_u128(),
                    actor_id = allowed.actor_id.0.as_u128(),
                    outcome = "allowed",
                    reason = BlobDenyReason::Allowed.as_str(),
                    method = grant.method.as_str(),
                    representation = grant.representation.as_str(),
                    generation = grant.generation,
                    epoch = grant.epoch,
                    chunks = 1u64,
                    bytes = allowed.max_bytes,
                    duration_ms = 1u64,
                    "authorized blob operation"
                );
                AuthorizeBlobResponse {
                    decision_id: request.decision_id.clone(),
                    allowed: true,
                    reason: BlobDenyReason::Allowed,
                    storage_key: Some(allowed.storage_key),
                    staged_storage_keys: allowed.staged_storage_keys,
                    total_bytes: Some(allowed.total_bytes),
                    expected_sha256: allowed.expected_sha256,
                    chunk_sha256: allowed.chunk_sha256,
                    finalize_expires_at: allowed.finalize_expires_at,
                    max_bytes: allowed.max_bytes,
                }
            }
            Err(reason) => self.denied(request, grant.method, reason),
        }
    }

    /// Phase 2: Commit a prepared upload finalization ONLY after the Worker confirms that
    /// all staged parts were assembled and written to `request.storage_key` in R2.
    pub fn handle_commit(
        &self,
        head: &RequestHead,
        request: &CommitBlobRequest,
    ) -> CommitBlobResponse {
        let decision_uuid = Uuid::parse_str(&request.decision_id).unwrap_or_else(|_| Uuid::nil());
        let _span = tracing::info_span!(
            "drive.blob_commit",
            decision_id = decision_uuid.as_u128(),
            region = self.region.as_str(),
        )
        .entered();

        if let Err(reason) = self.verify_channel(head, INTERNAL_COMMIT_PATH) {
            return CommitBlobResponse {
                decision_id: request.decision_id.clone(),
                committed: false,
                reason,
                object_version: None,
                total_bytes: None,
            };
        }
        if request.region != self.region {
            return CommitBlobResponse {
                decision_id: request.decision_id.clone(),
                committed: false,
                reason: BlobDenyReason::WrongRegion,
                object_version: None,
                total_bytes: None,
            };
        }

        let now = self.clock.now();
        match self.store.commit_finalize_locked(&LockedCommitParams {
            decision_id: &request.decision_id,
            region: self.region,
            storage_key: &request.storage_key,
            total_bytes: request.total_bytes,
            manifest_sha256: &request.manifest_sha256,
            now,
        }) {
            Ok(committed) => {
                tracing::info!(
                    name: "drive.blob_finalize",
                    decision_id = decision_uuid.as_u128(),
                    region = self.region.as_str(),
                    tenant_id = committed.scope.tenant_id.0.as_u128(),
                    workspace_id = committed.scope.workspace_id.0.as_u128(),
                    doc_id = committed.doc_id.0.as_u128(),
                    actor_id = committed.actor_id.0.as_u128(),
                    outcome = "finalized",
                    reason = BlobDenyReason::Allowed.as_str(),
                    generation = committed.generation,
                    epoch = committed.epoch,
                    bytes = committed.total_bytes,
                    "committed published object version"
                );
                CommitBlobResponse {
                    decision_id: request.decision_id.clone(),
                    committed: true,
                    reason: BlobDenyReason::Allowed,
                    object_version: Some(committed.object_version),
                    total_bytes: Some(committed.total_bytes),
                }
            }
            Err(reason) => {
                tracing::warn!(
                    name: "drive.blob_finalize",
                    decision_id = decision_uuid.as_u128(),
                    region = self.region.as_str(),
                    outcome = "denied",
                    reason = reason.as_str(),
                    "denied finalize commit"
                );
                CommitBlobResponse {
                    decision_id: request.decision_id.clone(),
                    committed: false,
                    reason,
                    object_version: None,
                    total_bytes: None,
                }
            }
        }
    }

    /// Lock ONLY the specified share/subject row, persist revocation to the external WORM
    /// ledger + immutable per-tenant audit chain, and increment that subject's generation.
    /// Does NOT revoke the document owner or other independent shares.
    pub fn revoke_subject(
        &self,
        scope: &RlsScope,
        doc_id: DocumentId,
        subject_id: &str,
        actor_id: ActorId,
    ) -> Result<u64, BlobDenyReason> {
        let now = self.clock.now();
        let next_gen = self
            .store
            .revoke_subject_locked(scope, doc_id, subject_id, actor_id, now)?;
        let epoch = self.store.grant_epoch().unwrap_or(0);
        tracing::info!(
            name: "drive.blob_revoke",
            region = self.region.as_str(),
            tenant_id = scope.tenant_id.0.as_u128(),
            workspace_id = scope.workspace_id.0.as_u128(),
            doc_id = doc_id.0.as_u128(),
            actor_id = actor_id.0.as_u128(),
            outcome = "revoked",
            generation = next_gen,
            epoch,
            "revoked blob authorization subject"
        );
        Ok(next_gen)
    }

    /// Reconcile an older restored database against the external object-locked revocation
    /// ledger and rotate the grant epoch before reopening the gateway.
    pub fn reconcile_after_restore(
        &self,
        ledger: &[RevocationLedgerEntry],
        actor_id: ActorId,
    ) -> Result<u64, BlobDenyReason> {
        let now = self.clock.now();
        let next_epoch = self
            .store
            .reconcile_revocations_and_rotate_epoch(ledger, actor_id, now)?;
        tracing::info!(
            name: "drive.blob_reconcile",
            region = self.region.as_str(),
            actor_id = actor_id.0.as_u128(),
            outcome = "reconciled",
            epoch = next_epoch,
            "reconciled revocation ledger and rotated epoch"
        );
        Ok(next_epoch)
    }

    /// Prune expired consumed nonces and expired grant bindings.
    pub fn prune_expired_nonces(&self) -> usize {
        self.store.prune_expired_nonces(self.clock.now())
    }

    /// Stage-1 background GC sweep hook: marks published R2 object keys in `scope` older than
    /// `max(grace_secs, ORPHAN_SWEEP_MIN_GRACE_SECS)` (`>= 905 s`) with `pending_delete_at`
    /// when referenced by neither a live authorization nor an unexpired pending finalize,
    /// returning the keys and exact `pending_delete_at` timestamps. Rows are only deleted once
    /// [`Self::confirm_published_object_deleted`] is called after R2 confirms deletion.
    pub fn sweep_orphaned_published_objects(
        &self,
        scope: &RlsScope,
        grace_secs: u64,
        limit: usize,
    ) -> Result<Vec<MarkedPublishedObject>, BlobDenyReason> {
        let now = self.clock.now();
        let effective_grace = grace_secs.max(ORPHAN_SWEEP_MIN_GRACE_SECS);
        let older_than =
            maktab_protocol::auth::UnixTime(now.secs().saturating_sub(effective_grace));
        self.store
            .sweep_orphaned_published_objects(scope, older_than, now, limit)
    }

    /// Stage-2 background GC confirmation hook: deletes a `pending_delete_at`-marked
    /// `drive_published_objects` row ONLY after the Worker confirms R2 `DELETE` succeeded and
    /// `pending_delete_at` equals `expected_pending_delete_at`.
    pub fn confirm_published_object_deleted(
        &self,
        scope: &RlsScope,
        storage_key: &str,
        expected_pending_delete_at: maktab_protocol::auth::UnixTime,
    ) -> Result<bool, BlobDenyReason> {
        self.store.confirm_published_object_deleted(
            scope,
            storage_key,
            expected_pending_delete_at,
            self.clock.now(),
        )
    }

    /// Channel-authenticated handler for `POST /internal/blob/gc/sweep` invoked by the regional
    /// Worker's `scheduled()` cron. Marks eligible orphans under forced RLS and signs short-lived
    /// asymmetric ES256 [`GcDeleteTicket`] tokens using the server-only private key in
    /// [`GrantKeyRing`] (never using `AUTHORIZER_CHANNEL_SECRET`).
    ///
    /// Bounded by `self.gc_sweep_budget`: once elapsed time reaches the budget — or if a later
    /// scope fails after tickets have already been minted — returns all tickets already minted
    /// instead of failing the whole batch and stranding marked rows without tickets.
    pub fn handle_gc_sweep(
        &self,
        head: &RequestHead,
        request: &GcSweepRequest,
    ) -> Result<GcSweepResponse, BlobDenyReason> {
        self.verify_channel(head, INTERNAL_GC_SWEEP_PATH)?;
        if request.region != self.region {
            return Err(BlobDenyReason::WrongRegion);
        }
        let started = Instant::now();
        let now = self.clock.now();
        let older_than =
            maktab_protocol::auth::UnixTime(now.secs().saturating_sub(ORPHAN_SWEEP_MIN_GRACE_SECS));
        let cap = (request.limit as usize).clamp(1, 100);
        let scopes = match (request.tenant_id, request.workspace_id) {
            (Some(tenant_id), Some(workspace_id)) => vec![RlsScope {
                tenant_id,
                workspace_id,
                region: self.region.home_region(),
            }],
            (None, None) => self.store.list_gc_candidate_scopes(older_than, now, cap)?,
            _ => return Err(BlobDenyReason::AccessDenied),
        };
        let expires_at = now.plus(GC_TICKET_TTL_SECS);
        let active_key = self
            .keys
            .read()
            .map_err(|_| BlobDenyReason::AuthorityUnavailable)?
            .active()
            .clone();
        let mut tickets = Vec::new();
        for (scope_idx, scope) in scopes.into_iter().enumerate() {
            if tickets.len() >= cap {
                break;
            }
            if scope_idx > 0 && started.elapsed() >= self.gc_sweep_budget {
                break;
            }
            let remaining = cap - tickets.len();
            let marked = match self
                .store
                .sweep_orphaned_published_objects(&scope, older_than, now, remaining)
            {
                Ok(m) => m,
                Err(_) if !tickets.is_empty() => break,
                Err(err) => return Err(err),
            };
            for item in marked {
                let claims = GcTicketClaims {
                    iss: String::from(self.region.auth_origin()),
                    aud: String::from(self.region.gc_ticket_audience()),
                    region: self.region,
                    tenant_id: item.scope.tenant_id,
                    workspace_id: item.scope.workspace_id,
                    storage_key: item.storage_key,
                    pending_delete_at: item.pending_delete_at,
                    iat: now,
                    exp: expires_at,
                };
                let ticket_token = match active_key.sign_gc_ticket(&claims) {
                    Ok(tok) => tok,
                    Err(_) if !tickets.is_empty() => {
                        return Ok(GcSweepResponse {
                            decision_id: request.decision_id.clone(),
                            tickets,
                        });
                    }
                    Err(_) => return Err(BlobDenyReason::AuthorityUnavailable),
                };
                tickets.push(GcDeleteTicket { ticket_token });
            }
        }
        Ok(GcSweepResponse {
            decision_id: request.decision_id.clone(),
            tickets,
        })
    }

    /// Channel-authenticated handler for `POST /internal/blob/gc/confirm` invoked by the
    /// regional Worker's `scheduled()` cron ONLY after `BLOBS.delete(storage_key)` succeeds.
    ///
    /// Verifies channel auth, ES256 ticket signature against [`GrantKeyRing`], expiry allowing
    /// [`MAX_GRANT_CLOCK_SKEW_SECS`] at confirm, and exact `pending_delete_at` equality in SQL.
    /// A refused confirm maps to HTTP `409 Conflict` (`VersionMismatch`), whereas DB/transport
    /// failures map to retryable HTTP `503`.
    pub fn handle_confirm_delete(
        &self,
        head: &RequestHead,
        request: &ConfirmDeleteBlobRequest,
    ) -> ConfirmDeleteBlobResponse {
        if let Err(reason) = self.verify_channel(head, INTERNAL_GC_CONFIRM_PATH) {
            return ConfirmDeleteBlobResponse {
                decision_id: request.decision_id.clone(),
                confirmed: false,
                reason,
            };
        }
        if request.region != self.region {
            return ConfirmDeleteBlobResponse {
                decision_id: request.decision_id.clone(),
                confirmed: false,
                reason: BlobDenyReason::WrongRegion,
            };
        }
        let verify_keys = match self.keys.read() {
            Ok(ring) => ring.verify_keys().to_vec(),
            Err(_) => {
                return ConfirmDeleteBlobResponse {
                    decision_id: request.decision_id.clone(),
                    confirmed: false,
                    reason: BlobDenyReason::AuthorityUnavailable,
                };
            }
        };
        let Ok((_kid, claims)) = verify_gc_ticket(&request.ticket_token, &verify_keys) else {
            return ConfirmDeleteBlobResponse {
                decision_id: request.decision_id.clone(),
                confirmed: false,
                reason: BlobDenyReason::InvalidGrant,
            };
        };
        if claims.region != self.region
            || claims.iss != self.region.auth_origin()
            || claims.aud != self.region.gc_ticket_audience()
        {
            return ConfirmDeleteBlobResponse {
                decision_id: request.decision_id.clone(),
                confirmed: false,
                reason: BlobDenyReason::WrongRegion,
            };
        }
        let now_secs = self.clock.now().secs();
        if claims.exp.secs() <= claims.iat.secs()
            || claims.exp.secs() - claims.iat.secs() > GC_TICKET_TTL_SECS
            || claims.iat.secs() > now_secs.saturating_add(MAX_GRANT_CLOCK_SKEW_SECS)
        {
            return ConfirmDeleteBlobResponse {
                decision_id: request.decision_id.clone(),
                confirmed: false,
                reason: BlobDenyReason::InvalidGrant,
            };
        }
        // Allow `MAX_GRANT_CLOCK_SKEW_SECS` grace at confirm (Worker enforces strict safety margin before delete).
        if now_secs > claims.exp.secs().saturating_add(MAX_GRANT_CLOCK_SKEW_SECS) {
            return ConfirmDeleteBlobResponse {
                decision_id: request.decision_id.clone(),
                confirmed: false,
                reason: BlobDenyReason::ExpiredGrant,
            };
        }
        let scope = RlsScope {
            tenant_id: claims.tenant_id,
            workspace_id: claims.workspace_id,
            region: self.region.home_region(),
        };
        match self.confirm_published_object_deleted(
            &scope,
            &claims.storage_key,
            claims.pending_delete_at,
        ) {
            Ok(true) => ConfirmDeleteBlobResponse {
                decision_id: request.decision_id.clone(),
                confirmed: true,
                reason: BlobDenyReason::Allowed,
            },
            Ok(false) => ConfirmDeleteBlobResponse {
                decision_id: request.decision_id.clone(),
                confirmed: false,
                reason: BlobDenyReason::VersionMismatch,
            },
            Err(reason) => ConfirmDeleteBlobResponse {
                decision_id: request.decision_id.clone(),
                confirmed: false,
                reason,
            },
        }
    }

    fn denied(
        &self,
        request: &AuthorizeBlobRequest,
        method: BlobMethod,
        reason: BlobDenyReason,
    ) -> AuthorizeBlobResponse {
        self.store
            .record_authorize_metric(false, reason, method, 0, 1);
        let decision_uuid = Uuid::parse_str(&request.decision_id).unwrap_or_else(|_| Uuid::nil());
        tracing::warn!(
            name: "drive.blob_authorize",
            decision_id = decision_uuid.as_u128(),
            region = self.region.as_str(),
            outcome = "denied",
            reason = reason.as_str(),
            method = method.as_str(),
            duration_ms = 1u64,
            "denied blob operation"
        );
        AuthorizeBlobResponse {
            decision_id: request.decision_id.clone(),
            allowed: false,
            reason,
            storage_key: None,
            staged_storage_keys: None,
            total_bytes: None,
            expected_sha256: None,
            chunk_sha256: None,
            finalize_expires_at: None,
            max_bytes: 0,
        }
    }
}
