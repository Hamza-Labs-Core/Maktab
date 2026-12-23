//! Web encrypted offline journal combining one atomic IndexedDB metadata transaction with
//! pre-verified immutable OPFS payload objects (`S05-02`).
//!
//! Write ordering invariant:
//! 1. Seal payload with authenticated `MKS1` envelope.
//! 2. Write and verify immutable OPFS object (length + SHA-256 read-back).
//! 3. Commit IndexedDB metadata + `OpfsObjectRef` in ONE atomic transaction, gated by
//!    an expiring fenced writer lease (`lease_fence` + `lease_until_ms`).
//! 4. If step 3 fails (crash/quota/abort), the metadata remains untouched and the orphan
//!    OPFS object is reclaimed on [`IndexedDbOpfsJournal::recover_unreferenced_opfs`]
//!    against the persisted shared IndexedDB catalog.
//!
//! In real browsers (Chromium, Firefox, WebKit), the matching Web Worker runtime module
//! `crates/maktab-wasm/js/collab_journal.mjs` executes these exact invariants against
//! native `indexedDB`, `navigator.storage.getDirectory()` + `createSyncAccessHandle()`,
//! `navigator.locks`, and WebCrypto AES-256-GCM.

use crate::journal::opfs::{
    gc_unreferenced_opfs, read_verified, write_immutable_verified, OpfsBackend, OpfsObjectRef,
};
use crate::journal::{
    open_journal_blob, seal_journal_blob, CommittedRemoteRow, DurableDocState, JournalCipherKey,
    JournalError, JournalRecordKind, JournalScope, OfflineJournal, OutboxEntry, OutboxState,
    RecoveryBranchRecord, JOURNAL_WRITER_LEASE_TTL_MS,
};
use maktab_crypto::SecureRandom;
use maktab_protocol::collab::{Checkpoint, PeerId};
use maktab_protocol::OperationId;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

#[derive(Clone, Debug)]
struct IdbDocRecord {
    scope: JournalScope,
    epoch: u32,
    committed_lsn: u64,
    peer: PeerId,
    peer_counter: u64,
    max_engine_clock: u64,
    writer_lease: Option<Uuid>,
    lease_fence: u64,
    lease_until_ms: Option<u64>,
    checkpoint_epoch: Option<u32>,
    checkpoint_lsn: Option<u64>,
    checkpoint_ref: Option<OpfsObjectRef>,
    pending_ref: Option<OpfsObjectRef>,
    outbox: BTreeMap<OperationId, (u32, u64, OpfsObjectRef)>,
    remote_tail: BTreeMap<u64, (u32, OpfsObjectRef)>,
    recovery_branches: BTreeMap<Uuid, (u32, u64, OpfsObjectRef)>,
    recovery_reapplies: BTreeMap<(Uuid, u32), OperationId>,
    revoked: bool,
}

impl IdbDocRecord {
    fn new(scope: JournalScope) -> Self {
        Self {
            scope,
            epoch: 1,
            committed_lsn: 0,
            peer: PeerId(2),
            peer_counter: 0,
            max_engine_clock: 0,
            writer_lease: None,
            lease_fence: 0,
            lease_until_ms: None,
            checkpoint_epoch: None,
            checkpoint_lsn: None,
            checkpoint_ref: None,
            pending_ref: None,
            outbox: BTreeMap::new(),
            remote_tail: BTreeMap::new(),
            recovery_branches: BTreeMap::new(),
            recovery_reapplies: BTreeMap::new(),
            revoked: false,
        }
    }

    fn collect_refs(&self, out: &mut BTreeSet<String>) {
        if let Some(ref r) = self.checkpoint_ref {
            out.insert(r.path.clone());
        }
        if let Some(ref r) = self.pending_ref {
            out.insert(r.path.clone());
        }
        for (_, _, r) in self.outbox.values() {
            out.insert(r.path.clone());
        }
        for (_, r) in self.remote_tail.values() {
            out.insert(r.path.clone());
        }
        for (_, _, r) in self.recovery_branches.values() {
            out.insert(r.path.clone());
        }
    }
}

#[derive(Debug, Default)]
struct IdbStoreInner {
    docs: BTreeMap<(Uuid, &'static str, Uuid), IdbDocRecord>,
    next_object_seq: u64,
    clock_ms: u64,
}

/// Persistent shared IndexedDB metadata catalog surviving journal reopen / worker restart
/// and coordinating leases and orphan cleanup across tabs/workers.
#[derive(Clone, Debug)]
pub struct SharedIdbStore {
    inner: Arc<Mutex<IdbStoreInner>>,
}

impl Default for SharedIdbStore {
    fn default() -> Self {
        Self::new()
    }
}

impl SharedIdbStore {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(IdbStoreInner {
                docs: BTreeMap::new(),
                next_object_seq: 1,
                clock_ms: 1_000,
            })),
        }
    }

    pub fn advance_clock_ms(&self, delta_ms: u64) {
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        guard.clock_ms = guard.clock_ms.saturating_add(delta_ms);
    }

    pub fn now_ms(&self) -> u64 {
        self.inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clock_ms
    }
}

/// Fault injection stages inside [`IndexedDbOpfsJournal::commit_epoch_reset_atomic`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IdbResetFault {
    BeforeBranchOpfs,
    BeforeCheckpointOpfs,
    BeforeIdbCommit,
}

/// Atomic IndexedDB + OPFS encrypted offline journal.
pub struct IndexedDbOpfsJournal<B: OpfsBackend> {
    opfs: B,
    idb: SharedIdbStore,
    active_leases: BTreeMap<JournalScope, (Uuid, u64)>,
    cipher_key: JournalCipherKey,
    rng: Arc<dyn SecureRandom>,
    /// Fault injection: simulate an IndexedDB transaction failure AFTER OPFS objects were
    /// written and verified (leaving unreferenced OPFS objects to be recovered).
    pub fail_next_idb_commit: bool,
    /// Fault injection: fail `commit_epoch_reset_atomic` at a specific stage.
    pub fail_reset_stage: Option<IdbResetFault>,
}

impl<B: OpfsBackend> IndexedDbOpfsJournal<B> {
    pub fn new(opfs: B, cipher_key: JournalCipherKey, rng: Arc<dyn SecureRandom>) -> Self {
        Self::open_shared(opfs, SharedIdbStore::new(), cipher_key, rng)
    }

    /// Open a journal backed by a shared persistent IndexedDB store + OPFS store so a newly
    /// created journal instance recovers all durable metadata and coordinates across tabs.
    pub fn open_shared(
        opfs: B,
        idb: SharedIdbStore,
        cipher_key: JournalCipherKey,
        rng: Arc<dyn SecureRandom>,
    ) -> Self {
        Self {
            opfs,
            idb,
            active_leases: BTreeMap::new(),
            cipher_key,
            rng,
            fail_next_idb_commit: false,
            fail_reset_stage: None,
        }
    }

    pub fn idb_store(&self) -> &SharedIdbStore {
        &self.idb
    }

    pub fn opfs(&self) -> &B {
        &self.opfs
    }

    pub fn opfs_mut(&mut self) -> &mut B {
        &mut self.opfs
    }

    /// Reclaim any unreferenced OPFS objects left behind by interrupted writes or crashes.
    /// Coordinated against the shared IndexedDB catalog so live references across all
    /// documents are never deleted.
    pub fn recover_unreferenced_opfs(&mut self) -> Result<usize, JournalError> {
        let mut live = BTreeSet::new();
        let guard = self.idb.inner.lock().unwrap_or_else(|p| p.into_inner());
        for doc in guard.docs.values() {
            doc.collect_refs(&mut live);
        }
        drop(guard);
        gc_unreferenced_opfs(&mut self.opfs, &live)
    }

    fn doc_key(scope: JournalScope) -> (Uuid, &'static str, Uuid) {
        (scope.account_id.0, scope.region.as_str(), scope.doc_id.0)
    }

    fn alloc_opfs_path(&mut self, scope: JournalScope, tag: &str) -> String {
        let mut guard = self.idb.inner.lock().unwrap_or_else(|p| p.into_inner());
        let seq = guard.next_object_seq;
        guard.next_object_seq = seq.saturating_add(1);
        drop(guard);
        format!(
            "opfs/{}/{}/{}/{}-{seq}.mks1",
            scope.region.as_str(),
            scope.account_id.0,
            scope.doc_id.0,
            tag
        )
    }

    fn check_idb_commit_fault(&mut self) -> Result<(), JournalError> {
        if self.fail_next_idb_commit {
            self.fail_next_idb_commit = false;
            return Err(JournalError::IoFailed);
        }
        Ok(())
    }

    fn ensure_not_revoked_and_fenced(
        &self,
        guard: &IdbStoreInner,
        scope: JournalScope,
    ) -> Result<(), JournalError> {
        if let Some(rec) = guard.docs.get(&Self::doc_key(scope)) {
            if rec.revoked {
                return Err(JournalError::Revoked);
            }
            match (rec.writer_lease, self.active_leases.get(&scope)) {
                (Some(db_lease), Some((my_lease, my_fence))) => {
                    if db_lease != *my_lease || rec.lease_fence != *my_fence {
                        return Err(JournalError::LeaseConflict);
                    }
                }
                (Some(_), None) | (None, Some(_)) => {
                    return Err(JournalError::LeaseConflict);
                }
                (None, None) => {}
            }
        }
        Ok(())
    }
}

impl<B: OpfsBackend> OfflineJournal for IndexedDbOpfsJournal<B> {
    fn load_doc(&self, scope: JournalScope) -> Result<Option<DurableDocState>, JournalError> {
        let rec = {
            let guard = self.idb.inner.lock().unwrap_or_else(|p| p.into_inner());
            match guard.docs.get(&Self::doc_key(scope)) {
                Some(r) => r.clone(),
                None => return Ok(None),
            }
        };
        let committed_checkpoint = match &rec.checkpoint_ref {
            Some(cp_ref) => {
                let cp_epoch = rec.checkpoint_epoch.unwrap_or(rec.epoch);
                let cp_lsn = rec.checkpoint_lsn.unwrap_or(0);
                let sealed = read_verified(&self.opfs, cp_ref)?;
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
                if let Some(ref pend_ref) = rec.pending_ref {
                    let p_sealed = read_verified(&self.opfs, pend_ref)?;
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

        let mut remote_tail = Vec::with_capacity(rec.remote_tail.len());
        for (&lsn, (r_epoch, r_ref)) in &rec.remote_tail {
            let sealed = read_verified(&self.opfs, r_ref)?;
            let plain = open_journal_blob(
                &self.cipher_key,
                scope,
                *r_epoch,
                JournalRecordKind::RemoteTail,
                lsn,
                &sealed,
            )?;
            let row: CommittedRemoteRow =
                serde_json::from_slice(&plain).map_err(|_| JournalError::CorruptStorage)?;
            remote_tail.push(row);
        }

        let mut ordered_outbox: Vec<(u32, u64, &OpfsObjectRef)> =
            rec.outbox.values().map(|(e, s, r)| (*e, *s, r)).collect();
        ordered_outbox.sort_by_key(|&(e, s, _)| (e, s));
        let mut outbox = Vec::with_capacity(ordered_outbox.len());
        for (o_epoch, o_seq, o_ref) in ordered_outbox {
            let sealed = read_verified(&self.opfs, o_ref)?;
            let plain = open_journal_blob(
                &self.cipher_key,
                scope,
                o_epoch,
                JournalRecordKind::OutboxEntry,
                o_seq,
                &sealed,
            )?;
            let entry: OutboxEntry =
                serde_json::from_slice(&plain).map_err(|_| JournalError::CorruptStorage)?;
            outbox.push(entry);
        }

        Ok(Some(DurableDocState {
            scope: rec.scope,
            epoch: rec.epoch,
            committed_lsn: rec.committed_lsn,
            peer: rec.peer,
            peer_counter: rec.peer_counter,
            max_engine_clock: rec.max_engine_clock,
            writer_lease: rec.writer_lease,
            lease_fence: rec.lease_fence,
            checkpoint_lsn: rec.checkpoint_lsn,
            committed_checkpoint,
            remote_tail,
            outbox,
            revoked: rec.revoked,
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
        self.check_idb_commit_fault()?;
        let mut guard = self.idb.inner.lock().unwrap_or_else(|p| p.into_inner());
        self.ensure_not_revoked_and_fenced(&guard, scope)?;
        let rec = guard
            .docs
            .entry(Self::doc_key(scope))
            .or_insert_with(|| IdbDocRecord::new(scope));
        rec.epoch = epoch;
        rec.committed_lsn = committed_lsn;
        rec.peer = peer;
        rec.peer_counter = peer_counter;
        rec.max_engine_clock = max_engine_clock;
        Ok(())
    }

    fn acquire_writer_lease(
        &mut self,
        scope: JournalScope,
        lease_id: Uuid,
    ) -> Result<(), JournalError> {
        let mut guard = self.idb.inner.lock().unwrap_or_else(|p| p.into_inner());
        let now = guard.clock_ms;
        let rec = guard
            .docs
            .entry(Self::doc_key(scope))
            .or_insert_with(|| IdbDocRecord::new(scope));
        if rec.revoked {
            return Err(JournalError::Revoked);
        }
        if let Some(cur) = rec.writer_lease {
            let expired = rec.lease_until_ms.is_some_and(|u| u <= now);
            if cur != lease_id && !expired {
                return Err(JournalError::LeaseConflict);
            }
            if cur != lease_id {
                rec.lease_fence = rec.lease_fence.saturating_add(1);
            } else {
                rec.lease_fence = rec.lease_fence.max(1);
            }
        } else {
            rec.lease_fence = rec.lease_fence.saturating_add(1);
        }
        rec.writer_lease = Some(lease_id);
        rec.lease_until_ms = Some(now.saturating_add(JOURNAL_WRITER_LEASE_TTL_MS));
        let fence = rec.lease_fence;
        drop(guard);
        self.active_leases.insert(scope, (lease_id, fence));
        Ok(())
    }

    fn release_writer_lease(
        &mut self,
        scope: JournalScope,
        lease_id: Uuid,
    ) -> Result<(), JournalError> {
        let mut guard = self.idb.inner.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(rec) = guard.docs.get_mut(&Self::doc_key(scope)) {
            if rec.writer_lease == Some(lease_id) {
                rec.writer_lease = None;
                rec.lease_until_ms = None;
            }
        }
        drop(guard);
        if self
            .active_leases
            .get(&scope)
            .is_some_and(|(id, _)| *id == lease_id)
        {
            self.active_leases.remove(&scope);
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
        {
            let guard = self.idb.inner.lock().unwrap_or_else(|p| p.into_inner());
            self.ensure_not_revoked_and_fenced(&guard, scope)?;
        }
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
        let path = self.alloc_opfs_path(scope, "outbox");
        let obj_ref = write_immutable_verified(&mut self.opfs, path, &sealed)?;
        self.check_idb_commit_fault()?;

        let mut guard = self.idb.inner.lock().unwrap_or_else(|p| p.into_inner());
        self.ensure_not_revoked_and_fenced(&guard, scope)?;
        let rec = guard
            .docs
            .entry(Self::doc_key(scope))
            .or_insert_with(|| IdbDocRecord::new(scope));
        rec.peer = entry.peer;
        rec.peer_counter = rec.peer_counter.max(peer_counter);
        rec.max_engine_clock = rec.max_engine_clock.max(max_engine_clock);
        rec.outbox
            .insert(entry.op_id, (entry.epoch, entry.local_seq, obj_ref));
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
        {
            let guard = self.idb.inner.lock().unwrap_or_else(|p| p.into_inner());
            self.ensure_not_revoked_and_fenced(&guard, scope)?;
        }
        let mut prepared = Vec::with_capacity(entries.len());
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
            let path = self.alloc_opfs_path(scope, "outbox");
            let obj_ref = write_immutable_verified(&mut self.opfs, path, &sealed)?;
            prepared.push((entry, obj_ref));
        }
        self.check_idb_commit_fault()?;

        let mut guard = self.idb.inner.lock().unwrap_or_else(|p| p.into_inner());
        self.ensure_not_revoked_and_fenced(&guard, scope)?;
        let rec = guard
            .docs
            .entry(Self::doc_key(scope))
            .or_insert_with(|| IdbDocRecord::new(scope));
        let last = &entries[entries.len() - 1];
        rec.peer = last.peer;
        rec.peer_counter = rec.peer_counter.max(peer_counter);
        rec.max_engine_clock = rec.max_engine_clock.max(max_engine_clock);
        for (entry, obj_ref) in prepared {
            rec.outbox
                .insert(entry.op_id, (entry.epoch, entry.local_seq, obj_ref));
        }
        Ok(())
    }

    fn load_recovery_reapply_map(
        &self,
        scope: JournalScope,
        branch_id: Uuid,
    ) -> Result<BTreeMap<u32, OperationId>, JournalError> {
        let guard = self.idb.inner.lock().unwrap_or_else(|p| p.into_inner());
        let Some(rec) = guard.docs.get(&Self::doc_key(scope)) else {
            return Ok(BTreeMap::new());
        };
        let mut out = BTreeMap::new();
        for (&(b_id, idx), &op_id) in &rec.recovery_reapplies {
            if b_id == branch_id {
                out.insert(idx, op_id);
            }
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
        {
            let guard = self.idb.inner.lock().unwrap_or_else(|p| p.into_inner());
            self.ensure_not_revoked_and_fenced(&guard, scope)?;
        }
        let mut prepared = Vec::with_capacity(indexed_entries.len());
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
            let path = self.alloc_opfs_path(scope, "outbox");
            let obj_ref = write_immutable_verified(&mut self.opfs, path, &sealed)?;
            prepared.push((*idx, entry, obj_ref));
        }
        self.check_idb_commit_fault()?;

        let mut guard = self.idb.inner.lock().unwrap_or_else(|p| p.into_inner());
        self.ensure_not_revoked_and_fenced(&guard, scope)?;
        let rec = guard
            .docs
            .entry(Self::doc_key(scope))
            .or_insert_with(|| IdbDocRecord::new(scope));
        for &(idx, _, _) in &prepared {
            if rec.recovery_reapplies.contains_key(&(branch_id, idx)) {
                return Err(JournalError::CorruptStorage);
            }
        }
        let last = &indexed_entries[indexed_entries.len() - 1].1;
        rec.peer = last.peer;
        rec.peer_counter = rec.peer_counter.max(peer_counter);
        rec.max_engine_clock = rec.max_engine_clock.max(max_engine_clock);
        for (idx, entry, obj_ref) in prepared {
            rec.recovery_reapplies.insert((branch_id, idx), entry.op_id);
            rec.outbox
                .insert(entry.op_id, (entry.epoch, entry.local_seq, obj_ref));
        }
        Ok(())
    }

    fn update_outbox_state(
        &mut self,
        scope: JournalScope,
        op_id: OperationId,
        state: OutboxState,
    ) -> Result<(), JournalError> {
        let Some((o_epoch, o_seq, old_ref)) = ({
            let guard = self.idb.inner.lock().unwrap_or_else(|p| p.into_inner());
            self.ensure_not_revoked_and_fenced(&guard, scope)?;
            guard
                .docs
                .get(&Self::doc_key(scope))
                .and_then(|d| d.outbox.get(&op_id).cloned())
        }) else {
            return Ok(());
        };
        let sealed = read_verified(&self.opfs, &old_ref)?;
        let plain = open_journal_blob(
            &self.cipher_key,
            scope,
            o_epoch,
            JournalRecordKind::OutboxEntry,
            o_seq,
            &sealed,
        )?;
        let mut entry: OutboxEntry =
            serde_json::from_slice(&plain).map_err(|_| JournalError::CorruptStorage)?;
        entry.state = state;
        let new_plain = serde_json::to_vec(&entry).map_err(|_| JournalError::CryptoFailed)?;
        let new_sealed = seal_journal_blob(
            &self.cipher_key,
            self.rng.as_ref(),
            scope,
            entry.epoch,
            JournalRecordKind::OutboxEntry,
            entry.local_seq,
            &new_plain,
        )?;
        let path = self.alloc_opfs_path(scope, "outbox");
        let new_ref = write_immutable_verified(&mut self.opfs, path, &new_sealed)?;
        self.check_idb_commit_fault()?;
        {
            let mut guard = self.idb.inner.lock().unwrap_or_else(|p| p.into_inner());
            self.ensure_not_revoked_and_fenced(&guard, scope)?;
            if let Some(rec) = guard.docs.get_mut(&Self::doc_key(scope)) {
                rec.outbox
                    .insert(op_id, (entry.epoch, entry.local_seq, new_ref));
            }
        }
        let _ = self.opfs.delete_file(&old_ref.path);
        Ok(())
    }

    fn prune_outbox_entry(
        &mut self,
        scope: JournalScope,
        op_id: OperationId,
    ) -> Result<(), JournalError> {
        let old = {
            let mut guard = self.idb.inner.lock().unwrap_or_else(|p| p.into_inner());
            self.ensure_not_revoked_and_fenced(&guard, scope)?;
            guard
                .docs
                .get_mut(&Self::doc_key(scope))
                .and_then(|d| d.outbox.remove(&op_id))
        };
        if let Some((_, _, obj_ref)) = old {
            let _ = self.opfs.delete_file(&obj_ref.path);
        }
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
        let (cur_lsn, existing) = {
            let guard = self.idb.inner.lock().unwrap_or_else(|p| p.into_inner());
            self.ensure_not_revoked_and_fenced(&guard, scope)?;
            let doc = guard
                .docs
                .get(&Self::doc_key(scope))
                .ok_or(JournalError::CorruptStorage)?;
            (doc.committed_lsn, doc.remote_tail.get(&row.lsn).cloned())
        };
        if let Some((epoch, reference)) = &existing {
            let bytes = read_verified(&self.opfs, reference)?;
            let plain = open_journal_blob(
                &self.cipher_key,
                scope,
                *epoch,
                JournalRecordKind::RemoteTail,
                row.lsn,
                &bytes,
            )?;
            let stored: CommittedRemoteRow =
                serde_json::from_slice(&plain).map_err(|_| JournalError::CorruptStorage)?;
            if *epoch != row.epoch || &stored != row {
                return Err(JournalError::CorruptStorage);
            }
        }
        if row.lsn <= cur_lsn {
            if let Some(op_id) = prune_op_id {
                self.prune_outbox_entry(scope, op_id)?;
            }
            return Ok(());
        }
        if row.lsn != cur_lsn + 1 {
            return Err(JournalError::CorruptStorage);
        }
        let obj_ref = if let Some((_, reference)) = &existing {
            reference.clone()
        } else {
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
            let path = self.alloc_opfs_path(scope, "remote");
            write_immutable_verified(&mut self.opfs, path, &sealed)?
        };
        self.check_idb_commit_fault()?;

        let pruned_old = {
            let mut guard = self.idb.inner.lock().unwrap_or_else(|p| p.into_inner());
            self.ensure_not_revoked_and_fenced(&guard, scope)?;
            let rec = guard
                .docs
                .entry(Self::doc_key(scope))
                .or_insert_with(|| IdbDocRecord::new(scope));
            if rec.committed_lsn != cur_lsn || rec.remote_tail.get(&row.lsn) != existing.as_ref() {
                return Err(JournalError::CorruptStorage);
            }
            rec.epoch = row.epoch;
            rec.committed_lsn = row.lsn;
            rec.remote_tail.insert(row.lsn, (row.epoch, obj_ref));
            prune_op_id.and_then(|op_id| rec.outbox.remove(&op_id))
        };
        if let Some((_, _, old_ref)) = pruned_old {
            let _ = self.opfs.delete_file(&old_ref.path);
        }
        Ok(())
    }

    fn save_committed_checkpoint_atomic(
        &mut self,
        scope: JournalScope,
        at_lsn: u64,
        cp: &Checkpoint,
    ) -> Result<(), JournalError> {
        {
            let guard = self.idb.inner.lock().unwrap_or_else(|p| p.into_inner());
            self.ensure_not_revoked_and_fenced(&guard, scope)?;
        }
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
        let cp_path = self.alloc_opfs_path(scope, "checkpoint");
        let cp_ref = write_immutable_verified(&mut self.opfs, cp_path, &cp_sealed)?;

        let pend_ref = match &cp.pending {
            Some(p_bytes) => {
                let p_sealed = seal_journal_blob(
                    &self.cipher_key,
                    self.rng.as_ref(),
                    scope,
                    cp.at.epoch,
                    JournalRecordKind::PendingSidecar,
                    at_lsn,
                    p_bytes,
                )?;
                let p_path = self.alloc_opfs_path(scope, "pending");
                Some(write_immutable_verified(&mut self.opfs, p_path, &p_sealed)?)
            }
            None => None,
        };

        self.check_idb_commit_fault()?;

        let (old_cp, old_pend, pruned_refs) = {
            let mut guard = self.idb.inner.lock().unwrap_or_else(|p| p.into_inner());
            self.ensure_not_revoked_and_fenced(&guard, scope)?;
            // D6: Reject older epochs AND lower checkpoint LSNs inside the write critical section.
            if let Some(existing) = guard.docs.get(&Self::doc_key(scope)) {
                let stale_epoch = cp.at.epoch < existing.epoch;
                let lower_lsn = cp.at.epoch == existing.epoch
                    && existing.checkpoint_epoch == Some(existing.epoch)
                    && existing.checkpoint_lsn.is_some_and(|l| at_lsn < l);
                if stale_epoch || lower_lsn {
                    drop(guard);
                    let _ = self.opfs.delete_file(&cp_ref.path);
                    if let Some(ref pr) = pend_ref {
                        let _ = self.opfs.delete_file(&pr.path);
                    }
                    return Err(JournalError::CorruptStorage);
                }
            }
            let rec = guard
                .docs
                .entry(Self::doc_key(scope))
                .or_insert_with(|| IdbDocRecord::new(scope));
            let old_cp = rec.checkpoint_ref.replace(cp_ref);
            let old_pend = core::mem::replace(&mut rec.pending_ref, pend_ref);
            rec.checkpoint_epoch = Some(cp.at.epoch);
            rec.checkpoint_lsn = Some(at_lsn);
            rec.epoch = cp.at.epoch;
            rec.committed_lsn = rec.committed_lsn.max(at_lsn);

            let mut pruned_refs = Vec::new();
            rec.remote_tail.retain(|&lsn, (_, r)| {
                if lsn <= at_lsn {
                    pruned_refs.push(r.path.clone());
                    false
                } else {
                    true
                }
            });
            (old_cp, old_pend, pruned_refs)
        };
        if let Some(old) = old_cp {
            let _ = self.opfs.delete_file(&old.path);
        }
        if let Some(old) = old_pend {
            let _ = self.opfs.delete_file(&old.path);
        }
        for p in pruned_refs {
            let _ = self.opfs.delete_file(&p);
        }
        Ok(())
    }

    fn save_recovery_branch(
        &mut self,
        scope: JournalScope,
        branch: &RecoveryBranchRecord,
    ) -> Result<(), JournalError> {
        {
            let guard = self.idb.inner.lock().unwrap_or_else(|p| p.into_inner());
            self.ensure_not_revoked_and_fenced(&guard, scope)?;
            if guard
                .docs
                .get(&Self::doc_key(scope))
                .is_some_and(|d| d.recovery_branches.contains_key(&branch.branch_id))
            {
                return Err(JournalError::IoFailed);
            }
        }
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
        let path = self.alloc_opfs_path(scope, "recovery");
        let obj_ref = write_immutable_verified(&mut self.opfs, path, &sealed)?;
        self.check_idb_commit_fault()?;

        let mut guard = self.idb.inner.lock().unwrap_or_else(|p| p.into_inner());
        self.ensure_not_revoked_and_fenced(&guard, scope)?;
        let rec = guard
            .docs
            .entry(Self::doc_key(scope))
            .or_insert_with(|| IdbDocRecord::new(scope));
        if rec.recovery_branches.contains_key(&branch.branch_id) {
            return Err(JournalError::IoFailed);
        }
        rec.recovery_branches.insert(
            branch.branch_id,
            (branch.old_epoch, branch.created_at_ms, obj_ref),
        );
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
        {
            let guard = self.idb.inner.lock().unwrap_or_else(|p| p.into_inner());
            self.ensure_not_revoked_and_fenced(&guard, scope)?;
        }
        let injected = self.fail_reset_stage.take();

        // 1. Write & verify encrypted recovery branch OPFS object FIRST.
        if injected == Some(IdbResetFault::BeforeBranchOpfs) {
            return Err(JournalError::IoFailed);
        }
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
        let branch_path = self.alloc_opfs_path(scope, "recovery");
        let branch_ref = write_immutable_verified(&mut self.opfs, branch_path, &branch_sealed)?;

        // 2. Write & verify new-epoch checkpoint (+ optional pending sidecar) OPFS objects.
        if injected == Some(IdbResetFault::BeforeCheckpointOpfs) {
            return Err(JournalError::IoFailed);
        }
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
        let cp_path = self.alloc_opfs_path(scope, "checkpoint");
        let cp_ref = write_immutable_verified(&mut self.opfs, cp_path, &cp_sealed)?;

        let pend_ref = match &new_checkpoint.pending {
            Some(p_bytes) => {
                let p_sealed = seal_journal_blob(
                    &self.cipher_key,
                    self.rng.as_ref(),
                    scope,
                    new_epoch,
                    JournalRecordKind::PendingSidecar,
                    new_floor_lsn,
                    p_bytes,
                )?;
                let p_path = self.alloc_opfs_path(scope, "pending");
                Some(write_immutable_verified(&mut self.opfs, p_path, &p_sealed)?)
            }
            None => None,
        };

        // 3. Commit ALL IndexedDB metadata updates in ONE atomic transaction.
        if injected == Some(IdbResetFault::BeforeIdbCommit) {
            return Err(JournalError::IoFailed);
        }
        self.check_idb_commit_fault()?;

        let to_delete = {
            let mut guard = self.idb.inner.lock().unwrap_or_else(|p| p.into_inner());
            self.ensure_not_revoked_and_fenced(&guard, scope)?;
            let rec = guard
                .docs
                .entry(Self::doc_key(scope))
                .or_insert_with(|| IdbDocRecord::new(scope));
            if rec.recovery_branches.contains_key(&branch.branch_id) {
                return Err(JournalError::IoFailed);
            }
            rec.recovery_branches.insert(
                branch.branch_id,
                (branch.old_epoch, branch.created_at_ms, branch_ref),
            );
            let mut old_paths = Vec::new();
            if let Some(old) = rec.checkpoint_ref.replace(cp_ref) {
                old_paths.push(old.path);
            }
            if let Some(old) = core::mem::replace(&mut rec.pending_ref, pend_ref) {
                old_paths.push(old.path);
            }
            for (_, r) in core::mem::take(&mut rec.remote_tail).into_values() {
                old_paths.push(r.path);
            }
            rec.outbox.retain(|_, (e, _, r)| {
                if *e <= branch.old_epoch {
                    old_paths.push(r.path.clone());
                    false
                } else {
                    true
                }
            });
            rec.epoch = new_epoch;
            rec.committed_lsn = new_floor_lsn;
            rec.peer = new_peer;
            rec.peer_counter = 0;
            rec.max_engine_clock = 0;
            rec.checkpoint_epoch = Some(new_epoch);
            rec.checkpoint_lsn = Some(new_floor_lsn);
            old_paths
        };

        // 4. Delete superseded OPFS objects ONLY after the atomic IDB transaction succeeded.
        for path in to_delete {
            let _ = self.opfs.delete_file(&path);
        }
        Ok(())
    }

    fn load_recovery_branches(
        &self,
        scope: JournalScope,
    ) -> Result<Vec<RecoveryBranchRecord>, JournalError> {
        let items: Vec<(u32, u64, OpfsObjectRef)> = {
            let guard = self.idb.inner.lock().unwrap_or_else(|p| p.into_inner());
            let Some(rec) = guard.docs.get(&Self::doc_key(scope)) else {
                return Ok(Vec::new());
            };
            let mut v: Vec<_> = rec
                .recovery_branches
                .values()
                .map(|(e, t, r)| (*e, *t, r.clone()))
                .collect();
            v.sort_by_key(|&(_, t, _)| t);
            v
        };
        let mut out = Vec::with_capacity(items.len());
        for (old_epoch, created_ms, r_ref) in items {
            let sealed = read_verified(&self.opfs, &r_ref)?;
            let plain = open_journal_blob(
                &self.cipher_key,
                scope,
                old_epoch,
                JournalRecordKind::RecoveryBranch,
                created_ms,
                &sealed,
            )?;
            let branch: RecoveryBranchRecord =
                serde_json::from_slice(&plain).map_err(|_| JournalError::CorruptStorage)?;
            out.push(branch);
        }
        Ok(out)
    }

    fn revoke_document(
        &mut self,
        scope: JournalScope,
        purge_cached_data: bool,
    ) -> Result<(), JournalError> {
        let mut to_delete = Vec::new();
        {
            let mut guard = self.idb.inner.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(rec) = guard.docs.get_mut(&Self::doc_key(scope)) {
                rec.revoked = true;
                rec.writer_lease = None;
                rec.lease_until_ms = None;
                if purge_cached_data {
                    let mut refs = BTreeSet::new();
                    rec.collect_refs(&mut refs);
                    to_delete.extend(refs);
                    rec.checkpoint_ref = None;
                    rec.pending_ref = None;
                    rec.outbox.clear();
                    rec.remote_tail.clear();
                    rec.recovery_branches.clear();
                    rec.recovery_reapplies.clear();
                }
            }
        }
        self.active_leases.remove(&scope);
        for path in to_delete {
            let _ = self.opfs.delete_file(&path);
        }
        Ok(())
    }
}
