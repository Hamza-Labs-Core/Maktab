//! Guarded full compaction and shallow epoch-transition compaction (`S05-02`).
//!
//! **Full compaction:**
//! - Triggers at configurable thresholds (default 10,000 batches or 64 MiB tail).
//! - Captures frozen head `H`, exports `ExportMode::Snapshot` + `export_pending_updates()`
//!   without any intervening edit/import.
//! - Authoritative room expects `pending == None`; unexpected `Some` blocks publication and
//!   triggers dependency repair.
//! - Restores into a fresh engine, verifies stamp, pending coverage, and canonical semantic
//!   hash.
//! - Uploads encrypted immutable blobs, verifies read-back, then CAS-updates pointer and
//!   floor for `(epoch, writer_fence)`, preserving rows above `H` and retaining the previous
//!   verified checkpoint for rollback. Never increments `epoch`.
//!
//! **Shallow epoch transition:**
//! - Explicit history-retention decision only.
//! - Requires zero pending remote operations, archives a full old-epoch checkpoint, chooses
//!   a valid common frontier `F` at or before `H`, exports `ExportMode::shallow_snapshot` at
//!   `F`, verifies fresh restore through `H`, atomically advances `epoch` and `writer_fence`,
//!   publishes checkpoint and floor, and returns `ResetPayload` to RESET every old session.
//! - Aborts cleanly before publication on any failed check.

use crate::collab::checkpoint::{
    upload_and_verify_checkpoint, CheckpointBlobStore, CheckpointCutKind, CheckpointRecord,
    RoomScope,
};
use crate::collab::crypto::RoomCipherKey;
use crate::collab::wal::{RoomRow, RoomWalStore};
use maktab_collab::engine::{CollabEngine, EngineCapabilities, EngineConfig};
use maktab_collab::open_engine;
use maktab_crypto::SecureRandom;
use maktab_protocol::collab::{
    Checkpoint, Cut, PeerId, ResetPayload, ResetReason, WireErrorCode,
    FULL_COMPACTION_BATCH_THRESHOLD, FULL_COMPACTION_TAIL_BYTES,
};
use std::collections::BTreeMap;
use uuid::Uuid;

/// Configurable compaction thresholds.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CompactionConfig {
    pub batch_threshold: u64,
    pub tail_bytes_threshold: u64,
    /// Whether to prune covered hot WAL rows after archiving/verifying.
    pub prune_covered_hot_rows: bool,
}

impl Default for CompactionConfig {
    fn default() -> Self {
        Self {
            batch_threshold: FULL_COMPACTION_BATCH_THRESHOLD,
            tail_bytes_threshold: FULL_COMPACTION_TAIL_BYTES,
            prune_covered_hot_rows: true,
        }
    }
}

/// Output of a verified full compaction.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FullCompactionResult {
    pub checkpoint: CheckpointRecord,
    pub pruned_rows: u64,
}

/// Output of a verified shallow epoch transition.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ShallowTransitionResult {
    pub archived_old_checkpoint: CheckpointRecord,
    pub shallow_checkpoint: CheckpointRecord,
    pub new_epoch: u32,
    pub new_fence: u64,
    pub reset: ResetPayload,
}

/// Returns `true` when the room's hot tail meets or exceeds compaction thresholds.
pub fn should_run_full_compaction(
    wal: &dyn RoomWalStore,
    scope: RoomScope,
    cfg: CompactionConfig,
) -> Result<bool, WireErrorCode> {
    let (batches, bytes) = wal.hot_tail_stats(scope)?;
    Ok(batches >= cfg.batch_threshold || bytes >= cfg.tail_bytes_threshold)
}

/// Execute verified full compaction on a frozen room engine at head `at_lsn`.
///
/// Preserves the active epoch and any WAL rows committed concurrently above `at_lsn`.
/// On CAS failure, deletes the staged blob (best-effort) and returns `Err(LeaseLost)`.
#[allow(clippy::too_many_arguments)]
pub fn run_full_compaction(
    wal: &dyn RoomWalStore,
    blob_store: &dyn CheckpointBlobStore,
    cipher_key: &RoomCipherKey,
    rng: &dyn SecureRandom,
    caps: EngineCapabilities,
    room: &RoomRow,
    frozen_engine: &mut dyn CollabEngine,
    at_lsn: u64,
    peer_hwm: BTreeMap<u64, u64>,
    cfg: CompactionConfig,
) -> Result<FullCompactionResult, WireErrorCode> {
    // 1. Export full snapshot + pending sidecar atomically with no intervening edit/import.
    let cp = frozen_engine
        .checkpoint(Cut::Full)
        .map_err(|_| WireErrorCode::CorruptCheckpoint)?;

    // Authoritative room MUST have zero pending remote updates.
    if cp.pending.is_some() {
        tracing::warn!(
            name: "snapshot.verify",
            codec = room.codec.as_str(),
            epoch = u64::from(room.epoch),
            fence = room.writer_fence,
            lsn = at_lsn,
            pending_count = 1u64,
            outcome = "blocked",
            reason = "missing_base",
        );
        return Err(WireErrorCode::NeedBase);
    }

    // 2. Restore into a fresh engine and verify stamp, pending coverage, and semantic hash.
    let expected_semantic = frozen_engine
        .project()
        .map_err(|_| WireErrorCode::CorruptCheckpoint)?
        .canonical_digest();
    verify_fresh_restore(room.scope, room.epoch, &cp, expected_semantic, caps)?;

    // 3. Encrypt, upload immutable blob, and verify read-back.
    let cp_id = fresh_uuid(rng)?;
    let record = upload_and_verify_checkpoint(
        blob_store,
        cipher_key,
        rng,
        room.scope,
        cp_id,
        at_lsn,
        &cp,
        peer_hwm,
        CheckpointCutKind::Full,
    )
    .map_err(|_| WireErrorCode::CorruptCheckpoint)?;

    wal.stage_checkpoint(room.scope, record.clone())?;

    // 4. CAS-publish pointer and floor for `(epoch, writer_fence)`.
    //    A failed CAS leaves a collectible staged blob and aborts cleanly.
    if let Err(err) =
        wal.cas_publish_full_checkpoint(room.scope, room.epoch, room.writer_fence, cp_id, at_lsn)
    {
        let _ = blob_store.delete_staged(&record.blob_handle);
        if let Some(ref p_handle) = record.pending_blob_handle {
            let _ = blob_store.delete_staged(p_handle);
        }
        return Err(err);
    }

    // 5. Optionally prune hot WAL rows `<= at_lsn`, preserving all rows `> at_lsn` and all receipts.
    let pruned_rows = if cfg.prune_covered_hot_rows && at_lsn > 0 {
        wal.prune_covered_changes(room.scope, room.writer_fence, at_lsn)?
    } else {
        0
    };

    tracing::info!(
        name: "snapshot.verify",
        codec = room.codec.as_str(),
        epoch = u64::from(room.epoch),
        fence = room.writer_fence,
        lsn = at_lsn,
        byte_count = record.byte_len,
        outcome = "checkpointed",
        reason = "none",
    );

    Ok(FullCompactionResult {
        checkpoint: record,
        pruned_rows,
    })
}

/// Execute an explicit shallow history-retention cut, advancing `epoch` and `writer_fence`
/// atomically and returning a `ResetPayload` for all connected old-epoch sessions.
///
/// Aborts before publication on any failed check (pending remote ops, invalid frontier,
/// unsupported engine cut, failed restore verification, or CAS fence race).
#[allow(clippy::too_many_arguments)]
pub fn run_shallow_epoch_transition(
    wal: &dyn RoomWalStore,
    blob_store: &dyn CheckpointBlobStore,
    cipher_key: &RoomCipherKey,
    rng: &dyn SecureRandom,
    caps: EngineCapabilities,
    room: &RoomRow,
    frozen_engine: &mut dyn CollabEngine,
    at_lsn: u64,
    cut_frontier: Vec<u8>,
    peer_hwm: BTreeMap<u64, u64>,
) -> Result<ShallowTransitionResult, WireErrorCode> {
    let new_epoch = room
        .epoch
        .checked_add(1)
        .ok_or(WireErrorCode::BudgetExceeded)?;

    // 1. Archive a full old-epoch checkpoint and verify zero pending remote operations.
    let full_old = frozen_engine
        .checkpoint(Cut::Full)
        .map_err(|_| WireErrorCode::CorruptCheckpoint)?;
    if full_old.pending.is_some() {
        return Err(WireErrorCode::NeedBase);
    }
    let expected_semantic = frozen_engine
        .project()
        .map_err(|_| WireErrorCode::CorruptCheckpoint)?
        .canonical_digest();
    verify_fresh_restore(room.scope, room.epoch, &full_old, expected_semantic, caps)?;

    // 2. Export shallow snapshot at common frontier `F <= H` and verify fresh restore through `H`.
    let mut shallow_cp = frozen_engine
        .checkpoint(Cut::Shallow {
            frontier: cut_frontier,
        })
        .map_err(|_| WireErrorCode::CorruptCheckpoint)?;
    if shallow_cp.pending.is_some() {
        return Err(WireErrorCode::NeedBase);
    }
    // Tag the shallow checkpoint with the new epoch before verification & upload.
    shallow_cp.at.epoch = new_epoch;
    verify_fresh_restore(room.scope, new_epoch, &shallow_cp, expected_semantic, caps)?;

    // 3. Upload both archived old-epoch full checkpoint and new-epoch shallow checkpoint.
    let archived_id = fresh_uuid(rng)?;
    let archived_record = upload_and_verify_checkpoint(
        blob_store,
        cipher_key,
        rng,
        room.scope,
        archived_id,
        at_lsn,
        &full_old,
        peer_hwm.clone(),
        CheckpointCutKind::Full,
    )
    .map_err(|_| WireErrorCode::CorruptCheckpoint)?;
    wal.stage_checkpoint(room.scope, archived_record.clone())?;

    let shallow_id = fresh_uuid(rng)?;
    let shallow_record = upload_and_verify_checkpoint(
        blob_store,
        cipher_key,
        rng,
        room.scope,
        shallow_id,
        at_lsn,
        &shallow_cp,
        peer_hwm,
        CheckpointCutKind::Shallow,
    )
    .map_err(|_| WireErrorCode::CorruptCheckpoint)?;
    wal.stage_checkpoint(room.scope, shallow_record.clone())?;

    // 4. Atomically advance epoch and writer_fence; abort & clean staged blob on race.
    let (published_epoch, published_fence) = match wal.cas_publish_shallow_epoch(
        room.scope,
        room.epoch,
        room.writer_fence,
        shallow_id,
        at_lsn,
    ) {
        Ok(res) => res,
        Err(err) => {
            let _ = blob_store.delete_staged(&shallow_record.blob_handle);
            return Err(err);
        }
    };

    tracing::info!(
        name: "epoch.reset",
        codec = room.codec.as_str(),
        epoch = u64::from(published_epoch),
        fence = published_fence,
        lsn = at_lsn,
        outcome = "checkpointed",
        reason = "none",
    );

    Ok(ShallowTransitionResult {
        archived_old_checkpoint: archived_record,
        shallow_checkpoint: shallow_record,
        new_epoch: published_epoch,
        new_fence: published_fence,
        reset: ResetPayload {
            reason: ResetReason::ShallowCompaction,
            current_epoch: published_epoch,
            checkpoint_id: shallow_id,
            floor_lsn: at_lsn,
        },
    })
}

fn verify_fresh_restore(
    scope: RoomScope,
    epoch: u32,
    cp: &Checkpoint,
    expected_semantic: maktab_protocol::collab::Digest,
    caps: EngineCapabilities,
) -> Result<(), WireErrorCode> {
    let mut fresh = open_engine(
        EngineConfig {
            doc_id: scope.doc_id,
            codec: cp.at.codec,
            schema: cp.at.schema,
            epoch,
            peer: PeerId(2),
            manifest: cp.manifest,
        },
        caps,
    )
    .map_err(|_| WireErrorCode::CorruptCheckpoint)?;
    fresh
        .restore(cp)
        .map_err(|_| WireErrorCode::CorruptCheckpoint)?;
    let restored_semantic = fresh
        .project()
        .map_err(|_| WireErrorCode::CorruptCheckpoint)?
        .canonical_digest();
    if restored_semantic != expected_semantic {
        return Err(WireErrorCode::CorruptCheckpoint);
    }
    if fresh.stamp().epoch != epoch || fresh.stamp().codec != cp.at.codec {
        return Err(WireErrorCode::CorruptCheckpoint);
    }
    Ok(())
}

fn fresh_uuid(rng: &dyn SecureRandom) -> Result<Uuid, WireErrorCode> {
    let bytes = rng.generate(16).map_err(|_| WireErrorCode::Unavailable)?;
    let arr: [u8; 16] = bytes.try_into().map_err(|_| WireErrorCode::Unavailable)?;
    Ok(Uuid::from_bytes(arr))
}
