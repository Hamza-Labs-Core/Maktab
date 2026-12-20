//! Fallback `CollabEngine` adapter backed by Yrs `=0.28.2` (`Codec::YrsV1`).
//!
//! Emulates `MovableTree` and `MovableList` via immutable placement records keyed by
//! `(entity, rank, peer, counter)` with deterministic cycle breaking (detaching the
//! lowest-ranked cycle edge) and sibling ordering by `(order_key, entity_id)`.
//! Preserves delete sets (`skip_gc: true`), buffers unresolved updates for replay, and
//! returns `CollabError::UnsupportedCut` for shallow checkpoints.

use crate::engine::{
    build_visible_effects, scalar_to_utf8_offset, validate_local_origin, validate_stamp_compat,
    CollabEngine, EngineConfig, Result,
};
use crate::identity::mint_op_id;
use crate::semantic::{coalesce_runs, RichTextRun, SemanticDoc, SemanticListItem, SemanticNode};
use crate::undo::ScopedUndoTracker;
use maktab_protocol::collab::{
    Applied, Batch, Checkpoint, Codec, CollabError, CorruptInputCode, Cut, Digest, Effect,
    EffectKind, EntityId, Intent, IntentErrorCode, LocalOrigin, PeerId, Stamp, UndoBlockReason,
    MAX_UPDATE_FRAME_BYTES,
};
use maktab_protocol::DocumentId;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use uuid::Uuid;
use yrs::types::text::YChange;
use yrs::types::Attrs;
use yrs::undo::{Options as UndoOptions, UndoManager};
use yrs::updates::decoder::Decode;
use yrs::updates::encoder::Encode;
use yrs::{
    Any, ClientID, Doc, GetString, Map, MapRef, OffsetKind, Options as DocOptions, Origin, Out,
    ReadTxn, StateVector, Text, Transact, Update,
};

/// Yrs 0.28 `ClientID` carries 53 significant bits (`1..=(2^53 - 1)`). Reject peers above
/// this bound so two distinct `PeerId`s can never silently alias onto the same `ClientID`.
const MAX_YRS_CLIENT_ID: u64 = (1u64 << 53) - 1;

const LOCAL_ORIGIN: &[u8] = b"maktab:local";
const EXCLUDED_ORIGIN: &[u8] = b"maktab:excluded";
const REMOTE_ORIGIN: &[u8] = b"maktab:remote";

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

/// Fallback collaboration engine backed by Yrs `=0.28.2`.
pub struct YrsEngine {
    doc_id: DocumentId,
    schema: u16,
    epoch: u32,
    peer: PeerId,
    manifest: Digest,
    op_counter: u64,
    claim_counter: u64,
    undo_tracker: ScopedUndoTracker,
    pending_raw: Vec<Vec<u8>>,
    scoped_texts: BTreeSet<EntityId>,
    // Declared BEFORE `doc` so `undo_mgr` drops while `doc` is still alive.
    undo_mgr: UndoManager<()>,
    doc: Doc,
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
        let (doc, undo_mgr) = init_yrs_doc_and_undo(client_id);
        Ok(Self {
            doc_id: config.doc_id,
            schema: config.schema,
            epoch: config.epoch,
            peer: config.peer,
            manifest: config.manifest,
            op_counter: 0,
            claim_counter: 0,
            undo_tracker: ScopedUndoTracker::new(config.epoch),
            pending_raw: Vec::new(),
            scoped_texts: BTreeSet::new(),
            undo_mgr,
            doc,
        })
    }

    pub fn manifest_digest(&self) -> Digest {
        self.manifest
    }

    fn ensure_text_scoped(&mut self, entity: EntityId) {
        if self.scoped_texts.insert(entity) {
            let text_ref = self.doc.get_or_insert_text(format!("text:{}", entity.0));
            self.undo_mgr.expand_scope(&self.doc, &text_ref);
        }
    }

    fn replay_pending(&mut self) {
        let mut made_progress = true;
        while made_progress && !self.pending_raw.is_empty() {
            made_progress = false;
            let mut still_pending = Vec::new();
            let current_batch = core::mem::take(&mut self.pending_raw);
            for raw in current_batch {
                let Ok(update) = Update::decode_v1(&raw) else {
                    continue;
                };
                let upper = update.state_vector();
                let sv_before = self.doc.transact().state_vector();
                let _ = self
                    .doc
                    .transact_mut_with(REMOTE_ORIGIN)
                    .apply_update(update);
                let sv_after = self.doc.transact().state_vector();
                if sv_after != sv_before {
                    made_progress = true;
                }
                if !sv_covers(&sv_after, &upper) {
                    still_pending.push(raw);
                }
            }
            self.pending_raw = still_pending;
        }
    }
}

fn peer_to_client_id(peer: PeerId) -> Result<ClientID> {
    if !peer.is_valid() || peer.0 > MAX_YRS_CLIENT_ID {
        return Err(CollabError::ReusedPeer { peer });
    }
    Ok(ClientID::new(peer.0))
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
    let opts = UndoOptions::<()> {
        capture_timeout_millis: 0,
        tracked_origins,
        capture_transaction: None,
        timestamp: Arc::new(|| 0u64),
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

    fn transact(&mut self, origin: LocalOrigin, intent: Intent) -> Result<Batch> {
        validate_local_origin(self.doc_id, self.peer, origin)?;

        // Validate against an isolated clone first so any error leaves `self.doc` unchanged.
        let scratch = clone_yrs_doc(&self.doc, self.peer)?;
        let mut scratch_counter = self.claim_counter;
        apply_yrs_intent(
            &scratch,
            self.peer,
            &mut scratch_counter,
            EXCLUDED_ORIGIN,
            &intent,
        )?;

        let base_stamp = self.stamp();
        let base_sv = self.doc.transact().state_vector();

        // Ensure all referenced text containers are in UndoManager scope before mutating.
        for target in collect_text_targets(&intent) {
            self.ensure_text_scoped(target);
        }

        let txn_origin = if origin.source.is_undoable() {
            let (account_reset, new_group) = self.undo_tracker.record_local_edit(origin, &intent);
            if account_reset {
                self.undo_mgr.clear_all();
            }
            if new_group {
                self.undo_mgr.reset();
            }
            LOCAL_ORIGIN
        } else {
            self.undo_tracker.break_capture();
            self.undo_mgr.reset();
            EXCLUDED_ORIGIN
        };

        apply_yrs_intent(
            &self.doc,
            self.peer,
            &mut self.claim_counter,
            txn_origin,
            &intent,
        )?;

        let raw = self.doc.transact().encode_diff_v1(&base_sv);
        self.op_counter = self.op_counter.saturating_add(1);
        let op_id = mint_op_id(self.doc_id, self.peer, self.op_counter);

        tracing::info!(
            name: "engine.commit",
            codec = Codec::YrsV1.as_str(),
            schema = u64::from(self.schema),
            epoch = u64::from(self.epoch),
            pending_count = self.pending_raw.len() as u64,
            changed_parts = 0u64,
            outcome = "committed",
            reason = "none",
        );

        Ok(Batch {
            op_id,
            peer: self.peer,
            base: base_stamp,
            intent,
            raw,
        })
    }

    fn import(&mut self, raw: &[u8]) -> Result<Applied> {
        if raw.is_empty() {
            return Err(CollabError::CorruptInput {
                code: CorruptInputCode::EmptyPayload,
            });
        }
        if raw.len() > MAX_UPDATE_FRAME_BYTES {
            return Err(CollabError::BudgetExceeded);
        }

        let update = Update::decode_v1(raw).map_err(|_| CollabError::CorruptInput {
            code: CorruptInputCode::InvalidUpdateBytes,
        })?;
        let upper = update.state_vector();
        let lower = update.state_vector_lower();

        let sv_before = self.doc.transact().state_vector();
        let before_doc = self.project()?;

        let missing_dep = !sv_covers(&sv_before, &lower);
        self.doc
            .transact_mut_with(REMOTE_ORIGIN)
            .apply_update(update)
            .map_err(|_| CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            })?;

        let sv_mid = self.doc.transact().state_vector();
        if (missing_dep || !sv_covers(&sv_mid, &upper))
            && !self.pending_raw.iter().any(|p| p == raw)
        {
            self.pending_raw.push(raw.to_vec());
        }
        self.replay_pending();

        // Scope any newly discovered remote text containers so future local edits on them are undoable.
        let texts_reg = self.doc.get_or_insert_map("texts_registry");
        let text_ids: Vec<EntityId> = {
            let txn = self.doc.transact();
            texts_reg
                .iter(&txn)
                .filter_map(|(k, _)| Uuid::parse_str(k).ok().map(EntityId))
                .collect()
        };
        for id in text_ids {
            self.ensure_text_scoped(id);
        }

        self.undo_tracker.break_capture();
        self.undo_mgr.reset();

        let sv_after = self.doc.transact().state_vector();
        let after_doc = self.project()?;
        let changed = after_doc.dirty_entities(&before_doc);
        let mut effects = build_visible_effects(&before_doc, &after_doc, &changed);

        if sv_after != sv_before && changed.is_empty() {
            let fallback_entity = after_doc
                .nodes
                .keys()
                .next()
                .copied()
                .unwrap_or(EntityId(self.doc_id.0));
            effects.push(Effect {
                entity: fallback_entity,
                kind: EffectKind::AttrWrite,
                field: None,
                shadowed: true,
            });
        }

        let pending = !self.pending_raw.is_empty();
        let outcome = if pending { "pending" } else { "imported" };
        tracing::info!(
            name: "engine.import",
            codec = Codec::YrsV1.as_str(),
            schema = u64::from(self.schema),
            epoch = u64::from(self.epoch),
            pending_count = self.pending_raw.len() as u64,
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
        let since_sv =
            StateVector::decode_v1(&since.vector).map_err(|_| CollabError::MissingBase)?;
        Ok(self.doc.transact().encode_diff_v1(&since_sv))
    }

    fn checkpoint(&mut self, cut: Cut) -> Result<Checkpoint> {
        match cut {
            Cut::Shallow { .. } => Err(CollabError::UnsupportedCut),
            Cut::Full => {
                let snapshot = self
                    .doc
                    .transact()
                    .encode_state_as_update_v1(&StateVector::default());
                let pending = if self.pending_raw.is_empty() {
                    None
                } else {
                    Some(encode_pending_sidecar(&self.pending_raw))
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
        let (fresh_doc, mut fresh_undo) = init_yrs_doc_and_undo(client_id);
        let snap_update =
            Update::decode_v1(&cp.snapshot).map_err(|_| CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            })?;
        fresh_doc
            .transact_mut_with(REMOTE_ORIGIN)
            .apply_update(snap_update)
            .map_err(|_| CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            })?;

        let mut restored_pending = Vec::new();
        if let Some(ref sidecar) = cp.pending {
            let chunks = decode_pending_sidecar(sidecar)?;
            for raw in chunks {
                let upd = Update::decode_v1(&raw).map_err(|_| CollabError::CorruptInput {
                    code: CorruptInputCode::InvalidUpdateBytes,
                })?;
                let upper = upd.state_vector();
                fresh_doc
                    .transact_mut_with(REMOTE_ORIGIN)
                    .apply_update(upd)
                    .map_err(|_| CollabError::CorruptInput {
                        code: CorruptInputCode::InvalidUpdateBytes,
                    })?;
                let sv_now = fresh_doc.transact().state_vector();
                if !sv_covers(&sv_now, &upper) {
                    restored_pending.push(raw);
                }
            }
        }

        if !cp.at.vector.is_empty()
            && fresh_doc.transact().state_vector().encode_v1() != cp.at.vector
        {
            return Err(CollabError::CorruptInput {
                code: CorruptInputCode::DigestMismatch,
            });
        }

        // Scope existing text containers in the restored doc.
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
            fresh_undo.expand_scope(&fresh_doc, &text_ref);
            scoped_texts.insert(id);
        }

        self.undo_mgr = fresh_undo;
        self.doc = fresh_doc;
        self.scoped_texts = scoped_texts;
        self.pending_raw = restored_pending;
        self.undo_tracker.reset_for_epoch(self.epoch);
        self.manifest = cp.manifest;
        Ok(())
    }

    fn project(&self) -> Result<SemanticDoc> {
        project_yrs_doc(&self.doc)
    }

    fn undo(&mut self, origin: LocalOrigin) -> Result<Batch> {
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
                pending_count = self.pending_raw.len() as u64,
                changed_parts = 0u64,
                outcome = "rejected",
                reason = err.code().as_str(),
            );
            return Err(err);
        }

        let base_stamp = self.stamp();
        let base_sv = self.doc.transact().state_vector();
        if !self.undo_mgr.undo_blocking() {
            return Err(CollabError::BlockedUndo {
                reason: UndoBlockReason::EmptyStack,
            });
        }
        let group = self.undo_tracker.on_undo_committed();
        let raw = self.doc.transact().encode_diff_v1(&base_sv);
        self.op_counter = self.op_counter.saturating_add(1);
        let op_id = mint_op_id(self.doc_id, self.peer, self.op_counter);

        tracing::info!(
            name: "engine.undo",
            codec = Codec::YrsV1.as_str(),
            schema = u64::from(self.schema),
            epoch = u64::from(self.epoch),
            pending_count = self.pending_raw.len() as u64,
            changed_parts = 0u64,
            outcome = "undone",
            reason = "none",
        );

        Ok(Batch {
            op_id,
            peer: self.peer,
            base: base_stamp,
            intent: Intent::UndoStep { group },
            raw,
        })
    }

    fn redo(&mut self, origin: LocalOrigin) -> Result<Batch> {
        validate_local_origin(self.doc_id, self.peer, origin)?;
        if let Err(err) = self.undo_tracker.validate_redo(origin, self.epoch) {
            tracing::info!(
                name: "engine.undo",
                codec = Codec::YrsV1.as_str(),
                schema = u64::from(self.schema),
                epoch = u64::from(self.epoch),
                pending_count = self.pending_raw.len() as u64,
                changed_parts = 0u64,
                outcome = "rejected",
                reason = err.code().as_str(),
            );
            return Err(err);
        }

        let base_stamp = self.stamp();
        let base_sv = self.doc.transact().state_vector();
        if !self.undo_mgr.redo_blocking() {
            return Err(CollabError::BlockedUndo {
                reason: UndoBlockReason::EmptyStack,
            });
        }
        let group = self.undo_tracker.on_redo_committed();
        let raw = self.doc.transact().encode_diff_v1(&base_sv);
        self.op_counter = self.op_counter.saturating_add(1);
        let op_id = mint_op_id(self.doc_id, self.peer, self.op_counter);

        tracing::info!(
            name: "engine.undo",
            codec = Codec::YrsV1.as_str(),
            schema = u64::from(self.schema),
            epoch = u64::from(self.epoch),
            pending_count = self.pending_raw.len() as u64,
            changed_parts = 0u64,
            outcome = "redone",
            reason = "none",
        );

        Ok(Batch {
            op_id,
            peer: self.peer,
            base: base_stamp,
            intent: Intent::RedoStep { group },
            raw,
        })
    }
}

fn clone_yrs_doc(doc: &Doc, peer: PeerId) -> Result<Doc> {
    let snap = doc
        .transact()
        .encode_state_as_update_v1(&StateVector::default());
    let fresh = Doc::with_options(DocOptions {
        client_id: peer_to_client_id(peer)?,
        offset_kind: OffsetKind::Bytes,
        skip_gc: true,
        ..DocOptions::default()
    });
    let upd = Update::decode_v1(&snap).map_err(|_| CollabError::CorruptInput {
        code: CorruptInputCode::InvalidUpdateBytes,
    })?;
    fresh
        .transact_mut()
        .apply_update(upd)
        .map_err(|_| CollabError::CorruptInput {
            code: CorruptInputCode::InvalidUpdateBytes,
        })?;
    Ok(fresh)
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

fn encode_pending_sidecar(chunks: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&(chunks.len() as u32).to_be_bytes());
    for chunk in chunks {
        out.extend_from_slice(&(chunk.len() as u32).to_be_bytes());
        out.extend_from_slice(chunk);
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
    if count > 4096 {
        return Err(CollabError::BudgetExceeded);
    }
    let mut pos = 4usize;
    let mut out = Vec::with_capacity(count);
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

fn read_placements(placements_map: &MapRef, txn: &impl ReadTxn) -> Vec<PlacementRecord> {
    let mut records = Vec::new();
    for (_, val) in placements_map.iter(txn) {
        if let Out::Any(Any::String(s)) = val {
            if let Ok(rec) = serde_json::from_str::<PlacementRecord>(&s) {
                records.push(rec);
            }
        }
    }
    records
}

fn resolve_placements(records: &[PlacementRecord]) -> BTreeMap<EntityId, PlacementRecord> {
    // 1. Select one winning placement per entity by highest (rank, peer, counter).
    let mut winners: BTreeMap<EntityId, PlacementRecord> = BTreeMap::new();
    for rec in records {
        let replace = match winners.get(&rec.entity) {
            None => true,
            Some(prev) => (rec.rank, rec.peer, rec.counter) > (prev.rank, prev.peer, prev.counter),
        };
        if replace {
            winners.insert(rec.entity, rec.clone());
        }
    }
    // Omit deleted entities.
    winners.retain(|_, rec| !rec.deleted);

    // 2. Break containment cycles deterministically by detaching the lowest-ranked cycle edge.
    loop {
        let mut cycle_edge: Option<EntityId> = None;
        let ids: Vec<EntityId> = winners.keys().copied().collect();
        for start in ids {
            let mut path: Vec<EntityId> = Vec::new();
            let mut cur = Some(start);
            while let Some(node) = cur {
                if let Some(pos) = path.iter().position(|&x| x == node) {
                    let cycle_nodes = &path[pos..];
                    // Pick the edge with lowest (rank, peer, counter, entity) to detach.
                    cycle_edge = cycle_nodes.iter().copied().min_by_key(|id| {
                        let r = &winners[id];
                        (r.rank, r.peer, r.counter, r.entity)
                    });
                    break;
                }
                path.push(node);
                cur = winners.get(&node).and_then(|r| r.parent);
            }
            if cycle_edge.is_some() {
                break;
            }
        }
        match cycle_edge {
            Some(detach_id) => {
                if let Some(rec) = winners.get_mut(&detach_id) {
                    rec.parent = None;
                }
            }
            None => break,
        }
    }

    // 3. Detach any node whose parent no longer exists.
    let live_ids: BTreeSet<EntityId> = winners.keys().copied().collect();
    for rec in winners.values_mut() {
        if let Some(p) = rec.parent {
            if !live_ids.contains(&p) {
                rec.parent = None;
            }
        }
    }

    winners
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

fn apply_yrs_intent(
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

    match intent {
        Intent::CreateNode {
            id,
            parent,
            index,
            node_kind,
            attrs,
        } => {
            let (live, max_rank) = {
                let txn = doc.transact();
                let all = read_placements(&tree_placements, &txn);
                let mr = all.iter().map(|r| r.rank).max().unwrap_or(0);
                (resolve_placements(&all), mr)
            };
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
            *claim_counter = claim_counter.saturating_add(1);
            let rank = max_rank.saturating_add(1);
            let record = PlacementRecord {
                entity: *id,
                parent: *parent,
                order_key,
                rank,
                peer: peer.0,
                counter: *claim_counter,
                deleted: false,
            };
            let key = format!(
                "{}:{:016x}:{:016x}:{:016x}",
                id.0, rank, peer.0, *claim_counter
            );
            let val = serde_json::to_string(&record).map_err(|_| CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            })?;
            let mut txn = doc.transact_mut_with(txn_origin);
            tree_placements.insert(&mut txn, key, val);
            nodes_meta.insert(&mut txn, format!("kind:{}", id.0), node_kind.as_str());
            for (k, v) in attrs {
                nodes_meta.insert(&mut txn, format!("attr:{}:{k}", id.0), v.as_str());
            }
            Ok(())
        }
        Intent::MoveNode {
            id,
            new_parent,
            index,
        } => {
            let (live, max_rank) = {
                let txn = doc.transact();
                let all = read_placements(&tree_placements, &txn);
                let mr = all.iter().map(|r| r.rank).max().unwrap_or(0);
                (resolve_placements(&all), mr)
            };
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
                // Check local ancestor chain for immediate cycle.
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
            *claim_counter = claim_counter.saturating_add(1);
            let rank = max_rank.saturating_add(1);
            let record = PlacementRecord {
                entity: *id,
                parent: *new_parent,
                order_key,
                rank,
                peer: peer.0,
                counter: *claim_counter,
                deleted: false,
            };
            let key = format!(
                "{}:{:016x}:{:016x}:{:016x}",
                id.0, rank, peer.0, *claim_counter
            );
            let val = serde_json::to_string(&record).map_err(|_| CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            })?;
            let mut txn = doc.transact_mut_with(txn_origin);
            tree_placements.insert(&mut txn, key, val);
            Ok(())
        }
        Intent::DeleteNode { id } => {
            let (live, max_rank) = {
                let txn = doc.transact();
                let all = read_placements(&tree_placements, &txn);
                let mr = all.iter().map(|r| r.rank).max().unwrap_or(0);
                (resolve_placements(&all), mr)
            };
            if !live.contains_key(id) {
                return Err(CollabError::InvalidIntent {
                    code: IntentErrorCode::TargetNotFound,
                });
            }
            *claim_counter = claim_counter.saturating_add(1);
            let rank = max_rank.saturating_add(1);
            let record = PlacementRecord {
                entity: *id,
                parent: None,
                order_key: String::new(),
                rank,
                peer: peer.0,
                counter: *claim_counter,
                deleted: true,
            };
            let key = format!(
                "{}:{:016x}:{:016x}:{:016x}",
                id.0, rank, peer.0, *claim_counter
            );
            let val = serde_json::to_string(&record).map_err(|_| CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            })?;
            let mut txn = doc.transact_mut_with(txn_origin);
            tree_placements.insert(&mut txn, key, val);
            Ok(())
        }
        Intent::SetAttr { id, key, value } => {
            let exists = {
                let txn = doc.transact();
                resolve_placements(&read_placements(&tree_placements, &txn)).contains_key(id)
            };
            if !exists {
                return Err(CollabError::InvalidIntent {
                    code: IntentErrorCode::TargetNotFound,
                });
            }
            let attr_key = format!("attr:{}:{key}", id.0);
            let mut txn = doc.transact_mut_with(txn_origin);
            match value {
                Some(v) => {
                    nodes_meta.insert(&mut txn, attr_key, v.as_str());
                }
                None => {
                    nodes_meta.remove(&mut txn, &attr_key);
                }
            }
            Ok(())
        }
        Intent::TextInsert { target, pos, text } => {
            let text_ref = doc.get_or_insert_text(format!("text:{}", target.0));
            let current = text_ref.get_string(&doc.transact());
            let byte_pos = scalar_to_utf8_offset(&current, *pos as usize)?;
            let mut txn = doc.transact_mut_with(txn_origin);
            texts_reg.insert(&mut txn, target.0.to_string(), true);
            text_ref.insert(&mut txn, byte_pos as u32, text);
            Ok(())
        }
        Intent::TextDelete { target, pos, len } => {
            let text_ref = doc.get_or_insert_text(format!("text:{}", target.0));
            let current = text_ref.get_string(&doc.transact());
            let start_scalar = *pos as usize;
            let end_scalar =
                start_scalar
                    .checked_add(*len as usize)
                    .ok_or(CollabError::InvalidIntent {
                        code: IntentErrorCode::OutOfBounds,
                    })?;
            let start_byte = scalar_to_utf8_offset(&current, start_scalar)?;
            let end_byte = scalar_to_utf8_offset(&current, end_scalar)?;
            let mut txn = doc.transact_mut_with(txn_origin);
            text_ref.remove_range(&mut txn, start_byte as u32, (end_byte - start_byte) as u32);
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
            let text_ref = doc.get_or_insert_text(format!("text:{}", target.0));
            let current = text_ref.get_string(&doc.transact());
            let start_byte = scalar_to_utf8_offset(&current, *start as usize)?;
            let end_byte = scalar_to_utf8_offset(&current, *end as usize)?;
            let attrs = Attrs::from([(Arc::from(key.as_str()), Any::from(value.as_str()))]);
            let mut txn = doc.transact_mut_with(txn_origin);
            text_ref.format(
                &mut txn,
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
            let text_ref = doc.get_or_insert_text(format!("text:{}", target.0));
            let current = text_ref.get_string(&doc.transact());
            let start_byte = scalar_to_utf8_offset(&current, *start as usize)?;
            let end_byte = scalar_to_utf8_offset(&current, *end as usize)?;
            let attrs = Attrs::from([(Arc::from(key.as_str()), Any::Null)]);
            let mut txn = doc.transact_mut_with(txn_origin);
            text_ref.format(
                &mut txn,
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
            let (lists, max_rank) = {
                let txn = doc.transact();
                let all = read_list_claims(&list_claims, &txn);
                let mr = all.iter().map(|c| c.rank).max().unwrap_or(0);
                (resolve_lists(&all), mr)
            };
            let keys: Vec<String> = lists
                .get(list_id)
                .map(|v| v.iter().map(|c| c.order_key.clone()).collect())
                .unwrap_or_default();
            let order_key = order_key_at(&keys, Some(*index));
            *claim_counter = claim_counter.saturating_add(1);
            let rank = max_rank.saturating_add(1);
            let claim = ListClaim {
                list_id: *list_id,
                item_id: *item_id,
                order_key,
                value: value.clone(),
                rank,
                peer: peer.0,
                counter: *claim_counter,
                deleted: false,
            };
            let key = format!(
                "{}:{}:{:016x}:{:016x}:{:016x}",
                list_id.0, item_id.0, rank, peer.0, *claim_counter
            );
            let val = serde_json::to_string(&claim).map_err(|_| CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            })?;
            let mut txn = doc.transact_mut_with(txn_origin);
            list_claims.insert(&mut txn, key, val);
            Ok(())
        }
        Intent::ListMove { list_id, from, to } => {
            let (lists, max_rank) = {
                let txn = doc.transact();
                let all = read_list_claims(&list_claims, &txn);
                let mr = all.iter().map(|c| c.rank).max().unwrap_or(0);
                (resolve_lists(&all), mr)
            };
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
            *claim_counter = claim_counter.saturating_add(1);
            let rank = max_rank.saturating_add(1);
            let claim = ListClaim {
                list_id: *list_id,
                item_id: moving.item_id,
                order_key,
                value: moving.value.clone(),
                rank,
                peer: peer.0,
                counter: *claim_counter,
                deleted: false,
            };
            let key = format!(
                "{}:{}:{:016x}:{:016x}:{:016x}",
                list_id.0, moving.item_id.0, rank, peer.0, *claim_counter
            );
            let val = serde_json::to_string(&claim).map_err(|_| CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            })?;
            let mut txn = doc.transact_mut_with(txn_origin);
            list_claims.insert(&mut txn, key, val);
            Ok(())
        }
        Intent::ListSet {
            list_id,
            index,
            value,
        } => {
            let (lists, max_rank) = {
                let txn = doc.transact();
                let all = read_list_claims(&list_claims, &txn);
                let mr = all.iter().map(|c| c.rank).max().unwrap_or(0);
                (resolve_lists(&all), mr)
            };
            let items = lists.get(list_id).ok_or(CollabError::InvalidIntent {
                code: IntentErrorCode::TargetNotFound,
            })?;
            let target = items
                .get(*index as usize)
                .ok_or(CollabError::InvalidIntent {
                    code: IntentErrorCode::OutOfBounds,
                })?;
            *claim_counter = claim_counter.saturating_add(1);
            let rank = max_rank.saturating_add(1);
            let claim = ListClaim {
                list_id: *list_id,
                item_id: target.item_id,
                order_key: target.order_key.clone(),
                value: value.clone(),
                rank,
                peer: peer.0,
                counter: *claim_counter,
                deleted: false,
            };
            let key = format!(
                "{}:{}:{:016x}:{:016x}:{:016x}",
                list_id.0, target.item_id.0, rank, peer.0, *claim_counter
            );
            let val = serde_json::to_string(&claim).map_err(|_| CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            })?;
            let mut txn = doc.transact_mut_with(txn_origin);
            list_claims.insert(&mut txn, key, val);
            Ok(())
        }
        Intent::ListDelete { list_id, index } => {
            let (lists, max_rank) = {
                let txn = doc.transact();
                let all = read_list_claims(&list_claims, &txn);
                let mr = all.iter().map(|c| c.rank).max().unwrap_or(0);
                (resolve_lists(&all), mr)
            };
            let items = lists.get(list_id).ok_or(CollabError::InvalidIntent {
                code: IntentErrorCode::TargetNotFound,
            })?;
            let target = items
                .get(*index as usize)
                .ok_or(CollabError::InvalidIntent {
                    code: IntentErrorCode::OutOfBounds,
                })?;
            *claim_counter = claim_counter.saturating_add(1);
            let rank = max_rank.saturating_add(1);
            let claim = ListClaim {
                list_id: *list_id,
                item_id: target.item_id,
                order_key: target.order_key.clone(),
                value: String::new(),
                rank,
                peer: peer.0,
                counter: *claim_counter,
                deleted: true,
            };
            let key = format!(
                "{}:{}:{:016x}:{:016x}:{:016x}",
                list_id.0, target.item_id.0, rank, peer.0, *claim_counter
            );
            let val = serde_json::to_string(&claim).map_err(|_| CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            })?;
            let mut txn = doc.transact_mut_with(txn_origin);
            list_claims.insert(&mut txn, key, val);
            Ok(())
        }
        Intent::SetMetadata { key, value } => {
            let mut txn = doc.transact_mut_with(txn_origin);
            match value {
                Some(v) => {
                    doc_meta.insert(&mut txn, key.as_str(), v.as_str());
                }
                None => {
                    doc_meta.remove(&mut txn, key);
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
                apply_yrs_intent(doc, peer, claim_counter, txn_origin, item)?;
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
        let resolved = resolve_placements(&read_placements(&tree_placements, &txn));

        // Collect kinds and attrs per entity.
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

        // Group live nodes by parent and sort deterministically by (order_key, entity_id).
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

        // Resolve lists.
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

        // Collect registered text entity IDs.
        text_ids = texts_reg
            .iter(&txn)
            .filter_map(|(k, _)| Uuid::parse_str(k).ok().map(EntityId))
            .collect();

        // Project document metadata.
        for (k, v) in doc_meta.iter(&txn) {
            if let Out::Any(Any::String(s)) = v {
                sem.metadata.insert(k.to_string(), s.to_string());
            }
        }
    }

    // Project rich-text runs outside the earlier read txn (since `get_or_insert_text` borrows doc).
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
