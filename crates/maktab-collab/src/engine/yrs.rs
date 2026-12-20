//! Fallback `CollabEngine` adapter backed by Yrs `=0.28.2` (`Codec::YrsV1`).
//!
//! Emulates `MovableTree` and `MovableList` via immutable placement records keyed canonically by
//! `{entity}:{rank:016x}:{peer:016x}:{counter:016x}` and replayed in Kleppmann
//! `(rank, peer, counter, entity, key)` order with cycle-skip (a move that would close a cycle
//! is skipped so the entity retains its previous applied parent and fractional `order_key`;
//! this refines the original S05-01 "detach lowest-ranked edge" wording while preserving all
//! unresolved inputs for replay). Local placement and list writes advance causal
//! `rank = max_rank + 1` (checked, never saturating), remote imports validate canonical keys,
//! bounded rank windows, and bounded Kleppmann suffix replay depth before mutating live state,
//! deleted parents hide their descendant subtrees, and siblings sort by `(order_key, entity_id)`.
//! Preserves delete sets (`skip_gc: true`), enforces strict count and byte caps on pending
//! updates, runs `Intent::Compound` inside one single Yrs transaction, and returns
//! `CollabError::UnsupportedCut` for shallow cuts.

use crate::engine::{
    scalar_to_utf8_offset, validate_intent_read_only, validate_local_origin, validate_stamp_compat,
    CollabEngine, EngineConfig, IntentQuery, PreparedKind, PreparedTransaction, Result,
};
use crate::identity::{mint_op_id, MAX_WRITER_PEER_ID};
use crate::semantic::{coalesce_runs, RichTextRun, SemanticDoc, SemanticListItem, SemanticNode};
use crate::undo::ScopedUndoTracker;
use maktab_protocol::collab::{
    Applied, Batch, Checkpoint, Codec, CollabError, CorruptInputCode, Cut, Digest, Effect,
    EffectKind, EffectSet, EntityId, Intent, IntentErrorCode, LocalOrigin, PeerId, Stamp,
    UndoBlockReason, MAX_UPDATE_FRAME_BYTES,
};
use maktab_protocol::DocumentId;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use uuid::Uuid;
use yrs::types::text::YChange;
use yrs::types::{Attrs, EntryChange};
use yrs::undo::{Options as UndoOptions, UndoManager};
use yrs::updates::decoder::Decode;
use yrs::updates::encoder::Encode;
use yrs::{
    Any, ClientID, Doc, GetString, Map, MapRef, Observable, OffsetKind, Options as DocOptions,
    Origin, Out, ReadTxn, StateVector, Text, Transact, TransactionMut, Update,
};

const LOCAL_ORIGIN: &[u8] = b"maktab:local";
const EXCLUDED_ORIGIN: &[u8] = b"maktab:excluded";
const REMOTE_ORIGIN: &[u8] = b"maktab:remote";
const IMPORT_OBSERVER_KEY: &[u8] = b"maktab:import_obs";

/// Hard upper bound on buffered unresolved pending updates in `YrsEngine`.
pub const MAX_YRS_PENDING_UPDATES: usize = 256;
/// Hard upper bound on total buffered bytes across pending updates in `YrsEngine` (4 MiB).
pub const MAX_YRS_PENDING_BYTES: usize = 4 * 1024 * 1024;
/// Maximum valid placement/list rank (`2^53 - 1`, matching `MAX_WRITER_PEER_ID`).
const MAX_PLACEMENT_RANK: u64 = MAX_WRITER_PEER_ID;
/// Maximum forward rank jump accepted above the local max rank on a remote import (`2^32`).
const MAX_PLACEMENT_RANK_WINDOW: u64 = 1u64 << 32;
/// Maximum number of existing placement records undone/redone by a Kleppmann suffix replay.
const MAX_KLEPPMANN_REPLAY_OPS: usize = 2_048;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
struct PlacementRecord {
    entity: EntityId,
    parent: Option<EntityId>,
    order_key: String,
    rank: u64,
    peer: u64,
    counter: u64,
    deleted: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
struct ListClaim {
    list_id: EntityId,
    item_id: EntityId,
    order_key: String,
    value: String,
    rank: u64,
    peer: u64,
    counter: u64,
    deleted: bool,
}

#[derive(Clone, Debug)]
struct PlacementChange {
    key: String,
    old: Option<PlacementRecord>,
    new: Option<PlacementRecord>,
}

#[derive(Clone, Debug)]
struct ListClaimChange {
    key: String,
    old: Option<ListClaim>,
    new: Option<ListClaim>,
}

#[derive(Default)]
struct YrsCacheDelta {
    placements: Vec<PlacementChange>,
    list_claims: Vec<ListClaimChange>,
}

type SharedCacheDelta = Arc<Mutex<YrsCacheDelta>>;

#[derive(Default)]
struct YrsImportCollector {
    attr_entities: BTreeSet<EntityId>,
    new_texts: BTreeSet<EntityId>,
    text_edits: BTreeSet<EntityId>,
}

type SharedImportCollector = Arc<Mutex<Option<YrsImportCollector>>>;

struct PendingYrsFrame {
    raw: Vec<u8>,
    lower: StateVector,
    upper: StateVector,
}

#[derive(Default)]
struct YrsDeltaEffects {
    tree_effects: Vec<(EntityId, EffectKind)>,
    created_or_deleted: BTreeSet<EntityId>,
    list_changed: BTreeSet<EntityId>,
}

type PlacementOpKey = (u64, u64, u64, EntityId, String);

#[derive(Clone, Debug)]
struct PlacementLogEntry {
    record: PlacementRecord,
    prev_applied: Option<PlacementRecord>,
    was_applied: bool,
}

fn canonical_placement_key(rec: &PlacementRecord) -> String {
    format!(
        "{}:{:016x}:{:016x}:{:016x}",
        rec.entity.0, rec.rank, rec.peer, rec.counter
    )
}

fn canonical_list_claim_key(claim: &ListClaim) -> String {
    format!(
        "{}:{}:{:016x}:{:016x}:{:016x}",
        claim.list_id.0, claim.item_id.0, claim.rank, claim.peer, claim.counter
    )
}

fn placement_op_key(rec: &PlacementRecord, key: &str) -> PlacementOpKey {
    (rec.rank, rec.peer, rec.counter, rec.entity, key.to_string())
}

fn checked_next_rank(max_rank: u64) -> Result<u64> {
    let next = max_rank.checked_add(1).ok_or(CollabError::BudgetExceeded)?;
    if next > MAX_PLACEMENT_RANK {
        return Err(CollabError::BudgetExceeded);
    }
    Ok(next)
}

#[derive(Clone, Debug)]
enum RawPlacementEvent {
    Inserted {
        key: String,
        record: Option<PlacementRecord>,
    },
    Updated {
        key: String,
        old: Option<PlacementRecord>,
        new: Option<PlacementRecord>,
    },
    Removed {
        key: String,
        old: Option<PlacementRecord>,
    },
}

#[derive(Clone, Debug)]
enum RawListClaimEvent {
    Inserted {
        key: String,
        claim: Option<ListClaim>,
    },
    Updated {
        key: String,
        new: Option<ListClaim>,
    },
}

#[derive(Default)]
struct TxShadowProbe {
    placements: Vec<RawPlacementEvent>,
    list_claims: Vec<RawListClaimEvent>,
}

type SharedTxShadowProbe = Arc<Mutex<Option<TxShadowProbe>>>;

fn validate_placement_record_strict(
    key: &str,
    rec: &PlacementRecord,
    max_allowed_rank: u64,
) -> Result<()> {
    if rec.peer == 0 || rec.peer > MAX_WRITER_PEER_ID {
        return Err(CollabError::CorruptInput {
            code: CorruptInputCode::InvalidUpdateBytes,
        });
    }
    if rec.rank > MAX_PLACEMENT_RANK || rec.rank > max_allowed_rank {
        return Err(CollabError::CorruptInput {
            code: CorruptInputCode::InvalidUpdateBytes,
        });
    }
    if key != canonical_placement_key(rec) {
        return Err(CollabError::CorruptInput {
            code: CorruptInputCode::InvalidUpdateBytes,
        });
    }
    Ok(())
}

fn validate_list_claim_strict(key: &str, claim: &ListClaim, max_allowed_rank: u64) -> Result<()> {
    if claim.peer == 0 || claim.peer > MAX_WRITER_PEER_ID {
        return Err(CollabError::CorruptInput {
            code: CorruptInputCode::InvalidUpdateBytes,
        });
    }
    if claim.rank > MAX_PLACEMENT_RANK || claim.rank > max_allowed_rank {
        return Err(CollabError::CorruptInput {
            code: CorruptInputCode::InvalidUpdateBytes,
        });
    }
    if key != canonical_list_claim_key(claim) {
        return Err(CollabError::CorruptInput {
            code: CorruptInputCode::InvalidUpdateBytes,
        });
    }
    Ok(())
}

fn validate_shadow_probe(probe: &TxShadowProbe, cache: &YrsResolvedCache) -> Result<()> {
    let max_allowed_placement_rank = cache
        .max_placement_rank()
        .saturating_add(MAX_PLACEMENT_RANK_WINDOW)
        .min(MAX_PLACEMENT_RANK);
    let max_allowed_list_rank = cache
        .max_list_rank()
        .saturating_add(MAX_PLACEMENT_RANK_WINDOW)
        .min(MAX_PLACEMENT_RANK);
    let mut min_op_key: Option<PlacementOpKey> = None;

    for ev in &probe.placements {
        match ev {
            RawPlacementEvent::Inserted { key, record } => {
                let rec = record.as_ref().ok_or(CollabError::CorruptInput {
                    code: CorruptInputCode::InvalidUpdateBytes,
                })?;
                validate_placement_record_strict(key, rec, max_allowed_placement_rank)?;
                let k = placement_op_key(rec, key);
                min_op_key = Some(match min_op_key {
                    None => k,
                    Some(m) => m.min(k),
                });
            }
            RawPlacementEvent::Updated { key, old, new } => {
                let rec = new.as_ref().ok_or(CollabError::CorruptInput {
                    code: CorruptInputCode::InvalidUpdateBytes,
                })?;
                validate_placement_record_strict(key, rec, max_allowed_placement_rank)?;
                if let Some(old_rec) = old {
                    let ok = placement_op_key(old_rec, key);
                    min_op_key = Some(match min_op_key {
                        None => ok,
                        Some(m) => m.min(ok),
                    });
                }
                let nk = placement_op_key(rec, key);
                min_op_key = Some(match min_op_key {
                    None => nk,
                    Some(m) => m.min(nk),
                });
            }
            RawPlacementEvent::Removed { key, old } => {
                if let Some(old_rec) = old {
                    let ok = placement_op_key(old_rec, key);
                    min_op_key = Some(match min_op_key {
                        None => ok,
                        Some(m) => m.min(ok),
                    });
                }
            }
        }
    }

    for ev in &probe.list_claims {
        match ev {
            RawListClaimEvent::Inserted { key, claim } => {
                let c = claim.as_ref().ok_or(CollabError::CorruptInput {
                    code: CorruptInputCode::InvalidUpdateBytes,
                })?;
                validate_list_claim_strict(key, c, max_allowed_list_rank)?;
            }
            RawListClaimEvent::Updated { key, new } => {
                let c = new.as_ref().ok_or(CollabError::CorruptInput {
                    code: CorruptInputCode::InvalidUpdateBytes,
                })?;
                validate_list_claim_strict(key, c, max_allowed_list_rank)?;
            }
        }
    }

    if let Some(ref start_key) = min_op_key {
        if cache.replay_suffix_exceeds_budget(start_key) {
            return Err(CollabError::BudgetExceeded);
        }
    }
    Ok(())
}

fn validate_doc_maps_strict(
    doc: &Doc,
    max_allowed_placement_rank: u64,
    max_allowed_list_rank: u64,
    replay_check_cache: Option<&YrsResolvedCache>,
) -> Result<()> {
    let tp = doc.get_or_insert_map("tree_placements");
    let lc = doc.get_or_insert_map("list_claims");
    let txn = doc.transact();
    let mut min_op_key: Option<PlacementOpKey> = None;

    for (k, v) in tp.iter(&txn) {
        let rec = parse_placement_out(&v).ok_or(CollabError::CorruptInput {
            code: CorruptInputCode::InvalidUpdateBytes,
        })?;
        validate_placement_record_strict(k, &rec, max_allowed_placement_rank)?;
        if replay_check_cache.is_some() {
            let op_key = placement_op_key(&rec, k);
            min_op_key = Some(match min_op_key {
                None => op_key,
                Some(m) => m.min(op_key),
            });
        }
    }

    for (k, v) in lc.iter(&txn) {
        let claim = parse_list_claim_out(&v).ok_or(CollabError::CorruptInput {
            code: CorruptInputCode::InvalidUpdateBytes,
        })?;
        validate_list_claim_strict(k, &claim, max_allowed_list_rank)?;
    }

    if let (Some(cache), Some(ref start_key)) = (replay_check_cache, min_op_key) {
        if cache.replay_suffix_exceeds_budget(start_key) {
            return Err(CollabError::BudgetExceeded);
        }
    }
    Ok(())
}

fn validate_raw_update_in_empty_probe(
    raw: &[u8],
    max_allowed_placement_rank: u64,
    max_allowed_list_rank: u64,
    replay_check_cache: Option<&YrsResolvedCache>,
) -> Result<()> {
    let upd = decode_yrs_update_v1_bounded(raw)?;
    let probe = init_yrs_doc_only(ClientID::new(1));
    probe
        .transact_mut_with(REMOTE_ORIGIN)
        .apply_update(upd)
        .map_err(|_| CollabError::CorruptInput {
            code: CorruptInputCode::InvalidUpdateBytes,
        })?;
    validate_doc_maps_strict(
        &probe,
        max_allowed_placement_rank,
        max_allowed_list_rank,
        replay_check_cache,
    )
}

/// Incrementally maintained Kleppmann movable-tree & list state for O(suffix)/O(touched)
/// remote import diffs. Replays placement records in `(rank, peer, counter, entity, key)` order
/// with cycle-skip (exact Kleppmann undo-do-redo over the affected suffix).
#[derive(Clone, Debug, Default)]
struct YrsResolvedCache {
    records_by_key: BTreeMap<String, PlacementRecord>,
    log: BTreeMap<PlacementOpKey, PlacementLogEntry>,
    applied: BTreeMap<EntityId, PlacementRecord>,
    applied_children: BTreeMap<EntityId, BTreeSet<EntityId>>,
    resolved_nodes: BTreeMap<EntityId, (Option<EntityId>, String)>,
    /// Resolved sibling sets keyed by resolved parent, ordered by `(order_key, entity_id)`,
    /// so same-parent `order_key` rewrites that do not change relative sibling order among
    /// surviving siblings emit no spurious `NodeMove`.
    resolved_children: BTreeMap<Option<EntityId>, BTreeSet<(String, EntityId)>>,
    /// Detached orphan nodes indexed by their missing applied parent so a delta only re-seeds
    /// orphans whose parent enters `component`.
    orphan_parent: BTreeMap<EntityId, EntityId>,
    orphans_by_parent: BTreeMap<EntityId, BTreeSet<EntityId>>,
    list_claims_by_list: BTreeMap<EntityId, BTreeMap<String, ListClaim>>,
    resolved_lists: BTreeMap<EntityId, Vec<(EntityId, String, String)>>,
    max_list_rank: u64,
}

impl YrsResolvedCache {
    fn max_placement_rank(&self) -> u64 {
        self.log.last_key_value().map_or(0, |(k, _)| k.0)
    }

    fn max_list_rank(&self) -> u64 {
        self.max_list_rank
    }

    fn replay_suffix_exceeds_budget(&self, start_key: &PlacementOpKey) -> bool {
        self.log
            .range(start_key.clone()..)
            .take(MAX_KLEPPMANN_REPLAY_OPS + 1)
            .count()
            > MAX_KLEPPMANN_REPLAY_OPS
    }
    fn from_doc(doc: &Doc) -> Self {
        let mut cache = Self::default();
        let tp = doc.get_or_insert_map("tree_placements");
        let lc = doc.get_or_insert_map("list_claims");
        let txn = doc.transact();
        let mut delta = YrsCacheDelta::default();
        for (k, v) in tp.iter(&txn) {
            if let Out::Any(Any::String(s)) = v {
                if let Ok(rec) = serde_json::from_str::<PlacementRecord>(&s) {
                    delta.placements.push(PlacementChange {
                        key: k.to_string(),
                        old: None,
                        new: Some(rec),
                    });
                }
            }
        }
        for (k, v) in lc.iter(&txn) {
            if let Out::Any(Any::String(s)) = v {
                if let Ok(claim) = serde_json::from_str::<ListClaim>(&s) {
                    delta.list_claims.push(ListClaimChange {
                        key: k.to_string(),
                        old: None,
                        new: Some(claim),
                    });
                }
            }
        }
        let _ = cache.apply_delta(delta);
        cache
    }

    /// Apply raw map entry changes (Inserted / Updated / Removed) to the cache using
    /// Kleppmann undo-do-redo over the suffix starting at the earliest affected `OpKey`.
    fn apply_delta(&mut self, delta: YrsCacheDelta) -> YrsDeltaEffects {
        let mut removed_ops: Vec<PlacementOpKey> = Vec::new();
        let mut inserted_ops: Vec<(PlacementOpKey, PlacementRecord)> = Vec::new();
        let mut min_key: Option<PlacementOpKey> = None;

        for ch in delta.placements {
            if let Some(old_rec) = self.records_by_key.remove(&ch.key).or(ch.old) {
                let k = placement_op_key(&old_rec, &ch.key);
                min_key = Some(match min_key {
                    None => k.clone(),
                    Some(m) => m.min(k.clone()),
                });
                removed_ops.push(k);
            }
            if let Some(new_rec) = ch.new {
                let k = placement_op_key(&new_rec, &ch.key);
                min_key = Some(match min_key {
                    None => k.clone(),
                    Some(m) => m.min(k.clone()),
                });
                self.records_by_key.insert(ch.key, new_rec.clone());
                inserted_ops.push((k, new_rec));
            }
        }

        let mut tree_effects = Vec::new();
        let mut created_or_deleted = BTreeSet::new();

        if let Some(start_key) = min_key {
            // 1. Kleppmann UNDO of the log suffix `>= start_key` in reverse order, capturing each
            //    touched entity's pre-delta `(was_live, prev_applied_parent)` on first touch.
            let mut touched_before: BTreeMap<EntityId, (bool, Option<EntityId>)> = BTreeMap::new();
            for (_, entry) in self.log.range(start_key.clone()..).rev() {
                if entry.was_applied {
                    let entity = entry.record.entity;
                    touched_before.entry(entity).or_insert_with(|| {
                        (
                            self.resolved_nodes.contains_key(&entity),
                            self.applied.get(&entity).and_then(|r| r.parent),
                        )
                    });
                    set_applied_record(
                        &mut self.applied,
                        &mut self.applied_children,
                        entity,
                        entry.prev_applied.clone(),
                    );
                }
            }

            // 2. Apply log removals and insertions.
            for k in removed_ops {
                self.log.remove(&k);
            }
            for (k, rec) in inserted_ops {
                self.log.insert(
                    k,
                    PlacementLogEntry {
                        record: rec,
                        prev_applied: None,
                        was_applied: false,
                    },
                );
            }

            // 3. Kleppmann REDO of the log suffix `>= start_key` in ascending `(rank, peer,
            //    counter, entity, key)` order, skipping any move that would close a cycle so the
            //    entity keeps its prior applied placement (`parent` + `order_key`).
            for (_, entry) in self.log.range_mut(start_key..) {
                let entity = entry.record.entity;
                if placement_would_create_cycle(
                    &entry.record,
                    &self.applied,
                    &self.applied_children,
                ) {
                    entry.was_applied = false;
                    entry.prev_applied = None;
                } else {
                    touched_before.entry(entity).or_insert_with(|| {
                        (
                            self.resolved_nodes.contains_key(&entity),
                            self.applied.get(&entity).and_then(|r| r.parent),
                        )
                    });
                    let prev = set_applied_record(
                        &mut self.applied,
                        &mut self.applied_children,
                        entity,
                        Some(entry.record.clone()),
                    );
                    entry.was_applied = true;
                    entry.prev_applied = prev;
                }
            }

            if !touched_before.is_empty() {
                // 4. Compare prior liveness against EFFECTIVE liveness (including deleted
                //    ancestors) and raw applied parent changes to seed descendant expansion.
                let mut deleted_memo: BTreeMap<EntityId, bool> = BTreeMap::new();
                let mut desc_stack: Vec<EntityId> = Vec::new();
                let mut component: BTreeSet<EntityId> = BTreeSet::new();
                for (&entity, &(was_live, prev_applied_parent)) in &touched_before {
                    component.insert(entity);
                    let now_effective_live = self.applied.contains_key(&entity)
                        && !is_deleted_or_under_deleted_memo(
                            entity,
                            &self.applied,
                            &mut deleted_memo,
                        );
                    let new_applied_parent = self.applied.get(&entity).and_then(|r| r.parent);
                    if was_live != now_effective_live || prev_applied_parent != new_applied_parent {
                        desc_stack.push(entity);
                    }
                }

                // Expand descendants along `applied_children` and re-seed ONLY orphans whose
                // missing parent entered `component`.
                let mut checked_orphan_parents: BTreeSet<EntityId> = BTreeSet::new();
                loop {
                    let mut added_any = false;
                    while let Some(node) = desc_stack.pop() {
                        if let Some(children) = self.applied_children.get(&node) {
                            for &child in children {
                                if component.insert(child) {
                                    added_any = true;
                                    desc_stack.push(child);
                                }
                            }
                        }
                    }

                    let parents_to_check: Vec<EntityId> = component
                        .iter()
                        .copied()
                        .filter(|id| checked_orphan_parents.insert(*id))
                        .collect();
                    for parent_id in parents_to_check {
                        if let Some(orphans) = self.orphans_by_parent.get(&parent_id) {
                            for &orphan in orphans {
                                if component.insert(orphan) {
                                    added_any = true;
                                    desc_stack.push(orphan);
                                }
                            }
                        }
                    }

                    if !added_any && desc_stack.is_empty() {
                        break;
                    }
                }

                // 5. Project live state for `component` (`self.applied` is already acyclic).
                let mut after_live: BTreeMap<EntityId, PlacementRecord> = BTreeMap::new();
                for &id in &component {
                    if let Some(rec) = self.applied.get(&id) {
                        if !is_deleted_or_under_deleted_memo(id, &self.applied, &mut deleted_memo) {
                            after_live.insert(id, rec.clone());
                        }
                    }
                }

                // Detach orphans whose parent does not exist or is not live.
                let mut newly_orphaned: BTreeSet<EntityId> = BTreeSet::new();
                let live_in_component: BTreeSet<EntityId> = after_live.keys().copied().collect();
                for (&id, rec) in &mut after_live {
                    if let Some(p) = rec.parent {
                        let parent_is_live = if component.contains(&p) {
                            live_in_component.contains(&p)
                        } else {
                            self.resolved_nodes.contains_key(&p)
                        };
                        if !parent_is_live {
                            rec.parent = None;
                            newly_orphaned.insert(id);
                        }
                    }
                }

                // Identify nodes deleted in this diff for the root-only subtree-delete contract.
                let deleted_in_diff: BTreeSet<EntityId> = component
                    .iter()
                    .copied()
                    .filter(|id| {
                        self.resolved_nodes.contains_key(id) && !after_live.contains_key(id)
                    })
                    .collect();

                // Snapshot pre-delta parents and relative surviving-sibling ranks BEFORE mutating
                // `resolved_children`, so deleting/inserting an earlier sibling or performing a
                // no-op round-trip (`X -> Q -> X`) never emits a spurious `NodeMove`.
                let mut before_parents: BTreeMap<EntityId, Option<EntityId>> = BTreeMap::new();
                let mut same_parent_rekeyed: Vec<(EntityId, usize)> = Vec::new();
                for &id in &component {
                    if let Some((old_p, old_k)) = self.resolved_nodes.get(&id) {
                        before_parents.insert(id, *old_p);
                        if let Some(after_rec) = after_live.get(&id) {
                            if *old_p == after_rec.parent && *old_k != after_rec.order_key {
                                let before_rel_idx =
                                    self.resolved_children.get(old_p).map_or(0, |siblings| {
                                        siblings
                                            .iter()
                                            .filter(|(_, sib_id)| {
                                                !component.contains(sib_id)
                                                    || after_live
                                                        .get(sib_id)
                                                        .is_some_and(|r| r.parent == *old_p)
                                            })
                                            .take_while(|(k, eid)| {
                                                (k.as_str(), *eid) < (old_k.as_str(), id)
                                            })
                                            .count()
                                    });
                                same_parent_rekeyed.push((id, before_rel_idx));
                            }
                        }
                    }
                }

                for &id in &component {
                    let before = self.resolved_nodes.get(&id).cloned();
                    let after = after_live.get(&id).map(|r| (r.parent, r.order_key.clone()));
                    match (before, after) {
                        (None, Some(after_val)) => {
                            created_or_deleted.insert(id);
                            tree_effects.push((id, EffectKind::NodeCreate));
                            self.resolved_children
                                .entry(after_val.0)
                                .or_default()
                                .insert((after_val.1.clone(), id));
                            self.resolved_nodes.insert(id, after_val);
                        }
                        (Some((old_parent, old_key)), None) => {
                            self.resolved_nodes.remove(&id);
                            if let Some(siblings) = self.resolved_children.get_mut(&old_parent) {
                                siblings.remove(&(old_key, id));
                                if siblings.is_empty() {
                                    self.resolved_children.remove(&old_parent);
                                }
                            }
                            created_or_deleted.insert(id);
                            // Root-only subtree-delete contract (matching Loro): skip descendants
                            // hidden solely because their parent was also deleted in this diff.
                            if !old_parent.is_some_and(|p| deleted_in_diff.contains(&p)) {
                                tree_effects.push((id, EffectKind::NodeDelete));
                            }
                        }
                        (Some((old_parent, old_key)), Some((new_parent, new_key))) => {
                            if old_parent != new_parent || old_key != new_key {
                                if let Some(siblings) = self.resolved_children.get_mut(&old_parent)
                                {
                                    siblings.remove(&(old_key, id));
                                    if siblings.is_empty() {
                                        self.resolved_children.remove(&old_parent);
                                    }
                                }
                                self.resolved_children
                                    .entry(new_parent)
                                    .or_default()
                                    .insert((new_key.clone(), id));
                                self.resolved_nodes.insert(id, (new_parent, new_key));
                                if old_parent != new_parent {
                                    tree_effects.push((id, EffectKind::NodeMove));
                                }
                            }
                        }
                        (None, None) => {
                            // Transient `create -> attr -> delete` in one delta must not leak
                            // a visible `AttrWrite`.
                            created_or_deleted.insert(id);
                        }
                    }

                    // Update orphan-by-parent index for `id`.
                    if let Some(old_missing_p) = self.orphan_parent.remove(&id) {
                        if let Some(set) = self.orphans_by_parent.get_mut(&old_missing_p) {
                            set.remove(&id);
                            if set.is_empty() {
                                self.orphans_by_parent.remove(&old_missing_p);
                            }
                        }
                    }
                    if newly_orphaned.contains(&id) {
                        if let Some(raw_p) = self.applied.get(&id).and_then(|r| r.parent) {
                            self.orphan_parent.insert(id, raw_p);
                            self.orphans_by_parent.entry(raw_p).or_default().insert(id);
                        }
                    }
                }

                // Emit `NodeMove` for same-parent rekeyed nodes ONLY when relative order among
                // surviving siblings actually changed.
                for (id, before_rel_idx) in same_parent_rekeyed {
                    if let Some((new_parent, new_key)) = self.resolved_nodes.get(&id) {
                        let after_rel_idx =
                            self.resolved_children
                                .get(new_parent)
                                .map_or(0, |siblings| {
                                    siblings
                                        .iter()
                                        .filter(|(_, sib_id)| {
                                            !component.contains(sib_id)
                                                || before_parents.get(sib_id) == Some(new_parent)
                                        })
                                        .take_while(|(k, eid)| {
                                            (k.as_str(), *eid) < (new_key.as_str(), id)
                                        })
                                        .count()
                                });
                        if before_rel_idx != after_rel_idx {
                            tree_effects.push((id, EffectKind::NodeMove));
                        }
                    }
                }
            }
        }

        // Apply list claim changes in O(touched lists).
        let mut touched_lists = BTreeSet::new();
        for ch in delta.list_claims {
            let Some(list_id) = ch.new.as_ref().or(ch.old.as_ref()).map(|c| c.list_id) else {
                continue;
            };
            match ch.new {
                Some(claim) => {
                    self.max_list_rank = self.max_list_rank.max(claim.rank);
                    self.list_claims_by_list
                        .entry(list_id)
                        .or_default()
                        .insert(ch.key, claim);
                }
                None => {
                    if let Some(map) = self.list_claims_by_list.get_mut(&list_id) {
                        map.remove(&ch.key);
                        if map.is_empty() {
                            self.list_claims_by_list.remove(&list_id);
                        }
                    }
                }
            }
            touched_lists.insert(list_id);
        }

        let mut list_changed = BTreeSet::new();
        for list_id in touched_lists {
            let after_items = resolve_single_list(self.list_claims_by_list.get(&list_id));
            let before_items = self
                .resolved_lists
                .get(&list_id)
                .cloned()
                .unwrap_or_default();
            if after_items != before_items {
                list_changed.insert(list_id);
                if after_items.is_empty() {
                    self.resolved_lists.remove(&list_id);
                } else {
                    self.resolved_lists.insert(list_id, after_items);
                }
            }
        }

        YrsDeltaEffects {
            tree_effects,
            created_or_deleted,
            list_changed,
        }
    }
}

/// Update `applied` and `applied_children` atomically for `entity`, returning its prior record.
fn set_applied_record(
    applied: &mut BTreeMap<EntityId, PlacementRecord>,
    applied_children: &mut BTreeMap<EntityId, BTreeSet<EntityId>>,
    entity: EntityId,
    next: Option<PlacementRecord>,
) -> Option<PlacementRecord> {
    let prev = applied.remove(&entity);
    if let Some(ref old) = prev {
        if !old.deleted {
            if let Some(p) = old.parent {
                if let Some(children) = applied_children.get_mut(&p) {
                    children.remove(&entity);
                    if children.is_empty() {
                        applied_children.remove(&p);
                    }
                }
            }
        }
    }
    if let Some(rec) = next {
        if !rec.deleted {
            if let Some(p) = rec.parent {
                applied_children.entry(p).or_default().insert(entity);
            }
        }
        applied.insert(entity, rec);
    }
    prev
}

/// Check whether applying `rec` onto the acyclic `applied` tree would create a cycle.
/// Short-circuits in O(1) for deletes, root moves, self-loops, and leaf nodes (entities with
/// no non-deleted children in `applied_children`, which cannot be ancestors of any other node).
fn placement_would_create_cycle(
    rec: &PlacementRecord,
    applied: &BTreeMap<EntityId, PlacementRecord>,
    applied_children: &BTreeMap<EntityId, BTreeSet<EntityId>>,
) -> bool {
    if rec.deleted {
        return false;
    }
    let Some(target_p) = rec.parent else {
        return false;
    };
    if target_p == rec.entity {
        return true;
    }
    if !applied_children.contains_key(&rec.entity) {
        return false;
    }
    let mut cur = Some(target_p);
    let mut seen = BTreeSet::new();
    while let Some(anc) = cur {
        if anc == rec.entity {
            return true;
        }
        if !seen.insert(anc) {
            return false;
        }
        cur = match applied.get(&anc) {
            Some(r) if !r.deleted => r.parent,
            _ => None,
        };
    }
    false
}

/// Memoized O(N) check for whether `start` is deleted or descends from a deleted node.
fn is_deleted_or_under_deleted_memo(
    start: EntityId,
    applied: &BTreeMap<EntityId, PlacementRecord>,
    memo: &mut BTreeMap<EntityId, bool>,
) -> bool {
    if let Some(&cached) = memo.get(&start) {
        return cached;
    }
    let mut path: Vec<EntityId> = Vec::new();
    let mut in_path: BTreeSet<EntityId> = BTreeSet::new();
    let mut cur = Some(start);
    let result = loop {
        let Some(id) = cur else {
            break false;
        };
        if let Some(&cached) = memo.get(&id) {
            break cached;
        }
        if !in_path.insert(id) {
            break false;
        }
        path.push(id);
        let Some(rec) = applied.get(&id) else {
            break false;
        };
        if rec.deleted {
            break true;
        }
        cur = rec.parent;
    };
    for id in path {
        memo.insert(id, result);
    }
    result
}

fn resolve_single_list(
    claims_map: Option<&BTreeMap<String, ListClaim>>,
) -> Vec<(EntityId, String, String)> {
    let Some(claims_map) = claims_map else {
        return Vec::new();
    };
    let mut best: BTreeMap<EntityId, &ListClaim> = BTreeMap::new();
    for claim in claims_map.values() {
        let replace = match best.get(&claim.item_id) {
            None => true,
            Some(prev) => {
                (claim.rank, claim.peer, claim.counter) > (prev.rank, prev.peer, prev.counter)
            }
        };
        if replace {
            best.insert(claim.item_id, claim);
        }
    }
    let mut live: Vec<&ListClaim> = best.into_values().filter(|c| !c.deleted).collect();
    live.sort_by(|a, b| {
        a.order_key
            .cmp(&b.order_key)
            .then_with(|| a.item_id.cmp(&b.item_id))
    });
    live.into_iter()
        .map(|c| (c.item_id, c.order_key.clone(), c.value.clone()))
        .collect()
}

/// Disposable staging shadow for `prepare_transact` and O(edit) pre-validation on `import`
/// (no undo manager; aborting a failed transact or rejecting a hostile import marks ONLY this
/// shadow dirty without disturbing live state or committed undo history).
struct YrsTxShadow {
    claim_counter: u64,
    probe: SharedTxShadowProbe,
    doc: Doc,
    dirty: bool,
    staged: Option<PreparedTransaction>,
}

/// Committed-history shadow for `prepare_undo` / `prepare_redo`. Never mutated by
/// `prepare_transact`, so an aborted transact write leaves committed undo stacks intact.
struct YrsUndoShadow {
    scoped_texts: BTreeSet<EntityId>,
    // Declared BEFORE `doc` so `undo_mgr` drops while `doc` is still alive.
    undo_mgr: UndoManager<()>,
    doc: Doc,
    dirty: bool,
    staged: Option<PreparedTransaction>,
}

/// Fallback collaboration engine backed by Yrs `=0.28.2`.
pub struct YrsEngine {
    doc_id: DocumentId,
    schema: u16,
    epoch: u32,
    peer: PeerId,
    manifest: Digest,
    min_op_seq: u64,
    claim_counter: u64,
    undo_tracker: ScopedUndoTracker,
    pending_frames: Vec<PendingYrsFrame>,
    pending_bytes: usize,
    scoped_texts: BTreeSet<EntityId>,
    cache_delta: SharedCacheDelta,
    resolved_cache: YrsResolvedCache,
    import_collector: SharedImportCollector,
    doc: Doc,
    tx_shadow: YrsTxShadow,
    undo_shadow: YrsUndoShadow,
    last_prepared: Option<PreparedKind>,
    poisoned: bool,
}

impl YrsEngine {
    pub fn new(config: EngineConfig) -> Result<Self> {
        if config.codec != Codec::YrsV1 {
            return Err(CollabError::WrongCodec {
                expected: Codec::YrsV1,
                actual: config.codec,
            });
        }
        let client_id = peer_to_client_id(config.peer)?;
        let cache_delta: SharedCacheDelta = Arc::new(Mutex::new(YrsCacheDelta::default()));
        let import_collector: SharedImportCollector = Arc::new(Mutex::new(None));
        let doc = init_yrs_doc_observed(client_id, &cache_delta, &import_collector);
        let tx_shadow_probe: SharedTxShadowProbe = Arc::new(Mutex::new(None));
        let tx_shadow_doc = init_yrs_tx_shadow_doc(client_id, &tx_shadow_probe);
        let (undo_shadow_doc, undo_shadow_mgr) = init_yrs_doc_and_undo(client_id);
        Ok(Self {
            doc_id: config.doc_id,
            schema: config.schema,
            epoch: config.epoch,
            peer: config.peer,
            manifest: config.manifest,
            min_op_seq: 0,
            claim_counter: 0,
            undo_tracker: ScopedUndoTracker::new(config.epoch),
            pending_frames: Vec::new(),
            pending_bytes: 0,
            scoped_texts: BTreeSet::new(),
            cache_delta,
            resolved_cache: YrsResolvedCache::default(),
            import_collector,
            doc,
            tx_shadow: YrsTxShadow {
                claim_counter: 0,
                probe: tx_shadow_probe,
                doc: tx_shadow_doc,
                dirty: false,
                staged: None,
            },
            undo_shadow: YrsUndoShadow {
                scoped_texts: BTreeSet::new(),
                undo_mgr: undo_shadow_mgr,
                doc: undo_shadow_doc,
                dirty: false,
                staged: None,
            },
            last_prepared: None,
            poisoned: false,
        })
    }

    fn check_not_poisoned(&self) -> Result<()> {
        if self.poisoned {
            return Err(CollabError::CorruptInput {
                code: CorruptInputCode::DigestMismatch,
            });
        }
        Ok(())
    }

    fn poison_on_commit_divergence(&mut self) -> CollabError {
        self.poisoned = true;
        self.last_prepared = None;
        self.tx_shadow.dirty = true;
        self.tx_shadow.staged = None;
        self.undo_shadow.dirty = true;
        self.undo_shadow.staged = None;
        let _ = self.resync_undo_shadow_and_reset_history();
        CollabError::CorruptInput {
            code: CorruptInputCode::DigestMismatch,
        }
    }

    fn drain_cache_delta(&self) -> YrsCacheDelta {
        core::mem::take(&mut *self.cache_delta.lock().unwrap_or_else(|e| e.into_inner()))
    }

    fn flush_local_cache_delta(&mut self) {
        let delta = self.drain_cache_delta();
        let _ = self.resolved_cache.apply_delta(delta);
    }

    pub fn manifest_digest(&self) -> Digest {
        self.manifest
    }

    fn next_op_seq(&self, post_engine_clock: u64) -> u64 {
        post_engine_clock.max(self.min_op_seq.saturating_add(1))
    }

    fn ensure_text_scoped(&mut self, entity: EntityId) {
        if self.scoped_texts.insert(entity) {
            let text_ref = self.doc.get_or_insert_text(format!("text:{}", entity.0));
            attach_text_import_observer(&text_ref, entity, &self.import_collector);
        }
    }

    fn ensure_undo_shadow_text_scoped(&mut self, entity: EntityId) {
        if self.undo_shadow.scoped_texts.insert(entity) {
            let text_ref = self
                .undo_shadow
                .doc
                .get_or_insert_text(format!("text:{}", entity.0));
            self.undo_shadow
                .undo_mgr
                .expand_scope(&self.undo_shadow.doc, &text_ref);
        }
    }

    fn ensure_tx_shadow_synced(&mut self) -> Result<()> {
        if !self.tx_shadow.dirty {
            return Ok(());
        }
        let client_id = peer_to_client_id(self.peer)?;
        let fresh_probe: SharedTxShadowProbe = Arc::new(Mutex::new(None));
        let fresh_doc = init_yrs_tx_shadow_doc(client_id, &fresh_probe);
        let snap = self
            .doc
            .transact()
            .encode_state_as_update_v1(&StateVector::default());
        let upd = Update::decode_v1(&snap).map_err(|_| CollabError::CorruptInput {
            code: CorruptInputCode::InvalidUpdateBytes,
        })?;
        fresh_doc
            .transact_mut_with(REMOTE_ORIGIN)
            .apply_update(upd)
            .map_err(|_| CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            })?;
        self.tx_shadow.probe = fresh_probe;
        self.tx_shadow.doc = fresh_doc;
        self.tx_shadow.claim_counter = self.claim_counter;
        self.tx_shadow.dirty = false;
        self.tx_shadow.staged = None;
        Ok(())
    }

    /// Rebuild `undo_shadow` from `self.doc` when an earlier aborted undo/redo was abandoned,
    /// resetting `undo_shadow.undo_mgr` and `undo_tracker` together so they never disagree.
    fn resync_undo_shadow_and_reset_history(&mut self) -> Result<()> {
        if !self.undo_shadow.dirty {
            return Ok(());
        }
        let client_id = peer_to_client_id(self.peer)?;
        let (fresh_doc, mut fresh_undo) = init_yrs_doc_and_undo(client_id);
        let snap = self
            .doc
            .transact()
            .encode_state_as_update_v1(&StateVector::default());
        let upd = Update::decode_v1(&snap).map_err(|_| CollabError::CorruptInput {
            code: CorruptInputCode::InvalidUpdateBytes,
        })?;
        fresh_doc
            .transact_mut_with(REMOTE_ORIGIN)
            .apply_update(upd)
            .map_err(|_| CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            })?;
        let mut scoped_texts = BTreeSet::new();
        for &id in &self.scoped_texts {
            let text_ref = fresh_doc.get_or_insert_text(format!("text:{}", id.0));
            fresh_undo.expand_scope(&fresh_doc, &text_ref);
            scoped_texts.insert(id);
        }
        self.undo_shadow.undo_mgr = fresh_undo;
        self.undo_shadow.doc = fresh_doc;
        self.undo_shadow.scoped_texts = scoped_texts;
        self.undo_shadow.dirty = false;
        self.undo_shadow.staged = None;
        self.undo_tracker.reset_for_epoch(self.epoch);
        Ok(())
    }

    fn matches_live_base(&self, base: &Stamp) -> Result<bool> {
        validate_stamp_compat(Codec::YrsV1, self.schema, self.epoch, base)?;
        let expected_sv = decode_yrs_state_vector_v1_bounded(&base.vector)
            .map_err(|_| CollabError::MissingBase)?;
        Ok(self.doc.transact().state_vector() == expected_sv)
    }

    fn replay_pending(&mut self) {
        let mut made_progress = true;
        while made_progress && !self.pending_frames.is_empty() {
            made_progress = false;
            let mut still_pending = Vec::new();
            let mut still_bytes = 0usize;
            let current_batch = core::mem::take(&mut self.pending_frames);
            for frame in current_batch {
                let sv_before = self.doc.transact().state_vector();
                // Check cached `lower` state vector BEFORE decoding `frame.raw`.
                if !sv_covers(&sv_before, &frame.lower) {
                    still_bytes = still_bytes.saturating_add(frame.raw.len());
                    still_pending.push(frame);
                    continue;
                }
                let Ok(update) = decode_yrs_update_v1_bounded(&frame.raw) else {
                    continue;
                };
                // Pre-validate unblocked pending frames before mutating live `self.doc`.
                let valid = if !self.tx_shadow.dirty {
                    if let Ok(shadow_upd) = decode_yrs_update_v1_bounded(&frame.raw) {
                        *self
                            .tx_shadow
                            .probe
                            .lock()
                            .unwrap_or_else(|e| e.into_inner()) = Some(TxShadowProbe::default());
                        let res = self
                            .tx_shadow
                            .doc
                            .transact_mut_with(REMOTE_ORIGIN)
                            .apply_update(shadow_upd);
                        let captured = self
                            .tx_shadow
                            .probe
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .take()
                            .unwrap_or_default();
                        if res.is_err()
                            || validate_shadow_probe(&captured, &self.resolved_cache).is_err()
                        {
                            self.tx_shadow.dirty = true;
                            self.tx_shadow.staged = None;
                            false
                        } else {
                            true
                        }
                    } else {
                        false
                    }
                } else {
                    let max_p = self
                        .resolved_cache
                        .max_placement_rank()
                        .saturating_add(MAX_PLACEMENT_RANK_WINDOW)
                        .min(MAX_PLACEMENT_RANK);
                    let max_l = self
                        .resolved_cache
                        .max_list_rank()
                        .saturating_add(MAX_PLACEMENT_RANK_WINDOW)
                        .min(MAX_PLACEMENT_RANK);
                    validate_raw_update_in_empty_probe(
                        &frame.raw,
                        max_p,
                        max_l,
                        Some(&self.resolved_cache),
                    )
                    .is_ok()
                };
                if !valid {
                    continue;
                }
                let _ = self
                    .doc
                    .transact_mut_with(REMOTE_ORIGIN)
                    .apply_update(update);
                let sv_after = self.doc.transact().state_vector();
                if sv_after != sv_before {
                    made_progress = true;
                }
                if !sv_covers(&sv_after, &frame.upper) {
                    still_bytes = still_bytes.saturating_add(frame.raw.len());
                    still_pending.push(frame);
                }
            }
            self.pending_frames = still_pending;
            self.pending_bytes = still_bytes;
        }
    }
}

fn peer_to_client_id(peer: PeerId) -> Result<ClientID> {
    if !peer.is_valid() || peer.0 > MAX_WRITER_PEER_ID {
        return Err(CollabError::ReusedPeer { peer });
    }
    Ok(ClientID::new(peer.0))
}

fn init_yrs_doc_only(client_id: ClientID) -> Doc {
    let doc = Doc::with_options(DocOptions {
        client_id,
        offset_kind: OffsetKind::Bytes,
        skip_gc: true,
        ..DocOptions::default()
    });
    let _ = doc.get_or_insert_map("nodes_meta");
    let _ = doc.get_or_insert_map("tree_placements");
    let _ = doc.get_or_insert_map("list_claims");
    let _ = doc.get_or_insert_map("texts_registry");
    let _ = doc.get_or_insert_map("doc_meta");
    doc
}

fn init_yrs_tx_shadow_doc(client_id: ClientID, probe: &SharedTxShadowProbe) -> Doc {
    let doc = init_yrs_doc_only(client_id);
    let tree_placements = doc.get_or_insert_map("tree_placements");
    let list_claims = doc.get_or_insert_map("list_claims");

    let p_tree = Arc::clone(probe);
    tree_placements.observe(IMPORT_OBSERVER_KEY, move |txn, ev| {
        let mut guard = p_tree.lock().unwrap_or_else(|e| e.into_inner());
        let Some(ref mut p) = *guard else {
            return;
        };
        for (k, change) in ev.keys(txn) {
            match change {
                EntryChange::Inserted(v) => p.placements.push(RawPlacementEvent::Inserted {
                    key: k.to_string(),
                    record: parse_placement_out(v),
                }),
                EntryChange::Updated(o, n) => p.placements.push(RawPlacementEvent::Updated {
                    key: k.to_string(),
                    old: parse_placement_out(o),
                    new: parse_placement_out(n),
                }),
                EntryChange::Removed(o) => p.placements.push(RawPlacementEvent::Removed {
                    key: k.to_string(),
                    old: parse_placement_out(o),
                }),
            }
        }
    });

    let p_list = Arc::clone(probe);
    list_claims.observe(IMPORT_OBSERVER_KEY, move |txn, ev| {
        let mut guard = p_list.lock().unwrap_or_else(|e| e.into_inner());
        let Some(ref mut p) = *guard else {
            return;
        };
        for (k, change) in ev.keys(txn) {
            match change {
                EntryChange::Inserted(v) => p.list_claims.push(RawListClaimEvent::Inserted {
                    key: k.to_string(),
                    claim: parse_list_claim_out(v),
                }),
                EntryChange::Updated(_, n) => p.list_claims.push(RawListClaimEvent::Updated {
                    key: k.to_string(),
                    new: parse_list_claim_out(n),
                }),
                EntryChange::Removed(_) => {}
            }
        }
    });

    doc
}

fn attach_text_import_observer(
    text_ref: &yrs::TextRef,
    entity: EntityId,
    collector: &SharedImportCollector,
) {
    let col_cb = Arc::clone(collector);
    text_ref.observe(IMPORT_OBSERVER_KEY, move |_txn, _ev| {
        if let Some(ref mut col) = *col_cb.lock().unwrap_or_else(|e| e.into_inner()) {
            col.text_edits.insert(entity);
        }
    });
}

fn parse_placement_out(out: &Out) -> Option<PlacementRecord> {
    if let Out::Any(Any::String(s)) = out {
        serde_json::from_str::<PlacementRecord>(s.as_ref()).ok()
    } else {
        None
    }
}

fn parse_list_claim_out(out: &Out) -> Option<ListClaim> {
    if let Out::Any(Any::String(s)) = out {
        serde_json::from_str::<ListClaim>(s.as_ref()).ok()
    } else {
        None
    }
}

fn attach_root_import_observers(
    nodes_meta: &MapRef,
    tree_placements: &MapRef,
    list_claims: &MapRef,
    texts_reg: &MapRef,
    cache_delta: &SharedCacheDelta,
    collector: &SharedImportCollector,
) {
    let c_meta = Arc::clone(collector);
    nodes_meta.observe(IMPORT_OBSERVER_KEY, move |txn, ev| {
        let mut guard = c_meta.lock().unwrap_or_else(|e| e.into_inner());
        let Some(ref mut col) = *guard else {
            return;
        };
        for (k, change) in ev.keys(txn) {
            let visible = match change {
                EntryChange::Inserted(_) | EntryChange::Removed(_) => true,
                EntryChange::Updated(old, new) => old != new,
            };
            if !visible {
                continue;
            }
            if let Some(rest) = k.strip_prefix("attr:") {
                if let Some((uuid_str, _)) = rest.split_once(':') {
                    if let Ok(uuid) = Uuid::parse_str(uuid_str) {
                        col.attr_entities.insert(EntityId(uuid));
                    }
                }
            }
        }
    });

    // Always capture Inserted, Updated, and Removed entries so `YrsResolvedCache` stays exact
    // across local commits, remote imports, and remote undo/redo (which delete items in Yrs).
    let d_tree = Arc::clone(cache_delta);
    tree_placements.observe(IMPORT_OBSERVER_KEY, move |txn, ev| {
        let mut delta = d_tree.lock().unwrap_or_else(|e| e.into_inner());
        for (k, change) in ev.keys(txn) {
            let (old, new) = match change {
                EntryChange::Inserted(v) => (None, parse_placement_out(v)),
                EntryChange::Updated(o, n) => (parse_placement_out(o), parse_placement_out(n)),
                EntryChange::Removed(o) => (parse_placement_out(o), None),
            };
            if old.is_some() || new.is_some() {
                delta.placements.push(PlacementChange {
                    key: k.to_string(),
                    old,
                    new,
                });
            }
        }
    });

    let d_list = Arc::clone(cache_delta);
    list_claims.observe(IMPORT_OBSERVER_KEY, move |txn, ev| {
        let mut delta = d_list.lock().unwrap_or_else(|e| e.into_inner());
        for (k, change) in ev.keys(txn) {
            let (old, new) = match change {
                EntryChange::Inserted(v) => (None, parse_list_claim_out(v)),
                EntryChange::Updated(o, n) => (parse_list_claim_out(o), parse_list_claim_out(n)),
                EntryChange::Removed(o) => (parse_list_claim_out(o), None),
            };
            if old.is_some() || new.is_some() {
                delta.list_claims.push(ListClaimChange {
                    key: k.to_string(),
                    old,
                    new,
                });
            }
        }
    });

    let c_texts = Arc::clone(collector);
    texts_reg.observe(IMPORT_OBSERVER_KEY, move |txn, ev| {
        let mut guard = c_texts.lock().unwrap_or_else(|e| e.into_inner());
        let Some(ref mut col) = *guard else {
            return;
        };
        for (k, change) in ev.keys(txn) {
            if matches!(change, EntryChange::Inserted(_)) {
                if let Ok(uuid) = Uuid::parse_str(k.as_ref()) {
                    col.new_texts.insert(EntityId(uuid));
                }
            }
        }
    });
}

fn init_yrs_doc_observed(
    client_id: ClientID,
    cache_delta: &SharedCacheDelta,
    collector: &SharedImportCollector,
) -> Doc {
    let doc = Doc::with_options(DocOptions {
        client_id,
        offset_kind: OffsetKind::Bytes,
        skip_gc: true,
        ..DocOptions::default()
    });
    let nodes_meta = doc.get_or_insert_map("nodes_meta");
    let tree_placements = doc.get_or_insert_map("tree_placements");
    let list_claims = doc.get_or_insert_map("list_claims");
    let texts_reg = doc.get_or_insert_map("texts_registry");
    let _ = doc.get_or_insert_map("doc_meta");

    attach_root_import_observers(
        &nodes_meta,
        &tree_placements,
        &list_claims,
        &texts_reg,
        cache_delta,
        collector,
    );
    doc
}

fn init_yrs_doc_and_undo(client_id: ClientID) -> (Doc, UndoManager<()>) {
    let doc = Doc::with_options(DocOptions {
        client_id,
        offset_kind: OffsetKind::Bytes,
        skip_gc: true,
        ..DocOptions::default()
    });
    let nodes_meta = doc.get_or_insert_map("nodes_meta");
    let tree_placements = doc.get_or_insert_map("tree_placements");
    let list_claims = doc.get_or_insert_map("list_claims");
    let texts_reg = doc.get_or_insert_map("texts_registry");
    let doc_meta = doc.get_or_insert_map("doc_meta");

    let mut tracked_origins = std::collections::HashSet::new();
    tracked_origins.insert(Origin::from(LOCAL_ORIGIN));
    // Large capture timeout with constant non-zero clock (`1u64`, since yrs 0.28 only merges
    // StackItems when `last_change > 0`) merges transactions in the same `action_group` into
    // one StackItem until `undo_mgr.reset()` is called on group/remote/mode boundaries.
    let opts = UndoOptions::<()> {
        capture_timeout_millis: u64::MAX / 2,
        tracked_origins,
        capture_transaction: None,
        timestamp: Arc::new(|| 1u64),
        init_undo_stack: Vec::new(),
        init_redo_stack: Vec::new(),
    };
    let mut undo_mgr = UndoManager::with_options(opts);
    undo_mgr.expand_scope(&doc, &nodes_meta);
    undo_mgr.expand_scope(&doc, &tree_placements);
    undo_mgr.expand_scope(&doc, &list_claims);
    undo_mgr.expand_scope(&doc, &texts_reg);
    undo_mgr.expand_scope(&doc, &doc_meta);
    (doc, undo_mgr)
}

fn sv_covers(have: &StateVector, target: &StateVector) -> bool {
    for (client, &clock) in target.iter() {
        if have.get(client) < clock {
            return false;
        }
    }
    true
}

impl CollabEngine for YrsEngine {
    fn stamp(&self) -> Stamp {
        let sv = self.doc.transact().state_vector().encode_v1();
        Stamp {
            codec: Codec::YrsV1,
            schema: self.schema,
            epoch: self.epoch,
            vector: sv.clone(),
            frontier: sv,
        }
    }

    fn prepare_transact(
        &mut self,
        origin: LocalOrigin,
        intent: Intent,
    ) -> Result<PreparedTransaction> {
        self.check_not_poisoned()?;
        validate_local_origin(self.doc_id, self.peer, origin)?;
        validate_intent_read_only(
            &YrsIntentQuery {
                doc: &self.doc,
                cache: &self.resolved_cache,
            },
            &intent,
        )?;
        self.ensure_tx_shadow_synced()?;

        let base_stamp = self.stamp();
        let base_sv = self.doc.transact().state_vector();
        let client_id = peer_to_client_id(self.peer)?;

        let txn_origin = if origin.source.is_undoable() {
            LOCAL_ORIGIN
        } else {
            EXCLUDED_ORIGIN
        };

        if let Err(err) = apply_yrs_intent_atomic(
            &self.tx_shadow.doc,
            self.peer,
            &mut self.tx_shadow.claim_counter,
            txn_origin,
            &intent,
        ) {
            self.tx_shadow.dirty = true;
            self.tx_shadow.staged = None;
            return Err(err);
        }

        let (raw, post_engine_clock) = {
            let shadow_txn = self.tx_shadow.doc.transact();
            let raw = shadow_txn.encode_diff_v1(&base_sv);
            let post_clock = u64::from(shadow_txn.state_vector().get(&client_id));
            (raw, post_clock)
        };
        let op_id = mint_op_id(self.doc_id, self.peer, self.next_op_seq(post_engine_clock));

        let prepared = PreparedTransaction {
            kind: PreparedKind::Transact,
            origin,
            batch: Batch {
                op_id,
                peer: self.peer,
                base: base_stamp,
                intent,
                raw,
            },
            post_engine_clock,
        };
        self.tx_shadow.dirty = true;
        self.tx_shadow.staged = Some(prepared.clone());
        self.last_prepared = Some(PreparedKind::Transact);
        Ok(prepared)
    }

    fn prepare_undo(&mut self, origin: LocalOrigin) -> Result<PreparedTransaction> {
        self.check_not_poisoned()?;
        validate_local_origin(self.doc_id, self.peer, origin)?;
        let current_doc = self.project()?;
        if let Err(err) = self
            .undo_tracker
            .validate_undo(origin, self.epoch, &current_doc)
        {
            tracing::info!(
                name: "engine.undo",
                codec = Codec::YrsV1.as_str(),
                schema = u64::from(self.schema),
                epoch = u64::from(self.epoch),
                pending_count = self.pending_frames.len() as u64,
                changed_parts = 0u64,
                outcome = "rejected",
                reason = err.code().as_str(),
            );
            return Err(err);
        }

        if let Some(ref staged) = self.undo_shadow.staged {
            if staged.kind == PreparedKind::Undo && self.matches_live_base(&staged.batch.base)? {
                let mut reused = staged.clone();
                reused.origin = origin;
                self.last_prepared = Some(PreparedKind::Undo);
                return Ok(reused);
            }
        }

        if self.undo_shadow.dirty {
            self.resync_undo_shadow_and_reset_history()?;
            return Err(CollabError::BlockedUndo {
                reason: UndoBlockReason::EmptyStack,
            });
        }
        let base_stamp = self.stamp();
        let base_sv = self.doc.transact().state_vector();
        let client_id = peer_to_client_id(self.peer)?;

        if !self.undo_shadow.undo_mgr.undo_blocking() {
            return Err(CollabError::BlockedUndo {
                reason: UndoBlockReason::EmptyStack,
            });
        }
        let (raw, post_engine_clock) = {
            let shadow_txn = self.undo_shadow.doc.transact();
            let raw = shadow_txn.encode_diff_v1(&base_sv);
            let post_clock = u64::from(shadow_txn.state_vector().get(&client_id));
            (raw, post_clock)
        };
        let op_id = mint_op_id(self.doc_id, self.peer, self.next_op_seq(post_engine_clock));
        let group = self
            .undo_tracker
            .peek_undo_group()
            .unwrap_or_else(Uuid::nil);

        let prepared = PreparedTransaction {
            kind: PreparedKind::Undo,
            origin,
            batch: Batch {
                op_id,
                peer: self.peer,
                base: base_stamp,
                intent: Intent::UndoStep { group },
                raw,
            },
            post_engine_clock,
        };
        self.undo_shadow.dirty = true;
        self.undo_shadow.staged = Some(prepared.clone());
        self.last_prepared = Some(PreparedKind::Undo);
        Ok(prepared)
    }

    fn prepare_redo(&mut self, origin: LocalOrigin) -> Result<PreparedTransaction> {
        self.check_not_poisoned()?;
        validate_local_origin(self.doc_id, self.peer, origin)?;
        if let Err(err) = self.undo_tracker.validate_redo(origin, self.epoch) {
            tracing::info!(
                name: "engine.undo",
                codec = Codec::YrsV1.as_str(),
                schema = u64::from(self.schema),
                epoch = u64::from(self.epoch),
                pending_count = self.pending_frames.len() as u64,
                changed_parts = 0u64,
                outcome = "rejected",
                reason = err.code().as_str(),
            );
            return Err(err);
        }

        if let Some(ref staged) = self.undo_shadow.staged {
            if staged.kind == PreparedKind::Redo && self.matches_live_base(&staged.batch.base)? {
                let mut reused = staged.clone();
                reused.origin = origin;
                self.last_prepared = Some(PreparedKind::Redo);
                return Ok(reused);
            }
        }

        if self.undo_shadow.dirty {
            self.resync_undo_shadow_and_reset_history()?;
            return Err(CollabError::BlockedUndo {
                reason: UndoBlockReason::EmptyStack,
            });
        }
        let base_stamp = self.stamp();
        let base_sv = self.doc.transact().state_vector();
        let client_id = peer_to_client_id(self.peer)?;

        if !self.undo_shadow.undo_mgr.redo_blocking() {
            return Err(CollabError::BlockedUndo {
                reason: UndoBlockReason::EmptyStack,
            });
        }
        let (raw, post_engine_clock) = {
            let shadow_txn = self.undo_shadow.doc.transact();
            let raw = shadow_txn.encode_diff_v1(&base_sv);
            let post_clock = u64::from(shadow_txn.state_vector().get(&client_id));
            (raw, post_clock)
        };
        let op_id = mint_op_id(self.doc_id, self.peer, self.next_op_seq(post_engine_clock));
        let group = self
            .undo_tracker
            .peek_redo_group()
            .unwrap_or_else(Uuid::nil);

        let prepared = PreparedTransaction {
            kind: PreparedKind::Redo,
            origin,
            batch: Batch {
                op_id,
                peer: self.peer,
                base: base_stamp,
                intent: Intent::RedoStep { group },
                raw,
            },
            post_engine_clock,
        };
        self.undo_shadow.dirty = true;
        self.undo_shadow.staged = Some(prepared.clone());
        self.last_prepared = Some(PreparedKind::Redo);
        Ok(prepared)
    }

    fn abort_prepared(&mut self) {
        match self.last_prepared.take() {
            Some(PreparedKind::Transact) | None => {
                // Only `tx_shadow` was touched; committed `undo_shadow` history remains intact.
                self.tx_shadow.dirty = true;
                self.tx_shadow.staged = None;
            }
            Some(PreparedKind::Undo | PreparedKind::Redo) => {
                // Keep `undo_shadow.staged` so an immediate retry reuses the prepared step.
                self.undo_shadow.dirty = true;
            }
        }
    }

    fn commit_prepared(&mut self, prepared: PreparedTransaction) -> Result<Batch> {
        self.check_not_poisoned()?;
        validate_local_origin(self.doc_id, self.peer, prepared.origin)?;
        validate_stamp_compat(Codec::YrsV1, self.schema, self.epoch, &prepared.batch.base)?;
        let expected_sv = decode_yrs_state_vector_v1_bounded(&prepared.batch.base.vector)
            .map_err(|_| CollabError::MissingBase)?;
        if self.doc.transact().state_vector() != expected_sv {
            return Err(CollabError::MissingBase);
        }
        let prepared_upd = decode_yrs_update_v1_bounded(&prepared.batch.raw)?;
        let client_id = peer_to_client_id(self.peer)?;

        let origin = prepared.origin;
        let matches_tx_staged = self.tx_shadow.staged.as_ref().is_some_and(|s| {
            s.kind == prepared.kind
                && s.post_engine_clock == prepared.post_engine_clock
                && s.batch.base == prepared.batch.base
                && s.batch.raw == prepared.batch.raw
        });
        let matches_undo_staged = self.undo_shadow.staged.as_ref().is_some_and(|s| {
            s.kind == prepared.kind
                && s.post_engine_clock == prepared.post_engine_clock
                && s.batch.base == prepared.batch.base
                && s.batch.raw == prepared.batch.raw
        });

        match prepared.kind {
            PreparedKind::Transact => {
                let intent = prepared.batch.intent.clone();
                // Validate completely BEFORE opening any Yrs TransactionMut or touching undo state.
                validate_intent_read_only(
                    &YrsIntentQuery {
                        doc: &self.doc,
                        cache: &self.resolved_cache,
                    },
                    &intent,
                )?;

                // Pre-verify prepared `(clock, update)` on `tx_shadow` BEFORE mutating live
                // `self.doc` so a tampered or mismatched PreparedTransaction never mutates state.
                if !matches_tx_staged {
                    self.ensure_tx_shadow_synced()?;
                    let probe_origin = if origin.source.is_undoable() {
                        LOCAL_ORIGIN
                    } else {
                        EXCLUDED_ORIGIN
                    };
                    if let Err(err) = apply_yrs_intent_atomic(
                        &self.tx_shadow.doc,
                        self.peer,
                        &mut self.tx_shadow.claim_counter,
                        probe_origin,
                        &intent,
                    ) {
                        self.tx_shadow.dirty = true;
                        self.tx_shadow.staged = None;
                        return Err(err);
                    }
                    let (shadow_raw, shadow_clock) = {
                        let txn = self.tx_shadow.doc.transact();
                        let raw = txn.encode_diff_v1(&expected_sv);
                        let clock = u64::from(txn.state_vector().get(&client_id));
                        (raw, clock)
                    };
                    let shadow_upd =
                        Update::decode_v1(&shadow_raw).map_err(|_| CollabError::CorruptInput {
                            code: CorruptInputCode::InvalidUpdateBytes,
                        })?;
                    self.tx_shadow.dirty = true;
                    self.tx_shadow.staged = None;
                    if shadow_clock != prepared.post_engine_clock || shadow_upd != prepared_upd {
                        return Err(CollabError::MissingBase);
                    }
                }

                // If an earlier aborted undo/redo was abandoned, resync & reset histories together
                // before recording this newly committed edit.
                if self.undo_shadow.dirty {
                    self.resync_undo_shadow_and_reset_history()?;
                }

                let text_targets = collect_text_targets(&intent);
                for &target in &text_targets {
                    self.ensure_text_scoped(target);
                }

                let (account_reset, new_group, txn_origin) = if origin.source.is_undoable() {
                    let (ar, ng) = self.undo_tracker.preview_local_edit(origin);
                    (ar, ng, LOCAL_ORIGIN)
                } else {
                    (false, false, EXCLUDED_ORIGIN)
                };

                // Apply the ALREADY VERIFIED `prepared_upd` directly to live `self.doc`
                // so live clocks, blocks, and delete set match the journaled update bit-for-bit.
                let applied = self
                    .doc
                    .transact_mut_with(txn_origin)
                    .apply_update(prepared_upd);
                if applied.is_err() {
                    return Err(self.poison_on_commit_divergence());
                }
                self.flush_local_cache_delta();
                self.claim_counter = self.claim_counter.max(self.tx_shadow.claim_counter);

                let actual_clock = u64::from(self.doc.transact().state_vector().get(&client_id));
                if actual_clock != prepared.post_engine_clock {
                    return Err(self.poison_on_commit_divergence());
                }

                // Mirror the committed edit onto `undo_shadow` (the single authoritative
                // UndoManager) by applying the ALREADY VERIFIED `prepared.batch.raw` with
                // `txn_origin` so `undo_shadow` stays bit-for-bit identical to `self.doc`
                // without duplicating `claim_counter` bookkeeping.
                for &target in &text_targets {
                    self.ensure_undo_shadow_text_scoped(target);
                }
                if origin.source.is_undoable() {
                    if account_reset {
                        self.undo_shadow.undo_mgr.clear_all();
                    }
                    if new_group {
                        self.undo_shadow.undo_mgr.reset();
                    }
                } else {
                    self.undo_shadow.undo_mgr.reset();
                }
                let undo_shadow_err =
                    Update::decode_v1(&prepared.batch.raw)
                        .ok()
                        .is_none_or(|upd| {
                            self.undo_shadow
                                .doc
                                .transact_mut_with(txn_origin)
                                .apply_update(upd)
                                .is_err()
                        });
                self.undo_shadow.dirty = undo_shadow_err
                    || self.undo_shadow.doc.transact().state_vector()
                        != self.doc.transact().state_vector();
                self.undo_shadow.staged = None;

                if origin.source.is_undoable() {
                    let _ = self.undo_tracker.record_local_edit(origin, &intent);
                } else {
                    self.undo_tracker.break_capture();
                }
                self.min_op_seq = self.next_op_seq(actual_clock);
                self.tx_shadow.staged = None;
                self.tx_shadow.dirty = !matches_tx_staged;
                self.last_prepared = None;

                tracing::info!(
                    name: "engine.commit",
                    codec = Codec::YrsV1.as_str(),
                    schema = u64::from(self.schema),
                    epoch = u64::from(self.epoch),
                    pending_count = self.pending_frames.len() as u64,
                    changed_parts = 0u64,
                    outcome = "committed",
                    reason = "none",
                );
            }
            PreparedKind::Undo => {
                if !matches_undo_staged {
                    return Err(CollabError::MissingBase);
                }
                let current_doc = self.project()?;
                self.undo_tracker
                    .validate_undo(origin, self.epoch, &current_doc)?;
                // Apply the ALREADY VERIFIED `prepared_upd` produced by `undo_shadow.undo_mgr`
                // directly so live state matches the journaled update bit-for-bit without
                // re-running Yrs `UndoManager` (whose internal HashMap iteration order is random).
                let applied = self
                    .doc
                    .transact_mut_with(LOCAL_ORIGIN)
                    .apply_update(prepared_upd);
                if applied.is_err() {
                    return Err(self.poison_on_commit_divergence());
                }
                self.flush_local_cache_delta();
                let actual_clock = u64::from(self.doc.transact().state_vector().get(&client_id));
                if actual_clock != prepared.post_engine_clock {
                    return Err(self.poison_on_commit_divergence());
                }
                let _ = self.undo_tracker.on_undo_committed();
                self.min_op_seq = self.next_op_seq(actual_clock);
                self.undo_shadow.staged = None;
                self.undo_shadow.dirty = false;
                if !self.tx_shadow.dirty {
                    let synced = Update::decode_v1(&prepared.batch.raw)
                        .ok()
                        .is_some_and(|u| {
                            self.tx_shadow
                                .doc
                                .transact_mut_with(REMOTE_ORIGIN)
                                .apply_update(u)
                                .is_ok()
                        });
                    if !synced {
                        self.tx_shadow.dirty = true;
                    }
                }
                self.tx_shadow.staged = None;
                self.last_prepared = None;

                tracing::info!(
                    name: "engine.undo",
                    codec = Codec::YrsV1.as_str(),
                    schema = u64::from(self.schema),
                    epoch = u64::from(self.epoch),
                    pending_count = self.pending_frames.len() as u64,
                    changed_parts = 0u64,
                    outcome = "undone",
                    reason = "none",
                );
            }
            PreparedKind::Redo => {
                if !matches_undo_staged {
                    return Err(CollabError::MissingBase);
                }
                self.undo_tracker.validate_redo(origin, self.epoch)?;
                // Apply the ALREADY VERIFIED `prepared_upd` produced by `undo_shadow.undo_mgr`
                // directly so live state matches the journaled update bit-for-bit without
                // re-running Yrs `UndoManager::redo_blocking` (random HashMap iteration order).
                let applied = self
                    .doc
                    .transact_mut_with(LOCAL_ORIGIN)
                    .apply_update(prepared_upd);
                if applied.is_err() {
                    return Err(self.poison_on_commit_divergence());
                }
                self.flush_local_cache_delta();
                let actual_clock = u64::from(self.doc.transact().state_vector().get(&client_id));
                if actual_clock != prepared.post_engine_clock {
                    return Err(self.poison_on_commit_divergence());
                }
                let _ = self.undo_tracker.on_redo_committed();
                self.min_op_seq = self.next_op_seq(actual_clock);
                self.undo_shadow.staged = None;
                self.undo_shadow.dirty = false;
                if !self.tx_shadow.dirty {
                    let synced = Update::decode_v1(&prepared.batch.raw)
                        .ok()
                        .is_some_and(|u| {
                            self.tx_shadow
                                .doc
                                .transact_mut_with(REMOTE_ORIGIN)
                                .apply_update(u)
                                .is_ok()
                        });
                    if !synced {
                        self.tx_shadow.dirty = true;
                    }
                }
                self.tx_shadow.staged = None;
                self.last_prepared = None;

                tracing::info!(
                    name: "engine.undo",
                    codec = Codec::YrsV1.as_str(),
                    schema = u64::from(self.schema),
                    epoch = u64::from(self.epoch),
                    pending_count = self.pending_frames.len() as u64,
                    changed_parts = 0u64,
                    outcome = "redone",
                    reason = "none",
                );
            }
        }

        Ok(prepared.batch)
    }

    fn transact(&mut self, origin: LocalOrigin, intent: Intent) -> Result<Batch> {
        let prepared = self.prepare_transact(origin, intent)?;
        self.commit_prepared(prepared)
    }

    fn import(&mut self, raw: &[u8]) -> Result<Applied> {
        self.check_not_poisoned()?;
        if raw.is_empty() {
            return Err(CollabError::CorruptInput {
                code: CorruptInputCode::EmptyPayload,
            });
        }
        if raw.len() > MAX_UPDATE_FRAME_BYTES {
            return Err(CollabError::BudgetExceeded);
        }

        let update = decode_yrs_update_v1_bounded(raw)?;
        let upper = update.state_vector();
        let lower = update.state_vector_lower();

        let sv_before = self.doc.transact().state_vector();
        let missing_dep = !sv_covers(&sv_before, &lower);
        let already_buffered = self.pending_frames.iter().any(|p| p.raw == raw);

        // Decide pending count and byte caps COMPLETELY BEFORE mutating live `self.doc`.
        let would_exceed_cap = !already_buffered
            && (self.pending_frames.len() >= MAX_YRS_PENDING_UPDATES
                || self.pending_bytes.saturating_add(raw.len()) > MAX_YRS_PENDING_BYTES);
        if would_exceed_cap && missing_dep {
            return Err(CollabError::BudgetExceeded);
        }

        if missing_dep {
            let max_p = self
                .resolved_cache
                .max_placement_rank()
                .saturating_add(MAX_PLACEMENT_RANK_WINDOW)
                .min(MAX_PLACEMENT_RANK);
            let max_l = self
                .resolved_cache
                .max_list_rank()
                .saturating_add(MAX_PLACEMENT_RANK_WINDOW)
                .min(MAX_PLACEMENT_RANK);
            validate_raw_update_in_empty_probe(raw, max_p, max_l, Some(&self.resolved_cache))?;
        } else {
            // Pre-validate `raw` on lockstep `tx_shadow` COMPLETELY BEFORE mutating live
            // `self.doc`. Captures every Inserted/Updated/Removed placement & list entry in
            // O(edit), rejecting out-of-range ranks, non-canonical keys, or over-budget
            // Kleppmann replay depths while leaving `self.doc` untouched.
            self.ensure_tx_shadow_synced()?;
            let shadow_upd = decode_yrs_update_v1_bounded(raw)?;
            *self
                .tx_shadow
                .probe
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = Some(TxShadowProbe::default());
            let shadow_apply_res = self
                .tx_shadow
                .doc
                .transact_mut_with(REMOTE_ORIGIN)
                .apply_update(shadow_upd);
            let captured_probe = self
                .tx_shadow
                .probe
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
                .unwrap_or_default();
            if shadow_apply_res.is_err() {
                self.tx_shadow.dirty = true;
                self.tx_shadow.staged = None;
                return Err(CollabError::CorruptInput {
                    code: CorruptInputCode::InvalidUpdateBytes,
                });
            }
            if would_exceed_cap && !sv_covers(&self.tx_shadow.doc.transact().state_vector(), &upper)
            {
                self.tx_shadow.dirty = true;
                self.tx_shadow.staged = None;
                return Err(CollabError::BudgetExceeded);
            }
            if let Err(err) = validate_shadow_probe(&captured_probe, &self.resolved_cache) {
                self.tx_shadow.dirty = true;
                self.tx_shadow.staged = None;
                return Err(err);
            }
        }

        let (collected, cache_delta) = if missing_dep {
            // Buffer out-of-order updates without calling `apply_update` so Yrs never
            // creates `Block::Skip` holes or prematurely advances `state_vector()`.
            if !already_buffered {
                self.pending_bytes = self.pending_bytes.saturating_add(raw.len());
                self.pending_frames.push(PendingYrsFrame {
                    raw: raw.to_vec(),
                    lower,
                    upper,
                });
            }
            (YrsImportCollector::default(), YrsCacheDelta::default())
        } else {
            // Ensure no stale local delta sits queued before arming import observers.
            self.flush_local_cache_delta();
            *self
                .import_collector
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = Some(YrsImportCollector::default());

            let apply_res = self
                .doc
                .transact_mut_with(REMOTE_ORIGIN)
                .apply_update(update);
            if apply_res.is_err() {
                *self
                    .import_collector
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = None;
                self.flush_local_cache_delta();
                self.tx_shadow.dirty = true;
                self.tx_shadow.staged = None;
                self.undo_shadow.dirty = true;
                self.undo_shadow.staged = None;
                self.last_prepared = None;
                return Err(CollabError::CorruptInput {
                    code: CorruptInputCode::InvalidUpdateBytes,
                });
            }

            let sv_mid = self.doc.transact().state_vector();
            if !sv_covers(&sv_mid, &upper) && !already_buffered {
                self.pending_bytes = self.pending_bytes.saturating_add(raw.len());
                self.pending_frames.push(PendingYrsFrame {
                    raw: raw.to_vec(),
                    lower,
                    upper,
                });
            }
            self.replay_pending();

            let col = self
                .import_collector
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
                .unwrap_or_default();
            let delta = self.drain_cache_delta();
            (col, delta)
        };

        // Scope ONLY newly discovered remote text containers (O(edit) instead of scanning all).
        let newly_registered_texts: Vec<EntityId> = collected.new_texts.iter().copied().collect();
        for &id in &newly_registered_texts {
            self.ensure_text_scoped(id);
        }

        self.undo_tracker.break_capture();
        self.last_prepared = None;
        self.tx_shadow.staged = None;
        self.undo_shadow.staged = None;

        // Keep lockstep shadows synced on import without cloning the whole doc.
        if !missing_dep {
            // `tx_shadow.doc` already applied `raw` during pre-validation; only catch up if
            // `replay_pending` applied additional buffered frames.
            if !self.tx_shadow.dirty
                && self.tx_shadow.doc.transact().state_vector()
                    != self.doc.transact().state_vector()
            {
                let shadow_sv = self.tx_shadow.doc.transact().state_vector();
                let diff = self.doc.transact().encode_diff_v1(&shadow_sv);
                if let Ok(upd) = Update::decode_v1(&diff) {
                    if self
                        .tx_shadow
                        .doc
                        .transact_mut_with(REMOTE_ORIGIN)
                        .apply_update(upd)
                        .is_err()
                    {
                        self.tx_shadow.dirty = true;
                    }
                } else {
                    self.tx_shadow.dirty = true;
                }
            }
            if !self.undo_shadow.dirty {
                let applied = decode_yrs_update_v1_bounded(raw).ok().is_some_and(|upd| {
                    self.undo_shadow
                        .doc
                        .transact_mut_with(REMOTE_ORIGIN)
                        .apply_update(upd)
                        .is_ok()
                });
                if applied {
                    if self.undo_shadow.doc.transact().state_vector()
                        != self.doc.transact().state_vector()
                    {
                        let shadow_sv = self.undo_shadow.doc.transact().state_vector();
                        let diff = self.doc.transact().encode_diff_v1(&shadow_sv);
                        if let Ok(upd) = Update::decode_v1(&diff) {
                            let _ = self
                                .undo_shadow
                                .doc
                                .transact_mut_with(REMOTE_ORIGIN)
                                .apply_update(upd);
                        }
                    }
                    for &id in &newly_registered_texts {
                        self.ensure_undo_shadow_text_scoped(id);
                    }
                    self.undo_shadow.undo_mgr.reset();
                } else {
                    self.undo_shadow.dirty = true;
                }
            }
        }

        let sv_after = self.doc.transact().state_vector();
        let delta_effects = self.resolved_cache.apply_delta(cache_delta);
        let (changed, mut effects) = build_yrs_import_effects(
            delta_effects,
            collected,
            &self.resolved_cache.resolved_nodes,
        );

        // Resolve shadowed writes directly from the decoded update's touched containers in O(edit).
        if sv_after != sv_before {
            for shadowed in probe_yrs_shadowed_writes(raw, &self.doc, &changed) {
                effects.push(shadowed);
            }
        }

        let pending = !self.pending_frames.is_empty() || self.doc.transact().has_missing_updates();
        let outcome = if pending { "pending" } else { "imported" };
        tracing::info!(
            name: "engine.import",
            codec = Codec::YrsV1.as_str(),
            schema = u64::from(self.schema),
            epoch = u64::from(self.epoch),
            pending_count = self.pending_frames.len() as u64,
            changed_parts = changed.len() as u64,
            outcome = outcome,
            reason = "none",
        );

        Ok(Applied {
            at: self.stamp(),
            effects,
            pending,
            changed,
        })
    }

    fn delta(&mut self, since: &Stamp) -> Result<Vec<u8>> {
        validate_stamp_compat(Codec::YrsV1, self.schema, self.epoch, since)?;
        let since_sv = decode_yrs_state_vector_v1_bounded(&since.vector)
            .map_err(|_| CollabError::MissingBase)?;
        Ok(self.doc.transact().encode_diff_v1(&since_sv))
    }

    fn checkpoint(&mut self, cut: Cut) -> Result<Checkpoint> {
        self.check_not_poisoned()?;
        match cut {
            Cut::Shallow { .. } => Err(CollabError::UnsupportedCut),
            Cut::Full => {
                let snapshot = self
                    .doc
                    .transact()
                    .encode_state_as_update_v1(&StateVector::default());
                let pending = if self.pending_frames.is_empty() {
                    None
                } else {
                    Some(encode_pending_sidecar(&self.pending_frames))
                };
                Ok(Checkpoint {
                    at: self.stamp(),
                    snapshot,
                    pending,
                    manifest: self.manifest,
                })
            }
        }
    }

    fn restore(&mut self, cp: &Checkpoint) -> Result<()> {
        validate_stamp_compat(Codec::YrsV1, self.schema, self.epoch, &cp.at)?;
        if cp.snapshot.is_empty() {
            return Err(CollabError::CorruptInput {
                code: CorruptInputCode::EmptyPayload,
            });
        }

        let client_id = peer_to_client_id(self.peer)?;
        let fresh_cache_delta: SharedCacheDelta = Arc::new(Mutex::new(YrsCacheDelta::default()));
        let fresh_collector: SharedImportCollector = Arc::new(Mutex::new(None));
        let fresh_doc = init_yrs_doc_observed(client_id, &fresh_cache_delta, &fresh_collector);
        let snap_update = decode_yrs_update_v1_bounded(&cp.snapshot)?;
        fresh_doc
            .transact_mut_with(REMOTE_ORIGIN)
            .apply_update(snap_update)
            .map_err(|_| CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            })?;

        let mut restored_pending = Vec::new();
        let mut restored_bytes = 0usize;
        if let Some(ref sidecar) = cp.pending {
            let chunks = decode_pending_sidecar(sidecar)?;
            for raw in chunks {
                let upd = decode_yrs_update_v1_bounded(&raw)?;
                let lower = upd.state_vector_lower();
                let upper = upd.state_vector();
                let sv_before = fresh_doc.transact().state_vector();
                let still_unresolved = if sv_covers(&sv_before, &lower) {
                    fresh_doc
                        .transact_mut_with(REMOTE_ORIGIN)
                        .apply_update(upd)
                        .map_err(|_| CollabError::CorruptInput {
                            code: CorruptInputCode::InvalidUpdateBytes,
                        })?;
                    !sv_covers(&fresh_doc.transact().state_vector(), &upper)
                } else {
                    true
                };
                if still_unresolved {
                    validate_raw_update_in_empty_probe(
                        &raw,
                        MAX_PLACEMENT_RANK,
                        MAX_PLACEMENT_RANK,
                        None,
                    )?;
                    if restored_pending.len() >= MAX_YRS_PENDING_UPDATES
                        || restored_bytes.saturating_add(raw.len()) > MAX_YRS_PENDING_BYTES
                    {
                        return Err(CollabError::BudgetExceeded);
                    }
                    restored_bytes = restored_bytes.saturating_add(raw.len());
                    restored_pending.push(PendingYrsFrame { raw, lower, upper });
                }
            }
        }

        validate_doc_maps_strict(&fresh_doc, MAX_PLACEMENT_RANK, MAX_PLACEMENT_RANK, None)?;

        if !cp.at.vector.is_empty() {
            let expected_sv = decode_yrs_state_vector_v1_bounded(&cp.at.vector)?;
            if fresh_doc.transact().state_vector() != expected_sv {
                return Err(CollabError::CorruptInput {
                    code: CorruptInputCode::DigestMismatch,
                });
            }
        }

        let mut scoped_texts = BTreeSet::new();
        let texts_reg = fresh_doc.get_or_insert_map("texts_registry");
        let existing_texts: Vec<EntityId> = {
            let txn = fresh_doc.transact();
            texts_reg
                .iter(&txn)
                .filter_map(|(k, _)| Uuid::parse_str(k).ok().map(EntityId))
                .collect()
        };
        for id in existing_texts {
            let text_ref = fresh_doc.get_or_insert_text(format!("text:{}", id.0));
            attach_text_import_observer(&text_ref, id, &fresh_collector);
            scoped_texts.insert(id);
        }

        let restored_clock = u64::from(fresh_doc.transact().state_vector().get(&client_id));
        let restored_claim_counter = {
            let tp = fresh_doc.get_or_insert_map("tree_placements");
            let lc = fresh_doc.get_or_insert_map("list_claims");
            let txn = fresh_doc.transact();
            let max_tree = read_placements_with_keys(&tp, &txn)
                .into_iter()
                .filter(|(_, r)| r.peer == self.peer.0)
                .map(|(_, r)| r.counter)
                .max()
                .unwrap_or(0);
            let max_list = read_list_claims(&lc, &txn)
                .into_iter()
                .filter(|c| c.peer == self.peer.0)
                .map(|c| c.counter)
                .max()
                .unwrap_or(0);
            max_tree.max(max_list)
        };
        let shadow_snap = fresh_doc
            .transact()
            .encode_state_as_update_v1(&StateVector::default());
        let tx_shadow_probe: SharedTxShadowProbe = Arc::new(Mutex::new(None));
        let tx_shadow_doc = init_yrs_tx_shadow_doc(client_id, &tx_shadow_probe);
        let tx_shadow_upd =
            Update::decode_v1(&shadow_snap).map_err(|_| CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            })?;
        tx_shadow_doc
            .transact_mut_with(REMOTE_ORIGIN)
            .apply_update(tx_shadow_upd)
            .map_err(|_| CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            })?;
        let (undo_shadow_doc, mut undo_shadow_mgr) = init_yrs_doc_and_undo(client_id);
        let undo_shadow_upd =
            Update::decode_v1(&shadow_snap).map_err(|_| CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            })?;
        undo_shadow_doc
            .transact_mut_with(REMOTE_ORIGIN)
            .apply_update(undo_shadow_upd)
            .map_err(|_| CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            })?;
        for &id in &scoped_texts {
            let text_ref = undo_shadow_doc.get_or_insert_text(format!("text:{}", id.0));
            undo_shadow_mgr.expand_scope(&undo_shadow_doc, &text_ref);
        }

        // Clear any deltas accumulated during restore snapshot replay and rebuild cache once.
        let _ = core::mem::take(&mut *fresh_cache_delta.lock().unwrap_or_else(|e| e.into_inner()));
        let restored_cache = YrsResolvedCache::from_doc(&fresh_doc);

        self.doc = fresh_doc;
        self.cache_delta = fresh_cache_delta;
        self.resolved_cache = restored_cache;
        self.import_collector = fresh_collector;
        self.scoped_texts = scoped_texts.clone();
        self.pending_frames = restored_pending;
        self.pending_bytes = restored_bytes;
        self.claim_counter = self.claim_counter.max(restored_claim_counter);
        self.min_op_seq = self.min_op_seq.max(restored_clock);
        self.tx_shadow = YrsTxShadow {
            claim_counter: self.claim_counter,
            probe: tx_shadow_probe,
            doc: tx_shadow_doc,
            dirty: false,
            staged: None,
        };
        self.undo_shadow = YrsUndoShadow {
            scoped_texts,
            undo_mgr: undo_shadow_mgr,
            doc: undo_shadow_doc,
            dirty: false,
            staged: None,
        };
        self.last_prepared = None;
        self.poisoned = false;
        self.undo_tracker.reset_for_epoch(self.epoch);
        self.manifest = cp.manifest;
        Ok(())
    }

    fn project(&self) -> Result<SemanticDoc> {
        self.check_not_poisoned()?;
        project_yrs_doc(&self.doc)
    }

    fn undo(&mut self, origin: LocalOrigin) -> Result<Batch> {
        let prepared = self.prepare_undo(origin)?;
        self.commit_prepared(prepared)
    }

    fn redo(&mut self, origin: LocalOrigin) -> Result<Batch> {
        let prepared = self.prepare_redo(origin)?;
        self.commit_prepared(prepared)
    }

    fn peer_clock_in_stamp(&self, stamp: &Stamp, peer: PeerId) -> Result<u64> {
        validate_stamp_compat(Codec::YrsV1, self.schema, self.epoch, stamp)?;
        if stamp.vector.is_empty() {
            return Ok(0);
        }
        let sv = decode_yrs_state_vector_v1_bounded(&stamp.vector)
            .map_err(|_| CollabError::MissingBase)?;
        let cid = peer_to_client_id(peer)?;
        Ok(u64::from(sv.get(&cid)))
    }
}

struct YrsIntentQuery<'a> {
    doc: &'a Doc,
    cache: &'a YrsResolvedCache,
}

impl IntentQuery for YrsIntentQuery<'_> {
    fn load_live_nodes(&self) -> BTreeMap<EntityId, Option<EntityId>> {
        self.cache
            .resolved_nodes
            .iter()
            .map(|(&id, (parent, _))| (id, *parent))
            .collect()
    }

    fn text_unicode_len(&self, target: EntityId) -> usize {
        let texts_reg = self.doc.get_or_insert_map("texts_registry");
        let exists = {
            let txn = self.doc.transact();
            texts_reg.get(&txn, &target.0.to_string()).is_some()
        };
        if !exists {
            return 0;
        }
        let text_ref = self.doc.get_or_insert_text(format!("text:{}", target.0));
        let txn = self.doc.transact();
        text_ref.get_string(&txn).chars().count()
    }

    fn list_len(&self, list_id: EntityId) -> usize {
        self.cache.resolved_lists.get(&list_id).map_or(0, Vec::len)
    }
}

const MAX_YRS_ANY_DEPTH: usize = 32;
/// Upper 11 bits forbidden by `yrs::block::ClientID::new` (`block.rs:85,93`:
/// `debug_assert!(value & (u64::MAX << 53) == 0)`).
const YRS_CLIENT_ID_MASK: u64 = u64::MAX << 53;

/// Zero-allocation cursor over untrusted lib0 v1 bytes used to bound every length/count field
/// against remaining input bytes BEFORE handing the slice to `yrs::Update::decode_v1` or
/// `yrs::StateVector::decode_v1` (which pre-allocate from untrusted varuint counts).
struct Lib0Cursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Lib0Cursor<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }

    fn read_u8(&mut self) -> Result<u8> {
        let b = *self.data.get(self.pos).ok_or(CollabError::CorruptInput {
            code: CorruptInputCode::InvalidUpdateBytes,
        })?;
        self.pos += 1;
        Ok(b)
    }

    fn skip(&mut self, n: usize) -> Result<()> {
        let end = self.pos.checked_add(n).ok_or(CollabError::CorruptInput {
            code: CorruptInputCode::InvalidUpdateBytes,
        })?;
        if end > self.data.len() {
            return Err(CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            });
        }
        self.pos = end;
        Ok(())
    }

    fn read_varuint(&mut self) -> Result<u64> {
        let mut out = 0u64;
        let mut shift = 0u32;
        for _ in 0..10 {
            let byte = self.read_u8()?;
            let chunk = u64::from(byte & 0x7f);
            if shift == 63 && chunk > 1 {
                return Err(CollabError::CorruptInput {
                    code: CorruptInputCode::InvalidUpdateBytes,
                });
            }
            out |= chunk << shift;
            if (byte & 0x80) == 0 {
                return Ok(out);
            }
            shift += 7;
        }
        Err(CollabError::CorruptInput {
            code: CorruptInputCode::InvalidUpdateBytes,
        })
    }

    fn read_var_u32(&mut self) -> Result<u32> {
        u32::try_from(self.read_varuint()?).map_err(|_| CollabError::CorruptInput {
            code: CorruptInputCode::InvalidUpdateBytes,
        })
    }

    fn read_client_id(&mut self) -> Result<u64> {
        let client = self.read_varuint()?;
        if (client & YRS_CLIENT_ID_MASK) != 0 {
            return Err(CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            });
        }
        Ok(client)
    }

    fn skip_varint(&mut self) -> Result<()> {
        for _ in 0..10 {
            let byte = self.read_u8()?;
            if (byte & 0x80) == 0 {
                return Ok(());
            }
        }
        Err(CollabError::CorruptInput {
            code: CorruptInputCode::InvalidUpdateBytes,
        })
    }

    fn read_var_bytes(&mut self) -> Result<&'a [u8]> {
        let len = usize::try_from(self.read_varuint()?).map_err(|_| CollabError::CorruptInput {
            code: CorruptInputCode::InvalidUpdateBytes,
        })?;
        let end = self.pos.checked_add(len).ok_or(CollabError::CorruptInput {
            code: CorruptInputCode::InvalidUpdateBytes,
        })?;
        if end > self.data.len() {
            return Err(CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            });
        }
        let slice = &self.data[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn skip_var_bytes(&mut self) -> Result<()> {
        self.read_var_bytes().map(|_| ())
    }

    fn skip_id(&mut self) -> Result<()> {
        let _client = self.read_client_id()?;
        let _clock = self.read_var_u32()?;
        Ok(())
    }

    fn skip_any(&mut self, depth: usize) -> Result<()> {
        if depth > MAX_YRS_ANY_DEPTH {
            return Err(CollabError::BudgetExceeded);
        }
        let tag = self.read_u8()?;
        match tag {
            127 | 126 | 121 | 120 => Ok(()),
            125 => self.skip_varint(),
            124 => self.skip(4),
            123 | 122 => self.skip(8),
            119 | 116 => self.skip_var_bytes(),
            118 => {
                let len = usize::try_from(self.read_varuint()?).map_err(|_| {
                    CollabError::CorruptInput {
                        code: CorruptInputCode::InvalidUpdateBytes,
                    }
                })?;
                if len > self.remaining() / 2 {
                    return Err(CollabError::CorruptInput {
                        code: CorruptInputCode::InvalidUpdateBytes,
                    });
                }
                for _ in 0..len {
                    self.skip_var_bytes()?;
                    self.skip_any(depth + 1)?;
                }
                Ok(())
            }
            117 => {
                let len = usize::try_from(self.read_varuint()?).map_err(|_| {
                    CollabError::CorruptInput {
                        code: CorruptInputCode::InvalidUpdateBytes,
                    }
                })?;
                if len > self.remaining() {
                    return Err(CollabError::CorruptInput {
                        code: CorruptInputCode::InvalidUpdateBytes,
                    });
                }
                for _ in 0..len {
                    self.skip_any(depth + 1)?;
                }
                Ok(())
            }
            _ => Err(CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            }),
        }
    }
}

/// Structurally pre-validate a Yrs v1 update so malformed varuint counts, >53-bit `ClientID`s,
/// reserved info bits, or `u32` clock overflows can never trigger unbounded allocations or panics
/// inside `yrs::Update::decode_v1`.
fn validate_yrs_update_v1(raw: &[u8]) -> Result<()> {
    if raw.is_empty() {
        return Err(CollabError::CorruptInput {
            code: CorruptInputCode::EmptyPayload,
        });
    }
    if raw.len() > MAX_UPDATE_FRAME_BYTES {
        return Err(CollabError::BudgetExceeded);
    }
    let mut cur = Lib0Cursor::new(raw);
    let num_clients = cur.read_var_u32()? as usize;
    // Each client section requires at least `num_blocks`, `client_id`, `clock` (3 bytes).
    if num_clients > cur.remaining() / 3 {
        return Err(CollabError::CorruptInput {
            code: CorruptInputCode::InvalidUpdateBytes,
        });
    }
    for _ in 0..num_clients {
        let num_blocks = cur.read_var_u32()? as usize;
        let _client = cur.read_client_id()?;
        let mut clock = cur.read_var_u32()?;
        if num_blocks > cur.remaining() {
            return Err(CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            });
        }
        for _ in 0..num_blocks {
            let info = cur.read_u8()?;
            let block_len: u32 = match info {
                // Exact GC (0) or Skip (10) block: upper flag bits must be clear, len > 0.
                0 | 10 => {
                    let len = cur.read_var_u32()?;
                    if len == 0 {
                        return Err(CollabError::CorruptInput {
                            code: CorruptInputCode::InvalidUpdateBytes,
                        });
                    }
                    len
                }
                // Item block: reserved bit 4 (`0b0001_0000`) is never set by `yrs::Item::info()`.
                _ => {
                    if (info & 0b0001_0000) != 0 {
                        return Err(CollabError::CorruptInput {
                            code: CorruptInputCode::InvalidUpdateBytes,
                        });
                    }
                    let tag = info & 0b0000_1111;
                    if !(1..=9).contains(&tag) {
                        return Err(CollabError::CorruptInput {
                            code: CorruptInputCode::InvalidUpdateBytes,
                        });
                    }
                    let has_origin = (info & 0b1000_0000) != 0;
                    let has_right_origin = (info & 0b0100_0000) != 0;
                    if has_origin {
                        cur.skip_id()?;
                    }
                    if has_right_origin {
                        cur.skip_id()?;
                    }
                    if !has_origin && !has_right_origin {
                        match cur.read_var_u32()? {
                            1 => cur.skip_var_bytes()?,
                            0 => cur.skip_id()?,
                            _ => {
                                return Err(CollabError::CorruptInput {
                                    code: CorruptInputCode::InvalidUpdateBytes,
                                });
                            }
                        }
                        if (info & 0b0010_0000) != 0 {
                            cur.skip_var_bytes()?;
                        }
                    }
                    match tag {
                        1 => cur.read_var_u32()?,
                        2 => {
                            // Quirk in yrs 0.28.2 (`block.rs`, `BLOCK_ITEM_JSON_REF_NUMBER`):
                            // `ItemContent::decode` casts `read_len()` to `i32` and loops
                            // `while remaining >= 0`, reading `len + 1` strings (and
                            // rejecting `len > i32::MAX`, which wraps negative in
                            // `try_reserve(remaining as usize)`).
                            let raw_len = cur.read_var_u32()?;
                            if raw_len > i32::MAX as u32 {
                                return Err(CollabError::CorruptInput {
                                    code: CorruptInputCode::InvalidUpdateBytes,
                                });
                            }
                            let count = raw_len + 1;
                            if (count as usize) > cur.remaining() {
                                return Err(CollabError::CorruptInput {
                                    code: CorruptInputCode::InvalidUpdateBytes,
                                });
                            }
                            for _ in 0..count {
                                cur.skip_var_bytes()?;
                            }
                            count
                        }
                        3 => {
                            cur.skip_var_bytes()?;
                            1
                        }
                        4 => {
                            let bytes = cur.read_var_bytes()?;
                            let text = core::str::from_utf8(bytes).map_err(|_| {
                                CollabError::CorruptInput {
                                    code: CorruptInputCode::InvalidUpdateBytes,
                                }
                            })?;
                            u32::try_from(text.encode_utf16().count()).map_err(|_| {
                                CollabError::CorruptInput {
                                    code: CorruptInputCode::InvalidUpdateBytes,
                                }
                            })?
                        }
                        5 => {
                            cur.skip_var_bytes()?;
                            1
                        }
                        6 => {
                            cur.skip_var_bytes()?;
                            cur.skip_var_bytes()?;
                            1
                        }
                        7 => {
                            // In yrs 0.28.2 (`types/mod.rs`), `DecoderV1::read_type_ref` reads
                            // 1 byte, and ONLY `TYPE_REFS_XML_ELEMENT` (3) writes a key string;
                            // `TYPE_REFS_XML_HOOK` (5) writes no key.
                            let type_ref = cur.read_u8()?;
                            match type_ref {
                                0 | 1 | 2 | 4 | 5 | 6 | 9 | 15 => {}
                                3 => cur.skip_var_bytes()?,
                                _ => {
                                    return Err(CollabError::CorruptInput {
                                        code: CorruptInputCode::InvalidUpdateBytes,
                                    });
                                }
                            }
                            1
                        }
                        8 => {
                            let n = cur.read_var_u32()?;
                            if (n as usize) > cur.remaining() {
                                return Err(CollabError::CorruptInput {
                                    code: CorruptInputCode::InvalidUpdateBytes,
                                });
                            }
                            for _ in 0..n {
                                cur.skip_any(0)?;
                            }
                            n
                        }
                        9 => {
                            // Reject `ItemContent::Doc` (SubDoc) blocks: each tag-9 block
                            // instantiates a full `yrs::Doc` during `Update::decode_v1`,
                            // enabling unbounded Doc allocation from a small frame. Maktab's
                            // collaboration schema does not use subdocuments.
                            return Err(CollabError::CorruptInput {
                                code: CorruptInputCode::InvalidUpdateBytes,
                            });
                        }
                        _ => unreachable!(),
                    }
                }
            };
            // `Update::decode` executes `clock += block.len()` without checked arithmetic.
            clock = clock
                .checked_add(block_len)
                .ok_or(CollabError::CorruptInput {
                    code: CorruptInputCode::InvalidUpdateBytes,
                })?;
        }
    }

    // Optional DeleteSet section.
    if cur.remaining() > 0 {
        let num_ds_clients = cur.read_var_u32()? as usize;
        if num_ds_clients > cur.remaining() / 2 {
            return Err(CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            });
        }
        for _ in 0..num_ds_clients {
            let _client = cur.read_client_id()?;
            let num_ranges = cur.read_var_u32()? as usize;
            if num_ranges > cur.remaining() / 2 {
                return Err(CollabError::CorruptInput {
                    code: CorruptInputCode::InvalidUpdateBytes,
                });
            }
            for _ in 0..num_ranges {
                let ds_clock = cur.read_var_u32()?;
                let ds_len = cur.read_var_u32()?;
                // `Range::<u32>::decode` executes `clock..(clock + len)` without checked add.
                ds_clock
                    .checked_add(ds_len)
                    .ok_or(CollabError::CorruptInput {
                        code: CorruptInputCode::InvalidUpdateBytes,
                    })?;
            }
        }
    }
    if cur.remaining() != 0 {
        return Err(CollabError::CorruptInput {
            code: CorruptInputCode::InvalidUpdateBytes,
        });
    }
    Ok(())
}

fn decode_yrs_update_v1_bounded(raw: &[u8]) -> Result<Update> {
    validate_yrs_update_v1(raw)?;
    Update::decode_v1(raw).map_err(|_| CollabError::CorruptInput {
        code: CorruptInputCode::InvalidUpdateBytes,
    })
}

fn decode_yrs_state_vector_v1_bounded(raw: &[u8]) -> Result<StateVector> {
    if raw.len() > MAX_UPDATE_FRAME_BYTES {
        return Err(CollabError::BudgetExceeded);
    }
    if !raw.is_empty() {
        let mut cur = Lib0Cursor::new(raw);
        let num_clients = cur.read_var_u32()? as usize;
        if num_clients > cur.remaining() / 2 {
            return Err(CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            });
        }
        for _ in 0..num_clients {
            let _client = cur.read_client_id()?;
            let _clock = cur.read_var_u32()?;
        }
        if cur.remaining() != 0 {
            return Err(CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            });
        }
    }
    StateVector::decode_v1(raw).map_err(|_| CollabError::CorruptInput {
        code: CorruptInputCode::InvalidUpdateBytes,
    })
}

fn collect_text_targets(intent: &Intent) -> Vec<EntityId> {
    let mut out = Vec::new();
    collect_text_targets_inner(intent, &mut out);
    out
}

fn collect_text_targets_inner(intent: &Intent, out: &mut Vec<EntityId>) {
    match intent {
        Intent::TextInsert { target, .. }
        | Intent::TextDelete { target, .. }
        | Intent::TextMark { target, .. }
        | Intent::TextUnmark { target, .. } => {
            if !out.contains(target) {
                out.push(*target);
            }
        }
        Intent::Compound(items) => {
            for item in items {
                collect_text_targets_inner(item, out);
            }
        }
        _ => {}
    }
}

fn encode_pending_sidecar(frames: &[PendingYrsFrame]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&(frames.len() as u32).to_be_bytes());
    for frame in frames {
        out.extend_from_slice(&(frame.raw.len() as u32).to_be_bytes());
        out.extend_from_slice(&frame.raw);
    }
    out
}

fn decode_pending_sidecar(bytes: &[u8]) -> Result<Vec<Vec<u8>>> {
    if bytes.len() < 4 {
        return Err(CollabError::CorruptInput {
            code: CorruptInputCode::InvalidUpdateBytes,
        });
    }
    let count = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    if count > MAX_YRS_PENDING_UPDATES {
        return Err(CollabError::BudgetExceeded);
    }
    if count > (bytes.len() - 4) / 4 {
        return Err(CollabError::CorruptInput {
            code: CorruptInputCode::InvalidUpdateBytes,
        });
    }
    let mut pos = 4usize;
    let mut total_bytes = 0usize;
    let mut out = Vec::with_capacity(count.min(64));
    for _ in 0..count {
        if pos + 4 > bytes.len() {
            return Err(CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            });
        }
        let len = u32::from_be_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]])
            as usize;
        pos += 4;
        if len > MAX_UPDATE_FRAME_BYTES || pos + len > bytes.len() {
            return Err(CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            });
        }
        total_bytes = total_bytes
            .checked_add(len)
            .ok_or(CollabError::BudgetExceeded)?;
        if total_bytes > MAX_YRS_PENDING_BYTES {
            return Err(CollabError::BudgetExceeded);
        }
        out.push(bytes[pos..pos + len].to_vec());
        pos += len;
    }
    if pos != bytes.len() {
        return Err(CollabError::CorruptInput {
            code: CorruptInputCode::InvalidUpdateBytes,
        });
    }
    Ok(out)
}

/// Deterministic fractional-index midpoint generator over printable lowercase ASCII (`a..=z`).
fn order_key_at(siblings: &[String], index: Option<u32>) -> String {
    let len = siblings.len();
    let idx = index.map(|i| (i as usize).min(len)).unwrap_or(len);
    let left = if idx == 0 {
        None
    } else {
        siblings.get(idx - 1).map(String::as_str)
    };
    let right = siblings.get(idx).map(String::as_str);
    midpoint_key(left, right)
}

fn midpoint_key(left: Option<&str>, right: Option<&str>) -> String {
    let l = left.unwrap_or("").as_bytes();
    let r = right.unwrap_or("").as_bytes();
    let max_len = l.len().max(r.len());
    let mut out = Vec::with_capacity(max_len + 2);
    for i in 0..=max_len {
        let lb = if i < l.len() { l[i] } else { b'a' };
        let rb = if i < r.len() { r[i] } else { b'z' + 1 };
        if lb + 1 < rb {
            out.push(lb + (rb - lb) / 2);
            return String::from_utf8(out).unwrap_or_else(|_| String::from("m"));
        }
        out.push(lb);
    }
    out.push(b'm');
    String::from_utf8(out).unwrap_or_else(|_| String::from("m"))
}

fn read_placements_with_keys(
    placements_map: &MapRef,
    txn: &impl ReadTxn,
) -> Vec<(String, PlacementRecord)> {
    let mut records = Vec::new();
    for (k, val) in placements_map.iter(txn) {
        if let Out::Any(Any::String(s)) = val {
            if let Ok(rec) = serde_json::from_str::<PlacementRecord>(&s) {
                records.push((k.to_string(), rec));
            }
        }
    }
    records
}

fn resolve_placements_keyed(
    records: &[(String, PlacementRecord)],
) -> BTreeMap<EntityId, PlacementRecord> {
    // 1. Replay placement records in Kleppmann `(rank, peer, counter, entity, key)` order with
    //    cycle-skip: any move that would close a cycle is ignored and the entity keeps its
    //    previously applied parent and fractional `order_key`.
    let mut ordered: Vec<(&str, &PlacementRecord)> =
        records.iter().map(|(k, r)| (k.as_str(), r)).collect();
    ordered.sort_by(|(ka, ra), (kb, rb)| {
        (ra.rank, ra.peer, ra.counter, ra.entity, *ka)
            .cmp(&(rb.rank, rb.peer, rb.counter, rb.entity, *kb))
    });

    let mut applied: BTreeMap<EntityId, PlacementRecord> = BTreeMap::new();
    let mut applied_children: BTreeMap<EntityId, BTreeSet<EntityId>> = BTreeMap::new();
    for (_, rec) in ordered {
        if placement_would_create_cycle(rec, &applied, &applied_children) {
            continue;
        }
        set_applied_record(
            &mut applied,
            &mut applied_children,
            rec.entity,
            Some(rec.clone()),
        );
    }

    // 2. Hide explicitly deleted nodes and their entire descendant subtrees in O(N).
    let mut deleted_memo: BTreeMap<EntityId, bool> = BTreeMap::new();
    let all_ids: Vec<EntityId> = applied.keys().copied().collect();
    let hidden_ids: BTreeSet<EntityId> = all_ids
        .into_iter()
        .filter(|&id| is_deleted_or_under_deleted_memo(id, &applied, &mut deleted_memo))
        .collect();
    applied.retain(|id, _| !hidden_ids.contains(id));

    // 3. Detach any orphan whose parent does not exist in the live set.
    let live_ids: BTreeSet<EntityId> = applied.keys().copied().collect();
    for rec in applied.values_mut() {
        if let Some(p) = rec.parent {
            if !live_ids.contains(&p) {
                rec.parent = None;
            }
        }
    }

    applied
}

fn read_list_claims(list_claims_map: &MapRef, txn: &impl ReadTxn) -> Vec<ListClaim> {
    let mut claims = Vec::new();
    for (_, val) in list_claims_map.iter(txn) {
        if let Out::Any(Any::String(s)) = val {
            if let Ok(rec) = serde_json::from_str::<ListClaim>(&s) {
                claims.push(rec);
            }
        }
    }
    claims
}

fn resolve_lists(claims: &[ListClaim]) -> BTreeMap<EntityId, Vec<ListClaim>> {
    let mut best: BTreeMap<(EntityId, EntityId), ListClaim> = BTreeMap::new();
    for claim in claims {
        let key = (claim.list_id, claim.item_id);
        let replace = match best.get(&key) {
            None => true,
            Some(prev) => {
                (claim.rank, claim.peer, claim.counter) > (prev.rank, prev.peer, prev.counter)
            }
        };
        if replace {
            best.insert(key, claim.clone());
        }
    }
    let mut per_list: BTreeMap<EntityId, Vec<ListClaim>> = BTreeMap::new();
    for claim in best.into_values() {
        if !claim.deleted {
            per_list.entry(claim.list_id).or_default().push(claim);
        }
    }
    for items in per_list.values_mut() {
        items.sort_by(|a, b| {
            a.order_key
                .cmp(&b.order_key)
                .then_with(|| a.item_id.cmp(&b.item_id))
        });
    }
    per_list
}

/// Apply an entire `Intent` (including nested `Intent::Compound`) inside ONE single `TransactionMut`
/// so compound operations commit atomically and form a single undo step.
fn apply_yrs_intent_atomic(
    doc: &Doc,
    peer: PeerId,
    claim_counter: &mut u64,
    txn_origin: &[u8],
    intent: &Intent,
) -> Result<()> {
    let nodes_meta = doc.get_or_insert_map("nodes_meta");
    let tree_placements = doc.get_or_insert_map("tree_placements");
    let list_claims = doc.get_or_insert_map("list_claims");
    let texts_reg = doc.get_or_insert_map("texts_registry");
    let doc_meta = doc.get_or_insert_map("doc_meta");

    // Pre-register every referenced text container before opening the single TransactionMut.
    let mut text_refs = BTreeMap::new();
    for target in collect_text_targets(intent) {
        text_refs.insert(target, doc.get_or_insert_text(format!("text:{}", target.0)));
    }

    let mut txn = doc.transact_mut_with(txn_origin);
    let ctx = YrsRoots {
        nodes_meta: &nodes_meta,
        tree_placements: &tree_placements,
        list_claims: &list_claims,
        texts_reg: &texts_reg,
        doc_meta: &doc_meta,
        text_refs: &text_refs,
    };
    apply_yrs_intent_in_txn(&mut txn, &ctx, peer, claim_counter, intent)
}

struct YrsRoots<'a> {
    nodes_meta: &'a MapRef,
    tree_placements: &'a MapRef,
    list_claims: &'a MapRef,
    texts_reg: &'a MapRef,
    doc_meta: &'a MapRef,
    text_refs: &'a BTreeMap<EntityId, yrs::TextRef>,
}

fn apply_yrs_intent_in_txn(
    txn: &mut TransactionMut<'_>,
    roots: &YrsRoots<'_>,
    peer: PeerId,
    claim_counter: &mut u64,
    intent: &Intent,
) -> Result<()> {
    match intent {
        Intent::CreateNode {
            id,
            parent,
            index,
            node_kind,
            attrs,
        } => {
            let all = read_placements_with_keys(roots.tree_placements, txn);
            let max_rank = all.iter().map(|(_, r)| r.rank).max().unwrap_or(0);
            let live = resolve_placements_keyed(&all);
            if live.contains_key(id) {
                return Err(CollabError::InvalidIntent {
                    code: IntentErrorCode::DuplicateEntityId,
                });
            }
            if let Some(p) = parent {
                if !live.contains_key(p) {
                    return Err(CollabError::InvalidIntent {
                        code: IntentErrorCode::TargetNotFound,
                    });
                }
            }
            let mut siblings: Vec<String> = live
                .values()
                .filter(|r| r.parent == *parent)
                .map(|r| r.order_key.clone())
                .collect();
            siblings.sort();
            let order_key = order_key_at(&siblings, *index);
            let next_counter = claim_counter
                .checked_add(1)
                .ok_or(CollabError::BudgetExceeded)?;
            let rank = checked_next_rank(max_rank)?;
            *claim_counter = next_counter;
            let record = PlacementRecord {
                entity: *id,
                parent: *parent,
                order_key,
                rank,
                peer: peer.0,
                counter: next_counter,
                deleted: false,
            };
            let key = canonical_placement_key(&record);
            let val = serde_json::to_string(&record).map_err(|_| CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            })?;
            roots.tree_placements.insert(txn, key, val);
            roots
                .nodes_meta
                .insert(txn, format!("kind:{}", id.0), node_kind.as_str());
            for (k, v) in attrs {
                roots
                    .nodes_meta
                    .insert(txn, format!("attr:{}:{k}", id.0), v.as_str());
            }
            Ok(())
        }
        Intent::MoveNode {
            id,
            new_parent,
            index,
        } => {
            let all = read_placements_with_keys(roots.tree_placements, txn);
            let max_rank = all.iter().map(|(_, r)| r.rank).max().unwrap_or(0);
            let live = resolve_placements_keyed(&all);
            if !live.contains_key(id) {
                return Err(CollabError::InvalidIntent {
                    code: IntentErrorCode::TargetNotFound,
                });
            }
            if let Some(p) = new_parent {
                if *p == *id {
                    return Err(CollabError::InvalidIntent {
                        code: IntentErrorCode::CycleDetected,
                    });
                }
                if !live.contains_key(p) {
                    return Err(CollabError::InvalidIntent {
                        code: IntentErrorCode::TargetNotFound,
                    });
                }
                let mut cur = Some(*p);
                while let Some(anc) = cur {
                    if anc == *id {
                        return Err(CollabError::InvalidIntent {
                            code: IntentErrorCode::CycleDetected,
                        });
                    }
                    cur = live.get(&anc).and_then(|r| r.parent);
                }
            }
            let mut siblings: Vec<String> = live
                .values()
                .filter(|r| r.parent == *new_parent && r.entity != *id)
                .map(|r| r.order_key.clone())
                .collect();
            siblings.sort();
            let order_key = order_key_at(&siblings, *index);
            let next_counter = claim_counter
                .checked_add(1)
                .ok_or(CollabError::BudgetExceeded)?;
            let rank = checked_next_rank(max_rank)?;
            *claim_counter = next_counter;
            let record = PlacementRecord {
                entity: *id,
                parent: *new_parent,
                order_key,
                rank,
                peer: peer.0,
                counter: next_counter,
                deleted: false,
            };
            let key = canonical_placement_key(&record);
            let val = serde_json::to_string(&record).map_err(|_| CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            })?;
            roots.tree_placements.insert(txn, key, val);
            Ok(())
        }
        Intent::DeleteNode { id } => {
            let all = read_placements_with_keys(roots.tree_placements, txn);
            let max_rank = all.iter().map(|(_, r)| r.rank).max().unwrap_or(0);
            let live = resolve_placements_keyed(&all);
            if !live.contains_key(id) {
                return Err(CollabError::InvalidIntent {
                    code: IntentErrorCode::TargetNotFound,
                });
            }
            let next_counter = claim_counter
                .checked_add(1)
                .ok_or(CollabError::BudgetExceeded)?;
            let rank = checked_next_rank(max_rank)?;
            *claim_counter = next_counter;
            let record = PlacementRecord {
                entity: *id,
                parent: None,
                order_key: String::new(),
                rank,
                peer: peer.0,
                counter: next_counter,
                deleted: true,
            };
            let key = canonical_placement_key(&record);
            let val = serde_json::to_string(&record).map_err(|_| CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            })?;
            roots.tree_placements.insert(txn, key, val);
            Ok(())
        }
        Intent::SetAttr { id, key, value } => {
            let live =
                resolve_placements_keyed(&read_placements_with_keys(roots.tree_placements, txn));
            if !live.contains_key(id) {
                return Err(CollabError::InvalidIntent {
                    code: IntentErrorCode::TargetNotFound,
                });
            }
            let attr_key = format!("attr:{}:{key}", id.0);
            match value {
                Some(v) => {
                    roots.nodes_meta.insert(txn, attr_key, v.as_str());
                }
                None => {
                    roots.nodes_meta.remove(txn, &attr_key);
                }
            }
            Ok(())
        }
        Intent::TextInsert { target, pos, text } => {
            let text_ref = roots
                .text_refs
                .get(target)
                .ok_or(CollabError::InvalidIntent {
                    code: IntentErrorCode::TargetNotFound,
                })?;
            let current = text_ref.get_string(txn);
            let byte_pos = scalar_to_utf8_offset(&current, *pos as usize)?;
            roots.texts_reg.insert(txn, target.0.to_string(), true);
            text_ref.insert(txn, byte_pos as u32, text);
            Ok(())
        }
        Intent::TextDelete { target, pos, len } => {
            let text_ref = roots
                .text_refs
                .get(target)
                .ok_or(CollabError::InvalidIntent {
                    code: IntentErrorCode::TargetNotFound,
                })?;
            let current = text_ref.get_string(txn);
            let start_scalar = *pos as usize;
            let end_scalar =
                start_scalar
                    .checked_add(*len as usize)
                    .ok_or(CollabError::InvalidIntent {
                        code: IntentErrorCode::OutOfBounds,
                    })?;
            let start_byte = scalar_to_utf8_offset(&current, start_scalar)?;
            let end_byte = scalar_to_utf8_offset(&current, end_scalar)?;
            text_ref.remove_range(txn, start_byte as u32, (end_byte - start_byte) as u32);
            Ok(())
        }
        Intent::TextMark {
            target,
            start,
            end,
            key,
            value,
        } => {
            if start >= end {
                return Err(CollabError::InvalidIntent {
                    code: IntentErrorCode::OutOfBounds,
                });
            }
            let text_ref = roots
                .text_refs
                .get(target)
                .ok_or(CollabError::InvalidIntent {
                    code: IntentErrorCode::TargetNotFound,
                })?;
            let current = text_ref.get_string(txn);
            let start_byte = scalar_to_utf8_offset(&current, *start as usize)?;
            let end_byte = scalar_to_utf8_offset(&current, *end as usize)?;
            let attrs = Attrs::from([(Arc::from(key.as_str()), Any::from(value.as_str()))]);
            text_ref.format(
                txn,
                start_byte as u32,
                (end_byte - start_byte) as u32,
                attrs,
            );
            Ok(())
        }
        Intent::TextUnmark {
            target,
            start,
            end,
            key,
        } => {
            if start >= end {
                return Err(CollabError::InvalidIntent {
                    code: IntentErrorCode::OutOfBounds,
                });
            }
            let text_ref = roots
                .text_refs
                .get(target)
                .ok_or(CollabError::InvalidIntent {
                    code: IntentErrorCode::TargetNotFound,
                })?;
            let current = text_ref.get_string(txn);
            let start_byte = scalar_to_utf8_offset(&current, *start as usize)?;
            let end_byte = scalar_to_utf8_offset(&current, *end as usize)?;
            let attrs = Attrs::from([(Arc::from(key.as_str()), Any::Null)]);
            text_ref.format(
                txn,
                start_byte as u32,
                (end_byte - start_byte) as u32,
                attrs,
            );
            Ok(())
        }
        Intent::ListInsert {
            list_id,
            index,
            item_id,
            value,
        } => {
            let all = read_list_claims(roots.list_claims, txn);
            let max_rank = all.iter().map(|c| c.rank).max().unwrap_or(0);
            let lists = resolve_lists(&all);
            let keys: Vec<String> = lists
                .get(list_id)
                .map(|v| v.iter().map(|c| c.order_key.clone()).collect())
                .unwrap_or_default();
            let order_key = order_key_at(&keys, Some(*index));
            let next_counter = claim_counter
                .checked_add(1)
                .ok_or(CollabError::BudgetExceeded)?;
            let rank = checked_next_rank(max_rank)?;
            *claim_counter = next_counter;
            let claim = ListClaim {
                list_id: *list_id,
                item_id: *item_id,
                order_key,
                value: value.clone(),
                rank,
                peer: peer.0,
                counter: next_counter,
                deleted: false,
            };
            let key = canonical_list_claim_key(&claim);
            let val = serde_json::to_string(&claim).map_err(|_| CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            })?;
            roots.list_claims.insert(txn, key, val);
            Ok(())
        }
        Intent::ListMove { list_id, from, to } => {
            let all = read_list_claims(roots.list_claims, txn);
            let max_rank = all.iter().map(|c| c.rank).max().unwrap_or(0);
            let lists = resolve_lists(&all);
            let items = lists.get(list_id).ok_or(CollabError::InvalidIntent {
                code: IntentErrorCode::TargetNotFound,
            })?;
            let f = *from as usize;
            let t = *to as usize;
            if f >= items.len() || t >= items.len() {
                return Err(CollabError::InvalidIntent {
                    code: IntentErrorCode::OutOfBounds,
                });
            }
            let moving = &items[f];
            let others: Vec<String> = items
                .iter()
                .enumerate()
                .filter(|(idx, _)| *idx != f)
                .map(|(_, c)| c.order_key.clone())
                .collect();
            let order_key = order_key_at(&others, Some(t as u32));
            let next_counter = claim_counter
                .checked_add(1)
                .ok_or(CollabError::BudgetExceeded)?;
            let rank = checked_next_rank(max_rank)?;
            *claim_counter = next_counter;
            let claim = ListClaim {
                list_id: *list_id,
                item_id: moving.item_id,
                order_key,
                value: moving.value.clone(),
                rank,
                peer: peer.0,
                counter: next_counter,
                deleted: false,
            };
            let key = canonical_list_claim_key(&claim);
            let val = serde_json::to_string(&claim).map_err(|_| CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            })?;
            roots.list_claims.insert(txn, key, val);
            Ok(())
        }
        Intent::ListSet {
            list_id,
            index,
            value,
        } => {
            let all = read_list_claims(roots.list_claims, txn);
            let max_rank = all.iter().map(|c| c.rank).max().unwrap_or(0);
            let lists = resolve_lists(&all);
            let items = lists.get(list_id).ok_or(CollabError::InvalidIntent {
                code: IntentErrorCode::TargetNotFound,
            })?;
            let target = items
                .get(*index as usize)
                .ok_or(CollabError::InvalidIntent {
                    code: IntentErrorCode::OutOfBounds,
                })?;
            let next_counter = claim_counter
                .checked_add(1)
                .ok_or(CollabError::BudgetExceeded)?;
            let rank = checked_next_rank(max_rank)?;
            *claim_counter = next_counter;
            let claim = ListClaim {
                list_id: *list_id,
                item_id: target.item_id,
                order_key: target.order_key.clone(),
                value: value.clone(),
                rank,
                peer: peer.0,
                counter: next_counter,
                deleted: false,
            };
            let key = canonical_list_claim_key(&claim);
            let val = serde_json::to_string(&claim).map_err(|_| CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            })?;
            roots.list_claims.insert(txn, key, val);
            Ok(())
        }
        Intent::ListDelete { list_id, index } => {
            let all = read_list_claims(roots.list_claims, txn);
            let max_rank = all.iter().map(|c| c.rank).max().unwrap_or(0);
            let lists = resolve_lists(&all);
            let items = lists.get(list_id).ok_or(CollabError::InvalidIntent {
                code: IntentErrorCode::TargetNotFound,
            })?;
            let target = items
                .get(*index as usize)
                .ok_or(CollabError::InvalidIntent {
                    code: IntentErrorCode::OutOfBounds,
                })?;
            let next_counter = claim_counter
                .checked_add(1)
                .ok_or(CollabError::BudgetExceeded)?;
            let rank = checked_next_rank(max_rank)?;
            *claim_counter = next_counter;
            let claim = ListClaim {
                list_id: *list_id,
                item_id: target.item_id,
                order_key: target.order_key.clone(),
                value: String::new(),
                rank,
                peer: peer.0,
                counter: next_counter,
                deleted: true,
            };
            let key = canonical_list_claim_key(&claim);
            let val = serde_json::to_string(&claim).map_err(|_| CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            })?;
            roots.list_claims.insert(txn, key, val);
            Ok(())
        }
        Intent::SetMetadata { key, value } => {
            match value {
                Some(v) => {
                    roots.doc_meta.insert(txn, key.as_str(), v.as_str());
                }
                None => {
                    roots.doc_meta.remove(txn, key);
                }
            }
            Ok(())
        }
        Intent::Compound(items) => {
            if items.is_empty() {
                return Err(CollabError::InvalidIntent {
                    code: IntentErrorCode::EmptyCompound,
                });
            }
            for item in items {
                apply_yrs_intent_in_txn(txn, roots, peer, claim_counter, item)?;
            }
            Ok(())
        }
        Intent::UndoStep { .. } | Intent::RedoStep { .. } => Err(CollabError::InvalidIntent {
            code: IntentErrorCode::InvalidOrigin,
        }),
    }
}

fn project_yrs_doc(doc: &Doc) -> Result<SemanticDoc> {
    let mut sem = SemanticDoc::default();
    let nodes_meta = doc.get_or_insert_map("nodes_meta");
    let tree_placements = doc.get_or_insert_map("tree_placements");
    let list_claims = doc.get_or_insert_map("list_claims");
    let texts_reg = doc.get_or_insert_map("texts_registry");
    let doc_meta = doc.get_or_insert_map("doc_meta");

    let text_ids: Vec<EntityId>;
    {
        let txn = doc.transact();
        let resolved = resolve_placements_keyed(&read_placements_with_keys(&tree_placements, &txn));

        let mut kinds: BTreeMap<EntityId, String> = BTreeMap::new();
        let mut attrs_map: BTreeMap<EntityId, BTreeMap<String, String>> = BTreeMap::new();
        for (k, v) in nodes_meta.iter(&txn) {
            let Out::Any(Any::String(val)) = v else {
                continue;
            };
            if let Some(rest) = k.strip_prefix("kind:") {
                if let Ok(uuid) = Uuid::parse_str(rest) {
                    kinds.insert(EntityId(uuid), val.to_string());
                }
            } else if let Some(rest) = k.strip_prefix("attr:") {
                if let Some((uuid_str, attr_key)) = rest.split_once(':') {
                    if let Ok(uuid) = Uuid::parse_str(uuid_str) {
                        attrs_map
                            .entry(EntityId(uuid))
                            .or_default()
                            .insert(String::from(attr_key), val.to_string());
                    }
                }
            }
        }

        let mut by_parent: BTreeMap<Option<EntityId>, Vec<&PlacementRecord>> = BTreeMap::new();
        for rec in resolved.values() {
            by_parent.entry(rec.parent).or_default().push(rec);
        }
        for (parent, mut siblings) in by_parent {
            siblings.sort_by(|a, b| {
                a.order_key
                    .cmp(&b.order_key)
                    .then_with(|| a.entity.cmp(&b.entity))
            });
            for (order, rec) in siblings.into_iter().enumerate() {
                sem.nodes.insert(
                    rec.entity,
                    SemanticNode {
                        id: rec.entity,
                        parent,
                        order: order as u32,
                        node_kind: kinds.remove(&rec.entity).unwrap_or_default(),
                        attrs: attrs_map.remove(&rec.entity).unwrap_or_default(),
                    },
                );
            }
        }

        for (list_id, items) in resolve_lists(&read_list_claims(&list_claims, &txn)) {
            sem.lists.insert(
                list_id,
                items
                    .into_iter()
                    .map(|c| SemanticListItem {
                        item_id: c.item_id,
                        value: c.value,
                    })
                    .collect(),
            );
        }

        text_ids = texts_reg
            .iter(&txn)
            .filter_map(|(k, _)| Uuid::parse_str(k).ok().map(EntityId))
            .collect();

        for (k, v) in doc_meta.iter(&txn) {
            if let Out::Any(Any::String(s)) = v {
                sem.metadata.insert(k.to_string(), s.to_string());
            }
        }
    }

    for entity_id in text_ids {
        let text_ref = doc.get_or_insert_text(format!("text:{}", entity_id.0));
        let txn = doc.transact();
        let diffs = text_ref.diff(&txn, YChange::identity);
        let mut runs = Vec::new();
        for chunk in diffs {
            if let Out::Any(Any::String(s)) = chunk.insert {
                let mut marks = BTreeMap::new();
                if let Some(attrs) = chunk.attributes {
                    for (mk, mv) in attrs.iter() {
                        if let Some(val_str) = yrs_any_to_string(mv) {
                            marks.insert(mk.to_string(), val_str);
                        }
                    }
                }
                runs.push(RichTextRun {
                    text: s.to_string(),
                    marks,
                });
            }
        }
        let merged = coalesce_runs(&runs);
        if !merged.is_empty() || sem.nodes.contains_key(&entity_id) {
            sem.texts.insert(entity_id, merged);
        }
    }

    Ok(sem)
}

fn build_yrs_import_effects(
    delta: YrsDeltaEffects,
    col: YrsImportCollector,
    live_nodes: &BTreeMap<EntityId, (Option<EntityId>, String)>,
) -> (Vec<EntityId>, EffectSet) {
    let mut changed = BTreeSet::new();
    let mut effects = EffectSet::default();
    let mut seen: BTreeSet<(EntityId, EffectKind)> = BTreeSet::new();

    for (entity, kind) in delta.tree_effects {
        changed.insert(entity);
        if seen.insert((entity, kind)) {
            effects.push(Effect {
                entity,
                kind,
                field: None,
                shadowed: false,
            });
        }
    }

    for entity in col.attr_entities {
        if delta.created_or_deleted.contains(&entity) || !live_nodes.contains_key(&entity) {
            continue;
        }
        changed.insert(entity);
        if seen.insert((entity, EffectKind::AttrWrite)) {
            effects.push(Effect {
                entity,
                kind: EffectKind::AttrWrite,
                field: None,
                shadowed: false,
            });
        }
    }

    for entity in col.text_edits.into_iter().chain(col.new_texts) {
        changed.insert(entity);
        if seen.insert((entity, EffectKind::TextEdit)) {
            effects.push(Effect {
                entity,
                kind: EffectKind::TextEdit,
                field: None,
                shadowed: false,
            });
        }
    }

    for list_id in delta.list_changed {
        changed.insert(list_id);
        if seen.insert((list_id, EffectKind::ListEdit)) {
            effects.push(Effect {
                entity: list_id,
                kind: EffectKind::ListEdit,
                field: None,
                shadowed: false,
            });
        }
    }

    (changed.into_iter().collect(), effects)
}

/// Resolve shadowed writes directly by applying `raw` into a disposable empty probe doc and
/// checking ONLY the touched keys against `live_doc` in O(edit) (no full projection or fallback).
fn probe_yrs_shadowed_writes(raw: &[u8], live_doc: &Doc, changed: &[EntityId]) -> Vec<Effect> {
    let mut out = Vec::new();
    let Ok(upd) = decode_yrs_update_v1_bounded(raw) else {
        return out;
    };
    let probe = Doc::with_options(DocOptions {
        client_id: ClientID::new(1),
        offset_kind: OffsetKind::Bytes,
        skip_gc: true,
        ..DocOptions::default()
    });
    let nodes_meta = probe.get_or_insert_map("nodes_meta");
    let tree_placements = probe.get_or_insert_map("tree_placements");
    let list_claims = probe.get_or_insert_map("list_claims");
    if probe.transact_mut().apply_update(upd).is_err() {
        return out;
    }

    let live_nodes_meta = live_doc.get_or_insert_map("nodes_meta");
    let live_txn = live_doc.transact();
    let txn = probe.transact();
    let mut seen: BTreeSet<(EntityId, EffectKind, Option<String>)> = BTreeSet::new();

    // 1. Exact node attribute writes (`attr:<uuid>:<key>`) checked in O(1) against live `nodes_meta`.
    for (k, v) in nodes_meta.iter(&txn) {
        let Some(rest) = k.strip_prefix("attr:") else {
            continue;
        };
        let Some((uuid_str, attr_key)) = rest.split_once(':') else {
            continue;
        };
        let Ok(uuid) = Uuid::parse_str(uuid_str) else {
            continue;
        };
        let entity = EntityId(uuid);
        let written = match v {
            Out::Any(Any::String(s)) => Some(s.to_string()),
            _ => None,
        };
        let current = match live_nodes_meta.get(&live_txn, k) {
            Some(Out::Any(Any::String(s))) => Some(s.to_string()),
            _ => None,
        };
        if !changed.contains(&entity) || written != current {
            let field = Some(attr_key.to_string());
            if seen.insert((entity, EffectKind::AttrWrite, field.clone())) {
                out.push(Effect {
                    entity,
                    kind: EffectKind::AttrWrite,
                    field,
                    shadowed: true,
                });
            }
        }
    }

    // 2. Shadowed placement claims (losing concurrent move or delete).
    for (_, rec) in read_placements_with_keys(&tree_placements, &txn) {
        let kind = if rec.deleted {
            EffectKind::NodeDelete
        } else {
            EffectKind::NodeMove
        };
        if !changed.contains(&rec.entity) && seen.insert((rec.entity, kind, None)) {
            out.push(Effect {
                entity: rec.entity,
                kind,
                field: None,
                shadowed: true,
            });
        }
    }

    // 3. Shadowed list claims.
    for claim in read_list_claims(&list_claims, &txn) {
        if !changed.contains(&claim.list_id)
            && seen.insert((claim.list_id, EffectKind::ListEdit, None))
        {
            out.push(Effect {
                entity: claim.list_id,
                kind: EffectKind::ListEdit,
                field: None,
                shadowed: true,
            });
        }
    }

    out
}

fn yrs_any_to_string(v: &Any) -> Option<String> {
    match v {
        Any::String(s) => Some(s.to_string()),
        Any::Bool(b) => Some(if *b {
            String::from("true")
        } else {
            String::from("false")
        }),
        Any::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use yrs::block::ItemContent;
    use yrs::branch::Branch;
    use yrs::encoding::write::Write;
    use yrs::types::TypeRef;
    use yrs::updates::encoder::{Encoder, EncoderV1};

    fn encode_single_item_update(content: &ItemContent) -> Vec<u8> {
        let mut enc = EncoderV1::new();
        enc.write_var(1u32); // 1 client
        enc.write_var(1u32); // 1 block
        enc.write_client(ClientID::new(10));
        enc.write_var(0u32); // clock = 0
        enc.write_info(content.get_ref_number());
        enc.write_parent_info(true);
        enc.write_string("root");
        content.encode(&mut enc);
        enc.write_var(0u32); // empty delete set
        enc.to_vec()
    }

    #[test]
    fn validate_yrs_update_v1_covers_all_content_types_type_refs_and_rejects_subdoc_blocks() {
        // 1. Every allowed non-subdoc ItemContent variant must pass BOTH our validator and yrs.
        let allowed_contents: Vec<(&str, ItemContent)> = vec![
            ("Deleted", ItemContent::Deleted(3)),
            ("Binary", ItemContent::Binary(vec![0xde, 0xad, 0xbe, 0xef])),
            ("String", ItemContent::String("hello world".into())),
            ("Embed", ItemContent::Embed(Any::String("img".into()))),
            (
                "Format",
                ItemContent::Format(Arc::from("bold"), Box::new(Any::Bool(true))),
            ),
            (
                "Any",
                ItemContent::Any(vec![
                    Any::Null,
                    Any::Bool(true),
                    Any::Number(yrs::Number::Float(42.0)),
                    Any::String("x".into()),
                ]),
            ),
        ];
        for (label, content) in allowed_contents {
            let raw = encode_single_item_update(&content);
            assert!(
                validate_yrs_update_v1(&raw).is_ok(),
                "validator must accept {label}"
            );
            assert!(
                Update::decode_v1(&raw).is_ok(),
                "Update::decode_v1 must accept {label}"
            );
        }

        // 2. Every TypeRef (including XmlHook which writes NO key, XmlElement which writes a key,
        //    and TypeRef::SubDoc = 9) must pass BOTH our validator and yrs.
        let type_refs: Vec<(&str, TypeRef)> = vec![
            ("Array", TypeRef::Array),
            ("Map", TypeRef::Map),
            ("Text", TypeRef::Text),
            ("XmlElement", TypeRef::XmlElement(Arc::from("p"))),
            ("XmlFragment", TypeRef::XmlFragment),
            ("XmlHook", TypeRef::XmlHook),
            ("XmlText", TypeRef::XmlText),
            ("SubDoc", TypeRef::SubDoc),
        ];
        for (label, type_ref) in type_refs {
            let content = ItemContent::Type(Branch::new(type_ref));
            let raw = encode_single_item_update(&content);
            assert!(
                validate_yrs_update_v1(&raw).is_ok(),
                "validator must accept TypeRef::{label}"
            );
            assert!(
                Update::decode_v1(&raw).is_ok(),
                "Update::decode_v1 must accept TypeRef::{label}"
            );
        }

        // 3. JSON tag-2 quirk: yrs 0.28.2 reads `len + 1` strings (`while remaining >= 0`).
        let mut json_enc = EncoderV1::new();
        json_enc.write_var(1u32);
        json_enc.write_var(1u32);
        json_enc.write_client(ClientID::new(10));
        json_enc.write_var(0u32);
        json_enc.write_info(2); // BLOCK_ITEM_JSON_REF_NUMBER
        json_enc.write_parent_info(true);
        json_enc.write_string("root");
        json_enc.write_len(1); // len = 1 -> yrs reads 1 + 1 = 2 strings
        json_enc.write_string("{\"a\":1}");
        json_enc.write_string("{\"b\":2}");
        json_enc.write_var(0u32);
        let json_raw = json_enc.to_vec();
        assert!(validate_yrs_update_v1(&json_raw).is_ok());
        assert!(Update::decode_v1(&json_raw).is_ok());

        // 4. Content tag 9 (`ItemContent::Doc` / SubDoc) is decodable by yrs (allocating a Doc)
        //    and MUST be rejected by `validate_yrs_update_v1` to prevent Doc-allocation bombs.
        let subdoc_raw = encode_single_item_update(&ItemContent::Doc(None, Doc::new()));
        assert!(Update::decode_v1(&subdoc_raw).is_ok());
        assert_eq!(
            validate_yrs_update_v1(&subdoc_raw),
            Err(CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes
            })
        );
    }

    #[test]
    fn validate_yrs_update_v1_rejects_multi_subdoc_allocation_bomb_and_fuzz_entry_is_bounded() {
        let mut enc = EncoderV1::new();
        let subdoc_count = 512u32;
        enc.write_var(1u32); // 1 client
        enc.write_var(subdoc_count);
        enc.write_client(ClientID::new(10));
        enc.write_var(0u32); // clock = 0
        let sample = ItemContent::Doc(None, Doc::new());
        for _ in 0..subdoc_count {
            enc.write_info(sample.get_ref_number());
            enc.write_parent_info(true);
            enc.write_string("r");
            sample.encode(&mut enc);
        }
        enc.write_var(0u32);
        let bomb = enc.to_vec();

        assert_eq!(
            validate_yrs_update_v1(&bomb),
            Err(CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes
            })
        );
        // Must execute cleanly through the fuzz entry point without allocating 512 Docs.
        crate::preservation::fuzz_entry(&bomb);
    }

    #[test]
    fn validate_yrs_update_v1_accepts_real_multi_type_doc_state_including_xml_element_and_hook() {
        use yrs::{Array, ArrayPrelim, MapPrelim, XmlElementPrelim, XmlFragment, XmlTextPrelim};

        let doc = Doc::with_options(DocOptions {
            client_id: ClientID::new(42),
            offset_kind: OffsetKind::Bytes,
            skip_gc: true,
            ..DocOptions::default()
        });
        let text = doc.get_or_insert_text("body");
        let map = doc.get_or_insert_map("meta");
        let arr = doc.get_or_insert_array("items");
        let frag = doc.get_or_insert_xml_fragment("xml");
        {
            let mut txn = doc.transact_mut();
            text.insert(&mut txn, 0, "hello world");
            text.format(
                &mut txn,
                0,
                5,
                Attrs::from([(Arc::from("bold"), Any::Bool(true))]),
            );
            map.insert(&mut txn, "title", "report");
            map.insert(&mut txn, "nested", MapPrelim::from([("k", "v")]));
            arr.insert(&mut txn, 0, "first");
            arr.insert(&mut txn, 1, ArrayPrelim::from(["nested-item"]));
            arr.remove(&mut txn, 0);
            let _ = frag.insert(&mut txn, 0, XmlElementPrelim::empty("section"));
            let _ = frag.insert(&mut txn, 1, XmlTextPrelim::new("xml text"));
        }
        // Also integrate a real `TypeRef::XmlHook` branch into the same Doc before encoding.
        let hook_upd = encode_single_item_update(&ItemContent::Type(Branch::new(TypeRef::XmlHook)));
        doc.transact_mut()
            .apply_update(Update::decode_v1(&hook_upd).expect("decode hook update"))
            .expect("apply hook update into multi-type doc");

        let encoded = doc
            .transact()
            .encode_state_as_update_v1(&StateVector::default());
        assert!(
            validate_yrs_update_v1(&encoded).is_ok(),
            "validator must accept real multi-type Doc state with text/map/array/xml/hook"
        );
        assert!(
            Update::decode_v1(&encoded).is_ok(),
            "Update::decode_v1 must accept real multi-type Doc state"
        );
    }

    #[test]
    fn validate_yrs_update_v1_rejects_client_id_mask_overflow_reserved_bits_and_clock_overflow() {
        // Exact 13-byte libFuzzer crash input from fuzz-smoke (`manifest` target):
        // client_id varuint exceeds 53 bits, which trips `ClientID::new` (`value & MASK == 0`).
        let fuzz_crash: &[u8] = &[
            0x01, 0x00, 0xea, 0xff, 0xff, 0xca, 0xff, 0xff, 0xff, 0xff, 0x00, 0x28, 0x00,
        ];
        assert_eq!(
            validate_yrs_update_v1(fuzz_crash),
            Err(CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes
            })
        );
        assert_eq!(
            decode_yrs_update_v1_bounded(fuzz_crash).unwrap_err(),
            CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes
            }
        );
        // Must survive the full manifest fuzz entry point without panicking.
        crate::preservation::fuzz_entry(fuzz_crash);

        // State vector with >53-bit client_id must also be rejected before `ClientID::new`.
        let sv_overflow: &[u8] = &[0x01, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x10, 0x00];
        assert_eq!(
            decode_yrs_state_vector_v1_bounded(sv_overflow).unwrap_err(),
            CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes
            }
        );

        // DeleteSet with >53-bit client_id must be rejected.
        let ds_client_overflow: &[u8] = &[
            0x00, 0x01, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x10, 0x00,
        ];
        assert_eq!(
            validate_yrs_update_v1(ds_client_overflow),
            Err(CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes
            })
        );

        // Reserved info bit 4 (`0x10`) and GC/Skip with upper flag bits set must be rejected.
        let reserved_item_info: &[u8] = &[
            0x01, 0x01, 0x01, 0x00, 0x14, 0x01, 0x01, b'r', 0x01, b'a', 0x00,
        ];
        assert_eq!(
            validate_yrs_update_v1(reserved_item_info),
            Err(CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes
            })
        );
        let flagged_gc: &[u8] = &[0x01, 0x01, 0x01, 0x00, 0x20, 0x01, 0x00];
        assert_eq!(
            validate_yrs_update_v1(flagged_gc),
            Err(CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes
            })
        );

        // Block clock + len overflowing `u32` must be rejected before `clock += block.len()`.
        let block_clock_overflow: &[u8] = &[
            0x01, 0x01, 0x01, 0xff, 0xff, 0xff, 0xff, 0x0f, 0x00, 0x01, 0x00,
        ];
        assert_eq!(
            validate_yrs_update_v1(block_clock_overflow),
            Err(CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes
            })
        );

        // DeleteSet range `clock + len` overflowing `u32` must be rejected before `Range::decode`.
        let ds_clock_overflow: &[u8] =
            &[0x00, 0x01, 0x01, 0x01, 0xff, 0xff, 0xff, 0xff, 0x0f, 0x01];
        assert_eq!(
            validate_yrs_update_v1(ds_clock_overflow),
            Err(CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes
            })
        );
    }

    #[test]
    fn yrs_resolved_cache_deep_chain_2000_move_and_cycle_finishes_fast() {
        const DEPTH: usize = 2_000;
        let start = std::time::Instant::now();

        let ids: Vec<EntityId> = (0..DEPTH)
            .map(|i| EntityId(Uuid::from_u128(0x9000_0000 + i as u128)))
            .collect();

        let mut cache = YrsResolvedCache::default();
        let mut all_records = Vec::with_capacity(DEPTH + 2);
        let mut init_delta = YrsCacheDelta::default();
        for (i, &entity) in ids.iter().enumerate() {
            let parent = if i == 0 { None } else { Some(ids[i - 1]) };
            let rec = PlacementRecord {
                entity,
                parent,
                order_key: String::from("m"),
                rank: (i + 1) as u64,
                peer: 10,
                counter: (i + 1) as u64,
                deleted: false,
            };
            let key = canonical_placement_key(&rec);
            all_records.push((key.clone(), rec.clone()));
            init_delta.placements.push(PlacementChange {
                key,
                old: None,
                new: Some(rec),
            });
        }
        let init_effects = cache.apply_delta(init_delta);
        assert_eq!(init_effects.tree_effects.len(), DEPTH);
        assert_eq!(cache.resolved_nodes.len(), DEPTH);

        // Move the leaf at depth 1999 to sit under depth 1997 (exercises ancestor walk + DFS).
        let leaf = ids[DEPTH - 1];
        let leaf_move = PlacementRecord {
            entity: leaf,
            parent: Some(ids[DEPTH - 3]),
            order_key: String::from("n"),
            rank: (DEPTH + 1) as u64,
            peer: 10,
            counter: (DEPTH + 1) as u64,
            deleted: false,
        };
        let leaf_key = canonical_placement_key(&leaf_move);
        all_records.push((leaf_key.clone(), leaf_move.clone()));
        let move_effects = cache.apply_delta(YrsCacheDelta {
            placements: vec![PlacementChange {
                key: leaf_key,
                old: None,
                new: Some(leaf_move),
            }],
            list_claims: Vec::new(),
        });
        assert_eq!(
            move_effects.tree_effects,
            vec![(leaf, EffectKind::NodeMove)]
        );

        // Close a 1999-node cycle by moving root `ids[0]` under `leaf` (higher rank, so
        // Kleppmann cycle-skip ignores it and `ids[0]` retains its prior `(None, "m")` placement).
        let cycle_move = PlacementRecord {
            entity: ids[0],
            parent: Some(leaf),
            order_key: String::from("z"),
            rank: (DEPTH + 2) as u64,
            peer: 20,
            counter: 1,
            deleted: false,
        };
        let cycle_key = canonical_placement_key(&cycle_move);
        all_records.push((cycle_key.clone(), cycle_move.clone()));
        let cycle_effects = cache.apply_delta(YrsCacheDelta {
            placements: vec![PlacementChange {
                key: cycle_key,
                old: None,
                new: Some(cycle_move),
            }],
            list_claims: Vec::new(),
        });
        assert!(
            cycle_effects.tree_effects.is_empty(),
            "cycle-skipped move must leave prior placement untouched and emit no NodeMove"
        );
        assert_eq!(
            cache
                .resolved_nodes
                .get(&ids[0])
                .map(|(p, k)| (*p, k.as_str())),
            Some((None, "m"))
        );

        // Full `resolve_placements_keyed` must agree with the incremental cache and stay O(N).
        let full = resolve_placements_keyed(&all_records);
        assert_eq!(full.len(), cache.resolved_nodes.len());
        for (&id, rec) in &full {
            assert_eq!(
                cache.resolved_nodes.get(&id).map(|(p, o)| (*p, o.as_str())),
                Some((rec.parent, rec.order_key.as_str()))
            );
        }

        let elapsed = start.elapsed();
        assert!(
            elapsed < std::time::Duration::from_secs(5),
            "2000-deep chain resolution + cycle detection took {elapsed:?} (expected O(N))"
        );
    }

    fn make_test_yrs_engine(doc_seed: u128, peer: PeerId) -> YrsEngine {
        YrsEngine::new(EngineConfig {
            doc_id: DocumentId(Uuid::from_u128(doc_seed)),
            codec: Codec::YrsV1,
            schema: 1,
            epoch: 1,
            peer,
            manifest: Digest([0x42; 32]),
        })
        .expect("create YrsEngine")
    }

    fn encode_raw_placements_update(peer: u64, entries: &[(String, PlacementRecord)]) -> Vec<u8> {
        let doc = init_yrs_doc_only(ClientID::new(peer));
        let tp = doc.get_or_insert_map("tree_placements");
        let nm = doc.get_or_insert_map("nodes_meta");
        {
            let mut txn = doc.transact_mut();
            for (key, rec) in entries {
                let val = serde_json::to_string(rec).expect("serialize placement");
                tp.insert(&mut txn, key.as_str(), val);
                nm.insert(&mut txn, format!("kind:{}", rec.entity.0), "section");
            }
        }
        let update = doc
            .transact()
            .encode_state_as_update_v1(&StateVector::default());
        update
    }

    #[test]
    fn yrs_import_rejects_out_of_range_ranks_and_leaves_doc_unchanged() {
        let mut eng = make_test_yrs_engine(0x7100, PeerId(20));
        let n1 = EntityId(Uuid::from_u128(0x7101));
        let n2 = EntityId(Uuid::from_u128(0x7102));

        let valid_rec = PlacementRecord {
            entity: n1,
            parent: None,
            order_key: String::from("m"),
            rank: 1,
            peer: 10,
            counter: 1,
            deleted: false,
        };
        let valid_raw =
            encode_raw_placements_update(10, &[(canonical_placement_key(&valid_rec), valid_rec)]);
        eng.import(&valid_raw).expect("valid initial import");

        let stamp_before = eng.stamp();
        let digest_before = eng.project().expect("project before").canonical_digest();

        for (idx, bad_rank) in [
            u64::MAX,
            MAX_PLACEMENT_RANK + 1,
            1 + MAX_PLACEMENT_RANK_WINDOW + 1,
        ]
        .into_iter()
        .enumerate()
        {
            let peer = 30 + idx as u64;
            let bad_rec = PlacementRecord {
                entity: n2,
                parent: None,
                order_key: String::from("n"),
                rank: bad_rank,
                peer,
                counter: 1,
                deleted: false,
            };
            let raw =
                encode_raw_placements_update(peer, &[(canonical_placement_key(&bad_rec), bad_rec)]);
            assert_eq!(
                eng.import(&raw),
                Err(CollabError::CorruptInput {
                    code: CorruptInputCode::InvalidUpdateBytes,
                }),
                "out-of-range rank {bad_rank} must be rejected"
            );
            assert_eq!(
                eng.stamp(),
                stamp_before,
                "doc stamp must remain unchanged after rejecting rank {bad_rank}"
            );
            assert_eq!(
                eng.project()
                    .expect("project after reject")
                    .canonical_digest(),
                digest_before,
                "doc projection must remain unchanged after rejecting rank {bad_rank}"
            );
        }

        // Subsequent legitimate import must succeed cleanly.
        let ok_rec = PlacementRecord {
            entity: n2,
            parent: None,
            order_key: String::from("n"),
            rank: 2,
            peer: 40,
            counter: 1,
            deleted: false,
        };
        let ok_raw =
            encode_raw_placements_update(40, &[(canonical_placement_key(&ok_rec), ok_rec)]);
        eng.import(&ok_raw)
            .expect("valid follow-up import after rejected ranks");
        assert!(eng
            .project()
            .expect("project final")
            .nodes
            .contains_key(&n2));
    }

    #[test]
    fn yrs_import_rejects_non_canonical_placement_key_and_key_breaks_ties() {
        let mut eng = make_test_yrs_engine(0x7200, PeerId(20));
        let p1 = EntityId(Uuid::from_u128(0x7201));
        let p2 = EntityId(Uuid::from_u128(0x7202));
        let child = EntityId(Uuid::from_u128(0x7203));

        let setup_recs = [
            PlacementRecord {
                entity: p1,
                parent: None,
                order_key: String::from("g"),
                rank: 1,
                peer: 10,
                counter: 1,
                deleted: false,
            },
            PlacementRecord {
                entity: p2,
                parent: None,
                order_key: String::from("m"),
                rank: 2,
                peer: 10,
                counter: 2,
                deleted: false,
            },
            PlacementRecord {
                entity: child,
                parent: Some(p1),
                order_key: String::from("m"),
                rank: 3,
                peer: 10,
                counter: 3,
                deleted: false,
            },
        ];
        let setup_entries: Vec<(String, PlacementRecord)> = setup_recs
            .iter()
            .cloned()
            .map(|r| (canonical_placement_key(&r), r))
            .collect();
        let setup_raw = encode_raw_placements_update(10, &setup_entries);
        eng.import(&setup_raw).expect("setup import");

        let stamp_before = eng.stamp();
        let digest_before = eng.project().expect("project before").canonical_digest();

        // Two distinct map keys carrying the EXACT SAME `(entity, rank, peer, counter)` tuple
        // with different parents: one canonical, one non-canonical.
        let rec_a = PlacementRecord {
            entity: child,
            parent: Some(p1),
            order_key: String::from("a"),
            rank: 4,
            peer: 15,
            counter: 1,
            deleted: false,
        };
        let rec_b = PlacementRecord {
            entity: child,
            parent: Some(p2),
            order_key: String::from("z"),
            rank: 4,
            peer: 15,
            counter: 1,
            deleted: false,
        };
        let key_a = canonical_placement_key(&rec_a);
        let key_b = format!("{key_a}:alt");

        let hostile_raw = encode_raw_placements_update(
            15,
            &[
                (key_a.clone(), rec_a.clone()),
                (key_b.clone(), rec_b.clone()),
            ],
        );
        assert_eq!(
            eng.import(&hostile_raw),
            Err(CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            }),
            "non-canonical placement map key must be rejected on import"
        );
        assert_eq!(
            eng.restore(&Checkpoint {
                at: Stamp {
                    codec: Codec::YrsV1,
                    schema: 1,
                    epoch: 1,
                    vector: Vec::new(),
                    frontier: Vec::new(),
                },
                snapshot: hostile_raw,
                pending: None,
                manifest: Digest([0x42; 32]),
            }),
            Err(CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            }),
            "non-canonical placement map key must be rejected on restore"
        );
        assert_eq!(eng.stamp(), stamp_before);
        assert_eq!(
            eng.project()
                .expect("project after reject")
                .canonical_digest(),
            digest_before
        );

        // Even if fed directly into the incremental cache and full resolver in either order,
        // the map key tie-breaker makes BOTH agree deterministically (`key_b > key_a` -> `p2`).
        let mut base_entries = setup_entries;
        base_entries.push((key_a, rec_a));
        base_entries.push((key_b, rec_b));
        let mut rev_entries = base_entries.clone();
        rev_entries.reverse();

        let full_fwd = resolve_placements_keyed(&base_entries);
        let full_rev = resolve_placements_keyed(&rev_entries);
        assert_eq!(full_fwd.get(&child).and_then(|r| r.parent), Some(p2));
        assert_eq!(full_rev.get(&child).and_then(|r| r.parent), Some(p2));

        let mut cache_fwd = YrsResolvedCache::default();
        let _ = cache_fwd.apply_delta(YrsCacheDelta {
            placements: base_entries
                .iter()
                .map(|(k, r)| PlacementChange {
                    key: k.clone(),
                    old: None,
                    new: Some(r.clone()),
                })
                .collect(),
            list_claims: Vec::new(),
        });
        let mut cache_rev = YrsResolvedCache::default();
        let _ = cache_rev.apply_delta(YrsCacheDelta {
            placements: rev_entries
                .iter()
                .map(|(k, r)| PlacementChange {
                    key: k.clone(),
                    old: None,
                    new: Some(r.clone()),
                })
                .collect(),
            list_claims: Vec::new(),
        });
        assert_eq!(
            cache_fwd.resolved_nodes.get(&child).map(|(p, _)| *p),
            Some(Some(p2))
        );
        assert_eq!(cache_fwd.resolved_nodes, cache_rev.resolved_nodes);
        for (&id, rec) in &full_fwd {
            assert_eq!(
                cache_fwd
                    .resolved_nodes
                    .get(&id)
                    .map(|(p, o)| (*p, o.as_str())),
                Some((rec.parent, rec.order_key.as_str()))
            );
        }
    }

    #[test]
    fn yrs_10000_node_reparented_chain_rejects_old_rank_op_fast() {
        const COUNT: usize = 10_000;
        const CHUNK: usize = 500;
        let start = std::time::Instant::now();

        let ids: Vec<EntityId> = (0..COUNT)
            .map(|i| EntityId(Uuid::from_u128(0x8000_0000 + i as u128)))
            .collect();

        let mut eng = make_test_yrs_engine(0x7300, PeerId(20));
        let author = init_yrs_doc_only(ClientID::new(10));
        let tp = author.get_or_insert_map("tree_placements");
        let nm = author.get_or_insert_map("nodes_meta");
        let mut prev_sv = StateVector::default();
        let mut rank = 0u64;
        let mut counter = 0u64;

        // 1. Create 10,000 nodes at root in bounded chunks.
        for chunk in ids.chunks(CHUNK) {
            {
                let mut txn = author.transact_mut();
                for &entity in chunk {
                    rank += 1;
                    counter += 1;
                    let rec = PlacementRecord {
                        entity,
                        parent: None,
                        order_key: String::from("m"),
                        rank,
                        peer: 10,
                        counter,
                        deleted: false,
                    };
                    let key = canonical_placement_key(&rec);
                    let val = serde_json::to_string(&rec).expect("serialize create");
                    tp.insert(&mut txn, key, val);
                    nm.insert(&mut txn, format!("kind:{}", entity.0), "section");
                }
            }
            let diff = author.transact().encode_diff_v1(&prev_sv);
            prev_sv = author.transact().state_vector();
            eng.import(&diff).expect("import create chunk");
        }

        // 2. Re-parent all 9,999 non-root nodes into a 10,000-deep chain (`ids[i]` under `ids[i-1]`).
        for start_idx in (1..COUNT).step_by(CHUNK) {
            let end_idx = (start_idx + CHUNK).min(COUNT);
            {
                let mut txn = author.transact_mut();
                for i in start_idx..end_idx {
                    rank += 1;
                    counter += 1;
                    let rec = PlacementRecord {
                        entity: ids[i],
                        parent: Some(ids[i - 1]),
                        order_key: String::from("m"),
                        rank,
                        peer: 10,
                        counter,
                        deleted: false,
                    };
                    let key = canonical_placement_key(&rec);
                    let val = serde_json::to_string(&rec).expect("serialize reparent");
                    tp.insert(&mut txn, key, val);
                }
            }
            let diff = author.transact().encode_diff_v1(&prev_sv);
            prev_sv = author.transact().state_vector();
            eng.import(&diff).expect("import reparent chunk");
        }

        assert_eq!(eng.resolved_cache.resolved_nodes.len(), COUNT);
        assert_eq!(
            eng.resolved_cache
                .resolved_nodes
                .get(&ids[COUNT - 1])
                .map(|(p, _)| *p),
            Some(Some(ids[COUNT - 2]))
        );

        // 3. An old-rank op (`rank = 1`, > MAX_KLEPPMANN_REPLAY_OPS behind the head) must be
        //    rejected immediately with `BudgetExceeded` without replaying the 10,000-node chain.
        let stamp_before = eng.stamp();
        let old_rank_rec = PlacementRecord {
            entity: ids[0],
            parent: Some(ids[COUNT - 1]),
            order_key: String::from("z"),
            rank: 1,
            peer: 30,
            counter: 1,
            deleted: false,
        };
        let old_rank_raw = encode_raw_placements_update(
            30,
            &[(canonical_placement_key(&old_rank_rec), old_rank_rec)],
        );
        assert_eq!(
            eng.import(&old_rank_raw),
            Err(CollabError::BudgetExceeded),
            "old-rank op exceeding Kleppmann replay depth must fail with BudgetExceeded"
        );
        assert_eq!(eng.stamp(), stamp_before);
        assert_eq!(
            eng.resolved_cache
                .resolved_nodes
                .get(&ids[0])
                .map(|(p, _)| *p),
            Some(None)
        );

        // 4. A fresh-rank op near the head must still be accepted cleanly.
        let fresh_rec = PlacementRecord {
            entity: ids[COUNT - 1],
            parent: Some(ids[COUNT - 3]),
            order_key: String::from("n"),
            rank: rank + 1,
            peer: 31,
            counter: 1,
            deleted: false,
        };
        let fresh_raw =
            encode_raw_placements_update(31, &[(canonical_placement_key(&fresh_rec), fresh_rec)]);
        eng.import(&fresh_raw)
            .expect("fresh-rank op after rejected old-rank op must succeed");
        assert_eq!(
            eng.resolved_cache
                .resolved_nodes
                .get(&ids[COUNT - 1])
                .map(|(p, _)| *p),
            Some(Some(ids[COUNT - 3]))
        );

        let elapsed = start.elapsed();
        assert!(
            elapsed < std::time::Duration::from_secs(10),
            "10,000-node re-parented chain + old-rank rejection took {elapsed:?}"
        );
    }
}
