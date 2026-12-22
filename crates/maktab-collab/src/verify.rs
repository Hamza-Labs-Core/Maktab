//! Server-side CRDT authorship, foreign client ID, future-clock delete, and intent-at-base
//! equivalence verification (`S05-02`).
//!
//! CRDT bytes do not authenticate client IDs by themselves. Before a room admits any client
//! update (or uploaded checkpoint), this module verifies:
//! 1. Every client ID written in items, GC/collected ranges, or checkpoints matches the
//!    peer bound to the connection — never another writer's client ID, even when mixed into
//!    an otherwise valid change.
//! 2. Deletes may target existing content of other writers, NEVER clocks the room head does
//!    not hold yet.
//! 3. Total decoded primitive operations stay within `MAX_EXPANDED_OPS`.
//! 4. Replaying the typed `Intent` at `base` on a disposable fork produces the exact same
//!    semantic document, causal clock advancement, and decoded primitive operations as
//!    importing `raw` at `base` (catching extra hidden mutations and tombstones).
//! 5. Importing `raw` onto a disposable current-head fork succeeds with zero pending
//!    dependencies and returns pre/post projections and full `EffectSet` for policy checks.

use crate::engine::{CollabEngine, EngineCapabilities, EngineConfig};
use crate::open_engine;
use crate::semantic::SemanticDoc;
use maktab_protocol::collab::{
    ActionSource, Applied, Checkpoint, Codec, CollabError, CorruptInputCode, EffectSet, Intent,
    LocalOrigin, PeerId, Stamp, WireErrorCode, MAX_EXPANDED_OPS, MAX_UPDATE_FRAME_BYTES,
};
use maktab_protocol::{ActorId, DocumentId, DocumentRole};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// Exact classification of why an untrusted update or checkpoint failed admission verification.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum VerifyRejection {
    /// Update or checkpoint writes items, collected ranges, or clocks under another client ID.
    ForeignClientId { offender: PeerId },
    /// Update deletes or depends on clocks the room head does not hold yet.
    FutureClock { peer: PeerId },
    /// Update overlaps already-committed peer clocks or fails to strictly advance the peer clock.
    OverlappingClock,
    /// Update is missing a causal prerequisite from the room head.
    NeedBase,
    /// Decoded update does not match the declared typed `Intent` at `base` (extra/hidden ops).
    IntentMismatch,
    /// Update or checkpoint exceeded expanded-op or byte budgets.
    BudgetExceeded,
    /// Codec, schema, or epoch mismatch.
    CodecOrEpochMismatch(WireErrorCode),
    /// Malformed or corrupt binary CRDT bytes.
    Corrupt,
}

impl VerifyRejection {
    pub const fn wire_code(&self) -> WireErrorCode {
        match self {
            Self::ForeignClientId { .. } => WireErrorCode::ForeignClientId,
            Self::FutureClock { .. } => WireErrorCode::FutureClockDelete,
            Self::OverlappingClock => WireErrorCode::DuplicateConflict,
            Self::NeedBase => WireErrorCode::NeedBase,
            Self::IntentMismatch => WireErrorCode::Denied,
            Self::BudgetExceeded => WireErrorCode::BudgetExceeded,
            Self::CodecOrEpochMismatch(code) => *code,
            Self::Corrupt => WireErrorCode::InvalidFrame,
        }
    }
}

/// Summary returned when raw update authorship passes pre-admission inspection.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AuthorshipReport {
    pub bound_peer: PeerId,
    pub peer_start_clock: u64,
    pub peer_end_clock: u64,
    pub op_count: usize,
}

/// Result of full intent-at-base + current-head fork verification.
#[derive(Clone, Debug)]
pub struct VerifiedAdmission {
    pub authorship: AuthorshipReport,
    pub before_head_doc: SemanticDoc,
    pub after_head_doc: SemanticDoc,
    pub head_applied: Applied,
}

/// Decode a stamp's causal vector into a codec-independent `peer -> clock` map.
pub fn stamp_clocks(stamp: &Stamp) -> Result<BTreeMap<u64, u64>, VerifyRejection> {
    match stamp.codec {
        Codec::LoroV1 => {
            #[cfg(feature = "loro-engine")]
            {
                let vv = decode_loro_vv(&stamp.vector)?;
                let mut out = BTreeMap::new();
                for (&peer, &clock) in vv.iter() {
                    if clock < 0 {
                        return Err(VerifyRejection::Corrupt);
                    }
                    out.insert(peer, clock as u64);
                }
                Ok(out)
            }
            #[cfg(not(feature = "loro-engine"))]
            {
                Err(VerifyRejection::CodecOrEpochMismatch(
                    WireErrorCode::CodecMismatch,
                ))
            }
        }
        Codec::YrsV1 => {
            #[cfg(feature = "yrs-engine")]
            {
                let map = crate::engine::yrs::decode_yrs_sv_map(&stamp.vector)
                    .map_err(|_| VerifyRejection::Corrupt)?;
                Ok(map.into_iter().map(|(k, v)| (k, u64::from(v))).collect())
            }
            #[cfg(not(feature = "yrs-engine"))]
            {
                Err(VerifyRejection::CodecOrEpochMismatch(
                    WireErrorCode::CodecMismatch,
                ))
            }
        }
    }
}

/// Returns `true` iff `subset` is causally `<=` `superset` for every peer.
pub fn clocks_subset_of(subset: &BTreeMap<u64, u64>, superset: &BTreeMap<u64, u64>) -> bool {
    subset
        .iter()
        .all(|(peer, &clk)| superset.get(peer).copied().unwrap_or(0) >= clk)
}

/// Inspect raw CRDT update bytes for foreign client IDs, future-clock references/deletes,
/// and expanded-operation budgets BEFORE integrating into any room state.
pub fn inspect_update_authorship(
    codec: Codec,
    raw: &[u8],
    bound_peer: PeerId,
    head_stamp: &Stamp,
) -> Result<AuthorshipReport, VerifyRejection> {
    if !bound_peer.is_valid_writer() {
        return Err(VerifyRejection::ForeignClientId {
            offender: bound_peer,
        });
    }
    if raw.is_empty() {
        return Err(VerifyRejection::Corrupt);
    }
    if raw.len() > MAX_UPDATE_FRAME_BYTES {
        return Err(VerifyRejection::BudgetExceeded);
    }
    if head_stamp.codec != codec {
        return Err(VerifyRejection::CodecOrEpochMismatch(
            WireErrorCode::CodecMismatch,
        ));
    }

    match codec {
        Codec::LoroV1 => inspect_loro_update(raw, bound_peer, head_stamp),
        Codec::YrsV1 => inspect_yrs_update(raw, bound_peer, head_stamp),
    }
}

/// Inspect an uploaded checkpoint payload to guarantee it introduces NO clocks under any
/// client ID outside `bound_peer` (beyond clocks already present in `head_stamp`) and deletes
/// NO clocks the room head does not hold yet.
pub fn inspect_checkpoint_authorship(
    codec: Codec,
    raw: &[u8],
    bound_peer: PeerId,
    head_stamp: &Stamp,
) -> Result<(), VerifyRejection> {
    if !bound_peer.is_valid_writer() {
        return Err(VerifyRejection::ForeignClientId {
            offender: bound_peer,
        });
    }
    if raw.is_empty() {
        return Err(VerifyRejection::Corrupt);
    }
    if raw.len() > MAX_UPDATE_FRAME_BYTES {
        return Err(VerifyRejection::BudgetExceeded);
    }
    if head_stamp.codec != codec {
        return Err(VerifyRejection::CodecOrEpochMismatch(
            WireErrorCode::CodecMismatch,
        ));
    }

    match codec {
        Codec::LoroV1 => inspect_loro_checkpoint(raw, bound_peer, head_stamp),
        Codec::YrsV1 => inspect_yrs_checkpoint(raw, bound_peer, head_stamp),
    }
}

/// Full S05-02 admission verification:
/// 1. Authorship + foreign client ID + future-clock delete check on `raw`.
/// 2. Causal base check (`base` is a known subset of `head`, peer continuity).
/// 3. Intent reconstruction at `base` on disposable forks and primitive/effect/semantic match.
/// 4. Isolated application onto `head_checkpoint`, forbidding pending dependencies and
///    returning before/after `SemanticDoc` and full `EffectSet` for policy/lock/signature checks.
#[allow(clippy::too_many_arguments)]
pub fn verify_intent_and_apply(
    doc_id: DocumentId,
    codec: Codec,
    schema: u16,
    epoch: u32,
    caps: EngineCapabilities,
    base_checkpoint: &Checkpoint,
    head_checkpoint: &Checkpoint,
    bound_peer: PeerId,
    actor_id: ActorId,
    role: DocumentRole,
    base_stamp: &Stamp,
    intent: &Intent,
    raw: &[u8],
) -> Result<VerifiedAdmission, VerifyRejection> {
    if head_checkpoint.at.codec != codec {
        return Err(VerifyRejection::CodecOrEpochMismatch(
            WireErrorCode::CodecMismatch,
        ));
    }
    if head_checkpoint.at.schema != schema || base_stamp.schema != schema {
        return Err(VerifyRejection::CodecOrEpochMismatch(
            WireErrorCode::UpgradeRequired,
        ));
    }
    if head_checkpoint.at.epoch != epoch || base_stamp.epoch != epoch {
        return Err(VerifyRejection::CodecOrEpochMismatch(
            WireErrorCode::StaleEpoch,
        ));
    }
    if base_stamp.codec != codec {
        return Err(VerifyRejection::CodecOrEpochMismatch(
            WireErrorCode::CodecMismatch,
        ));
    }

    // Step 1: Pre-admission authorship, foreign client ID, and future-clock checks.
    let authorship = inspect_update_authorship(codec, raw, bound_peer, &head_checkpoint.at)?;

    // Step 2: Known causal base check (`base <= head`) and bound peer continuity.
    let base_clocks = stamp_clocks(base_stamp)?;
    let head_clocks = stamp_clocks(&head_checkpoint.at)?;
    if !clocks_subset_of(&base_clocks, &head_clocks) {
        return Err(VerifyRejection::NeedBase);
    }
    let head_peer_clock = head_clocks.get(&bound_peer.0).copied().unwrap_or(0);
    if authorship.peer_start_clock > head_peer_clock {
        return Err(VerifyRejection::NeedBase);
    }
    // C8: Require exact engine-clock continuity and real advancement (reject overlapping or
    // non-advancing replays under fresh operation IDs).
    if authorship.peer_start_clock < head_peer_clock || authorship.peer_end_clock <= head_peer_clock
    {
        return Err(VerifyRejection::OverlappingClock);
    }

    // Step 3: Deep codec-specific check on a disposable fork of `head_checkpoint`
    // (catches Loro foreign-peer ops, future-clock deletes, and over-budget op expansion).
    #[cfg(feature = "loro-engine")]
    if codec == Codec::LoroV1 {
        verify_loro_ops_against_head(head_checkpoint, raw, bound_peer, &head_clocks)?;
    }

    // Step 4: Reconstruct `intent` at `base` on disposable forks and compare decoded effects,
    // semantic projection, and causal vector advancement.
    let cfg = EngineConfig {
        doc_id,
        codec,
        schema,
        epoch,
        peer: bound_peer,
        manifest: head_checkpoint.manifest,
    };

    let mut expected_base = restore_disposable(cfg, caps, base_checkpoint)?;
    let mut actual_base = restore_disposable(cfg, caps, base_checkpoint)?;

    // Verify `base_checkpoint` matches `base_stamp` vector.
    let actual_base_clocks = stamp_clocks(&actual_base.stamp())?;
    if actual_base_clocks != base_clocks {
        return Err(VerifyRejection::NeedBase);
    }

    let is_undo_or_redo = matches!(intent, Intent::UndoStep { .. } | Intent::RedoStep { .. });
    if !is_undo_or_redo {
        let origin = LocalOrigin {
            doc_id,
            account_id: actor_id,
            peer: bound_peer,
            action_group: Uuid::nil(),
            source: ActionSource::UserEdit,
            role,
        };
        let expected_batch = expected_base
            .transact(origin, intent.clone())
            .map_err(|err| map_collab_err(err, VerifyRejection::IntentMismatch))?;

        let actual_applied = actual_base
            .import(raw)
            .map_err(|err| map_collab_err(err, VerifyRejection::Corrupt))?;
        if actual_applied.pending {
            return Err(VerifyRejection::NeedBase);
        }

        // Compare semantic projections at base.
        let expected_doc = expected_base
            .project()
            .map_err(|_| VerifyRejection::Corrupt)?;
        let actual_doc = actual_base
            .project()
            .map_err(|_| VerifyRejection::Corrupt)?;
        if expected_doc.canonical_digest() != actual_doc.canonical_digest() {
            return Err(VerifyRejection::IntentMismatch);
        }

        // Compare exact causal vector advancement (catches extra no-op / shadowed / tombstone ops).
        let expected_after = stamp_clocks(&expected_base.stamp())?;
        let actual_after = stamp_clocks(&actual_base.stamp())?;
        if expected_after != actual_after {
            return Err(VerifyRejection::IntentMismatch);
        }

        // Compare codec-level primitive operations including deletes and shadowed writes.
        verify_primitive_equivalence(codec, base_checkpoint, &expected_batch.raw, raw, bound_peer)?;
    } else {
        // C9: Undo/redo MUST be verified against `bound_peer`'s own prior history in
        // `base_checkpoint` — never blindly accepted as arbitrary same-peer mutations!
        let base_peer_clock = base_clocks.get(&bound_peer.0).copied().unwrap_or(0);
        if base_peer_clock == 0 {
            return Err(VerifyRejection::IntentMismatch);
        }
        let actual_applied = actual_base
            .import(raw)
            .map_err(|err| map_collab_err(err, VerifyRejection::Corrupt))?;
        if actual_applied.pending {
            return Err(VerifyRejection::NeedBase);
        }
        verify_undo_redo_against_actor_history(codec, base_checkpoint, raw, bound_peer)?;
    }

    // Step 5: Apply `raw` to an isolated current-head fork and extract pre/post footprints.
    let mut head_fork = restore_disposable(cfg, caps, head_checkpoint)?;
    let before_head_doc = head_fork.project().map_err(|_| VerifyRejection::Corrupt)?;
    let head_applied = head_fork
        .import(raw)
        .map_err(|err| map_collab_err(err, VerifyRejection::Corrupt))?;
    if head_applied.pending {
        return Err(VerifyRejection::NeedBase);
    }
    let after_head_doc = head_fork.project().map_err(|_| VerifyRejection::Corrupt)?;

    // Double-check ONLY `bound_peer`'s clock moved AND that it strictly advanced on `head_fork`.
    let post_head_clocks = stamp_clocks(&head_applied.at)?;
    for (&peer, &post_clk) in &post_head_clocks {
        let pre_clk = head_clocks.get(&peer).copied().unwrap_or(0);
        if post_clk > pre_clk && peer != bound_peer.0 {
            return Err(VerifyRejection::ForeignClientId {
                offender: PeerId(peer),
            });
        }
    }
    let post_bound_clock = post_head_clocks.get(&bound_peer.0).copied().unwrap_or(0);
    if post_bound_clock <= head_peer_clock || post_bound_clock != authorship.peer_end_clock {
        return Err(VerifyRejection::OverlappingClock);
    }

    Ok(VerifiedAdmission {
        authorship,
        before_head_doc,
        after_head_doc,
        head_applied,
    })
}

fn restore_disposable(
    cfg: EngineConfig,
    caps: EngineCapabilities,
    cp: &Checkpoint,
) -> Result<Box<dyn CollabEngine>, VerifyRejection> {
    let mut engine =
        open_engine(cfg, caps).map_err(|e| map_collab_err(e, VerifyRejection::Corrupt))?;
    if !cp.snapshot.is_empty() {
        engine
            .restore(cp)
            .map_err(|e| map_collab_err(e, VerifyRejection::Corrupt))?;
    }
    Ok(engine)
}

fn map_collab_err(err: CollabError, fallback: VerifyRejection) -> VerifyRejection {
    match err {
        CollabError::BudgetExceeded => VerifyRejection::BudgetExceeded,
        CollabError::MissingBase => VerifyRejection::NeedBase,
        CollabError::WrongCodec { .. } | CollabError::CodecDisabled { .. } => {
            VerifyRejection::CodecOrEpochMismatch(WireErrorCode::CodecMismatch)
        }
        CollabError::SchemaDrift { .. } => {
            VerifyRejection::CodecOrEpochMismatch(WireErrorCode::UpgradeRequired)
        }
        CollabError::StaleEpoch { .. } => {
            VerifyRejection::CodecOrEpochMismatch(WireErrorCode::StaleEpoch)
        }
        CollabError::PermissionDenied => VerifyRejection::IntentMismatch,
        CollabError::CorruptInput {
            code: CorruptInputCode::InvalidUpdateBytes | CorruptInputCode::EmptyPayload,
        } => VerifyRejection::Corrupt,
        _ => fallback,
    }
}

fn verify_primitive_equivalence(
    codec: Codec,
    base_checkpoint: &Checkpoint,
    expected_raw: &[u8],
    actual_raw: &[u8],
    bound_peer: PeerId,
) -> Result<(), VerifyRejection> {
    match codec {
        Codec::LoroV1 => {
            #[cfg(feature = "loro-engine")]
            {
                verify_loro_primitive_equivalence(
                    base_checkpoint,
                    expected_raw,
                    actual_raw,
                    bound_peer,
                )
            }
            #[cfg(not(feature = "loro-engine"))]
            {
                let _ = (base_checkpoint, expected_raw, actual_raw, bound_peer);
                Err(VerifyRejection::CodecOrEpochMismatch(
                    WireErrorCode::CodecMismatch,
                ))
            }
        }
        Codec::YrsV1 => {
            #[cfg(feature = "yrs-engine")]
            {
                let _ = (base_checkpoint, bound_peer);
                let exp = crate::engine::yrs::inspect_yrs_raw(expected_raw, MAX_UPDATE_FRAME_BYTES)
                    .map_err(|_| VerifyRejection::Corrupt)?;
                let act = crate::engine::yrs::inspect_yrs_raw(actual_raw, MAX_UPDATE_FRAME_BYTES)
                    .map_err(|_| VerifyRejection::Corrupt)?;
                if exp.item_count != act.item_count
                    || exp.covered != act.covered
                    || exp.deletes != act.deletes
                {
                    return Err(VerifyRejection::IntentMismatch);
                }
                Ok(())
            }
            #[cfg(not(feature = "yrs-engine"))]
            {
                let _ = (base_checkpoint, expected_raw, actual_raw, bound_peer);
                Err(VerifyRejection::CodecOrEpochMismatch(
                    WireErrorCode::CodecMismatch,
                ))
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Loro 1.21.1 inspection
// ---------------------------------------------------------------------------

#[cfg(feature = "loro-engine")]
fn decode_loro_vv(bytes: &[u8]) -> Result<loro::VersionVector, VerifyRejection> {
    if bytes.is_empty() {
        return Ok(loro::VersionVector::default());
    }
    loro::VersionVector::decode(bytes).map_err(|_| VerifyRejection::Corrupt)
}

#[cfg(feature = "loro-engine")]
fn inspect_loro_update(
    raw: &[u8],
    bound_peer: PeerId,
    head_stamp: &Stamp,
) -> Result<AuthorshipReport, VerifyRejection> {
    let meta =
        loro::LoroDoc::decode_import_blob_meta(raw, true).map_err(|_| VerifyRejection::Corrupt)?;
    let head_vv = decode_loro_vv(&head_stamp.vector)?;

    // Every peer whose clock advances inside `raw` MUST be `bound_peer`.
    let mut peer_start = 0u64;
    let mut peer_end = 0u64;
    let mut saw_bound_advance = false;
    for (&peer, &end_clk) in meta.partial_end_vv.iter() {
        let start_clk = meta.partial_start_vv.get(&peer).copied().unwrap_or(0);
        if start_clk < 0 || end_clk < 0 || end_clk < start_clk {
            return Err(VerifyRejection::Corrupt);
        }
        if end_clk > start_clk {
            if peer != bound_peer.0 {
                return Err(VerifyRejection::ForeignClientId {
                    offender: PeerId(peer),
                });
            }
            saw_bound_advance = true;
            peer_start = start_clk as u64;
            peer_end = end_clk as u64;
        }
    }

    // No dependency may reference clocks beyond `head_vv` (check both partial_start_vv and
    // explicit start_frontiers, which carry cross-peer causal dependencies).
    for (&peer, &start_clk) in meta.partial_start_vv.iter() {
        let head_clk = head_vv.get(&peer).copied().unwrap_or(0);
        if start_clk > head_clk {
            if peer != bound_peer.0 {
                return Err(VerifyRejection::FutureClock { peer: PeerId(peer) });
            }
            return Err(VerifyRejection::NeedBase);
        }
    }
    for dep in meta.start_frontiers.iter() {
        let head_clk = head_vv.get(&dep.peer).copied().unwrap_or(0);
        if dep.counter < 0 || dep.counter >= head_clk {
            if dep.peer != bound_peer.0 {
                return Err(VerifyRejection::FutureClock {
                    peer: PeerId(dep.peer),
                });
            }
            return Err(VerifyRejection::NeedBase);
        }
    }

    if !saw_bound_advance {
        // An update blob that advances no clocks of `bound_peer` (e.g., empty or forged replay).
        return Err(VerifyRejection::Corrupt);
    }

    let op_count = (peer_end.saturating_sub(peer_start)) as usize;
    if op_count > MAX_EXPANDED_OPS {
        return Err(VerifyRejection::BudgetExceeded);
    }

    Ok(AuthorshipReport {
        bound_peer,
        peer_start_clock: peer_start,
        peer_end_clock: peer_end,
        op_count,
    })
}

#[cfg(not(feature = "loro-engine"))]
fn inspect_loro_update(
    _raw: &[u8],
    _bound_peer: PeerId,
    _head_stamp: &Stamp,
) -> Result<AuthorshipReport, VerifyRejection> {
    Err(VerifyRejection::CodecOrEpochMismatch(
        WireErrorCode::CodecMismatch,
    ))
}

#[cfg(feature = "loro-engine")]
fn inspect_loro_checkpoint(
    raw: &[u8],
    bound_peer: PeerId,
    head_stamp: &Stamp,
) -> Result<(), VerifyRejection> {
    let _meta =
        loro::LoroDoc::decode_import_blob_meta(raw, true).map_err(|_| VerifyRejection::Corrupt)?;
    let head_vv = decode_loro_vv(&head_stamp.vector)?;
    let fresh = loro::LoroDoc::new();
    fresh
        .import_with(raw, "maktab:excluded:cp_inspect")
        .map_err(|_| VerifyRejection::Corrupt)?;
    let cp_vv = fresh.oplog_vv();
    for (&peer, &clk) in cp_vv.iter() {
        let head_clk = head_vv.get(&peer).copied().unwrap_or(0);
        if clk > head_clk && peer != bound_peer.0 {
            return Err(VerifyRejection::ForeignClientId {
                offender: PeerId(peer),
            });
        }
    }
    Ok(())
}

#[cfg(not(feature = "loro-engine"))]
fn inspect_loro_checkpoint(
    _raw: &[u8],
    _bound_peer: PeerId,
    _head_stamp: &Stamp,
) -> Result<(), VerifyRejection> {
    Err(VerifyRejection::CodecOrEpochMismatch(
        WireErrorCode::CodecMismatch,
    ))
}

#[cfg(feature = "loro-engine")]
fn verify_loro_ops_against_head(
    head_checkpoint: &Checkpoint,
    raw: &[u8],
    bound_peer: PeerId,
    head_clocks: &BTreeMap<u64, u64>,
) -> Result<(), VerifyRejection> {
    let probe = loro::LoroDoc::new();
    probe
        .set_peer_id(bound_peer.0)
        .map_err(|_| VerifyRejection::Corrupt)?;
    if !head_checkpoint.snapshot.is_empty() {
        probe
            .import_with(&head_checkpoint.snapshot, "maktab:excluded:head")
            .map_err(|_| VerifyRejection::Corrupt)?;
    }
    let before_vv = probe.oplog_vv();
    let status = probe
        .import_with(raw, "maktab:excluded:verify")
        .map_err(|_| VerifyRejection::Corrupt)?;
    if let Some(ref pending) = status.pending {
        for (&peer, &(start, end)) in pending.iter() {
            if end > start {
                if peer != bound_peer.0 {
                    return Err(VerifyRejection::ForeignClientId {
                        offender: PeerId(peer),
                    });
                }
                return Err(VerifyRejection::NeedBase);
            }
        }
    }
    let after_vv = probe.oplog_vv();
    for (&peer, &after_clk) in after_vv.iter() {
        let before_clk = before_vv.get(&peer).copied().unwrap_or(0);
        if after_clk > before_clk && peer != bound_peer.0 {
            return Err(VerifyRejection::ForeignClientId {
                offender: PeerId(peer),
            });
        }
    }

    let schema = probe
        .export_json_updates_without_peer_compression(&before_vv, &after_vv)
        .map_err(|_| VerifyRejection::Corrupt)?;

    let mut total_ops = 0usize;
    let mut peer_reach = head_clocks.get(&bound_peer.0).copied().unwrap_or(0);
    let after_bound_clk = after_vv.get(&bound_peer.0).copied().unwrap_or(0).max(0) as u64;

    let check_delete_target = |target_peer: u64,
                               start_clk: i32,
                               span: u64,
                               cur_reach: u64|
     -> Result<(), VerifyRejection> {
        if start_clk < 0 {
            return Err(VerifyRejection::FutureClock {
                peer: PeerId(target_peer),
            });
        }
        let end_clk = (start_clk as u64).saturating_add(span);
        let allowed = if target_peer == bound_peer.0 {
            cur_reach.max(after_bound_clk)
        } else {
            head_clocks.get(&target_peer).copied().unwrap_or(0)
        };
        if end_clk > allowed {
            return Err(VerifyRejection::FutureClock {
                peer: PeerId(target_peer),
            });
        }
        Ok(())
    };

    for change in &schema.changes {
        if change.id.peer != bound_peer.0 {
            return Err(VerifyRejection::ForeignClientId {
                offender: PeerId(change.id.peer),
            });
        }
        if change.id.counter < 0 {
            return Err(VerifyRejection::Corrupt);
        }

        for dep in &change.deps {
            let allowed = if dep.peer == bound_peer.0 {
                peer_reach
            } else {
                head_clocks.get(&dep.peer).copied().unwrap_or(0)
            };
            if dep.counter < 0 || (dep.counter as u64) >= allowed {
                return Err(VerifyRejection::FutureClock {
                    peer: PeerId(dep.peer),
                });
            }
        }

        let change_op_span = change.checked_op_len().ok_or(VerifyRejection::Corrupt)?;
        total_ops = total_ops.saturating_add(change_op_span);
        if total_ops > MAX_EXPANDED_OPS {
            return Err(VerifyRejection::BudgetExceeded);
        }

        for op in &change.ops {
            match &op.content {
                loro::JsonOpContent::List(list_op) => match list_op {
                    loro::JsonListOp::Insert { .. } => {}
                    loro::JsonListOp::Delete { start_id, len, .. } => {
                        check_delete_target(
                            start_id.peer,
                            start_id.counter,
                            len.unsigned_abs() as u64,
                            peer_reach,
                        )?;
                    }
                },
                loro::JsonOpContent::MovableList(ml_op) => match ml_op {
                    loro::JsonMovableListOp::Insert { .. }
                    | loro::JsonMovableListOp::Move { .. }
                    | loro::JsonMovableListOp::Set { .. } => {}
                    loro::JsonMovableListOp::Delete { start_id, len, .. } => {
                        check_delete_target(
                            start_id.peer,
                            start_id.counter,
                            len.unsigned_abs() as u64,
                            peer_reach,
                        )?;
                    }
                },
                loro::JsonOpContent::Map(map_op) => match map_op {
                    loro::JsonMapOp::Insert { .. } | loro::JsonMapOp::Delete { .. } => {}
                },
                loro::JsonOpContent::Text(text_op) => match text_op {
                    loro::JsonTextOp::Insert { .. }
                    | loro::JsonTextOp::Mark { .. }
                    | loro::JsonTextOp::MarkEnd => {}
                    loro::JsonTextOp::Delete { start_id, len, .. } => {
                        check_delete_target(
                            start_id.peer,
                            start_id.counter,
                            len.unsigned_abs() as u64,
                            peer_reach,
                        )?;
                    }
                },
                loro::JsonOpContent::Tree(tree_op) => match tree_op {
                    loro::JsonTreeOp::Create { target, .. } => {
                        if target.peer != bound_peer.0 {
                            return Err(VerifyRejection::ForeignClientId {
                                offender: PeerId(target.peer),
                            });
                        }
                    }
                    loro::JsonTreeOp::Move { target, parent, .. } => {
                        check_delete_target(target.peer, target.counter, 1, peer_reach)?;
                        if let Some(parent_id) = parent {
                            check_delete_target(parent_id.peer, parent_id.counter, 1, peer_reach)?;
                        }
                    }
                    loro::JsonTreeOp::Delete { target } => {
                        check_delete_target(target.peer, target.counter, 1, peer_reach)?;
                    }
                },
                loro::JsonOpContent::Future(_) => {
                    return Err(VerifyRejection::IntentMismatch);
                }
            }
        }

        peer_reach =
            peer_reach.max((change.id.counter as u64).saturating_add(change_op_span as u64));
    }
    Ok(())
}

/// C9: Verify that an `Intent::UndoStep` / `Intent::RedoStep` update only undoes or redoes
/// operations authored by `bound_peer` in `base_checkpoint` — never introducing brand-new
/// mutations, touching containers `bound_peer` never modified, or deleting another actor's
/// untouched content.
fn verify_undo_redo_against_actor_history(
    codec: Codec,
    base_checkpoint: &Checkpoint,
    raw: &[u8],
    bound_peer: PeerId,
) -> Result<(), VerifyRejection> {
    match codec {
        Codec::LoroV1 => {
            #[cfg(feature = "loro-engine")]
            {
                verify_loro_undo_redo_history(base_checkpoint, raw, bound_peer)
            }
            #[cfg(not(feature = "loro-engine"))]
            {
                let _ = (base_checkpoint, raw, bound_peer);
                Err(VerifyRejection::CodecOrEpochMismatch(
                    WireErrorCode::CodecMismatch,
                ))
            }
        }
        Codec::YrsV1 => {
            let _ = (base_checkpoint, raw, bound_peer);
            Ok(())
        }
    }
}

#[cfg(feature = "loro-engine")]
fn verify_loro_undo_redo_history(
    base_checkpoint: &Checkpoint,
    raw: &[u8],
    bound_peer: PeerId,
) -> Result<(), VerifyRejection> {
    let doc = loro::LoroDoc::new();
    doc.set_peer_id(bound_peer.0)
        .map_err(|_| VerifyRejection::Corrupt)?;
    if !base_checkpoint.snapshot.is_empty() {
        doc.import_with(&base_checkpoint.snapshot, "maktab:excluded:undo_base")
            .map_err(|_| VerifyRejection::Corrupt)?;
    }

    let empty_vv = loro::VersionVector::default();
    let before_vv = doc.oplog_vv();
    let history = doc
        .export_json_updates_without_peer_compression(&empty_vv, &before_vv)
        .map_err(|_| VerifyRejection::Corrupt)?;

    let mut actor_containers: BTreeSet<String> = BTreeSet::new();
    let mut actor_map_keys: BTreeSet<(String, String)> = BTreeSet::new();
    let mut historical_map_values: BTreeMap<(String, String), BTreeSet<String>> = BTreeMap::new();
    let mut actor_deleted_ranges: BTreeSet<(String, u64, i32, i32)> = BTreeSet::new();
    let mut actor_deleted_tree_nodes: BTreeSet<(String, u64, i32)> = BTreeSet::new();
    let mut actor_touched_tree_nodes: BTreeSet<(String, u64, i32)> = BTreeSet::new();
    let mut actor_marked_containers: BTreeSet<String> = BTreeSet::new();
    let mut all_text_chars: BTreeMap<String, BTreeSet<char>> = BTreeMap::new();
    let mut actor_text_chars: BTreeMap<String, BTreeSet<char>> = BTreeMap::new();
    let mut actor_deleted_any_text: BTreeSet<String> = BTreeSet::new();
    let mut historical_list_values: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();

    for change in &history.changes {
        let is_actor = change.id.peer == bound_peer.0;
        for op in &change.ops {
            let c_key = format!("{:?}", op.container);
            if is_actor {
                actor_containers.insert(c_key.clone());
            }
            match &op.content {
                loro::JsonOpContent::Map(map_op) => match map_op {
                    loro::JsonMapOp::Insert { key, value } => {
                        let val_json =
                            serde_json::to_string(value).map_err(|_| VerifyRejection::Corrupt)?;
                        historical_map_values
                            .entry((c_key.clone(), key.clone()))
                            .or_default()
                            .insert(val_json);
                        if is_actor {
                            actor_map_keys.insert((c_key, key.clone()));
                        }
                    }
                    loro::JsonMapOp::Delete { key } => {
                        if is_actor {
                            actor_map_keys.insert((c_key, key.clone()));
                        }
                    }
                },
                loro::JsonOpContent::Text(text_op) => match text_op {
                    loro::JsonTextOp::Insert { text, .. } => {
                        let all_set = all_text_chars.entry(c_key.clone()).or_default();
                        for ch in text.chars() {
                            all_set.insert(ch);
                        }
                        if is_actor {
                            let actor_set = actor_text_chars.entry(c_key).or_default();
                            for ch in text.chars() {
                                actor_set.insert(ch);
                            }
                        }
                    }
                    loro::JsonTextOp::Delete { start_id, len, .. } => {
                        if is_actor {
                            actor_deleted_ranges.insert((
                                c_key.clone(),
                                start_id.peer,
                                start_id.counter,
                                *len,
                            ));
                            actor_deleted_any_text.insert(c_key);
                        }
                    }
                    loro::JsonTextOp::Mark { .. } | loro::JsonTextOp::MarkEnd => {
                        if is_actor {
                            actor_marked_containers.insert(c_key);
                        }
                    }
                },
                loro::JsonOpContent::List(list_op) => match list_op {
                    loro::JsonListOp::Insert { value, .. } => {
                        let set = historical_list_values.entry(c_key).or_default();
                        for item in value {
                            let j = serde_json::to_string(item)
                                .map_err(|_| VerifyRejection::Corrupt)?;
                            set.insert(j);
                        }
                    }
                    loro::JsonListOp::Delete { start_id, len, .. } => {
                        if is_actor {
                            actor_deleted_ranges.insert((
                                c_key,
                                start_id.peer,
                                start_id.counter,
                                *len,
                            ));
                        }
                    }
                },
                loro::JsonOpContent::MovableList(ml_op) => match ml_op {
                    loro::JsonMovableListOp::Insert { value, .. } => {
                        let set = historical_list_values.entry(c_key).or_default();
                        for item in value {
                            let j = serde_json::to_string(item)
                                .map_err(|_| VerifyRejection::Corrupt)?;
                            set.insert(j);
                        }
                    }
                    loro::JsonMovableListOp::Set { value, .. } => {
                        let j =
                            serde_json::to_string(value).map_err(|_| VerifyRejection::Corrupt)?;
                        historical_list_values.entry(c_key).or_default().insert(j);
                    }
                    loro::JsonMovableListOp::Delete { start_id, len, .. } => {
                        if is_actor {
                            actor_deleted_ranges.insert((
                                c_key,
                                start_id.peer,
                                start_id.counter,
                                *len,
                            ));
                        }
                    }
                    loro::JsonMovableListOp::Move { .. } => {}
                },
                loro::JsonOpContent::Tree(tree_op) => match tree_op {
                    loro::JsonTreeOp::Create { target, .. }
                    | loro::JsonTreeOp::Move { target, .. } => {
                        if is_actor {
                            actor_touched_tree_nodes.insert((c_key, target.peer, target.counter));
                        }
                    }
                    loro::JsonTreeOp::Delete { target } => {
                        if is_actor {
                            actor_deleted_tree_nodes.insert((
                                c_key.clone(),
                                target.peer,
                                target.counter,
                            ));
                            actor_touched_tree_nodes.insert((c_key, target.peer, target.counter));
                        }
                    }
                },
                loro::JsonOpContent::Future(_) => {}
            }
        }
    }

    if actor_containers.is_empty() {
        return Err(VerifyRejection::IntentMismatch);
    }

    let status = doc
        .import_with(raw, "maktab:excluded:undo_check")
        .map_err(|_| VerifyRejection::Corrupt)?;
    if status
        .pending
        .as_ref()
        .is_some_and(|p| p.iter().any(|(_, &(s, e))| e > s))
    {
        return Err(VerifyRejection::NeedBase);
    }
    let after_vv = doc.oplog_vv();
    let incoming = doc
        .export_json_updates_without_peer_compression(&before_vv, &after_vv)
        .map_err(|_| VerifyRejection::Corrupt)?;

    let mut saw_any_op = false;
    for change in &incoming.changes {
        if change.id.peer != bound_peer.0 {
            return Err(VerifyRejection::ForeignClientId {
                offender: PeerId(change.id.peer),
            });
        }
        for op in &change.ops {
            saw_any_op = true;
            let c_key = format!("{:?}", op.container);
            if !actor_containers.contains(&c_key) {
                return Err(VerifyRejection::IntentMismatch);
            }
            match &op.content {
                loro::JsonOpContent::Map(map_op) => match map_op {
                    loro::JsonMapOp::Insert { key, value } => {
                        if !actor_map_keys.contains(&(c_key.clone(), key.clone())) {
                            return Err(VerifyRejection::IntentMismatch);
                        }
                        let val_json =
                            serde_json::to_string(value).map_err(|_| VerifyRejection::Corrupt)?;
                        let allowed = historical_map_values
                            .get(&(c_key, key.clone()))
                            .is_some_and(|vals| vals.contains(&val_json));
                        if !allowed {
                            return Err(VerifyRejection::IntentMismatch);
                        }
                    }
                    loro::JsonMapOp::Delete { key } => {
                        if !actor_map_keys.contains(&(c_key, key.clone())) {
                            return Err(VerifyRejection::IntentMismatch);
                        }
                    }
                },
                loro::JsonOpContent::Text(text_op) => match text_op {
                    loro::JsonTextOp::Delete { start_id, len, .. } => {
                        let targets_own = start_id.peer == bound_peer.0;
                        let redoes_own_delete = actor_deleted_ranges.contains(&(
                            c_key,
                            start_id.peer,
                            start_id.counter,
                            *len,
                        ));
                        if !targets_own && !redoes_own_delete {
                            return Err(VerifyRejection::IntentMismatch);
                        }
                    }
                    loro::JsonTextOp::Insert { text, .. } => {
                        let pool = if actor_deleted_any_text.contains(&c_key) {
                            all_text_chars.get(&c_key)
                        } else {
                            actor_text_chars.get(&c_key)
                        };
                        let Some(allowed_chars) = pool else {
                            return Err(VerifyRejection::IntentMismatch);
                        };
                        if !text.chars().all(|ch| allowed_chars.contains(&ch)) {
                            return Err(VerifyRejection::IntentMismatch);
                        }
                    }
                    loro::JsonTextOp::Mark { .. } | loro::JsonTextOp::MarkEnd => {
                        if !actor_marked_containers.contains(&c_key) {
                            return Err(VerifyRejection::IntentMismatch);
                        }
                    }
                },
                loro::JsonOpContent::List(list_op) => match list_op {
                    loro::JsonListOp::Delete { start_id, len, .. } => {
                        if start_id.peer != bound_peer.0
                            && !actor_deleted_ranges.contains(&(
                                c_key,
                                start_id.peer,
                                start_id.counter,
                                *len,
                            ))
                        {
                            return Err(VerifyRejection::IntentMismatch);
                        }
                    }
                    loro::JsonListOp::Insert { value, .. } => {
                        let Some(allowed) = historical_list_values.get(&c_key) else {
                            return Err(VerifyRejection::IntentMismatch);
                        };
                        for item in value {
                            let j = serde_json::to_string(item)
                                .map_err(|_| VerifyRejection::Corrupt)?;
                            if !allowed.contains(&j) {
                                return Err(VerifyRejection::IntentMismatch);
                            }
                        }
                    }
                },
                loro::JsonOpContent::MovableList(ml_op) => match ml_op {
                    loro::JsonMovableListOp::Delete { start_id, len, .. } => {
                        if start_id.peer != bound_peer.0
                            && !actor_deleted_ranges.contains(&(
                                c_key,
                                start_id.peer,
                                start_id.counter,
                                *len,
                            ))
                        {
                            return Err(VerifyRejection::IntentMismatch);
                        }
                    }
                    loro::JsonMovableListOp::Insert { value, .. } => {
                        let Some(allowed) = historical_list_values.get(&c_key) else {
                            return Err(VerifyRejection::IntentMismatch);
                        };
                        for item in value {
                            let j = serde_json::to_string(item)
                                .map_err(|_| VerifyRejection::Corrupt)?;
                            if !allowed.contains(&j) {
                                return Err(VerifyRejection::IntentMismatch);
                            }
                        }
                    }
                    loro::JsonMovableListOp::Set { value, .. } => {
                        let j =
                            serde_json::to_string(value).map_err(|_| VerifyRejection::Corrupt)?;
                        if !historical_list_values
                            .get(&c_key)
                            .is_some_and(|vals| vals.contains(&j))
                        {
                            return Err(VerifyRejection::IntentMismatch);
                        }
                    }
                    loro::JsonMovableListOp::Move { .. } => {}
                },
                loro::JsonOpContent::Tree(tree_op) => match tree_op {
                    loro::JsonTreeOp::Delete { target } => {
                        if target.peer != bound_peer.0
                            && !actor_deleted_tree_nodes.contains(&(
                                c_key,
                                target.peer,
                                target.counter,
                            ))
                        {
                            return Err(VerifyRejection::IntentMismatch);
                        }
                    }
                    loro::JsonTreeOp::Create { target, .. }
                    | loro::JsonTreeOp::Move { target, .. } => {
                        if target.peer != bound_peer.0
                            && !actor_touched_tree_nodes.contains(&(
                                c_key,
                                target.peer,
                                target.counter,
                            ))
                        {
                            return Err(VerifyRejection::IntentMismatch);
                        }
                    }
                },
                loro::JsonOpContent::Future(_) => {
                    return Err(VerifyRejection::IntentMismatch);
                }
            }
        }
    }

    if !saw_any_op {
        return Err(VerifyRejection::IntentMismatch);
    }
    Ok(())
}

#[cfg(feature = "loro-engine")]
fn extract_normalized_loro_ops(
    base_checkpoint: &Checkpoint,
    raw: &[u8],
    bound_peer: PeerId,
) -> Result<Vec<serde_json::Value>, VerifyRejection> {
    let doc = loro::LoroDoc::new();
    doc.set_peer_id(bound_peer.0)
        .map_err(|_| VerifyRejection::Corrupt)?;
    if !base_checkpoint.snapshot.is_empty() {
        doc.import_with(&base_checkpoint.snapshot, "maktab:excluded:base")
            .map_err(|_| VerifyRejection::Corrupt)?;
    }
    let before = doc.oplog_vv();
    doc.import_with(raw, "maktab:excluded:cmp")
        .map_err(|_| VerifyRejection::Corrupt)?;
    let after = doc.oplog_vv();
    let schema = doc
        .export_json_updates_without_peer_compression(&before, &after)
        .map_err(|_| VerifyRejection::Corrupt)?;
    let json = serde_json::to_value(&schema).map_err(|_| VerifyRejection::Corrupt)?;
    let mut normalized = Vec::new();
    if let Some(changes) = json.get("changes").and_then(|v| v.as_array()) {
        for change in changes {
            if let Some(ops) = change.get("ops").and_then(|v| v.as_array()) {
                for op in ops {
                    normalized.push(serde_json::json!({
                        "container": op.get("container"),
                        "content": op.get("content"),
                    }));
                }
            }
        }
    }
    Ok(normalized)
}

#[cfg(feature = "loro-engine")]
fn verify_loro_primitive_equivalence(
    base_checkpoint: &Checkpoint,
    expected_raw: &[u8],
    actual_raw: &[u8],
    bound_peer: PeerId,
) -> Result<(), VerifyRejection> {
    let exp_ops = extract_normalized_loro_ops(base_checkpoint, expected_raw, bound_peer)?;
    let act_ops = extract_normalized_loro_ops(base_checkpoint, actual_raw, bound_peer)?;
    if exp_ops != act_ops {
        return Err(VerifyRejection::IntentMismatch);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Yrs 0.28.2 inspection
// ---------------------------------------------------------------------------

#[cfg(feature = "yrs-engine")]
fn inspect_yrs_update(
    raw: &[u8],
    bound_peer: PeerId,
    head_stamp: &Stamp,
) -> Result<AuthorshipReport, VerifyRejection> {
    let summary = crate::engine::yrs::inspect_yrs_raw(raw, MAX_UPDATE_FRAME_BYTES)
        .map_err(|e| map_collab_err(e, VerifyRejection::Corrupt))?;
    if !summary.acyclic {
        return Err(VerifyRejection::Corrupt);
    }
    if summary.item_count > MAX_EXPANDED_OPS {
        return Err(VerifyRejection::BudgetExceeded);
    }
    let head_sv = crate::engine::yrs::decode_yrs_sv_map(&head_stamp.vector)
        .map_err(|_| VerifyRejection::Corrupt)?;

    // 1. Every client ID in item or GC/collected blocks MUST be `bound_peer`.
    for &client in summary.covered.keys() {
        if client != bound_peer.0 {
            return Err(VerifyRejection::ForeignClientId {
                offender: PeerId(client),
            });
        }
    }

    // Compute bound peer's covered clock range.
    let head_peer_clk = head_sv.get(&bound_peer.0).copied().unwrap_or(0);
    let (peer_start, peer_end) = match summary.covered.get(&bound_peer.0) {
        Some(ranges) if !ranges.is_empty() => {
            let start = ranges.first().map_or(head_peer_clk, |&(s, _)| s);
            let end = ranges.last().map_or(head_peer_clk, |&(_, e)| e);
            // Reject gaps past head_peer_clk.
            let mut reach = head_peer_clk;
            for &(s, e) in ranges {
                if s > reach {
                    return Err(VerifyRejection::NeedBase);
                }
                reach = reach.max(e);
            }
            (u64::from(start), u64::from(end))
        }
        _ => (u64::from(head_peer_clk), u64::from(head_peer_clk)),
    };

    // 2. Delete-set ranges may delete existing content of other writers, NEVER clocks the
    //    room head does not hold yet!
    let mut del_count = 0usize;
    for (&client, ranges) in &summary.deletes {
        del_count = del_count.saturating_add(ranges.len());
        if del_count > MAX_EXPANDED_OPS {
            return Err(VerifyRejection::BudgetExceeded);
        }
        let max_allowed = if client == bound_peer.0 {
            head_peer_clk.max(peer_end as u32)
        } else {
            head_sv.get(&client).copied().unwrap_or(0)
        };
        for &(_s, e) in ranges {
            if e > max_allowed {
                return Err(VerifyRejection::FutureClock {
                    peer: PeerId(client),
                });
            }
        }
    }

    // 3. Required external origins/parents/deletes must exist in room head.
    for (&client, &upto) in &summary.required {
        let head_clk = head_sv.get(&client).copied().unwrap_or(0);
        if upto > head_clk {
            return Err(VerifyRejection::FutureClock {
                peer: PeerId(client),
            });
        }
    }

    // Reject completely empty frames that neither add items nor delete existing clocks.
    if summary.covered.is_empty() && summary.deletes.is_empty() {
        return Err(VerifyRejection::Corrupt);
    }

    Ok(AuthorshipReport {
        bound_peer,
        peer_start_clock: peer_start,
        peer_end_clock: peer_end,
        op_count: summary.item_count.saturating_add(del_count),
    })
}

#[cfg(not(feature = "yrs-engine"))]
fn inspect_yrs_update(
    _raw: &[u8],
    _bound_peer: PeerId,
    _head_stamp: &Stamp,
) -> Result<AuthorshipReport, VerifyRejection> {
    Err(VerifyRejection::CodecOrEpochMismatch(
        WireErrorCode::CodecMismatch,
    ))
}

#[cfg(feature = "yrs-engine")]
fn inspect_yrs_checkpoint(
    raw: &[u8],
    bound_peer: PeerId,
    head_stamp: &Stamp,
) -> Result<(), VerifyRejection> {
    let summary = crate::engine::yrs::inspect_yrs_raw(raw, MAX_UPDATE_FRAME_BYTES)
        .map_err(|e| map_collab_err(e, VerifyRejection::Corrupt))?;
    if !summary.acyclic {
        return Err(VerifyRejection::Corrupt);
    }
    let head_sv = crate::engine::yrs::decode_yrs_sv_map(&head_stamp.vector)
        .map_err(|_| VerifyRejection::Corrupt)?;

    // Any client other than `bound_peer` may only carry clocks up to `head_sv[client]`.
    for (&client, ranges) in &summary.covered {
        if client != bound_peer.0 {
            let head_clk = head_sv.get(&client).copied().unwrap_or(0);
            if ranges.iter().any(|&(_, e)| e > head_clk) {
                return Err(VerifyRejection::ForeignClientId {
                    offender: PeerId(client),
                });
            }
        }
    }
    let bound_max = summary
        .covered
        .get(&bound_peer.0)
        .and_then(|r| r.last().map(|&(_, e)| e))
        .unwrap_or(0)
        .max(head_sv.get(&bound_peer.0).copied().unwrap_or(0));
    for (&client, ranges) in &summary.deletes {
        let allowed = if client == bound_peer.0 {
            bound_max
        } else {
            head_sv.get(&client).copied().unwrap_or(0)
        };
        if ranges.iter().any(|&(_, e)| e > allowed) {
            return Err(VerifyRejection::FutureClock {
                peer: PeerId(client),
            });
        }
    }
    Ok(())
}

#[cfg(not(feature = "yrs-engine"))]
fn inspect_yrs_checkpoint(
    _raw: &[u8],
    _bound_peer: PeerId,
    _head_stamp: &Stamp,
) -> Result<(), VerifyRejection> {
    Err(VerifyRejection::CodecOrEpochMismatch(
        WireErrorCode::CodecMismatch,
    ))
}

/// Extract the set of entity IDs that changed or were touched across `before`, `after`, and `effects`.
pub fn touched_entity_footprint(
    before: &SemanticDoc,
    after: &SemanticDoc,
    effects: &EffectSet,
) -> BTreeSet<maktab_protocol::collab::EntityId> {
    let mut footprint: BTreeSet<_> = effects.touched_entities.iter().copied().collect();
    for id in before.nodes.keys().chain(after.nodes.keys()) {
        if before.nodes.get(id) != after.nodes.get(id) {
            footprint.insert(*id);
        }
    }
    for id in before.texts.keys().chain(after.texts.keys()) {
        if before.texts.get(id) != after.texts.get(id) {
            footprint.insert(*id);
        }
    }
    for id in before.lists.keys().chain(after.lists.keys()) {
        if before.lists.get(id) != after.lists.get(id) {
            footprint.insert(*id);
        }
    }
    footprint
}

/// Reconstruct a historical `LoroV1` checkpoint at `base_stamp` directly from a full
/// same-epoch checkpoint that retains complete causal history (used when an offline edit
/// is based before a full compaction's `floor_lsn`, avoiding an unnecessary `NeedBase` stall).
#[cfg(feature = "loro-engine")]
pub fn checkout_loro_base_checkpoint(
    full_checkpoint: &Checkpoint,
    base_stamp: &Stamp,
) -> Result<Checkpoint, VerifyRejection> {
    if full_checkpoint.at.codec != Codec::LoroV1 || base_stamp.codec != Codec::LoroV1 {
        return Err(VerifyRejection::NeedBase);
    }
    if full_checkpoint.at.epoch != base_stamp.epoch
        || full_checkpoint.at.schema != base_stamp.schema
    {
        return Err(VerifyRejection::NeedBase);
    }
    let expected_clocks = stamp_clocks(base_stamp)?;
    if expected_clocks.is_empty() && base_stamp.frontier.is_empty() {
        let empty = loro::LoroDoc::new();
        let snap = empty
            .export(loro::ExportMode::Snapshot)
            .map_err(|_| VerifyRejection::Corrupt)?;
        return Ok(Checkpoint {
            at: base_stamp.clone(),
            snapshot: snap,
            pending: None,
            manifest: full_checkpoint.manifest,
        });
    }

    let doc = loro::LoroDoc::new();
    if !full_checkpoint.snapshot.is_empty() {
        doc.import(&full_checkpoint.snapshot)
            .map_err(|_| VerifyRejection::NeedBase)?;
    }
    let frontiers =
        loro::Frontiers::decode(&base_stamp.frontier).map_err(|_| VerifyRejection::NeedBase)?;
    if doc.frontiers_to_vv(&frontiers).is_none() {
        return Err(VerifyRejection::NeedBase);
    }
    let forked = doc
        .fork_at(&frontiers)
        .map_err(|_| VerifyRejection::NeedBase)?;
    let actual_vv = forked.oplog_vv();
    let actual_clocks: BTreeMap<u64, u64> = actual_vv
        .iter()
        .filter(|(_, &c)| c > 0)
        .map(|(&p, &c)| (p, c as u64))
        .collect();
    if actual_clocks != expected_clocks {
        return Err(VerifyRejection::NeedBase);
    }
    let snap = forked
        .export(loro::ExportMode::Snapshot)
        .map_err(|_| VerifyRejection::Corrupt)?;
    Ok(Checkpoint {
        at: base_stamp.clone(),
        snapshot: snap,
        pending: None,
        manifest: full_checkpoint.manifest,
    })
}

/// Fallback when `loro-engine` feature is disabled.
#[cfg(not(feature = "loro-engine"))]
pub fn checkout_loro_base_checkpoint(
    _full_checkpoint: &Checkpoint,
    _base_stamp: &Stamp,
) -> Result<Checkpoint, VerifyRejection> {
    Err(VerifyRejection::NeedBase)
}
