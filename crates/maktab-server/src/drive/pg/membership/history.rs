//! An ordered, independently pinned history for exactly one workspace.
use super::{unavailable, Restriction, UNAVAILABLE};
use crate::auth::inventory::{
    HistoryInventory, HistoryKind, InventoryFile, InventoryScope, InventoryWriter,
};
use crate::drive::DriveError;
use crate::ledger_io::{directory, read, write_once};
use maktab_crypto::sha256;
use maktab_protocol::{auth::AuthEnvironment, drive::DriveScope, ActorId, HomeRegion};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use uuid::Uuid;

#[derive(Serialize)]
struct Manifest {
    format: &'static str,
    scope: DriveScope,
    history: Uuid,
    // Keep the original bytes for nonparticipating workspaces. A legacy
    // handle cannot open a history requiring independent publication.
    #[serde(skip_serializing_if = "Option::is_none")]
    environment: Option<AuthEnvironment>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Receipt {
    pub previous: [u8; 32],
    pub id: Uuid,
    // Reserved for the app's durable fence marker if this is the last
    // entry at recovery. It is never an applied membership change.
    pub fence_id: Uuid,
    pub member: ActorId,
    pub tenure: Uuid,
    // Only set when the locked tenure matches the prior receipt's actual
    // outcome in this primary. Independent of replay's random trigger UUID.
    pub predecessor: Option<Uuid>,
    pub after: Option<Uuid>,
    pub epoch: i64,
    pub restriction: Restriction,
}

impl Receipt {
    // A replay's actual UUID cannot be compared to the writer's UUID. Bind
    // the local result to this receipt and its manifest-bound history. This
    // detects damage, not a privileged rewrite of both result and checksum.
    pub(super) fn outcome_checksum(&self, actual: Uuid) -> [u8; 32] {
        let mut bytes = self.previous.to_vec();
        bytes.extend_from_slice(self.id.as_bytes());
        bytes.extend_from_slice(actual.as_bytes());
        sha256(&bytes)
    }

    pub(super) fn valid_transition(&self) -> bool {
        match (self.restriction, self.after) {
            (Restriction::Remove, None) => true,
            (Restriction::Remove, Some(_)) | (_, None) => false,
            (change, Some(next)) => {
                !next.is_nil() && (next != self.tenure || matches!(change, Restriction::Ends(_)))
            }
        }
    }
}

/// Offline only. Keep the current digest independently of both the primary
/// and its backup. An older handle cannot append to a newer history.
pub struct MembershipLedger {
    root: PathBuf,
    pub(super) scope: DriveScope,
    history: Uuid,
    manifest: Vec<u8>,
    head: [u8; 32],
    writer: Option<InventoryWriter>,
}

impl MembershipLedger {
    fn configured(
        root: &Path,
        scope: DriveScope,
        history: Uuid,
        writer: Option<InventoryWriter>,
    ) -> Result<Self, DriveError> {
        if !matches!(
            scope.region,
            HomeRegion::MeKsa | HomeRegion::Eu | HomeRegion::Us
        ) || scope.tenant_id.0.is_nil()
            || scope.workspace_id.0.is_nil()
            || history.is_nil()
        {
            return Err(UNAVAILABLE);
        }
        let manifest = serde_json::to_vec(&Manifest {
            format: "drive-workspace-membership-v2",
            scope,
            history,
            environment: writer.as_ref().map(|w| w.environment),
        })
        .map_err(unavailable)?;
        Ok(Self {
            root: root.into(),
            scope,
            history,
            head: sha256(&manifest),
            manifest,
            writer,
        })
    }

    /// Once, before enrollment. The empty directory must already be mounted.
    pub fn provision(root: &Path, scope: DriveScope, history: Uuid) -> Result<Self, DriveError> {
        Self::configured(root, scope, history, None)?.initialize()
    }

    /// Provision a separately authorized, unused history on an empty mount.
    pub fn provision_with_inventory(
        root: &Path,
        scope: DriveScope,
        history: Uuid,
        writer: InventoryWriter,
    ) -> Result<Self, DriveError> {
        Self::configured(root, scope, history, Some(writer))?.initialize()
    }

    fn inventory_scope(&self, writer: &InventoryWriter) -> InventoryScope {
        InventoryScope {
            environment: writer.environment,
            region: self.scope.region,
            tenant: self.scope.tenant_id,
            kind: HistoryKind::DriveMembership(self.scope.workspace_id),
        }
    }

    pub(super) fn current(&self) -> Result<Option<HistoryInventory>, DriveError> {
        self.writer
            .as_ref()
            .map(|w| w.current(self.inventory_scope(w)).map_err(unavailable))
            .transpose()
    }

    fn initialize(self) -> Result<Self, DriveError> {
        let _lock = self.lock()?;
        if fs::read_dir(&self.root)
            .map_err(unavailable)?
            .next()
            .is_some()
        {
            return Err(UNAVAILABLE);
        }
        if let Some(writer) = &self.writer {
            writer
                .provision(
                    self.inventory_scope(writer),
                    self.history,
                    &self.root,
                    &self.manifest,
                )
                .map_err(unavailable)?;
        } else {
            write_once(&self.root, "manifest", &self.manifest).map_err(unavailable)?;
        }
        self.scan()?;
        Ok(self)
    }

    /// Require the exact independently verified inventory through the last
    /// append, including any receipt whose SQL commit failed.
    pub fn open(
        root: &Path,
        scope: DriveScope,
        history: Uuid,
        head: [u8; 32],
    ) -> Result<Self, DriveError> {
        Self::configured(root, scope, history, None)?.reopen(head)
    }

    /// Require both the pinned head and the authority's complete inventory.
    pub fn open_with_inventory(
        root: &Path,
        scope: DriveScope,
        history: Uuid,
        head: [u8; 32],
        writer: InventoryWriter,
    ) -> Result<Self, DriveError> {
        Self::configured(root, scope, history, Some(writer))?.reopen(head)
    }

    /// Recover after losing the local head or a publication reply. Only a
    /// fresh, complete answer for the pinned history can supply the digest.
    /// Verify the whole directory before returning. SQL still needs replay.
    pub fn recover_with_inventory(
        root: &Path,
        scope: DriveScope,
        history: Uuid,
        writer: InventoryWriter,
    ) -> Result<Self, DriveError> {
        let mut ledger = Self::configured(root, scope, history, Some(writer))?;
        let _lock = ledger.lock()?;
        let active = ledger.current()?.ok_or(UNAVAILABLE)?;
        active.validate().map_err(unavailable)?;
        if active.history_id != history || active.manifest_sha256 != ledger.head {
            return Err(UNAVAILABLE);
        }
        ledger.head = active
            .files
            .last_key_value()
            .map_or(active.manifest_sha256, |(_, hash)| *hash);
        ledger.scan_inventory(Some(&active))?;
        if ledger.current()?.as_ref() != Some(&active) {
            return Err(UNAVAILABLE);
        }
        Ok(ledger)
    }

    fn reopen(mut self, head: [u8; 32]) -> Result<Self, DriveError> {
        self.head = head;
        let _lock = self.lock()?;
        self.scan()?;
        Ok(self)
    }

    pub fn head(&self) -> [u8; 32] {
        self.head
    }

    pub(super) fn lock(&self) -> Result<File, DriveError> {
        let lock = directory(&self.root).map_err(unavailable)?;
        lock.lock().map_err(unavailable)?;
        Ok(lock)
    }

    // Sequence is the canonical filename. Each digest covers the preceding
    // digest back to the manifest. A missing tail also fails on a fresh open.
    pub(super) fn scan(&self) -> Result<Vec<Receipt>, DriveError> {
        self.scan_inventory(self.current()?.as_ref())
    }

    pub(super) fn scan_inventory(
        &self,
        expected: Option<&HistoryInventory>,
    ) -> Result<Vec<Receipt>, DriveError> {
        let mut paths = fs::read_dir(&self.root)
            .map_err(unavailable)?
            .map(|item| item.map(|entry| entry.path()))
            .collect::<Result<Vec<_>, _>>()
            .map_err(unavailable)?;
        paths.sort_unstable();
        let manifest = self.root.join("manifest");
        if paths.pop().as_ref() != Some(&manifest)
            || read(&manifest).map_err(unavailable)? != self.manifest
        {
            return Err(UNAVAILABLE);
        }
        let mut previous = sha256(&self.manifest);
        if expected.is_some_and(|e| {
            e.history_id != self.history
                || e.manifest_sha256 != previous
                || e.files.len() != paths.len()
        }) {
            return Err(UNAVAILABLE);
        }
        let mut ids = HashSet::new();
        let mut prior = HashMap::new();
        let mut epoch = 1;
        let mut entries = Vec::new();
        for (index, path) in paths.iter().enumerate() {
            if *path != self.root.join(format!("{:020}", index + 1)) {
                return Err(UNAVAILABLE);
            }
            let bytes = read(path).map_err(unavailable)?;
            let entry: Receipt = serde_json::from_slice(&bytes).map_err(unavailable)?;
            if entry.previous != previous
                || entry.id.is_nil()
                || entry.fence_id.is_nil()
                || !ids.insert(entry.id)
                || !ids.insert(entry.fence_id)
                || entry.member.0.is_nil()
                || entry.tenure.is_nil()
                || entry
                    .predecessor
                    .is_some_and(|id| prior.get(&entry.member) != Some(&id))
                || !entry.valid_transition()
                || entry.epoch <= epoch
                || !entry.restriction.valid()
                || serde_json::to_vec(&entry).map_err(unavailable)? != bytes
            {
                return Err(UNAVAILABLE);
            }
            if entry.after.is_some() {
                prior.insert(entry.member, entry.id);
            } else {
                prior.remove(&entry.member);
            }
            epoch = entry.epoch;
            previous = sha256(&bytes);
            let file = InventoryFile::DriveMembership((index + 1) as u64);
            if expected.is_some_and(|e| e.files.get(&file) != Some(&previous)) {
                return Err(UNAVAILABLE);
            }
            entries.push(entry);
        }
        if self.head != previous {
            return Err(UNAVAILABLE);
        }
        Ok(entries)
    }

    pub(super) fn append(
        &mut self,
        sequence: usize,
        entry: &Receipt,
        current: Option<&HistoryInventory>,
    ) -> Result<(), DriveError> {
        let bytes = serde_json::to_vec(entry).map_err(unavailable)?;
        if let Some(writer) = &self.writer {
            writer
                .append(
                    current.ok_or(UNAVAILABLE)?,
                    InventoryFile::DriveMembership(sequence as u64),
                    &self.root,
                    &bytes,
                )
                .map_err(unavailable)?;
        } else {
            write_once(&self.root, &format!("{sequence:020}"), &bytes).map_err(unavailable)?;
        }
        self.head = sha256(&bytes);
        Ok(())
    }
}
