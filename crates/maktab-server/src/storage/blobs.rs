//! Regional ciphertext blob storage.
//!
//! Blobs are opaque sealed bytes under opaque names
//! (`HMAC-SHA256(workspace_address_key, SHA-256(sealed_bytes))`) inside a namespace bound
//! to the region, the protection mode, the tenant and the workspace. A blob is private
//! staging until a verified `object_versions` pointer references it; nothing is ever
//! served by name, and unreferenced blobs are collected. Standard and Vault ciphertext
//! live in separate namespaces, so a Vault blob can never be handed to a Standard reader.
//!
//! The store never sees plaintext, keys or wrapped keys. Cross-region reads and writes
//! are refused: there is no remote fallback.

use super::store::BlobName;
use maktab_protocol::{EncryptionMode, HomeRegion, TenantId, WorkspaceId};
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, MutexGuard};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BlobError {
    Unavailable,
    NotFound,
    /// The name already holds different bytes. A retry may only repeat identical bytes.
    Conflict,
    /// The namespace belongs to another region.
    Residency,
}

/// Storage namespace. Every component is part of the physical location.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct BlobNamespace {
    pub region: HomeRegion,
    pub mode: EncryptionMode,
    pub tenant: TenantId,
    pub workspace: WorkspaceId,
    /// Quarantine staging. It is restricted, never served to readers and never swept by
    /// the published-blob collector: the upload pipeline owns its lifecycle.
    pub staging: bool,
}

/// Opaque client-encrypted Vault bytes. The server can store and return them, nothing
/// else: there is no key, no parser and no derivative for this type.
#[derive(Clone, Eq, PartialEq)]
pub struct VaultCiphertext(pub Vec<u8>);

impl core::fmt::Debug for VaultCiphertext {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("VaultCiphertext")
            .field("len", &self.0.len())
            .finish()
    }
}

pub trait BlobStore: Send + Sync {
    fn region(&self) -> HomeRegion;
    /// Store sealed bytes. Repeating identical bytes under the same name succeeds.
    fn put(
        &self,
        namespace: &BlobNamespace,
        name: &BlobName,
        sealed: &[u8],
    ) -> Result<(), BlobError>;
    fn get(&self, namespace: &BlobNamespace, name: &BlobName) -> Result<Vec<u8>, BlobError>;
    fn delete(&self, namespace: &BlobNamespace, name: &BlobName) -> Result<(), BlobError>;
    /// Delete every blob of the namespace that is not in `referenced`. Returns the count.
    fn collect_unreferenced(
        &self,
        namespace: &BlobNamespace,
        referenced: &HashSet<BlobName>,
    ) -> Result<usize, BlobError>;
}

#[derive(Clone, Default)]
struct State {
    blobs: HashMap<(BlobNamespace, BlobName), Vec<u8>>,
    unavailable: bool,
}

/// Point-in-time copy of regional blob storage, as restored from a domestic backup.
#[derive(Clone)]
pub struct BlobBackup {
    region: HomeRegion,
    state: State,
}

/// Lock-protected in-memory blob store for one region.
pub struct InMemoryBlobStore {
    region: HomeRegion,
    state: Mutex<State>,
}

impl InMemoryBlobStore {
    pub fn new(region: HomeRegion) -> Self {
        Self {
            region,
            state: Mutex::new(State::default()),
        }
    }

    /// Restore a backup into `region`. A backup taken in another region is refused.
    pub fn restore(region: HomeRegion, backup: &BlobBackup) -> Result<Self, BlobError> {
        if backup.region != region {
            return Err(BlobError::Residency);
        }
        let mut state = backup.state.clone();
        state.unavailable = false;
        Ok(Self {
            region,
            state: Mutex::new(state),
        })
    }

    pub fn backup(&self) -> BlobBackup {
        BlobBackup {
            region: self.region,
            state: self.admin().clone(),
        }
    }

    fn admin(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn lock(&self, namespace: &BlobNamespace) -> Result<MutexGuard<'_, State>, BlobError> {
        if namespace.region != self.region {
            return Err(BlobError::Residency);
        }
        let state = self.state.lock().map_err(|_| BlobError::Unavailable)?;
        if state.unavailable {
            return Err(BlobError::Unavailable);
        }
        Ok(state)
    }

    pub fn set_unavailable(&self, unavailable: bool) {
        self.admin().unavailable = unavailable;
    }

    pub fn len(&self) -> usize {
        self.admin().blobs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Every stored byte string, for canary and plaintext-absence checks.
    pub fn dump(&self) -> Vec<Vec<u8>> {
        self.admin().blobs.values().cloned().collect()
    }

    /// Overwrite a stored blob in place, as an attacker with storage access could.
    pub fn tamper(&self, mutate: impl Fn(&mut Vec<u8>)) {
        for bytes in self.admin().blobs.values_mut() {
            mutate(bytes);
        }
    }
}

impl BlobStore for InMemoryBlobStore {
    fn region(&self) -> HomeRegion {
        self.region
    }

    fn put(
        &self,
        namespace: &BlobNamespace,
        name: &BlobName,
        sealed: &[u8],
    ) -> Result<(), BlobError> {
        let mut state = self.lock(namespace)?;
        match state.blobs.get(&(*namespace, *name)) {
            Some(existing) if existing.as_slice() == sealed => Ok(()),
            Some(_) => Err(BlobError::Conflict),
            None => {
                state.blobs.insert((*namespace, *name), sealed.to_vec());
                Ok(())
            }
        }
    }

    fn get(&self, namespace: &BlobNamespace, name: &BlobName) -> Result<Vec<u8>, BlobError> {
        self.lock(namespace)?
            .blobs
            .get(&(*namespace, *name))
            .cloned()
            .ok_or(BlobError::NotFound)
    }

    fn delete(&self, namespace: &BlobNamespace, name: &BlobName) -> Result<(), BlobError> {
        self.lock(namespace)?.blobs.remove(&(*namespace, *name));
        Ok(())
    }

    fn collect_unreferenced(
        &self,
        namespace: &BlobNamespace,
        referenced: &HashSet<BlobName>,
    ) -> Result<usize, BlobError> {
        let mut state = self.lock(namespace)?;
        let before = state.blobs.len();
        state
            .blobs
            .retain(|(owner, name), _| owner != namespace || referenced.contains(name));
        Ok(before - state.blobs.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn namespace(region: HomeRegion, mode: EncryptionMode, workspace: u128) -> BlobNamespace {
        BlobNamespace {
            region,
            mode,
            tenant: TenantId(Uuid::from_u128(1)),
            workspace: WorkspaceId(Uuid::from_u128(workspace)),
            staging: false,
        }
    }

    #[test]
    fn blobs_are_namespaced_idempotent_and_region_bound() {
        let store = InMemoryBlobStore::new(HomeRegion::MeKsa);
        let standard = namespace(HomeRegion::MeKsa, EncryptionMode::Standard, 2);
        let vault = namespace(HomeRegion::MeKsa, EncryptionMode::Vault, 2);
        let other = namespace(HomeRegion::MeKsa, EncryptionMode::Standard, 3);
        let name = BlobName([7; 32]);
        store.put(&standard, &name, b"sealed").unwrap();
        store.put(&standard, &name, b"sealed").unwrap();
        assert_eq!(
            store.put(&standard, &name, b"changed"),
            Err(BlobError::Conflict)
        );
        assert_eq!(store.get(&standard, &name).unwrap(), b"sealed");
        // The same name in another mode or workspace is a different location.
        assert_eq!(store.get(&vault, &name), Err(BlobError::NotFound));
        assert_eq!(store.get(&other, &name), Err(BlobError::NotFound));
        let foreign = namespace(HomeRegion::Eu, EncryptionMode::Standard, 2);
        assert_eq!(
            store.put(&foreign, &name, b"sealed"),
            Err(BlobError::Residency)
        );
        assert_eq!(store.get(&foreign, &name), Err(BlobError::Residency));
        store.set_unavailable(true);
        assert_eq!(store.get(&standard, &name), Err(BlobError::Unavailable));
        store.set_unavailable(false);

        store.put(&standard, &BlobName([8; 32]), b"orphan").unwrap();
        store.put(&other, &BlobName([9; 32]), b"kept").unwrap();
        let referenced: HashSet<BlobName> = [name].into_iter().collect();
        assert_eq!(store.collect_unreferenced(&standard, &referenced), Ok(1));
        assert_eq!(store.len(), 2);
        assert!(!store.is_empty());
        store.delete(&standard, &name).unwrap();
        assert_eq!(store.get(&standard, &name), Err(BlobError::NotFound));

        let backup = store.backup();
        assert!(InMemoryBlobStore::restore(HomeRegion::MeKsa, &backup).is_ok());
        assert_eq!(
            InMemoryBlobStore::restore(HomeRegion::Eu, &backup).err(),
            Some(BlobError::Residency)
        );
        assert_eq!(
            format!("{:?}", VaultCiphertext(vec![1, 2, 3])),
            "VaultCiphertext { len: 3 }"
        );
    }
}
