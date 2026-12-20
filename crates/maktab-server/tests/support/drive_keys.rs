//! Test support for Standard blobs on PostgreSQL: a stand-in regional KMS and workspace
//! keys that are provisioned through the admin role the first time a workspace writes.
//!
//! `workspace_keys` accepts only approved regional key references, and the in-memory
//! `LocalKms` of the server crate accepts only the local provider, so these tests name an
//! approved reference and answer for it here. The key-encryption keys are random and live
//! in this process only.

#![allow(dead_code)]

use maktab_crypto::envelope::{unwrap_key_local, wrap_context, wrap_key_local};
use maktab_crypto::kdf::DataKey;
use maktab_crypto::{random_array, OsRandom, SecretBytes};
use maktab_protocol::auth::{AuthEnvironment, UnixTime};
use maktab_protocol::drive::{DekId, DriveScope};
use maktab_protocol::{ActorId, HomeRegion, KeyId};
use maktab_server::clock::Clock;
use maktab_server::drive::pg::VerifiedLogin;
use maktab_server::drive::{ActiveWorkspaceKey, DriveError, NewReservation, WorkspaceKeys};
use maktab_server::storage::kms::{KekRef, Kms, KmsError};
use maktab_server::storage::pg::{NewKey, PgStorageTx, PgWorkspaceKeys};
use postgres::Client;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use uuid::Uuid;

/// Approved key reference of `region`. A name, never a credential.
pub fn test_kek_ref(region: HomeRegion) -> &'static str {
    match region {
        HomeRegion::MeKsa => "kms://me-ksa/cranl-ksa/test-workspace-key",
        HomeRegion::Eu => "kms://eu/cranl-eu/test-workspace-key",
        _ => "kms://us/cranl-us/test-workspace-key",
    }
}

/// In-memory KMS that answers for the approved test key reference of one region.
pub struct StandInKms {
    region: HomeRegion,
    versions: Mutex<Vec<[u8; 32]>>,
    unavailable: AtomicBool,
    unwraps: AtomicU64,
}

impl StandInKms {
    pub fn new(region: HomeRegion) -> Self {
        Self {
            region,
            versions: Mutex::new(vec![random_array(&OsRandom).expect("test kek")]),
            unavailable: AtomicBool::new(false),
            unwraps: AtomicU64::new(0),
        }
    }

    fn versions(&self) -> MutexGuard<'_, Vec<[u8; 32]>> {
        self.versions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Add a key-encryption key version. Older versions still unwrap.
    pub fn rotate(&self) -> u32 {
        let mut versions = self.versions();
        versions.push(random_array(&OsRandom).expect("test kek"));
        versions.len() as u32
    }

    pub fn set_unavailable(&self, unavailable: bool) {
        self.unavailable.store(unavailable, Ordering::SeqCst);
    }

    /// Calls that reached the KMS (cache hits in the broker do not).
    pub fn unwrap_calls(&self) -> u64 {
        self.unwraps.load(Ordering::SeqCst)
    }

    fn check(&self, kek: &KekRef) -> Result<(), KmsError> {
        if self.unavailable.load(Ordering::SeqCst) {
            return Err(KmsError::Unavailable);
        }
        if kek.as_str() == test_kek_ref(self.region) {
            Ok(())
        } else {
            Err(KmsError::UnknownKey)
        }
    }

    fn aad(kek: &KekRef, version: u32, context: &[u8]) -> Vec<u8> {
        [kek.as_str().as_bytes(), &version.to_be_bytes(), context].concat()
    }
}

impl Kms for StandInKms {
    fn region(&self) -> HomeRegion {
        self.region
    }

    fn current_version(&self, kek: &KekRef) -> Result<u32, KmsError> {
        self.check(kek)?;
        Ok(self.versions().len() as u32)
    }

    fn wrap(
        &self,
        kek: &KekRef,
        context: &[u8],
        dek: &[u8; 32],
    ) -> Result<(u32, Vec<u8>), KmsError> {
        self.check(kek)?;
        let versions = self.versions();
        let version = versions.len() as u32;
        let key = versions.last().ok_or(KmsError::UnknownKey)?;
        wrap_key_local(key, &OsRandom, &Self::aad(kek, version, context), dek)
            .map(|wrapped| (version, wrapped))
            .map_err(|_| KmsError::Unavailable)
    }

    fn unwrap(
        &self,
        kek: &KekRef,
        version: u32,
        context: &[u8],
        wrapped: &[u8],
    ) -> Result<DataKey, KmsError> {
        self.check(kek)?;
        self.unwraps.fetch_add(1, Ordering::SeqCst);
        let versions = self.versions();
        let key = (version as usize)
            .checked_sub(1)
            .and_then(|index| versions.get(index))
            .ok_or(KmsError::UnknownKey)?;
        unwrap_key_local(key, &Self::aad(kek, version, context), wrapped)
            .map_err(|_| KmsError::Denied)
    }
}

/// Install key generation `generation` of `scope` through the admin role, wrapped by
/// `kms`, and return its ID. The previous active generation becomes decrypt-only.
pub fn install_generation(
    admin: &mut Client,
    verified: &VerifiedLogin,
    kms: &StandInKms,
    scope: DriveScope,
    generation: i64,
) -> DekId {
    try_install_generation(admin, verified, kms, scope, generation).expect("install key generation")
}

/// [`install_generation`] that reports a refusal instead of panicking.
pub fn try_install_generation(
    admin: &mut Client,
    verified: &VerifiedLogin,
    kms: &StandInKms,
    scope: DriveScope,
    generation: i64,
) -> Result<DekId, DriveError> {
    let dek: [u8; 32] = random_array(&OsRandom).expect("test dek");
    let id: [u8; 16] = random_array(&OsRandom).expect("test dek id");
    let dek_id = DekId(Uuid::from_bytes(id));
    let kek = KekRef::parse(
        test_kek_ref(scope.region),
        scope.region,
        AuthEnvironment::Qa,
    )
    .expect("approved test key reference");
    let context = wrap_context(
        scope.region,
        scope.tenant_id,
        scope.workspace_id,
        KeyId(dek_id.0),
        u64::try_from(generation).expect("generation"),
    );
    let (kek_version, wrapped) = kms.wrap(&kek, &context, &dek).expect("wrap test dek");
    let mut tx = PgStorageTx::begin(admin, verified, scope, None)?;
    tx.rotate_active_key(
        &NewKey {
            dek_id,
            generation,
            kek_ref: kek.as_str(),
            kek_version: i32::try_from(kek_version).expect("kek version"),
            wrapped_dek: &wrapped,
        },
        UnixTime(4_102_444_800),
    )?;
    tx.commit()?;
    Ok(dek_id)
}

/// Workspace keys for Drive tests: the real PostgreSQL adapter and key broker, with the
/// first generation of a workspace installed the first time that workspace seals a blob.
pub struct TestWorkspaceKeys {
    inner: PgWorkspaceKeys,
    admin: Mutex<(Client, VerifiedLogin)>,
    kms: Arc<StandInKms>,
}

impl TestWorkspaceKeys {
    pub fn new(
        region: HomeRegion,
        app: (Client, VerifiedLogin),
        admin: (Client, VerifiedLogin),
        clock: Arc<dyn Clock>,
    ) -> Self {
        let kms = Arc::new(StandInKms::new(region));
        Self {
            inner: PgWorkspaceKeys::new(region, app.0, app.1, kms.clone(), clock),
            admin: Mutex::new(admin),
            kms,
        }
    }

    pub fn kms(&self) -> &Arc<StandInKms> {
        &self.kms
    }

    pub fn inner(&self) -> &PgWorkspaceKeys {
        &self.inner
    }

    /// Run `work` on the admin connection.
    pub fn with_admin<T>(&self, work: impl FnOnce(&mut Client, &VerifiedLogin) -> T) -> T {
        let mut guard = self
            .admin
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let (client, verified) = &mut *guard;
        work(client, verified)
    }

    fn ensure(&self, scope: DriveScope) {
        self.with_admin(|client, verified| {
            // A workspace that does not exist, or one whose first generation was
            // disabled, is left alone: the adapter then refuses the write.
            let provisioned = PgStorageTx::begin(client, verified, scope, None)
                .and_then(|mut tx| tx.active_key())
                .map_or(true, |key| key.is_some());
            if !provisioned {
                let _ = try_install_generation(client, verified, &self.kms, scope, 1);
            }
        });
    }
}

impl WorkspaceKeys for TestWorkspaceKeys {
    fn active(&self, scope: DriveScope, actor: ActorId) -> Result<ActiveWorkspaceKey, DriveError> {
        self.ensure(scope);
        self.inner.active(scope, actor)
    }

    fn for_blob(
        &self,
        scope: DriveScope,
        actor: ActorId,
        dek_id: DekId,
    ) -> Result<SecretBytes, DriveError> {
        self.inner.for_blob(scope, actor, dek_id)
    }

    fn reserve(
        &self,
        scope: DriveScope,
        actor: ActorId,
        reservation: &NewReservation,
    ) -> Result<(), DriveError> {
        self.inner.reserve(scope, actor, reservation)
    }
}
