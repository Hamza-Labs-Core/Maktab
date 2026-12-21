//! Web encrypted offline journal combining one atomic IndexedDB metadata transaction with
//! pre-verified immutable OPFS payload objects (`S05-02`).
//!
//! Write ordering invariant:
//! 1. Seal payload with authenticated `MKS1` envelope.
//! 2. Write and verify immutable OPFS object (length + SHA-256 read-back).
//! 3. Commit IndexedDB metadata + `OpfsObjectRef` in ONE atomic transaction.
//! 4. If step 3 fails (crash/quota/abort), the metadata remains untouched and the orphan
//!    OPFS object is reclaimed on [`IndexedDbOpfsJournal::recover_unreferenced_opfs`].

use crate::journal::opfs::{
    gc_unreferenced_opfs, read_verified, write_immutable_verified, OpfsBackend, OpfsObjectRef,
};
use crate::journal::{
    open_journal_blob, seal_journal_blob, CommittedRemoteRow, DurableDocState, JournalCipherKey,
    JournalError, JournalRecordKind, JournalScope, OfflineJournal, OutboxEntry, OutboxState,
    RecoveryBranchRecord,
};
use maktab_crypto::SecureRandom;
use maktab_protocol::collab::{Checkpoint, PeerId};
use maktab_protocol::OperationId;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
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
    checkpoint_epoch: Option<u32>,
    checkpoint_lsn: Option<u64>,
    checkpoint_ref: Option<OpfsObjectRef>,
    pending_ref: Option<OpfsObjectRef>,
    outbox: BTreeMap<OperationId, (u32, u64, OpfsObjectRef)>,
    remote_tail: BTreeMap<u64, (u32, OpfsObjectRef)>,
    recovery_branches: BTreeMap<Uuid, (u32, u64, OpfsObjectRef)>,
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
            checkpoint_epoch: None,
            checkpoint_lsn: None,
            checkpoint_ref: None,
            pending_ref: None,
            outbox: BTreeMap::new(),
            remote_tail: BTreeMap::new(),
            recovery_branches: BTreeMap::new(),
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

/// Atomic IndexedDB + OPFS encrypted offline journal.
pub struct IndexedDbOpfsJournal<B: OpfsBackend> {
    opfs: B,
    docs: BTreeMap<(Uuid, &'static str, Uuid), IdbDocRecord>,
    cipher_key: JournalCipherKey,
    rng: Arc<dyn SecureRandom>,
    next_object_seq: u64,
    /// Fault injection: simulate an IndexedDB transaction failure AFTER OPFS objects were
    /// written and verified (leaving unreferenced OPFS objects to be recovered).
    pub fail_next_idb_commit: bool,
}

impl<B: OpfsBackend> IndexedDbOpfsJournal<B> {
    pub fn new(opfs: B, cipher_key: JournalCipherKey, rng: Arc<dyn SecureRandom>) -> Self {
        Self {
            opfs,
            docs: BTreeMap::new(),
            cipher_key,
            rng,
            next_object_seq: 1,
            fail_next_idb_commit: false,
        }
    }

    pub fn opfs(&self) -> &B {
        &self.opfs
    }

    pub fn opfs_mut(&mut self) -> &mut B {
        &mut self.opfs
    }

    /// Reclaim any unreferenced OPFS objects left behind by interrupted writes or crashes.
    pub fn recover_unreferenced_opfs(&mut self) -> Result<usize, JournalError> {
        let mut live = BTreeSet::new();
        for doc in self.docs.values() {
            doc.collect_refs(&mut live);
        }
        gc_unreferenced_opfs(&mut self.opfs, &live)
    }

    fn doc_key(scope: JournalScope) -> (Uuid, &'static str, Uuid) {
        (scope.account_id.0, scope.region.as_str(), scope.doc_id.0)
    }

    fn alloc_opfs_path(&mut self, scope: JournalScope, tag: &str) -> String {
        let seq = self.next_object_seq;
        self.next_object_seq = seq.saturating_add(1);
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

    fn ensure_not_revoked(&self, scope: JournalScope) -> Result<(), JournalError> {
        if self
            .docs
            .get(&Self::doc_key(scope))
            .is_some_and(|d| d.revoked)
        {
            return Err(JournalError::Revoked);
        }
        Ok(())
    }
}

impl<B: OpfsBackend> OfflineJournal for IndexedDbOpfsJournal<B> {
    fn load_doc(&self, scope: JournalScope) -> Result<Option<DurableDocState>, JournalError> {
        let Some(rec) = self.docs.get(&Self::doc_key(scope)) else {
            return Ok(None);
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
        self.ensure_not_revoked(scope)?;
        self.check_idb_commit_fault()?;
        let rec = self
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
        self.ensure_not_revoked(scope)?;
        let rec = self
            .docs
            .entry(Self::doc_key(scope))
            .or_insert_with(|| IdbDocRecord::new(scope));
        if let Some(cur) = rec.writer_lease {
            if cur != lease_id {
                return Err(JournalError::LeaseConflict);
            }
        }
        rec.writer_lease = Some(lease_id);
        Ok(())
    }

    fn release_writer_lease(
        &mut self,
        scope: JournalScope,
        lease_id: Uuid,
    ) -> Result<(), JournalError> {
        if let Some(rec) = self.docs.get_mut(&Self::doc_key(scope)) {
            if rec.writer_lease == Some(lease_id) {
                rec.writer_lease = None;
            }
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
        self.ensure_not_revoked(scope)?;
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
        // Write and verify immutable OPFS object BEFORE referencing it in IndexedDB.
        let obj_ref = write_immutable_verified(&mut self.opfs, path, &sealed)?;
        self.check_idb_commit_fault()?;

        let rec = self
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

    fn update_outbox_state(
        &mut self,
        scope: JournalScope,
        op_id: OperationId,
        state: OutboxState,
    ) -> Result<(), JournalError> {
        self.ensure_not_revoked(scope)?;
        let Some((o_epoch, o_seq, old_ref)) = self
            .docs
            .get(&Self::doc_key(scope))
            .and_then(|d| d.outbox.get(&op_id).cloned())
        else {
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
        if let Some(rec) = self.docs.get_mut(&Self::doc_key(scope)) {
            rec.outbox
                .insert(op_id, (entry.epoch, entry.local_seq, new_ref));
        }
        let _ = self.opfs.delete_file(&old_ref.path);
        Ok(())
    }

    fn prune_outbox_entry(
        &mut self,
        scope: JournalScope,
        op_id: OperationId,
    ) -> Result<(), JournalError> {
        let old = self
            .docs
            .get_mut(&Self::doc_key(scope))
            .and_then(|d| d.outbox.remove(&op_id));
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
        self.ensure_not_revoked(scope)?;
        let cur_lsn = self
            .docs
            .get(&Self::doc_key(scope))
            .map_or(0, |d| d.committed_lsn);
        if row.lsn <= cur_lsn {
            return Ok(());
        }
        if row.lsn != cur_lsn + 1 {
            return Err(JournalError::CorruptStorage);
        }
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
        let obj_ref = write_immutable_verified(&mut self.opfs, path, &sealed)?;
        self.check_idb_commit_fault()?;

        let rec = self
            .docs
            .entry(Self::doc_key(scope))
            .or_insert_with(|| IdbDocRecord::new(scope));
        rec.epoch = row.epoch;
        rec.committed_lsn = row.lsn;
        rec.remote_tail.insert(row.lsn, (row.epoch, obj_ref));
        Ok(())
    }

    fn save_committed_checkpoint_atomic(
        &mut self,
        scope: JournalScope,
        at_lsn: u64,
        cp: &Checkpoint,
    ) -> Result<(), JournalError> {
        self.ensure_not_revoked(scope)?;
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

        let rec = self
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
        self.ensure_not_revoked(scope)?;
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

        let rec = self
            .docs
            .entry(Self::doc_key(scope))
            .or_insert_with(|| IdbDocRecord::new(scope));
        rec.recovery_branches.insert(
            branch.branch_id,
            (branch.old_epoch, branch.created_at_ms, obj_ref),
        );
        Ok(())
    }

    fn load_recovery_branches(
        &self,
        scope: JournalScope,
    ) -> Result<Vec<RecoveryBranchRecord>, JournalError> {
        let Some(rec) = self.docs.get(&Self::doc_key(scope)) else {
            return Ok(Vec::new());
        };
        let mut items: Vec<(u32, u64, &OpfsObjectRef)> = rec
            .recovery_branches
            .values()
            .map(|(e, t, r)| (*e, *t, r))
            .collect();
        items.sort_by_key(|&(_, t, _)| t);
        let mut out = Vec::with_capacity(items.len());
        for (old_epoch, created_ms, r_ref) in items {
            let sealed = read_verified(&self.opfs, r_ref)?;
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
        if let Some(rec) = self.docs.get_mut(&Self::doc_key(scope)) {
            rec.revoked = true;
            rec.writer_lease = None;
            if purge_cached_data {
                let mut refs = BTreeSet::new();
                rec.collect_refs(&mut refs);
                to_delete.extend(refs);
                rec.checkpoint_ref = None;
                rec.pending_ref = None;
                rec.outbox.clear();
                rec.remote_tail.clear();
                rec.recovery_branches.clear();
            }
        }
        for path in to_delete {
            let _ = self.opfs.delete_file(&path);
        }
        Ok(())
    }
}
