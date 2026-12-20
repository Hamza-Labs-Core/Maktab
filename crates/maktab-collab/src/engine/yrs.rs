//! Fallback `CollabEngine` adapter backed by Yrs `=0.28.2` (`Codec::YrsV1`).
//!
//! Emulates `MovableTree` and `MovableList` via immutable placement records keyed by
//! `(entity, rank, peer, counter)` with deterministic cycle breaking (detaching the
//! lowest-ranked cycle edge), descendant hiding on parent deletion (matching Loro), and
//! sibling ordering by `(order_key, entity_id)`. Preserves delete sets (`skip_gc: true`),
//! enforces strict count and byte caps on pending updates, runs `Intent::Compound` inside
//! one single Yrs transaction, and returns `CollabError::UnsupportedCut` for shallow cuts.

use crate::engine::{
    build_visible_effects, scalar_to_utf8_offset, validate_intent_read_only, validate_local_origin,
    validate_stamp_compat, CollabEngine, EngineConfig, IntentQuery, PreparedKind,
    PreparedTransaction, Result,
};
use crate::identity::{mint_op_id, MAX_WRITER_PEER_ID};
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
    ReadTxn, StateVector, Text, Transact, TransactionMut, Update,
};

const LOCAL_ORIGIN: &[u8] = b"maktab:local";
const EXCLUDED_ORIGIN: &[u8] = b"maktab:excluded";
const REMOTE_ORIGIN: &[u8] = b"maktab:remote";

/// Hard upper bound on buffered unresolved pending updates in `YrsEngine`.
pub const MAX_YRS_PENDING_UPDATES: usize = 256;
/// Hard upper bound on total buffered bytes across pending updates in `YrsEngine` (4 MiB).
pub const MAX_YRS_PENDING_BYTES: usize = 4 * 1024 * 1024;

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

struct YrsShadow {
    claim_counter: u64,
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
    pending_raw: Vec<Vec<u8>>,
    pending_bytes: usize,
    scoped_texts: BTreeSet<EntityId>,
    // Declared BEFORE `doc` so `undo_mgr` drops while `doc` is still alive.
    undo_mgr: UndoManager<()>,
    doc: Doc,
    shadow: YrsShadow,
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
        let (shadow_doc, shadow_undo) = init_yrs_doc_and_undo(client_id);
        Ok(Self {
            doc_id: config.doc_id,
            schema: config.schema,
            epoch: config.epoch,
            peer: config.peer,
            manifest: config.manifest,
            min_op_seq: 0,
            claim_counter: 0,
            undo_tracker: ScopedUndoTracker::new(config.epoch),
            pending_raw: Vec::new(),
            pending_bytes: 0,
            scoped_texts: BTreeSet::new(),
            undo_mgr,
            doc,
            shadow: YrsShadow {
                claim_counter: 0,
                scoped_texts: BTreeSet::new(),
                undo_mgr: shadow_undo,
                doc: shadow_doc,
                dirty: false,
                staged: None,
            },
        })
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
            self.undo_mgr.expand_scope(&self.doc, &text_ref);
        }
    }

    fn ensure_shadow_text_scoped(&mut self, entity: EntityId) {
        if self.shadow.scoped_texts.insert(entity) {
            let text_ref = self
                .shadow
                .doc
                .get_or_insert_text(format!("text:{}", entity.0));
            self.shadow
                .undo_mgr
                .expand_scope(&self.shadow.doc, &text_ref);
        }
    }

    fn ensure_shadow_synced(&mut self) -> Result<()> {
        if !self.shadow.dirty {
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
        self.shadow.undo_mgr = fresh_undo;
        self.shadow.doc = fresh_doc;
        self.shadow.scoped_texts = scoped_texts;
        self.shadow.claim_counter = self.claim_counter;
        self.shadow.dirty = false;
        self.shadow.staged = None;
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
        while made_progress && !self.pending_raw.is_empty() {
            made_progress = false;
            let mut still_pending = Vec::new();
            let mut still_bytes = 0usize;
            let current_batch = core::mem::take(&mut self.pending_raw);
            for raw in current_batch {
                let Ok(update) = decode_yrs_update_v1_bounded(&raw) else {
                    continue;
                };
                let lower = update.state_vector_lower();
                let upper = update.state_vector();
                let sv_before = self.doc.transact().state_vector();
                if !sv_covers(&sv_before, &lower) {
                    // Causal prerequisite still missing; keep buffered without creating Skip holes.
                    still_bytes = still_bytes.saturating_add(raw.len());
                    still_pending.push(raw);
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
                if !sv_covers(&sv_after, &upper) {
                    still_bytes = still_bytes.saturating_add(raw.len());
                    still_pending.push(raw);
                }
            }
            self.pending_raw = still_pending;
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
        validate_local_origin(self.doc_id, self.peer, origin)?;
        validate_intent_read_only(&YrsIntentQuery { doc: &self.doc }, &intent)?;
        self.ensure_shadow_synced()?;

        let base_stamp = self.stamp();
        let base_sv = self.doc.transact().state_vector();
        let client_id = peer_to_client_id(self.peer)?;

        for target in collect_text_targets(&intent) {
            self.ensure_shadow_text_scoped(target);
        }

        let txn_origin = if origin.source.is_undoable() {
            let (account_reset, new_group) = self.undo_tracker.preview_local_edit(origin);
            if account_reset {
                self.shadow.undo_mgr.clear_all();
            }
            if new_group {
                self.shadow.undo_mgr.reset();
            }
            LOCAL_ORIGIN
        } else {
            self.shadow.undo_mgr.reset();
            EXCLUDED_ORIGIN
        };

        if let Err(err) = apply_yrs_intent_atomic(
            &self.shadow.doc,
            self.peer,
            &mut self.shadow.claim_counter,
            txn_origin,
            &intent,
        ) {
            self.shadow.dirty = true;
            self.shadow.staged = None;
            return Err(err);
        }

        let (raw, post_engine_clock) = {
            let shadow_txn = self.shadow.doc.transact();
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
        self.shadow.dirty = true;
        self.shadow.staged = Some(prepared.clone());
        Ok(prepared)
    }

    fn prepare_undo(&mut self, origin: LocalOrigin) -> Result<PreparedTransaction> {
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

        if let Some(ref staged) = self.shadow.staged {
            if staged.kind == PreparedKind::Undo && self.matches_live_base(&staged.batch.base)? {
                let mut reused = staged.clone();
                reused.origin = origin;
                return Ok(reused);
            }
        }

        self.ensure_shadow_synced()?;
        let base_stamp = self.stamp();
        let base_sv = self.doc.transact().state_vector();
        let client_id = peer_to_client_id(self.peer)?;

        if !self.shadow.undo_mgr.undo_blocking() {
            return Err(CollabError::BlockedUndo {
                reason: UndoBlockReason::EmptyStack,
            });
        }
        let (raw, post_engine_clock) = {
            let shadow_txn = self.shadow.doc.transact();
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
        self.shadow.dirty = true;
        self.shadow.staged = Some(prepared.clone());
        Ok(prepared)
    }

    fn prepare_redo(&mut self, origin: LocalOrigin) -> Result<PreparedTransaction> {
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

        if let Some(ref staged) = self.shadow.staged {
            if staged.kind == PreparedKind::Redo && self.matches_live_base(&staged.batch.base)? {
                let mut reused = staged.clone();
                reused.origin = origin;
                return Ok(reused);
            }
        }

        self.ensure_shadow_synced()?;
        let base_stamp = self.stamp();
        let base_sv = self.doc.transact().state_vector();
        let client_id = peer_to_client_id(self.peer)?;

        if !self.shadow.undo_mgr.redo_blocking() {
            return Err(CollabError::BlockedUndo {
                reason: UndoBlockReason::EmptyStack,
            });
        }
        let (raw, post_engine_clock) = {
            let shadow_txn = self.shadow.doc.transact();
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
        self.shadow.dirty = true;
        self.shadow.staged = Some(prepared.clone());
        Ok(prepared)
    }

    fn abort_prepared(&mut self) {
        self.shadow.dirty = true;
    }

    fn commit_prepared(&mut self, prepared: PreparedTransaction) -> Result<Batch> {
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
        let matches_staged = self.shadow.staged.as_ref().is_some_and(|s| {
            s.kind == prepared.kind
                && s.post_engine_clock == prepared.post_engine_clock
                && s.batch.base == prepared.batch.base
                && s.batch.raw == prepared.batch.raw
        });

        match prepared.kind {
            PreparedKind::Transact => {
                let intent = prepared.batch.intent.clone();
                // Validate completely BEFORE opening any Yrs TransactionMut or touching undo state.
                validate_intent_read_only(&YrsIntentQuery { doc: &self.doc }, &intent)?;

                for target in collect_text_targets(&intent) {
                    self.ensure_text_scoped(target);
                }

                let txn_origin = if origin.source.is_undoable() {
                    let (account_reset, new_group) = self.undo_tracker.preview_local_edit(origin);
                    if account_reset {
                        self.undo_mgr.clear_all();
                    }
                    if new_group {
                        self.undo_mgr.reset();
                    }
                    LOCAL_ORIGIN
                } else {
                    self.undo_mgr.reset();
                    EXCLUDED_ORIGIN
                };

                apply_yrs_intent_atomic(
                    &self.doc,
                    self.peer,
                    &mut self.claim_counter,
                    txn_origin,
                    &intent,
                )?;

                let (actual_raw, actual_clock) = {
                    let txn = self.doc.transact();
                    let raw = txn.encode_diff_v1(&expected_sv);
                    let clock = u64::from(txn.state_vector().get(&client_id));
                    (raw, clock)
                };
                let actual_upd =
                    Update::decode_v1(&actual_raw).map_err(|_| CollabError::CorruptInput {
                        code: CorruptInputCode::InvalidUpdateBytes,
                    })?;
                if actual_clock != prepared.post_engine_clock
                    || actual_upd.state_vector() != prepared_upd.state_vector()
                    || actual_raw.len() != prepared.batch.raw.len()
                {
                    return Err(CollabError::MissingBase);
                }

                if origin.source.is_undoable() {
                    let _ = self.undo_tracker.record_local_edit(origin, &intent);
                } else {
                    self.undo_tracker.break_capture();
                }
                self.min_op_seq = self.next_op_seq(actual_clock);
                self.shadow.staged = None;
                self.shadow.dirty = !matches_staged;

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
            }
            PreparedKind::Undo => {
                let current_doc = self.project()?;
                self.undo_tracker
                    .validate_undo(origin, self.epoch, &current_doc)?;
                if !self.undo_mgr.undo_blocking() {
                    return Err(CollabError::BlockedUndo {
                        reason: UndoBlockReason::EmptyStack,
                    });
                }
                let (actual_raw, actual_clock) = {
                    let txn = self.doc.transact();
                    let raw = txn.encode_diff_v1(&expected_sv);
                    let clock = u64::from(txn.state_vector().get(&client_id));
                    (raw, clock)
                };
                let actual_upd =
                    Update::decode_v1(&actual_raw).map_err(|_| CollabError::CorruptInput {
                        code: CorruptInputCode::InvalidUpdateBytes,
                    })?;
                if actual_clock != prepared.post_engine_clock
                    || actual_upd.state_vector() != prepared_upd.state_vector()
                    || actual_raw.len() != prepared.batch.raw.len()
                {
                    return Err(CollabError::MissingBase);
                }
                let _ = self.undo_tracker.on_undo_committed();
                self.min_op_seq = self.next_op_seq(actual_clock);
                self.shadow.staged = None;
                self.shadow.dirty = !matches_staged;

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
            }
            PreparedKind::Redo => {
                self.undo_tracker.validate_redo(origin, self.epoch)?;
                if !self.undo_mgr.redo_blocking() {
                    return Err(CollabError::BlockedUndo {
                        reason: UndoBlockReason::EmptyStack,
                    });
                }
                let (actual_raw, actual_clock) = {
                    let txn = self.doc.transact();
                    let raw = txn.encode_diff_v1(&expected_sv);
                    let clock = u64::from(txn.state_vector().get(&client_id));
                    (raw, clock)
                };
                let actual_upd =
                    Update::decode_v1(&actual_raw).map_err(|_| CollabError::CorruptInput {
                        code: CorruptInputCode::InvalidUpdateBytes,
                    })?;
                if actual_clock != prepared.post_engine_clock
                    || actual_upd.state_vector() != prepared_upd.state_vector()
                    || actual_raw.len() != prepared.batch.raw.len()
                {
                    return Err(CollabError::MissingBase);
                }
                let _ = self.undo_tracker.on_redo_committed();
                self.min_op_seq = self.next_op_seq(actual_clock);
                self.shadow.staged = None;
                self.shadow.dirty = !matches_staged;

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
            }
        }

        Ok(prepared.batch)
    }

    fn transact(&mut self, origin: LocalOrigin, intent: Intent) -> Result<Batch> {
        let prepared = self.prepare_transact(origin, intent)?;
        self.commit_prepared(prepared)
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

        let update = decode_yrs_update_v1_bounded(raw)?;
        let upper = update.state_vector();
        let lower = update.state_vector_lower();

        let sv_before = self.doc.transact().state_vector();
        let missing_dep = !sv_covers(&sv_before, &lower);
        let already_buffered = self.pending_raw.iter().any(|p| p == raw);

        // Decide pending count and byte caps COMPLETELY BEFORE mutating live `self.doc`.
        let would_exceed_cap = !already_buffered
            && (self.pending_raw.len() >= MAX_YRS_PENDING_UPDATES
                || self.pending_bytes.saturating_add(raw.len()) > MAX_YRS_PENDING_BYTES);
        if would_exceed_cap {
            if missing_dep {
                return Err(CollabError::BudgetExceeded);
            }
            if !sv_covers(&sv_before, &upper) {
                let probe = clone_yrs_doc(&self.doc, self.peer)?;
                let probe_upd = decode_yrs_update_v1_bounded(raw)?;
                probe
                    .transact_mut_with(REMOTE_ORIGIN)
                    .apply_update(probe_upd)
                    .map_err(|_| CollabError::CorruptInput {
                        code: CorruptInputCode::InvalidUpdateBytes,
                    })?;
                if !sv_covers(&probe.transact().state_vector(), &upper) {
                    return Err(CollabError::BudgetExceeded);
                }
            }
        }

        let before_doc = self.project()?;
        if missing_dep {
            // Buffer out-of-order updates without calling `apply_update` so Yrs never
            // creates `Block::Skip` holes or prematurely advances `state_vector()`.
            if !already_buffered {
                self.pending_bytes = self.pending_bytes.saturating_add(raw.len());
                self.pending_raw.push(raw.to_vec());
            }
        } else {
            self.doc
                .transact_mut_with(REMOTE_ORIGIN)
                .apply_update(update)
                .map_err(|_| CollabError::CorruptInput {
                    code: CorruptInputCode::InvalidUpdateBytes,
                })?;

            let sv_mid = self.doc.transact().state_vector();
            if !sv_covers(&sv_mid, &upper) && !already_buffered {
                self.pending_bytes = self.pending_bytes.saturating_add(raw.len());
                self.pending_raw.push(raw.to_vec());
            }
            self.replay_pending();
        }

        // Scope any newly discovered remote text containers so future local edits are undoable.
        let texts_reg = self.doc.get_or_insert_map("texts_registry");
        let text_ids: Vec<EntityId> = {
            let txn = self.doc.transact();
            texts_reg
                .iter(&txn)
                .filter_map(|(k, _)| Uuid::parse_str(k).ok().map(EntityId))
                .collect()
        };
        for id in &text_ids {
            self.ensure_text_scoped(*id);
        }

        self.undo_tracker.break_capture();
        self.undo_mgr.reset();

        // Keep lockstep shadow synced on import without cloning the whole doc.
        self.shadow.staged = None;
        if !missing_dep && !self.shadow.dirty {
            let shadow_applied = decode_yrs_update_v1_bounded(raw).ok().is_some_and(|upd| {
                self.shadow
                    .doc
                    .transact_mut_with(REMOTE_ORIGIN)
                    .apply_update(upd)
                    .is_ok()
            });
            if shadow_applied {
                // If pending replay resolved earlier updates, replay them on shadow too.
                if self.shadow.doc.transact().state_vector() != self.doc.transact().state_vector() {
                    let shadow_sv = self.shadow.doc.transact().state_vector();
                    let diff = self.doc.transact().encode_diff_v1(&shadow_sv);
                    if let Ok(upd) = Update::decode_v1(&diff) {
                        let _ = self
                            .shadow
                            .doc
                            .transact_mut_with(REMOTE_ORIGIN)
                            .apply_update(upd);
                    }
                }
                for id in &text_ids {
                    self.ensure_shadow_text_scoped(*id);
                }
                self.shadow.undo_mgr.reset();
            } else {
                self.shadow.dirty = true;
            }
        }

        let sv_after = self.doc.transact().state_vector();
        let after_doc = self.project()?;
        let changed = after_doc.dirty_entities(&before_doc);
        let mut effects = build_visible_effects(&before_doc, &after_doc, &changed);

        // Resolve shadowed writes directly from the decoded update's touched containers (no fallback).
        if sv_after != sv_before {
            for shadowed in probe_yrs_shadowed_writes(raw, &after_doc, &changed) {
                effects.push(shadowed);
            }
        }

        let pending = !self.pending_raw.is_empty() || self.doc.transact().has_missing_updates();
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
        let since_sv = decode_yrs_state_vector_v1_bounded(&since.vector)
            .map_err(|_| CollabError::MissingBase)?;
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
                    if restored_pending.len() >= MAX_YRS_PENDING_UPDATES
                        || restored_bytes.saturating_add(raw.len()) > MAX_YRS_PENDING_BYTES
                    {
                        return Err(CollabError::BudgetExceeded);
                    }
                    restored_bytes = restored_bytes.saturating_add(raw.len());
                    restored_pending.push(raw);
                }
            }
        }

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
            fresh_undo.expand_scope(&fresh_doc, &text_ref);
            scoped_texts.insert(id);
        }

        let restored_clock = u64::from(fresh_doc.transact().state_vector().get(&client_id));
        let restored_claim_counter = {
            let tp = fresh_doc.get_or_insert_map("tree_placements");
            let lc = fresh_doc.get_or_insert_map("list_claims");
            let txn = fresh_doc.transact();
            let max_tree = read_placements(&tp, &txn)
                .into_iter()
                .filter(|r| r.peer == self.peer.0)
                .map(|r| r.counter)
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
        let (shadow_doc, mut shadow_undo) = init_yrs_doc_and_undo(client_id);
        let shadow_snap = fresh_doc
            .transact()
            .encode_state_as_update_v1(&StateVector::default());
        let shadow_upd =
            Update::decode_v1(&shadow_snap).map_err(|_| CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            })?;
        shadow_doc
            .transact_mut_with(REMOTE_ORIGIN)
            .apply_update(shadow_upd)
            .map_err(|_| CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            })?;
        for &id in &scoped_texts {
            let text_ref = shadow_doc.get_or_insert_text(format!("text:{}", id.0));
            shadow_undo.expand_scope(&shadow_doc, &text_ref);
        }

        self.undo_mgr = fresh_undo;
        self.doc = fresh_doc;
        self.scoped_texts = scoped_texts.clone();
        self.pending_raw = restored_pending;
        self.pending_bytes = restored_bytes;
        self.claim_counter = self.claim_counter.max(restored_claim_counter);
        self.min_op_seq = self.min_op_seq.max(restored_clock);
        self.shadow = YrsShadow {
            claim_counter: self.claim_counter,
            scoped_texts,
            undo_mgr: shadow_undo,
            doc: shadow_doc,
            dirty: false,
            staged: None,
        };
        self.undo_tracker.reset_for_epoch(self.epoch);
        self.manifest = cp.manifest;
        Ok(())
    }

    fn project(&self) -> Result<SemanticDoc> {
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
}

impl IntentQuery for YrsIntentQuery<'_> {
    fn load_live_nodes(&self) -> BTreeMap<EntityId, Option<EntityId>> {
        let tree_placements = self.doc.get_or_insert_map("tree_placements");
        let txn = self.doc.transact();
        let all = read_placements(&tree_placements, &txn);
        resolve_placements(&all)
            .into_iter()
            .map(|(id, rec)| (id, rec.parent))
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
        let list_claims = self.doc.get_or_insert_map("list_claims");
        let txn = self.doc.transact();
        let claims = read_list_claims(&list_claims, &txn);
        resolve_lists(&claims).get(&list_id).map_or(0, Vec::len)
    }
}

const MAX_YRS_ANY_DEPTH: usize = 32;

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

    fn skip_var_bytes(&mut self) -> Result<()> {
        let len = usize::try_from(self.read_varuint()?).map_err(|_| CollabError::CorruptInput {
            code: CorruptInputCode::InvalidUpdateBytes,
        })?;
        self.skip(len)
    }

    fn skip_id(&mut self) -> Result<()> {
        let _client = self.read_varuint()?;
        let _clock = self.read_varuint()?;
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

/// Structurally pre-validate a Yrs v1 update so malformed varuint counts can never trigger
/// unbounded `with_capacity` allocations inside `yrs::Update::decode_v1`.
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
    let num_clients =
        usize::try_from(cur.read_varuint()?).map_err(|_| CollabError::CorruptInput {
            code: CorruptInputCode::InvalidUpdateBytes,
        })?;
    // Each client section requires at least `num_blocks`, `client_id`, `clock` (3 bytes).
    if num_clients > cur.remaining() / 3 {
        return Err(CollabError::CorruptInput {
            code: CorruptInputCode::InvalidUpdateBytes,
        });
    }
    for _ in 0..num_clients {
        let num_blocks =
            usize::try_from(cur.read_varuint()?).map_err(|_| CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            })?;
        let _client = cur.read_varuint()?;
        let _clock = cur.read_varuint()?;
        if num_blocks > cur.remaining() {
            return Err(CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            });
        }
        for _ in 0..num_blocks {
            let info = cur.read_u8()?;
            let tag = info & 0b0001_1111;
            match tag {
                // GC (0) or Skip (10) block.
                0 | 10 => {
                    let _len = cur.read_varuint()?;
                }
                // Item block (1..=9).
                1..=9 => {
                    let has_origin = (info & 0b1000_0000) != 0;
                    let has_right_origin = (info & 0b0100_0000) != 0;
                    if has_origin {
                        cur.skip_id()?;
                    }
                    if has_right_origin {
                        cur.skip_id()?;
                    }
                    if !has_origin && !has_right_origin {
                        match cur.read_varuint()? {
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
                        1 => {
                            let _len = cur.read_varuint()?;
                        }
                        2 => {
                            let n = usize::try_from(cur.read_varuint()?).map_err(|_| {
                                CollabError::CorruptInput {
                                    code: CorruptInputCode::InvalidUpdateBytes,
                                }
                            })?;
                            if n > cur.remaining() {
                                return Err(CollabError::CorruptInput {
                                    code: CorruptInputCode::InvalidUpdateBytes,
                                });
                            }
                            for _ in 0..n {
                                cur.skip_var_bytes()?;
                            }
                        }
                        3..=5 => cur.skip_var_bytes()?,
                        6 => {
                            cur.skip_var_bytes()?;
                            cur.skip_var_bytes()?;
                        }
                        7 => {
                            let type_ref = cur.read_varuint()?;
                            if type_ref == 3 || type_ref == 5 {
                                cur.skip_var_bytes()?;
                            }
                        }
                        8 => {
                            let n = usize::try_from(cur.read_varuint()?).map_err(|_| {
                                CollabError::CorruptInput {
                                    code: CorruptInputCode::InvalidUpdateBytes,
                                }
                            })?;
                            if n > cur.remaining() {
                                return Err(CollabError::CorruptInput {
                                    code: CorruptInputCode::InvalidUpdateBytes,
                                });
                            }
                            for _ in 0..n {
                                cur.skip_any(0)?;
                            }
                        }
                        9 => {
                            cur.skip_var_bytes()?;
                            cur.skip_any(0)?;
                        }
                        _ => unreachable!(),
                    }
                }
                _ => {
                    return Err(CollabError::CorruptInput {
                        code: CorruptInputCode::InvalidUpdateBytes,
                    });
                }
            }
        }
    }

    // Optional DeleteSet section.
    if cur.remaining() > 0 {
        let num_ds_clients =
            usize::try_from(cur.read_varuint()?).map_err(|_| CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            })?;
        if num_ds_clients > cur.remaining() / 2 {
            return Err(CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            });
        }
        for _ in 0..num_ds_clients {
            let _client = cur.read_varuint()?;
            let num_ranges =
                usize::try_from(cur.read_varuint()?).map_err(|_| CollabError::CorruptInput {
                    code: CorruptInputCode::InvalidUpdateBytes,
                })?;
            if num_ranges > cur.remaining() / 2 {
                return Err(CollabError::CorruptInput {
                    code: CorruptInputCode::InvalidUpdateBytes,
                });
            }
            for _ in 0..num_ranges {
                let _clock = cur.read_varuint()?;
                let _len = cur.read_varuint()?;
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
        let num_clients =
            usize::try_from(cur.read_varuint()?).map_err(|_| CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            })?;
        if num_clients > cur.remaining() / 2 {
            return Err(CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            });
        }
        for _ in 0..num_clients {
            let _client = cur.read_varuint()?;
            let _clock = cur.read_varuint()?;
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

    // 2. Track explicitly deleted nodes and hide their entire descendant subtrees (matching Loro).
    let mut deleted_ids: BTreeSet<EntityId> = winners
        .iter()
        .filter_map(|(id, rec)| rec.deleted.then_some(*id))
        .collect();
    winners.retain(|_, rec| !rec.deleted);

    loop {
        let hidden: Vec<EntityId> = winners
            .iter()
            .filter_map(|(id, rec)| {
                rec.parent
                    .and_then(|p| deleted_ids.contains(&p).then_some(*id))
            })
            .collect();
        if hidden.is_empty() {
            break;
        }
        for id in hidden {
            winners.remove(&id);
            deleted_ids.insert(id);
        }
    }

    // 3. Break containment cycles deterministically by detaching the lowest-ranked cycle edge.
    loop {
        let mut cycle_edge: Option<EntityId> = None;
        let ids: Vec<EntityId> = winners.keys().copied().collect();
        for start in ids {
            let mut path: Vec<EntityId> = Vec::new();
            let mut cur = Some(start);
            while let Some(node) = cur {
                if let Some(pos) = path.iter().position(|&x| x == node) {
                    let cycle_nodes = &path[pos..];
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

    // 4. Detach any orphan whose parent was never created (not deleted).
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
            let all = read_placements(roots.tree_placements, txn);
            let max_rank = all.iter().map(|r| r.rank).max().unwrap_or(0);
            let live = resolve_placements(&all);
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
            let all = read_placements(roots.tree_placements, txn);
            let max_rank = all.iter().map(|r| r.rank).max().unwrap_or(0);
            let live = resolve_placements(&all);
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
            roots.tree_placements.insert(txn, key, val);
            Ok(())
        }
        Intent::DeleteNode { id } => {
            let all = read_placements(roots.tree_placements, txn);
            let max_rank = all.iter().map(|r| r.rank).max().unwrap_or(0);
            let live = resolve_placements(&all);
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
            roots.tree_placements.insert(txn, key, val);
            Ok(())
        }
        Intent::SetAttr { id, key, value } => {
            let live = resolve_placements(&read_placements(roots.tree_placements, txn));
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
        let resolved = resolve_placements(&read_placements(&tree_placements, &txn));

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

/// Resolve shadowed writes directly by applying `raw` into a disposable empty probe doc and
/// inspecting the exact entities/keys touched by that update (no arbitrary fallback).
fn probe_yrs_shadowed_writes(
    raw: &[u8],
    after_doc: &SemanticDoc,
    changed: &[EntityId],
) -> Vec<Effect> {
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

    let txn = probe.transact();
    let mut seen: BTreeSet<(EntityId, EffectKind, Option<String>)> = BTreeSet::new();

    // 1. Exact node attribute writes (`attr:<uuid>:<key>`).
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
        let current = after_doc
            .nodes
            .get(&entity)
            .and_then(|n| n.attrs.get(attr_key))
            .cloned();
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

    // 2. Shadowed placement claims.
    for rec in read_placements(&tree_placements, &txn) {
        if !changed.contains(&rec.entity) && seen.insert((rec.entity, EffectKind::NodeMove, None)) {
            out.push(Effect {
                entity: rec.entity,
                kind: EffectKind::NodeMove,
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
