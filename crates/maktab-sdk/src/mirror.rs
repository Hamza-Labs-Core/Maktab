//! Native mirror for shared documents. Use one serialized blocking lane per
//! connection. Supply trusted Unix milliseconds and a host-verified offline grant.
//! The caller owns the private directory, key store, Vault layer and regional transport.
use aes_gcm::{
    aead::{Aead, Payload},
    Aes256Gcm, KeyInit,
};
use maktab_crypto::{random_array, OsRandom};
use maktab_protocol::{DocumentId, HomeRegion, OperationId};
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde::{Deserialize, Serialize};
use std::{path::Path, time::Duration};
use uuid::Uuid;
use zeroize::Zeroizing;

pub mod folder;

#[derive(Serialize)]
pub struct Scope {
    pub environment: String,
    pub domain: String,
    pub issuer: String,
    pub account: Uuid,
    pub tenant: Uuid,
    pub workspace: Uuid,
    pub region: HomeRegion,
}
#[derive(Clone, Copy)]
pub enum Grant {
    Restricted,
    SharedUntil(i64),
}
impl Grant {
    fn check(self, now: i64) -> Result<()> {
        if matches!(self,Self::SharedUntil(end) if now>=0 && now<end) {
            Ok(())
        } else {
            Err(Error::Locked)
        }
    }
}
#[derive(Serialize, Deserialize, PartialEq, Eq)]
pub struct Batch {
    pub doc: DocumentId,
    pub epoch: i64,
    pub acl: i64,
    pub version: i64,
    pub op: OperationId,
    pub delta: Vec<u8>,
    pub projection: Vec<u8>,
    pub manifest: Vec<u8>,
}
#[derive(Serialize, Deserialize, PartialEq, Eq)]
pub struct Delta {
    pub doc: DocumentId,
    pub epoch: i64,
    pub sequence: i64,
    pub op: OperationId,
    pub bytes: Vec<u8>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Receipt {
    pub op: OperationId,
    pub version: i64,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fence(i64);
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Storage,
    Busy,
    Recovery,
    Locked,
    Conflict,
    Stale,
    Gap,
}
type Result<T> = std::result::Result<T, Error>;
#[derive(Debug, PartialEq, Eq)]
pub enum SyncState {
    Locked,
    OnDevice(i64),
    Syncing,
    Synced,
    Recovery,
}
impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        use rusqlite::ErrorCode::*;
        match e.sqlite_error_code() {
            Some(DatabaseBusy | DatabaseLocked) => Self::Busy,
            Some(DatabaseCorrupt | NotADatabase) => Self::Recovery,
            _ => Self::Storage,
        }
    }
}
fn random<const N: usize>() -> Result<[u8; N]> {
    random_array(&OsRandom).map_err(|_| Error::Storage)
}
struct Cipher {
    key: Zeroizing<[u8; 32]>,
    scope: Vec<u8>,
}
impl Cipher {
    fn aes(&self) -> Aes256Gcm {
        Aes256Gcm::new((&*self.key).into())
    }
    fn seal(&self, label: &[u8], body: &[u8]) -> Result<Vec<u8>> {
        let nonce = random::<12>()?;
        let mut result = nonce.to_vec();
        result.extend(
            self.aes()
                .encrypt(
                    &nonce.into(),
                    Payload {
                        msg: body,
                        aad: &[self.scope.as_slice(), label].concat(),
                    },
                )
                .map_err(|_| Error::Storage)?,
        );
        Ok(result)
    }
    fn open(&self, label: &[u8], sealed: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
        let (nonce, msg) = sealed.split_at_checked(12).ok_or(Error::Recovery)?;
        let nonce: [u8; 12] = nonce.try_into().map_err(|_| Error::Recovery)?;
        self.aes()
            .decrypt(
                &nonce.into(),
                Payload {
                    msg,
                    aad: &[self.scope.as_slice(), label].concat(),
                },
            )
            .map(Zeroizing::new)
            .map_err(|_| Error::Recovery)
    }
    fn batch(&self, op: OperationId, data: &[u8]) -> Result<Batch> {
        let batch: Batch = serde_json::from_slice(&self.open(op.0.as_bytes(), data)?)
            .map_err(|_| Error::Recovery)?;
        if batch.op != op {
            return Err(Error::Recovery);
        }
        Ok(batch)
    }
}
pub struct Mirror {
    db: Connection,
    cipher: Cipher,
    owner: [u8; 16],
    grant: Grant,
}
fn write(db: &mut Connection) -> Result<Transaction<'_>> {
    Ok(db.transaction_with_behavior(TransactionBehavior::Immediate)?)
}
const TTL: i64 = 15000;
impl Mirror {
    pub fn open(
        path: &Path,
        scope: &Scope,
        key: Zeroizing<[u8; 32]>,
        grant: Grant,
        now: i64,
    ) -> Result<Self> {
        grant.check(now)?;
        if rusqlite::version_number() < 3051003 {
            return Err(Error::Recovery);
        }
        let cipher = Cipher {
            key,
            scope: serde_json::to_vec(scope).map_err(|_| Error::Storage)?,
        };
        let mut db = Connection::open(path)?;
        db.busy_timeout(Duration::from_millis(250))?;
        db.execute_batch(
            "PRAGMA foreign_keys=ON; PRAGMA synchronous=FULL; PRAGMA temp_store=MEMORY;",
        )?;
        let tx = write(&mut db)?;
        match tx.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? {
            0 if tx.query_row("SELECT count(*) FROM sqlite_schema", [], |r| {
                r.get::<_, i64>(0)
            })? == 0 =>
            {
                tx.execute_batch(include_str!("../migrations/001_mirror.sql"))?;
                tx.execute(
                    "INSERT INTO header VALUES(1,?)",
                    [cipher.seal(b"mirror-v1", b"")?],
                )?;
            }
            // Version 2 has the tables of a folder that is followed too. Only
            // [`folder::Folder`] makes them, with the first thing it notes, so that a file
            // with only shared documents can still be opened by an app of version 1.
            1 | 2 => {
                let seal: Vec<u8> = tx
                    .query_row("SELECT seal FROM header WHERE id=1", [], |r| r.get(0))
                    .map_err(|_| Error::Recovery)?;
                cipher.open(b"mirror-v1", &seal)?;
            }
            _ => return Err(Error::Recovery),
        }
        tx.commit()?;
        let mode: String = db.query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0))?;
        if mode != "wal" {
            return Err(Error::Storage);
        }
        db.execute_batch("PRAGMA synchronous=FULL; PRAGMA wal_autocheckpoint=0;")?;
        Ok(Self {
            db,
            cipher,
            owner: random()?,
            grant,
        })
    }
    pub fn commit(&mut self, b: &Batch, now: i64) -> Result<Receipt> {
        self.grant.check(now)?;
        let tx = write(&mut self.db)?;
        let start = std::time::Instant::now();
        let op = b.op.0.as_bytes();
        let doc = b.doc.0.as_bytes();
        let version = b.version.checked_add(1).ok_or(Error::Conflict)?;
        let receipt = Receipt { op: b.op, version };
        if let Some(data) = tx
            .query_row("SELECT batch FROM outbox WHERE op=?", [op], |r| {
                r.get::<_, Vec<u8>>(0)
            })
            .optional()?
        {
            return if self.cipher.batch(b.op, &data)? == *b {
                Ok(receipt)
            } else {
                Err(Error::Conflict)
            };
        }
        tx.execute(
            "INSERT INTO doc(id,epoch,acl) VALUES(?,?,?) ON CONFLICT DO NOTHING",
            params![doc, b.epoch, b.acl],
        )?;
        let updated = tx.execute(
            "UPDATE doc SET version=? WHERE id=? AND epoch=? AND acl=? AND version=?
             AND NOT EXISTS(SELECT 1 FROM outbox WHERE doc=? AND state='recovery')",
            params![version, doc, b.epoch, b.acl, b.version, doc],
        )?;
        if updated != 1 {
            return Err(Error::Conflict);
        }
        let body = Zeroizing::new(serde_json::to_vec(b).map_err(|_| Error::Storage)?);
        tx.execute(
            "INSERT INTO outbox(op,doc,epoch,seq,batch) VALUES(?,?,?,?,?)",
            params![op, doc, b.epoch, version, self.cipher.seal(op, &body)?],
        )?;
        tx.execute("INSERT INTO change(doc,kind) VALUES(?,'local')", [doc])?;
        tx.commit()?;
        tracing::info!(name:"mirror.commit",op_id=b.op.0.as_u128(),revision=version as u64,duration_ms=start.elapsed().as_millis() as u64);
        Ok(receipt)
    }
    pub(crate) fn pilot_head(&self, doc: DocumentId) -> Result<Option<(i64, i64, i64)>> {
        Ok(self
            .db
            .query_row(
                "SELECT epoch,acl,version FROM doc WHERE id=?",
                [doc.0.as_bytes()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?)
    }
    pub(crate) fn scope_bytes(&self) -> &[u8] {
        &self.cipher.scope
    }
    pub fn pending(&self) -> Result<i64> {
        Ok(self.db.query_row(
            "SELECT count(*) FROM outbox WHERE state='pending'",
            [],
            |r| r.get(0),
        )?)
    }
    pub fn state(&self, doc: DocumentId, now: i64) -> Result<SyncState> {
        if self.grant.check(now).is_err() {
            return Ok(SyncState::Locked);
        }
        let (n,recovery,active):(i64,i64,i64)=self.db.query_row(
            "SELECT count(*),count(*) FILTER(WHERE state='recovery'),
             count(*) FILTER(WHERE claim IN (SELECT fence FROM lease WHERE expires>? AND observed<=?))
             FROM outbox WHERE doc=? AND state!='acked'",
            params![now,now,doc.0.as_bytes()],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
        Ok(if recovery > 0 {
            SyncState::Recovery
        } else if active > 0 {
            SyncState::Syncing
        } else if n > 0 {
            SyncState::OnDevice(n)
        } else {
            SyncState::Synced
        })
    }
    pub fn acquire(&mut self, now: i64) -> Result<Fence> {
        self.grant.check(now)?;
        let tx = write(&mut self.db)?;
        let fence = tx
            .query_row(
                "INSERT INTO lease VALUES(1,?,1,?,?) ON CONFLICT(id) DO UPDATE SET
             owner=excluded.owner,fence=fence+1,expires=excluded.expires,observed=excluded.observed
             WHERE lease.expires<=excluded.observed RETURNING fence",
                params![self.owner, now.saturating_add(TTL), now],
                |r| r.get::<_, i64>(0),
            )
            .optional()?
            .ok_or(Error::Busy)?;
        tx.commit()?;
        tracing::info!(name:"lease.acquire",fence=fence as u64);
        Ok(Fence(fence))
    }
    fn fenced(&mut self, f: Fence, now: i64) -> Result<(Transaction<'_>, &Cipher)> {
        self.grant.check(now)?;
        let tx = write(&mut self.db)?;
        if tx.execute(
            "UPDATE lease SET observed=? WHERE owner=? AND fence=? AND observed<=? AND expires>?",
            params![now, self.owner, f.0, now, now],
        )? != 1
        {
            tx.execute(
                "UPDATE lease SET expires=0 WHERE owner=? AND fence=?",
                params![self.owner, f.0],
            )?;
            tx.commit()?;
            tracing::warn!(name:"lease.lost",fence=f.0 as u64);
            return Err(Error::Stale);
        }
        Ok((tx, &self.cipher))
    }
    /// Call every 5 seconds. Stop sending on any failure.
    pub fn renew(&mut self, f: Fence, now: i64) -> Result<()> {
        let (tx, _) = self.fenced(f, now)?;
        tx.execute("UPDATE lease SET expires=?", [now.saturating_add(TTL)])?;
        tx.commit()?;
        tracing::debug!(name:"lease.renew",fence=f.0 as u64);
        Ok(())
    }
    pub fn release(&mut self, f: Fence, now: i64) -> Result<()> {
        let (tx, _) = self.fenced(f, now)?;
        tx.execute("UPDATE lease SET expires=0", [])?;
        Ok(tx.commit()?)
    }
    /// Serialize replay within a document. Never hold a transaction during network I/O.
    pub fn claim(&mut self, f: Fence, now: i64) -> Result<Option<Batch>> {
        let (tx, cipher) = self.fenced(f, now)?;
        let row=tx.query_row(
            "SELECT op,batch FROM outbox o WHERE state='pending' AND due<=? AND claim IS NOT ?
             AND NOT EXISTS(SELECT 1 FROM outbox p WHERE p.doc=o.doc AND p.seq<o.seq AND p.state!='acked')
             ORDER BY due,rowid LIMIT 1",
            params![now,f.0],|r|Ok((r.get::<_,[u8;16]>(0)?,r.get::<_,Vec<u8>>(1)?))).optional()?;
        let Some((id, data)) = row else {
            tx.commit()?;
            return Ok(None);
        };
        let batch = cipher.batch(OperationId(Uuid::from_bytes(id)), &data)?;
        tx.execute("UPDATE outbox SET claim=? WHERE op=?", params![f.0, id])?;
        tx.commit()?;
        tracing::info!(name:"outbox.replay",fence=f.0 as u64,op_id=batch.op.0.as_u128());
        Ok(Some(batch))
    }
    pub fn ack(&mut self, f: Fence, op: OperationId, now: i64) -> Result<()> {
        let (tx, _) = self.fenced(f, now)?;
        let doc = claimed(&tx, f, op)?;
        tx.execute(
            "UPDATE outbox SET state='acked',claim=NULL WHERE op=?",
            [op.0.as_bytes()],
        )?;
        tx.execute("INSERT INTO change(doc,kind) VALUES(?,'ack')", [doc])?;
        tx.commit()?;
        tracing::info!(name:"sync.ack",fence=f.0 as u64,op_id=op.0.as_u128());
        Ok(())
    }
    /// Preserve this edit and all later dependent edits as a protected branch.
    pub fn reject(&mut self, f: Fence, op: OperationId, now: i64) -> Result<()> {
        let (tx, _) = self.fenced(f, now)?;
        let doc = claimed(&tx, f, op)?;
        let count = tx.execute(
            "UPDATE outbox SET state='recovery',claim=NULL WHERE doc=? AND state='pending'",
            [doc],
        )?;
        tx.execute("INSERT INTO change(doc,kind) VALUES(?,'recovery')", [doc])?;
        tx.commit()?;
        tracing::warn!(name:"recovery.created",fence=f.0 as u64,pending_count=count as u64);
        Ok(())
    }
    pub fn retry(&mut self, f: Fence, op: OperationId, now: i64) -> Result<i64> {
        let (tx, _) = self.fenced(f, now)?;
        claimed(&tx, f, op)?;
        let attempts = tx.query_row(
            "SELECT attempts FROM outbox WHERE op=?",
            [op.0.as_bytes()],
            |r| r.get::<_, i64>(0),
        )?;
        let due = now.saturating_add(delay(attempts, u32::from_le_bytes(random()?)));
        tx.execute(
            "UPDATE outbox SET claim=NULL,attempts=attempts+1,due=? WHERE op=?",
            params![due, op.0.as_bytes()],
        )?;
        tx.commit()?;
        Ok(due)
    }
    pub fn ingest(&mut self, f: Fence, d: &Delta, now: i64) -> Result<i64> {
        let (tx, cipher) = self.fenced(f, now)?;
        let doc = d.doc.0.as_bytes();
        let cursor = tx
            .query_row(
                "SELECT cursor FROM doc WHERE id=? AND epoch=?",
                params![doc, d.epoch],
                |r| r.get::<_, i64>(0),
            )
            .optional()?
            .ok_or(Error::Conflict)?;
        let label = [b"remote".as_slice(), d.op.0.as_bytes()].concat();
        let bytes = Zeroizing::new(serde_json::to_vec(d).map_err(|_| Error::Storage)?);
        if d.sequence <= cursor {
            let prior = tx
                .query_row(
                    "SELECT delta FROM inbox WHERE doc=? AND seq=? AND op=?",
                    params![doc, d.sequence, d.op.0.as_bytes()],
                    |r| r.get::<_, Vec<u8>>(0),
                )
                .optional()?
                .ok_or(Error::Conflict)?;
            if cipher.open(&label, &prior)?.as_slice() != bytes.as_slice() {
                return Err(Error::Conflict);
            }
            tx.commit()?;
            return Ok(cursor);
        }
        if d.sequence != cursor + 1 {
            return Err(Error::Gap);
        }
        tx.execute(
            "INSERT INTO inbox VALUES(?,?,?,?,?)",
            params![
                doc,
                d.epoch,
                d.sequence,
                d.op.0.as_bytes(),
                cipher.seal(&label, &bytes)?
            ],
        )?;
        tx.execute(
            "UPDATE doc SET cursor=? WHERE id=?",
            params![d.sequence, doc],
        )?;
        tx.execute("INSERT INTO change(doc,kind) VALUES(?,'remote')", [doc])?;
        tx.commit()?;
        Ok(d.sequence)
    }
    pub fn checkpoint(&mut self, f: Fence, now: i64) -> Result<()> {
        let (tx, _) = self.fenced(f, now)?;
        tx.commit()?;
        self.db
            .query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |_| Ok(()))?;
        Ok(())
    }
    pub fn changes_since(&self, seq: i64) -> Result<Vec<(i64, DocumentId)>> {
        let mut query = self
            .db
            .prepare("SELECT seq,doc FROM change WHERE seq>? ORDER BY seq LIMIT 256")?;
        let rows = query.query_map([seq], |r| {
            Ok((r.get(0)?, DocumentId(Uuid::from_bytes(r.get(1)?))))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
    /// Load a retained local version, including recovery edits, without re-enqueueing.
    pub fn load(&self, doc: DocumentId, version: i64, now: i64) -> Result<Batch> {
        self.grant.check(now)?;
        let (id, data) = self.db.query_row(
            "SELECT op,batch FROM outbox WHERE doc=? AND seq=?",
            params![doc.0.as_bytes(), version],
            |r| Ok((r.get::<_, [u8; 16]>(0)?, r.get::<_, Vec<u8>>(1)?)),
        )?;
        let b = self
            .cipher
            .batch(OperationId(Uuid::from_bytes(id)), &data)?;
        if b.doc != doc || b.version.checked_add(1) != Some(version) {
            return Err(Error::Recovery);
        }
        Ok(b)
    }
}
fn claimed(tx: &Transaction<'_>, f: Fence, op: OperationId) -> Result<[u8; 16]> {
    tx.query_row(
        "SELECT doc FROM outbox WHERE op=? AND claim=? AND state='pending'",
        params![op.0.as_bytes(), f.0],
        |r| r.get(0),
    )
    .optional()?
    .ok_or(Error::Stale)
}
fn delay(attempts: i64, entropy: u32) -> i64 {
    let half = (500_i64 << attempts.clamp(0, 9)).min(150000);
    half + i64::from(entropy) % (half + 1)
}
#[test]
fn jitter_is_bounded_even_after_prolonged_failure() {
    assert_eq!(delay(0, 0), 500);
    assert_eq!(delay(1, 0), 1000);
    assert_eq!(delay(1, 999), 1999);
    assert_eq!(delay(i64::MAX, 150000), 300000);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn connection_enforces_wal_and_full_sync() {
        let dir = tempfile::tempdir().unwrap();
        let db = Mirror::open(
            &dir.path().join("mirror"),
            &Scope {
                environment: "test".into(),
                domain: "shared".into(),
                issuer: "test".into(),
                account: Uuid::nil(),
                tenant: Uuid::nil(),
                workspace: Uuid::nil(),
                region: HomeRegion::Eu,
            },
            Zeroizing::new([1; 32]),
            Grant::SharedUntil(1),
            0,
        )
        .unwrap();
        assert_eq!(
            db.db
                .query_row("PRAGMA journal_mode", [], |r| r.get::<_, String>(0))
                .unwrap(),
            "wal"
        );
        assert_eq!(
            db.db
                .query_row("PRAGMA synchronous", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            2
        );
        assert_eq!(
            db.db
                .query_row("PRAGMA foreign_keys", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            1
        );
    }
}
