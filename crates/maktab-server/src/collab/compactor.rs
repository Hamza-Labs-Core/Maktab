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
//! - Uploads encrypted immutable blobs outside the exclusive room section, verifies
//!   read-back, then CAS-updates pointer and floor for `(epoch, writer_fence)`, preserving
//!   rows above `H` and retaining the previous verified checkpoint AND its full replay
//!   range (`(prev_at_lsn + 1)..=head_lsn`) for rollback. Never increments `epoch`.
//! - On an uncertain CAS error (e.g., network drop after DB commit), rereads authoritative
//!   room/checkpoint state before deleting any blob, deleting only what is provably
//!   unreachable.
//!
//! **Shallow epoch transition:**
//! - Explicit history-retention decision only.
//! - Stops/drains writes, requires zero pending remote operations, archives a full
//!   old-epoch checkpoint at `H`, chooses a valid common frontier `F` at or before `H`,
//!   exports `ExportMode::shallow_snapshot` at `F`, verifies fresh restore through `H`,
//!   atomically advances `epoch` and `writer_fence` requiring exact `head_lsn = H` + live
//!   lease, publishes checkpoint and floor, and returns `ResetPayload` to RESET every old
//!   session.
//! - Aborts cleanly before publication on any failed check (including concurrent `H+1`).

use crate::collab::checkpoint::{
    upload_and_verify_checkpoint, CheckpointBlobStore, CheckpointCutKind, CheckpointRecord,
    CheckpointStatus, RoomScope,
};
use crate::collab::crypto::RoomCipherKey;
use crate::collab::wal::{FullCheckpointPublishInput, RoomRow, RoomWalStore};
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
    /// Whether to prune hot WAL rows strictly covered by the previous rollback checkpoint.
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

/// Captured, verified full snapshot prepared inside the room section so encrypted blob
/// upload and read-back verification can execute without holding the room lock.
#[derive(Clone, Debug)]
pub struct PreparedFullSnapshot {
    pub scope: RoomScope,
    pub lease_owner: Uuid,
    pub epoch: u32,
    pub writer_fence: u64,
    pub at_lsn: u64,
    pub prev_verified_checkpoint_id: Option<Uuid>,
    pub prev_rollback_at_lsn: u64,
    pub peer_hwm: BTreeMap<u64, u64>,
    pub checkpoint: Checkpoint,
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

/// Phase 1 (inside exclusive room section): export and restore-verify the full snapshot
/// at `at_lsn` without doing any blob-store I/O.
#[allow(clippy::too_many_arguments)]
pub fn prepare_full_compaction_snapshot(
    room: &RoomRow,
    lease_owner: Uuid,
    prev_verified_checkpoint_id: Option<Uuid>,
    prev_rollback_at_lsn: u64,
    frozen_engine: &mut dyn CollabEngine,
    at_lsn: u64,
    peer_hwm: BTreeMap<u64, u64>,
    caps: EngineCapabilities,
) -> Result<PreparedFullSnapshot, WireErrorCode> {
    let cp = frozen_engine
        .checkpoint(Cut::Full)
        .map_err(|_| WireErrorCode::CorruptCheckpoint)?;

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

    let expected_semantic = frozen_engine
        .project()
        .map_err(|_| WireErrorCode::CorruptCheckpoint)?
        .canonical_digest();
    verify_fresh_restore(room.scope, room.epoch, &cp, expected_semantic, caps)?;

    Ok(PreparedFullSnapshot {
        scope: room.scope,
        lease_owner,
        epoch: room.epoch,
        writer_fence: room.writer_fence,
        at_lsn,
        prev_verified_checkpoint_id,
        prev_rollback_at_lsn,
        peer_hwm,
        checkpoint: cp,
    })
}

/// Phase 2 (outside exclusive room section): encrypt, upload immutable checkpoint blobs,
/// verify read-back, stage metadata, CAS-publish pointer, and prune ONLY rows covered by
/// the previous rollback checkpoint (`<= prev_rollback_at_lsn`) so fallback always retains
/// its full replay tail.
pub fn publish_prepared_full_snapshot(
    wal: &dyn RoomWalStore,
    blob_store: &dyn CheckpointBlobStore,
    cipher_key: &RoomCipherKey,
    rng: &dyn SecureRandom,
    prepared: PreparedFullSnapshot,
    cfg: CompactionConfig,
) -> Result<FullCompactionResult, WireErrorCode> {
    let cp_id = fresh_uuid(rng)?;
    let record = upload_and_verify_checkpoint(
        blob_store,
        cipher_key,
        rng,
        prepared.scope,
        cp_id,
        prepared.at_lsn,
        &prepared.checkpoint,
        prepared.peer_hwm,
        CheckpointCutKind::Full,
    )
    .map_err(|_| WireErrorCode::CorruptCheckpoint)?;

    wal.stage_checkpoint(prepared.scope, record.clone())?;

    if let Err(err) = wal.cas_publish_full_checkpoint(FullCheckpointPublishInput {
        scope: prepared.scope,
        lease_owner: prepared.lease_owner,
        expected_epoch: prepared.epoch,
        expected_fence: prepared.writer_fence,
        prev_verified_checkpoint_id: prepared.prev_verified_checkpoint_id,
        checkpoint_id: cp_id,
        new_floor_lsn: prepared.at_lsn,
    }) {
        // NEVER delete a blob blindly on an uncertain CAS error: reread authoritative DB
        // state first and delete ONLY if provably unreachable.
        cleanup_if_provably_unreachable(wal, blob_store, prepared.scope, &record);
        return Err(err);
    }

    // Prune ONLY rows `<= prev_rollback_at_lsn` so the previous verified checkpoint's full
    // replay range `(prev_rollback_at_lsn + 1)..=head_lsn` remains intact for fallback!
    let pruned_rows = if cfg.prune_covered_hot_rows && prepared.prev_rollback_at_lsn > 0 {
        wal.prune_covered_changes(
            prepared.scope,
            prepared.writer_fence,
            prepared.prev_rollback_at_lsn,
        )?
    } else {
        0
    };

    tracing::info!(
        name: "snapshot.verify",
        codec = prepared.checkpoint.at.codec.as_str(),
        epoch = u64::from(prepared.epoch),
        fence = prepared.writer_fence,
        lsn = prepared.at_lsn,
        byte_count = record.byte_len,
        outcome = "checkpointed",
        reason = "none",
    );

    Ok(FullCompactionResult {
        checkpoint: record,
        pruned_rows,
    })
}

/// Execute verified full compaction on a frozen room engine at head `at_lsn`.
///
/// Preserves the active epoch, any WAL rows committed concurrently above `at_lsn`, and
/// the previous verified checkpoint's full replay range.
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
    // The current active checkpoint on `room` will become `prev_checkpoint_id` after CAS.
    let prev_rollback_at_lsn = match room.checkpoint_id {
        Some(cur_id) => wal
            .load_checkpoint(room.scope, cur_id)?
            .map(|c| c.at_lsn)
            .unwrap_or(0),
        None => 0,
    };
    let lease_owner = room.lease_owner.ok_or(WireErrorCode::LeaseLost)?;
    let prepared = prepare_full_compaction_snapshot(
        room,
        lease_owner,
        room.checkpoint_id,
        prev_rollback_at_lsn,
        frozen_engine,
        at_lsn,
        peer_hwm,
        caps,
    )?;
    publish_prepared_full_snapshot(wal, blob_store, cipher_key, rng, prepared, cfg)
}

/// Execute an explicit shallow history-retention cut, requiring exact `head_lsn = at_lsn`
/// and a live lease on `(lease_owner, room.writer_fence)`, advancing `epoch` and
/// `writer_fence` atomically, and returning a `ResetPayload` for all connected old-epoch
/// sessions.
///
/// Aborts before publication on any failed check (pending remote ops, invalid frontier,
/// unsupported engine cut, failed restore verification, or concurrent `H+1` commit / fence
/// race). On uncertain CAS errors, never deletes blobs that the DB may now reference.
#[allow(clippy::too_many_arguments)]
pub fn run_shallow_epoch_transition(
    wal: &dyn RoomWalStore,
    blob_store: &dyn CheckpointBlobStore,
    cipher_key: &RoomCipherKey,
    rng: &dyn SecureRandom,
    caps: EngineCapabilities,
    room: &RoomRow,
    lease_owner: Uuid,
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

    // 4. Atomically advance epoch and writer_fence requiring exact `head_lsn = at_lsn` and
    //    live lease; on error, reread authoritative DB state before cleaning any staged blob.
    let (published_epoch, published_fence) = match wal.cas_publish_shallow_epoch(
        room.scope,
        lease_owner,
        room.epoch,
        room.writer_fence,
        at_lsn,
        archived_id,
        shallow_id,
    ) {
        Ok(res) => res,
        Err(err) => {
            cleanup_if_provably_unreachable(wal, blob_store, room.scope, &shallow_record);
            cleanup_if_provably_unreachable(wal, blob_store, room.scope, &archived_record);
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

/// Reread authoritative DB state after a failed/uncertain CAS publication and delete staged
/// blobs ONLY if the checkpoint is provably unreachable (DB readable, room does not point
/// to it as active or previous, and checkpoint row is still `Staged` or absent).
fn cleanup_if_provably_unreachable(
    wal: &dyn RoomWalStore,
    blob_store: &dyn CheckpointBlobStore,
    scope: RoomScope,
    record: &CheckpointRecord,
) {
    let Ok(Some(fresh_room)) = wal.load_room(scope) else {
        // DB unreachable or uncertain: NEVER delete a blob the DB might now point to.
        return;
    };
    if fresh_room.checkpoint_id == Some(record.checkpoint_id)
        || fresh_room.prev_checkpoint_id == Some(record.checkpoint_id)
    {
        return;
    }
    match wal.load_checkpoint(scope, record.checkpoint_id) {
        Ok(Some(cp)) if cp.status != CheckpointStatus::Staged => {
            // Verified or archived in DB: keep blob!
        }
        Ok(_) => {
            // Provably unreachable staged blob: safe to reclaim.
            let _ = blob_store.delete_staged(&record.blob_handle);
            if let Some(ref p_handle) = record.pending_blob_handle {
                let _ = blob_store.delete_staged(p_handle);
            }
        }
        Err(_) => {
            // DB unreachable: fail safe by preserving the blob.
        }
    }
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
