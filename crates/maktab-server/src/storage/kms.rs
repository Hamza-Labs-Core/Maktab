//! Regional KMS boundary and the scoped Standard key broker.
//!
//! * [`Kms`] is the only path to a key-encryption key. The KEK is nonexportable: the trait
//!   wraps and unwraps a workspace data-encryption key under an authenticated context
//!   and never returns KEK material.
//! * Real providers are selected by configuration name only ([`KekRef`],
//!   `kms://<region>/<provider>/<key>`) and are injected by the regional deployment. This
//!   crate links no cloud SDK. [`LocalKms`] is an in-memory implementation for tests and
//!   local development; it is refused in production.
//! * [`StandardKeyBroker`] unwraps only for a capability minted by the authorization
//!   module, keeps plaintext keys in zeroizing memory for at most 60 seconds, never
//!   shares a cache entry across workspaces and rechecks the key row on every call, so a
//!   disabled key stops working immediately. A KMS failure is a retryable `503`; there is
//!   no plaintext or remote fallback.

use super::store::{KeyDirectory, StoreError, TxScope, WorkspaceKeyRow};
use super::telemetry::{self, Trace};
use crate::authz::policy::{BlobKeyUse, KeyAdmin, QuarantineWrite, StandardPublish, StandardRead};
use crate::clock::Clock;
use maktab_crypto::envelope::{unwrap_key_local, wrap_context, wrap_key_local};
use maktab_crypto::kdf::DataKey;
use maktab_crypto::wire::Encoder;
use maktab_crypto::SecureRandom;
use maktab_protocol::auth::{AuthEnvironment, UnixTime};
use maktab_protocol::objects::{StorageOutcome, StorageReason, KEY_CACHE_SECS};
use maktab_protocol::{HomeRegion, KeyId, TenantId, WorkspaceId};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use zeroize::Zeroizing;

/// Provider segment of the in-memory test KMS.
pub const LOCAL_PROVIDER: &str = "local";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum KmsError {
    /// The KMS or its authorization service cannot be reached.
    Unavailable,
    /// The key-encryption key is disabled.
    Disabled,
    /// The reference names no key this KMS holds.
    UnknownKey,
    /// The wrapped key does not authenticate under this key, version and context.
    Denied,
    /// The reference is not an approved key of this region.
    Residency,
}

/// Providers a region may name. `me-ksa` is limited to domestic sites; `ae` stays disabled
/// until provisioned. Unverified Fly.io GCC and AWS Bahrain/UAE are never listed.
pub const fn approved_providers(region: HomeRegion) -> &'static [&'static str] {
    match region {
        HomeRegion::MeKsa => &["cranl-ksa", "oci-riyadh", "oci-jeddah", "gcp-dammam"],
        HomeRegion::Eu => &["cranl-eu"],
        HomeRegion::Us => &["cranl-us"],
        HomeRegion::Ae => &[],
    }
}

/// Configured key reference `kms://<region>/<provider>/<key>`. It is a name, never a
/// credential, and it is never logged.
#[derive(Clone, Eq, Hash, PartialEq)]
pub struct KekRef(String);

impl KekRef {
    /// Parse and check the reference against the region allowlist. The local provider is
    /// accepted outside production only.
    pub fn parse(
        value: &str,
        region: HomeRegion,
        environment: AuthEnvironment,
    ) -> Result<Self, KmsError> {
        let provider = provider_of(value, region).ok_or(KmsError::Residency)?;
        if provider == LOCAL_PROVIDER && environment == AuthEnvironment::Production {
            return Err(KmsError::Residency);
        }
        Ok(Self(value.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_local(&self) -> bool {
        self.0.split('/').nth(3) == Some(LOCAL_PROVIDER)
    }
}

impl core::fmt::Debug for KekRef {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("KekRef(..)")
    }
}

fn provider_of(value: &str, region: HomeRegion) -> Option<&str> {
    let rest = value.strip_prefix("kms://")?;
    let mut parts = rest.split('/');
    let (found_region, provider, key) = (parts.next()?, parts.next()?, parts.next()?);
    let key_ok = (1..=64).contains(&key.len())
        && key
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-');
    let approved = provider == LOCAL_PROVIDER || approved_providers(region).contains(&provider);
    if parts.next().is_none() && found_region == region.as_str() && approved && key_ok {
        Some(provider)
    } else {
        None
    }
}

/// The region allowlist `workspace_keys` enforces through `storage_kek_ref_approved`, plus
/// the local provider. PostgreSQL never accepts the local provider: it exists only for
/// the in-memory KMS of tests outside production.
pub fn kek_ref_is_approved(value: &str, region: HomeRegion) -> bool {
    provider_of(value, region).is_some()
}

/// Regional key-management service. Implementations must be in the same region as the
/// data they protect and must never export a key-encryption key.
pub trait Kms: Send + Sync {
    fn region(&self) -> HomeRegion;
    /// Current version of the named key-encryption key.
    fn current_version(&self, kek: &KekRef) -> Result<u32, KmsError>;
    /// Wrap under the current version. Returns that version and the wrapped key.
    fn wrap(
        &self,
        kek: &KekRef,
        context: &[u8],
        dek: &[u8; 32],
    ) -> Result<(u32, Vec<u8>), KmsError>;
    fn unwrap(
        &self,
        kek: &KekRef,
        version: u32,
        context: &[u8],
        wrapped: &[u8],
    ) -> Result<DataKey, KmsError>;
}

#[derive(Default)]
struct LocalState {
    keys: HashMap<String, Vec<DataKey>>,
    disabled: Vec<String>,
    unavailable: bool,
    wraps: u64,
    unwraps: u64,
}

/// In-memory KMS for tests and local development. Key-encryption keys come from the
/// injected CSPRNG and never leave this struct.
pub struct LocalKms {
    region: HomeRegion,
    rng: Arc<dyn SecureRandom>,
    state: Mutex<LocalState>,
}

impl LocalKms {
    pub fn new(region: HomeRegion, rng: Arc<dyn SecureRandom>) -> Self {
        Self {
            region,
            rng,
            state: Mutex::new(LocalState::default()),
        }
    }

    fn lock(&self) -> MutexGuard<'_, LocalState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn fresh_key(&self) -> Result<DataKey, KmsError> {
        let bytes: [u8; 32] =
            maktab_crypto::random_array(self.rng.as_ref()).map_err(|_| KmsError::Unavailable)?;
        Ok(Zeroizing::new(bytes))
    }

    /// Create the named key at version 1. Creating an existing key is a no-op.
    pub fn create_key(&self, kek: &KekRef) -> Result<(), KmsError> {
        self.check(kek)?;
        let key = self.fresh_key()?;
        self.lock()
            .keys
            .entry(kek.as_str().to_owned())
            .or_insert_with(|| vec![key]);
        Ok(())
    }

    /// Add a new version. Older versions stay available for unwrap until rewrap completes.
    pub fn rotate(&self, kek: &KekRef) -> Result<u32, KmsError> {
        self.check(kek)?;
        let key = self.fresh_key()?;
        let mut state = self.lock();
        let versions = state
            .keys
            .get_mut(kek.as_str())
            .ok_or(KmsError::UnknownKey)?;
        versions.push(key);
        Ok(versions.len() as u32)
    }

    pub fn set_disabled(&self, kek: &KekRef, disabled: bool) {
        let mut state = self.lock();
        state.disabled.retain(|name| name != kek.as_str());
        if disabled {
            state.disabled.push(kek.as_str().to_owned());
        }
    }

    pub fn set_unavailable(&self, unavailable: bool) {
        self.lock().unavailable = unavailable;
    }

    pub fn wrap_calls(&self) -> u64 {
        self.lock().wraps
    }

    pub fn unwrap_calls(&self) -> u64 {
        self.lock().unwraps
    }

    fn check(&self, kek: &KekRef) -> Result<(), KmsError> {
        if kek.is_local() && kek_ref_is_approved(kek.as_str(), self.region) {
            Ok(())
        } else {
            Err(KmsError::Residency)
        }
    }

    fn aad(kek: &KekRef, version: u32, context: &[u8]) -> Vec<u8> {
        let mut encoder = Encoder::new();
        encoder
            .array(3)
            .text(kek.as_str())
            .uint(u64::from(version))
            .bytes(context);
        encoder.finish()
    }

    fn usable<'a>(
        state: &'a LocalState,
        kek: &KekRef,
        version: Option<u32>,
    ) -> Result<(u32, &'a DataKey), KmsError> {
        if state.unavailable {
            return Err(KmsError::Unavailable);
        }
        if state.disabled.iter().any(|name| name == kek.as_str()) {
            return Err(KmsError::Disabled);
        }
        let versions = state.keys.get(kek.as_str()).ok_or(KmsError::UnknownKey)?;
        let version = version.unwrap_or(versions.len() as u32);
        let index = (version as usize)
            .checked_sub(1)
            .ok_or(KmsError::UnknownKey)?;
        versions
            .get(index)
            .map(|key| (version, key))
            .ok_or(KmsError::UnknownKey)
    }
}

impl Kms for LocalKms {
    fn region(&self) -> HomeRegion {
        self.region
    }

    fn current_version(&self, kek: &KekRef) -> Result<u32, KmsError> {
        self.check(kek)?;
        let state = self.lock();
        Self::usable(&state, kek, None).map(|(version, _)| version)
    }

    fn wrap(
        &self,
        kek: &KekRef,
        context: &[u8],
        dek: &[u8; 32],
    ) -> Result<(u32, Vec<u8>), KmsError> {
        self.check(kek)?;
        let mut state = self.lock();
        state.wraps += 1;
        let (version, key) = Self::usable(&state, kek, None)?;
        let wrapped = wrap_key_local(
            key,
            self.rng.as_ref(),
            &Self::aad(kek, version, context),
            dek,
        )
        .map_err(|_| KmsError::Unavailable)?;
        Ok((version, wrapped))
    }

    fn unwrap(
        &self,
        kek: &KekRef,
        version: u32,
        context: &[u8],
        wrapped: &[u8],
    ) -> Result<DataKey, KmsError> {
        self.check(kek)?;
        let mut state = self.lock();
        state.unwraps += 1;
        let (version, key) = Self::usable(&state, kek, Some(version))?;
        unwrap_key_local(key, &Self::aad(kek, version, context), wrapped)
            .map_err(|_| KmsError::Denied)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum KeyError {
    /// No such generation in this workspace.
    Missing,
    /// The generation or its key-encryption key is disabled or retired.
    Disabled,
    /// The KMS or the regional database is unavailable. Retry later; never fall back.
    Unavailable,
    /// The wrapped key did not authenticate under the expected context.
    Denied,
}

/// Capability-gated source of plaintext workspace keys.
pub trait KeyBroker: Send + Sync {
    fn unwrap(&self, grant: &StandardRead) -> Result<DataKey, KeyError>;
}

struct Cached {
    key: DataKey,
    until: UnixTime,
}

type CacheKey = (TenantId, WorkspaceId, KeyId);

/// The Standard key broker. See the module documentation for its guarantees.
pub struct StandardKeyBroker {
    region: HomeRegion,
    store: Arc<dyn KeyDirectory>,
    kms: Arc<dyn Kms>,
    clock: Arc<dyn Clock>,
    cache: Mutex<HashMap<CacheKey, Cached>>,
}

impl StandardKeyBroker {
    pub fn new(
        region: HomeRegion,
        store: Arc<dyn KeyDirectory>,
        kms: Arc<dyn Kms>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            region,
            store,
            kms,
            clock,
            cache: Mutex::new(HashMap::new()),
        }
    }

    fn cache(&self) -> MutexGuard<'_, HashMap<CacheKey, Cached>> {
        self.cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Plaintext keys currently held (expired entries are purged first).
    pub fn cached_keys(&self) -> usize {
        let now = self.clock.now();
        let mut cache = self.cache();
        cache.retain(|_, cached| now < cached.until);
        cache.len()
    }

    /// Drop every cached key of one workspace (key disable, rotation, revocation).
    pub fn evict_workspace(&self, tenant: TenantId, workspace: WorkspaceId) {
        self.cache()
            .retain(|key, _| (key.0, key.1) != (tenant, workspace));
    }

    /// Key for publishing a verified Standard write under the active generation.
    pub fn unwrap_for_publish(&self, grant: &StandardPublish) -> Result<DataKey, KeyError> {
        self.scoped(
            &grant.tx(),
            &grant.trace(),
            grant.scope().workspace_id,
            grant.dek_id(),
            true,
        )
    }

    /// Key for sealing untrusted bytes into quarantine staging.
    pub fn unwrap_for_quarantine(&self, grant: &QuarantineWrite) -> Result<DataKey, KeyError> {
        self.scoped(
            &grant.tx(),
            &grant.trace(),
            grant.scope().workspace_id,
            grant.dek_id(),
            true,
        )
    }

    /// Key for a worker to authenticate and open bytes already staged in quarantine. The
    /// generation may have been rotated since, so decrypt rights are enough.
    pub fn unwrap_staged(&self, grant: &QuarantineWrite) -> Result<DataKey, KeyError> {
        self.scoped(
            &grant.tx(),
            &grant.trace(),
            grant.scope().workspace_id,
            grant.dek_id(),
            false,
        )
    }

    /// Key of the generation one Drive blob names, for the Drive blob path. A write needs
    /// the active generation; a read accepts a retiring one, so blobs sealed before a
    /// rotation stay readable. The key row is rechecked on every call.
    pub fn unwrap_for_blob(&self, access: &BlobKeyUse) -> Result<DataKey, KeyError> {
        self.scoped(
            &access.tx(),
            &access.trace(),
            access.workspace(),
            access.dek_id(),
            access.encrypts(),
        )
    }

    /// Key for rotation work. `encrypt` selects the active generation requirement.
    pub fn unwrap_for_admin(
        &self,
        admin: &KeyAdmin,
        dek_id: KeyId,
        encrypt: bool,
    ) -> Result<DataKey, KeyError> {
        self.scoped(
            &admin.tx(),
            &admin.trace(),
            admin.workspace(),
            dek_id,
            encrypt,
        )
    }

    fn fail(&self, trace: &Trace, started: u64, error: KeyError) -> KeyError {
        let (outcome, reason) = match error {
            KeyError::Missing => (StorageOutcome::Denied, StorageReason::KeyMissing),
            KeyError::Disabled => (StorageOutcome::Denied, StorageReason::KeyDisabled),
            KeyError::Unavailable => (StorageOutcome::Unavailable, StorageReason::Kms),
            KeyError::Denied => (StorageOutcome::Rejected, StorageReason::Tampered),
        };
        telemetry::kms_unwrap(trace, outcome, reason, self.elapsed(started));
        error
    }

    fn elapsed(&self, started: u64) -> u64 {
        self.clock.now_ms().saturating_sub(started)
    }

    fn row(
        &self,
        tx: &TxScope,
        workspace: WorkspaceId,
        dek_id: KeyId,
    ) -> Result<WorkspaceKeyRow, KeyError> {
        match self.store.key(tx, workspace, dek_id) {
            Ok(Some(row)) => Ok(row),
            Ok(None) => Err(KeyError::Missing),
            Err(StoreError::Unavailable) => Err(KeyError::Unavailable),
            Err(_) => Err(KeyError::Missing),
        }
    }

    fn scoped(
        &self,
        tx: &TxScope,
        trace: &Trace,
        workspace: WorkspaceId,
        dek_id: KeyId,
        encrypt: bool,
    ) -> Result<DataKey, KeyError> {
        let _span = tracing::info_span!("kms.unwrap").entered();
        let started = self.clock.now_ms();
        let Some(tenant) = tx.tenant else {
            return Err(self.fail(trace, started, KeyError::Missing));
        };
        let cache_key = (tenant, workspace, dek_id);
        // The row is read on every call: a disabled or retired generation is refused and
        // evicted even while a cached plaintext key is still inside its 60 seconds.
        let row = match self.row(tx, workspace, dek_id) {
            Ok(row) => row,
            Err(error) => {
                self.cache().remove(&cache_key);
                return Err(self.fail(trace, started, error));
            }
        };
        let permitted = if encrypt {
            row.status.may_encrypt()
        } else {
            row.status.may_decrypt()
        };
        if !permitted {
            self.cache().remove(&cache_key);
            return Err(self.fail(trace, started, KeyError::Disabled));
        }
        let now = self.clock.now();
        {
            let mut cache = self.cache();
            cache.retain(|_, cached| now < cached.until);
            if let Some(cached) = cache.get(&cache_key) {
                telemetry::kms_unwrap(
                    trace,
                    StorageOutcome::Cached,
                    StorageReason::None,
                    self.elapsed(started),
                );
                return Ok(cached.key.clone());
            }
        }
        let Ok(kek) = KekRef::parse_stored(&row.kek_ref, self.region) else {
            return Err(self.fail(trace, started, KeyError::Denied));
        };
        let context = wrap_context(self.region, tenant, workspace, dek_id, row.generation);
        let key = self
            .kms
            .unwrap(&kek, row.kek_version, &context, &row.wrapped_dek)
            .map_err(|error| {
                let error = match error {
                    KmsError::Unavailable => KeyError::Unavailable,
                    KmsError::Disabled => KeyError::Disabled,
                    KmsError::UnknownKey | KmsError::Denied | KmsError::Residency => {
                        KeyError::Denied
                    }
                };
                self.fail(trace, started, error)
            })?;
        self.cache().insert(
            cache_key,
            Cached {
                key: key.clone(),
                until: now.plus(KEY_CACHE_SECS),
            },
        );
        telemetry::kms_unwrap(
            trace,
            StorageOutcome::Unwrapped,
            StorageReason::None,
            self.elapsed(started),
        );
        Ok(key)
    }
}

impl KekRef {
    /// Re-validate a reference read from `workspace_keys` against this region.
    pub(crate) fn parse_stored(value: &str, region: HomeRegion) -> Result<Self, KmsError> {
        if kek_ref_is_approved(value, region) {
            Ok(Self(value.to_owned()))
        } else {
            Err(KmsError::Residency)
        }
    }
}

impl KeyBroker for StandardKeyBroker {
    fn unwrap(&self, grant: &StandardRead) -> Result<DataKey, KeyError> {
        self.scoped(
            &grant.tx(),
            &grant.trace(),
            grant.scope().workspace_id,
            grant.dek_id(),
            false,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_references_are_regional_allowlisted_names() {
        let qa = AuthEnvironment::Qa;
        for (value, region) in [
            ("kms://me-ksa/cranl-ksa/standard-1", HomeRegion::MeKsa),
            ("kms://me-ksa/oci-riyadh/standard", HomeRegion::MeKsa),
            ("kms://me-ksa/oci-jeddah/standard", HomeRegion::MeKsa),
            ("kms://me-ksa/gcp-dammam/standard", HomeRegion::MeKsa),
            ("kms://eu/cranl-eu/standard", HomeRegion::Eu),
            ("kms://us/cranl-us/standard", HomeRegion::Us),
            ("kms://me-ksa/local/test", HomeRegion::MeKsa),
        ] {
            assert!(KekRef::parse(value, region, qa).is_ok(), "{value}");
            assert!(kek_ref_is_approved(value, region));
        }
        for (value, region) in [
            // Foreign or unverified providers never protect Saudi data.
            ("kms://me-ksa/aws-bahrain/standard", HomeRegion::MeKsa),
            ("kms://me-ksa/aws-uae/standard", HomeRegion::MeKsa),
            ("kms://me-ksa/fly-gcc/standard", HomeRegion::MeKsa),
            ("kms://me-ksa/cranl-eu/standard", HomeRegion::MeKsa),
            ("kms://eu/cranl-eu/standard", HomeRegion::MeKsa),
            ("kms://me-ksa/cranl-ksa/standard", HomeRegion::Eu),
            ("kms://ae/cranl-ae/standard", HomeRegion::Ae),
            ("https://me-ksa/cranl-ksa/standard", HomeRegion::MeKsa),
            ("kms://me-ksa/cranl-ksa", HomeRegion::MeKsa),
            ("kms://me-ksa/cranl-ksa/standard/extra", HomeRegion::MeKsa),
            ("kms://me-ksa/cranl-ksa/Standard", HomeRegion::MeKsa),
            ("kms://me-ksa/cranl-ksa/", HomeRegion::MeKsa),
            ("kms://me-ksa/cranl-ksa/a?b", HomeRegion::MeKsa),
        ] {
            assert_eq!(
                KekRef::parse(value, region, qa).unwrap_err(),
                KmsError::Residency,
                "{value}"
            );
            assert!(!kek_ref_is_approved(value, region));
        }
        // The in-memory provider is a development tool only.
        assert_eq!(
            KekRef::parse(
                "kms://me-ksa/local/test",
                HomeRegion::MeKsa,
                AuthEnvironment::Production
            )
            .unwrap_err(),
            KmsError::Residency
        );
        let kek = KekRef::parse("kms://eu/local/test", HomeRegion::Eu, qa).unwrap();
        assert!(kek.is_local());
        assert_eq!(format!("{kek:?}"), "KekRef(..)");
    }
}
