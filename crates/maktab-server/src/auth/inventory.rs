//! Independent evidence for offline regional membership observations.
//! There is deliberately no source backed by PostgreSQL or the ledger directories.

mod durable;
pub use durable::{AtomicInventoryStorage, DurableInventories, InventoryState};

use super::store::StoreError;
use crate::clock::Clock;
use crate::ledger_io::write_once;
use maktab_crypto::sha256;
use maktab_protocol::auth::{AuthEnvironment, UnixTime};
use maktab_protocol::drive::DriveScope;
use maktab_protocol::{HomeRegion, TenantId, WorkspaceId};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use uuid::Uuid;

#[derive(Clone, Copy, Eq, PartialEq, Serialize, Deserialize)]
pub enum HistoryKind {
    Identity,
    DriveMembership(WorkspaceId),
}

/// Look up the active history by deployment. Never select a potentially
/// retired history by a UUID or digest from the restored files.
#[derive(Clone, Copy, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InventoryScope {
    pub environment: AuthEnvironment,
    pub region: HomeRegion,
    pub tenant: TenantId,
    pub kind: HistoryKind,
}

/// Canonical file names in their respective namespaces. Regional includes
/// both enrollment removals and organization membership changes.
#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub enum InventoryFile {
    Binding(Uuid),
    Regional(Uuid),
    DriveMembership(u64),
}

#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HistoryInventory {
    pub scope: InventoryScope,
    pub history_id: Uuid,
    pub manifest_sha256: [u8; 32],
    /// SHA-256 over each complete canonical file, including stored checksums.
    #[serde(with = "durable::files")]
    pub files: BTreeMap<InventoryFile, [u8; 32]>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CurrentInventory {
    pub inventory: HistoryInventory,
    pub valid_from: UnixTime,
    pub expires_at: UnixTime,
}

/// An authenticated, rollback-independent authority must return its latest
/// complete inventory on every read, including appends before failed commits.
/// Fail on gaps, ambiguity or stale reads, even inside the validity window.
/// The time bounds alone cannot establish that an inventory is current.
pub trait TrustedInventories {
    fn current(&self, scope: InventoryScope) -> Result<Option<CurrentInventory>, StoreError>;
}

/// One initial manifest or one new file. No replace, truncate or import operation.
#[non_exhaustive]
pub struct InventoryUpdate<'a> {
    pub previous: Option<&'a HistoryInventory>,
    pub next: &'a HistoryInventory,
}

#[cfg(any(test, feature = "test-support"))]
impl<'a> InventoryUpdate<'a> {
    /// Reconstruct a request inside the disposable authority process.
    pub fn for_test(previous: Option<&'a HistoryInventory>, next: &'a HistoryInventory) -> Self {
        Self { previous, next }
    }
}

/// Independently administered, linearizable storage. Each call must release
/// all locks before returning. Never acquire a directory or SQL lock here.
pub trait InventoryStore: TrustedInventories + Send + Sync {
    /// Atomically compare the entire current inventory and durably reserve
    /// this exact successor. For None require a separately authorized, unused
    /// scope and history ID. Absence alone never authorizes provisioning.
    /// Until publication return Ok(None) from current and reject all reserves,
    /// even after a restart. Never time out, cancel or reuse a reservation.
    fn reserve(&self, update: &InventoryUpdate<'_>) -> Result<(), StoreError>;

    /// Atomically publish only the exact pending successor after fsync.
    /// On uncertainty keep the scope unavailable until independently resolved.
    fn publish(&self, update: &InventoryUpdate<'_>) -> Result<(), StoreError>;
}

/// Explicit opt-in for offline histories. Supply the deployment environment
/// independently of both the database and the directories.
#[derive(Clone)]
pub struct InventoryWriter {
    pub(crate) environment: AuthEnvironment,
    store: Arc<dyn InventoryStore>,
    clock: Arc<dyn Clock>,
}

impl InventoryWriter {
    pub fn new(
        environment: AuthEnvironment,
        store: Arc<dyn InventoryStore>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            environment,
            store,
            clock,
        }
    }

    pub(crate) fn current(&self, scope: InventoryScope) -> Result<HistoryInventory, StoreError> {
        let answer = self
            .store
            .current(scope)
            .map_err(|_| StoreError::Unavailable)?
            .ok_or(StoreError::Unavailable)?;
        let now = self.clock.now();
        if scope.environment != self.environment
            || answer.inventory.scope != scope
            || !(answer.valid_from <= now && now < answer.expires_at)
        {
            return Err(StoreError::Unavailable);
        }
        Ok(answer.inventory)
    }

    pub(crate) fn provision(
        &self,
        scope: InventoryScope,
        history_id: Uuid,
        root: &Path,
        manifest: &[u8],
    ) -> Result<(), StoreError> {
        let next = HistoryInventory {
            scope,
            history_id,
            manifest_sha256: sha256(manifest),
            files: BTreeMap::new(),
        };
        self.write(
            InventoryUpdate {
                previous: None,
                next: &next,
            },
            root,
            "manifest",
            manifest,
        )
    }

    pub(crate) fn append(
        &self,
        previous: &HistoryInventory,
        file: InventoryFile,
        root: &Path,
        bytes: &[u8],
    ) -> Result<(), StoreError> {
        let name = match file {
            InventoryFile::Binding(id) | InventoryFile::Regional(id) => id.to_string(),
            InventoryFile::DriveMembership(sequence) => format!("{sequence:020}"),
        };
        let mut next = previous.clone();
        if next.files.insert(file, sha256(bytes)).is_some() {
            return Err(StoreError::Unavailable);
        }
        self.write(
            InventoryUpdate {
                previous: Some(previous),
                next: &next,
            },
            root,
            &name,
            bytes,
        )
    }

    // Called under the ledger's directory lock. The pending state is durable
    // data, never a guard held across file I/O. No error path rolls it back.
    fn write(
        &self,
        update: InventoryUpdate<'_>,
        root: &Path,
        name: &str,
        bytes: &[u8],
    ) -> Result<(), StoreError> {
        let scope = update.next.scope;
        self.store
            .reserve(&update)
            .map_err(|_| StoreError::Unavailable)?;
        if self
            .store
            .current(scope)
            .map_err(|_| StoreError::Unavailable)?
            .is_some()
        {
            return Err(StoreError::Unavailable);
        }
        write_once(root, name, bytes).map_err(|_| StoreError::Unavailable)?;
        self.store
            .publish(&update)
            .map_err(|_| StoreError::Unavailable)?;
        if self.current(scope)? != *update.next {
            return Err(StoreError::Unavailable);
        }
        Ok(())
    }
}

pub(crate) struct Inventories {
    pub identity: CurrentInventory,
    pub drive: CurrentInventory,
}

impl Inventories {
    pub fn read(
        source: &dyn TrustedInventories,
        environment: AuthEnvironment,
        scope: DriveScope,
    ) -> Result<Self, StoreError> {
        let read = |kind| {
            let key = InventoryScope {
                environment,
                region: scope.region,
                tenant: scope.tenant_id,
                kind,
            };
            source
                .current(key)
                .map_err(|_| StoreError::Unavailable)?
                .filter(|e| e.inventory.scope == key && !e.inventory.history_id.is_nil())
                .ok_or(StoreError::Unavailable)
        };
        Ok(Self {
            identity: read(HistoryKind::Identity)?,
            drive: read(HistoryKind::DriveMembership(scope.workspace_id))?,
        })
    }

    pub fn current_at(&self, now: UnixTime) -> bool {
        [&self.identity, &self.drive]
            .into_iter()
            .all(|e| e.valid_from <= now && now < e.expires_at)
    }

    pub fn matches(&self, other: &Self) -> bool {
        self.identity.inventory == other.identity.inventory
            && self.drive.inventory == other.drive.inventory
    }
}
