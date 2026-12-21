//! Native encrypted SQLite WAL offline collaboration journal (`S05-02`).
//!
//! Uses `PRAGMA journal_mode = WAL; PRAGMA synchronous = FULL; PRAGMA foreign_keys = ON;`.
//! Every checkpoint, pending sidecar, outbox entry, remote tail row, and recovery branch
//! is sealed with `maktab_crypto::envelope` (`MKS1`) before entering SQLite, so raw disk
//! files never contain plaintext document content.

use crate::journal::{
    open_journal_blob, seal_journal_blob, CommittedRemoteRow, DurableDocState, JournalCipherKey,
    JournalError, JournalRecordKind, JournalScope, OfflineJournal, OutboxEntry, OutboxState,
    RecoveryBranchRecord,
};
use maktab_crypto::SecureRandom;
use maktab_protocol::collab::{Checkpoint, PeerId};
use maktab_protocol::OperationId;
use rusqlite::{params, Connection, OptionalExtension};
use std::path::Path;
use std::sync::Arc;
use uuid::Uuid;

const SCHEMA_SQL: &str = r#"
PRAGMA journal_mode = WAL;
PRAGMA synchronous = FULL;
PRAGMA foreign_keys = ON;

CREATE TABLE IF NOT EXISTS journal_docs (
    account_id        TEXT NOT NULL,
    region            TEXT NOT NULL,
    doc_id            TEXT NOT NULL,
    epoch             INTEGER NOT NULL,
    committed_lsn     INTEGER NOT NULL,
    peer_id           INTEGER NOT NULL,
    peer_counter      INTEGER NOT NULL,
    max_engine_clock  INTEGER NOT NULL,
    writer_lease      TEXT,
    checkpoint_epoch  INTEGER,
    checkpoint_lsn    INTEGER,
    checkpoint_cipher BLOB,
    pending_cipher    BLOB,
    revoked           INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (account_id, region, doc_id)
);

CREATE TABLE IF NOT EXISTS journal_outbox (
    account_id   TEXT NOT NULL,
    region       TEXT NOT NULL,
    doc_id       TEXT NOT NULL,
    epoch        INTEGER NOT NULL,
    local_seq    INTEGER NOT NULL,
    op_id        TEXT NOT NULL,
    entry_cipher BLOB NOT NULL,
    PRIMARY KEY (account_id, region, doc_id, op_id),
    FOREIGN KEY (account_id, region, doc_id)
        REFERENCES journal_docs (account_id, region, doc_id)
        ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS journal_outbox_order_idx
    ON journal_outbox (account_id, region, doc_id, epoch, local_seq);

CREATE TABLE IF NOT EXISTS journal_remote_tail (
    account_id TEXT NOT NULL,
    region     TEXT NOT NULL,
    doc_id     TEXT NOT NULL,
    lsn        INTEGER NOT NULL,
    epoch      INTEGER NOT NULL,
    row_cipher BLOB NOT NULL,
    PRIMARY KEY (account_id, region, doc_id, lsn),
    FOREIGN KEY (account_id, region, doc_id)
        REFERENCES journal_docs (account_id, region, doc_id)
        ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS journal_recovery_branches (
    account_id    TEXT NOT NULL,
    region        TEXT NOT NULL,
    doc_id        TEXT NOT NULL,
    branch_id     TEXT NOT NULL,
    old_epoch     INTEGER NOT NULL,
    created_at_ms INTEGER NOT NULL,
    branch_cipher BLOB NOT NULL,
    PRIMARY KEY (account_id, region, doc_id, branch_id)
);
"#;

/// Encrypted SQLite WAL implementation of [`OfflineJournal`].
pub struct SqliteJournal {
    conn: Connection,
    cipher_key: JournalCipherKey,
    rng: Arc<dyn SecureRandom>,
    quota_bytes: Option<u64>,
    used_bytes_cache: u64,
}

impl SqliteJournal {
    /// Open or create an encrypted SQLite WAL journal at `path`.
    pub fn open(
        path: impl AsRef<Path>,
        cipher_key: JournalCipherKey,
        rng: Arc<dyn SecureRandom>,
        quota_bytes: Option<u64>,
    ) -> Result<Self, JournalError> {
        let conn = Connection::open(path).map_err(|_| JournalError::IoFailed)?;
        Self::init(conn, cipher_key, rng, quota_bytes)
    }

    /// Open an in-memory SQLite journal (useful for unit tests).
    pub fn open_in_memory(
        cipher_key: JournalCipherKey,
        rng: Arc<dyn SecureRandom>,
        quota_bytes: Option<u64>,
    ) -> Result<Self, JournalError> {
        let conn = Connection::open_in_memory().map_err(|_| JournalError::IoFailed)?;
        Self::init(conn, cipher_key, rng, quota_bytes)
    }

    fn init(
        conn: Connection,
        cipher_key: JournalCipherKey,
        rng: Arc<dyn SecureRandom>,
        quota_bytes: Option<u64>,
    ) -> Result<Self, JournalError> {
        conn.execute_batch(SCHEMA_SQL)
            .map_err(|_| JournalError::IoFailed)?;
        let used = compute_stored_bytes(&conn)?;
        Ok(Self {
            conn,
            cipher_key,
            rng,
            quota_bytes,
            used_bytes_cache: used,
        })
    }

    /// Update the simulated or configured local storage quota in bytes.
    pub fn set_quota_bytes(&mut self, quota: Option<u64>) {
        self.quota_bytes = quota;
    }

    /// Verify that SQLite is operating in WAL mode (`"wal"` for file-backed DBs).
    pub fn journal_mode(&self) -> Result<String, JournalError> {
        self.conn
            .query_row("PRAGMA journal_mode", [], |r| r.get::<_, String>(0))
            .map_err(|_| JournalError::IoFailed)
    }

    fn check_quota(&self, adding_bytes: usize) -> Result<(), JournalError> {
        if let Some(limit) = self.quota_bytes {
            if self.used_bytes_cache.saturating_add(adding_bytes as u64) > limit {
                return Err(JournalError::QuotaExhausted);
            }
        }
        Ok(())
    }

    fn refresh_used_bytes(&mut self) -> Result<(), JournalError> {
        self.used_bytes_cache = compute_stored_bytes(&self.conn)?;
        Ok(())
    }

    fn check_not_revoked(
        tx: &rusqlite::Transaction<'_>,
        scope: JournalScope,
    ) -> Result<(), JournalError> {
        let revoked: Option<i64> = tx
            .query_row(
                "SELECT revoked FROM journal_docs \
                  WHERE account_id = ?1 AND region = ?2 AND doc_id = ?3",
                params![
                    scope.account_id.0.to_string(),
                    scope.region.as_str(),
                    scope.doc_id.0.to_string()
                ],
                |r| r.get(0),
            )
            .optional()
            .map_err(|_| JournalError::IoFailed)?;
        if revoked == Some(1) {
            return Err(JournalError::Revoked);
        }
        Ok(())
    }
}

fn compute_stored_bytes(conn: &Connection) -> Result<u64, JournalError> {
    let docs: i64 = conn
        .query_row(
            "SELECT coalesce(sum(coalesce(length(checkpoint_cipher), 0) + coalesce(length(pending_cipher), 0)), 0) FROM journal_docs",
            [],
            |r| r.get(0),
        )
        .map_err(|_| JournalError::IoFailed)?;
    let outbox: i64 = conn
        .query_row(
            "SELECT coalesce(sum(length(entry_cipher)), 0) FROM journal_outbox",
            [],
            |r| r.get(0),
        )
        .map_err(|_| JournalError::IoFailed)?;
    let remote: i64 = conn
        .query_row(
            "SELECT coalesce(sum(length(row_cipher)), 0) FROM journal_remote_tail",
            [],
            |r| r.get(0),
        )
        .map_err(|_| JournalError::IoFailed)?;
    let branches: i64 = conn
        .query_row(
            "SELECT coalesce(sum(length(branch_cipher)), 0) FROM journal_recovery_branches",
            [],
            |r| r.get(0),
        )
        .map_err(|_| JournalError::IoFailed)?;
    Ok((docs.max(0) + outbox.max(0) + remote.max(0) + branches.max(0)) as u64)
}

impl OfflineJournal for SqliteJournal {
    fn load_doc(&self, scope: JournalScope) -> Result<Option<DurableDocState>, JournalError> {
        let acc = scope.account_id.0.to_string();
        let reg = scope.region.as_str();
        let doc = scope.doc_id.0.to_string();

        let row = self
            .conn
            .query_row(
                "SELECT epoch, committed_lsn, peer_id, peer_counter, max_engine_clock, \
                        writer_lease, checkpoint_epoch, checkpoint_lsn, checkpoint_cipher, \
                        pending_cipher, revoked \
                   FROM journal_docs \
                  WHERE account_id = ?1 AND region = ?2 AND doc_id = ?3",
                params![acc, reg, doc],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, i64>(2)?,
                        r.get::<_, i64>(3)?,
                        r.get::<_, i64>(4)?,
                        r.get::<_, Option<String>>(5)?,
                        r.get::<_, Option<i64>>(6)?,
                        r.get::<_, Option<i64>>(7)?,
                        r.get::<_, Option<Vec<u8>>>(8)?,
                        r.get::<_, Option<Vec<u8>>>(9)?,
                        r.get::<_, i64>(10)?,
                    ))
                },
            )
            .optional()
            .map_err(|_| JournalError::IoFailed)?;

        let Some((
            epoch_i,
            lsn_i,
            peer_i,
            counter_i,
            clock_i,
            lease_s,
            cp_epoch_i,
            cp_lsn_i,
            cp_cipher,
            pend_cipher,
            revoked_i,
        )) = row
        else {
            return Ok(None);
        };

        let revoked = revoked_i != 0;
        let writer_lease = match lease_s {
            Some(s) => Some(Uuid::parse_str(&s).map_err(|_| JournalError::CorruptStorage)?),
            None => None,
        };

        let committed_checkpoint = match cp_cipher {
            Some(sealed) => {
                let cp_epoch = cp_epoch_i.unwrap_or(epoch_i) as u32;
                let cp_lsn = cp_lsn_i.unwrap_or(0).max(0) as u64;
                let plain = open_journal_blob(
                    &self.cipher_key,
                    scope,
                    cp_epoch,
                    JournalRecordKind::CommittedCheckpoint,
                    cp_lsn,
                    &sealed,
                )?;
                let mut cp: Checkpoint =
                    serde_json::from_slice(&plain).map_err(|_| JournalError::CorruptStorage)?;
                if let Some(p_sealed) = pend_cipher {
                    let p_plain = open_journal_blob(
                        &self.cipher_key,
                        scope,
                        cp_epoch,
                        JournalRecordKind::PendingSidecar,
                        cp_lsn,
                        &p_sealed,
                    )?;
                    cp.pending = Some(p_plain);
                } else {
                    cp.pending = None;
                }
                Some(cp)
            }
            None => None,
        };

        let mut stmt_remote = self
            .conn
            .prepare(
                "SELECT lsn, epoch, row_cipher FROM journal_remote_tail \
                  WHERE account_id = ?1 AND region = ?2 AND doc_id = ?3 \
                  ORDER BY lsn ASC",
            )
            .map_err(|_| JournalError::IoFailed)?;
        let remote_rows = stmt_remote
            .query_map(params![acc, reg, doc], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, Vec<u8>>(2)?,
                ))
            })
            .map_err(|_| JournalError::IoFailed)?;
        let mut remote_tail = Vec::new();
        for item in remote_rows {
            let (r_lsn, r_epoch, cipher) = item.map_err(|_| JournalError::IoFailed)?;
            let plain = open_journal_blob(
                &self.cipher_key,
                scope,
                r_epoch as u32,
                JournalRecordKind::RemoteTail,
                r_lsn.max(0) as u64,
                &cipher,
            )?;
            let decoded: CommittedRemoteRow =
                serde_json::from_slice(&plain).map_err(|_| JournalError::CorruptStorage)?;
            remote_tail.push(decoded);
        }

        let mut stmt_outbox = self
            .conn
            .prepare(
                "SELECT epoch, local_seq, entry_cipher FROM journal_outbox \
                  WHERE account_id = ?1 AND region = ?2 AND doc_id = ?3 \
                  ORDER BY epoch ASC, local_seq ASC",
            )
            .map_err(|_| JournalError::IoFailed)?;
        let outbox_rows = stmt_outbox
            .query_map(params![acc, reg, doc], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, Vec<u8>>(2)?,
                ))
            })
            .map_err(|_| JournalError::IoFailed)?;
        let mut outbox = Vec::new();
        for item in outbox_rows {
            let (o_epoch, o_seq, cipher) = item.map_err(|_| JournalError::IoFailed)?;
            let plain = open_journal_blob(
                &self.cipher_key,
                scope,
                o_epoch as u32,
                JournalRecordKind::OutboxEntry,
                o_seq.max(0) as u64,
                &cipher,
            )?;
            let entry: OutboxEntry =
                serde_json::from_slice(&plain).map_err(|_| JournalError::CorruptStorage)?;
            outbox.push(entry);
        }

        Ok(Some(DurableDocState {
            scope,
            epoch: epoch_i.max(0) as u32,
            committed_lsn: lsn_i.max(0) as u64,
            peer: PeerId(peer_i.max(0) as u64),
            peer_counter: counter_i.max(0) as u64,
            max_engine_clock: clock_i.max(0) as u64,
            writer_lease,
            committed_checkpoint,
            remote_tail,
            outbox,
            revoked,
        }))
    }

    fn save_doc_meta(
        &mut self,
        scope: JournalScope,
        epoch: u32,
        committed_lsn: u64,
        peer: PeerId,
        peer_counter: u64,
        max_engine_clock: u64,
    ) -> Result<(), JournalError> {
        let tx = self
            .conn
            .transaction()
            .map_err(|_| JournalError::IoFailed)?;
        Self::check_not_revoked(&tx, scope)?;
        tx.execute(
            "INSERT INTO journal_docs \
                (account_id, region, doc_id, epoch, committed_lsn, peer_id, peer_counter, max_engine_clock) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8) \
             ON CONFLICT (account_id, region, doc_id) DO UPDATE SET \
                epoch = excluded.epoch, \
                committed_lsn = excluded.committed_lsn, \
                peer_id = excluded.peer_id, \
                peer_counter = excluded.peer_counter, \
                max_engine_clock = excluded.max_engine_clock",
            params![
                scope.account_id.0.to_string(),
                scope.region.as_str(),
                scope.doc_id.0.to_string(),
                i64::from(epoch),
                committed_lsn as i64,
                peer.0 as i64,
                peer_counter as i64,
                max_engine_clock as i64,
            ],
        )
        .map_err(|_| JournalError::IoFailed)?;
        tx.commit().map_err(|_| JournalError::IoFailed)
    }

    fn acquire_writer_lease(
        &mut self,
        scope: JournalScope,
        lease_id: Uuid,
    ) -> Result<(), JournalError> {
        let tx = self
            .conn
            .transaction()
            .map_err(|_| JournalError::IoFailed)?;
        Self::check_not_revoked(&tx, scope)?;
        let existing: Option<Option<String>> = tx
            .query_row(
                "SELECT writer_lease FROM journal_docs \
                  WHERE account_id = ?1 AND region = ?2 AND doc_id = ?3",
                params![
                    scope.account_id.0.to_string(),
                    scope.region.as_str(),
                    scope.doc_id.0.to_string()
                ],
                |r| r.get(0),
            )
            .optional()
            .map_err(|_| JournalError::IoFailed)?;
        match existing {
            Some(Some(cur)) if cur != lease_id.to_string() => {
                return Err(JournalError::LeaseConflict);
            }
            Some(_) => {
                tx.execute(
                    "UPDATE journal_docs SET writer_lease = ?4 \
                      WHERE account_id = ?1 AND region = ?2 AND doc_id = ?3",
                    params![
                        scope.account_id.0.to_string(),
                        scope.region.as_str(),
                        scope.doc_id.0.to_string(),
                        lease_id.to_string()
                    ],
                )
                .map_err(|_| JournalError::IoFailed)?;
            }
            None => {
                tx.execute(
                    "INSERT INTO journal_docs \
                        (account_id, region, doc_id, epoch, committed_lsn, peer_id, \
                         peer_counter, max_engine_clock, writer_lease) \
                     VALUES (?1, ?2, ?3, 1, 0, 2, 0, 0, ?4)",
                    params![
                        scope.account_id.0.to_string(),
                        scope.region.as_str(),
                        scope.doc_id.0.to_string(),
                        lease_id.to_string()
                    ],
                )
                .map_err(|_| JournalError::IoFailed)?;
            }
        }
        tx.commit().map_err(|_| JournalError::IoFailed)
    }

    fn release_writer_lease(
        &mut self,
        scope: JournalScope,
        lease_id: Uuid,
    ) -> Result<(), JournalError> {
        self.conn
            .execute(
                "UPDATE journal_docs SET writer_lease = NULL \
                  WHERE account_id = ?1 AND region = ?2 AND doc_id = ?3 AND writer_lease = ?4",
                params![
                    scope.account_id.0.to_string(),
                    scope.region.as_str(),
                    scope.doc_id.0.to_string(),
                    lease_id.to_string()
                ],
            )
            .map_err(|_| JournalError::IoFailed)?;
        Ok(())
    }

    fn append_outbox_atomic(
        &mut self,
        scope: JournalScope,
        entry: &OutboxEntry,
        peer_counter: u64,
        max_engine_clock: u64,
    ) -> Result<(), JournalError> {
        let plain = serde_json::to_vec(entry).map_err(|_| JournalError::CryptoFailed)?;
        let sealed = seal_journal_blob(
            &self.cipher_key,
            self.rng.as_ref(),
            scope,
            entry.epoch,
            JournalRecordKind::OutboxEntry,
            entry.local_seq,
            &plain,
        )?;
        self.check_quota(sealed.len())?;

        let tx = self
            .conn
            .transaction()
            .map_err(|_| JournalError::IoFailed)?;
        Self::check_not_revoked(&tx, scope)?;
        tx.execute(
            "INSERT INTO journal_docs \
                (account_id, region, doc_id, epoch, committed_lsn, peer_id, peer_counter, max_engine_clock) \
             VALUES (?1, ?2, ?3, ?4, 0, ?5, ?6, ?7) \
             ON CONFLICT (account_id, region, doc_id) DO UPDATE SET \
                peer_id = excluded.peer_id, \
                peer_counter = max(journal_docs.peer_counter, excluded.peer_counter), \
                max_engine_clock = max(journal_docs.max_engine_clock, excluded.max_engine_clock)",
            params![
                scope.account_id.0.to_string(),
                scope.region.as_str(),
                scope.doc_id.0.to_string(),
                i64::from(entry.epoch),
                entry.peer.0 as i64,
                peer_counter as i64,
                max_engine_clock as i64,
            ],
        )
        .map_err(|_| JournalError::IoFailed)?;
        tx.execute(
            "INSERT INTO journal_outbox \
                (account_id, region, doc_id, epoch, local_seq, op_id, entry_cipher) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                scope.account_id.0.to_string(),
                scope.region.as_str(),
                scope.doc_id.0.to_string(),
                i64::from(entry.epoch),
                entry.local_seq as i64,
                entry.op_id.0.to_string(),
                sealed,
            ],
        )
        .map_err(|_| JournalError::IoFailed)?;
        tx.commit().map_err(|_| JournalError::IoFailed)?;
        self.refresh_used_bytes()
    }

    fn update_outbox_state(
        &mut self,
        scope: JournalScope,
        op_id: OperationId,
        state: OutboxState,
    ) -> Result<(), JournalError> {
        let tx = self
            .conn
            .transaction()
            .map_err(|_| JournalError::IoFailed)?;
        Self::check_not_revoked(&tx, scope)?;
        let row: Option<(i64, i64, Vec<u8>)> = tx
            .query_row(
                "SELECT epoch, local_seq, entry_cipher FROM journal_outbox \
                  WHERE account_id = ?1 AND region = ?2 AND doc_id = ?3 AND op_id = ?4",
                params![
                    scope.account_id.0.to_string(),
                    scope.region.as_str(),
                    scope.doc_id.0.to_string(),
                    op_id.0.to_string()
                ],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(|_| JournalError::IoFailed)?;
        let Some((o_epoch, o_seq, cipher)) = row else {
            return Ok(());
        };
        let plain = open_journal_blob(
            &self.cipher_key,
            scope,
            o_epoch as u32,
            JournalRecordKind::OutboxEntry,
            o_seq.max(0) as u64,
            &cipher,
        )?;
        let mut entry: OutboxEntry =
            serde_json::from_slice(&plain).map_err(|_| JournalError::CorruptStorage)?;
        entry.state = state;
        let updated_plain = serde_json::to_vec(&entry).map_err(|_| JournalError::CryptoFailed)?;
        let updated_cipher = seal_journal_blob(
            &self.cipher_key,
            self.rng.as_ref(),
            scope,
            entry.epoch,
            JournalRecordKind::OutboxEntry,
            entry.local_seq,
            &updated_plain,
        )?;
        tx.execute(
            "UPDATE journal_outbox SET entry_cipher = ?5 \
              WHERE account_id = ?1 AND region = ?2 AND doc_id = ?3 AND op_id = ?4",
            params![
                scope.account_id.0.to_string(),
                scope.region.as_str(),
                scope.doc_id.0.to_string(),
                op_id.0.to_string(),
                updated_cipher,
            ],
        )
        .map_err(|_| JournalError::IoFailed)?;
        tx.commit().map_err(|_| JournalError::IoFailed)?;
        self.refresh_used_bytes()
    }

    fn prune_outbox_entry(
        &mut self,
        scope: JournalScope,
        op_id: OperationId,
    ) -> Result<(), JournalError> {
        self.conn
            .execute(
                "DELETE FROM journal_outbox \
                  WHERE account_id = ?1 AND region = ?2 AND doc_id = ?3 AND op_id = ?4",
                params![
                    scope.account_id.0.to_string(),
                    scope.region.as_str(),
                    scope.doc_id.0.to_string(),
                    op_id.0.to_string()
                ],
            )
            .map_err(|_| JournalError::IoFailed)?;
        self.refresh_used_bytes()
    }

    fn append_committed_remote_atomic(
        &mut self,
        scope: JournalScope,
        row: &CommittedRemoteRow,
    ) -> Result<(), JournalError> {
        let plain = serde_json::to_vec(row).map_err(|_| JournalError::CryptoFailed)?;
        let sealed = seal_journal_blob(
            &self.cipher_key,
            self.rng.as_ref(),
            scope,
            row.epoch,
            JournalRecordKind::RemoteTail,
            row.lsn,
            &plain,
        )?;
        self.check_quota(sealed.len())?;

        let tx = self
            .conn
            .transaction()
            .map_err(|_| JournalError::IoFailed)?;
        Self::check_not_revoked(&tx, scope)?;
        let cur_lsn: i64 = tx
            .query_row(
                "SELECT committed_lsn FROM journal_docs \
                  WHERE account_id = ?1 AND region = ?2 AND doc_id = ?3",
                params![
                    scope.account_id.0.to_string(),
                    scope.region.as_str(),
                    scope.doc_id.0.to_string()
                ],
                |r| r.get(0),
            )
            .optional()
            .map_err(|_| JournalError::IoFailed)?
            .unwrap_or(0);
        let cur = cur_lsn.max(0) as u64;
        if row.lsn <= cur {
            // Already applied contiguous LSN: idempotent no-op.
            return Ok(());
        }
        if row.lsn != cur + 1 {
            // Never skip gaps in the committed mirror!
            return Err(JournalError::CorruptStorage);
        }

        tx.execute(
            "INSERT INTO journal_docs \
                (account_id, region, doc_id, epoch, committed_lsn, peer_id, peer_counter, max_engine_clock) \
             VALUES (?1, ?2, ?3, ?4, ?5, 2, 0, 0) \
             ON CONFLICT (account_id, region, doc_id) DO UPDATE SET \
                committed_lsn = excluded.committed_lsn, \
                epoch = excluded.epoch",
            params![
                scope.account_id.0.to_string(),
                scope.region.as_str(),
                scope.doc_id.0.to_string(),
                i64::from(row.epoch),
                row.lsn as i64,
            ],
        )
        .map_err(|_| JournalError::IoFailed)?;
        tx.execute(
            "INSERT INTO journal_remote_tail \
                (account_id, region, doc_id, lsn, epoch, row_cipher) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                scope.account_id.0.to_string(),
                scope.region.as_str(),
                scope.doc_id.0.to_string(),
                row.lsn as i64,
                i64::from(row.epoch),
                sealed,
            ],
        )
        .map_err(|_| JournalError::IoFailed)?;
        tx.commit().map_err(|_| JournalError::IoFailed)?;
        self.refresh_used_bytes()
    }

    fn save_committed_checkpoint_atomic(
        &mut self,
        scope: JournalScope,
        at_lsn: u64,
        cp: &Checkpoint,
    ) -> Result<(), JournalError> {
        let mut base_cp = cp.clone();
        base_cp.pending = None;
        let cp_plain = serde_json::to_vec(&base_cp).map_err(|_| JournalError::CryptoFailed)?;
        let cp_sealed = seal_journal_blob(
            &self.cipher_key,
            self.rng.as_ref(),
            scope,
            cp.at.epoch,
            JournalRecordKind::CommittedCheckpoint,
            at_lsn,
            &cp_plain,
        )?;
        let pend_sealed = match &cp.pending {
            Some(p_bytes) => Some(seal_journal_blob(
                &self.cipher_key,
                self.rng.as_ref(),
                scope,
                cp.at.epoch,
                JournalRecordKind::PendingSidecar,
                at_lsn,
                p_bytes,
            )?),
            None => None,
        };
        let add_len = cp_sealed.len() + pend_sealed.as_ref().map_or(0, Vec::len);
        self.check_quota(add_len)?;

        let tx = self
            .conn
            .transaction()
            .map_err(|_| JournalError::IoFailed)?;
        Self::check_not_revoked(&tx, scope)?;
        // Atomic install: replaces checkpoint AND clears older pending_cipher when `None`.
        tx.execute(
            "INSERT INTO journal_docs \
                (account_id, region, doc_id, epoch, committed_lsn, peer_id, peer_counter, \
                 max_engine_clock, checkpoint_epoch, checkpoint_lsn, checkpoint_cipher, pending_cipher) \
             VALUES (?1, ?2, ?3, ?4, ?5, 2, 0, 0, ?4, ?5, ?6, ?7) \
             ON CONFLICT (account_id, region, doc_id) DO UPDATE SET \
                epoch = excluded.epoch, \
                committed_lsn = max(journal_docs.committed_lsn, excluded.committed_lsn), \
                checkpoint_epoch = excluded.checkpoint_epoch, \
                checkpoint_lsn = excluded.checkpoint_lsn, \
                checkpoint_cipher = excluded.checkpoint_cipher, \
                pending_cipher = excluded.pending_cipher",
            params![
                scope.account_id.0.to_string(),
                scope.region.as_str(),
                scope.doc_id.0.to_string(),
                i64::from(cp.at.epoch),
                at_lsn as i64,
                cp_sealed,
                pend_sealed,
            ],
        )
        .map_err(|_| JournalError::IoFailed)?;
        tx.execute(
            "DELETE FROM journal_remote_tail \
              WHERE account_id = ?1 AND region = ?2 AND doc_id = ?3 AND lsn <= ?4",
            params![
                scope.account_id.0.to_string(),
                scope.region.as_str(),
                scope.doc_id.0.to_string(),
                at_lsn as i64,
            ],
        )
        .map_err(|_| JournalError::IoFailed)?;
        tx.commit().map_err(|_| JournalError::IoFailed)?;
        self.refresh_used_bytes()
    }

    fn save_recovery_branch(
        &mut self,
        scope: JournalScope,
        branch: &RecoveryBranchRecord,
    ) -> Result<(), JournalError> {
        let plain = serde_json::to_vec(branch).map_err(|_| JournalError::CryptoFailed)?;
        let sealed = seal_journal_blob(
            &self.cipher_key,
            self.rng.as_ref(),
            scope,
            branch.old_epoch,
            JournalRecordKind::RecoveryBranch,
            branch.created_at_ms,
            &plain,
        )?;
        self.check_quota(sealed.len())?;

        let tx = self
            .conn
            .transaction()
            .map_err(|_| JournalError::IoFailed)?;
        Self::check_not_revoked(&tx, scope)?;
        tx.execute(
            "INSERT OR REPLACE INTO journal_recovery_branches \
                (account_id, region, doc_id, branch_id, old_epoch, created_at_ms, branch_cipher) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                scope.account_id.0.to_string(),
                scope.region.as_str(),
                scope.doc_id.0.to_string(),
                branch.branch_id.to_string(),
                i64::from(branch.old_epoch),
                branch.created_at_ms as i64,
                sealed,
            ],
        )
        .map_err(|_| JournalError::IoFailed)?;
        tx.commit().map_err(|_| JournalError::IoFailed)?;
        self.refresh_used_bytes()
    }

    fn load_recovery_branches(
        &self,
        scope: JournalScope,
    ) -> Result<Vec<RecoveryBranchRecord>, JournalError> {
        let acc = scope.account_id.0.to_string();
        let reg = scope.region.as_str();
        let doc = scope.doc_id.0.to_string();
        let mut stmt = self
            .conn
            .prepare(
                "SELECT old_epoch, created_at_ms, branch_cipher FROM journal_recovery_branches \
                  WHERE account_id = ?1 AND region = ?2 AND doc_id = ?3 \
                  ORDER BY created_at_ms ASC",
            )
            .map_err(|_| JournalError::IoFailed)?;
        let rows = stmt
            .query_map(params![acc, reg, doc], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, Vec<u8>>(2)?,
                ))
            })
            .map_err(|_| JournalError::IoFailed)?;
        let mut out = Vec::new();
        for item in rows {
            let (old_epoch, created_ms, cipher) = item.map_err(|_| JournalError::IoFailed)?;
            let plain = open_journal_blob(
                &self.cipher_key,
                scope,
                old_epoch as u32,
                JournalRecordKind::RecoveryBranch,
                created_ms.max(0) as u64,
                &cipher,
            )?;
            let rec: RecoveryBranchRecord =
                serde_json::from_slice(&plain).map_err(|_| JournalError::CorruptStorage)?;
            out.push(rec);
        }
        Ok(out)
    }

    fn revoke_document(
        &mut self,
        scope: JournalScope,
        purge_cached_data: bool,
    ) -> Result<(), JournalError> {
        let tx = self
            .conn
            .transaction()
            .map_err(|_| JournalError::IoFailed)?;
        let acc = scope.account_id.0.to_string();
        let reg = scope.region.as_str();
        let doc = scope.doc_id.0.to_string();
        if purge_cached_data {
            tx.execute(
                "DELETE FROM journal_outbox WHERE account_id = ?1 AND region = ?2 AND doc_id = ?3",
                params![acc, reg, doc],
            )
            .map_err(|_| JournalError::IoFailed)?;
            tx.execute(
                "DELETE FROM journal_remote_tail WHERE account_id = ?1 AND region = ?2 AND doc_id = ?3",
                params![acc, reg, doc],
            )
            .map_err(|_| JournalError::IoFailed)?;
            tx.execute(
                "DELETE FROM journal_recovery_branches WHERE account_id = ?1 AND region = ?2 AND doc_id = ?3",
                params![acc, reg, doc],
            )
            .map_err(|_| JournalError::IoFailed)?;
            tx.execute(
                "UPDATE journal_docs \
                    SET revoked = 1, writer_lease = NULL, checkpoint_cipher = NULL, pending_cipher = NULL \
                  WHERE account_id = ?1 AND region = ?2 AND doc_id = ?3",
                params![acc, reg, doc],
            )
            .map_err(|_| JournalError::IoFailed)?;
        } else {
            tx.execute(
                "UPDATE journal_docs SET revoked = 1, writer_lease = NULL \
                  WHERE account_id = ?1 AND region = ?2 AND doc_id = ?3",
                params![acc, reg, doc],
            )
            .map_err(|_| JournalError::IoFailed)?;
        }
        tx.commit().map_err(|_| JournalError::IoFailed)?;
        self.refresh_used_bytes()
    }
}
