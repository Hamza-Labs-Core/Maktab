//! One append-only file per revocation, outside the Postgres restore domain.
//! Mount this directory on regional storage with write-once retention. The
//! server never replaces or deletes an entry. Recovery uses the same Drive
//! ledger entries as the gateway, including the transaction's applied id.
use super::{
    map_pg_err, AclRevocation, AclSubject, ActorId, DriveError, ItemId, PgDriveTx, ShareRole,
};
use crate::drive::gateway::{RevocationLedgerEntry, RevocationLedgerSink};
use maktab_protocol::{
    auth::UnixTime,
    drive::DriveScope,
    drive_gateway::{BlobDenyReason, BlobRegion},
    DocumentId,
};
use serde::{Deserialize, Serialize};
use std::{fs, io::Write, path::PathBuf, sync::Mutex};
use uuid::Uuid;

const UNAVAILABLE: BlobDenyReason = BlobDenyReason::AuthorityUnavailable;

#[derive(Serialize, Deserialize)]
enum Change {
    Grant {
        actor: ActorId,
        kept: Option<ShareRole>,
    },
    SharingStopped,
}

#[derive(Serialize, Deserialize)]
struct Record {
    scope: DriveScope,
    id: Uuid,
    doc: DocumentId,
    epoch: u64,
    at: u64,
    change: Change,
}

pub struct LiveLedger {
    scope: DriveScope,
    root: PathBuf,
    // A single regional process owns this workspace. Load existing receipts
    // on first use, then include each append before its SQL commit.
    ids: Mutex<Option<Vec<Uuid>>>,
}

impl LiveLedger {
    pub fn new(scope: DriveScope, root: PathBuf) -> Self {
        Self {
            scope,
            root,
            ids: Mutex::new(None),
        }
    }

    fn entries(&self) -> Result<Vec<RevocationLedgerEntry>, BlobDenyReason> {
        let mut entries = Vec::new();
        for file in fs::read_dir(&self.root).map_err(|_| UNAVAILABLE)? {
            let file = file.map_err(|_| UNAVAILABLE)?;
            if !file.file_type().map_err(|_| UNAVAILABLE)?.is_file()
                || file.metadata().map_err(|_| UNAVAILABLE)?.len() > 4096
            {
                return Err(UNAVAILABLE);
            }
            let path = file.path();
            let bytes = fs::read(&path).map_err(|_| UNAVAILABLE)?;
            let record: Record = serde_json::from_slice(&bytes).map_err(|_| UNAVAILABLE)?;
            if record.scope != self.scope || path != self.root.join(record.id.to_string()) {
                return Err(UNAVAILABLE);
            }
            let item_id = ItemId(record.doc.0);
            let acl = match record.change {
                Change::Grant { actor, kept } => AclRevocation::Grant {
                    item_id,
                    subject: AclSubject::User(actor),
                    kept: kept.map(|role| (role, false)),
                },
                Change::SharingStopped => AclRevocation::SharingStopped { item_id },
            };
            entries.push(RevocationLedgerEntry {
                entry_id: record.id,
                region: self.region(),
                tenant_id: self.scope.tenant_id,
                workspace_id: self.scope.workspace_id,
                doc_id: record.doc,
                subject_id: acl.subject_id(self.scope),
                min_generation: record.epoch,
                revoked_at: UnixTime(record.at),
                acl: Some(acl),
                items: Vec::new(),
            });
        }
        entries.sort_by_key(|e| e.min_generation);
        Ok(entries)
    }

    /// Called before any protected read or mutation. A receipt may still be in
    /// flight. Wait for the writer's workspace lock and recheck before fencing.
    pub fn fence_missing(&self, tx: &mut PgDriveTx<'_>) -> Result<bool, DriveError> {
        if self.scope != tx.scope {
            return Err(DriveError::restore_pending());
        }
        let ids = {
            let mut cache = self.ids.lock().map_err(|_| DriveError::restore_pending())?;
            if cache.is_none() {
                // Never initialize an empty ledger over a missing WORM mount.
                let entries = self.entries().map_err(|_| DriveError::restore_pending())?;
                *cache = Some(entries.into_iter().map(|entry| entry.entry_id).collect());
            }
            cache
                .as_ref()
                .ok_or_else(DriveError::restore_pending)?
                .clone()
        };
        const MISSING: &str = "SELECT EXISTS (
            SELECT FROM unnest($1::uuid[]) AS wanted(id)
            WHERE NOT EXISTS (SELECT FROM drive_ledger_applied a WHERE a.entry_id=wanted.id))";
        if ids.is_empty()
            || !tx
                .tx
                .query_one(MISSING, &[&ids])
                .map_err(map_pg_err)?
                .get::<_, bool>(0)
        {
            return Ok(false);
        }
        tx.tx
            .query_one("SELECT 1 FROM workspaces FOR UPDATE", &[])
            .map_err(map_pg_err)?;
        if !tx
            .tx
            .query_one(MISSING, &[&ids])
            .map_err(map_pg_err)?
            .get::<_, bool>(0)
        {
            return Ok(false);
        }
        tx.tx
            .query_one(
                "SELECT drive_reconcile_fence($1,$2)",
                &[&self.scope.tenant_id.0, &self.scope.workspace_id.0],
            )
            .map_err(map_pg_err)?;
        Ok(true)
    }
}

impl RevocationLedgerSink for LiveLedger {
    fn region(&self) -> BlobRegion {
        BlobRegion::ALL
            .into_iter()
            .find(|r| r.home_region() == self.scope.region)
            .expect("regional sharing requires a blob region")
    }

    fn read_all(&self) -> Result<Vec<RevocationLedgerEntry>, BlobDenyReason> {
        let _guard = self.ids.lock().map_err(|_| UNAVAILABLE)?;
        self.entries()
    }

    fn append_locked(&self, entry: &RevocationLedgerEntry) -> Result<String, BlobDenyReason> {
        if entry.region != self.region()
            || entry.tenant_id != self.scope.tenant_id
            || entry.workspace_id != self.scope.workspace_id
            || !entry.items.is_empty()
        {
            return Err(UNAVAILABLE);
        }
        let change = match entry.acl {
            Some(AclRevocation::Grant {
                item_id,
                subject: AclSubject::User(actor),
                kept,
            }) if item_id.0 == entry.doc_id.0 && matches!(kept, None | Some((_, false))) => {
                Change::Grant {
                    actor,
                    kept: kept.map(|(role, _)| role),
                }
            }
            Some(AclRevocation::SharingStopped { item_id }) if item_id.0 == entry.doc_id.0 => {
                Change::SharingStopped
            }
            _ => return Err(UNAVAILABLE),
        };
        let bytes = serde_json::to_vec(&Record {
            scope: self.scope,
            id: entry.entry_id,
            doc: entry.doc_id,
            epoch: entry.min_generation,
            at: entry.revoked_at.secs(),
            change,
        })
        .map_err(|_| UNAVAILABLE)?;
        let name = entry.entry_id.to_string();
        let mut cache = self.ids.lock().map_err(|_| UNAVAILABLE)?;
        let mut file = fs::File::create_new(self.root.join(&name)).map_err(|_| UNAVAILABLE)?;
        // Even a failed sync can leave a file. Re-read the ledger on failure.
        let prior = cache.take();
        file.write_all(&bytes)
            .and_then(|()| file.sync_all())
            .map_err(|_| UNAVAILABLE)?;
        #[cfg(unix)]
        fs::File::open(&self.root)
            .and_then(|dir| dir.sync_all())
            .map_err(|_| UNAVAILABLE)?;
        if let Some(mut ids) = prior {
            ids.push(entry.entry_id);
            *cache = Some(ids);
        }
        Ok(name)
    }
}
