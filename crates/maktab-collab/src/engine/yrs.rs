//! Fallback `CollabEngine` adapter backed by Yrs `=0.28.2` (`Codec::YrsV1`).
//!
//! Emulates `MovableTree` and `MovableList` via immutable placement records keyed canonically by
//! `{entity}:{rank:016x}:{peer:016x}:{counter:016x}` and replayed in Kleppmann
//! `(rank, peer, counter, entity, key)` order with cycle-skip (a move that would close a cycle
//! is skipped so the entity retains its previous applied parent and fractional `order_key`;
//! this refines the original S05-01 "detach lowest-ranked edge" wording while preserving all
//! unresolved inputs for replay). Local placement and list writes advance causal
//! `rank = max_rank + 1` (checked, never saturating).
//!
//! Untrusted frames are scanned at the lib0 level before integration:
//! - **Writer identity.** Every placement / list record must name the Yrs client whose item
//!   carries it (`record.peer == item.id.client`); overwrites resolve their map key through an
//!   item-key index of integrated items. Replay work is attributed by that client id.
//! - **Rank admission.** A record's rank may not exceed the number of clock units the doc holds
//!   after integrating its frame (sum of the state vector). An honest Lamport rank `R` implies
//!   `R` records exist in its causal past, so honest frames always pass once that past has
//!   arrived; frames over budget are parked (never rejected) until the doc catches up. A forged
//!   rank jump can therefore never exhaust the `2^53 - 1` rank space or lock writers out.
//! - **Quarantine.** A buffered frame whose dependencies are present but which still fails
//!   validation is dropped and counted; it never fails an unrelated import.
//!
//! Replay is one in-place Kleppmann pass over the placement log with a rewind cursor and a
//! forward cursor (removed entries stay as tombstones until the rewind undoes them). Concurrent
//! frames merge into the same pass and every `import` / `replay_step` call processes at most
//! [`MAX_KLEPPMANN_REPLAY_OPS`] log entries; `project()` shows the last fully resolved state
//! until the pass completes. An optional per-writer quota hook can park one writer's changes on
//! its own queue without blocking other writers. Local commits finish any outstanding pass and
//! apply synchronously. Deleted parents hide their descendant subtrees, siblings sort by
//! `(order_key, entity_id)`, delete sets are preserved (`skip_gc: true`), `Intent::Compound`
//! runs inside one single Yrs transaction, and `CollabError::UnsupportedCut` is returned for
//! shallow cuts.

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
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::ops::Bound;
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
/// Hard upper bound on total buffered bytes across pending updates (4 MiB). Also bounds the
/// deferred effect bookkeeping of an in-progress replay pass (exceeding it finishes the pass).
pub const MAX_YRS_PENDING_BYTES: usize = 4 * 1024 * 1024;
/// Maximum valid placement/list rank (`2^53 - 1`, matching `MAX_WRITER_PEER_ID`).
const MAX_PLACEMENT_RANK: u64 = MAX_WRITER_PEER_ID;
/// Maximum Kleppmann log entries processed per `import` or `replay_step` call.
pub const MAX_KLEPPMANN_REPLAY_OPS: usize = 2_048;

const SIDECAR_V3_MAGIC: &[u8; 4] = b"YRS3";

/// Decision returned by a per-writer replay-work quota hook before a writer's placement changes
/// join the shared Kleppmann replay.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReplayQuotaDecision {
    /// Admit the writer's changes now and process at most `max_entries` (clamped to
    /// [`MAX_KLEPPMANN_REPLAY_OPS`]) log entries in this call.
    Allow { max_entries: usize },
    /// Park this writer's changes on its own queue (never rejected). Other writers proceed; the
    /// hook is asked again on every later `import` / `replay_step` call.
    Defer,
}

/// Per-writer replay-work quota hook: `(writer_peer, estimated_replay_entries) -> decision`.
/// `writer_peer` is the Yrs client id that carried the records (bound to `record.peer`).
pub type ReplayQuotaHook = Arc<dyn Fn(PeerId, usize) -> ReplayQuotaDecision + Send + Sync>;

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

impl PlacementChange {
    /// Writer the change is attributed to: the record's `peer`, which validation binds to the
    /// Yrs client id of the item that carried it.
    fn writer(&self) -> u64 {
        self.new
            .as_ref()
            .or(self.old.as_ref())
            .map_or(0, |r| r.peer)
    }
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
struct LogEntry {
    record: PlacementRecord,
    prev_applied: Option<PlacementRecord>,
    was_applied: bool,
    /// Removed from the doc while inside the applied prefix: kept as a tombstone until the
    /// rewind undoes its application, then deleted from the log.
    removed: bool,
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

fn corrupt_update() -> CollabError {
    CollabError::CorruptInput {
        code: CorruptInputCode::InvalidUpdateBytes,
    }
}

/// Root map a scanned single-value item writes into.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
enum MapRoot {
    NodesMeta,
    TreePlacements,
    ListClaims,
}

impl MapRoot {
    fn from_name(name: &str) -> Option<Self> {
        match name {
            "nodes_meta" => Some(Self::NodesMeta),
            "tree_placements" => Some(Self::TreePlacements),
            "list_claims" => Some(Self::ListClaims),
            _ => None,
        }
    }
}

/// One single-value (`ItemContent::Any` of length 1) item scanned from raw lib0 v1 bytes.
#[derive(Clone, Debug)]
struct ScannedItem {
    client: u64,
    clock: u32,
    origin: Option<(u64, u32)>,
    right_origin: Option<(u64, u32)>,
    /// Root type name when the item carries its parent explicitly (no origins).
    root: Option<String>,
    /// Map key (`parent_sub`) when carried explicitly.
    key: Option<String>,
    /// String payload (every placement record, list claim and attribute value is a string).
    value: Option<String>,
}

/// Lib0-level view of one update: single-value items, integrated clock ranges and delete set.
#[derive(Default)]
struct FrameScan {
    items: Vec<ScannedItem>,
    /// Clock ranges `[start, end)` per client carried by item / GC blocks (not Skip blocks).
    covered: BTreeMap<u64, Vec<(u32, u32)>>,
    /// Delete-set ranges `(client, clock, len)`.
    deletes: Vec<(u64, u32, u32)>,
}

impl FrameScan {
    fn covers(&self, client: u64, clock: u32) -> bool {
        self.covered
            .get(&client)
            .is_some_and(|ranges| ranges.iter().any(|&(s, e)| s <= clock && clock < e))
    }

    fn deletes_id(&self, client: u64, clock: u32) -> bool {
        self.deletes.iter().any(|&(c, s, len)| {
            c == client && s <= clock && u64::from(clock) < u64::from(s) + u64::from(len)
        })
    }

    /// `true` iff every origin of every scanned single-value item is already integrated or
    /// carried by this frame. Otherwise Yrs would park those items internally and integrate them
    /// later without our record validation, so the whole frame waits in `pending_frames`.
    fn refs_covered(&self, sv: &StateVector) -> bool {
        self.items.iter().all(|it| {
            [it.origin, it.right_origin]
                .into_iter()
                .flatten()
                .all(|(c, clock)| clock < sv.get(&ClientID::new(c)) || self.covers(c, clock))
        })
    }
}

/// A scanned item resolved to the root map key it writes.
#[derive(Clone, Debug)]
struct ResolvedWrite {
    client: u64,
    clock: u32,
    root: MapRoot,
    key: Arc<str>,
    value: Option<String>,
}

/// `(client, clock) -> (root, key)` for every integrated single-value item of the three record
/// maps, so map overwrites (which inherit parent and key from their origin item) resolve to the
/// key they write without access to Yrs internals.
#[derive(Default)]
struct ItemKeyIndex {
    keys: HashMap<(u64, u32), (MapRoot, Arc<str>)>,
}

impl ItemKeyIndex {
    /// Resolve every scanned item to `(root, key)` in O(items): explicit parents resolve
    /// directly; overwrites follow their origin chain through this frame and then the index.
    fn resolve(&self, scan: &FrameScan) -> Vec<ResolvedWrite> {
        #[derive(Clone)]
        enum Slot {
            Unvisited,
            InProgress,
            Done(Option<(MapRoot, Arc<str>)>),
        }
        let by_id: HashMap<(u64, u32), usize> = scan
            .items
            .iter()
            .enumerate()
            .map(|(i, it)| ((it.client, it.clock), i))
            .collect();
        let mut slots = vec![Slot::Unvisited; scan.items.len()];
        for start in 0..scan.items.len() {
            if matches!(slots[start], Slot::Done(_)) {
                continue;
            }
            let mut path: Vec<usize> = Vec::new();
            let mut cur = start;
            let result = loop {
                match &slots[cur] {
                    Slot::Done(r) => break r.clone(),
                    Slot::InProgress => break None,
                    Slot::Unvisited => {}
                }
                slots[cur] = Slot::InProgress;
                path.push(cur);
                let it = &scan.items[cur];
                if it.origin.is_none() && it.right_origin.is_none() {
                    break match (&it.root, &it.key) {
                        (Some(root), Some(key)) => {
                            MapRoot::from_name(root).map(|r| (r, Arc::from(key.as_str())))
                        }
                        _ => None,
                    };
                }
                let Some(next) = it.origin.or(it.right_origin) else {
                    break None;
                };
                match by_id.get(&next) {
                    Some(&j) => cur = j,
                    None => break self.keys.get(&next).cloned(),
                }
            };
            for p in path {
                slots[p] = Slot::Done(result.clone());
            }
        }
        scan.items
            .iter()
            .zip(slots)
            .filter_map(|(it, slot)| match slot {
                Slot::Done(Some((root, key))) => Some(ResolvedWrite {
                    client: it.client,
                    clock: it.clock,
                    root,
                    key,
                    value: it.value.clone(),
                }),
                _ => None,
            })
            .collect()
    }

    fn commit(&mut self, writes: &[ResolvedWrite]) {
        for w in writes {
            self.keys
                .insert((w.client, w.clock), (w.root, Arc::clone(&w.key)));
        }
    }
}

/// Writer-identity and field validation over every record item a frame carries (whether or not
/// it survives integration). Returns the highest placement / list rank carried.
fn validate_record_writes(writes: &[ResolvedWrite]) -> Result<u64> {
    let mut max_rank = 0u64;
    for w in writes {
        match w.root {
            MapRoot::TreePlacements => {
                let rec = w
                    .value
                    .as_deref()
                    .and_then(|s| serde_json::from_str::<PlacementRecord>(s).ok())
                    .ok_or_else(corrupt_update)?;
                validate_placement_record_fields(&w.key, &rec)?;
                if rec.peer != w.client {
                    return Err(corrupt_update());
                }
                max_rank = max_rank.max(rec.rank);
            }
            MapRoot::ListClaims => {
                let claim = w
                    .value
                    .as_deref()
                    .and_then(|s| serde_json::from_str::<ListClaim>(s).ok())
                    .ok_or_else(corrupt_update)?;
                validate_list_claim_fields(&w.key, &claim)?;
                if claim.peer != w.client {
                    return Err(corrupt_update());
                }
                max_rank = max_rank.max(claim.rank);
            }
            MapRoot::NodesMeta => {}
        }
    }
    Ok(max_rank)
}

/// Sound rank admission: `max_rank` must not exceed the clock units the doc would hold after
/// integrating a frame whose state vector is `upper` (sum over clients of the merged vector).
fn rank_within_clock_budget(max_rank: u64, sv_before: &StateVector, upper: &StateVector) -> bool {
    if max_rank == 0 {
        return true;
    }
    let mut merged: BTreeMap<u64, u32> = BTreeMap::new();
    for (client, &clock) in sv_before.iter().chain(upper.iter()) {
        let slot = merged.entry(client.get()).or_insert(0);
        *slot = (*slot).max(clock);
    }
    let total = merged
        .values()
        .fold(0u64, |acc, &clock| acc.saturating_add(u64::from(clock)));
    max_rank <= total
}

#[derive(Clone, Debug, Default)]
struct AdmittedRankState {
    /// Live per-peer placement `(counter -> rank)` map in `self.doc`.
    peer_placement_ranks: BTreeMap<u64, BTreeMap<u64, u64>>,
    /// Live per-peer list claim `(counter -> rank)` map in `self.doc`.
    peer_list_ranks: BTreeMap<u64, BTreeMap<u64, u64>>,
}

fn rank_map_remove(map: &mut BTreeMap<u64, BTreeMap<u64, u64>>, peer: u64, counter: u64) {
    if let Some(m) = map.get_mut(&peer) {
        m.remove(&counter);
        if m.is_empty() {
            map.remove(&peer);
        }
    }
}

fn rank_map_insert(
    map: &mut BTreeMap<u64, BTreeMap<u64, u64>>,
    peer: u64,
    counter: u64,
    rank: u64,
) {
    map.entry(peer).or_default().insert(counter, rank);
}

impl AdmittedRankState {
    fn from_doc(doc: &Doc) -> Self {
        let mut state = Self::default();
        let tp = doc.get_or_insert_map("tree_placements");
        let lc = doc.get_or_insert_map("list_claims");
        let txn = doc.transact();
        for (_, v) in tp.iter(&txn) {
            if let Some(rec) = parse_placement_out(&v) {
                rank_map_insert(
                    &mut state.peer_placement_ranks,
                    rec.peer,
                    rec.counter,
                    rec.rank,
                );
            }
        }
        for (_, v) in lc.iter(&txn) {
            if let Some(claim) = parse_list_claim_out(&v) {
                rank_map_insert(
                    &mut state.peer_list_ranks,
                    claim.peer,
                    claim.counter,
                    claim.rank,
                );
            }
        }
        state
    }

    fn apply_probe(&mut self, probe: &TxShadowProbe) {
        for ev in &probe.placements {
            match ev {
                RawPlacementEvent::Inserted {
                    record: Some(r), ..
                } => rank_map_insert(&mut self.peer_placement_ranks, r.peer, r.counter, r.rank),
                RawPlacementEvent::Updated { old, new, .. } => {
                    if let Some(o) = old {
                        rank_map_remove(&mut self.peer_placement_ranks, o.peer, o.counter);
                    }
                    if let Some(n) = new {
                        rank_map_insert(&mut self.peer_placement_ranks, n.peer, n.counter, n.rank);
                    }
                }
                RawPlacementEvent::Removed { old: Some(o), .. } => {
                    rank_map_remove(&mut self.peer_placement_ranks, o.peer, o.counter);
                }
                _ => {}
            }
        }
        for ev in &probe.list_claims {
            match ev {
                RawListClaimEvent::Inserted { claim: Some(c), .. } => {
                    rank_map_insert(&mut self.peer_list_ranks, c.peer, c.counter, c.rank);
                }
                RawListClaimEvent::Updated { old, new, .. } => {
                    if let Some(o) = old {
                        rank_map_remove(&mut self.peer_list_ranks, o.peer, o.counter);
                    }
                    if let Some(n) = new {
                        rank_map_insert(&mut self.peer_list_ranks, n.peer, n.counter, n.rank);
                    }
                }
                RawListClaimEvent::Removed { old: Some(o) } => {
                    rank_map_remove(&mut self.peer_list_ranks, o.peer, o.counter);
                }
                _ => {}
            }
        }
    }

    fn apply_cache_delta(&mut self, delta: &YrsCacheDelta) {
        for ch in &delta.placements {
            if let Some(ref o) = ch.old {
                rank_map_remove(&mut self.peer_placement_ranks, o.peer, o.counter);
            }
            if let Some(ref n) = ch.new {
                rank_map_insert(&mut self.peer_placement_ranks, n.peer, n.counter, n.rank);
            }
        }
        for ch in &delta.list_claims {
            if let Some(ref o) = ch.old {
                rank_map_remove(&mut self.peer_list_ranks, o.peer, o.counter);
            }
            if let Some(ref n) = ch.new {
                rank_map_insert(&mut self.peer_list_ranks, n.peer, n.counter, n.rank);
            }
        }
    }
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
        old: Option<ListClaim>,
        new: Option<ListClaim>,
    },
    Removed {
        old: Option<ListClaim>,
    },
}

#[derive(Default)]
struct TxShadowProbe {
    placements: Vec<RawPlacementEvent>,
    list_claims: Vec<RawListClaimEvent>,
}

type SharedTxShadowProbe = Arc<Mutex<Option<TxShadowProbe>>>;

fn validate_placement_record_fields(key: &str, rec: &PlacementRecord) -> Result<()> {
    if rec.peer == 0 || rec.peer > MAX_WRITER_PEER_ID {
        return Err(corrupt_update());
    }
    if rec.rank == 0 || rec.rank > MAX_PLACEMENT_RANK {
        return Err(corrupt_update());
    }
    if key != canonical_placement_key(rec) {
        return Err(corrupt_update());
    }
    Ok(())
}

fn validate_list_claim_fields(key: &str, claim: &ListClaim) -> Result<()> {
    if claim.peer == 0 || claim.peer > MAX_WRITER_PEER_ID {
        return Err(corrupt_update());
    }
    if claim.rank == 0 || claim.rank > MAX_PLACEMENT_RANK {
        return Err(corrupt_update());
    }
    if key != canonical_list_claim_key(claim) {
        return Err(corrupt_update());
    }
    Ok(())
}

/// Verify in O(batch * log N) that adding `added` (and removing `removed`) preserves strictly
/// unique counters and strictly increasing ranks (`counter_1 < counter_2 => rank_1 < rank_2`)
/// for one peer without cloning its existing rank map.
fn check_peer_strictly_increasing_ranks(
    existing: Option<&BTreeMap<u64, u64>>,
    removed: &BTreeSet<u64>,
    added: &BTreeMap<u64, u64>,
) -> Result<()> {
    let mut prev_added_rank: Option<u64> = None;
    for (&counter, &rank) in added {
        if let Some(prev_r) = prev_added_rank {
            if rank <= prev_r {
                return Err(corrupt_update());
            }
        }
        prev_added_rank = Some(rank);

        if let Some(ex) = existing {
            if !removed.contains(&counter) && ex.contains_key(&counter) {
                return Err(corrupt_update());
            }
            if let Some((_, &prev_r)) = ex
                .range(..counter)
                .rev()
                .find(|(k, _)| !removed.contains(k))
            {
                if rank <= prev_r {
                    return Err(corrupt_update());
                }
            }
            if let Some((_, &next_r)) = ex
                .range((Bound::Excluded(counter), Bound::Unbounded))
                .find(|(k, _)| !removed.contains(k))
            {
                if rank >= next_r {
                    return Err(corrupt_update());
                }
            }
        }
    }
    Ok(())
}

/// Identical structural validation over observed map events shared by `import` and `restore`:
/// parseable records, valid peer and rank range, canonical keys, and per-peer strictly
/// increasing ranks ordered by `counter`. (Writer identity and rank admission are checked on the
/// raw frame scan by [`validate_record_writes`] and [`rank_within_clock_budget`].)
fn validate_shadow_probe_strict(probe: &TxShadowProbe, admitted: &AdmittedRankState) -> Result<()> {
    let mut placement_added_by_peer: BTreeMap<u64, BTreeMap<u64, u64>> = BTreeMap::new();
    let mut placement_removed_by_peer: BTreeMap<u64, BTreeSet<u64>> = BTreeMap::new();

    for ev in &probe.placements {
        let (key, old, new) = match ev {
            RawPlacementEvent::Inserted { key, record } => {
                (key, None, Some(record.as_ref().ok_or_else(corrupt_update)?))
            }
            RawPlacementEvent::Updated { key, old, new } => (
                key,
                old.as_ref(),
                Some(new.as_ref().ok_or_else(corrupt_update)?),
            ),
            RawPlacementEvent::Removed { key, old } => (key, old.as_ref(), None),
        };
        if let Some(old_rec) = old {
            placement_removed_by_peer
                .entry(old_rec.peer)
                .or_default()
                .insert(old_rec.counter);
        }
        if let Some(rec) = new {
            validate_placement_record_fields(key, rec)?;
            if placement_added_by_peer
                .entry(rec.peer)
                .or_default()
                .insert(rec.counter, rec.rank)
                .is_some()
            {
                return Err(corrupt_update());
            }
        }
    }

    let mut list_added_by_peer: BTreeMap<u64, BTreeMap<u64, u64>> = BTreeMap::new();
    let mut list_removed_by_peer: BTreeMap<u64, BTreeSet<u64>> = BTreeMap::new();

    for ev in &probe.list_claims {
        let (key, old, new) = match ev {
            RawListClaimEvent::Inserted { key, claim } => (
                Some(key),
                None,
                Some(claim.as_ref().ok_or_else(corrupt_update)?),
            ),
            RawListClaimEvent::Updated { key, old, new } => (
                Some(key),
                old.as_ref(),
                Some(new.as_ref().ok_or_else(corrupt_update)?),
            ),
            RawListClaimEvent::Removed { old } => (None, old.as_ref(), None),
        };
        if let Some(old_c) = old {
            list_removed_by_peer
                .entry(old_c.peer)
                .or_default()
                .insert(old_c.counter);
        }
        if let (Some(key), Some(c)) = (key, new) {
            validate_list_claim_fields(key, c)?;
            if list_added_by_peer
                .entry(c.peer)
                .or_default()
                .insert(c.counter, c.rank)
                .is_some()
            {
                return Err(corrupt_update());
            }
        }
    }

    let empty_removed = BTreeSet::new();
    for (peer, added) in &placement_added_by_peer {
        let removed = placement_removed_by_peer
            .get(peer)
            .unwrap_or(&empty_removed);
        check_peer_strictly_increasing_ranks(
            admitted.peer_placement_ranks.get(peer),
            removed,
            added,
        )?;
    }
    for (peer, added) in &list_added_by_peer {
        let removed = list_removed_by_peer.get(peer).unwrap_or(&empty_removed);
        check_peer_strictly_increasing_ranks(admitted.peer_list_ranks.get(peer), removed, added)?;
    }
    Ok(())
}

fn build_probe_from_doc(doc: &Doc) -> TxShadowProbe {
    let tp = doc.get_or_insert_map("tree_placements");
    let lc = doc.get_or_insert_map("list_claims");
    let txn = doc.transact();
    let mut probe = TxShadowProbe::default();
    for (k, v) in tp.iter(&txn) {
        probe.placements.push(RawPlacementEvent::Inserted {
            key: k.to_string(),
            record: parse_placement_out(&v),
        });
    }
    for (k, v) in lc.iter(&txn) {
        probe.list_claims.push(RawListClaimEvent::Inserted {
            key: k.to_string(),
            claim: parse_list_claim_out(&v),
        });
    }
    probe
}

fn validate_doc_maps_strict_full(doc: &Doc) -> Result<()> {
    let probe = build_probe_from_doc(doc);
    validate_shadow_probe_strict(&probe, &AdmittedRankState::default())
}

fn validate_raw_update_in_empty_probe(raw: &[u8], admitted: &AdmittedRankState) -> Result<()> {
    let upd = decode_yrs_update_v1_bounded(raw)?;
    let probe_doc = init_yrs_doc_only(ClientID::new(1));
    probe_doc
        .transact_mut_with(REMOTE_ORIGIN)
        .apply_update(upd)
        .map_err(|_| corrupt_update())?;
    let probe = build_probe_from_doc(&probe_doc);
    validate_shadow_probe_strict(&probe, admitted)
}

/// Lower bound of the not-yet-applied suffix of the placement log.
#[derive(Clone, Debug, Eq, PartialEq)]
enum ReplayFrontier {
    /// Every log entry is applied.
    Done,
    /// Entries inside this lower bound are unapplied; every entry below it is applied.
    From(Bound<PlacementOpKey>),
}

/// Incrementally maintained Kleppmann movable-tree & list state. Placement records replay in
/// `(rank, peer, counter, entity, key)` order with cycle-skip. Changes below the applied
/// frontier rewind the log (undoing applied entries in reverse) and then redo forward; both
/// cursors live here, so any number of queued changes merge into one bounded pass without
/// cloning the log or the applied tree. Changes that arrive while a pass is already redoing are
/// staged and join it as one more lap once the redo reaches the end, so a stream of low-rank
/// frames never undoes the same redo progress again for each frame.
#[derive(Clone, Debug)]
struct YrsResolvedCache {
    records_by_key: BTreeMap<String, PlacementRecord>,
    log: BTreeMap<PlacementOpKey, LogEntry>,
    applied: BTreeMap<EntityId, PlacementRecord>,
    applied_children: BTreeMap<EntityId, BTreeSet<EntityId>>,
    frontier: ReplayFrontier,
    rewind_to: Option<PlacementOpKey>,
    /// Changes received while the pass was redoing; admitted together when the redo finishes.
    staged: Vec<PlacementChange>,
    /// Pre-pass `(was_live, applied_parent)` of every entity touched since the last finalize.
    touched_before: BTreeMap<EntityId, (bool, Option<EntityId>)>,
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
}

impl Default for YrsResolvedCache {
    fn default() -> Self {
        Self {
            records_by_key: BTreeMap::new(),
            log: BTreeMap::new(),
            applied: BTreeMap::new(),
            applied_children: BTreeMap::new(),
            frontier: ReplayFrontier::Done,
            rewind_to: None,
            staged: Vec::new(),
            touched_before: BTreeMap::new(),
            resolved_nodes: BTreeMap::new(),
            resolved_children: BTreeMap::new(),
            orphan_parent: BTreeMap::new(),
            orphans_by_parent: BTreeMap::new(),
            list_claims_by_list: BTreeMap::new(),
            resolved_lists: BTreeMap::new(),
        }
    }
}

impl YrsResolvedCache {
    fn from_maps(
        placements: BTreeMap<String, PlacementRecord>,
        list_claims: BTreeMap<String, ListClaim>,
    ) -> Self {
        let mut cache = Self::default();
        let delta = YrsCacheDelta {
            placements: placements
                .into_iter()
                .map(|(key, rec)| PlacementChange {
                    key,
                    old: None,
                    new: Some(rec),
                })
                .collect(),
            list_claims: list_claims
                .into_iter()
                .map(|(key, claim)| ListClaimChange {
                    key,
                    old: None,
                    new: Some(claim),
                })
                .collect(),
        };
        let _ = cache.apply_delta(delta);
        cache
    }

    fn from_doc(doc: &Doc) -> Self {
        let tp = doc.get_or_insert_map("tree_placements");
        let lc = doc.get_or_insert_map("list_claims");
        let txn = doc.transact();
        let mut placements = BTreeMap::new();
        for (k, v) in tp.iter(&txn) {
            if let Some(rec) = parse_placement_out(&v) {
                placements.insert(k.to_string(), rec);
            }
        }
        let mut list_claims = BTreeMap::new();
        for (k, v) in lc.iter(&txn) {
            if let Some(claim) = parse_list_claim_out(&v) {
                list_claims.insert(k.to_string(), claim);
            }
        }
        Self::from_maps(placements, list_claims)
    }

    /// Estimate the number of Kleppmann log entries (rewind + redo) a set of placement changes
    /// would add to the pass (clamped at `2 * MAX_KLEPPMANN_REPLAY_OPS + inserted`).
    fn estimate_replay_work<'a>(
        &self,
        placements: impl IntoIterator<Item = &'a PlacementChange>,
    ) -> usize {
        let mut min_key: Option<PlacementOpKey> = None;
        let mut inserted_count = 0usize;
        for ch in placements {
            let keys = [
                self.records_by_key
                    .get(&ch.key)
                    .or(ch.old.as_ref())
                    .map(|r| placement_op_key(r, &ch.key)),
                ch.new.as_ref().map(|r| placement_op_key(r, &ch.key)),
            ];
            inserted_count += usize::from(ch.new.is_some());
            for k in keys.into_iter().flatten() {
                if min_key.as_ref().is_none_or(|m| k < *m) {
                    min_key = Some(k);
                }
            }
        }
        let Some(start_key) = min_key else {
            return 0;
        };
        let suffix = self
            .log
            .range(start_key..)
            .take(MAX_KLEPPMANN_REPLAY_OPS + 1)
            .count();
        suffix.saturating_mul(2).saturating_add(inserted_count)
    }

    /// `true` when no replay pass is in progress (every log entry is applied).
    fn is_idle(&self) -> bool {
        self.rewind_to.is_none() && self.frontier == ReplayFrontier::Done && self.staged.is_empty()
    }

    /// `true` once the pass has finished rewinding and is redoing forward.
    fn is_redoing(&self) -> bool {
        self.rewind_to.is_none() && self.frontier != ReplayFrontier::Done
    }

    fn in_unapplied(&self, k: &PlacementOpKey) -> bool {
        match &self.frontier {
            ReplayFrontier::Done => false,
            ReplayFrontier::From(Bound::Unbounded) => true,
            ReplayFrontier::From(Bound::Included(b)) => k >= b,
            ReplayFrontier::From(Bound::Excluded(b)) => k > b,
        }
    }

    fn request_rewind(&mut self, k: PlacementOpKey) {
        self.rewind_to = Some(match self.rewind_to.take() {
            Some(t) if t <= k => t,
            _ => k,
        });
    }

    /// Admit placement map changes (Inserted / Updated / Removed) into the log. Changes inside
    /// the unapplied suffix are recorded directly; changes inside the applied prefix become
    /// unapplied entries or tombstones and request a rewind to their key. O(changes * log N).
    /// While the pass is redoing (or earlier changes are already staged) the changes are
    /// staged instead, keeping their arrival order.
    fn admit_placements(&mut self, changes: Vec<PlacementChange>) {
        if self.is_redoing() || !self.staged.is_empty() {
            self.staged.extend(changes);
            return;
        }
        self.admit_now(changes);
    }

    fn admit_now(&mut self, changes: Vec<PlacementChange>) {
        for ch in changes {
            if let Some(old_rec) = self.records_by_key.remove(&ch.key).or(ch.old) {
                let k = placement_op_key(&old_rec, &ch.key);
                if self.in_unapplied(&k) {
                    self.log.remove(&k);
                } else if let Some(entry) = self.log.get_mut(&k) {
                    entry.removed = true;
                    self.request_rewind(k);
                }
            }
            if let Some(new_rec) = ch.new {
                let k = placement_op_key(&new_rec, &ch.key);
                self.records_by_key.insert(ch.key, new_rec.clone());
                if self.in_unapplied(&k) {
                    self.log.insert(
                        k,
                        LogEntry {
                            record: new_rec,
                            prev_applied: None,
                            was_applied: false,
                            removed: false,
                        },
                    );
                } else {
                    match self.log.get_mut(&k) {
                        Some(entry) => {
                            // Keep the undo information of the old application; the rewind
                            // reverts it and the redo applies the new record.
                            entry.record = new_rec;
                            entry.removed = false;
                        }
                        None => {
                            self.log.insert(
                                k.clone(),
                                LogEntry {
                                    record: new_rec,
                                    prev_applied: None,
                                    was_applied: false,
                                    removed: false,
                                },
                            );
                        }
                    }
                    self.request_rewind(k);
                }
            }
        }
    }

    fn touch(&mut self, entity: EntityId) {
        if !self.touched_before.contains_key(&entity) {
            let before = (
                self.resolved_nodes.contains_key(&entity),
                self.applied.get(&entity).and_then(|r| r.parent),
            );
            self.touched_before.insert(entity, before);
        }
    }

    fn undo_entry(&mut self, k: &PlacementOpKey) {
        let Some(entry) = self.log.get_mut(k) else {
            return;
        };
        let removed = entry.removed;
        let undo = if entry.was_applied {
            entry.was_applied = false;
            Some((entry.record.entity, entry.prev_applied.take()))
        } else {
            None
        };
        if let Some((entity, prev)) = undo {
            self.touch(entity);
            set_applied_record(&mut self.applied, &mut self.applied_children, entity, prev);
        }
        if removed {
            self.log.remove(k);
        }
    }

    fn redo_entry(&mut self, k: &PlacementOpKey) {
        let Some(record) = self.log.get(k).map(|e| e.record.clone()) else {
            return;
        };
        let entity = record.entity;
        let cycle = placement_would_create_cycle(&record, &self.applied, &self.applied_children);
        let prev = if cycle {
            None
        } else {
            self.touch(entity);
            set_applied_record(
                &mut self.applied,
                &mut self.applied_children,
                entity,
                Some(record),
            )
        };
        if let Some(entry) = self.log.get_mut(k) {
            entry.was_applied = !cycle;
            entry.prev_applied = prev;
        }
    }

    /// Advance the replay pass by at most `budget` log entries (rewind first, then redo).
    /// Returns `(entries_processed, pass_complete)`.
    fn step(&mut self, budget: usize) -> (usize, bool) {
        let mut processed = 0usize;
        while processed < budget {
            if let Some(target) = self.rewind_to.clone() {
                let last = match &self.frontier {
                    ReplayFrontier::Done => self.log.keys().next_back().cloned(),
                    ReplayFrontier::From(Bound::Unbounded) => None,
                    ReplayFrontier::From(Bound::Included(b)) => self
                        .log
                        .range(..b.clone())
                        .next_back()
                        .map(|(k, _)| k.clone()),
                    ReplayFrontier::From(Bound::Excluded(b)) => self
                        .log
                        .range(..=b.clone())
                        .next_back()
                        .map(|(k, _)| k.clone()),
                };
                match last {
                    Some(k) if k >= target => {
                        self.undo_entry(&k);
                        self.frontier = ReplayFrontier::From(Bound::Included(k));
                        processed += 1;
                    }
                    _ => {
                        if self.frontier != ReplayFrontier::From(Bound::Unbounded) {
                            self.frontier = ReplayFrontier::From(Bound::Included(target));
                        }
                        self.rewind_to = None;
                    }
                }
                continue;
            }
            let next = match &self.frontier {
                ReplayFrontier::Done => {
                    if self.staged.is_empty() {
                        break;
                    }
                    // Next lap of the same pass: the staged changes rewind from here.
                    let staged = core::mem::take(&mut self.staged);
                    self.admit_now(staged);
                    continue;
                }
                ReplayFrontier::From(b) => self
                    .log
                    .range((b.clone(), Bound::Unbounded))
                    .next()
                    .map(|(k, _)| k.clone()),
            };
            match next {
                None => {
                    self.frontier = ReplayFrontier::Done;
                    continue;
                }
                Some(k) => {
                    self.redo_entry(&k);
                    self.frontier = ReplayFrontier::From(Bound::Excluded(k));
                    processed += 1;
                }
            }
        }
        if self.rewind_to.is_none() {
            if let ReplayFrontier::From(b) = &self.frontier {
                if self
                    .log
                    .range((b.clone(), Bound::Unbounded))
                    .next()
                    .is_none()
                {
                    self.frontier = ReplayFrontier::Done;
                }
            }
        }
        (processed, self.is_idle())
    }

    /// Diff the completed pass against the last resolved state (call only when idle).
    fn finalize(&mut self) -> (Vec<(EntityId, EffectKind)>, BTreeSet<EntityId>) {
        let touched = core::mem::take(&mut self.touched_before);
        self.finalize_touched_component(touched)
    }

    /// Apply raw map entry changes synchronously (admit, run the full pass, finalize).
    fn apply_delta(&mut self, delta: YrsCacheDelta) -> YrsDeltaEffects {
        self.admit_placements(delta.placements);
        let _ = self.step(usize::MAX);
        let (tree_effects, created_or_deleted) = self.finalize();
        let list_changed = self.apply_list_claims(delta.list_claims);
        YrsDeltaEffects {
            tree_effects,
            created_or_deleted,
            list_changed,
        }
    }

    fn finalize_touched_component(
        &mut self,
        touched_before: BTreeMap<EntityId, (bool, Option<EntityId>)>,
    ) -> (Vec<(EntityId, EffectKind)>, BTreeSet<EntityId>) {
        let mut tree_effects = Vec::new();
        let mut created_or_deleted = BTreeSet::new();
        if touched_before.is_empty() {
            return (tree_effects, created_or_deleted);
        }

        // 4. Compare prior liveness against EFFECTIVE liveness (including deleted
        //    ancestors) and raw applied parent changes to seed descendant expansion.
        let mut deleted_memo: BTreeMap<EntityId, bool> = BTreeMap::new();
        let mut desc_stack: Vec<EntityId> = Vec::new();
        let mut component: BTreeSet<EntityId> = BTreeSet::new();
        for (&entity, &(was_live, prev_applied_parent)) in &touched_before {
            component.insert(entity);
            let now_effective_live = self.applied.contains_key(&entity)
                && !is_deleted_or_under_deleted_memo(entity, &self.applied, &mut deleted_memo);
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
            .filter(|id| self.resolved_nodes.contains_key(id) && !after_live.contains_key(id))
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
                        if let Some(siblings) = self.resolved_children.get_mut(&old_parent) {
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
                let after_rel_idx = self
                    .resolved_children
                    .get(new_parent)
                    .map_or(0, |siblings| {
                        siblings
                            .iter()
                            .filter(|(_, sib_id)| {
                                !component.contains(sib_id)
                                    || before_parents.get(sib_id) == Some(new_parent)
                            })
                            .take_while(|(k, eid)| (k.as_str(), *eid) < (new_key.as_str(), id))
                            .count()
                    });
                if before_rel_idx != after_rel_idx {
                    tree_effects.push((id, EffectKind::NodeMove));
                }
            }
        }

        (tree_effects, created_or_deleted)
    }

    fn apply_list_claims(&mut self, list_claims: Vec<ListClaimChange>) -> BTreeSet<EntityId> {
        let mut touched_lists = BTreeSet::new();
        for ch in list_claims {
            let Some(list_id) = ch.new.as_ref().or(ch.old.as_ref()).map(|c| c.list_id) else {
                continue;
            };
            match ch.new {
                Some(claim) => {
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
        list_changed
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

/// Effect bookkeeping that waits for an in-progress replay pass to complete (tree liveness and
/// winner checks need the resolved tree).
#[derive(Default)]
struct DeferredReplayEffects {
    attr_entities: BTreeSet<EntityId>,
    /// Attribute writes that landed in `nodes_meta`; shadowed if their node is not visibly
    /// changed once the pass completes (e.g. written onto an already hidden node).
    landed_attr_writes: BTreeSet<(EntityId, String)>,
    /// Placement writes with the shadowed kind they would report (`NodeCreate` for a node's
    /// creating record, `NodeDelete` for a delete, `NodeMove` otherwise).
    placement_writes: BTreeMap<EntityId, EffectKind>,
    bytes: usize,
}

impl DeferredReplayEffects {
    fn is_empty(&self) -> bool {
        self.attr_entities.is_empty()
            && self.landed_attr_writes.is_empty()
            && self.placement_writes.is_empty()
    }
}

/// Shadow-detection inputs for one integrated frame, computed against the live doc right after
/// the frame was applied (so overwrites of existing keys are judged against current state).
#[derive(Default)]
struct FrameShadowInputs {
    /// Attribute writes whose written value lost to a concurrent write (`written != current`).
    lost_attr_writes: BTreeSet<(EntityId, String)>,
    landed_attr_writes: BTreeSet<(EntityId, String)>,
    placement_writes: BTreeMap<EntityId, EffectKind>,
    list_writes: BTreeSet<EntityId>,
}

/// Collects visible and shadowed effects across one call (deduplicated).
#[derive(Default)]
struct ReplayEffectAccumulator {
    changed: BTreeSet<EntityId>,
    effects: EffectSet,
    seen: BTreeSet<(EntityId, EffectKind, Option<String>, bool)>,
}

impl ReplayEffectAccumulator {
    fn push(&mut self, eff: Effect) {
        if !eff.shadowed {
            self.changed.insert(eff.entity);
        }
        if self
            .seen
            .insert((eff.entity, eff.kind, eff.field.clone(), eff.shadowed))
        {
            self.effects.push(eff);
        }
    }

    fn merge(&mut self, changed: Vec<EntityId>, effects: EffectSet) {
        self.changed.extend(changed);
        for eff in effects.effects {
            self.push(eff);
        }
    }

    fn push_shadowed(&mut self, entity: EntityId, kind: EffectKind, field: Option<String>) {
        self.push(Effect {
            entity,
            kind,
            field,
            shadowed: true,
        });
    }

    fn is_empty(&self) -> bool {
        self.changed.is_empty() && self.effects.effects.is_empty()
    }

    fn finish(self) -> (Vec<EntityId>, EffectSet) {
        (self.changed.into_iter().collect(), self.effects)
    }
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
    quarantined_frames: u64,
    scoped_texts: BTreeSet<EntityId>,
    cache_delta: SharedCacheDelta,
    resolved_cache: YrsResolvedCache,
    admitted: AdmittedRankState,
    item_index: ItemKeyIndex,
    /// Placement changes of writers the quota hook deferred, per writer (Yrs client id).
    parked: BTreeMap<u64, VecDeque<PlacementChange>>,
    deferred: DeferredReplayEffects,
    /// Effects of remote work completed outside an `import` / `replay_step` call (a local commit
    /// finishing the pass), reported by the next call.
    ready: ReplayEffectAccumulator,
    last_replay_step_ops: usize,
    /// Smallest `Allow { max_entries }` granted to a writer admitted into the current pass; caps
    /// every call's step budget until the pass completes.
    pass_step_cap: usize,
    replay_quota_hook: Option<ReplayQuotaHook>,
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
            quarantined_frames: 0,
            scoped_texts: BTreeSet::new(),
            cache_delta,
            resolved_cache: YrsResolvedCache::default(),
            admitted: AdmittedRankState::default(),
            item_index: ItemKeyIndex::default(),
            parked: BTreeMap::new(),
            deferred: DeferredReplayEffects::default(),
            ready: ReplayEffectAccumulator::default(),
            last_replay_step_ops: 0,
            pass_step_cap: MAX_KLEPPMANN_REPLAY_OPS,
            replay_quota_hook: None,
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

    /// Install or clear an optional per-writer replay-work quota hook.
    ///
    /// When the hook returns [`ReplayQuotaDecision::Defer`], that writer's placement changes are
    /// parked on its own queue (never rejected) while other writers proceed; actual
    /// rate-limiting stays at the gateway.
    pub fn set_replay_quota_hook(&mut self, hook: Option<ReplayQuotaHook>) {
        self.replay_quota_hook = hook;
    }

    /// Number of placement changes currently parked by the quota hook.
    pub fn parked_replay_changes(&self) -> usize {
        self.parked.values().map(VecDeque::len).sum()
    }

    /// Number of buffered frames dropped because they still failed validation once their
    /// dependencies were present.
    pub fn quarantined_frames(&self) -> u64 {
        self.quarantined_frames
    }

    /// Number of buffered frames waiting for missing dependencies or rank catch-up.
    pub fn pending_frame_count(&self) -> usize {
        self.pending_frames.len()
    }

    /// Exact number of Kleppmann log entries processed during the most recent `import` or
    /// `replay_step` call (always `<= MAX_KLEPPMANN_REPLAY_OPS`).
    pub fn last_replay_step_ops(&self) -> usize {
        self.last_replay_step_ops
    }

    fn has_replay_backlog(&self) -> bool {
        !self.resolved_cache.is_idle()
            || !self.parked.is_empty()
            || !self.deferred.is_empty()
            || !self.ready.is_empty()
    }

    fn quota_decision(&self, writer_peer: PeerId, est_entries: usize) -> ReplayQuotaDecision {
        match &self.replay_quota_hook {
            None => ReplayQuotaDecision::Allow {
                max_entries: MAX_KLEPPMANN_REPLAY_OPS,
            },
            Some(hook) => hook(writer_peer, est_entries),
        }
    }

    /// Route remote placement changes by writer: a writer with parked changes keeps FIFO order
    /// behind them; otherwise the hook admits (capping this call's step budget) or parks them.
    fn route_placements(&mut self, changes: Vec<PlacementChange>, budget: &mut usize) {
        let mut by_writer: BTreeMap<u64, Vec<PlacementChange>> = BTreeMap::new();
        for ch in changes {
            by_writer.entry(ch.writer()).or_default().push(ch);
        }
        for (writer, chs) in by_writer {
            if let Some(queue) = self.parked.get_mut(&writer) {
                queue.extend(chs);
                continue;
            }
            let est = self.resolved_cache.estimate_replay_work(&chs);
            match self.quota_decision(PeerId(writer), est) {
                ReplayQuotaDecision::Defer => {
                    self.parked.entry(writer).or_default().extend(chs);
                }
                ReplayQuotaDecision::Allow { max_entries } => {
                    self.pass_step_cap = self.pass_step_cap.min(max_entries);
                    *budget = (*budget).min(max_entries);
                    self.resolved_cache.admit_placements(chs);
                }
            }
        }
    }

    /// Ask the hook again for every parked writer; admitted writers join the shared pass.
    fn admit_parked(&mut self, budget: &mut usize) {
        let writers: Vec<u64> = self.parked.keys().copied().collect();
        for writer in writers {
            let est = self
                .parked
                .get(&writer)
                .map_or(0, |q| self.resolved_cache.estimate_replay_work(q.iter()));
            match self.quota_decision(PeerId(writer), est) {
                ReplayQuotaDecision::Defer => {}
                ReplayQuotaDecision::Allow { max_entries } => {
                    self.pass_step_cap = self.pass_step_cap.min(max_entries);
                    *budget = (*budget).min(max_entries);
                    if let Some(queue) = self.parked.remove(&writer) {
                        self.resolved_cache
                            .admit_placements(queue.into_iter().collect());
                    }
                }
            }
        }
    }

    /// Step the shared pass by at most `budget` entries; once it completes, emit tree effects
    /// and resolve every deferred attribute / placement-shadow check into `acc`.
    fn step_and_finalize(&mut self, budget: usize, acc: &mut ReplayEffectAccumulator) {
        let (processed, done) = self.resolved_cache.step(budget);
        self.last_replay_step_ops = self.last_replay_step_ops.saturating_add(processed);
        if !done {
            return;
        }
        self.pass_step_cap = MAX_KLEPPMANN_REPLAY_OPS;
        let (tree_effects, created_or_deleted) = self.resolved_cache.finalize();
        let deferred = core::mem::take(&mut self.deferred);
        let (changed, effects) = build_yrs_import_effects(
            YrsDeltaEffects {
                tree_effects,
                created_or_deleted,
                list_changed: BTreeSet::new(),
            },
            YrsImportCollector {
                attr_entities: deferred.attr_entities,
                ..YrsImportCollector::default()
            },
            &self.resolved_cache.resolved_nodes,
        );
        acc.merge(changed, effects);
        for (entity, field) in deferred.landed_attr_writes {
            if !acc.changed.contains(&entity) {
                acc.push_shadowed(entity, EffectKind::AttrWrite, Some(field));
            }
        }
        for (entity, kind) in deferred.placement_writes {
            if !acc.changed.contains(&entity) {
                acc.push_shadowed(entity, kind, None);
            }
        }
    }

    /// Finish any in-progress pass synchronously, keeping its remote effects for the next
    /// `import` / `replay_step` result. Used before local work so local edits apply on a fully
    /// resolved tree and never disappear from `project()`.
    fn finish_replay_into_ready(&mut self) {
        if self.resolved_cache.is_idle() && self.deferred.is_empty() {
            return;
        }
        let mut acc = core::mem::take(&mut self.ready);
        self.step_and_finalize(usize::MAX, &mut acc);
        self.ready = acc;
    }

    /// Fold remote cache changes and frame shadow inputs into this call's effects: lists, texts
    /// and lost writes report immediately; placements join the shared pass (or a parked writer
    /// queue) and tree / attribute effects report when the pass completes.
    fn absorb_remote(
        &mut self,
        delta: YrsCacheDelta,
        col: YrsImportCollector,
        frames: Vec<FrameShadowInputs>,
        acc: &mut ReplayEffectAccumulator,
        from_import: bool,
    ) {
        let list_changed = self.resolved_cache.apply_list_claims(delta.list_claims);
        for list_id in list_changed {
            acc.push(Effect {
                entity: list_id,
                kind: EffectKind::ListEdit,
                field: None,
                shadowed: false,
            });
        }
        for entity in col.text_edits.iter().chain(col.new_texts.iter()) {
            acc.push(Effect {
                entity: *entity,
                kind: EffectKind::TextEdit,
                field: None,
                shadowed: false,
            });
        }
        for frame in frames {
            for (entity, field) in frame.lost_attr_writes {
                acc.push_shadowed(entity, EffectKind::AttrWrite, Some(field));
            }
            for list_id in frame.list_writes {
                if !acc.changed.contains(&list_id) {
                    acc.push_shadowed(list_id, EffectKind::ListEdit, None);
                }
            }
            for (entity, field) in frame.landed_attr_writes {
                self.deferred.bytes = self.deferred.bytes.saturating_add(32 + field.len());
                self.deferred.landed_attr_writes.insert((entity, field));
            }
            for (entity, kind) in frame.placement_writes {
                self.deferred.bytes = self.deferred.bytes.saturating_add(32);
                self.deferred.placement_writes.insert(entity, kind);
            }
        }
        self.deferred.bytes = self
            .deferred
            .bytes
            .saturating_add(16 * col.attr_entities.len());
        self.deferred.attr_entities.extend(col.attr_entities);

        // An import that finds a pass already running only joins it: the host's `replay_step`
        // pump advances the pass, so a burst of frames merges into one pass instead of each
        // import pushing the redo forward only for the next frame to rewind it again.
        let busy = from_import && !self.resolved_cache.is_idle();
        let mut budget = self.pass_step_cap.min(MAX_KLEPPMANN_REPLAY_OPS);
        self.route_placements(delta.placements, &mut budget);
        self.admit_parked(&mut budget);
        if busy {
            budget = 0;
        }
        if self.deferred.bytes > MAX_YRS_PENDING_BYTES {
            // Bound deferred bookkeeping: finish the pass now rather than grow without limit.
            budget = usize::MAX;
        }
        self.step_and_finalize(budget, acc);
    }

    /// Compute shadow inputs for a frame that was just integrated into `self.doc`.
    fn frame_shadow_inputs(&self, writes: &[ResolvedWrite], scan: &FrameScan) -> FrameShadowInputs {
        let mut out = FrameShadowInputs::default();
        // Each writer's last surviving write per key (earlier writes of the same client to the
        // same key in this frame were superseded by that client, not shadowed).
        let mut last: BTreeMap<(MapRoot, Arc<str>, u64), &ResolvedWrite> = BTreeMap::new();
        for w in writes {
            if scan.deletes_id(w.client, w.clock) {
                continue;
            }
            let slot = last
                .entry((w.root, Arc::clone(&w.key), w.client))
                .or_insert(w);
            if w.clock > slot.clock {
                *slot = w;
            }
        }
        let created: BTreeSet<EntityId> = writes
            .iter()
            .filter(|w| w.root == MapRoot::NodesMeta)
            .filter_map(|w| w.key.strip_prefix("kind:"))
            .filter_map(|id| Uuid::parse_str(id).ok().map(EntityId))
            .collect();
        let live_nodes_meta = self.doc.get_or_insert_map("nodes_meta");
        let txn = self.doc.transact();
        for ((root, key, _), w) in last {
            match root {
                MapRoot::NodesMeta => {
                    let Some((uuid_str, field)) =
                        key.strip_prefix("attr:").and_then(|r| r.split_once(':'))
                    else {
                        continue;
                    };
                    let Ok(uuid) = Uuid::parse_str(uuid_str) else {
                        continue;
                    };
                    let current = match live_nodes_meta.get(&txn, key.as_ref()) {
                        Some(Out::Any(Any::String(s))) => Some(s.to_string()),
                        _ => None,
                    };
                    let entry = (EntityId(uuid), field.to_string());
                    if w.value != current {
                        out.lost_attr_writes.insert(entry);
                    } else {
                        out.landed_attr_writes.insert(entry);
                    }
                }
                MapRoot::TreePlacements => {
                    let Some(rec) = w
                        .value
                        .as_deref()
                        .and_then(|s| serde_json::from_str::<PlacementRecord>(s).ok())
                    else {
                        continue;
                    };
                    let kind = if rec.deleted {
                        EffectKind::NodeDelete
                    } else if created.contains(&rec.entity) {
                        EffectKind::NodeCreate
                    } else {
                        EffectKind::NodeMove
                    };
                    out.placement_writes.insert(rec.entity, kind);
                }
                MapRoot::ListClaims => {
                    if let Some(claim) = w
                        .value
                        .as_deref()
                        .and_then(|s| serde_json::from_str::<ListClaim>(s).ok())
                    {
                        out.list_writes.insert(claim.list_id);
                    }
                }
            }
        }
        out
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

    /// Apply local placement / list changes synchronously. Any in-progress remote pass is
    /// finished first (its effects are kept for the next remote call), so the local change is
    /// visible in `project()` immediately and its own effects are never reported as remote.
    fn flush_local_cache_delta(&mut self) {
        let delta = self.drain_cache_delta();
        if delta.placements.is_empty() && delta.list_claims.is_empty() {
            return;
        }
        self.admitted.apply_cache_delta(&delta);
        self.finish_replay_into_ready();
        let _ = self.resolved_cache.apply_delta(delta);
    }

    /// Record a frame applied to `self.doc` locally (commit / undo / redo) in the item index.
    fn index_local_frame(&mut self, raw: &[u8]) {
        if let Ok(scan) = scan_yrs_update_v1(raw, true) {
            let writes = self.item_index.resolve(&scan);
            self.item_index.commit(&writes);
        }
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

    fn keep_pending(&mut self, frame: PendingYrsFrame) {
        self.pending_bytes = self.pending_bytes.saturating_add(frame.raw.len());
        self.pending_frames.push(frame);
    }

    /// Apply `raw` to the lockstep `tx_shadow` and validate the observed map events (canonical
    /// keys, record fields, per-peer strictly increasing ranks) BEFORE `self.doc` is touched.
    fn probe_frame(&mut self, raw: &[u8]) -> Result<TxShadowProbe> {
        self.ensure_tx_shadow_synced()?;
        let shadow_upd = decode_yrs_update_v1_bounded(raw)?;
        *self
            .tx_shadow
            .probe
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(TxShadowProbe::default());
        let apply_res = self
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
        if apply_res.is_err() {
            self.tx_shadow.dirty = true;
            self.tx_shadow.staged = None;
            return Err(corrupt_update());
        }
        if let Err(err) = validate_shadow_probe_strict(&captured, &self.admitted) {
            self.tx_shadow.dirty = true;
            self.tx_shadow.staged = None;
            return Err(err);
        }
        Ok(captured)
    }

    /// Retry buffered frames whose dependencies are now present. Frames still over the rank
    /// budget stay buffered; frames that fail validation although their dependencies are
    /// present are quarantined (dropped and counted) so they can never fail an unrelated
    /// import. Returns the shadow inputs of every frame it integrated.
    fn replay_pending(&mut self) -> Vec<FrameShadowInputs> {
        let mut integrated = Vec::new();
        let mut made_progress = true;
        while made_progress && !self.pending_frames.is_empty() {
            made_progress = false;
            let current_batch = core::mem::take(&mut self.pending_frames);
            self.pending_bytes = 0;
            for frame in current_batch {
                let sv_before = self.doc.transact().state_vector();
                if !sv_covers(&sv_before, &frame.lower) {
                    self.keep_pending(frame);
                    continue;
                }
                let Ok((update, scan)) = decode_yrs_update_v1_scanned(&frame.raw) else {
                    self.quarantined_frames = self.quarantined_frames.saturating_add(1);
                    continue;
                };
                if !scan.refs_covered(&sv_before) {
                    self.keep_pending(frame);
                    continue;
                }
                let writes = self.item_index.resolve(&scan);
                let Ok(max_rank) = validate_record_writes(&writes) else {
                    self.quarantined_frames = self.quarantined_frames.saturating_add(1);
                    continue;
                };
                if !rank_within_clock_budget(max_rank, &sv_before, &frame.upper) {
                    self.keep_pending(frame);
                    continue;
                }
                let Ok(captured) = self.probe_frame(&frame.raw) else {
                    self.quarantined_frames = self.quarantined_frames.saturating_add(1);
                    continue;
                };
                if self
                    .doc
                    .transact_mut_with(REMOTE_ORIGIN)
                    .apply_update(update)
                    .is_err()
                {
                    self.quarantined_frames = self.quarantined_frames.saturating_add(1);
                    self.tx_shadow.dirty = true;
                    self.tx_shadow.staged = None;
                    self.undo_shadow.dirty = true;
                    self.undo_shadow.staged = None;
                    continue;
                }
                self.admitted.apply_probe(&captured);
                self.item_index.commit(&writes);
                integrated.push(self.frame_shadow_inputs(&writes, &scan));
                let sv_after = self.doc.transact().state_vector();
                if sv_after != sv_before {
                    made_progress = true;
                }
                if !sv_covers(&sv_after, &frame.upper) {
                    self.keep_pending(frame);
                }
            }
        }
        integrated
    }

    /// Bookkeeping after remote frames were integrated into `self.doc`: scope newly registered
    /// texts, break local undo capture, and catch both shadows up with an O(edit) diff.
    fn after_remote_integration(&mut self, col: &YrsImportCollector) {
        let new_texts: Vec<EntityId> = col.new_texts.iter().copied().collect();
        for &id in &new_texts {
            self.ensure_text_scoped(id);
        }
        self.undo_tracker.break_capture();
        self.last_prepared = None;
        self.tx_shadow.staged = None;
        self.undo_shadow.staged = None;

        let live_sv = self.doc.transact().state_vector();
        if !self.tx_shadow.dirty {
            let shadow_sv = self.tx_shadow.doc.transact().state_vector();
            if shadow_sv != live_sv {
                let diff = self.doc.transact().encode_diff_v1(&shadow_sv);
                let synced = Update::decode_v1(&diff).ok().is_some_and(|upd| {
                    self.tx_shadow
                        .doc
                        .transact_mut_with(REMOTE_ORIGIN)
                        .apply_update(upd)
                        .is_ok()
                });
                if !synced {
                    self.tx_shadow.dirty = true;
                }
            }
        }
        if !self.undo_shadow.dirty {
            let shadow_sv = self.undo_shadow.doc.transact().state_vector();
            if shadow_sv != live_sv {
                let diff = self.doc.transact().encode_diff_v1(&shadow_sv);
                let synced = Update::decode_v1(&diff).ok().is_some_and(|upd| {
                    self.undo_shadow
                        .doc
                        .transact_mut_with(REMOTE_ORIGIN)
                        .apply_update(upd)
                        .is_ok()
                });
                if !synced {
                    self.undo_shadow.dirty = true;
                }
            }
            if !self.undo_shadow.dirty {
                for &id in &new_texts {
                    self.ensure_undo_shadow_text_scoped(id);
                }
                self.undo_shadow.undo_mgr.reset();
            }
        }
    }

    fn arm_import_collector(&self) {
        *self
            .import_collector
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(YrsImportCollector::default());
    }

    fn take_import_collector(&self) -> YrsImportCollector {
        self.import_collector
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            .unwrap_or_default()
    }

    fn applied_now(&self, changed: Vec<EntityId>, effects: EffectSet) -> Applied {
        let pending = !self.pending_frames.is_empty()
            || self.has_replay_backlog()
            || self.doc.transact().has_missing_updates();
        Applied {
            at: self.stamp(),
            effects,
            pending,
            changed,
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
                EntryChange::Updated(o, n) => p.list_claims.push(RawListClaimEvent::Updated {
                    key: k.to_string(),
                    old: parse_list_claim_out(o),
                    new: parse_list_claim_out(n),
                }),
                EntryChange::Removed(o) => p.list_claims.push(RawListClaimEvent::Removed {
                    old: parse_list_claim_out(o),
                }),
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
        self.finish_replay_into_ready();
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
        self.finish_replay_into_ready();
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
        self.finish_replay_into_ready();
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
        self.finish_replay_into_ready();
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
                self.index_local_frame(&prepared.batch.raw);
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
                self.index_local_frame(&prepared.batch.raw);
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
                self.index_local_frame(&prepared.batch.raw);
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
        self.last_replay_step_ops = 0;
        if raw.is_empty() {
            return Err(CollabError::CorruptInput {
                code: CorruptInputCode::EmptyPayload,
            });
        }
        if raw.len() > MAX_UPDATE_FRAME_BYTES {
            return Err(CollabError::BudgetExceeded);
        }

        let (update, scan) = decode_yrs_update_v1_scanned(raw)?;
        let upper = update.state_vector();
        let lower = update.state_vector_lower();

        let sv_before = self.doc.transact().state_vector();
        let missing_dep = !sv_covers(&sv_before, &lower) || !scan.refs_covered(&sv_before);
        let already_buffered = self.pending_frames.iter().any(|p| p.raw == raw);
        let would_exceed_cap = !already_buffered
            && (self.pending_frames.len() >= MAX_YRS_PENDING_UPDATES
                || self.pending_bytes.saturating_add(raw.len()) > MAX_YRS_PENDING_BYTES);

        // Writer identity and record fields of every record item resolvable now (all of them
        // once dependencies are present), BEFORE any state is touched.
        let writes = self.item_index.resolve(&scan);
        let max_rank = validate_record_writes(&writes)?;
        let over_rank_budget =
            !missing_dep && !rank_within_clock_budget(max_rank, &sv_before, &upper);

        let mut frames = Vec::new();
        let (col, delta) = if missing_dep || over_rank_budget {
            // Buffer without calling `apply_update` so Yrs never creates `Block::Skip` holes or
            // integrates record items we have not validated yet. Over-budget ranks wait here
            // until the doc has caught up with their causal past.
            if would_exceed_cap {
                return Err(CollabError::BudgetExceeded);
            }
            validate_raw_update_in_empty_probe(raw, &self.admitted)?;
            if !already_buffered {
                self.keep_pending(PendingYrsFrame {
                    raw: raw.to_vec(),
                    lower,
                    upper,
                });
            }
            (YrsImportCollector::default(), YrsCacheDelta::default())
        } else {
            let captured = self.probe_frame(raw)?;
            if would_exceed_cap && !sv_covers(&self.tx_shadow.doc.transact().state_vector(), &upper)
            {
                self.tx_shadow.dirty = true;
                self.tx_shadow.staged = None;
                return Err(CollabError::BudgetExceeded);
            }
            // Ensure no stale local delta sits unapplied before arming import observers.
            self.flush_local_cache_delta();
            self.arm_import_collector();
            if self
                .doc
                .transact_mut_with(REMOTE_ORIGIN)
                .apply_update(update)
                .is_err()
            {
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
                return Err(corrupt_update());
            }
            self.admitted.apply_probe(&captured);
            self.item_index.commit(&writes);
            frames.push(self.frame_shadow_inputs(&writes, &scan));

            let sv_mid = self.doc.transact().state_vector();
            if !sv_covers(&sv_mid, &upper) && !already_buffered {
                self.keep_pending(PendingYrsFrame {
                    raw: raw.to_vec(),
                    lower,
                    upper,
                });
            }
            frames.extend(self.replay_pending());
            let col = self.take_import_collector();
            let delta = self.drain_cache_delta();
            self.after_remote_integration(&col);
            (col, delta)
        };

        let mut acc = core::mem::take(&mut self.ready);
        self.absorb_remote(delta, col, frames, &mut acc, true);
        let (changed, effects) = acc.finish();
        let applied = self.applied_now(changed, effects);
        let outcome = if applied.pending {
            "pending"
        } else {
            "imported"
        };
        tracing::info!(
            name: "engine.import",
            codec = Codec::YrsV1.as_str(),
            schema = u64::from(self.schema),
            epoch = u64::from(self.epoch),
            pending_count = (self.pending_frames.len() + self.parked.len()) as u64,
            changed_parts = applied.changed.len() as u64,
            outcome = outcome,
            reason = "none",
        );
        Ok(applied)
    }

    fn replay_step(&mut self) -> Result<Applied> {
        self.check_not_poisoned()?;
        self.last_replay_step_ops = 0;
        let mut frames = Vec::new();
        let mut col = YrsImportCollector::default();
        let mut delta = YrsCacheDelta::default();
        if !self.pending_frames.is_empty() {
            self.flush_local_cache_delta();
            self.arm_import_collector();
            frames = self.replay_pending();
            col = self.take_import_collector();
            delta = self.drain_cache_delta();
            if !frames.is_empty() {
                self.after_remote_integration(&col);
            }
        }
        let mut acc = core::mem::take(&mut self.ready);
        self.absorb_remote(delta, col, frames, &mut acc, false);
        let (changed, effects) = acc.finish();
        Ok(self.applied_now(changed, effects))
    }

    fn has_pending_replay(&self) -> bool {
        self.has_replay_backlog()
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
                // Replay progress is not persisted: `restore` re-resolves the tree from the
                // snapshot in one pass, so only unintegrated frames travel in the sidecar.
                let pending = if self.pending_frames.is_empty() {
                    None
                } else {
                    Some(encode_pending_sidecar_v3(&self.pending_frames))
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
        let mut fresh_index = ItemKeyIndex::default();

        // The snapshot must be self-contained and pass the same writer-identity, record-field
        // and rank-admission rules as a live import.
        let (snap_update, snap_scan) = decode_yrs_update_v1_scanned(&cp.snapshot)?;
        let empty_sv = StateVector::default();
        if !snap_scan.refs_covered(&empty_sv) {
            return Err(corrupt_update());
        }
        let snap_writes = fresh_index.resolve(&snap_scan);
        let snap_max_rank = validate_record_writes(&snap_writes)?;
        if !rank_within_clock_budget(snap_max_rank, &empty_sv, &snap_update.state_vector()) {
            return Err(corrupt_update());
        }
        fresh_doc
            .transact_mut_with(REMOTE_ORIGIN)
            .apply_update(snap_update)
            .map_err(|_| corrupt_update())?;
        fresh_index.commit(&snap_writes);

        let mut restored_pending = Vec::new();
        let mut restored_bytes = 0usize;
        if let Some(ref sidecar) = cp.pending {
            for raw in decode_pending_sidecar_v3(sidecar)? {
                let (upd, scan) = decode_yrs_update_v1_scanned(&raw)?;
                let lower = upd.state_vector_lower();
                let upper = upd.state_vector();
                let sv_before = fresh_doc.transact().state_vector();
                let writes = fresh_index.resolve(&scan);
                let max_rank = validate_record_writes(&writes)?;
                let ready = sv_covers(&sv_before, &lower)
                    && scan.refs_covered(&sv_before)
                    && rank_within_clock_budget(max_rank, &sv_before, &upper);
                let still_unresolved = if ready {
                    fresh_doc
                        .transact_mut_with(REMOTE_ORIGIN)
                        .apply_update(upd)
                        .map_err(|_| corrupt_update())?;
                    fresh_index.commit(&writes);
                    !sv_covers(&fresh_doc.transact().state_vector(), &upper)
                } else {
                    true
                };
                if still_unresolved {
                    validate_raw_update_in_empty_probe(&raw, &AdmittedRankState::default())?;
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

        // Identical canonical-key + per-peer-strict-rank validation as `import`.
        validate_doc_maps_strict_full(&fresh_doc)?;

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
        let tx_shadow_upd = Update::decode_v1(&shadow_snap).map_err(|_| corrupt_update())?;
        tx_shadow_doc
            .transact_mut_with(REMOTE_ORIGIN)
            .apply_update(tx_shadow_upd)
            .map_err(|_| corrupt_update())?;
        let (undo_shadow_doc, mut undo_shadow_mgr) = init_yrs_doc_and_undo(client_id);
        let undo_shadow_upd = Update::decode_v1(&shadow_snap).map_err(|_| corrupt_update())?;
        undo_shadow_doc
            .transact_mut_with(REMOTE_ORIGIN)
            .apply_update(undo_shadow_upd)
            .map_err(|_| corrupt_update())?;
        for &id in &scoped_texts {
            let text_ref = undo_shadow_doc.get_or_insert_text(format!("text:{}", id.0));
            undo_shadow_mgr.expand_scope(&undo_shadow_doc, &text_ref);
        }

        // Clear deltas accumulated during restore and resolve the tree once from the doc.
        let _ = core::mem::take(&mut *fresh_cache_delta.lock().unwrap_or_else(|e| e.into_inner()));
        let restored_admitted = AdmittedRankState::from_doc(&fresh_doc);
        let restored_cache = YrsResolvedCache::from_doc(&fresh_doc);

        self.doc = fresh_doc;
        self.cache_delta = fresh_cache_delta;
        self.resolved_cache = restored_cache;
        self.admitted = restored_admitted;
        self.item_index = fresh_index;
        self.parked.clear();
        self.deferred = DeferredReplayEffects::default();
        self.ready = ReplayEffectAccumulator::default();
        self.last_replay_step_ops = 0;
        self.pass_step_cap = MAX_KLEPPMANN_REPLAY_OPS;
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
        project_yrs_doc(&self.doc, &self.resolved_cache)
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
        self.read_id().map(|_| ())
    }

    fn read_id(&mut self) -> Result<(u64, u32)> {
        let client = self.read_client_id()?;
        let clock = self.read_var_u32()?;
        Ok((client, clock))
    }

    fn peek_u8(&self) -> Result<u8> {
        self.data.get(self.pos).copied().ok_or_else(corrupt_update)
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
/// inside `yrs::Update::decode_v1`. With `collect`, also returns every single-value item
/// (client, clock, origins, explicit root / key, string payload), the clock ranges carried and
/// the delete set, so record writes can be validated and attributed before integration.
fn scan_yrs_update_v1(raw: &[u8], collect: bool) -> Result<FrameScan> {
    if raw.is_empty() {
        return Err(CollabError::CorruptInput {
            code: CorruptInputCode::EmptyPayload,
        });
    }
    if raw.len() > MAX_UPDATE_FRAME_BYTES {
        return Err(CollabError::BudgetExceeded);
    }
    let mut scan = FrameScan::default();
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
        let client = cur.read_client_id()?;
        let mut clock = cur.read_var_u32()?;
        if num_blocks > cur.remaining() {
            return Err(CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            });
        }
        for _ in 0..num_blocks {
            let info = cur.read_u8()?;
            let mut is_skip = false;
            let block_len: u32 = match info {
                // Exact GC (0) or Skip (10) block: upper flag bits must be clear, len > 0.
                0 | 10 => {
                    is_skip = info == 10;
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
                    let origin = if has_origin {
                        Some(cur.read_id()?)
                    } else {
                        None
                    };
                    let right_origin = if has_right_origin {
                        Some(cur.read_id()?)
                    } else {
                        None
                    };
                    let mut root: Option<String> = None;
                    let mut key: Option<String> = None;
                    if !has_origin && !has_right_origin {
                        match cur.read_var_u32()? {
                            1 => {
                                let name = cur.read_var_bytes()?;
                                root = core::str::from_utf8(name).ok().map(String::from);
                            }
                            0 => cur.skip_id()?,
                            _ => {
                                return Err(CollabError::CorruptInput {
                                    code: CorruptInputCode::InvalidUpdateBytes,
                                });
                            }
                        }
                        if (info & 0b0010_0000) != 0 {
                            let sub = cur.read_var_bytes()?;
                            key = core::str::from_utf8(sub).ok().map(String::from);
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
                            if n == 1 && collect {
                                // `Any::String` (lib0 tag 119) carries every record and value.
                                let value = if cur.peek_u8()? == 119 {
                                    let _ = cur.read_u8()?;
                                    let bytes = cur.read_var_bytes()?;
                                    core::str::from_utf8(bytes).ok().map(String::from)
                                } else {
                                    cur.skip_any(0)?;
                                    None
                                };
                                scan.items.push(ScannedItem {
                                    client,
                                    clock,
                                    origin,
                                    right_origin,
                                    root,
                                    key,
                                    value,
                                });
                            } else {
                                for _ in 0..n {
                                    cur.skip_any(0)?;
                                }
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
            let end = clock
                .checked_add(block_len)
                .ok_or(CollabError::CorruptInput {
                    code: CorruptInputCode::InvalidUpdateBytes,
                })?;
            if collect && !is_skip {
                scan.covered.entry(client).or_default().push((clock, end));
            }
            clock = end;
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
            let ds_client = cur.read_client_id()?;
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
                if collect {
                    scan.deletes.push((ds_client, ds_clock, ds_len));
                }
            }
        }
    }
    if cur.remaining() != 0 {
        return Err(CollabError::CorruptInput {
            code: CorruptInputCode::InvalidUpdateBytes,
        });
    }
    Ok(scan)
}

#[cfg(test)]
fn validate_yrs_update_v1(raw: &[u8]) -> Result<()> {
    scan_yrs_update_v1(raw, true).map(|_| ())
}

fn decode_yrs_update_v1_scanned(raw: &[u8]) -> Result<(Update, FrameScan)> {
    let scan = scan_yrs_update_v1(raw, true)?;
    let upd = Update::decode_v1(raw).map_err(|_| corrupt_update())?;
    Ok((upd, scan))
}

fn decode_yrs_update_v1_bounded(raw: &[u8]) -> Result<Update> {
    scan_yrs_update_v1(raw, false)?;
    Update::decode_v1(raw).map_err(|_| corrupt_update())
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

fn encode_pending_sidecar_v3(frames: &[PendingYrsFrame]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(SIDECAR_V3_MAGIC);
    out.extend_from_slice(&(frames.len() as u32).to_be_bytes());
    for frame in frames {
        out.extend_from_slice(&(frame.raw.len() as u32).to_be_bytes());
        out.extend_from_slice(&frame.raw);
    }
    out
}

/// Decode the pending-frame sidecar (`YRS3` magic, or the legacy magic-less frame list).
fn decode_pending_sidecar_v3(bytes: &[u8]) -> Result<Vec<Vec<u8>>> {
    if bytes.len() < 4 {
        return Err(corrupt_update());
    }
    let mut pos = if &bytes[0..4] == SIDECAR_V3_MAGIC {
        4usize
    } else {
        0usize
    };
    if pos + 4 > bytes.len() {
        return Err(corrupt_update());
    }
    let count =
        u32::from_be_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]]) as usize;
    pos += 4;
    if count > MAX_YRS_PENDING_UPDATES {
        return Err(CollabError::BudgetExceeded);
    }
    if count > (bytes.len() - pos) / 4 {
        return Err(corrupt_update());
    }
    let mut total_bytes = 0usize;
    let mut out = Vec::with_capacity(count.min(64));
    for _ in 0..count {
        if pos + 4 > bytes.len() {
            return Err(corrupt_update());
        }
        let len = u32::from_be_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]])
            as usize;
        pos += 4;
        if len > MAX_UPDATE_FRAME_BYTES || pos + len > bytes.len() {
            return Err(corrupt_update());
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
        return Err(corrupt_update());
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

fn project_yrs_doc(doc: &Doc, cache: &YrsResolvedCache) -> Result<SemanticDoc> {
    let mut sem = SemanticDoc::default();
    let nodes_meta = doc.get_or_insert_map("nodes_meta");
    let texts_reg = doc.get_or_insert_map("texts_registry");
    let doc_meta = doc.get_or_insert_map("doc_meta");

    let text_ids: Vec<EntityId>;
    {
        let txn = doc.transact();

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

        // Project tree & lists from `cache` (the last fully resolved state) so `project()`
        // remains consistent while an amortized Kleppmann replay is in progress.
        for (&parent, siblings) in &cache.resolved_children {
            for (order, (_, entity)) in siblings.iter().enumerate() {
                sem.nodes.insert(
                    *entity,
                    SemanticNode {
                        id: *entity,
                        parent,
                        order: order as u32,
                        node_kind: kinds.remove(entity).unwrap_or_default(),
                        attrs: attrs_map.remove(entity).unwrap_or_default(),
                    },
                );
            }
        }

        for (&list_id, items) in &cache.resolved_lists {
            sem.lists.insert(
                list_id,
                items
                    .iter()
                    .map(|(item_id, _, value)| SemanticListItem {
                        item_id: *item_id,
                        value: value.clone(),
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
        let txn = doc.transact();
        txn.encode_state_as_update_v1(&StateVector::default())
    }

    fn full_checkpoint_from_raw(snapshot: Vec<u8>) -> Checkpoint {
        Checkpoint {
            at: Stamp {
                codec: Codec::YrsV1,
                schema: 1,
                epoch: 1,
                vector: Vec::new(),
                frontier: Vec::new(),
            },
            snapshot,
            pending: None,
            manifest: Digest([0x42; 32]),
        }
    }

    fn drain_replay_bounded(eng: &mut YrsEngine, max_per_step: usize) -> Vec<Applied> {
        let mut steps = Vec::new();
        for _ in 0..64 {
            if !eng.has_pending_replay() {
                break;
            }
            let applied = eng.replay_step().expect("step replay");
            assert!(
                eng.last_replay_step_ops() <= max_per_step,
                "single replay step processed {} entries (limit {max_per_step})",
                eng.last_replay_step_ops()
            );
            let still_pending = applied.pending;
            steps.push(applied);
            if !still_pending {
                break;
            }
        }
        assert!(
            !eng.has_pending_replay(),
            "replay backlog must drain within bounded steps"
        );
        steps
    }

    fn single_record_raw(peer: u64, entity: EntityId, rank: u64, counter: u64) -> Vec<u8> {
        let rec = PlacementRecord {
            entity,
            parent: None,
            order_key: String::from("n"),
            rank,
            peer,
            counter,
            deleted: false,
        };
        encode_raw_placements_update(peer, &[(canonical_placement_key(&rec), rec)])
    }

    #[test]
    fn yrs_rank_admission_parks_forged_jumps_and_admits_honest_frames_after_catch_up() {
        let mut eng = make_test_yrs_engine(0x7100, PeerId(20));
        let n1 = EntityId(Uuid::from_u128(0x7101));
        let n2 = EntityId(Uuid::from_u128(0x7102));
        eng.import(&single_record_raw(10, n1, 1, 1))
            .expect("valid initial import");

        let stamp_before = eng.stamp();
        let digest_before = eng.project().expect("project before").canonical_digest();

        // Out-of-range ranks are corrupt and rejected identically by `import` and `restore`.
        for (idx, bad_rank) in [u64::MAX, MAX_PLACEMENT_RANK + 1].into_iter().enumerate() {
            let peer = 30 + idx as u64;
            let raw = single_record_raw(peer, n2, bad_rank, 1);
            assert_eq!(
                eng.import(&raw),
                Err(CollabError::CorruptInput {
                    code: CorruptInputCode::InvalidUpdateBytes,
                }),
                "rank {bad_rank} must be rejected on import"
            );
            let mut fresh_restore = make_test_yrs_engine(0x7100, PeerId(25));
            assert_eq!(
                fresh_restore.restore(&full_checkpoint_from_raw(raw)),
                Err(CollabError::CorruptInput {
                    code: CorruptInputCode::InvalidUpdateBytes,
                }),
                "rank {bad_rank} must be rejected on restore"
            );
            assert_eq!(eng.stamp(), stamp_before);
        }

        // A jump beyond the doc's clock budget (sum of the state vector after integration) is
        // parked, never integrated: it cannot exhaust the rank space or lock writers out.
        let jump_raw = single_record_raw(32, n2, 1 + (1u64 << 32), 1);
        let parked = eng
            .import(&jump_raw)
            .expect("an over-budget rank is parked, not rejected");
        assert!(parked.pending);
        assert_eq!(eng.pending_frame_count(), 1);
        assert_eq!(
            eng.stamp(),
            stamp_before,
            "a parked frame never touches the doc"
        );
        assert_eq!(
            eng.project()
                .expect("project after park")
                .canonical_digest(),
            digest_before
        );
        let mut fresh_restore = make_test_yrs_engine(0x7100, PeerId(26));
        assert_eq!(
            fresh_restore.restore(&full_checkpoint_from_raw(jump_raw)),
            Err(CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            }),
            "a snapshot whose ranks exceed its own clock budget is corrupt"
        );

        // A legitimate follow-up import still succeeds and the parked jump stays parked.
        eng.import(&single_record_raw(40, n2, 2, 1))
            .expect("valid follow-up import");
        assert!(eng
            .project()
            .expect("project final")
            .nodes
            .contains_key(&n2));
        assert_eq!(eng.pending_frame_count(), 1);

        // Honest frame arriving BEFORE its causal past: writer 51 saw writer 50's five records
        // (ranks 1..=5) and wrote rank 6. A fresh replica receiving 51 first parks it and
        // integrates it as soon as 50's frame arrives (the old receiver-max bound rejected it).
        let a_entries: Vec<(String, PlacementRecord)> = (1..=5u64)
            .map(|i| {
                let rec = PlacementRecord {
                    entity: EntityId(Uuid::from_u128(0x7120 + u128::from(i))),
                    parent: None,
                    order_key: String::from("m"),
                    rank: i,
                    peer: 50,
                    counter: i,
                    deleted: false,
                };
                (canonical_placement_key(&rec), rec)
            })
            .collect();
        let a_raw = encode_raw_placements_update(50, &a_entries);
        let b_node = EntityId(Uuid::from_u128(0x7130));
        let b_raw = single_record_raw(51, b_node, 6, 1);
        let mut catch_up = make_test_yrs_engine(0x7100, PeerId(27));
        let early = catch_up
            .import(&b_raw)
            .expect("early honest frame is parked");
        assert!(early.pending);
        assert!(!catch_up
            .project()
            .expect("early")
            .nodes
            .contains_key(&b_node));
        let after = catch_up.import(&a_raw).expect("causal past arrives");
        assert!(
            !after.pending,
            "the parked honest frame integrates once its past arrives"
        );
        assert_eq!(catch_up.pending_frame_count(), 0);
        assert_eq!(catch_up.quarantined_frames(), 0);
        let proj = catch_up.project().expect("caught up");
        assert!(proj.nodes.contains_key(&b_node));
        assert_eq!(proj.nodes.len(), 6);
        assert!(after
            .effects
            .effects
            .iter()
            .any(|e| e.entity == b_node && e.kind == EffectKind::NodeCreate && !e.shadowed));

        // Fresh replica importing a full state snapshot after 2,200 legitimate ops (ranks 1..=2200)
        // must succeed identically on BOTH `import` and `restore`.
        const HIGH_OPS: usize = 2_200;
        let author = init_yrs_doc_only(ClientID::new(10));
        let tp = author.get_or_insert_map("tree_placements");
        let nm = author.get_or_insert_map("nodes_meta");
        {
            let mut txn = author.transact_mut();
            for i in 0..HIGH_OPS {
                let entity = EntityId(Uuid::from_u128(0x7150_0000 + i as u128));
                let rec = PlacementRecord {
                    entity,
                    parent: None,
                    order_key: String::from("m"),
                    rank: (i + 1) as u64,
                    peer: 10,
                    counter: (i + 1) as u64,
                    deleted: false,
                };
                let key = canonical_placement_key(&rec);
                let val = serde_json::to_string(&rec).expect("serialize high rank");
                tp.insert(&mut txn, key, val);
                nm.insert(&mut txn, format!("kind:{}", entity.0), "section");
            }
        }
        let full_snap = author
            .transact()
            .encode_state_as_update_v1(&StateVector::default());

        let mut fresh_import = make_test_yrs_engine(0x7150, PeerId(50));
        let imp = fresh_import
            .import(&full_snap)
            .expect("fresh replica import of 2200 legitimate high ranks must succeed");
        if imp.pending {
            let _ = drain_replay_bounded(&mut fresh_import, MAX_KLEPPMANN_REPLAY_OPS);
        }

        let mut fresh_restore = make_test_yrs_engine(0x7150, PeerId(51));
        fresh_restore
            .restore(&full_checkpoint_from_raw(full_snap))
            .expect("fresh replica restore of 2200 legitimate high ranks must succeed");

        assert_eq!(
            fresh_import.project().expect("proj import").nodes.len(),
            HIGH_OPS
        );
        assert_eq!(
            fresh_import
                .project()
                .expect("proj import")
                .canonical_digest(),
            fresh_restore
                .project()
                .expect("proj restore")
                .canonical_digest()
        );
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

    fn build_remote_chain_chunks(peer: u64, ids: &[EntityId], chunk_size: usize) -> Vec<Vec<u8>> {
        let author = init_yrs_doc_only(ClientID::new(peer));
        let tp = author.get_or_insert_map("tree_placements");
        let nm = author.get_or_insert_map("nodes_meta");
        let mut prev_sv = StateVector::default();
        let mut rank = 0u64;
        let mut counter = 0u64;
        let mut chunks = Vec::new();

        for (chunk_idx, chunk) in ids.chunks(chunk_size).enumerate() {
            let base = chunk_idx * chunk_size;
            {
                let mut txn = author.transact_mut();
                for (offset, &entity) in chunk.iter().enumerate() {
                    let idx = base + offset;
                    let parent = if idx == 0 { None } else { Some(ids[idx - 1]) };
                    rank += 1;
                    counter += 1;
                    let rec = PlacementRecord {
                        entity,
                        parent,
                        order_key: String::from("m"),
                        rank,
                        peer,
                        counter,
                        deleted: false,
                    };
                    let key = canonical_placement_key(&rec);
                    let val = serde_json::to_string(&rec).expect("serialize chain node");
                    tp.insert(&mut txn, key, val);
                    nm.insert(&mut txn, format!("kind:{}", entity.0), "section");
                }
            }
            let diff = author.transact().encode_diff_v1(&prev_sv);
            prev_sv = author.transact().state_vector();
            chunks.push(diff);
        }
        chunks
    }

    #[test]
    fn yrs_offline_peer_after_3000_remote_ops_converges_with_bounded_replay_steps() {
        const REMOTE_OPS: usize = 3_000;
        const CHUNK: usize = 500;
        let start = std::time::Instant::now();

        let ids: Vec<EntityId> = (0..REMOTE_OPS)
            .map(|i| EntityId(Uuid::from_u128(0x8000_0000 + i as u128)))
            .collect();
        let offline_node = EntityId(Uuid::from_u128(0x8000_ffff));
        let quota_node = EntityId(Uuid::from_u128(0x8000_fffe));

        let remote_chunks = build_remote_chain_chunks(10, &ids, CHUNK);

        // Offline peer 30 diverged after seeing only `ids[0]` (`rank = 1`) and created
        // `offline_node` under `ids[0]` at `rank = 2` while others performed 3,000 remote ops.
        let offline_rec = PlacementRecord {
            entity: offline_node,
            parent: Some(ids[0]),
            order_key: String::from("n"),
            rank: 2,
            peer: 30,
            counter: 1,
            deleted: false,
        };
        let offline_raw = encode_raw_placements_update(
            30,
            &[(canonical_placement_key(&offline_rec), offline_rec)],
        );

        // Replica A imports all 3,000 remote ops first, then the offline peer's rank-2 op.
        let mut replica_a = make_test_yrs_engine(0x7300, PeerId(20));
        for chunk in &remote_chunks {
            let applied = replica_a.import(chunk).expect("replica A import chunk");
            assert!(!applied.pending);
            assert!(replica_a.last_replay_step_ops() <= MAX_KLEPPMANN_REPLAY_OPS);
        }
        let pre_offline_digest = replica_a
            .project()
            .expect("pre-offline project")
            .canonical_digest();

        let first_step = replica_a
            .import(&offline_raw)
            .expect("offline peer op after 3000 remote ops must be accepted, never rejected");
        assert!(
            first_step.pending,
            "deep suffix replay must be amortized across bounded calls"
        );
        assert!(
            replica_a.last_replay_step_ops() <= MAX_KLEPPMANN_REPLAY_OPS,
            "initial import step must process <= K entries"
        );
        // Until replay completes, `project()` must show the last fully resolved state.
        assert_eq!(
            replica_a
                .project()
                .expect("mid-replay project")
                .canonical_digest(),
            pre_offline_digest
        );
        assert!(first_step.effects.effects.is_empty());

        let resume_steps = drain_replay_bounded(&mut replica_a, MAX_KLEPPMANN_REPLAY_OPS);
        assert!(!resume_steps.is_empty());
        let final_step = resume_steps.last().expect("final step");
        assert!(!final_step.pending);
        assert!(
            final_step
                .effects
                .effects
                .iter()
                .any(|e| e.entity == offline_node
                    && e.kind == EffectKind::NodeCreate
                    && !e.shadowed),
            "deferred NodeCreate effect must be emitted when amortized replay completes"
        );

        // Replica B imports the offline op first (after chunk 0) and then remaining chunks.
        let mut replica_b = make_test_yrs_engine(0x7300, PeerId(21));
        replica_b
            .import(&remote_chunks[0])
            .expect("replica B chunk 0");
        let b_off = replica_b
            .import(&offline_raw)
            .expect("replica B offline op");
        if b_off.pending {
            let _ = drain_replay_bounded(&mut replica_b, MAX_KLEPPMANN_REPLAY_OPS);
        }
        for chunk in &remote_chunks[1..] {
            let ap = replica_b.import(chunk).expect("replica B chunk");
            if ap.pending {
                let _ = drain_replay_bounded(&mut replica_b, MAX_KLEPPMANN_REPLAY_OPS);
            }
        }

        assert_eq!(
            replica_a.project().expect("proj A").canonical_digest(),
            replica_b.project().expect("proj B").canonical_digest(),
            "offline peer replay must converge identically across replicas"
        );
        assert_eq!(
            replica_a.project().expect("proj A").nodes.len(),
            REMOTE_OPS + 1
        );

        // Exercise per-writer replay-work quota hook: Defer queues without rejecting, then Allow
        // with custom cap `1024` bounds each step to <= 1024 entries and converges.
        let defer_flag = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let defer_flag_cb = Arc::clone(&defer_flag);
        replica_a.set_replay_quota_hook(Some(Arc::new(move |writer, _est| {
            if writer == PeerId(31) && defer_flag_cb.load(std::sync::atomic::Ordering::SeqCst) {
                ReplayQuotaDecision::Defer
            } else {
                ReplayQuotaDecision::Allow { max_entries: 1_024 }
            }
        })));
        let quota_rec = PlacementRecord {
            entity: quota_node,
            parent: Some(ids[0]),
            order_key: String::from("o"),
            rank: 2,
            peer: 31,
            counter: 1,
            deleted: false,
        };
        let quota_raw =
            encode_raw_placements_update(31, &[(canonical_placement_key(&quota_rec), quota_rec)]);
        let deferred = replica_a
            .import(&quota_raw)
            .expect("quota Defer must queue, never reject");
        assert!(deferred.pending);
        assert_eq!(replica_a.last_replay_step_ops(), 0);
        assert_eq!(replica_a.parked_replay_changes(), 1);

        defer_flag.store(false, std::sync::atomic::Ordering::SeqCst);
        let quota_steps = drain_replay_bounded(&mut replica_a, 1_024);
        assert!(quota_steps
            .last()
            .expect("final quota step")
            .effects
            .effects
            .iter()
            .any(|e| e.entity == quota_node && e.kind == EffectKind::NodeCreate));

        let elapsed = start.elapsed();
        assert!(
            elapsed < std::time::Duration::from_secs(10),
            "3000-op offline replay + quota test took {elapsed:?}"
        );
    }

    #[test]
    fn yrs_3000_block_paste_vs_concurrent_move_converges_and_bounds_work() {
        const PASTE_BLOCKS: usize = 3_000;
        const CHUNK: usize = 500;

        let root_p = EntityId(Uuid::from_u128(0x7400_0001));
        let moving_node = EntityId(Uuid::from_u128(0x7400_0002));
        let pasted: Vec<EntityId> = (0..PASTE_BLOCKS)
            .map(|i| EntityId(Uuid::from_u128(0x7401_0000 + i as u128)))
            .collect();

        // Shared base: `root_p` (rank 1) and `moving_node` at root (rank 2).
        let base_recs = [
            PlacementRecord {
                entity: root_p,
                parent: None,
                order_key: String::from("g"),
                rank: 1,
                peer: 10,
                counter: 1,
                deleted: false,
            },
            PlacementRecord {
                entity: moving_node,
                parent: None,
                order_key: String::from("m"),
                rank: 2,
                peer: 10,
                counter: 2,
                deleted: false,
            },
        ];
        let base_entries: Vec<(String, PlacementRecord)> = base_recs
            .iter()
            .cloned()
            .map(|r| (canonical_placement_key(&r), r))
            .collect();
        let base_raw = encode_raw_placements_update(10, &base_entries);

        let mut replica_a = make_test_yrs_engine(0x7400, PeerId(20));
        let mut replica_b = make_test_yrs_engine(0x7400, PeerId(21));
        replica_a.import(&base_raw).expect("A base");
        replica_b.import(&base_raw).expect("B base");

        // Peer 11 pastes 3,000 blocks under `root_p` (ranks 3..=3002).
        let paste_author = init_yrs_doc_only(ClientID::new(11));
        let tp = paste_author.get_or_insert_map("tree_placements");
        let nm = paste_author.get_or_insert_map("nodes_meta");
        let mut prev_sv = StateVector::default();
        let mut paste_chunks = Vec::new();
        for (chunk_idx, chunk) in pasted.chunks(CHUNK).enumerate() {
            let base = chunk_idx * CHUNK;
            {
                let mut txn = paste_author.transact_mut();
                for (offset, &entity) in chunk.iter().enumerate() {
                    let seq = (base + offset + 1) as u64;
                    let rec = PlacementRecord {
                        entity,
                        parent: Some(root_p),
                        order_key: format!("p{:05}", base + offset),
                        rank: 2 + seq,
                        peer: 11,
                        counter: seq,
                        deleted: false,
                    };
                    let key = canonical_placement_key(&rec);
                    let val = serde_json::to_string(&rec).expect("serialize paste block");
                    tp.insert(&mut txn, key, val);
                    nm.insert(&mut txn, format!("kind:{}", entity.0), "paragraph");
                }
            }
            let diff = paste_author.transact().encode_diff_v1(&prev_sv);
            prev_sv = paste_author.transact().state_vector();
            paste_chunks.push(diff);
        }

        // Concurrently, Peer 12 moves `moving_node` under `root_p` at `rank = 3`.
        let move_rec = PlacementRecord {
            entity: moving_node,
            parent: Some(root_p),
            order_key: String::from("a"),
            rank: 3,
            peer: 12,
            counter: 1,
            deleted: false,
        };
        let move_raw =
            encode_raw_placements_update(12, &[(canonical_placement_key(&move_rec), move_rec)]);

        // Replica A gets the 3,000-block paste first, then Peer 12's concurrent move.
        for chunk in &paste_chunks {
            replica_a.import(chunk).expect("A paste chunk");
        }
        let ap = replica_a
            .import(&move_raw)
            .expect("concurrent move against 3000-block paste must be accepted");
        assert!(ap.pending);
        assert!(replica_a.last_replay_step_ops() <= MAX_KLEPPMANN_REPLAY_OPS);
        let _ = drain_replay_bounded(&mut replica_a, MAX_KLEPPMANN_REPLAY_OPS);

        // Replica B gets Peer 12's move first, then the 3,000-block paste.
        replica_b.import(&move_raw).expect("B move");
        for chunk in &paste_chunks {
            let bp = replica_b.import(chunk).expect("B paste chunk");
            if bp.pending {
                let _ = drain_replay_bounded(&mut replica_b, MAX_KLEPPMANN_REPLAY_OPS);
            }
        }

        let proj_a = replica_a.project().expect("proj A");
        let proj_b = replica_b.project().expect("proj B");
        assert_eq!(proj_a.canonical_digest(), proj_b.canonical_digest());
        assert_eq!(proj_a.nodes.len(), PASTE_BLOCKS + 2);
        assert_eq!(
            proj_a.nodes.get(&moving_node).and_then(|n| n.parent),
            Some(root_p)
        );
    }

    #[test]
    fn yrs_checkpoint_restore_mid_replay_and_validation_matches_live_import() {
        // 2,200 ops -> undo+redo = 4,401 > MAX_KLEPPMANN_REPLAY_OPS (multi-step amortized replay)
        // while keeping the full snapshot comfortably below `MAX_UPDATE_FRAME_BYTES` (1 MiB).
        const REMOTE_OPS: usize = 2_200;
        const CHUNK: usize = 500;

        let ids: Vec<EntityId> = (0..REMOTE_OPS)
            .map(|i| EntityId(Uuid::from_u128(0x7500_0000 + i as u128)))
            .collect();
        let offline_node = EntityId(Uuid::from_u128(0x7500_ffff));
        let remote_chunks = build_remote_chain_chunks(10, &ids, CHUNK);

        let mut live = make_test_yrs_engine(0x7500, PeerId(20));
        for chunk in &remote_chunks {
            live.import(chunk).expect("live chunk");
        }
        let pre_digest = live.project().expect("pre digest").canonical_digest();

        // Start an amortized replay on `live` so the replay queue is non-empty.
        let offline_rec = PlacementRecord {
            entity: offline_node,
            parent: Some(ids[0]),
            order_key: String::from("n"),
            rank: 2,
            peer: 30,
            counter: 1,
            deleted: false,
        };
        let offline_raw = encode_raw_placements_update(
            30,
            &[(canonical_placement_key(&offline_rec), offline_rec)],
        );
        let ap = live.import(&offline_raw).expect("live import offline op");
        assert!(ap.pending);
        assert!(live.has_pending_replay());
        assert_eq!(
            live.project().expect("live mid-replay").canonical_digest(),
            pre_digest
        );

        // Checkpoint MID-REPLAY: replay progress is not persisted (no frames are pending), and
        // `restore` resolves the whole tree from the snapshot in one pass.
        let cp = live.checkpoint(Cut::Full).expect("mid-replay checkpoint");
        assert!(
            cp.pending.is_none(),
            "an in-progress replay pass leaves no unintegrated frames to persist"
        );

        let mut restored = make_test_yrs_engine(0x7500, PeerId(21));
        restored
            .restore(&cp)
            .expect("restore mid-replay checkpoint");
        assert!(!restored.has_pending_replay());
        assert!(restored
            .project()
            .expect("restored")
            .nodes
            .contains_key(&offline_node));

        let live_steps = drain_replay_bounded(&mut live, MAX_KLEPPMANN_REPLAY_OPS);
        assert!(live_steps
            .last()
            .expect("live final")
            .effects
            .effects
            .iter()
            .any(|e| e.entity == offline_node && e.kind == EffectKind::NodeCreate));
        assert_eq!(
            live.project().expect("live final proj").canonical_digest(),
            restored
                .project()
                .expect("restored final proj")
                .canonical_digest(),
            "live and restored engines must converge identically after draining replay queue"
        );

        // Per-peer non-increasing placement rank must be rejected identically by BOTH `import`
        // and `restore`, leaving `live` completely untouched.
        let mut strict_eng = make_test_yrs_engine(0x7510, PeerId(22));
        let e1 = EntityId(Uuid::from_u128(0x7511));
        let e2 = EntityId(Uuid::from_u128(0x7512));
        let r1 = PlacementRecord {
            entity: e1,
            parent: None,
            order_key: String::from("g"),
            rank: 1,
            peer: 40,
            counter: 1,
            deleted: false,
        };
        let r1_raw =
            encode_raw_placements_update(40, &[(canonical_placement_key(&r1), r1.clone())]);
        strict_eng.import(&r1_raw).expect("seed peer 40 rank 1");
        let stamp_before = strict_eng.stamp();
        let digest_before = strict_eng
            .project()
            .expect("before bad peer rank")
            .canonical_digest();

        // Peer 40 emits counter=2 with rank=1 (equal to previous rank, NOT strictly greater).
        let r2_equal = PlacementRecord {
            entity: e2,
            parent: None,
            order_key: String::from("m"),
            rank: 1,
            peer: 40,
            counter: 2,
            deleted: false,
        };
        let bad_single = encode_raw_placements_update(
            41,
            &[(canonical_placement_key(&r2_equal), r2_equal.clone())],
        );
        assert_eq!(
            strict_eng.import(&bad_single),
            Err(CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            }),
            "non-increasing per-peer placement rank must be rejected on import"
        );
        assert_eq!(strict_eng.stamp(), stamp_before);
        assert_eq!(
            strict_eng
                .project()
                .expect("after bad peer rank")
                .canonical_digest(),
            digest_before
        );

        let bad_snapshot = encode_raw_placements_update(
            40,
            &[
                (canonical_placement_key(&r1), r1),
                (canonical_placement_key(&r2_equal), r2_equal),
            ],
        );
        let mut restore_target = make_test_yrs_engine(0x7510, PeerId(23));
        assert_eq!(
            restore_target.restore(&full_checkpoint_from_raw(bad_snapshot)),
            Err(CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            }),
            "non-increasing per-peer placement rank must be rejected identically on restore"
        );
    }

    fn test_origin(doc_seed: u128, peer: u64, group: u128) -> LocalOrigin {
        LocalOrigin {
            doc_id: DocumentId(Uuid::from_u128(doc_seed)),
            account_id: maktab_protocol::ActorId(Uuid::from_u128(0xA000 + u128::from(peer))),
            peer: PeerId(peer),
            action_group: Uuid::from_u128(0x6000 + group),
            source: maktab_protocol::collab::ActionSource::UserEdit,
            role: maktab_protocol::DocumentRole::Editor,
        }
    }

    fn create_node(id: EntityId, parent: Option<EntityId>) -> Intent {
        Intent::CreateNode {
            id,
            parent,
            index: Some(0),
            node_kind: String::from("section"),
            attrs: BTreeMap::new(),
        }
    }

    fn record(entity: EntityId, peer: u64, rank: u64, counter: u64) -> PlacementRecord {
        PlacementRecord {
            entity,
            parent: None,
            order_key: String::from("n"),
            rank,
            peer,
            counter,
            deleted: false,
        }
    }

    /// Writes `value` under `key` in `tree_placements` from a doc of client `client` that has
    /// already integrated `base`; returns only the new write (diff against `base`).
    fn overwrite_after(base: &[u8], client: u64, key: &str, value: &PlacementRecord) -> Vec<u8> {
        let doc = init_yrs_doc_only(ClientID::new(client));
        doc.transact_mut()
            .apply_update(Update::decode_v1(base).expect("decode base"))
            .expect("apply base");
        let sv = doc.transact().state_vector();
        let tp = doc.get_or_insert_map("tree_placements");
        {
            let mut txn = doc.transact_mut();
            tp.insert(&mut txn, key, serde_json::to_string(value).expect("json"));
        }
        let diff = doc.transact().encode_diff_v1(&sv);
        diff
    }

    fn is_corrupt(res: &Result<Applied>) -> bool {
        matches!(
            res,
            Err(CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes
            })
        )
    }

    /// P1-1: a placement record is bound to the Yrs client that carries it, for fresh map
    /// entries and for overwrites whose key is only reachable through the item's origin.
    #[test]
    fn yrs_placement_records_are_bound_to_the_carrying_client() {
        let mut eng = make_test_yrs_engine(0x7600, PeerId(20));
        let h_node = EntityId(Uuid::from_u128(0x7601));
        let forged_node = EntityId(Uuid::from_u128(0x7602));

        let h_rec = record(h_node, 21, 1, 1);
        let h_key = canonical_placement_key(&h_rec);
        let h_raw = encode_raw_placements_update(21, &[(h_key.clone(), h_rec)]);
        eng.import(&h_raw).expect("honest writer 21");
        let stamp = eng.stamp();

        // Client 22 claims to be writer 21 in a fresh entry: corrupt, nothing integrates.
        let forged = record(forged_node, 21, 2, 2);
        let forged_raw =
            encode_raw_placements_update(22, &[(canonical_placement_key(&forged), forged)]);
        assert!(is_corrupt(&eng.import(&forged_raw)));
        assert_eq!(eng.stamp(), stamp);

        // Client 22 overwrites writer 21's entry with a value still naming peer 21. The
        // overwrite carries no key on the wire (only an origin), so the key comes from the
        // item index; the forged identity is still caught.
        let forged_over = record(h_node, 21, 2, 2);
        let over_raw = overwrite_after(&h_raw, 22, &h_key, &forged_over);
        assert!(is_corrupt(&eng.import(&over_raw)));
        assert_eq!(eng.stamp(), stamp);

        // Writer 21's next honest op still integrates.
        let h2 = EntityId(Uuid::from_u128(0x7603));
        let h2_rec = record(h2, 21, 2, 2);
        let h2_raw = overwrite_after(&h_raw, 21, &canonical_placement_key(&h2_rec), &h2_rec);
        let applied = eng.import(&h2_raw).expect("honest follow-up");
        assert!(applied
            .effects
            .effects
            .iter()
            .any(|e| e.entity == h2 && !e.shadowed));

        // The quota hook sees the carrying client, never a claimed peer.
        let seen: Arc<Mutex<Vec<PeerId>>> = Arc::default();
        let seen_cb = Arc::clone(&seen);
        eng.set_replay_quota_hook(Some(Arc::new(move |writer, _| {
            seen_cb.lock().unwrap().push(writer);
            ReplayQuotaDecision::Allow {
                max_entries: MAX_KLEPPMANN_REPLAY_OPS,
            }
        })));
        let w23 = EntityId(Uuid::from_u128(0x7604));
        eng.import(&single_record_raw(23, w23, 3, 1))
            .expect("writer 23");
        assert_eq!(seen.lock().unwrap().as_slice(), &[PeerId(23)]);
    }

    /// P1-2: a buffered frame that is still invalid once its dependencies arrive is quarantined
    /// on its own; the import that unblocked it succeeds and later imports keep working.
    #[test]
    fn yrs_invalid_buffered_frame_is_quarantined_without_poisoning_later_imports() {
        const DOC: u128 = 0x7700;
        let mut eng = make_test_yrs_engine(DOC, PeerId(60));
        let n61 = EntityId(Uuid::from_u128(0x7701));
        let rec61 = record(n61, 61, 1, 1);
        let key61 = canonical_placement_key(&rec61);
        let frame1 = encode_raw_placements_update(61, &[(key61.clone(), rec61)]);
        let frame2 = overwrite_after(&frame1, 62, &key61, &record(n61, 61, 2, 2));

        // frame2 arrives first: its origin is unknown, so it waits instead of failing.
        let early = eng.import(&frame2).expect("missing deps are buffered");
        assert!(early.pending);
        assert_eq!(eng.pending_frame_count(), 1);

        // frame1 unblocks frame2, which is still forged: frame1 lands, frame2 is dropped.
        let applied = eng.import(&frame1).expect("unrelated import never fails");
        assert!(!applied.pending);
        assert_eq!(eng.pending_frame_count(), 0);
        assert_eq!(eng.quarantined_frames(), 1);
        assert!(applied
            .effects
            .effects
            .iter()
            .any(|e| e.entity == n61 && e.kind == EffectKind::NodeCreate && !e.shadowed));

        // A later remote writer with a node and text still integrates with full effects.
        let mut writer = make_test_yrs_engine(DOC, PeerId(64));
        writer.import(&frame1).expect("writer catches up");
        let base = writer.stamp();
        let n64 = EntityId(Uuid::from_u128(0x7702));
        writer
            .transact(test_origin(DOC, 64, 1), create_node(n64, None))
            .expect("create");
        writer
            .transact(
                test_origin(DOC, 64, 2),
                Intent::TextInsert {
                    target: n64,
                    pos: 0,
                    text: String::from("hello"),
                },
            )
            .expect("text");
        let later = eng
            .import(&writer.delta(&base).expect("delta"))
            .expect("later import");
        let kinds: BTreeSet<EffectKind> = later
            .effects
            .effects
            .iter()
            .filter(|e| e.entity == n64 && !e.shadowed)
            .map(|e| e.kind)
            .collect();
        assert!(kinds.contains(&EffectKind::NodeCreate), "{kinds:?}");
        assert!(kinds.contains(&EffectKind::TextEdit), "{kinds:?}");
        let later_text = writer.delta(&writer.stamp());
        assert!(later_text.is_ok());
    }

    /// P1-3, P2-2, P2-4: a replay backlog drains through the `CollabEngine` trait alone in
    /// bounded steps; queued frames merge into one pass; a buffered frame unblocked mid-replay
    /// lands without an error; a local edit applies at once; a deferred writer blocks no one.
    #[test]
    fn yrs_replay_backlog_drains_through_the_trait_and_never_blocks_local_or_other_writers() {
        const DOC: u128 = 0x7800;
        const REMOTE_OPS: usize = 2_500;
        let ids: Vec<EntityId> = (0..REMOTE_OPS)
            .map(|i| EntityId(Uuid::from_u128(0x7800_0000 + i as u128)))
            .collect();
        let chunks = build_remote_chain_chunks(10, &ids, 500);
        let mut concrete = make_test_yrs_engine(DOC, PeerId(20));
        for chunk in &chunks {
            assert!(!concrete.import(chunk).expect("chunk").pending);
        }

        // Many low-rank offline frames from distinct writers, all rewinding the same log.
        let offline: Vec<(EntityId, Vec<u8>)> = (0..16u64)
            .map(|i| {
                let node = EntityId(Uuid::from_u128(0x7810_0000 + u128::from(i)));
                let rec = PlacementRecord {
                    entity: node,
                    parent: Some(ids[0]),
                    order_key: format!("o{i:02}"),
                    rank: 2,
                    peer: 100 + i,
                    counter: 1,
                    deleted: false,
                };
                let raw =
                    encode_raw_placements_update(100 + i, &[(canonical_placement_key(&rec), rec)]);
                (node, raw)
            })
            .collect();
        // A dependent pair from one writer, delivered out of order.
        let early_node = EntityId(Uuid::from_u128(0x7820_0001));
        let early_rec = PlacementRecord {
            entity: early_node,
            parent: Some(ids[1]),
            order_key: String::from("e"),
            rank: 3,
            peer: 130,
            counter: 1,
            deleted: false,
        };
        let early_key = canonical_placement_key(&early_rec);
        let early_raw = encode_raw_placements_update(130, &[(early_key.clone(), early_rec)]);
        let late_rec = PlacementRecord {
            entity: early_node,
            parent: Some(ids[2]),
            order_key: String::from("e"),
            rank: 4,
            peer: 130,
            counter: 2,
            deleted: false,
        };
        // Writer 130's next op moves the node; its clock range starts where `early` ends, so
        // it waits for `early`.
        let late_raw = overwrite_after(
            &early_raw,
            130,
            &canonical_placement_key(&late_rec),
            &late_rec,
        );

        let mut total_ops = 0usize;
        let mut created: BTreeSet<EntityId> = BTreeSet::new();
        let mut note = |applied: &Applied, ops: usize, total: &mut usize| {
            assert!(ops <= MAX_KLEPPMANN_REPLAY_OPS);
            *total += ops;
            created.extend(
                applied
                    .effects
                    .effects
                    .iter()
                    .filter(|e| e.kind == EffectKind::NodeCreate && !e.shadowed)
                    .map(|e| e.entity),
            );
        };
        let frames = offline
            .iter()
            .map(|(_, raw)| raw)
            .chain([&late_raw, &early_raw]);
        for raw in frames {
            // Every frame (including `late`, buffered until `early` arrives) is accepted
            // through the trait while the backlog is busy.
            let applied = {
                let eng: &mut dyn CollabEngine = &mut concrete;
                eng.import(raw).expect("frame accepted during backlog")
            };
            note(&applied, concrete.last_replay_step_ops(), &mut total_ops);
        }
        let mut steps = 0;
        loop {
            let applied = {
                let eng: &mut dyn CollabEngine = &mut concrete;
                if !eng.has_pending_replay() {
                    break;
                }
                eng.replay_step().expect("step")
            };
            note(&applied, concrete.last_replay_step_ops(), &mut total_ops);
            steps += 1;
            assert!(
                steps <= 16,
                "backlog must drain in a bounded number of steps"
            );
        }
        // All queued frames share one pass: each log entry is undone and redone about once,
        // not once per queued frame.
        assert!(
            total_ops <= 2 * (REMOTE_OPS + offline.len() + 2) + 64,
            "merged replay processed {total_ops} entries"
        );
        for (node, _) in &offline {
            assert!(created.contains(node), "offline node {node:?} created");
        }
        assert!(created.contains(&early_node));
        let proj = concrete.project().expect("project");
        assert_eq!(proj.nodes.len(), REMOTE_OPS + offline.len() + 1);
        assert_eq!(concrete.pending_frame_count(), 0);
        assert_eq!(concrete.quarantined_frames(), 0);

        // A local edit during a backlog is visible at once (it finishes the pass first).
        let backlog_node = EntityId(Uuid::from_u128(0x7830_0001));
        let backlog_rec = PlacementRecord {
            entity: backlog_node,
            parent: Some(ids[0]),
            order_key: String::from("b"),
            rank: 2,
            peer: 140,
            counter: 1,
            deleted: false,
        };
        let backlog_raw = encode_raw_placements_update(
            140,
            &[(canonical_placement_key(&backlog_rec), backlog_rec)],
        );
        let local_node = EntityId(Uuid::from_u128(0x7830_0002));
        {
            let eng: &mut dyn CollabEngine = &mut concrete;
            assert!(eng.import(&backlog_raw).expect("backlog").pending);
            eng.transact(test_origin(DOC, 20, 1), create_node(local_node, None))
                .expect("local edit during backlog");
            let proj = eng.project().expect("project");
            assert!(proj.nodes.contains_key(&local_node));
            assert!(proj.nodes.contains_key(&backlog_node));
            // The finished pass's remote effects wait for the next pump; nothing replays again.
            let ready = eng.replay_step().expect("deliver ready effects");
            assert!(!ready.pending);
            assert!(ready.effects.effects.iter().any(|e| {
                e.entity == backlog_node && e.kind == EffectKind::NodeCreate && !e.shadowed
            }));
            assert!(!eng.has_pending_replay());
        }
        assert_eq!(concrete.last_replay_step_ops(), 0);

        // A writer the hook defers is parked; another writer's frame still lands.
        concrete.set_replay_quota_hook(Some(Arc::new(|writer, _| {
            if writer == PeerId(31) {
                ReplayQuotaDecision::Defer
            } else {
                ReplayQuotaDecision::Allow {
                    max_entries: MAX_KLEPPMANN_REPLAY_OPS,
                }
            }
        })));
        let n31 = EntityId(Uuid::from_u128(0x7840_0031));
        let n32 = EntityId(Uuid::from_u128(0x7840_0032));
        let top = (REMOTE_OPS + offline.len() + 8) as u64;
        let eng: &mut dyn CollabEngine = &mut concrete;
        eng.import(&single_record_raw(31, n31, top, 1))
            .expect("deferred writer");
        let applied32 = eng
            .import(&single_record_raw(32, n32, top, 1))
            .expect("other writer");
        assert!(applied32
            .effects
            .effects
            .iter()
            .any(|e| e.entity == n32 && e.kind == EffectKind::NodeCreate && !e.shadowed));
        let proj = eng.project().expect("project");
        assert!(proj.nodes.contains_key(&n32));
        assert!(!proj.nodes.contains_key(&n31));
        assert_eq!(concrete.parked_replay_changes(), 1);
    }
}
