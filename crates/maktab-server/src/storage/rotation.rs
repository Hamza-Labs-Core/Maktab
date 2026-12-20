//! Workspace provisioning and key rotation.
//!
//! * **KEK rotation** rewraps a workspace key under the current key-encryption key
//!   version, proves the new wrapping unwraps to the same key and swaps the pointer with a
//!   compare-and-swap on the old version. A crash before the swap leaves the old wrapping
//!   in place and fully usable.
//! * **DEK rotation** installs a new active generation for new writes, demotes the old
//!   one to decrypt-only, re-encrypts every version in the background with a fresh salt,
//!   verifies the result byte for byte and swaps each physical envelope by
//!   compare-and-swap while the logical version stays immutable.
//! * **Retirement** happens only after the inventory is empty, backup retention has
//!   passed and no legal hold applies. Until then the old generation stays decryptable, so
//!   a restore from a domestic backup can still read every held original.
//! * **Disable** is an emergency stop: no unwrap and no new work for that generation.
//!
//! Every operation needs a [`KeyAdmin`] capability (organization Owner or Admin with
//! recent strong authentication) that is still inside its window. Plaintext exists only
//! transiently in zeroizing memory and is never returned to the administrator.

use super::blobs::BlobNamespace;
use super::kms::{KekRef, KeyError, KmsError, StandardKeyBroker};
use super::store::{
    BlobName, EnvelopePointer, StoreError, VersionRow, WorkspaceKeyRow, WorkspaceRow,
    WriteReservation,
};
use super::telemetry;
use super::StorageRuntime;
use crate::authz::policy::{Authorizer, KeyAdmin};
use maktab_crypto::envelope::{self, wrap_context, StandardContext};
use maktab_crypto::kdf::{blob_name, workspace_address_key, DataKey};
use maktab_crypto::{constant_time_eq, random_array, sha256};
use maktab_protocol::acl::Permissions;
use maktab_protocol::objects::{KeyGeneration, KeyStatus, StorageOutcome, StorageReason};
use maktab_protocol::{EncryptionMode, KeyId};
use std::sync::Arc;
use zeroize::Zeroizing;

/// Proposed default: a rotated-out generation stays decryptable for at least 35 days so
/// that every retained backup can still be read.
pub const BACKUP_RETENTION_SECS: u64 = 35 * 24 * 60 * 60;
const SALT_ATTEMPTS: usize = 4;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RotationError {
    /// The capability left its step-up window.
    StepUp,
    /// The workspace or key generation does not exist in this tenant and region.
    NotFound,
    /// The workspace already exists.
    Exists,
    /// A regional dependency is unavailable. Nothing was swapped; retry later.
    Unavailable,
    /// The generation or its key-encryption key is disabled.
    Disabled,
    /// Verification of a rewrap or re-encryption failed. Nothing was swapped.
    Verification,
    /// Versions still reference the generation.
    InUse,
    /// Backup retention has not passed or a legal hold applies.
    Held,
    /// The generation is not in a state that allows this transition.
    State,
}

/// What a KEK rewrap did.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Rewrap {
    /// Already wrapped under the current version.
    Current(u32),
    /// Rewrapped from the first to the second version.
    Swapped(u32, u32),
}

/// Workspace provisioning and key rotation for one region.
#[derive(Clone)]
pub struct KeyRotation {
    rt: StorageRuntime,
    authz: Authorizer,
    broker: Arc<StandardKeyBroker>,
}

impl KeyRotation {
    /// Share the broker of the drive service so that disabling a key evicts its cache.
    pub fn new(rt: StorageRuntime, authz: Authorizer, broker: Arc<StandardKeyBroker>) -> Self {
        Self { rt, authz, broker }
    }

    fn check(&self, admin: &KeyAdmin) -> Result<(), RotationError> {
        if self.authz.key_admin_is_current(admin) {
            Ok(())
        } else {
            Err(RotationError::StepUp)
        }
    }

    fn elapsed(&self, started: u64) -> u64 {
        self.rt.clock.now_ms().saturating_sub(started)
    }

    fn commit(&self, admin: &KeyAdmin, started: u64, reason: StorageReason) {
        telemetry::rotation_commit(
            &admin.trace(),
            StorageOutcome::Committed,
            reason,
            self.elapsed(started),
        );
    }

    fn fail(&self, admin: &KeyAdmin, started: u64, error: RotationError) -> RotationError {
        let (outcome, reason) = match error {
            RotationError::Unavailable => (StorageOutcome::Unavailable, StorageReason::Store),
            RotationError::Disabled => (StorageOutcome::Denied, StorageReason::KeyDisabled),
            RotationError::Verification => (StorageOutcome::Rejected, StorageReason::Tampered),
            RotationError::InUse => (StorageOutcome::Denied, StorageReason::InUse),
            RotationError::Held => (StorageOutcome::Denied, StorageReason::Held),
            RotationError::StepUp => (StorageOutcome::Denied, StorageReason::StepUp),
            RotationError::NotFound | RotationError::Exists | RotationError::State => {
                (StorageOutcome::Denied, StorageReason::KeyMissing)
            }
        };
        telemetry::rotation_commit(&admin.trace(), outcome, reason, self.elapsed(started));
        error
    }

    fn workspace(&self, admin: &KeyAdmin) -> Result<WorkspaceRow, RotationError> {
        self.rt
            .store
            .workspace(&admin.tx(), admin.workspace())
            .map_err(store_failure)?
            .filter(|row| row.home_region == self.rt.region)
            .ok_or(RotationError::NotFound)
    }

    fn key_row(&self, admin: &KeyAdmin, dek_id: KeyId) -> Result<WorkspaceKeyRow, RotationError> {
        self.rt
            .store
            .key(&admin.tx(), admin.workspace(), dek_id)
            .map_err(store_failure)?
            .ok_or(RotationError::NotFound)
    }

    /// Generate, wrap and verify a new workspace key for `generation`.
    fn new_generation(
        &self,
        admin: &KeyAdmin,
        generation: u64,
    ) -> Result<WorkspaceKeyRow, RotationError> {
        let dek: DataKey = Zeroizing::new(
            random_array(self.rt.rng.as_ref()).map_err(|_| RotationError::Unavailable)?,
        );
        let id: [u8; 16] =
            random_array(self.rt.rng.as_ref()).map_err(|_| RotationError::Unavailable)?;
        let dek_id = KeyId(uuid::Builder::from_random_bytes(id).into_uuid());
        let context = wrap_context(
            self.rt.region,
            admin.tenant(),
            admin.workspace(),
            dek_id,
            generation,
        );
        let (kek_version, wrapped_dek) = self
            .rt
            .kms
            .wrap(&self.rt.kek, &context, &dek)
            .map_err(kms_failure)?;
        // The wrapping must unwrap to the same key before it is trusted.
        let unwrapped = self
            .rt
            .kms
            .unwrap(&self.rt.kek, kek_version, &context, &wrapped_dek)
            .map_err(kms_failure)?;
        if !constant_time_eq(unwrapped.as_slice(), dek.as_slice()) {
            return Err(RotationError::Verification);
        }
        Ok(WorkspaceKeyRow {
            tenant_id: admin.tenant(),
            workspace_id: admin.workspace(),
            dek_id,
            generation,
            kek_ref: self.rt.kek.as_str().to_owned(),
            kek_version,
            wrapped_dek,
            status: KeyStatus::Active,
            retain_until: None,
        })
    }

    /// Create the workspace in this region with its first key generation.
    pub fn provision_workspace(&self, admin: &KeyAdmin) -> Result<KeyGeneration, RotationError> {
        let _span = tracing::info_span!("rotation.commit").entered();
        let started = self.rt.clock.now_ms();
        self.check(admin)
            .map_err(|error| self.fail(admin, started, error))?;
        let row = WorkspaceRow {
            tenant_id: admin.tenant(),
            workspace_id: admin.workspace(),
            home_region: self.rt.region,
            acl_generation: 1,
            ceiling: Permissions::ALL,
            legal_hold: false,
        };
        match self.rt.store.insert_workspace(&admin.tx(), row) {
            Ok(()) => {}
            // A provisioning attempt that stopped before its first key may be resumed.
            Err(StoreError::Conflict) => {
                let keyed = self
                    .workspace(admin)
                    .and_then(|_| {
                        self.rt
                            .store
                            .active_key(&admin.tx(), admin.workspace())
                            .map_err(store_failure)
                    })
                    .map_err(|error| self.fail(admin, started, error))?;
                if keyed.is_some() {
                    return Err(self.fail(admin, started, RotationError::Exists));
                }
            }
            Err(error) => return Err(self.fail(admin, started, store_failure(error))),
        }
        let key = self.install(admin, 1, started)?;
        self.commit(admin, started, StorageReason::Rotate);
        Ok(key)
    }

    fn install(
        &self,
        admin: &KeyAdmin,
        generation: u64,
        started: u64,
    ) -> Result<KeyGeneration, RotationError> {
        let row = self
            .new_generation(admin, generation)
            .map_err(|error| self.fail(admin, started, error))?;
        let installed = KeyGeneration {
            dek_id: row.dek_id,
            generation,
        };
        let retain_until = self.rt.clock.now().plus(BACKUP_RETENTION_SECS);
        self.rt
            .store
            .rotate_active_key(&admin.tx(), row, retain_until)
            .map_err(|error| self.fail(admin, started, store_failure(error)))?;
        Ok(installed)
    }

    /// Start a new active generation. The previous one becomes decrypt-only.
    pub fn rotate_dek(&self, admin: &KeyAdmin) -> Result<KeyGeneration, RotationError> {
        let _span = tracing::info_span!("rotation.commit").entered();
        let started = self.rt.clock.now_ms();
        self.check(admin)
            .and_then(|()| self.workspace(admin))
            .map_err(|error| self.fail(admin, started, error))?;
        let current = self
            .rt
            .store
            .active_key(&admin.tx(), admin.workspace())
            .map_err(|error| self.fail(admin, started, store_failure(error)))?
            .ok_or_else(|| self.fail(admin, started, RotationError::State))?;
        let key = self.install(admin, current.generation + 1, started)?;
        self.commit(admin, started, StorageReason::Rotate);
        Ok(key)
    }

    /// Rewrap one generation under the current key-encryption key version.
    pub fn rewrap_kek(&self, admin: &KeyAdmin, dek_id: KeyId) -> Result<Rewrap, RotationError> {
        let _span = tracing::info_span!("rotation.commit").entered();
        let started = self.rt.clock.now_ms();
        let result = self.rewrap(admin, dek_id);
        match result {
            Ok(Rewrap::Swapped(..)) => self.commit(admin, started, StorageReason::Rewrap),
            Ok(Rewrap::Current(_)) => {}
            Err(error) => return Err(self.fail(admin, started, error)),
        }
        result
    }

    fn rewrap(&self, admin: &KeyAdmin, dek_id: KeyId) -> Result<Rewrap, RotationError> {
        self.check(admin)?;
        self.workspace(admin)?;
        let row = self.key_row(admin, dek_id)?;
        if !row.status.may_decrypt() {
            return Err(RotationError::Disabled);
        }
        let kek =
            KekRef::parse_stored(&row.kek_ref, self.rt.region).map_err(|_| RotationError::State)?;
        let current = self.rt.kms.current_version(&kek).map_err(kms_failure)?;
        if current == row.kek_version {
            return Ok(Rewrap::Current(current));
        }
        let context = wrap_context(
            self.rt.region,
            admin.tenant(),
            admin.workspace(),
            dek_id,
            row.generation,
        );
        let dek = self
            .rt
            .kms
            .unwrap(&kek, row.kek_version, &context, &row.wrapped_dek)
            .map_err(kms_failure)?;
        let (new_version, wrapped) = self
            .rt
            .kms
            .wrap(&kek, &context, &dek)
            .map_err(kms_failure)?;
        // Verified rewrap: the new wrapping must yield the identical key.
        let check = self
            .rt
            .kms
            .unwrap(&kek, new_version, &context, &wrapped)
            .map_err(kms_failure)?;
        if !constant_time_eq(check.as_slice(), dek.as_slice()) {
            return Err(RotationError::Verification);
        }
        let swapped = self
            .rt
            .store
            .swap_wrapped_key(
                &admin.tx(),
                admin.workspace(),
                dek_id,
                (row.kek_version, new_version),
                wrapped,
            )
            .map_err(store_failure)?;
        if swapped {
            Ok(Rewrap::Swapped(row.kek_version, new_version))
        } else {
            // A concurrent rewrap won. The stored wrapping is still valid.
            Err(RotationError::State)
        }
    }

    fn namespace(&self, admin: &KeyAdmin) -> BlobNamespace {
        BlobNamespace {
            region: self.rt.region,
            mode: EncryptionMode::Standard,
            tenant: admin.tenant(),
            workspace: admin.workspace(),
            staging: false,
        }
    }

    /// Re-encrypt up to `limit` versions still sealed under `old` to the active
    /// generation. Returns how many were swapped. Safe to repeat after a crash.
    pub fn reencrypt_batch(
        &self,
        admin: &KeyAdmin,
        old: KeyId,
        limit: usize,
    ) -> Result<usize, RotationError> {
        let _span = tracing::info_span!("rotation.commit").entered();
        let started = self.rt.clock.now_ms();
        let result = self.reencrypt(admin, old, limit);
        match result {
            Ok(count) => {
                if count > 0 {
                    self.commit(admin, started, StorageReason::Reencrypt);
                }
                Ok(count)
            }
            Err(error) => Err(self.fail(admin, started, error)),
        }
    }

    fn reencrypt(
        &self,
        admin: &KeyAdmin,
        old: KeyId,
        limit: usize,
    ) -> Result<usize, RotationError> {
        self.check(admin)?;
        // The workspace must exist in this region; its legal hold is the collector's concern.
        self.workspace(admin)?;
        let old_row = self.key_row(admin, old)?;
        if old_row.status != KeyStatus::Retiring {
            return Err(RotationError::State);
        }
        let tx = admin.tx();
        let active = self
            .rt
            .store
            .active_key(&tx, admin.workspace())
            .map_err(store_failure)?
            .ok_or(RotationError::State)?;
        let rows = self
            .rt
            .store
            .versions_for_key(&tx, admin.workspace(), old, limit)
            .map_err(store_failure)?;
        if rows.is_empty() {
            return Ok(0);
        }
        let old_key = self
            .broker
            .unwrap_for_admin(admin, old, false)
            .map_err(key_failure)?;
        let new_key = self
            .broker
            .unwrap_for_admin(admin, active.dek_id, true)
            .map_err(key_failure)?;
        let namespace = self.namespace(admin);
        let address_key = workspace_address_key(
            &self.rt.address_root,
            self.rt.region,
            admin.tenant(),
            admin.workspace(),
        )
        .map_err(|_| RotationError::Unavailable)?;
        let mut swapped = 0;
        for row in rows {
            if self.reencrypt_one(
                admin,
                &namespace,
                &address_key,
                (&old_key, &new_key),
                active.dek_id,
                &row,
            )? {
                swapped += 1;
            }
        }
        Ok(swapped)
    }

    #[allow(clippy::too_many_arguments)]
    fn reencrypt_one(
        &self,
        admin: &KeyAdmin,
        namespace: &BlobNamespace,
        address_key: &DataKey,
        keys: (&DataKey, &DataKey),
        new_dek: KeyId,
        row: &VersionRow,
    ) -> Result<bool, RotationError> {
        let (old_key, new_key) = keys;
        let tx = admin.tx();
        let scope = row.scope;
        let Some(old_dek) = row.pointer.dek_id else {
            return Err(RotationError::State);
        };
        let sealed = self
            .rt
            .blobs
            .get(namespace, &row.pointer.blob_ref)
            .map_err(|_| RotationError::Unavailable)?;
        if !constant_time_eq(&sha256(&sealed), &row.pointer.sealed_digest) {
            return Err(RotationError::Verification);
        }
        let old_context = StandardContext {
            region: self.rt.region,
            dek_id: old_dek,
            scope,
        };
        let plaintext = envelope::open(&old_context, old_key, &sealed)
            .map_err(|_| RotationError::Verification)?;
        let new_context = StandardContext {
            region: self.rt.region,
            dek_id: new_dek,
            scope,
        };
        let layout =
            envelope::inspect(&old_context, &sealed).map_err(|_| RotationError::Verification)?;
        // Any rewrite uses a fresh reserved salt.
        let mut reserved = None;
        for _ in 0..SALT_ATTEMPTS {
            let salt: [u8; 32] =
                random_array(self.rt.rng.as_ref()).map_err(|_| RotationError::Unavailable)?;
            let reservation = WriteReservation {
                scope,
                dek_id: new_dek,
                salt,
                chunks: layout.chunks,
                total_len: layout.total_len,
            };
            match self.rt.store.reserve_write(&tx, reservation) {
                Ok(()) => {
                    reserved = Some(salt);
                    break;
                }
                Err(StoreError::Conflict) => {}
                Err(error) => return Err(store_failure(error)),
            }
        }
        let salt = reserved.ok_or(RotationError::Unavailable)?;
        let resealed = envelope::seal(&new_context, new_key, &salt, &plaintext)
            .map_err(|_| RotationError::Verification)?;
        // Byte-identical originals: the new envelope must open to the same plaintext.
        let identical = envelope::open(&new_context, new_key, &resealed)
            .is_ok_and(|reopened| constant_time_eq(&reopened, &plaintext));
        if !identical {
            return Err(RotationError::Verification);
        }
        let blob_ref = BlobName(blob_name(address_key, &resealed));
        self.rt
            .blobs
            .put(namespace, &blob_ref, &resealed)
            .map_err(|_| RotationError::Unavailable)?;
        let pointer = EnvelopePointer {
            dek_id: Some(new_dek),
            salt: Some(salt),
            blob_ref,
            sealed_digest: sha256(&resealed),
        };
        // The logical version is immutable; only its physical envelope is swapped.
        let swapped = self
            .rt
            .store
            .swap_envelope(&tx, &scope, row.pointer.sealed_digest, pointer)
            .map_err(store_failure)?;
        // The superseded ciphertext is never deleted here. The swap belongs to the
        // caller's transaction, which can still roll back and leave the old pointer in
        // place; deleting its bytes now would make that version unreadable. Once the swap
        // is committed nothing references them, and the orphan collector
        // (`collect_unreferenced`, which also honours legal holds) removes them.
        if !swapped {
            // Never referenced by any row: the compare-and-swap lost.
            let _ = self.rt.blobs.delete(namespace, &blob_ref);
        }
        Ok(swapped)
    }

    /// Retire a drained generation after backup retention and hold review.
    pub fn retire(&self, admin: &KeyAdmin, dek_id: KeyId) -> Result<(), RotationError> {
        let _span = tracing::info_span!("rotation.commit").entered();
        let started = self.rt.clock.now_ms();
        self.retire_inner(admin, dek_id)
            .map_err(|error| self.fail(admin, started, error))?;
        self.broker
            .evict_workspace(admin.tenant(), admin.workspace());
        self.commit(admin, started, StorageReason::Retire);
        Ok(())
    }

    fn retire_inner(&self, admin: &KeyAdmin, dek_id: KeyId) -> Result<(), RotationError> {
        self.check(admin)?;
        let workspace = self.workspace(admin)?;
        let row = self.key_row(admin, dek_id)?;
        if row.status != KeyStatus::Retiring {
            return Err(RotationError::State);
        }
        let tx = admin.tx();
        let remaining = self
            .rt
            .store
            .versions_for_key(&tx, admin.workspace(), dek_id, 1)
            .map_err(store_failure)?;
        if !remaining.is_empty() {
            return Err(RotationError::InUse);
        }
        let retained = row
            .retain_until
            .is_none_or(|until| self.rt.clock.now() < until);
        if workspace.legal_hold || retained {
            return Err(RotationError::Held);
        }
        let changed = self
            .rt
            .store
            .set_key_status(
                &tx,
                admin.workspace(),
                dek_id,
                KeyStatus::Retiring,
                KeyStatus::Retired,
            )
            .map_err(store_failure)?;
        if changed {
            Ok(())
        } else {
            Err(RotationError::State)
        }
    }

    /// Emergency stop for one generation: no unwrap and no new work under it.
    pub fn disable(&self, admin: &KeyAdmin, dek_id: KeyId) -> Result<(), RotationError> {
        let _span = tracing::info_span!("rotation.commit").entered();
        let started = self.rt.clock.now_ms();
        self.disable_inner(admin, dek_id)
            .map_err(|error| self.fail(admin, started, error))?;
        self.broker
            .evict_workspace(admin.tenant(), admin.workspace());
        self.commit(admin, started, StorageReason::Disable);
        Ok(())
    }

    fn disable_inner(&self, admin: &KeyAdmin, dek_id: KeyId) -> Result<(), RotationError> {
        self.check(admin)?;
        self.workspace(admin)?;
        let row = self.key_row(admin, dek_id)?;
        if !row.status.may_decrypt() {
            return Err(RotationError::State);
        }
        let changed = self
            .rt
            .store
            .set_key_status(
                &admin.tx(),
                admin.workspace(),
                dek_id,
                row.status,
                KeyStatus::Disabled,
            )
            .map_err(store_failure)?;
        if changed {
            Ok(())
        } else {
            Err(RotationError::State)
        }
    }
}

fn store_failure(error: StoreError) -> RotationError {
    match error {
        StoreError::Unavailable => RotationError::Unavailable,
        StoreError::NoScope => RotationError::NotFound,
        StoreError::Conflict
        | StoreError::Constraint
        | StoreError::Immutable
        | StoreError::IdempotencyMismatch => RotationError::State,
    }
}

fn kms_failure(error: KmsError) -> RotationError {
    match error {
        KmsError::Unavailable => RotationError::Unavailable,
        KmsError::Disabled => RotationError::Disabled,
        KmsError::UnknownKey | KmsError::Denied | KmsError::Residency => {
            RotationError::Verification
        }
    }
}

fn key_failure(error: KeyError) -> RotationError {
    match error {
        KeyError::Unavailable => RotationError::Unavailable,
        KeyError::Disabled => RotationError::Disabled,
        KeyError::Missing => RotationError::NotFound,
        KeyError::Denied => RotationError::Verification,
    }
}
