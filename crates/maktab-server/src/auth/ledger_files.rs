//! The identity ledger of a deployment that serves one organization: one append-only file per
//! change of its sign-in, outside the restore domain of PostgreSQL.
//!
//! Mount the directory on regional storage with write-once retention, apart from the Drive
//! ledger. The server never replaces or deletes an entry. It appends only binding changes,
//! for these outlive the sign-out of a restore; a sign-out goes ahead without an entry
//! ([`super::ledger::Durability::SignOut`]). After a restore the reconcile
//! ([`super::pg_restore::PgIdentityRestore`]) reads the same files.

use super::ledger::{IdentityLedgerEntry, IdentityLedgerSink, IdentityRevocation};
use super::store::StoreError;
use maktab_protocol::auth::UnixTime;
use maktab_protocol::{HomeRegion, TenantId};
use serde::{Deserialize, Serialize};
use std::sync::{Mutex, MutexGuard};
use std::{fs, io::Write, path::PathBuf};
use uuid::Uuid;

#[cfg(unix)]
mod regional;
#[cfg(unix)]
pub use regional::SingleTenantBindingLedger;

#[cfg(unix)]
use crate::ledger_io::MAX_BYTES;
#[cfg(not(unix))]
const MAX_BYTES: u64 = 4096;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    region: HomeRegion,
    tenant: TenantId,
    id: Uuid,
    binding: u64,
    enabled: bool,
    at: UnixTime,
}

/// A move of the binding that the ledger holds.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Move {
    pub entry: Uuid,
    pub version: u64,
    pub enabled: bool,
}

pub struct FileIdentityLedger {
    region: HomeRegion,
    tenant: TenantId,
    root: PathBuf,
    // A single regional process owns the organization. What is there is read on first use,
    // and each append is added before its commit.
    held: Mutex<Option<Vec<Move>>>,
}

fn unavailable<E>(_: E) -> StoreError {
    StoreError::Unavailable
}

impl FileIdentityLedger {
    pub fn new(region: HomeRegion, tenant: TenantId, root: PathBuf) -> Self {
        Self {
            region,
            tenant,
            root,
            held: Mutex::new(None),
        }
    }

    fn binding(&self, entry: &IdentityLedgerEntry) -> Result<Record, StoreError> {
        let IdentityRevocation::Binding {
            tenant,
            binding_ver: version,
            enabled,
        } = entry.revocation
        else {
            return Err(StoreError::Unavailable);
        };
        if entry.region != self.region || tenant != self.tenant {
            return Err(StoreError::Unavailable);
        }
        Ok(Record {
            region: self.region,
            tenant,
            id: entry.entry_id,
            binding: version,
            enabled,
            at: entry.revoked_at,
        })
    }

    fn records(&self) -> Result<Vec<Record>, StoreError> {
        let mut records = Vec::new();
        // A mount that is missing is not an empty ledger.
        for file in fs::read_dir(&self.root).map_err(unavailable)? {
            let file = file.map_err(unavailable)?;
            let known = file.metadata().map_err(unavailable)?;
            if !known.is_file() || known.len() > MAX_BYTES {
                return Err(StoreError::Unavailable);
            }
            let path = file.path();
            let bytes = fs::read(&path).map_err(unavailable)?;
            let record: Record = serde_json::from_slice(&bytes).map_err(unavailable)?;
            if record.region != self.region
                || record.tenant != self.tenant
                || path != self.root.join(record.id.to_string())
            {
                return Err(StoreError::Unavailable);
            }
            records.push(record);
        }
        records.sort_by_key(|record| (record.at, record.binding));
        Ok(records)
    }

    fn held(&self) -> Result<MutexGuard<'_, Option<Vec<Move>>>, StoreError> {
        let mut held = self.held.lock().map_err(unavailable)?;
        if held.is_none() {
            let moves = self.records()?.into_iter().map(|record| Move {
                entry: record.id,
                version: record.binding,
                enabled: record.enabled,
            });
            *held = Some(moves.collect());
        }
        Ok(held)
    }

    /// The newest version the binding was moved to, 0 when it never was.
    pub fn newest(&self) -> Result<u64, StoreError> {
        let held = self.held()?;
        let versions = held.iter().flatten().map(|moved| moved.version);
        Ok(versions.max().unwrap_or(0))
    }

    /// The moves to a version after `version`, which a database at `version` lacks.
    pub fn moves_after(&self, version: u64) -> Result<Vec<Move>, StoreError> {
        let held = self.held()?;
        let moves = held.iter().flatten().copied();
        Ok(moves.filter(|moved| moved.version > version).collect())
    }
}

impl IdentityLedgerSink for FileIdentityLedger {
    fn region(&self) -> HomeRegion {
        self.region
    }

    fn append_locked(&self, entry: &IdentityLedgerEntry) -> Result<(), StoreError> {
        let record = self.binding(entry)?;
        let bytes = serde_json::to_vec(&record).map_err(unavailable)?;
        let mut held = self.held()?;
        let path = self.root.join(entry.entry_id.to_string());
        let mut file = fs::File::create_new(path).map_err(unavailable)?;
        // Even a failed sync can leave a file. Read the ledger again after a failure.
        let known = held.take();
        file.write_all(&bytes)
            .and_then(|()| file.sync_all())
            .map_err(unavailable)?;
        #[cfg(unix)]
        fs::File::open(&self.root)
            .and_then(|dir| dir.sync_all())
            .map_err(unavailable)?;
        *held = known.map(|mut moves| {
            moves.push(Move {
                entry: entry.entry_id,
                version: record.binding,
                enabled: record.enabled,
            });
            moves
        });
        Ok(())
    }

    fn read_all(&self) -> Result<Vec<IdentityLedgerEntry>, StoreError> {
        let _guard = self.held.lock().map_err(unavailable)?;
        Ok(self.records()?.into_iter().map(Into::into).collect())
    }
}

impl From<Record> for IdentityLedgerEntry {
    fn from(record: Record) -> Self {
        Self {
            entry_id: record.id,
            region: record.region,
            revoked_at: record.at,
            revocation: IdentityRevocation::Binding {
                tenant: record.tenant,
                binding_ver: record.binding,
                enabled: record.enabled,
            },
        }
    }
}
