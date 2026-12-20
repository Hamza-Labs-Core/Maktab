//! Standard envelope storage (S04-04): the regional store contract, the KMS boundary and
//! key broker, ciphertext blob storage and key rotation.
//!
//! Everything is region-local. [`StorageRuntime::validate`] refuses to start when the
//! KMS, the blob store or the configured key reference belongs to another region, and no
//! path falls back to a remote region or to plaintext when a regional dependency fails.

pub mod blobs;
pub mod kms;
/// PostgreSQL path on the unified Drive schema (`migrations/0604_storage.sql`).
#[cfg(not(target_arch = "wasm32"))]
pub mod pg;
pub mod rotation;
pub mod store;
pub(crate) mod telemetry;

use crate::clock::Clock;
use blobs::BlobStore;
use kms::{KekRef, Kms};
use maktab_crypto::{SecretBytes, SecureRandom};
use maktab_protocol::auth::AuthEnvironment;
use maktab_protocol::HomeRegion;
use std::sync::Arc;
use store::StorageStore;

/// Why a regional storage runtime refused to start.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StorageConfigError {
    /// The KMS, the blob store or the key reference is not in this region, or the
    /// in-memory KMS was configured for production.
    Residency,
    /// The blob-address root secret is too short.
    AddressRoot,
}

/// Injected regional runtime shared by the drive service and key rotation.
#[derive(Clone)]
pub struct StorageRuntime {
    pub region: HomeRegion,
    pub environment: AuthEnvironment,
    pub store: Arc<dyn StorageStore>,
    pub blobs: Arc<dyn BlobStore>,
    pub kms: Arc<dyn Kms>,
    /// Key-encryption key new workspace key generations are wrapped under.
    pub kek: KekRef,
    pub clock: Arc<dyn Clock>,
    pub rng: Arc<dyn SecureRandom>,
    /// Regional blob-address root. Separate from session, signing, audit and data keys.
    pub address_root: SecretBytes,
}

impl StorageRuntime {
    /// Residency guard run at startup and again whenever a service is constructed.
    pub fn validate(&self) -> Result<(), StorageConfigError> {
        let kek_ok = KekRef::parse(self.kek.as_str(), self.region, self.environment).is_ok();
        if self.kms.region() != self.region || self.blobs.region() != self.region || !kek_ok {
            tracing::error!(name: "storage.residency_rejected", region = self.region.as_str());
            return Err(StorageConfigError::Residency);
        }
        if self.address_root.len() < maktab_crypto::secret::MIN_ROOT_SECRET_BYTES {
            return Err(StorageConfigError::AddressRoot);
        }
        Ok(())
    }
}

impl core::fmt::Debug for StorageRuntime {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("StorageRuntime")
            .field("region", &self.region)
            .field("environment", &self.environment)
            .finish_non_exhaustive()
    }
}
