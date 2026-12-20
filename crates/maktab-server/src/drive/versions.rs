//! Object creation and immutable-mode version storage.
//!
//! * The protection mode is fixed at creation and resolved from the database on every
//!   path. It is never inferred from a filename, a media type or a client flag, and no
//!   write, move, restore or job can change it. A request naming the other mode is a
//!   `409` after authorization.
//! * Standard bytes are sealed under the active regional workspace key with a fresh
//!   reserved salt, re-opened and compared before anything is published, stored under an
//!   opaque blob name and published by one atomic pointer write guarded by the expected
//!   head and the ACL generation.
//! * Reads authorize first, unwrap the key through the broker, check the stored digest
//!   and open against the context rebuilt from authorized database rows.
//! * Vault bytes are opaque client ciphertext. The server stores and returns them and
//!   never requests a key for them.
//! * A regional dependency failure is a retryable `503`. There is no plaintext fallback.
//!
//! [`DriveService::write_version`] is the publication primitive. Client uploads of
//! Standard content reach it only through quarantine (S04-05).

use crate::authz::policy::{
    Authorizer, AuthzError, JobAuthorization, KeyAdmin, QuarantineTicket, QuarantineWrite,
    RequestScope, StandardPublish, StandardRead, VaultPublish, VaultRead, WriteGrant,
};
use crate::drive::acl::{AclEntryRow, AclSubject};
use crate::storage::blobs::{BlobError, BlobNamespace, VaultCiphertext};
use crate::storage::kms::{KeyBroker, KeyError, StandardKeyBroker};
use crate::storage::store::{
    BlobName, EnvelopePointer, Inserted, ObjectRow, StoreError, StoreKeys, TxScope, VersionRow,
    WriteReservation,
};
use crate::storage::telemetry::{self, Trace};
use crate::storage::{StorageConfigError, StorageRuntime};
use maktab_crypto::envelope::{self, StandardContext};
use maktab_crypto::kdf::{blob_name, workspace_address_key, DataKey};
use maktab_crypto::{constant_time_eq, random_array, sha256};
use maktab_protocol::drive::{AccessBoundary, ItemId};
use maktab_protocol::objects::{
    CreateObjectRequest, ObjectHead, ObjectScope, Purpose, StorageErrorCode, StorageOutcome,
    StorageReason, MAX_CHUNKS, MAX_CHUNK_BYTES, STANDARD_SCHEMA_VER,
};
use maktab_protocol::sharing::ShareRole;
use maktab_protocol::{EncryptionMode, ObjectId, TenantId, WorkspaceId};
use std::sync::Arc;
use zeroize::Zeroizing;

/// A colliding salt is replaced by a fresh one at most this many times.
const SALT_ATTEMPTS: usize = 4;
/// Longest accepted `Idempotency-Key`.
pub const MAX_IDEMPOTENCY_KEY_BYTES: usize = 128;

/// A storage API failure. It carries only a generic, bilingual error code.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DriveError(pub StorageErrorCode);

impl DriveError {
    pub const fn code(self) -> StorageErrorCode {
        self.0
    }

    const fn unavailable() -> Self {
        Self(StorageErrorCode::Unavailable)
    }
}

impl From<AuthzError> for DriveError {
    fn from(error: AuthzError) -> Self {
        Self(error.code())
    }
}

impl From<KeyError> for DriveError {
    /// A missing, disabled or unreachable key denies the work and is retryable. It never
    /// degrades to plaintext or to another region.
    fn from(_: KeyError) -> Self {
        Self::unavailable()
    }
}

impl core::fmt::Display for DriveError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.0.as_str())
    }
}

impl std::error::Error for DriveError {}

/// Regional drive storage service.
#[derive(Clone)]
pub struct DriveService {
    rt: StorageRuntime,
    authz: Authorizer,
    broker: Arc<StandardKeyBroker>,
}

impl DriveService {
    /// Build the service. Fails when any dependency belongs to another region.
    pub fn new(rt: StorageRuntime) -> Result<Self, StorageConfigError> {
        rt.validate()?;
        let authz = Authorizer::new(rt.region, rt.store.clone(), rt.clock.clone());
        let broker = Arc::new(StandardKeyBroker::new(
            rt.region,
            Arc::new(StoreKeys(rt.store.clone())),
            rt.kms.clone(),
            rt.clock.clone(),
        ));
        Ok(Self { rt, authz, broker })
    }

    pub fn authorizer(&self) -> &Authorizer {
        &self.authz
    }

    pub fn broker(&self) -> &Arc<StandardKeyBroker> {
        &self.broker
    }

    pub fn runtime(&self) -> &StorageRuntime {
        &self.rt
    }

    fn elapsed(&self, started: u64) -> u64 {
        self.rt.clock.now_ms().saturating_sub(started)
    }

    fn namespace(
        &self,
        mode: EncryptionMode,
        tenant: TenantId,
        workspace: WorkspaceId,
    ) -> BlobNamespace {
        BlobNamespace {
            region: self.rt.region,
            mode,
            tenant,
            workspace,
            staging: false,
        }
    }

    /// Restricted quarantine staging of one Standard workspace.
    fn staging_namespace(&self, tenant: TenantId, workspace: WorkspaceId) -> BlobNamespace {
        BlobNamespace {
            staging: true,
            ..self.namespace(EncryptionMode::Standard, tenant, workspace)
        }
    }

    fn name_for(
        &self,
        tenant: TenantId,
        workspace: WorkspaceId,
        sealed: &[u8],
    ) -> Result<BlobName, DriveError> {
        let key: DataKey =
            workspace_address_key(&self.rt.address_root, self.rt.region, tenant, workspace)
                .map_err(|_| DriveError::unavailable())?;
        Ok(BlobName(blob_name(&key, sealed)))
    }

    /// `POST /workspaces/{id}/objects`. The mode is explicit and permanent. Repeating a
    /// key with the same body returns the original result; a different body is a `409`.
    pub fn create_object(
        &self,
        scope: &RequestScope,
        workspace: WorkspaceId,
        idempotency_key: &str,
        request: &CreateObjectRequest,
    ) -> Result<ObjectHead, DriveError> {
        let valid_key = (1..=MAX_IDEMPOTENCY_KEY_BYTES).contains(&idempotency_key.len())
            && idempotency_key.bytes().all(|byte| byte.is_ascii_graphic());
        if !valid_key {
            return Err(DriveError(StorageErrorCode::InvalidRequest));
        }
        let grant = self
            .authz
            .authorize_create(scope, workspace, request.parent_id)?;
        let body = serde_json::to_vec(request)
            .map_err(|_| DriveError(StorageErrorCode::InvalidRequest))?;
        let row = ObjectRow {
            tenant_id: scope.tenant,
            workspace_id: workspace,
            object_id: request.object_id,
            mode: request.mode,
            head_version: 0,
            parent_id: request.parent_id,
            // The creator grant: ownership, as in `drive_items.owner_id`.
            owner_id: grant.actor(),
            boundary: AccessBoundary::Inherit,
        };
        match self
            .rt
            .store
            .insert_object(&grant.tx(), row, idempotency_key, sha256(&body))
        {
            Ok(Inserted::Created(head) | Inserted::Replayed(head)) => Ok(head),
            Err(StoreError::IdempotencyMismatch | StoreError::Conflict) => {
                Err(DriveError(StorageErrorCode::IdempotencyConflict))
            }
            // The ID was once bound to the other mode.
            Err(StoreError::Immutable) => Err(DriveError(StorageErrorCode::ModeMismatch)),
            Err(StoreError::Constraint) => Err(DriveError(StorageErrorCode::InvalidRequest)),
            Err(StoreError::NoScope) => Err(DriveError(StorageErrorCode::NotFound)),
            Err(StoreError::Unavailable) => Err(DriveError::unavailable()),
        }
    }

    /// Replace the grant of one subject. Only the owner may, and the change bumps the ACL
    /// generation, which invalidates every outstanding grant and job of the workspace.
    pub fn share(
        &self,
        scope: &RequestScope,
        workspace: WorkspaceId,
        object: ObjectId,
        subject: AclSubject,
        role: ShareRole,
        signer: bool,
    ) -> Result<u64, DriveError> {
        let grant = self.authz.authorize_acl_change(scope, workspace, object)?;
        let entry = AclEntryRow {
            item_id: ItemId(grant.object().0),
            subject,
            role,
            signer,
        };
        let generation = self
            .rt
            .store
            .put_acl(&grant.tx(), grant.workspace(), grant.object(), entry)
            .map_err(store_failure)?;
        self.broker.evict_workspace(scope.tenant, workspace);
        Ok(generation)
    }

    /// Remove the grant of one subject. Same authority and the same generation bump.
    pub fn unshare(
        &self,
        scope: &RequestScope,
        workspace: WorkspaceId,
        object: ObjectId,
        subject: AclSubject,
    ) -> Result<u64, DriveError> {
        let grant = self.authz.authorize_acl_change(scope, workspace, object)?;
        let generation = self
            .rt
            .store
            .delete_acl(&grant.tx(), grant.workspace(), grant.object(), subject)
            .map_err(store_failure)?;
        self.broker.evict_workspace(scope.tenant, workspace);
        Ok(generation)
    }

    /// Write the next original version. `If-Match` must name the current head.
    pub fn write_version(
        &self,
        scope: &RequestScope,
        workspace: WorkspaceId,
        object: ObjectId,
        declared_mode: EncryptionMode,
        if_match: Option<u64>,
        body: &[u8],
    ) -> Result<ObjectHead, DriveError> {
        match self
            .authz
            .authorize_write(scope, workspace, object, declared_mode, if_match)?
        {
            WriteGrant::Standard(grant) => self.publish(&grant, body),
            WriteGrant::Vault(grant) => self.publish_vault(&grant, &VaultCiphertext(body.to_vec())),
        }
    }

    /// Publish a server-produced derivative of the Standard version a job pins.
    pub fn write_derivative(
        &self,
        job: &JobAuthorization,
        purpose: Purpose,
        bytes: &[u8],
    ) -> Result<ObjectHead, DriveError> {
        let grant = self.authz.authorize_derivative(job, purpose)?;
        self.publish(&grant, bytes)
    }

    fn seal_failure(&self, trace: &Trace, started: u64, reason: StorageReason) -> DriveError {
        let outcome = match reason {
            StorageReason::Kms | StorageReason::Store | StorageReason::Blob => {
                StorageOutcome::Unavailable
            }
            _ => StorageOutcome::Rejected,
        };
        telemetry::envelope_seal(trace, outcome, reason, 0, self.elapsed(started));
        match reason {
            StorageReason::StaleHead => DriveError(StorageErrorCode::StaleHead),
            _ => DriveError::unavailable(),
        }
    }

    /// Seal, verify and atomically publish one Standard representation.
    pub fn publish(
        &self,
        grant: &StandardPublish,
        plaintext: &[u8],
    ) -> Result<ObjectHead, DriveError> {
        self.publish_with(grant, plaintext, |_| Ok(()))
    }

    /// [`Self::publish`], with `before_commit` shown the pointer that is about to be
    /// published. An error there aborts the publication and drops the sealed bytes.
    fn publish_with(
        &self,
        grant: &StandardPublish,
        plaintext: &[u8],
        before_commit: impl FnOnce(&EnvelopePointer) -> Result<(), DriveError>,
    ) -> Result<ObjectHead, DriveError> {
        let _span = tracing::info_span!("envelope.seal").entered();
        let started = self.rt.clock.now_ms();
        let trace = grant.trace();
        let scope = *grant.scope();
        let total_len = plaintext.len() as u64;
        if total_len > MAX_CHUNKS * MAX_CHUNK_BYTES as u64 {
            return Err(DriveError(StorageErrorCode::TooLarge));
        }
        let key = self.broker.unwrap_for_publish(grant)?;
        let context = StandardContext {
            region: self.rt.region,
            dek_id: grant.dek_id(),
            scope,
        };
        // Reserve a fresh salt and the complete write dimensions before encrypting.
        let chunks = plaintext.len().div_ceil(MAX_CHUNK_BYTES).max(1) as u64;
        let mut reserved = None;
        for _ in 0..SALT_ATTEMPTS {
            let salt: [u8; 32] = random_array(self.rt.rng.as_ref())
                .map_err(|_| self.seal_failure(&trace, started, StorageReason::Kms))?;
            let reservation = WriteReservation {
                scope,
                dek_id: grant.dek_id(),
                salt,
                chunks,
                total_len,
            };
            match self.rt.store.reserve_write(&grant.tx(), reservation) {
                Ok(()) => {
                    reserved = Some(salt);
                    break;
                }
                Err(StoreError::Conflict) => {
                    telemetry::envelope_seal(
                        &trace,
                        StorageOutcome::Rejected,
                        StorageReason::SaltReuse,
                        0,
                        self.elapsed(started),
                    );
                }
                Err(_) => return Err(self.seal_failure(&trace, started, StorageReason::Store)),
            }
        }
        let Some(salt) = reserved else {
            return Err(self.seal_failure(&trace, started, StorageReason::SaltReuse));
        };
        let sealed = envelope::seal(&context, &key, &salt, plaintext)
            .map_err(|_| self.seal_failure(&trace, started, StorageReason::Tampered))?;
        // Validate bounds, order, lengths and every tag before anything is published.
        let verified = envelope::inspect(&context, &sealed).is_ok_and(|layout| {
            layout.salt == salt && layout.chunks == chunks && layout.total_len == total_len
        }) && envelope::open(&context, &key, &sealed)
            .is_ok_and(|reopened| constant_time_eq(&reopened, plaintext));
        if !verified {
            return Err(self.seal_failure(&trace, started, StorageReason::Tampered));
        }
        let sealed_digest = sha256(&sealed);
        let blob_ref = self.name_for(scope.tenant_id, scope.workspace_id, &sealed)?;
        let namespace = self.namespace(
            EncryptionMode::Standard,
            scope.tenant_id,
            scope.workspace_id,
        );
        self.rt
            .blobs
            .put(&namespace, &blob_ref, &sealed)
            .map_err(|_| self.seal_failure(&trace, started, StorageReason::Blob))?;
        let row = VersionRow {
            scope,
            mode: EncryptionMode::Standard,
            pointer: EnvelopePointer {
                dek_id: Some(grant.dek_id()),
                salt: Some(salt),
                blob_ref,
                sealed_digest,
            },
        };
        // Recheck authorization at publication, then publish the pointer atomically.
        let published = before_commit(&row.pointer)
            .and_then(|()| grant.recheck(&self.authz).map_err(DriveError::from))
            .and_then(|()| {
                self.rt
                    .store
                    .publish_version(
                        &grant.tx(),
                        row,
                        grant.expected_head(),
                        grant.acl_generation(),
                    )
                    .map_err(|error| {
                        let reason = match error {
                            StoreError::Conflict => StorageReason::StaleHead,
                            StoreError::Immutable | StoreError::Constraint => StorageReason::Mode,
                            _ => StorageReason::Store,
                        };
                        self.seal_failure(&trace, started, reason)
                    })
            });
        match published {
            Ok(head) => {
                telemetry::envelope_seal(
                    &trace,
                    StorageOutcome::Published,
                    StorageReason::None,
                    total_len,
                    self.elapsed(started),
                );
                Ok(head)
            }
            Err(error) => {
                // Nothing was published: drop the staged ciphertext.
                let _ = self.rt.blobs.delete(&namespace, &blob_ref);
                Err(error)
            }
        }
    }

    /// Seal untrusted upload bytes into restricted quarantine staging. Nothing is
    /// published: no reader, index or preview can reach a staged blob.
    pub fn stage(
        &self,
        grant: &QuarantineWrite,
        plaintext: &[u8],
    ) -> Result<EnvelopePointer, DriveError> {
        let _span = tracing::info_span!("envelope.seal").entered();
        let started = self.rt.clock.now_ms();
        let trace = grant.trace();
        let scope = *grant.scope();
        let total_len = plaintext.len() as u64;
        if total_len > MAX_CHUNKS * MAX_CHUNK_BYTES as u64 {
            return Err(DriveError(StorageErrorCode::TooLarge));
        }
        let key = self.broker.unwrap_for_quarantine(grant)?;
        let context = StandardContext {
            region: self.rt.region,
            dek_id: grant.dek_id(),
            scope,
        };
        // The complete declared dimensions are reserved before any byte is encrypted.
        let chunks = plaintext.len().div_ceil(MAX_CHUNK_BYTES).max(1) as u64;
        let mut reserved = None;
        for _ in 0..SALT_ATTEMPTS {
            let salt: [u8; 32] = random_array(self.rt.rng.as_ref())
                .map_err(|_| self.seal_failure(&trace, started, StorageReason::Kms))?;
            let reservation = WriteReservation {
                scope,
                dek_id: grant.dek_id(),
                salt,
                chunks,
                total_len,
            };
            match self.rt.store.reserve_write(&grant.tx(), reservation) {
                Ok(()) => {
                    reserved = Some(salt);
                    break;
                }
                Err(StoreError::Conflict) => {}
                Err(_) => return Err(self.seal_failure(&trace, started, StorageReason::Store)),
            }
        }
        let Some(salt) = reserved else {
            return Err(self.seal_failure(&trace, started, StorageReason::SaltReuse));
        };
        let sealed = envelope::seal(&context, &key, &salt, plaintext)
            .map_err(|_| self.seal_failure(&trace, started, StorageReason::Tampered))?;
        let blob_ref = self.name_for(scope.tenant_id, scope.workspace_id, &sealed)?;
        let namespace = self.staging_namespace(scope.tenant_id, scope.workspace_id);
        self.rt
            .blobs
            .put(&namespace, &blob_ref, &sealed)
            .map_err(|_| self.seal_failure(&trace, started, StorageReason::Blob))?;
        telemetry::envelope_seal(
            &trace,
            StorageOutcome::Sealed,
            StorageReason::None,
            total_len,
            self.elapsed(started),
        );
        Ok(EnvelopePointer {
            dek_id: Some(grant.dek_id()),
            salt: Some(salt),
            blob_ref,
            sealed_digest: sha256(&sealed),
        })
    }

    /// Authenticate and open staged bytes for the validation supervisor. The sealed
    /// digest and every chunk tag are checked before anything reaches a sandbox.
    pub fn open_staged(
        &self,
        grant: &QuarantineWrite,
        pointer: &EnvelopePointer,
    ) -> Result<Zeroizing<Vec<u8>>, DriveError> {
        let _span = tracing::info_span!("envelope.open").entered();
        let started = self.rt.clock.now_ms();
        let trace = grant.trace();
        let unavailable = StorageOutcome::Unavailable;
        let rejected = StorageOutcome::Rejected;
        // Any failure other than `unavailable` means the staged bytes are not the ones
        // that were quarantined.
        let changed = DriveError(StorageErrorCode::IdempotencyConflict);
        let (Some(dek_id), Some(salt)) = (pointer.dek_id, pointer.salt) else {
            return Err(changed);
        };
        if dek_id != grant.dek_id() {
            return Err(changed);
        }
        let key = self.broker.unwrap_staged(grant)?;
        let scope = *grant.scope();
        let namespace = self.staging_namespace(scope.tenant_id, scope.workspace_id);
        let sealed =
            self.rt
                .blobs
                .get(&namespace, &pointer.blob_ref)
                .map_err(|error| match error {
                    BlobError::NotFound => {
                        telemetry::envelope_open(
                            &trace,
                            rejected,
                            StorageReason::Blob,
                            0,
                            self.elapsed(started),
                        );
                        changed
                    }
                    _ => self.open_failure(&trace, started, unavailable, StorageReason::Blob),
                })?;
        let context = StandardContext {
            region: self.rt.region,
            dek_id,
            scope,
        };
        let plaintext = if constant_time_eq(&sha256(&sealed), &pointer.sealed_digest) {
            envelope::inspect(&context, &sealed)
                .ok()
                .filter(|layout| layout.salt == salt)
                .and_then(|_| envelope::open(&context, &key, &sealed).ok())
        } else {
            None
        };
        let Some(plaintext) = plaintext else {
            telemetry::envelope_open(
                &trace,
                rejected,
                StorageReason::Tampered,
                0,
                self.elapsed(started),
            );
            return Err(changed);
        };
        telemetry::envelope_open(
            &trace,
            StorageOutcome::Opened,
            StorageReason::None,
            plaintext.len() as u64,
            self.elapsed(started),
        );
        Ok(plaintext)
    }

    /// Delete one staged blob (rejection, expiry or completed promotion).
    pub fn drop_staged(
        &self,
        tenant: TenantId,
        workspace: WorkspaceId,
        pointer: &EnvelopePointer,
    ) -> Result<(), DriveError> {
        let namespace = self.staging_namespace(tenant, workspace);
        match self.rt.blobs.delete(&namespace, &pointer.blob_ref) {
            Ok(()) | Err(BlobError::NotFound) => Ok(()),
            Err(_) => Err(DriveError::unavailable()),
        }
    }

    /// Publish validated upload bytes as the next original version. Authorization, mode
    /// and head are rechecked, and the unchanged bytes are sealed again under the final
    /// context. `before_commit` records the final pointer with the upload first.
    pub fn promote(
        &self,
        grant: &QuarantineWrite,
        plaintext: &[u8],
        before_commit: impl FnOnce(&EnvelopePointer) -> Result<(), DriveError>,
    ) -> Result<ObjectHead, DriveError> {
        let publish = self.authz.authorize_promotion(grant)?;
        self.publish_with(&publish, plaintext, before_commit)
    }

    /// Blob reference of the published original a ticket names, if that version exists.
    pub fn published_ref(&self, ticket: &QuarantineTicket) -> Result<Option<BlobName>, DriveError> {
        let scope = ObjectScope {
            tenant_id: ticket.tenant,
            workspace_id: ticket.workspace,
            object_id: ticket.object,
            version: ticket.version,
            purpose: Purpose::Original,
            schema_ver: STANDARD_SCHEMA_VER,
        };
        self.rt
            .store
            .version(&TxScope::bound(ticket.tenant, ticket.actor), &scope)
            .map(|row| row.map(|row| row.pointer.blob_ref))
            .map_err(|_| DriveError::unavailable())
    }

    fn publish_vault(
        &self,
        grant: &VaultPublish,
        ciphertext: &VaultCiphertext,
    ) -> Result<ObjectHead, DriveError> {
        let started = self.rt.clock.now_ms();
        let trace = grant.trace();
        let scope = *grant.scope();
        let total_len = ciphertext.0.len() as u64;
        let fail = |reason: StorageReason| {
            let outcome = if reason == StorageReason::StaleHead {
                StorageOutcome::Rejected
            } else {
                StorageOutcome::Unavailable
            };
            telemetry::blob_transfer(&trace, outcome, reason, 0, self.elapsed(started));
            if reason == StorageReason::StaleHead {
                DriveError(StorageErrorCode::StaleHead)
            } else {
                DriveError::unavailable()
            }
        };
        let blob_ref = self.name_for(scope.tenant_id, scope.workspace_id, &ciphertext.0)?;
        let namespace = self.namespace(EncryptionMode::Vault, scope.tenant_id, scope.workspace_id);
        self.rt
            .blobs
            .put(&namespace, &blob_ref, &ciphertext.0)
            .map_err(|_| fail(StorageReason::Blob))?;
        let row = VersionRow {
            scope,
            mode: EncryptionMode::Vault,
            pointer: EnvelopePointer {
                dek_id: None,
                salt: None,
                blob_ref,
                sealed_digest: sha256(&ciphertext.0),
            },
        };
        let published = grant
            .recheck(&self.authz)
            .map_err(DriveError::from)
            .and_then(|()| {
                self.rt
                    .store
                    .publish_version(
                        &grant.tx(),
                        row,
                        grant.expected_head(),
                        grant.acl_generation(),
                    )
                    .map_err(|error| match error {
                        StoreError::Conflict => fail(StorageReason::StaleHead),
                        _ => fail(StorageReason::Store),
                    })
            });
        match published {
            Ok(head) => {
                telemetry::blob_transfer(
                    &trace,
                    StorageOutcome::Published,
                    StorageReason::None,
                    total_len,
                    self.elapsed(started),
                );
                Ok(head)
            }
            Err(error) => {
                let _ = self.rt.blobs.delete(&namespace, &blob_ref);
                Err(error)
            }
        }
    }

    /// Authorize and decrypt one Standard representation.
    pub fn read_version(
        &self,
        scope: &RequestScope,
        workspace: WorkspaceId,
        object: ObjectId,
        version: u64,
        purpose: Purpose,
    ) -> Result<Zeroizing<Vec<u8>>, DriveError> {
        let grant = self
            .authz
            .authorize_read(scope, workspace, object, version, purpose)?;
        self.open(&grant)
    }

    /// Run a worker job: redeem its authorization, then decrypt the pinned version.
    pub fn open_for_job(&self, job: &JobAuthorization) -> Result<Zeroizing<Vec<u8>>, DriveError> {
        let grant = self.authz.redeem_job(job)?;
        self.open(&grant)
    }

    fn open_failure(
        &self,
        trace: &Trace,
        started: u64,
        outcome: StorageOutcome,
        reason: StorageReason,
    ) -> DriveError {
        telemetry::envelope_open(trace, outcome, reason, 0, self.elapsed(started));
        DriveError::unavailable()
    }

    /// Decrypt for a capability. The grant is rechecked before the key is requested and
    /// again before plaintext is released.
    pub fn open(&self, grant: &StandardRead) -> Result<Zeroizing<Vec<u8>>, DriveError> {
        let _span = tracing::info_span!("envelope.open").entered();
        let started = self.rt.clock.now_ms();
        let trace = grant.trace();
        self.authz.recheck(grant)?;
        let unavailable = StorageOutcome::Unavailable;
        let rejected = StorageOutcome::Rejected;
        let row = self
            .rt
            .store
            .version(&grant.tx(), grant.scope())
            .map_err(|_| self.open_failure(&trace, started, unavailable, StorageReason::Store))?
            .ok_or(DriveError(StorageErrorCode::NotFound))?;
        // The pointer must still name the key generation this grant was issued for.
        let (Some(dek_id), Some(salt)) = (row.pointer.dek_id, row.pointer.salt) else {
            return Err(DriveError(StorageErrorCode::ModeMismatch));
        };
        if row.mode != EncryptionMode::Standard || dek_id != grant.dek_id() {
            return Err(self.open_failure(&trace, started, rejected, StorageReason::StaleGrant));
        }
        let key = self.broker.unwrap(grant)?;
        let scope = row.scope;
        let namespace = self.namespace(
            EncryptionMode::Standard,
            scope.tenant_id,
            scope.workspace_id,
        );
        let sealed = self
            .rt
            .blobs
            .get(&namespace, &row.pointer.blob_ref)
            .map_err(|error| match error {
                BlobError::NotFound => {
                    self.open_failure(&trace, started, rejected, StorageReason::Blob)
                }
                _ => self.open_failure(&trace, started, unavailable, StorageReason::Blob),
            })?;
        if !constant_time_eq(&sha256(&sealed), &row.pointer.sealed_digest) {
            return Err(self.open_failure(&trace, started, rejected, StorageReason::Digest));
        }
        // Expected context comes from the authorized rows, never from the blob.
        let context = StandardContext {
            region: self.rt.region,
            dek_id,
            scope,
        };
        let plaintext = envelope::inspect(&context, &sealed)
            .ok()
            .filter(|layout| layout.salt == salt)
            .and_then(|_| envelope::open(&context, &key, &sealed).ok())
            .ok_or_else(|| self.open_failure(&trace, started, rejected, StorageReason::Tampered))?;
        self.authz.recheck(grant)?;
        telemetry::envelope_open(
            &trace,
            StorageOutcome::Opened,
            StorageReason::None,
            plaintext.len() as u64,
            self.elapsed(started),
        );
        Ok(plaintext)
    }

    /// Fetch opaque Vault ciphertext. No key is requested and nothing is parsed.
    pub fn read_vault(
        &self,
        scope: &RequestScope,
        workspace: WorkspaceId,
        object: ObjectId,
        version: u64,
    ) -> Result<VaultCiphertext, DriveError> {
        let grant = self
            .authz
            .authorize_vault_read(scope, workspace, object, version)?;
        self.fetch_vault(&grant)
    }

    fn fetch_vault(&self, grant: &VaultRead) -> Result<VaultCiphertext, DriveError> {
        let started = self.rt.clock.now_ms();
        let trace = grant.trace();
        let fail = |outcome: StorageOutcome, reason: StorageReason| {
            telemetry::blob_transfer(&trace, outcome, reason, 0, self.elapsed(started));
            DriveError::unavailable()
        };
        let row = self
            .rt
            .store
            .version(&grant.tx(), grant.scope())
            .map_err(|_| fail(StorageOutcome::Unavailable, StorageReason::Store))?
            .ok_or(DriveError(StorageErrorCode::NotFound))?;
        if row.mode != EncryptionMode::Vault || row.pointer.dek_id.is_some() {
            return Err(DriveError(StorageErrorCode::ModeMismatch));
        }
        let scope = row.scope;
        let namespace = self.namespace(EncryptionMode::Vault, scope.tenant_id, scope.workspace_id);
        let bytes = self
            .rt
            .blobs
            .get(&namespace, &row.pointer.blob_ref)
            .map_err(|_| fail(StorageOutcome::Unavailable, StorageReason::Blob))?;
        if !constant_time_eq(&sha256(&bytes), &row.pointer.sealed_digest) {
            return Err(fail(StorageOutcome::Rejected, StorageReason::Digest));
        }
        grant.recheck(&self.authz)?;
        telemetry::blob_transfer(
            &trace,
            StorageOutcome::Opened,
            StorageReason::None,
            bytes.len() as u64,
            self.elapsed(started),
        );
        Ok(VaultCiphertext(bytes))
    }

    /// Collect staged and superseded ciphertext no published pointer references.
    /// A workspace under legal hold keeps everything.
    pub fn collect_unreferenced(&self, admin: &KeyAdmin) -> Result<usize, DriveError> {
        if !self.authz.key_admin_is_current(admin) {
            return Err(DriveError(StorageErrorCode::StepUpRequired));
        }
        let tx = admin.tx();
        let workspace = self
            .rt
            .store
            .workspace(&tx, admin.workspace())
            .map_err(store_failure)?
            .ok_or(DriveError(StorageErrorCode::NotFound))?;
        if workspace.legal_hold {
            return Ok(0);
        }
        let referenced = self
            .rt
            .store
            .referenced_blobs(&tx, admin.workspace())
            .map_err(store_failure)?;
        let mut collected = 0;
        for mode in [EncryptionMode::Standard, EncryptionMode::Vault] {
            let namespace = self.namespace(mode, admin.tenant(), admin.workspace());
            collected += self
                .rt
                .blobs
                .collect_unreferenced(&namespace, &referenced)
                .map_err(|_| DriveError::unavailable())?;
        }
        Ok(collected)
    }
}

fn store_failure(error: StoreError) -> DriveError {
    match error {
        StoreError::NoScope => DriveError(StorageErrorCode::NotFound),
        StoreError::Constraint => DriveError(StorageErrorCode::InvalidRequest),
        StoreError::Immutable => DriveError(StorageErrorCode::ModeMismatch),
        StoreError::Conflict | StoreError::IdempotencyMismatch => {
            DriveError(StorageErrorCode::IdempotencyConflict)
        }
        StoreError::Unavailable => DriveError::unavailable(),
    }
}
