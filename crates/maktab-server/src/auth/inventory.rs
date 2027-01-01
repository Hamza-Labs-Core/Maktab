//! Independent, read-only evidence for offline regional membership observations.
//! There is deliberately no source backed by PostgreSQL or the ledger directories.

use super::store::StoreError;
use maktab_protocol::auth::{AuthEnvironment, UnixTime};
use maktab_protocol::drive::DriveScope;
use maktab_protocol::{HomeRegion, TenantId, WorkspaceId};
use std::collections::BTreeMap;
use uuid::Uuid;

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum HistoryKind {
    Identity,
    DriveMembership(WorkspaceId),
}

/// Look up the active history by deployment. Never select a potentially
/// retired history by a UUID or digest from the restored files.
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct InventoryScope {
    pub environment: AuthEnvironment,
    pub region: HomeRegion,
    pub tenant: TenantId,
    pub kind: HistoryKind,
}

/// Canonical file names in their respective namespaces. Regional includes
/// both enrollment removals and organization membership changes.
#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
pub enum InventoryFile {
    Binding(Uuid),
    Regional(Uuid),
    DriveMembership(u64),
}

#[derive(Clone, Eq, PartialEq)]
pub struct HistoryInventory {
    pub scope: InventoryScope,
    pub history_id: Uuid,
    pub manifest_sha256: [u8; 32],
    /// SHA-256 over each complete canonical file, including stored checksums.
    pub files: BTreeMap<InventoryFile, [u8; 32]>,
}

#[derive(Clone)]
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
