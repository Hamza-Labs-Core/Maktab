//! Native encrypted SQLite WAL offline collaboration journal (`S05-02`).
//!
//! Uses `PRAGMA journal_mode = WAL; PRAGMA synchronous = FULL; PRAGMA foreign_keys = ON;`.
//! Every checkpoint, pending sidecar, outbox entry, remote tail row, and recovery branch
//! is sealed with `maktab_crypto::envelope` (`MKS1`) before entering SQLite, so raw disk
//! files never contain plaintext document content.
//!
//! Cross-process writer coordination combines:
//! - An OS-level exclusive lock on `<db_path>.writer.lock` (`std::fs::File::try_lock`),
//!   which the kernel releases immediately on abnormal process exit (`SIGKILL` / abort).
//! - A monotonic `lease_fence` and expiring `lease_until_ms` in `journal_docs`, verified
//!   inside every `BEGIN IMMEDIATE` write transaction so stale writers can never commit.

use crate::journal::{
    open_journal_blob, seal_journal_blob, CommittedRemoteRow, DurableDocState, JournalCipherKey,
    JournalError, JournalRecordKind, JournalScope, OfflineJournal, OutboxEntry, OutboxState,
    RecoveryBranchRecord, JOURNAL_WRITER_LEASE_TTL_MS,
};
use maktab_crypto::SecureRandom;
use maktab_protocol::collab::{Checkpoint, PeerId};
use maktab_protocol::OperationId;
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

const SCHEMA_SQL: &str = r#"
PRAGMA journal_mode = WAL;
PRAGMA synchronous = FULL;
PRAGMA foreign_keys = ON;
PRAGMA busy_timeout = 5000;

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
    lease_fence       INTEGER NOT NULL DEFAULT 0,
    lease_until_ms    INTEGER,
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

CREATE TABLE IF NOT EXISTS journal_recovery_reapplies (
    account_id   TEXT NOT NULL,
    region       TEXT NOT NULL,
    doc_id       TEXT NOT NULL,
    branch_id    TEXT NOT NULL,
    intent_index INTEGER NOT NULL,
    op_id        TEXT NOT NULL,
    PRIMARY KEY (account_id, region, doc_id, branch_id, intent_index),
    FOREIGN KEY (account_id, region, doc_id)
        REFERENCES journal_docs (account_id, region, doc_id)
        ON DELETE CASCADE
);
"#;

/// Fault injection points inside [`SqliteJournal::commit_epoch_reset_atomic`] for testing
/// crash/error recovery at every write boundary.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SqliteResetFault {
    BeforeBranchInsert,
    BeforeDocUpdate,
    BeforeOutboxPrune,
    BeforeCommit,
}

fn map_sqlite_err(err: rusqlite::Error) -> JournalError {
    if let rusqlite::Error::SqliteFailure(sqlite_err, _) = &err {
        if sqlite_err.code == rusqlite::ErrorCode::DiskFull {
            return JournalError::QuotaExhausted;
        }
    }
    JournalError::IoFailed
}

fn wall_now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(1_000)
}

/// Encrypted SQLite WAL implementation of [`OfflineJournal`].
pub struct SqliteJournal {
    conn: Connection,
    lock_path: Option<PathBuf>,
    os_lock: Option<File>,
    active_leases: BTreeMap<JournalScope, (Uuid, u64)>,
    clock_override_ms: Option<u64>,
    cipher_key: JournalCipherKey,
    rng: Arc<dyn SecureRandom>,
    quota_bytes: Option<u64>,
    used_bytes_cache: u64,
    /// Test fault hook: fail the next `commit_epoch_reset_atomic` at the chosen stage.
    pub fail_reset_stage: Option<SqliteResetFault>,
    /// Test fault hook: fail the post-commit used-bytes cache refresh (must NOT roll back
    /// an already-committed operation).
    pub fail_next_size_refresh: bool,
}

impl SqliteJournal {
    /// Open or create an encrypted SQLite WAL journal at `path`.
    pub fn open(
        path: impl AsRef<Path>,
        cipher_key: JournalCipherKey,
        rng: Arc<dyn SecureRandom>,
        quota_bytes: Option<u64>,
    ) -> Result<Self, JournalError> {
        let path_ref = path.as_ref();
        let conn = Connection::open(path_ref).map_err(map_sqlite_err)?;
        let mut lock_os = path_ref.as_os_str().to_os_string();
        lock_os.push(".writer.lock");
        Self::init(
            conn,
            Some(PathBuf::from(lock_os)),
            cipher_key,
            rng,
            quota_bytes,
        )
    }

    /// Open an in-memory SQLite journal (useful for unit tests).
    pub fn open_in_memory(
        cipher_key: JournalCipherKey,
        rng: Arc<dyn SecureRandom>,
        quota_bytes: Option<u64>,
    ) -> Result<Self, JournalError> {
        let conn = Connection::open_in_memory().map_err(map_sqlite_err)?;
        Self::init(conn, None, cipher_key, rng, quota_bytes)
    }

    fn init(
        conn: Connection,
        lock_path: Option<PathBuf>,
        cipher_key: JournalCipherKey,
        rng: Arc<dyn SecureRandom>,
        quota_bytes: Option<u64>,
    ) -> Result<Self, JournalError> {
        conn.execute_batch(SCHEMA_SQL).map_err(map_sqlite_err)?;
        let used = compute_stored_bytes(&conn)?;
        Ok(Self {
            conn,
            lock_path,
            os_lock: None,
            active_leases: BTreeMap::new(),
            clock_override_ms: None,
            cipher_key,
            rng,
            quota_bytes,
            used_bytes_cache: used,
            fail_reset_stage: None,
            fail_next_size_refresh: false,
        })
    }

    /// Update the simulated or configured local storage quota in bytes.
    pub fn set_quota_bytes(&mut self, quota: Option<u64>) {
        self.quota_bytes = quota;
    }

    /// Configure a deterministic clock for lease-expiry unit tests.
    pub fn set_clock_ms(&mut self, now_ms: u64) {
        self.clock_override_ms = Some(now_ms);
    }

    /// Configure SQLite `PRAGMA max_page_count` to exercise real `SQLITE_FULL` handling.
    pub fn set_max_page_count(&mut self, max_pages: u32) -> Result<u32, JournalError> {
        self.conn
            .query_row(&format!("PRAGMA max_page_count = {max_pages}"), [], |r| {
                r.get::<_, u32>(0)
            })
            .map_err(map_sqlite_err)
    }

    /// Verify that SQLite is operating in WAL mode (`"wal"` for file-backed DBs).
    pub fn journal_mode(&self) -> Result<String, JournalError> {
        self.conn
            .query_row("PRAGMA journal_mode", [], |r| r.get::<_, String>(0))
            .map_err(map_sqlite_err)
    }

    /// Current active fencing generation held by this handle for `scope`, if any.
    pub fn active_lease_fence(&self, scope: JournalScope) -> Option<u64> {
        self.active_leases.get(&scope).map(|(_, fence)| *fence)
    }

    /// Renew an active expiring writer lease and verify our fencing generation is still live.
    pub fn renew_writer_lease(
        &mut self,
        scope: JournalScope,
        lease_id: Uuid,
    ) -> Result<u64, JournalError> {
        let now = self.now_ms();
        let expected_fence = match self.active_leases.get(&scope) {
            Some((id, fence)) if *id == lease_id => *fence,
            _ => return Err(JournalError::LeaseConflict),
        };
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sqlite_err)?;
        Self::check_not_revoked(&tx, scope)?;
        let updated = tx
            .execute(
                "UPDATE journal_docs \
                    SET lease_until_ms = ?6 \
                  WHERE account_id = ?1 AND region = ?2 AND doc_id = ?3 \
                    AND writer_lease = ?4 AND lease_fence = ?5",
                params![
                    scope.account_id.0.to_string(),
                    scope.region.as_str(),
                    scope.doc_id.0.to_string(),
                    lease_id.to_string(),
                    expected_fence as i64,
                    now.saturating_add(JOURNAL_WRITER_LEASE_TTL_MS) as i64,
                ],
            )
            .map_err(map_sqlite_err)?;
        if updated != 1 {
            return Err(JournalError::LeaseConflict);
        }
        tx.commit().map_err(map_sqlite_err)?;
        Ok(expected_fence)
    }

    fn now_ms(&self) -> u64 {
        self.clock_override_ms.unwrap_or_else(wall_now_ms)
    }

    fn acquire_os_lock(&mut self) -> Result<bool, JournalError> {
        let Some(ref path) = self.lock_path else {
            return Ok(false);
        };
        if self.os_lock.is_some() {
            return Ok(true);
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)
            .map_err(|_| JournalError::IoFailed)?;
        match file.try_lock() {
            Ok(()) => {
                self.os_lock = Some(file);
                Ok(true)
            }
            Err(std::fs::TryLockError::WouldBlock) => Err(JournalError::LeaseConflict),
            Err(std::fs::TryLockError::Error(_)) => Err(JournalError::IoFailed),
        }
    }

    fn check_quota(&self, adding_bytes: usize) -> Result<(), JournalError> {
        if let Some(limit) = self.quota_bytes {
            if self.used_bytes_cache.saturating_add(adding_bytes as u64) > limit {
                return Err(JournalError::QuotaExhausted);
            }
        }
        Ok(())
    }

    /// Best-effort post-commit cache refresh. Because the SQLite transaction has ALREADY
    /// committed durably, a refresh error MUST NEVER fail the operation or roll back client
    /// counters.
    fn refresh_used_bytes_best_effort(&mut self, added_estimate: usize) {
        if self.fail_next_size_refresh {
            self.fail_next_size_refresh = false;
            self.used_bytes_cache = self.used_bytes_cache.saturating_add(added_estimate as u64);
            return;
        }
        if let Ok(used) = compute_stored_bytes(&self.conn) {
            self.used_bytes_cache = used;
        } else {
            self.used_bytes_cache = self.used_bytes_cache.saturating_add(added_estimate as u64);
        }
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
            .map_err(map_sqlite_err)?;
        if revoked == Some(1) {
            return Err(JournalError::Revoked);
        }
        Ok(())
    }

    /// Verify inside a `BEGIN IMMEDIATE` transaction that no newer fenced writer has taken
    /// over `scope`. Takes `&active_leases` directly to avoid overlapping borrows with `tx`.
    fn verify_lease_fenced(
        active_leases: &BTreeMap<JournalScope, (Uuid, u64)>,
        tx: &rusqlite::Transaction<'_>,
        scope: JournalScope,
    ) -> Result<(), JournalError> {
        let row: Option<(Option<String>, i64)> = tx
            .query_row(
                "SELECT writer_lease, lease_fence FROM journal_docs \
                  WHERE account_id = ?1 AND region = ?2 AND doc_id = ?3",
                params![
                    scope.account_id.0.to_string(),
                    scope.region.as_str(),
                    scope.doc_id.0.to_string()
                ],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(map_sqlite_err)?;
        match (row, active_leases.get(&scope)) {
            (Some((Some(db_lease), db_fence)), Some((my_lease, my_fence))) => {
                if db_lease != my_lease.to_string() || db_fence.max(0) as u64 != *my_fence {
                    return Err(JournalError::LeaseConflict);
                }
            }
            (Some((Some(_), _)), None) => {
                return Err(JournalError::LeaseConflict);
            }
            (Some((None, _)), Some(_)) => {
                return Err(JournalError::LeaseConflict);
            }
            _ => {}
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
        .map_err(map_sqlite_err)?;
    let outbox: i64 = conn
        .query_row(
            "SELECT coalesce(sum(length(entry_cipher)), 0) FROM journal_outbox",
            [],
            |r| r.get(0),
        )
        .map_err(map_sqlite_err)?;
    let remote: i64 = conn
        .query_row(
            "SELECT coalesce(sum(length(row_cipher)), 0) FROM journal_remote_tail",
            [],
            |r| r.get(0),
        )
        .map_err(map_sqlite_err)?;
    let branches: i64 = conn
        .query_row(
            "SELECT coalesce(sum(length(branch_cipher)), 0) FROM journal_recovery_branches",
            [],
            |r| r.get(0),
        )
        .map_err(map_sqlite_err)?;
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
                        writer_lease, lease_fence, checkpoint_epoch, checkpoint_lsn, \
                        checkpoint_cipher, pending_cipher, revoked \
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
                        r.get::<_, i64>(6)?,
                        r.get::<_, Option<i64>>(7)?,
                        r.get::<_, Option<i64>>(8)?,
                        r.get::<_, Option<Vec<u8>>>(9)?,
                        r.get::<_, Option<Vec<u8>>>(10)?,
                        r.get::<_, i64>(11)?,
                    ))
                },
            )
            .optional()
            .map_err(map_sqlite_err)?;

        let Some((
            epoch_i,
            lsn_i,
            peer_i,
            counter_i,
            clock_i,
            lease_s,
            fence_i,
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
            .map_err(map_sqlite_err)?;
        let remote_rows = stmt_remote
            .query_map(params![acc, reg, doc], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, Vec<u8>>(2)?,
                ))
            })
            .map_err(map_sqlite_err)?;
        let mut remote_tail = Vec::new();
        for item in remote_rows {
            let (r_lsn, r_epoch, cipher) = item.map_err(map_sqlite_err)?;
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
            .map_err(map_sqlite_err)?;
        let outbox_rows = stmt_outbox
            .query_map(params![acc, reg, doc], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, Vec<u8>>(2)?,
                ))
            })
            .map_err(map_sqlite_err)?;
        let mut outbox = Vec::new();
        for item in outbox_rows {
            let (o_epoch, o_seq, cipher) = item.map_err(map_sqlite_err)?;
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
            lease_fence: fence_i.max(0) as u64,
            checkpoint_lsn: cp_lsn_i.and_then(|lsn| u64::try_from(lsn).ok()),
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
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sqlite_err)?;
        Self::check_not_revoked(&tx, scope)?;
        Self::verify_lease_fenced(&self.active_leases, &tx, scope)?;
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
        .map_err(map_sqlite_err)?;
        tx.commit().map_err(map_sqlite_err)
    }

    fn acquire_writer_lease(
        &mut self,
        scope: JournalScope,
        lease_id: Uuid,
    ) -> Result<(), JournalError> {
        // If this same handle already holds a different in-process lease on `scope`, reject!
        if let Some((cur_id, _)) = self.active_leases.get(&scope) {
            if *cur_id != lease_id {
                return Err(JournalError::LeaseConflict);
            }
        }
        // For file-backed DBs, acquire the OS exclusive lock FIRST. If another live process
        // (or open handle) holds it, `try_lock()` fails immediately with `LeaseConflict`.
        // If a previous process crashed abnormally, the OS has already released the lock so
        // we can safely take over with a bumped `lease_fence`.
        let holds_os_lock = self.acquire_os_lock()?;
        let now = self.now_ms();
        let new_until = now.saturating_add(JOURNAL_WRITER_LEASE_TTL_MS);

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sqlite_err)?;
        Self::check_not_revoked(&tx, scope)?;
        let existing: Option<(Option<String>, i64, Option<i64>)> = tx
            .query_row(
                "SELECT writer_lease, lease_fence, lease_until_ms FROM journal_docs \
                  WHERE account_id = ?1 AND region = ?2 AND doc_id = ?3",
                params![
                    scope.account_id.0.to_string(),
                    scope.region.as_str(),
                    scope.doc_id.0.to_string()
                ],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(map_sqlite_err)?;

        let new_fence = match existing {
            Some((Some(cur), cur_fence, until_opt)) if cur != lease_id.to_string() => {
                let expired = until_opt.is_some_and(|u| (u.max(0) as u64) <= now);
                if !holds_os_lock && !expired {
                    return Err(JournalError::LeaseConflict);
                }
                let next_fence = (cur_fence.max(0) as u64).saturating_add(1);
                tx.execute(
                    "UPDATE journal_docs \
                        SET writer_lease = ?4, lease_fence = ?5, lease_until_ms = ?6 \
                      WHERE account_id = ?1 AND region = ?2 AND doc_id = ?3",
                    params![
                        scope.account_id.0.to_string(),
                        scope.region.as_str(),
                        scope.doc_id.0.to_string(),
                        lease_id.to_string(),
                        next_fence as i64,
                        new_until as i64,
                    ],
                )
                .map_err(map_sqlite_err)?;
                next_fence
            }
            Some((cur_opt, cur_fence, _)) => {
                let next_fence = if cur_opt.as_deref() == Some(&lease_id.to_string()) {
                    (cur_fence.max(0) as u64).max(1)
                } else {
                    (cur_fence.max(0) as u64).saturating_add(1)
                };
                tx.execute(
                    "UPDATE journal_docs \
                        SET writer_lease = ?4, lease_fence = ?5, lease_until_ms = ?6 \
                      WHERE account_id = ?1 AND region = ?2 AND doc_id = ?3",
                    params![
                        scope.account_id.0.to_string(),
                        scope.region.as_str(),
                        scope.doc_id.0.to_string(),
                        lease_id.to_string(),
                        next_fence as i64,
                        new_until as i64,
                    ],
                )
                .map_err(map_sqlite_err)?;
                next_fence
            }
            None => {
                tx.execute(
                    "INSERT INTO journal_docs \
                        (account_id, region, doc_id, epoch, committed_lsn, peer_id, \
                         peer_counter, max_engine_clock, writer_lease, lease_fence, lease_until_ms) \
                     VALUES (?1, ?2, ?3, 1, 0, 2, 0, 0, ?4, 1, ?5)",
                    params![
                        scope.account_id.0.to_string(),
                        scope.region.as_str(),
                        scope.doc_id.0.to_string(),
                        lease_id.to_string(),
                        new_until as i64,
                    ],
                )
                .map_err(map_sqlite_err)?;
                1
            }
        };
        tx.commit().map_err(map_sqlite_err)?;
        self.active_leases.insert(scope, (lease_id, new_fence));
        Ok(())
    }

    fn release_writer_lease(
        &mut self,
        scope: JournalScope,
        lease_id: Uuid,
    ) -> Result<(), JournalError> {
        self.conn
            .execute(
                "UPDATE journal_docs SET writer_lease = NULL, lease_until_ms = NULL \
                  WHERE account_id = ?1 AND region = ?2 AND doc_id = ?3 AND writer_lease = ?4",
                params![
                    scope.account_id.0.to_string(),
                    scope.region.as_str(),
                    scope.doc_id.0.to_string(),
                    lease_id.to_string()
                ],
            )
            .map_err(map_sqlite_err)?;
        if self
            .active_leases
            .get(&scope)
            .is_some_and(|(id, _)| *id == lease_id)
        {
            self.active_leases.remove(&scope);
        }
        if self.active_leases.is_empty() {
            self.os_lock = None;
        }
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
        let sealed_len = sealed.len();
        self.check_quota(sealed_len)?;

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sqlite_err)?;
        Self::check_not_revoked(&tx, scope)?;
        Self::verify_lease_fenced(&self.active_leases, &tx, scope)?;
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
        .map_err(map_sqlite_err)?;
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
        .map_err(map_sqlite_err)?;
        tx.commit().map_err(map_sqlite_err)?;
        // Commit succeeded: never fail or roll back counter if post-commit cache refresh errors.
        self.refresh_used_bytes_best_effort(sealed_len);
        Ok(())
    }

    fn append_outbox_batch_atomic(
        &mut self,
        scope: JournalScope,
        entries: &[OutboxEntry],
        peer_counter: u64,
        max_engine_clock: u64,
    ) -> Result<(), JournalError> {
        if entries.is_empty() {
            return Ok(());
        }
        let mut sealed_entries = Vec::with_capacity(entries.len());
        let mut total_len = 0usize;
        for entry in entries {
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
            total_len = total_len.saturating_add(sealed.len());
            sealed_entries.push((entry, sealed));
        }
        self.check_quota(total_len)?;

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sqlite_err)?;
        Self::check_not_revoked(&tx, scope)?;
        Self::verify_lease_fenced(&self.active_leases, &tx, scope)?;
        let last = entries[entries.len() - 1].epoch;
        let peer = entries[entries.len() - 1].peer;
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
                i64::from(last),
                peer.0 as i64,
                peer_counter as i64,
                max_engine_clock as i64,
            ],
        )
        .map_err(map_sqlite_err)?;
        for (entry, sealed) in &sealed_entries {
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
            .map_err(map_sqlite_err)?;
        }
        tx.commit().map_err(map_sqlite_err)?;
        self.refresh_used_bytes_best_effort(total_len);
        Ok(())
    }

    fn load_recovery_reapply_map(
        &self,
        scope: JournalScope,
        branch_id: Uuid,
    ) -> Result<BTreeMap<u32, OperationId>, JournalError> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT intent_index, op_id FROM journal_recovery_reapplies \
                  WHERE account_id = ?1 AND region = ?2 AND doc_id = ?3 AND branch_id = ?4 \
                  ORDER BY intent_index ASC",
            )
            .map_err(map_sqlite_err)?;
        let rows = stmt
            .query_map(
                params![
                    scope.account_id.0.to_string(),
                    scope.region.as_str(),
                    scope.doc_id.0.to_string(),
                    branch_id.to_string(),
                ],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
            )
            .map_err(map_sqlite_err)?;
        let mut out = BTreeMap::new();
        for item in rows {
            let (idx, op_str) = item.map_err(map_sqlite_err)?;
            let idx_u32 = u32::try_from(idx).map_err(|_| JournalError::CorruptStorage)?;
            let op_uuid = Uuid::parse_str(&op_str).map_err(|_| JournalError::CorruptStorage)?;
            out.insert(idx_u32, OperationId(op_uuid));
        }
        Ok(out)
    }

    fn append_recovery_reapply_atomic(
        &mut self,
        scope: JournalScope,
        branch_id: Uuid,
        indexed_entries: &[(u32, OutboxEntry)],
        peer_counter: u64,
        max_engine_clock: u64,
    ) -> Result<(), JournalError> {
        if indexed_entries.is_empty() {
            return Ok(());
        }
        let mut sealed_entries = Vec::with_capacity(indexed_entries.len());
        let mut total_len = 0usize;
        for (idx, entry) in indexed_entries {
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
            total_len = total_len.saturating_add(sealed.len());
            sealed_entries.push((*idx, entry, sealed));
        }
        self.check_quota(total_len)?;

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sqlite_err)?;
        Self::check_not_revoked(&tx, scope)?;
        Self::verify_lease_fenced(&self.active_leases, &tx, scope)?;
        let last_entry = &indexed_entries[indexed_entries.len() - 1].1;
        let acc = scope.account_id.0.to_string();
        let reg = scope.region.as_str();
        let doc = scope.doc_id.0.to_string();
        let branch_str = branch_id.to_string();
        tx.execute(
            "INSERT INTO journal_docs \
                (account_id, region, doc_id, epoch, committed_lsn, peer_id, peer_counter, max_engine_clock) \
             VALUES (?1, ?2, ?3, ?4, 0, ?5, ?6, ?7) \
             ON CONFLICT (account_id, region, doc_id) DO UPDATE SET \
                peer_id = excluded.peer_id, \
                peer_counter = max(journal_docs.peer_counter, excluded.peer_counter), \
                max_engine_clock = max(journal_docs.max_engine_clock, excluded.max_engine_clock)",
            params![
                &acc,
                reg,
                &doc,
                i64::from(last_entry.epoch),
                last_entry.peer.0 as i64,
                peer_counter as i64,
                max_engine_clock as i64,
            ],
        )
        .map_err(map_sqlite_err)?;
        for (idx, entry, sealed) in &sealed_entries {
            tx.execute(
                "INSERT INTO journal_recovery_reapplies \
                    (account_id, region, doc_id, branch_id, intent_index, op_id) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    &acc,
                    reg,
                    &doc,
                    &branch_str,
                    i64::from(*idx),
                    entry.op_id.0.to_string(),
                ],
            )
            .map_err(map_sqlite_err)?;
            tx.execute(
                "INSERT INTO journal_outbox \
                    (account_id, region, doc_id, epoch, local_seq, op_id, entry_cipher) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    &acc,
                    reg,
                    &doc,
                    i64::from(entry.epoch),
                    entry.local_seq as i64,
                    entry.op_id.0.to_string(),
                    sealed,
                ],
            )
            .map_err(map_sqlite_err)?;
        }
        tx.commit().map_err(map_sqlite_err)?;
        self.refresh_used_bytes_best_effort(total_len);
        Ok(())
    }

    fn update_outbox_state(
        &mut self,
        scope: JournalScope,
        op_id: OperationId,
        state: OutboxState,
    ) -> Result<(), JournalError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sqlite_err)?;
        Self::check_not_revoked(&tx, scope)?;
        Self::verify_lease_fenced(&self.active_leases, &tx, scope)?;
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
            .map_err(map_sqlite_err)?;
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
        .map_err(map_sqlite_err)?;
        tx.commit().map_err(map_sqlite_err)?;
        self.refresh_used_bytes_best_effort(0);
        Ok(())
    }

    fn prune_outbox_entry(
        &mut self,
        scope: JournalScope,
        op_id: OperationId,
    ) -> Result<(), JournalError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sqlite_err)?;
        Self::verify_lease_fenced(&self.active_leases, &tx, scope)?;
        tx.execute(
            "DELETE FROM journal_outbox \
              WHERE account_id = ?1 AND region = ?2 AND doc_id = ?3 AND op_id = ?4",
            params![
                scope.account_id.0.to_string(),
                scope.region.as_str(),
                scope.doc_id.0.to_string(),
                op_id.0.to_string()
            ],
        )
        .map_err(map_sqlite_err)?;
        tx.commit().map_err(map_sqlite_err)?;
        self.refresh_used_bytes_best_effort(0);
        Ok(())
    }

    fn append_committed_remote_atomic(
        &mut self,
        scope: JournalScope,
        row: &CommittedRemoteRow,
    ) -> Result<(), JournalError> {
        self.append_committed_remote_and_prune_outbox_atomic(scope, row, None)
    }

    fn append_committed_remote_and_prune_outbox_atomic(
        &mut self,
        scope: JournalScope,
        row: &CommittedRemoteRow,
        prune_op_id: Option<OperationId>,
    ) -> Result<(), JournalError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sqlite_err)?;
        Self::check_not_revoked(&tx, scope)?;
        Self::verify_lease_fenced(&self.active_leases, &tx, scope)?;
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
            .map_err(map_sqlite_err)?
            .unwrap_or(0);
        let cur = cur_lsn.max(0) as u64;
        // A repaired gap can expose an already persisted suffix. Authenticate
        // each survivor before advancing the cursor or pruning a local echo.
        let existing: Option<(i64, Vec<u8>)> = tx
            .query_row(
                "SELECT epoch, row_cipher FROM journal_remote_tail
             WHERE account_id=?1 AND region=?2 AND doc_id=?3 AND lsn=?4",
                params![
                    scope.account_id.0.to_string(),
                    scope.region.as_str(),
                    scope.doc_id.0.to_string(),
                    row.lsn as i64
                ],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(map_sqlite_err)?;
        if let Some((epoch, cipher)) = &existing {
            let plain = open_journal_blob(
                &self.cipher_key,
                scope,
                row.epoch,
                JournalRecordKind::RemoteTail,
                row.lsn,
                cipher,
            )?;
            let stored: CommittedRemoteRow =
                serde_json::from_slice(&plain).map_err(|_| JournalError::CorruptStorage)?;
            if *epoch != i64::from(row.epoch) || &stored != row {
                return Err(JournalError::CorruptStorage);
            }
        }
        if row.lsn <= cur {
            if let Some(op_id) = prune_op_id {
                tx.execute(
                    "DELETE FROM journal_outbox \
                      WHERE account_id = ?1 AND region = ?2 AND doc_id = ?3 AND op_id = ?4",
                    params![
                        scope.account_id.0.to_string(),
                        scope.region.as_str(),
                        scope.doc_id.0.to_string(),
                        op_id.0.to_string()
                    ],
                )
                .map_err(map_sqlite_err)?;
                tx.commit().map_err(map_sqlite_err)?;
                self.refresh_used_bytes_best_effort(0);
            }
            return Ok(());
        }
        if row.lsn != cur + 1 {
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
        .map_err(map_sqlite_err)?;
        let added = if existing.is_none() {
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
            let sealed_len = sealed.len();
            if self.quota_bytes.is_some_and(|limit| {
                self.used_bytes_cache.saturating_add(sealed_len as u64) > limit
            }) {
                return Err(JournalError::QuotaExhausted);
            }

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
            .map_err(map_sqlite_err)?;
            sealed_len
        } else {
            0
        };
        if let Some(op_id) = prune_op_id {
            tx.execute(
                "DELETE FROM journal_outbox \
                  WHERE account_id = ?1 AND region = ?2 AND doc_id = ?3 AND op_id = ?4",
                params![
                    scope.account_id.0.to_string(),
                    scope.region.as_str(),
                    scope.doc_id.0.to_string(),
                    op_id.0.to_string()
                ],
            )
            .map_err(map_sqlite_err)?;
        }
        tx.commit().map_err(map_sqlite_err)?;
        self.refresh_used_bytes_best_effort(added);
        Ok(())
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
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sqlite_err)?;
        Self::check_not_revoked(&tx, scope)?;
        Self::verify_lease_fenced(&self.active_leases, &tx, scope)?;
        // D6: Reject older epochs AND lower checkpoint LSNs inside the write transaction.
        let existing_meta: Option<(i64, Option<i64>, Option<i64>)> = tx
            .query_row(
                "SELECT epoch, checkpoint_epoch, checkpoint_lsn FROM journal_docs \
                  WHERE account_id = ?1 AND region = ?2 AND doc_id = ?3",
                params![
                    scope.account_id.0.to_string(),
                    scope.region.as_str(),
                    scope.doc_id.0.to_string(),
                ],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(map_sqlite_err)?;
        if let Some((cur_epoch, cur_cp_epoch, cur_cp_lsn)) = existing_meta {
            let cur_e = cur_epoch.max(0) as u32;
            if cp.at.epoch < cur_e {
                return Err(JournalError::CorruptStorage);
            }
            if cp.at.epoch == cur_e
                && cur_cp_epoch == Some(i64::from(cur_e))
                && cur_cp_lsn.is_some_and(|l| at_lsn < l.max(0) as u64)
            {
                return Err(JournalError::CorruptStorage);
            }
        }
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
        .map_err(map_sqlite_err)?;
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
        .map_err(map_sqlite_err)?;
        tx.commit().map_err(map_sqlite_err)?;
        self.refresh_used_bytes_best_effort(add_len);
        Ok(())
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
        let sealed_len = sealed.len();
        self.check_quota(sealed_len)?;

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sqlite_err)?;
        Self::check_not_revoked(&tx, scope)?;
        Self::verify_lease_fenced(&self.active_leases, &tx, scope)?;
        tx.execute(
            "INSERT INTO journal_recovery_branches \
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
        .map_err(map_sqlite_err)?;
        tx.commit().map_err(map_sqlite_err)?;
        self.refresh_used_bytes_best_effort(sealed_len);
        Ok(())
    }

    fn commit_epoch_reset_atomic(
        &mut self,
        scope: JournalScope,
        branch: &RecoveryBranchRecord,
        new_epoch: u32,
        new_floor_lsn: u64,
        new_peer: PeerId,
        new_checkpoint: &Checkpoint,
    ) -> Result<(), JournalError> {
        // Seal everything BEFORE beginning the SQLite transaction.
        let branch_plain = serde_json::to_vec(branch).map_err(|_| JournalError::CryptoFailed)?;
        let branch_sealed = seal_journal_blob(
            &self.cipher_key,
            self.rng.as_ref(),
            scope,
            branch.old_epoch,
            JournalRecordKind::RecoveryBranch,
            branch.created_at_ms,
            &branch_plain,
        )?;
        let mut base_cp = new_checkpoint.clone();
        base_cp.pending = None;
        let cp_plain = serde_json::to_vec(&base_cp).map_err(|_| JournalError::CryptoFailed)?;
        let cp_sealed = seal_journal_blob(
            &self.cipher_key,
            self.rng.as_ref(),
            scope,
            new_epoch,
            JournalRecordKind::CommittedCheckpoint,
            new_floor_lsn,
            &cp_plain,
        )?;
        let pend_sealed = match &new_checkpoint.pending {
            Some(p_bytes) => Some(seal_journal_blob(
                &self.cipher_key,
                self.rng.as_ref(),
                scope,
                new_epoch,
                JournalRecordKind::PendingSidecar,
                new_floor_lsn,
                p_bytes,
            )?),
            None => None,
        };
        let add_len =
            branch_sealed.len() + cp_sealed.len() + pend_sealed.as_ref().map_or(0, Vec::len);
        self.check_quota(add_len)?;

        let injected = self.fail_reset_stage.take();
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sqlite_err)?;
        Self::check_not_revoked(&tx, scope)?;
        Self::verify_lease_fenced(&self.active_leases, &tx, scope)?;

        let acc = scope.account_id.0.to_string();
        let reg = scope.region.as_str();
        let doc = scope.doc_id.0.to_string();

        // 1. Save full encrypted recovery branch FIRST.
        if injected == Some(SqliteResetFault::BeforeBranchInsert) {
            return Err(JournalError::IoFailed);
        }
        tx.execute(
            "INSERT INTO journal_recovery_branches \
                (account_id, region, doc_id, branch_id, old_epoch, created_at_ms, branch_cipher) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                acc,
                reg,
                doc,
                branch.branch_id.to_string(),
                i64::from(branch.old_epoch),
                branch.created_at_ms as i64,
                branch_sealed,
            ],
        )
        .map_err(map_sqlite_err)?;

        // 2. Switch epoch, floor/committed LSN, fresh peer, counters, and checkpoint.
        if injected == Some(SqliteResetFault::BeforeDocUpdate) {
            return Err(JournalError::IoFailed);
        }
        tx.execute(
            "INSERT INTO journal_docs \
                (account_id, region, doc_id, epoch, committed_lsn, peer_id, peer_counter, \
                 max_engine_clock, checkpoint_epoch, checkpoint_lsn, checkpoint_cipher, pending_cipher) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, 0, ?4, ?5, ?7, ?8) \
             ON CONFLICT (account_id, region, doc_id) DO UPDATE SET \
                epoch = excluded.epoch, \
                committed_lsn = excluded.committed_lsn, \
                peer_id = excluded.peer_id, \
                peer_counter = 0, \
                max_engine_clock = 0, \
                checkpoint_epoch = excluded.checkpoint_epoch, \
                checkpoint_lsn = excluded.checkpoint_lsn, \
                checkpoint_cipher = excluded.checkpoint_cipher, \
                pending_cipher = excluded.pending_cipher",
            params![
                acc,
                reg,
                doc,
                i64::from(new_epoch),
                new_floor_lsn as i64,
                new_peer.0 as i64,
                cp_sealed,
                pend_sealed,
            ],
        )
        .map_err(map_sqlite_err)?;

        // 3. Clear old remote tail and old-epoch outbox inside the SAME atomic transaction.
        if injected == Some(SqliteResetFault::BeforeOutboxPrune) {
            return Err(JournalError::IoFailed);
        }
        tx.execute(
            "DELETE FROM journal_remote_tail \
              WHERE account_id = ?1 AND region = ?2 AND doc_id = ?3",
            params![acc, reg, doc],
        )
        .map_err(map_sqlite_err)?;
        tx.execute(
            "DELETE FROM journal_outbox \
              WHERE account_id = ?1 AND region = ?2 AND doc_id = ?3 AND epoch <= ?4",
            params![acc, reg, doc, i64::from(branch.old_epoch)],
        )
        .map_err(map_sqlite_err)?;

        if injected == Some(SqliteResetFault::BeforeCommit) {
            return Err(JournalError::IoFailed);
        }
        tx.commit().map_err(map_sqlite_err)?;
        self.refresh_used_bytes_best_effort(add_len);
        Ok(())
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
            .map_err(map_sqlite_err)?;
        let rows = stmt
            .query_map(params![acc, reg, doc], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, Vec<u8>>(2)?,
                ))
            })
            .map_err(map_sqlite_err)?;
        let mut out = Vec::new();
        for item in rows {
            let (old_epoch, created_ms, cipher) = item.map_err(map_sqlite_err)?;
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
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sqlite_err)?;
        let acc = scope.account_id.0.to_string();
        let reg = scope.region.as_str();
        let doc = scope.doc_id.0.to_string();
        if purge_cached_data {
            tx.execute(
                "DELETE FROM journal_outbox WHERE account_id = ?1 AND region = ?2 AND doc_id = ?3",
                params![acc, reg, doc],
            )
            .map_err(map_sqlite_err)?;
            tx.execute(
                "DELETE FROM journal_remote_tail WHERE account_id = ?1 AND region = ?2 AND doc_id = ?3",
                params![acc, reg, doc],
            )
            .map_err(map_sqlite_err)?;
            tx.execute(
                "DELETE FROM journal_recovery_branches WHERE account_id = ?1 AND region = ?2 AND doc_id = ?3",
                params![acc, reg, doc],
            )
            .map_err(map_sqlite_err)?;
            tx.execute(
                "DELETE FROM journal_recovery_reapplies WHERE account_id = ?1 AND region = ?2 AND doc_id = ?3",
                params![acc, reg, doc],
            )
            .map_err(map_sqlite_err)?;
            tx.execute(
                "UPDATE journal_docs \
                    SET revoked = 1, writer_lease = NULL, lease_until_ms = NULL, \
                        checkpoint_cipher = NULL, pending_cipher = NULL \
                  WHERE account_id = ?1 AND region = ?2 AND doc_id = ?3",
                params![acc, reg, doc],
            )
            .map_err(map_sqlite_err)?;
        } else {
            tx.execute(
                "UPDATE journal_docs SET revoked = 1, writer_lease = NULL, lease_until_ms = NULL \
                  WHERE account_id = ?1 AND region = ?2 AND doc_id = ?3",
                params![acc, reg, doc],
            )
            .map_err(map_sqlite_err)?;
        }
        tx.commit().map_err(map_sqlite_err)?;
        self.active_leases.remove(&scope);
        if self.active_leases.is_empty() {
            self.os_lock = None;
        }
        self.refresh_used_bytes_best_effort(0);
        Ok(())
    }
}
