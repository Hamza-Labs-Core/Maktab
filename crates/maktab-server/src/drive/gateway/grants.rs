//! Short-lived (<=30 s) signed EU/US blob grant issuance under forced RLS.
//!
//! Clients authenticate to their regional API via host-only session or DPoP-bound access
//! token. Under forced RLS, [`BlobGrantIssuer`] resolves the per-share/per-actor access
//! grant, expiry, role, and allowed representation, then returns headers-only grant material
//! bound to one exact method, single aligned byte range (`<= 4 MiB`), subject, generation,
//! epoch, and proof thumbprint. Regional cookies, master keys, and raw share capabilities
//! are never included.

use super::{
    workspace_handle_for, DriveStore, GrantKeyRing, IssuedGrantBinding, RlsScope, StagedPartRecord,
};
use crate::clock::Clock;
use crate::drive::share_blob::{link_subject_of, LINK_SUBJECT_PREFIX};
use core::fmt;
use maktab_crypto::{base64url_decode, base64url_encode, random_array, SecureRandom};
use maktab_protocol::auth::UnixTime;
use maktab_protocol::drive_gateway::{
    BlobDenyReason, BlobGrantClaims, BlobMethod, BlobRegion, BlobRepresentation, ByteInterval,
    RolloutMode, BLOB_GRANT_HEADER, BLOB_GRANT_TTL_SECS, MAX_BLOB_CHUNK_BYTES,
    MAX_BLOB_OBJECT_BYTES, MAX_STAGED_PARTS,
};
use maktab_protocol::{ActorId, DocumentId, HomeRegion, MaktabErrorCode, RequestId};
use std::sync::{Arc, RwLock};
use uuid::Uuid;

/// Default expiry window for abandoned staged upload parts (15 minutes).
pub const STAGED_PART_TTL_SECS: u64 = 15 * 60;

/// Authenticated caller context resolved by the regional API's session or DPoP middleware.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AuthenticatedCaller {
    pub request_id: RequestId,
    pub scope: RlsScope,
    pub actor_id: ActorId,
    /// Opaque principal/share-link subject ID (e.g. `"owner:<uuid>"` or `"share:<link_id>"`).
    pub subject_id: String,
}

/// A share-link session that `ShareGateway::check` admitted for one document and one
/// representation. Only [`crate::drive::share_blob::admit_link_blob`] builds it, so a
/// link never gets a blob grant without that check. It carries the link, the link
/// generation and the ACL epoch the check ran at.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LinkBlobCaller {
    caller: AuthenticatedCaller,
    doc_id: DocumentId,
    representation: BlobRepresentation,
    link_id: Uuid,
    generation: u64,
    acl_epoch: u64,
}

impl LinkBlobCaller {
    pub(crate) fn new(
        request_id: RequestId,
        scope: RlsScope,
        doc_id: DocumentId,
        representation: BlobRepresentation,
        link_id: Uuid,
        generation: u64,
        acl_epoch: u64,
    ) -> Self {
        Self {
            caller: AuthenticatedCaller {
                request_id,
                scope,
                actor_id: ActorId(link_id),
                subject_id: link_subject_of(link_id),
            },
            doc_id,
            representation,
            link_id,
            generation,
            acl_epoch,
        }
    }

    pub fn link_id(&self) -> Uuid {
        self.link_id
    }

    /// The link generation the check ran at.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// The workspace ACL epoch the check ran at. The grant carries it as its generation.
    pub fn acl_epoch(&self) -> u64 {
        self.acl_epoch
    }

    pub fn subject_id(&self) -> &str {
        &self.caller.subject_id
    }
}

/// Client request for a single-chunk or finalize blob grant.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IssueGrantRequest {
    pub doc_id: DocumentId,
    pub method: BlobMethod,
    pub representation: BlobRepresentation,
    pub range: ByteInterval,
    /// RFC 7638 SHA-256 thumbprint of the client's DPoP / proof public key.
    pub cnf_jkt: String,
    /// Required for `PutPart` (part SHA-256) and `FinalizeUpload` (parts manifest SHA-256).
    pub expected_sha256: Option<String>,
    /// Required for `PutPart` and `FinalizeUpload`: opaque upload identifier.
    pub upload_id: Option<String>,
    /// Required for `PutPart` and `FinalizeUpload`: immutable target object version.
    pub target_version: Option<String>,
}

/// Headers-only grant bundle returned to the client.
/// Never carries regional cookies, master keys, or raw share link capabilities.
#[derive(Clone, Eq, PartialEq)]
pub struct IssuedBlobGrant {
    pub header_name: &'static str,
    pub grant_token: String,
    pub gateway_url: String,
    pub method: BlobMethod,
    pub range: ByteInterval,
    pub expires_at: UnixTime,
    pub generation: u64,
    pub epoch: u64,
}

impl fmt::Debug for IssuedBlobGrant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IssuedBlobGrant")
            .field("gateway_url", &self.gateway_url)
            .field("method", &self.method)
            .field("expires_at", &self.expires_at)
            .field("generation", &self.generation)
            .field("epoch", &self.epoch)
            .finish_non_exhaustive()
    }
}

/// Regional signed blob grant issuer (`eu` and `us` ONLY).
pub struct BlobGrantIssuer {
    region: BlobRegion,
    keys: Arc<RwLock<GrantKeyRing>>,
    store: Arc<dyn DriveStore>,
    clock: Arc<dyn Clock>,
    rng: Arc<dyn SecureRandom>,
}

impl BlobGrantIssuer {
    /// Construct a grant issuer for `region`. Rejects `HomeRegion::MeKsa` and `HomeRegion::Ae`
    /// with `MaktabErrorCode::ResidencyViolation`.
    pub fn new(
        region: HomeRegion,
        keys: Arc<RwLock<GrantKeyRing>>,
        store: Arc<dyn DriveStore>,
        clock: Arc<dyn Clock>,
        rng: Arc<dyn SecureRandom>,
    ) -> Result<Self, MaktabErrorCode> {
        let blob_region = BlobRegion::try_from(region)?;
        Ok(Self {
            region: blob_region,
            keys,
            store,
            clock,
            rng,
        })
    }

    pub fn region(&self) -> BlobRegion {
        self.region
    }

    /// Issue one 30 s ES256 signed blob grant under forced RLS.
    ///
    /// When the store derives access from the Drive ACL, a share-link subject is refused
    /// here: a link session gets its grant from [`Self::issue_for_link`] only.
    pub fn issue(
        &self,
        caller: &AuthenticatedCaller,
        request: &IssueGrantRequest,
    ) -> Result<IssuedBlobGrant, BlobDenyReason> {
        if self.store.acl_authoritative() && caller.subject_id.starts_with(LINK_SUBJECT_PREFIX) {
            return self.deny(request, BlobDenyReason::AccessDenied);
        }
        self.issue_checked(caller, request, None)
    }

    /// Issue a read grant to a link session that `ShareGateway::check` admitted for this
    /// document and representation. The grant's subject is the link, and its generation
    /// is the ACL epoch of that check: any later change to the link or to the workspace's
    /// access raises the epoch, and the grant stops working.
    pub fn issue_for_link(
        &self,
        link: &LinkBlobCaller,
        request: &IssueGrantRequest,
    ) -> Result<IssuedBlobGrant, BlobDenyReason> {
        if request.doc_id != link.doc_id
            || request.representation != link.representation
            || !matches!(request.method, BlobMethod::Get | BlobMethod::Head)
        {
            return self.deny(request, BlobDenyReason::AccessDenied);
        }
        self.issue_checked(&link.caller, request, Some(link.acl_epoch))
    }

    fn issue_checked(
        &self,
        caller: &AuthenticatedCaller,
        request: &IssueGrantRequest,
        link_epoch: Option<u64>,
    ) -> Result<IssuedBlobGrant, BlobDenyReason> {
        let _span = tracing::info_span!(
            "drive.blob_grant",
            request_id = caller.request_id.0.as_u128(),
            region = self.region.as_str(),
            tenant_id = caller.scope.tenant_id.0.as_u128(),
            workspace_id = caller.scope.workspace_id.0.as_u128(),
            doc_id = request.doc_id.0.as_u128(),
            actor_id = caller.actor_id.0.as_u128(),
        )
        .entered();

        if caller.scope.region != self.region.home_region() {
            return self.deny(request, BlobDenyReason::ResidencyViolation);
        }
        let issuance_enabled = self
            .store
            .issuance_enabled()
            .map_err(|reason| self.emit_deny(request, reason))?;
        if !issuance_enabled {
            return self.deny(request, BlobDenyReason::RolloutClosed);
        }
        if caller.subject_id.is_empty() || !is_valid_jkt(&request.cnf_jkt) {
            return self.deny(request, BlobDenyReason::InvalidProof);
        }
        let range = ByteInterval::new(request.range.start, request.range.end_inclusive)
            .map_err(|reason| self.emit_deny(request, reason))?;

        let Some((doc, access)) = self.store.read_document_and_grant_rls(
            &caller.scope,
            request.doc_id,
            &caller.subject_id,
        )?
        else {
            return self.deny(request, BlobDenyReason::AccessDenied);
        };

        if access.actor_id != caller.actor_id {
            return self.deny(request, BlobDenyReason::AccessDenied);
        }
        // A link session's grant is tied to the ACL epoch its check ran at.
        if link_epoch.is_some_and(|epoch| epoch != access.generation) {
            return self.deny(request, BlobDenyReason::Revoked);
        }

        let workspace_handle = workspace_handle_for(doc.workspace_id);

        // Enforce rollout posture (DenyFirst / Canary / Enabled).
        let rollout_mode = self
            .store
            .rollout_mode()
            .map_err(|reason| self.emit_deny(request, reason))?;
        match rollout_mode {
            RolloutMode::DenyFirst => return self.deny(request, BlobDenyReason::RolloutClosed),
            RolloutMode::Canary => {
                if !self.store.is_canary_workspace(&workspace_handle) {
                    return self.deny(request, BlobDenyReason::RolloutClosed);
                }
            }
            RolloutMode::Enabled => {}
        }

        let now = self.clock.now();
        if access.revoked {
            return self.deny(request, BlobDenyReason::Revoked);
        }
        if access
            .share_expires_at
            .is_some_and(|share_exp| now.secs() > share_exp.secs())
        {
            return self.deny(request, BlobDenyReason::Revoked);
        }
        if !request
            .representation
            .is_allowed_for(access.role, access.view_only, request.method)
        {
            let reason = if request.representation == BlobRepresentation::CiphertextChunk {
                BlobDenyReason::ViewerSourceForbidden
            } else {
                BlobDenyReason::AccessDenied
            };
            return self.deny(request, reason);
        }

        // The gateway's upload path is for Vault ciphertext only. A Standard original goes
        // through quarantine; nothing uploaded here may become the item's served bytes.
        if matches!(
            request.method,
            BlobMethod::PutPart | BlobMethod::FinalizeUpload
        ) && !self
            .store
            .accepts_direct_upload(&caller.scope, request.doc_id)
            .map_err(|reason| self.emit_deny(request, reason))?
        {
            return self.deny(request, BlobDenyReason::AccessDenied);
        }

        // Validate bounds and staged upload metadata.
        let (object_version, expected_sha256, max_bytes, staged_part_index) = match request.method {
            BlobMethod::Get | BlobMethod::Head => {
                let total = match request.representation {
                    BlobRepresentation::CiphertextChunk => doc.total_bytes,
                    BlobRepresentation::WatermarkedTile => doc
                        .watermarked_tile_bytes
                        .ok_or_else(|| self.emit_deny(request, BlobDenyReason::AccessDenied))?,
                    BlobRepresentation::StagedPart => {
                        return self.deny(request, BlobDenyReason::AccessDenied);
                    }
                };
                if total > MAX_BLOB_OBJECT_BYTES || range.end_inclusive >= MAX_BLOB_OBJECT_BYTES {
                    return self.deny(request, BlobDenyReason::OversizedBody);
                }
                if total == 0 || range.end_inclusive >= total {
                    return self.deny(request, BlobDenyReason::RangeMismatch);
                }
                (doc.object_version.clone(), None, range.len(), None)
            }
            BlobMethod::PutPart => {
                let upload_id = request
                    .upload_id
                    .as_deref()
                    .filter(|id| !id.is_empty())
                    .ok_or_else(|| self.emit_deny(request, BlobDenyReason::InvalidGrant))?;
                let target_version = request
                    .target_version
                    .as_deref()
                    .filter(|ver| !ver.is_empty())
                    .ok_or_else(|| self.emit_deny(request, BlobDenyReason::InvalidGrant))?;
                let sha_hex = request
                    .expected_sha256
                    .as_deref()
                    .filter(|hex| is_valid_sha256_hex(hex))
                    .ok_or_else(|| self.emit_deny(request, BlobDenyReason::DigestMismatch))?;
                let nonce: [u8; 16] = random_array(self.rng.as_ref())
                    .map_err(|_| self.emit_deny(request, BlobDenyReason::AuthorityUnavailable))?;
                let part_index = range.chunk_index();
                if part_index >= MAX_STAGED_PARTS || range.end_inclusive >= MAX_BLOB_OBJECT_BYTES {
                    return self.deny(request, BlobDenyReason::OversizedBody);
                }
                let storage_key = self
                    .store
                    .derive_staged_part_key(&caller.scope, upload_id, part_index, &nonce)
                    .map_err(|reason| self.emit_deny(request, reason))?;
                self.store.register_staged_part(StagedPartRecord {
                    upload_id: upload_id.to_owned(),
                    tenant_id: caller.scope.tenant_id,
                    workspace_id: caller.scope.workspace_id,
                    doc_id: request.doc_id,
                    target_version: target_version.to_owned(),
                    part_index,
                    range,
                    storage_key,
                    expected_sha256: sha_hex.to_owned(),
                    size_bytes: range.len(),
                    expires_at: now.plus(STAGED_PART_TTL_SECS),
                    uploaded: false,
                    committed: false,
                })?;
                (
                    target_version.to_owned(),
                    Some(sha_hex.to_owned()),
                    range.len(),
                    Some(part_index),
                )
            }
            BlobMethod::FinalizeUpload => {
                let _upload_id = request
                    .upload_id
                    .as_deref()
                    .filter(|id| !id.is_empty())
                    .ok_or_else(|| self.emit_deny(request, BlobDenyReason::InvalidGrant))?;
                let target_version = request
                    .target_version
                    .as_deref()
                    .filter(|ver| !ver.is_empty())
                    .ok_or_else(|| self.emit_deny(request, BlobDenyReason::InvalidGrant))?;
                let sha_hex = request
                    .expected_sha256
                    .as_deref()
                    .filter(|hex| is_valid_sha256_hex(hex))
                    .ok_or_else(|| self.emit_deny(request, BlobDenyReason::DigestMismatch))?;
                (
                    target_version.to_owned(),
                    Some(sha_hex.to_owned()),
                    MAX_BLOB_CHUNK_BYTES,
                    None,
                )
            }
        };

        let jti_bytes: [u8; 16] = random_array(self.rng.as_ref())
            .map_err(|_| self.emit_deny(request, BlobDenyReason::AuthorityUnavailable))?;
        let jti = base64url_encode(&jti_bytes);
        let epoch = self
            .store
            .grant_epoch()
            .map_err(|reason| self.emit_deny(request, reason))?;
        let expires_at = now.plus(BLOB_GRANT_TTL_SECS);

        let claims = BlobGrantClaims {
            iss: String::from(self.region.auth_origin()),
            aud: String::from(self.region.gateway_audience()),
            region: self.region,
            epoch,
            jti: jti.clone(),
            iat: now,
            exp: expires_at,
            workspace_handle,
            subject_id: caller.subject_id.clone(),
            object_version,
            representation: request.representation,
            method: request.method,
            range,
            generation: access.generation,
            cnf_jkt: request.cnf_jkt.clone(),
            expected_sha256,
            max_bytes,
        };

        let grant_token = {
            let guard = self
                .keys
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard
                .active()
                .sign_blob_grant(&claims)
                .map_err(|_| self.emit_deny(request, BlobDenyReason::AuthorityUnavailable))?
        };

        self.store.register_issued_grant(
            jti,
            IssuedGrantBinding {
                scope: caller.scope,
                doc_id: request.doc_id,
                subject_id: caller.subject_id.clone(),
                actor_id: caller.actor_id,
                upload_id: request.upload_id.clone(),
                staged_part_index,
                target_version: request.target_version.clone(),
                expires_at,
            },
        )?;
        self.store.record_grant_issued();

        tracing::info!(
            name: "drive.blob_grant",
            region = self.region.as_str(),
            outcome = "granted",
            reason = BlobDenyReason::Allowed.as_str(),
            method = request.method.as_str(),
            representation = request.representation.as_str(),
            generation = access.generation,
            epoch,
            bytes = max_bytes,
            "issued signed blob grant"
        );

        Ok(IssuedBlobGrant {
            header_name: BLOB_GRANT_HEADER,
            grant_token,
            gateway_url: self.region.blob_url(request.method),
            method: request.method,
            range,
            expires_at,
            generation: access.generation,
            epoch,
        })
    }

    fn emit_deny(&self, request: &IssueGrantRequest, reason: BlobDenyReason) -> BlobDenyReason {
        tracing::warn!(
            name: "drive.blob_grant",
            region = self.region.as_str(),
            outcome = "denied",
            reason = reason.as_str(),
            method = request.method.as_str(),
            representation = request.representation.as_str(),
            "denied blob grant"
        );
        reason
    }

    fn deny<T>(
        &self,
        request: &IssueGrantRequest,
        reason: BlobDenyReason,
    ) -> Result<T, BlobDenyReason> {
        Err(self.emit_deny(request, reason))
    }
}

fn is_valid_jkt(jkt: &str) -> bool {
    base64url_decode(jkt)
        .map(|bytes| bytes.len() == 32)
        .unwrap_or(false)
}

fn is_valid_sha256_hex(hex: &str) -> bool {
    hex.len() == 64 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}
