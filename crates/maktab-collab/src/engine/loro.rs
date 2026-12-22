//! Primary `CollabEngine` adapter backed by Loro `=1.21.1` (`Codec::LoroV1`).

use crate::engine::{
    validate_intent_read_only, validate_local_origin, validate_stamp_compat, CollabEngine,
    EngineConfig, IntentQuery, PreparedKind, PreparedTransaction, Result, TextCharIdentity,
};
use crate::identity::mint_op_id;
use crate::semantic::{coalesce_runs, RichTextRun, SemanticDoc, SemanticListItem, SemanticNode};
use crate::undo::{ScopedUndoTracker, MAX_UNDO_STEPS};
use loro::event::Diff;
use loro::{
    CommitOptions, ContainerID, ContainerTrait, ExpandType, ExportMode, Frontiers, ImportStatus,
    LoroDoc, LoroTree, LoroValue, StyleConfig, StyleConfigMap, TextDelta, TreeExternalDiff, TreeID,
    TreeParentId, UndoManager, ValueOrContainer, VersionVector,
};
use maktab_protocol::collab::{
    Applied, Batch, Checkpoint, Codec, CollabError, CorruptInputCode, Cut, Digest, Effect,
    EffectKind, EffectSet, EntityId, Intent, IntentErrorCode, LocalOrigin, PeerId, Stamp,
    UndoBlockReason, MAX_UPDATE_FRAME_BYTES,
};
use maktab_protocol::DocumentId;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

const EXCLUDED_ORIGIN_PREFIX: &str = "maktab:excluded:";
const LOCAL_ORIGIN_PREFIX: &str = "maktab:local:";

/// Hard upper bound on buffered unresolved pending updates in `LoroEngine`.
pub const MAX_LORO_PENDING_UPDATES: usize = 256;
/// Hard upper bound on total buffered bytes across pending updates in `LoroEngine` (4 MiB).
pub const MAX_LORO_PENDING_BYTES: usize = 4 * 1024 * 1024;

/// Imports after which a change still waiting makes [`CollabEngine::take_resync_request`]
/// true: its past may never come by itself (for example when it builds on a change this engine
/// had to turn away), so the host fetches what it misses. The change keeps waiting.
pub const MAX_LORO_PENDING_AGE_IMPORTS: u64 = 1024;

#[derive(Clone)]
struct PendingFrame {
    spans: Vec<(u64, i32, i32)>,
    bytes: usize,
    /// `import_seq` when the frame started waiting.
    buffered_at: u64,
    /// The host was already asked to resync for it.
    reported: bool,
}

/// Disposable staging shadow for `prepare_transact` (no undo manager; aborting a failed
/// transaction write marks ONLY this shadow dirty without disturbing committed undo history).
struct LoroTxShadow {
    doc: LoroDoc,
    dirty: bool,
    staged: Option<PreparedTransaction>,
}

/// Committed-history shadow for `prepare_undo` / `prepare_redo`. Never mutated by
/// `prepare_transact`, so an aborted transact write leaves committed undo stacks intact.
struct LoroUndoShadow {
    undo_mgr: UndoManager,
    doc: LoroDoc,
    dirty: bool,
    staged: Option<PreparedTransaction>,
}

/// Primary collaboration engine backed by Loro `=1.21.1`.
pub struct LoroEngine {
    doc_id: DocumentId,
    schema: u16,
    epoch: u32,
    peer: PeerId,
    manifest: Digest,
    min_op_seq: u64,
    pending_frames: Vec<PendingFrame>,
    pending_bytes: usize,
    /// Waiting changes dropped while restoring, and whether the host still has to be told.
    dropped_waiting: u64,
    resync_needed: bool,
    /// Imports so far (see [`MAX_LORO_PENDING_AGE_IMPORTS`]).
    import_seq: u64,
    tid_to_entity: BTreeMap<TreeID, EntityId>,
    undo_tracker: ScopedUndoTracker,
    doc: LoroDoc,
    tx_shadow: LoroTxShadow,
    undo_shadow: LoroUndoShadow,
    last_prepared: Option<PreparedKind>,
    poisoned: bool,
}

impl LoroEngine {
    pub fn new(config: EngineConfig) -> Result<Self> {
        if config.codec != Codec::LoroV1 {
            return Err(CollabError::WrongCodec {
                expected: Codec::LoroV1,
                actual: config.codec,
            });
        }
        if !config.peer.is_valid() {
            return Err(CollabError::ReusedPeer { peer: config.peer });
        }
        let doc = init_loro_doc(config.peer)?;
        let tx_shadow_doc = init_loro_doc(config.peer)?;
        let undo_shadow_doc = init_loro_doc(config.peer)?;
        let undo_shadow_mgr = init_undo_manager(&undo_shadow_doc);
        Ok(Self {
            doc_id: config.doc_id,
            schema: config.schema,
            epoch: config.epoch,
            peer: config.peer,
            manifest: config.manifest,
            min_op_seq: 0,
            pending_frames: Vec::new(),
            pending_bytes: 0,
            dropped_waiting: 0,
            resync_needed: false,
            import_seq: 0,
            tid_to_entity: BTreeMap::new(),
            undo_tracker: ScopedUndoTracker::new(config.epoch),
            doc,
            tx_shadow: LoroTxShadow {
                doc: tx_shadow_doc,
                dirty: false,
                staged: None,
            },
            undo_shadow: LoroUndoShadow {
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

    pub fn manifest_digest(&self) -> Digest {
        self.manifest
    }

    fn has_pending_updates(&self) -> bool {
        !self.pending_frames.is_empty()
    }

    fn pending_count_metric(&self) -> u64 {
        self.pending_frames.len() as u64
    }

    fn next_op_seq(&self, post_engine_clock: u64) -> u64 {
        post_engine_clock.max(self.min_op_seq.saturating_add(1))
    }

    fn ensure_tx_shadow_synced(&mut self) -> Result<()> {
        if !self.tx_shadow.dirty {
            return Ok(());
        }
        let fresh = fork_loro_doc(&self.doc, self.peer)?;
        self.tx_shadow.doc = fresh;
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
        let fresh = fork_loro_doc(&self.doc, self.peer)?;
        let fresh_undo = init_undo_manager(&fresh);
        self.undo_shadow.doc = fresh;
        self.undo_shadow.undo_mgr = fresh_undo;
        self.undo_shadow.dirty = false;
        self.undo_shadow.staged = None;
        self.undo_tracker.reset_for_epoch(self.epoch);
        Ok(())
    }

    fn matches_live_base(&self, base: &Stamp) -> Result<bool> {
        validate_stamp_compat(Codec::LoroV1, self.schema, self.epoch, base)?;
        let expected_vv =
            VersionVector::decode(&base.vector).map_err(|_| CollabError::MissingBase)?;
        Ok(self.doc.oplog_vv() == expected_vv)
    }
}

struct LoroIntentQuery<'a> {
    doc: &'a LoroDoc,
}

impl IntentQuery for LoroIntentQuery<'_> {
    fn load_live_nodes(&self) -> BTreeMap<EntityId, Option<EntityId>> {
        let tree = self.doc.get_tree("nodes");
        let mut tid_to_entity: BTreeMap<TreeID, EntityId> = BTreeMap::new();
        let mut live = LivenessMemo::default();
        for tid in tree.nodes() {
            if !live.after(&tree, tid) {
                continue;
            }
            if let Ok(meta) = tree.get_meta(tid) {
                if let Some(ValueOrContainer::Value(LoroValue::String(s))) = meta.get("entity_id") {
                    if let Ok(uuid) = Uuid::parse_str(s.as_ref()) {
                        tid_to_entity.insert(tid, EntityId(uuid));
                    }
                }
            }
        }
        let mut live = BTreeMap::new();
        for (&tid, &entity) in &tid_to_entity {
            let parent = match tree.parent(tid) {
                Some(TreeParentId::Node(pid)) => tid_to_entity.get(&pid).copied(),
                _ => None,
            };
            live.insert(entity, parent);
        }
        live
    }

    fn text_unicode_len(&self, target: EntityId) -> usize {
        self.doc
            .get_text(format!("text:{}", target.0))
            .len_unicode()
    }

    fn list_len(&self, list_id: EntityId) -> usize {
        self.doc
            .get_movable_list(format!("list:{}", list_id.0))
            .len()
    }
}

fn default_text_styles() -> StyleConfigMap {
    let mut styles = StyleConfigMap::default_rich_text_config();
    for key in [
        "font", "size", "bold", "italic", "lang", "bidi", "rtl", "cs", "csFont", "szCs", "bCs",
        "iCs", "style",
    ] {
        styles.insert(
            key.into(),
            StyleConfig {
                expand: ExpandType::After,
            },
        );
    }
    // Links and revision spans must not accidentally expand at boundaries.
    for key in ["link", "revision"] {
        styles.insert(
            key.into(),
            StyleConfig {
                expand: ExpandType::None,
            },
        );
    }
    styles
}

fn init_loro_doc(peer: PeerId) -> Result<LoroDoc> {
    let doc = LoroDoc::new();
    doc.set_peer_id(peer.0)
        .map_err(|_| CollabError::ReusedPeer { peer })?;
    doc.config_text_style(default_text_styles());
    doc.get_tree("nodes").enable_fractional_index(0);
    Ok(doc)
}

fn fork_loro_doc(doc: &LoroDoc, peer: PeerId) -> Result<LoroDoc> {
    let fresh = doc.fork();
    fresh
        .set_peer_id(peer.0)
        .map_err(|_| CollabError::ReusedPeer { peer })?;
    fresh.config_text_style(default_text_styles());
    fresh.get_tree("nodes").enable_fractional_index(0);
    Ok(fresh)
}

/// Bring `shadow` up to the changes `live` has applied. Changes `live` still holds back stay
/// out of it: Loro refuses local edits in a document whose waiting changes name later edits
/// of the same writer, so a hostile waiting change could otherwise block all typing.
/// Returns whether both now hold the same changes.
fn catch_up(shadow: &LoroDoc, live: &LoroDoc) -> bool {
    let have = shadow.oplog_vv();
    if have == live.oplog_vv() {
        return true;
    }
    live.export(ExportMode::updates(&have))
        .is_ok_and(|missing| {
            shadow
                .import_with(&missing, "maktab:excluded:remote")
                .is_ok()
        })
        && shadow.oplog_vv() == live.oplog_vv()
}

fn init_undo_manager(doc: &LoroDoc) -> UndoManager {
    let mut mgr = UndoManager::new(doc);
    // Disable time-based merging and use explicit `group_start()` / `group_end()` keyed by
    // `LocalOrigin::action_group` so distinct groups never merge regardless of wall-clock speed.
    mgr.set_merge_interval(0);
    mgr.set_max_undo_steps(MAX_UNDO_STEPS);
    mgr.add_exclude_origin_prefix(EXCLUDED_ORIGIN_PREFIX);
    mgr
}

fn extract_pending_spans(status: &ImportStatus) -> Vec<(u64, i32, i32)> {
    let Some(ref pending) = status.pending else {
        return Vec::new();
    };
    let mut spans: Vec<(u64, i32, i32)> = pending
        .iter()
        .filter(|(_, &(start, end))| end > start)
        .map(|(&peer, &(start, end))| (peer, start, end))
        .collect();
    spans.sort_unstable();
    spans
}

fn prune_resolved_pending(
    frames: &mut Vec<PendingFrame>,
    total_bytes: &mut usize,
    vv: &VersionVector,
) {
    let mut new_bytes = 0usize;
    frames.retain_mut(|frame| {
        frame
            .spans
            .retain(|&(peer, _start, end)| vv.get(&peer).copied().unwrap_or(0) < end);
        if frame.spans.is_empty() {
            false
        } else {
            new_bytes = new_bytes.saturating_add(frame.bytes);
            true
        }
    });
    *total_bytes = new_bytes;
}

/// Canonical deterministic encoder for a Loro `VersionVector`: inserts entries in sorted
/// ascending `peer` order into a fresh `VersionVector` so `Stamp::vector` byte equality never
/// depends on `FxHashMap` growth/insertion history across live vs restored documents.
fn encode_loro_vv_canonical(vv: &VersionVector) -> Vec<u8> {
    let mut entries: Vec<(u64, i32)> = vv
        .iter()
        .filter(|(_, &ctr)| ctr > 0)
        .map(|(&peer, &ctr)| (peer, ctr))
        .collect();
    entries.sort_unstable_by_key(|&(peer, _)| peer);
    let mut canonical = VersionVector::new();
    for (peer, ctr) in entries {
        canonical.insert(peer, ctr);
    }
    canonical.encode()
}

fn peer_clock_from_vv(vv: &VersionVector, peer: PeerId) -> u64 {
    vv.get(&peer.0).copied().unwrap_or(0).max(0) as u64
}

impl CollabEngine for LoroEngine {
    fn is_poisoned(&self) -> bool {
        self.poisoned
    }

    fn dropped_waiting_changes(&self) -> u64 {
        self.dropped_waiting
    }

    fn take_resync_request(&mut self) -> bool {
        core::mem::take(&mut self.resync_needed)
    }

    fn stamp(&self) -> Stamp {
        Stamp {
            codec: Codec::LoroV1,
            schema: self.schema,
            epoch: self.epoch,
            vector: encode_loro_vv_canonical(&self.doc.oplog_vv()),
            frontier: self.doc.oplog_frontiers().encode(),
        }
    }

    fn prepare_transact(
        &mut self,
        origin: LocalOrigin,
        intent: Intent,
    ) -> Result<PreparedTransaction> {
        self.check_not_poisoned()?;
        validate_local_origin(self.doc_id, self.peer, origin)?;
        validate_intent_read_only(&LoroIntentQuery { doc: &self.doc }, &intent)?;
        self.ensure_tx_shadow_synced()?;

        let base_stamp = self.stamp();
        let base_vv = self.doc.oplog_vv();

        let origin_tag = if origin.source.is_undoable() {
            format!("{LOCAL_ORIGIN_PREFIX}{}", origin.action_group)
        } else {
            format!(
                "{EXCLUDED_ORIGIN_PREFIX}{}:{}",
                origin.source.as_str(),
                origin.action_group
            )
        };

        if let Err(err) = apply_intent(&self.tx_shadow.doc, &intent) {
            self.tx_shadow.dirty = true;
            self.tx_shadow.staged = None;
            return Err(err);
        }
        self.tx_shadow
            .doc
            .commit_with(CommitOptions::new().origin(&origin_tag));

        let raw = self
            .tx_shadow
            .doc
            .export(ExportMode::updates(&base_vv))
            .map_err(|_| CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            })?;
        // Peers and our own journal replay refuse larger frames, so never journal one.
        if raw.len() > MAX_UPDATE_FRAME_BYTES {
            self.tx_shadow.dirty = true;
            self.tx_shadow.staged = None;
            return Err(CollabError::BudgetExceeded);
        }
        let post_engine_clock = peer_clock_from_vv(&self.tx_shadow.doc.oplog_vv(), self.peer);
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
                codec = Codec::LoroV1.as_str(),
                schema = u64::from(self.schema),
                epoch = u64::from(self.epoch),
                pending_count = self.pending_count_metric(),
                changed_parts = 0u64,
                outcome = "rejected",
                reason = err.code().as_str(),
            );
            return Err(err);
        }
        // E2: Refuse structural undo that would hide another actor's live text, marks,
        // attributes, or list items inside any node created by this undo group.
        for &created_id in self.undo_tracker.peek_undo_created_nodes() {
            if self.node_has_foreign_live_content(created_id, self.peer)? {
                let err = CollabError::BlockedUndo {
                    reason: UndoBlockReason::ConcurrentDescendant,
                };
                tracing::info!(
                    name: "engine.undo",
                    codec = Codec::LoroV1.as_str(),
                    schema = u64::from(self.schema),
                    epoch = u64::from(self.epoch),
                    pending_count = self.pending_count_metric(),
                    changed_parts = 0u64,
                    outcome = "rejected",
                    reason = err.code().as_str(),
                );
                return Err(err);
            }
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
        let base_vv = self.doc.oplog_vv();
        self.undo_shadow.undo_mgr.group_end();
        let undone = self
            .undo_shadow
            .undo_mgr
            .undo()
            .map_err(|_| CollabError::BlockedUndo {
                reason: UndoBlockReason::EmptyStack,
            })?;
        if !undone {
            return Err(CollabError::BlockedUndo {
                reason: UndoBlockReason::EmptyStack,
            });
        }
        let raw = self
            .undo_shadow
            .doc
            .export(ExportMode::updates(&base_vv))
            .map_err(|_| CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            })?;
        // Peers and our own journal replay refuse larger frames, so never journal one.
        if raw.len() > MAX_UPDATE_FRAME_BYTES {
            self.undo_shadow.dirty = true;
            self.undo_shadow.staged = None;
            return Err(CollabError::BudgetExceeded);
        }
        let post_engine_clock = peer_clock_from_vv(&self.undo_shadow.doc.oplog_vv(), self.peer);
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
                codec = Codec::LoroV1.as_str(),
                schema = u64::from(self.schema),
                epoch = u64::from(self.epoch),
                pending_count = self.pending_count_metric(),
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
        let base_vv = self.doc.oplog_vv();
        self.undo_shadow.undo_mgr.group_end();
        let redone = self
            .undo_shadow
            .undo_mgr
            .redo()
            .map_err(|_| CollabError::BlockedUndo {
                reason: UndoBlockReason::EmptyStack,
            })?;
        if !redone {
            return Err(CollabError::BlockedUndo {
                reason: UndoBlockReason::EmptyStack,
            });
        }
        let raw = self
            .undo_shadow
            .doc
            .export(ExportMode::updates(&base_vv))
            .map_err(|_| CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            })?;
        // Peers and our own journal replay refuse larger frames, so never journal one.
        if raw.len() > MAX_UPDATE_FRAME_BYTES {
            self.undo_shadow.dirty = true;
            self.undo_shadow.staged = None;
            return Err(CollabError::BudgetExceeded);
        }
        let post_engine_clock = peer_clock_from_vv(&self.undo_shadow.doc.oplog_vv(), self.peer);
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
        validate_stamp_compat(Codec::LoroV1, self.schema, self.epoch, &prepared.batch.base)?;
        let expected_vv = VersionVector::decode(&prepared.batch.base.vector)
            .map_err(|_| CollabError::MissingBase)?;
        if self.doc.oplog_vv() != expected_vv {
            return Err(CollabError::MissingBase);
        }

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
                // Validate completely BEFORE touching live doc, undo_mgr, or undo_tracker.
                validate_intent_read_only(&LoroIntentQuery { doc: &self.doc }, &intent)?;

                // Pre-verify prepared `(clock, raw)` on `tx_shadow` BEFORE mutating live `self.doc`
                // so a tampered or mismatched PreparedTransaction never mutates live state.
                if !matches_tx_staged {
                    self.ensure_tx_shadow_synced()?;
                    let probe_tag = if origin.source.is_undoable() {
                        format!("{LOCAL_ORIGIN_PREFIX}{}", origin.action_group)
                    } else {
                        format!(
                            "{EXCLUDED_ORIGIN_PREFIX}{}:{}",
                            origin.source.as_str(),
                            origin.action_group
                        )
                    };
                    if let Err(err) = apply_intent(&self.tx_shadow.doc, &intent) {
                        self.tx_shadow.dirty = true;
                        self.tx_shadow.staged = None;
                        return Err(err);
                    }
                    self.tx_shadow
                        .doc
                        .commit_with(CommitOptions::new().origin(&probe_tag));
                    let shadow_clock =
                        peer_clock_from_vv(&self.tx_shadow.doc.oplog_vv(), self.peer);
                    let shadow_raw = self
                        .tx_shadow
                        .doc
                        .export(ExportMode::updates(&expected_vv))
                        .map_err(|_| CollabError::CorruptInput {
                            code: CorruptInputCode::InvalidUpdateBytes,
                        })?;
                    self.tx_shadow.dirty = true;
                    self.tx_shadow.staged = None;
                    if shadow_clock != prepared.post_engine_clock
                        || shadow_raw != prepared.batch.raw
                    {
                        return Err(CollabError::MissingBase);
                    }
                }

                // If an earlier aborted undo/redo was abandoned, resync & reset histories together
                // before recording this newly committed edit.
                if self.undo_shadow.dirty {
                    self.resync_undo_shadow_and_reset_history()?;
                }

                let (account_reset, new_group, origin_tag) = if origin.source.is_undoable() {
                    let (ar, ng) = self.undo_tracker.preview_local_edit(origin);
                    (
                        ar,
                        ng,
                        format!("{LOCAL_ORIGIN_PREFIX}{}", origin.action_group),
                    )
                } else {
                    (
                        false,
                        false,
                        format!(
                            "{EXCLUDED_ORIGIN_PREFIX}{}:{}",
                            origin.source.as_str(),
                            origin.action_group
                        ),
                    )
                };

                // Apply the ALREADY VERIFIED `prepared.batch.raw` directly to live `self.doc`
                // so live state is bit-for-bit identical to the journaled update.
                self.doc
                    .import_with(&prepared.batch.raw, &origin_tag)
                    .map_err(|_| self.poison_on_commit_divergence())?;

                let actual_clock = peer_clock_from_vv(&self.doc.oplog_vv(), self.peer);
                if actual_clock != prepared.post_engine_clock {
                    return Err(self.poison_on_commit_divergence());
                }

                // Mirror the committed edit onto `undo_shadow` (the single authoritative
                // UndoManager) in O(edit) lockstep.
                if origin.source.is_undoable() {
                    if account_reset {
                        self.undo_shadow.undo_mgr.group_end();
                        self.undo_shadow.undo_mgr.clear();
                    }
                    if new_group {
                        self.undo_shadow.undo_mgr.group_end();
                        let _ = self.undo_shadow.undo_mgr.group_start();
                    }
                } else {
                    self.undo_shadow.undo_mgr.group_end();
                }
                if apply_intent(&self.undo_shadow.doc, &intent).is_ok() {
                    self.undo_shadow
                        .doc
                        .commit_with(CommitOptions::new().origin(&origin_tag));
                    // The edit may have released a waiting change in the live document.
                    self.undo_shadow.dirty = !catch_up(&self.undo_shadow.doc, &self.doc);
                } else {
                    self.undo_shadow.dirty = true;
                }
                self.undo_shadow.staged = None;

                // Update undo tracker ONLY AFTER live apply + clock verification succeed.
                if origin.source.is_undoable() {
                    let _ = self.undo_tracker.record_local_edit(origin, &intent);
                } else {
                    self.undo_tracker.break_capture();
                }
                self.min_op_seq = self.next_op_seq(actual_clock);
                self.tx_shadow.staged = None;
                self.tx_shadow.dirty =
                    !matches_tx_staged || !catch_up(&self.tx_shadow.doc, &self.doc);
                self.last_prepared = None;

                tracing::info!(
                    name: "engine.commit",
                    codec = Codec::LoroV1.as_str(),
                    schema = u64::from(self.schema),
                    epoch = u64::from(self.epoch),
                    pending_count = self.pending_count_metric(),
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
                // Apply the ALREADY VERIFIED `prepared.batch.raw` from `undo_shadow` directly
                // instead of re-running `undo()` on a second UndoManager.
                self.doc
                    .import_with(&prepared.batch.raw, "maktab:excluded:undo_commit")
                    .map_err(|_| self.poison_on_commit_divergence())?;
                let actual_clock = peer_clock_from_vv(&self.doc.oplog_vv(), self.peer);
                if actual_clock != prepared.post_engine_clock {
                    return Err(self.poison_on_commit_divergence());
                }
                let _ = self.undo_tracker.on_undo_committed();
                self.min_op_seq = self.next_op_seq(actual_clock);
                self.undo_shadow.staged = None;
                self.undo_shadow.dirty = !catch_up(&self.undo_shadow.doc, &self.doc);
                if !self.tx_shadow.dirty && !catch_up(&self.tx_shadow.doc, &self.doc) {
                    self.tx_shadow.dirty = true;
                }
                self.tx_shadow.staged = None;
                self.last_prepared = None;

                tracing::info!(
                    name: "engine.undo",
                    codec = Codec::LoroV1.as_str(),
                    schema = u64::from(self.schema),
                    epoch = u64::from(self.epoch),
                    pending_count = self.pending_count_metric(),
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
                // Apply the ALREADY VERIFIED `prepared.batch.raw` from `undo_shadow` directly
                // instead of re-running `redo()` on a second UndoManager.
                self.doc
                    .import_with(&prepared.batch.raw, "maktab:excluded:redo_commit")
                    .map_err(|_| self.poison_on_commit_divergence())?;
                let actual_clock = peer_clock_from_vv(&self.doc.oplog_vv(), self.peer);
                if actual_clock != prepared.post_engine_clock {
                    return Err(self.poison_on_commit_divergence());
                }
                let _ = self.undo_tracker.on_redo_committed();
                self.min_op_seq = self.next_op_seq(actual_clock);
                self.undo_shadow.staged = None;
                self.undo_shadow.dirty = !catch_up(&self.undo_shadow.doc, &self.doc);
                if !self.tx_shadow.dirty && !catch_up(&self.tx_shadow.doc, &self.doc) {
                    self.tx_shadow.dirty = true;
                }
                self.tx_shadow.staged = None;
                self.last_prepared = None;

                tracing::info!(
                    name: "engine.undo",
                    codec = Codec::LoroV1.as_str(),
                    schema = u64::from(self.schema),
                    epoch = u64::from(self.epoch),
                    pending_count = self.pending_count_metric(),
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
        self.import_seq = self.import_seq.saturating_add(1);

        // Enforce pending count and byte caps BEFORE mutating live `self.doc`.
        // Only forks when the pending buffer is already at capacity (so missing
        // causal prerequisites that unlock buffered frames are never deadlocked).
        let would_exceed_cap = self.pending_frames.len() >= MAX_LORO_PENDING_UPDATES
            || self.pending_bytes.saturating_add(raw.len()) > MAX_LORO_PENDING_BYTES;
        if would_exceed_cap {
            let probe = fork_loro_doc(&self.doc, self.peer)?;
            let probe_status = probe
                .import_with(raw, "maktab:excluded:cap_probe")
                .map_err(|_| CollabError::CorruptInput {
                    code: CorruptInputCode::InvalidUpdateBytes,
                })?;
            let probe_spans = extract_pending_spans(&probe_status);
            if !probe_spans.is_empty() {
                let mut sim_frames = self.pending_frames.clone();
                let mut sim_bytes = self.pending_bytes;
                prune_resolved_pending(&mut sim_frames, &mut sim_bytes, &probe.oplog_vv());
                let already_tracked = sim_frames.iter().any(|f| f.spans == probe_spans);
                if !already_tracked
                    && (sim_frames.len() >= MAX_LORO_PENDING_UPDATES
                        || sim_bytes.saturating_add(raw.len()) > MAX_LORO_PENDING_BYTES)
                {
                    if std::env::var("DBG_LORO").is_ok() {
                        let m = LoroDoc::decode_import_blob_meta(raw, false).ok();
                        eprintln!("DBG full: live {:?} probe vv {:?} probe spans {:?} meta {:?} live pending {:?} probe pending {:?}", self.doc.oplog_vv(), probe.oplog_vv(), probe_spans, m.map(|m| (m.partial_start_vv, m.partial_end_vv)), self.doc.export_pending_updates().ok().flatten().map(|b| b.len()), probe.export_pending_updates().ok().flatten().map(|b| b.len()));
                    }
                    return Err(CollabError::BudgetExceeded);
                }
            }
        }

        let before_vv = self.doc.oplog_vv();

        // Capture O(edit) container diffs directly from Loro's synchronous import events
        // instead of running full O(doc) projections before and after import.
        let events_buf = Arc::new(Mutex::new(LoroImportEvents::default()));
        let events_cb = Arc::clone(&events_buf);
        let sub = self.doc.subscribe_root(Arc::new(move |diff_event| {
            let mut guard = events_cb.lock().unwrap_or_else(|e| e.into_inner());
            for cd in &diff_event.events {
                match (cd.target, &cd.diff) {
                    (ContainerID::Root { name, .. }, Diff::Tree(td))
                        if name.as_str() == "nodes" =>
                    {
                        for item in &td.diff {
                            guard.tree_items.push((item.target, item.action.clone()));
                        }
                    }
                    (ContainerID::Normal { peer, counter, .. }, Diff::Map(md)) => {
                        if md.updated.keys().any(|k| k.starts_with("attr:")) {
                            guard.attr_tree_ids.insert(TreeID::new(*peer, *counter));
                        }
                    }
                    (ContainerID::Root { name, .. }, Diff::Text(_)) => {
                        if let Some(rest) = name.as_str().strip_prefix("text:") {
                            if let Ok(uuid) = Uuid::parse_str(rest) {
                                guard.text_entities.insert(EntityId(uuid));
                            }
                        }
                    }
                    (ContainerID::Root { name, .. }, Diff::List(_)) => {
                        if let Some(rest) = name.as_str().strip_prefix("list:") {
                            if let Ok(uuid) = Uuid::parse_str(rest) {
                                guard.list_entities.insert(EntityId(uuid));
                            }
                        }
                    }
                    _ => {}
                }
            }
        }));

        // Loro `import_with` runs inside an internal rollback scope; no upfront O(doc) fork needed.
        let import_res = self.doc.import_with(raw, "maktab:excluded:remote");
        drop(sub);
        let status = import_res.map_err(|_| CollabError::CorruptInput {
            code: CorruptInputCode::InvalidUpdateBytes,
        })?;

        let after_vv = self.doc.oplog_vv();
        prune_resolved_pending(&mut self.pending_frames, &mut self.pending_bytes, &after_vv);
        let new_spans = extract_pending_spans(&status);
        if !new_spans.is_empty() && !self.pending_frames.iter().any(|f| f.spans == new_spans) {
            self.pending_bytes = self.pending_bytes.saturating_add(raw.len());
            self.pending_frames.push(PendingFrame {
                spans: new_spans,
                bytes: raw.len(),
                buffered_at: self.import_seq,
                reported: false,
            });
        }
        for frame in &mut self.pending_frames {
            if !frame.reported
                && self.import_seq - frame.buffered_at >= MAX_LORO_PENDING_AGE_IMPORTS
            {
                frame.reported = true;
                self.resync_needed = true;
            }
        }

        // Remote changes always break local undo capture.
        self.undo_tracker.break_capture();
        self.last_prepared = None;
        self.tx_shadow.staged = None;
        self.undo_shadow.staged = None;
        // The shadows get what the live document applied, not the raw frame: a frame may also
        // have released changes that only the live document was holding back.
        if !self.tx_shadow.dirty && !catch_up(&self.tx_shadow.doc, &self.doc) {
            self.tx_shadow.dirty = true;
        }
        if !self.undo_shadow.dirty {
            self.undo_shadow.undo_mgr.group_end();
            if !catch_up(&self.undo_shadow.doc, &self.doc) {
                self.undo_shadow.dirty = true;
            }
            // E1: Always close any undo capture boundary AFTER imported updates settle.
            self.undo_shadow.undo_mgr.group_end();
        }

        let captured = core::mem::take(&mut *events_buf.lock().unwrap_or_else(|e| e.into_inner()));
        let (changed, mut effects) =
            build_loro_import_effects(&self.doc, &mut self.tid_to_entity, captured);

        // Resolve shadowed writes directly from each imported op's ContainerID in O(edit).
        if after_vv != before_vv {
            for shadowed in detect_shadowed_loro_writes(
                &self.doc,
                &mut self.tid_to_entity,
                &before_vv,
                &after_vv,
                &changed,
            ) {
                effects.push(shadowed);
            }
        }

        let pending = self.has_pending_updates();
        let outcome = if pending { "pending" } else { "imported" };
        tracing::info!(
            name: "engine.import",
            codec = Codec::LoroV1.as_str(),
            schema = u64::from(self.schema),
            epoch = u64::from(self.epoch),
            pending_count = self.pending_count_metric(),
            changed_parts = changed.len() as u64,
            outcome = outcome,
            reason = "none",
        );

        Ok(Applied {
            at: self.stamp(),
            effects,
            pending,
            changed: changed.into_iter().collect(),
        })
    }

    fn delta(&mut self, since: &Stamp) -> Result<Vec<u8>> {
        validate_stamp_compat(Codec::LoroV1, self.schema, self.epoch, since)?;
        let since_vv =
            VersionVector::decode(&since.vector).map_err(|_| CollabError::MissingBase)?;
        if self.doc.is_shallow() {
            let floor = VersionVector::from_im_vv(&self.doc.shallow_since_vv());
            if !since_vv.includes_vv(&floor) {
                return Err(CollabError::MissingBase);
            }
        }
        self.doc
            .export(ExportMode::updates(&since_vv))
            .map_err(|_| CollabError::MissingBase)
    }

    fn checkpoint(&mut self, cut: Cut) -> Result<Checkpoint> {
        self.check_not_poisoned()?;
        let (snapshot, pending) = match cut {
            Cut::Full => {
                let snap = self.doc.export(ExportMode::Snapshot).map_err(|_| {
                    CollabError::CorruptInput {
                        code: CorruptInputCode::InvalidUpdateBytes,
                    }
                })?;
                let pend = if self.pending_frames.is_empty() {
                    None
                } else {
                    self.doc
                        .export_pending_updates()
                        .map_err(|_| CollabError::CorruptInput {
                            code: CorruptInputCode::InvalidUpdateBytes,
                        })?
                };
                (snap, pend)
            }
            Cut::Shallow { frontier } => {
                // Reject shallow cuts while unresolved pending remote updates exist.
                if self.has_pending_updates() {
                    return Err(CollabError::MissingBase);
                }
                let frontiers =
                    Frontiers::decode(&frontier).map_err(|_| CollabError::MissingBase)?;
                if frontiers.is_empty() || self.doc.frontiers_to_vv(&frontiers).is_none() {
                    return Err(CollabError::MissingBase);
                }
                let snap = self
                    .doc
                    .export(ExportMode::shallow_snapshot(&frontiers))
                    .map_err(|_| CollabError::MissingBase)?;
                (snap, None)
            }
        };

        Ok(Checkpoint {
            at: self.stamp(),
            snapshot,
            pending,
            manifest: self.manifest,
        })
    }

    fn restore(&mut self, cp: &Checkpoint) -> Result<()> {
        validate_stamp_compat(Codec::LoroV1, self.schema, self.epoch, &cp.at)?;
        if cp.snapshot.is_empty() {
            return Err(CollabError::CorruptInput {
                code: CorruptInputCode::EmptyPayload,
            });
        }
        let fresh = init_loro_doc(self.peer)?;
        fresh
            .import_with(&cp.snapshot, "maktab:excluded:restore")
            .map_err(|_| CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            })?;
        // Compare decoded VersionVectors rather than raw serialized bytes.
        if !cp.at.vector.is_empty() {
            let expected_vv =
                VersionVector::decode(&cp.at.vector).map_err(|_| CollabError::CorruptInput {
                    code: CorruptInputCode::InvalidUpdateBytes,
                })?;
            if fresh.oplog_vv() != expected_vv {
                return Err(CollabError::CorruptInput {
                    code: CorruptInputCode::DigestMismatch,
                });
            }
        }
        // The document's own content is verified. Waiting remote changes are best effort: bad
        // ones are dropped and counted, and never keep the document from opening.
        let mut restored_pending_frames = Vec::new();
        let mut restored_pending_bytes = 0usize;
        let mut dropped = false;
        if let Some(ref pending_bytes) = cp.pending {
            let imported = if pending_bytes.len() > MAX_LORO_PENDING_BYTES {
                None
            } else {
                fresh
                    .import_with(pending_bytes, "maktab:excluded:restore_pending")
                    .ok()
            };
            dropped = imported.is_none();
            let spans = imported.map_or_else(Vec::new, |status| extract_pending_spans(&status));
            if !spans.is_empty() {
                restored_pending_bytes = pending_bytes.len();
                restored_pending_frames.push(PendingFrame {
                    spans,
                    bytes: pending_bytes.len(),
                    buffered_at: self.import_seq,
                    reported: false,
                });
            }
        }
        let tx_shadow_doc = fork_loro_doc(&fresh, self.peer)?;
        let undo_shadow_doc = fork_loro_doc(&fresh, self.peer)?;
        let undo_shadow_mgr = init_undo_manager(&undo_shadow_doc);
        let restored_clock = peer_clock_from_vv(&fresh.oplog_vv(), self.peer);
        let mut restored_tids = BTreeMap::new();
        let fresh_tree = fresh.get_tree("nodes");
        for tid in fresh_tree.nodes() {
            if let Ok(meta) = fresh_tree.get_meta(tid) {
                if let Some(ValueOrContainer::Value(LoroValue::String(s))) = meta.get("entity_id") {
                    if let Ok(uuid) = Uuid::parse_str(s.as_ref()) {
                        restored_tids.insert(tid, EntityId(uuid));
                    }
                }
            }
        }
        self.doc = fresh;
        if dropped {
            self.dropped_waiting = self.dropped_waiting.saturating_add(1);
            self.resync_needed = true;
        }
        self.pending_frames = restored_pending_frames;
        self.pending_bytes = restored_pending_bytes;
        self.tid_to_entity = restored_tids;
        self.tx_shadow = LoroTxShadow {
            doc: tx_shadow_doc,
            dirty: false,
            staged: None,
        };
        self.undo_shadow = LoroUndoShadow {
            undo_mgr: undo_shadow_mgr,
            doc: undo_shadow_doc,
            dirty: false,
            staged: None,
        };
        self.last_prepared = None;
        self.poisoned = false;
        self.min_op_seq = self.min_op_seq.max(restored_clock);
        self.undo_tracker.reset_for_epoch(self.epoch);
        self.manifest = cp.manifest;
        Ok(())
    }

    fn project(&self) -> Result<SemanticDoc> {
        self.check_not_poisoned()?;
        project_loro_doc(&self.doc)
    }

    fn undo(&mut self, origin: LocalOrigin) -> Result<Batch> {
        let prepared = self.prepare_undo(origin)?;
        self.commit_prepared(prepared)
    }

    fn redo(&mut self, origin: LocalOrigin) -> Result<Batch> {
        let prepared = self.prepare_redo(origin)?;
        self.commit_prepared(prepared)
    }

    fn inspect_text_identities(&self, target: EntityId) -> Result<Vec<TextCharIdentity>> {
        self.check_not_poisoned()?;
        let text = self.doc.get_text(format!("text:{}", target.0));
        let mut out = Vec::new();
        let mut unicode_pos = 0usize;
        for delta in text.to_delta() {
            if let TextDelta::Insert { insert, attributes } = delta {
                let mut marks = BTreeMap::new();
                if let Some(attrs) = attributes {
                    for (mk, mv) in attrs {
                        if let Some(val_str) = loro_value_to_string(&mv) {
                            marks.insert(mk, val_str);
                        }
                    }
                }
                for ch in insert.chars() {
                    let (client, clock) = text
                        .get_cursor(unicode_pos, loro::cursor::Side::Middle)
                        .and_then(|c| c.id)
                        .map(|id| (id.peer, u64::from(id.counter as u32)))
                        .unwrap_or((0, unicode_pos as u64));
                    out.push(TextCharIdentity {
                        client,
                        clock,
                        ch,
                        marks: marks.clone(),
                    });
                    unicode_pos = unicode_pos.saturating_add(1);
                }
            }
        }
        Ok(out)
    }

    fn node_has_foreign_live_content(&self, target: EntityId, local_peer: PeerId) -> Result<bool> {
        self.check_not_poisoned()?;
        let identities = self.inspect_text_identities(target)?;
        if identities.iter().any(|c| c.client != local_peer.0) {
            return Ok(true);
        }

        // Check live list items authored by another peer.
        let list = self.doc.get_movable_list(format!("list:{}", target.0));
        for i in 0..list.len() {
            if list
                .get_cursor(i, loro::cursor::Side::Middle)
                .and_then(|c| c.id)
                .is_some_and(|id| id.peer != local_peer.0)
            {
                return Ok(true);
            }
        }

        // Collect currently live mark keys on `target` and live attributes on `target`.
        let mut live_mark_keys: BTreeSet<String> = BTreeSet::new();
        for ch in &identities {
            for k in ch.marks.keys() {
                live_mark_keys.insert(k.clone());
            }
        }
        let tree = self.doc.get_tree("nodes");
        let meta_info = find_tree_id(&tree, target).and_then(|tid| {
            let meta = tree.get_meta(tid).ok()?;
            let mut live_attrs = BTreeSet::new();
            for (k, v) in meta.get_deep_value().into_map().ok()?.iter() {
                if let Some(attr_name) = k.strip_prefix("attr:") {
                    if !matches!(v, LoroValue::Null) {
                        live_attrs.insert(attr_name.to_owned());
                    }
                }
            }
            Some((meta.id(), live_attrs))
        });
        let has_live_attrs = meta_info
            .as_ref()
            .is_some_and(|(_, attrs)| !attrs.is_empty());

        if live_mark_keys.is_empty() && !has_live_attrs {
            return Ok(false);
        }

        let text_cid = ContainerID::new_root(&format!("text:{}", target.0), loro::ContainerType::Text);
        let meta_cid = meta_info.as_ref().map(|(cid, _)| cid.clone());
        let live_attrs = meta_info
            .as_ref()
            .map(|(_, attrs)| attrs.clone())
            .unwrap_or_default();

        let json = self
            .doc
            .export_json_updates(&VersionVector::default(), &self.doc.oplog_vv())
            .map_err(|_| CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            })?;
        // Track latest `(lamport, peer)` for each live attribute on `meta_cid` and whether any
        // foreign peer authored a live mark on `text_cid`.
        let mut attr_latest: BTreeMap<String, (u32, u64)> = BTreeMap::new();
        for change in &json.changes {
            let peer = change.id.peer;
            let lamport = change.lamport;
            for (op_idx, op) in change.ops.iter().enumerate() {
                let op_lamport = lamport.saturating_add(op_idx as u32);
                if op.container == text_cid && peer != local_peer.0 {
                    if let loro::JsonOpContent::Text(loro::JsonTextOp::Mark {
                        style_key,
                        style_value,
                        ..
                    }) = &op.content
                    {
                        if live_mark_keys.contains(style_key.as_str())
                            && !matches!(style_value, LoroValue::Null)
                        {
                            return Ok(true);
                        }
                    }
                }
                if meta_cid.as_ref().is_some_and(|cid| *cid == op.container) {
                    if let loro::JsonOpContent::Map(loro::JsonMapOp::Insert { key, .. }) =
                        &op.content
                    {
                        if let Some(attr_name) = key.strip_prefix("attr:") {
                            if live_attrs.contains(attr_name) {
                                let entry = attr_latest
                                    .entry(attr_name.to_owned())
                                    .or_insert((0, 0));
                                if (op_lamport, peer) >= *entry {
                                    *entry = (op_lamport, peer);
                                }
                            }
                        }
                    }
                }
            }
        }
        if attr_latest
            .values()
            .any(|&(_, peer)| peer != 0 && peer != local_peer.0)
        {
            return Ok(true);
        }
        Ok(false)
    }

    fn import_snapshot_preserving_history(&mut self, cp: &Checkpoint) -> Result<Applied> {
        self.check_not_poisoned()?;
        validate_stamp_compat(Codec::LoroV1, self.schema, self.epoch, &cp.at)?;
        if cp.snapshot.is_empty() {
            return Err(CollabError::CorruptInput {
                code: CorruptInputCode::EmptyPayload,
            });
        }
        // Snapshot-sized limit (256 MiB, matching Yrs) rather than the 1 MiB single-update frame cap.
        const MAX_LORO_SNAPSHOT_BYTES: usize = 256 * 1024 * 1024;
        if cp.snapshot.len() > MAX_LORO_SNAPSHOT_BYTES {
            return Err(CollabError::BudgetExceeded);
        }
        // Validate standalone snapshot integrity and stamp match before mutating live state.
        let standalone = init_loro_doc(self.peer)?;
        standalone
            .import_with(&cp.snapshot, "maktab:excluded:snap_probe")
            .map_err(|_| CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            })?;
        if !cp.at.vector.is_empty() {
            let expected_vv =
                VersionVector::decode(&cp.at.vector).map_err(|_| CollabError::CorruptInput {
                    code: CorruptInputCode::InvalidUpdateBytes,
                })?;
            if standalone.oplog_vv() != expected_vv {
                return Err(CollabError::CorruptInput {
                    code: CorruptInputCode::DigestMismatch,
                });
            }
        }
        // Verify merging into a fork of `self.doc` succeeds cleanly before mutating `self.doc`.
        let merge_probe = fork_loro_doc(&self.doc, self.peer)?;
        merge_probe
            .import_with(&cp.snapshot, "maktab:excluded:snap_merge_probe")
            .map_err(|_| CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            })?;

        self.doc
            .import_with(&cp.snapshot, "maktab:excluded:remote_snapshot")
            .map_err(|_| CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            })?;

        let after_vv = self.doc.oplog_vv();
        prune_resolved_pending(&mut self.pending_frames, &mut self.pending_bytes, &after_vv);
        let tree = self.doc.get_tree("nodes");
        for tid in tree.nodes() {
            if let Ok(meta) = tree.get_meta(tid) {
                if let Some(ValueOrContainer::Value(LoroValue::String(s))) = meta.get("entity_id") {
                    if let Ok(uuid) = Uuid::parse_str(s.as_ref()) {
                        self.tid_to_entity.insert(tid, EntityId(uuid));
                    }
                }
            }
        }

        // Break capture without wiping local undo/redo stacks!
        self.undo_tracker.break_capture();
        self.last_prepared = None;
        self.tx_shadow.staged = None;
        self.undo_shadow.staged = None;
        if !self.tx_shadow.dirty && !catch_up(&self.tx_shadow.doc, &self.doc) {
            self.tx_shadow.dirty = true;
        }
        if !self.undo_shadow.dirty {
            self.undo_shadow.undo_mgr.group_end();
            if !catch_up(&self.undo_shadow.doc, &self.doc) {
                self.undo_shadow.dirty = true;
            }
            // E1: Always close any undo capture boundary AFTER imported updates settle.
            self.undo_shadow.undo_mgr.group_end();
        }
        Ok(Applied {
            at: self.stamp(),
            effects: EffectSet::default(),
            pending: self.has_pending_updates(),
            changed: Vec::new(),
        })
    }

    fn peer_clock_in_stamp(&self, stamp: &Stamp, peer: PeerId) -> Result<u64> {
        validate_stamp_compat(Codec::LoroV1, self.schema, self.epoch, stamp)?;
        if stamp.vector.is_empty() {
            return Ok(0);
        }
        let vv = VersionVector::decode(&stamp.vector).map_err(|_| CollabError::MissingBase)?;
        Ok(peer_clock_from_vv(&vv, peer))
    }
}

fn find_tree_id(tree: &LoroTree, entity: EntityId) -> Option<TreeID> {
    let target = entity.0.to_string();
    let mut matches: Vec<TreeID> = Vec::new();
    let mut live = LivenessMemo::default();
    for tid in tree.nodes() {
        if !live.after(tree, tid) {
            continue;
        }
        if let Ok(meta) = tree.get_meta(tid) {
            if let Some(ValueOrContainer::Value(LoroValue::String(s))) = meta.get("entity_id") {
                if s.as_ref() == target {
                    matches.push(tid);
                }
            }
        }
    }
    matches.sort();
    matches.into_iter().next()
}

fn apply_intent(doc: &LoroDoc, intent: &Intent) -> Result<()> {
    match intent {
        Intent::CreateNode {
            id,
            parent,
            index,
            node_kind,
            attrs,
        } => {
            let tree = doc.get_tree("nodes");
            if find_tree_id(&tree, *id).is_some() {
                return Err(CollabError::InvalidIntent {
                    code: IntentErrorCode::DuplicateEntityId,
                });
            }
            let parent_id = match parent {
                Some(p) => {
                    let pid = find_tree_id(&tree, *p).ok_or(CollabError::InvalidIntent {
                        code: IntentErrorCode::TargetNotFound,
                    })?;
                    TreeParentId::Node(pid)
                }
                None => TreeParentId::Root,
            };
            let tid = match index {
                Some(idx) => {
                    let count = tree.children_num(parent_id).unwrap_or(0);
                    let clamped = (*idx as usize).min(count);
                    tree.create_at(parent_id, clamped)
                }
                None => tree.create(parent_id),
            }
            .map_err(|_| CollabError::InvalidIntent {
                code: IntentErrorCode::OutOfBounds,
            })?;
            let meta = tree.get_meta(tid).map_err(|_| CollabError::InvalidIntent {
                code: IntentErrorCode::TargetNotFound,
            })?;
            meta.insert("entity_id", id.0.to_string())
                .map_err(|_| CollabError::InvalidIntent {
                    code: IntentErrorCode::OutOfBounds,
                })?;
            meta.insert("node_kind", node_kind.as_str()).map_err(|_| {
                CollabError::InvalidIntent {
                    code: IntentErrorCode::OutOfBounds,
                }
            })?;
            for (k, v) in attrs {
                meta.insert(&format!("attr:{k}"), v.as_str()).map_err(|_| {
                    CollabError::InvalidIntent {
                        code: IntentErrorCode::OutOfBounds,
                    }
                })?;
            }
            Ok(())
        }
        Intent::MoveNode {
            id,
            new_parent,
            index,
        } => {
            let tree = doc.get_tree("nodes");
            let tid = find_tree_id(&tree, *id).ok_or(CollabError::InvalidIntent {
                code: IntentErrorCode::TargetNotFound,
            })?;
            let parent_id = match new_parent {
                Some(p) => {
                    if *p == *id {
                        return Err(CollabError::InvalidIntent {
                            code: IntentErrorCode::CycleDetected,
                        });
                    }
                    let pid = find_tree_id(&tree, *p).ok_or(CollabError::InvalidIntent {
                        code: IntentErrorCode::TargetNotFound,
                    })?;
                    TreeParentId::Node(pid)
                }
                None => TreeParentId::Root,
            };
            let res = match index {
                Some(idx) => {
                    let count = tree.children_num(parent_id).unwrap_or(0);
                    let clamped = (*idx as usize).min(count);
                    tree.mov_to(tid, parent_id, clamped)
                }
                None => tree.mov(tid, parent_id),
            };
            res.map_err(|_| CollabError::InvalidIntent {
                code: IntentErrorCode::CycleDetected,
            })
        }
        Intent::DeleteNode { id } => {
            let tree = doc.get_tree("nodes");
            let tid = find_tree_id(&tree, *id).ok_or(CollabError::InvalidIntent {
                code: IntentErrorCode::TargetNotFound,
            })?;
            tree.delete(tid).map_err(|_| CollabError::InvalidIntent {
                code: IntentErrorCode::TargetNotFound,
            })
        }
        Intent::SetAttr { id, key, value } => {
            let tree = doc.get_tree("nodes");
            let tid = find_tree_id(&tree, *id).ok_or(CollabError::InvalidIntent {
                code: IntentErrorCode::TargetNotFound,
            })?;
            let meta = tree.get_meta(tid).map_err(|_| CollabError::InvalidIntent {
                code: IntentErrorCode::TargetNotFound,
            })?;
            let attr_key = format!("attr:{key}");
            match value {
                Some(v) => meta.insert(&attr_key, v.as_str()),
                None => meta.delete(&attr_key),
            }
            .map_err(|_| CollabError::InvalidIntent {
                code: IntentErrorCode::OutOfBounds,
            })
        }
        Intent::TextInsert { target, pos, text } => {
            let reg = doc.get_map("texts_registry");
            reg.insert(&target.0.to_string(), true)
                .map_err(|_| CollabError::InvalidIntent {
                    code: IntentErrorCode::OutOfBounds,
                })?;
            let container = doc.get_text(format!("text:{}", target.0));
            let pos = *pos as usize;
            if pos > container.len_unicode() {
                return Err(CollabError::InvalidIntent {
                    code: IntentErrorCode::OutOfBounds,
                });
            }
            container
                .insert(pos, text)
                .map_err(|_| CollabError::InvalidIntent {
                    code: IntentErrorCode::OutOfBounds,
                })
        }
        Intent::TextDelete { target, pos, len } => {
            let container = doc.get_text(format!("text:{}", target.0));
            let start = *pos as usize;
            let count = *len as usize;
            let end = start.checked_add(count).ok_or(CollabError::InvalidIntent {
                code: IntentErrorCode::OutOfBounds,
            })?;
            if end > container.len_unicode() {
                return Err(CollabError::InvalidIntent {
                    code: IntentErrorCode::OutOfBounds,
                });
            }
            container
                .delete(start, count)
                .map_err(|_| CollabError::InvalidIntent {
                    code: IntentErrorCode::OutOfBounds,
                })
        }
        Intent::TextMark {
            target,
            start,
            end,
            key,
            value,
        } => {
            let container = doc.get_text(format!("text:{}", target.0));
            let s = *start as usize;
            let e = *end as usize;
            if s >= e || e > container.len_unicode() {
                return Err(CollabError::InvalidIntent {
                    code: IntentErrorCode::OutOfBounds,
                });
            }
            container
                .mark(s..e, key, value.as_str())
                .map_err(|_| CollabError::InvalidIntent {
                    code: IntentErrorCode::OutOfBounds,
                })
        }
        Intent::TextUnmark {
            target,
            start,
            end,
            key,
        } => {
            let container = doc.get_text(format!("text:{}", target.0));
            let s = *start as usize;
            let e = *end as usize;
            if s >= e || e > container.len_unicode() {
                return Err(CollabError::InvalidIntent {
                    code: IntentErrorCode::OutOfBounds,
                });
            }
            container
                .unmark(s..e, key)
                .map_err(|_| CollabError::InvalidIntent {
                    code: IntentErrorCode::OutOfBounds,
                })
        }
        Intent::ListInsert {
            list_id,
            index,
            item_id,
            value,
        } => {
            let reg = doc.get_map("lists_registry");
            reg.insert(&list_id.0.to_string(), true)
                .map_err(|_| CollabError::InvalidIntent {
                    code: IntentErrorCode::OutOfBounds,
                })?;
            let list = doc.get_movable_list(format!("list:{}", list_id.0));
            let pos = (*index as usize).min(list.len());
            let encoded = encode_list_item(*item_id, value);
            list.insert(pos, encoded)
                .map_err(|_| CollabError::InvalidIntent {
                    code: IntentErrorCode::OutOfBounds,
                })
        }
        Intent::ListMove { list_id, from, to } => {
            let list = doc.get_movable_list(format!("list:{}", list_id.0));
            let f = *from as usize;
            let t = *to as usize;
            if f >= list.len() || t >= list.len() {
                return Err(CollabError::InvalidIntent {
                    code: IntentErrorCode::OutOfBounds,
                });
            }
            list.mov(f, t).map_err(|_| CollabError::InvalidIntent {
                code: IntentErrorCode::OutOfBounds,
            })
        }
        Intent::ListSet {
            list_id,
            index,
            value,
        } => {
            let list = doc.get_movable_list(format!("list:{}", list_id.0));
            let idx = *index as usize;
            if idx >= list.len() {
                return Err(CollabError::InvalidIntent {
                    code: IntentErrorCode::OutOfBounds,
                });
            }
            let existing = match list.get(idx) {
                Some(ValueOrContainer::Value(LoroValue::String(s))) => decode_list_item(s.as_ref()),
                _ => None,
            }
            .ok_or(CollabError::InvalidIntent {
                code: IntentErrorCode::TargetNotFound,
            })?;
            list.set(idx, encode_list_item(existing.item_id, value))
                .map_err(|_| CollabError::InvalidIntent {
                    code: IntentErrorCode::OutOfBounds,
                })
        }
        Intent::ListDelete { list_id, index } => {
            let list = doc.get_movable_list(format!("list:{}", list_id.0));
            let idx = *index as usize;
            if idx >= list.len() {
                return Err(CollabError::InvalidIntent {
                    code: IntentErrorCode::OutOfBounds,
                });
            }
            list.delete(idx, 1).map_err(|_| CollabError::InvalidIntent {
                code: IntentErrorCode::OutOfBounds,
            })
        }
        Intent::SetMetadata { key, value } => {
            let meta = doc.get_map("doc_meta");
            match value {
                Some(v) => meta.insert(key, v.as_str()),
                None => meta.delete(key),
            }
            .map_err(|_| CollabError::InvalidIntent {
                code: IntentErrorCode::OutOfBounds,
            })
        }
        Intent::Compound(items) => {
            if items.is_empty() {
                return Err(CollabError::InvalidIntent {
                    code: IntentErrorCode::EmptyCompound,
                });
            }
            for item in items {
                apply_intent(doc, item)?;
            }
            Ok(())
        }
        Intent::UndoStep { .. } | Intent::RedoStep { .. } => Err(CollabError::InvalidIntent {
            code: IntentErrorCode::InvalidOrigin,
        }),
    }
}

fn encode_list_item(item_id: EntityId, value: &str) -> String {
    format!("{}{}", item_id.0, value)
}

fn decode_list_item(raw: &str) -> Option<SemanticListItem> {
    if raw.len() < 36 || !raw.is_char_boundary(36) {
        return None;
    }
    let uuid = Uuid::parse_str(&raw[..36]).ok()?;
    Some(SemanticListItem {
        item_id: EntityId(uuid),
        value: String::from(&raw[36..]),
    })
}

fn project_loro_doc(doc: &LoroDoc) -> Result<SemanticDoc> {
    let mut sem = SemanticDoc::default();
    let tree = doc.get_tree("nodes");
    let mut tid_to_entity: BTreeMap<TreeID, EntityId> = BTreeMap::new();

    for tid in tree.nodes() {
        if tree.is_node_deleted(&tid).unwrap_or(true) {
            continue;
        }
        if let Ok(meta) = tree.get_meta(tid) {
            if let Some(ValueOrContainer::Value(LoroValue::String(s))) = meta.get("entity_id") {
                if let Ok(uuid) = Uuid::parse_str(s.as_ref()) {
                    tid_to_entity.insert(tid, EntityId(uuid));
                }
            }
        }
    }

    // Traverse from roots recursively in fractional-index sibling order.
    let mut visited = BTreeSet::new();
    let mut stack: Vec<(Option<EntityId>, Vec<TreeID>)> = vec![(None, tree.roots())];
    while let Some((parent_entity, children)) = stack.pop() {
        for (order, tid) in children.into_iter().enumerate() {
            if !visited.insert(tid) {
                continue;
            }
            let Some(&entity_id) = tid_to_entity.get(&tid) else {
                continue;
            };
            let mut node_kind = String::new();
            let mut attrs = BTreeMap::new();
            if let Ok(meta) = tree.get_meta(tid) {
                for key in meta.keys() {
                    let k = key.as_str();
                    if let Some(ValueOrContainer::Value(LoroValue::String(v))) = meta.get(k) {
                        if k == "node_kind" {
                            node_kind = v.as_ref().to_string();
                        } else if let Some(attr_name) = k.strip_prefix("attr:") {
                            attrs.insert(String::from(attr_name), v.as_ref().to_string());
                        }
                    }
                }
            }
            sem.nodes.insert(
                entity_id,
                SemanticNode {
                    id: entity_id,
                    parent: parent_entity,
                    order: order as u32,
                    node_kind,
                    attrs,
                },
            );
            if let Some(grand_children) = tree.children(TreeParentId::Node(tid)) {
                if !grand_children.is_empty() {
                    stack.push((Some(entity_id), grand_children));
                }
            }
        }
    }

    // Project all registered rich-text containers PLUS any live node whose text container
    // holds surviving content even if an earlier writer's undo removed its `texts_registry` key.
    let texts_reg = doc.get_map("texts_registry");
    let mut text_candidates: BTreeSet<EntityId> = BTreeSet::new();
    let mut registered_texts: BTreeSet<EntityId> = BTreeSet::new();
    for key in texts_reg.keys() {
        if let Ok(uuid) = Uuid::parse_str(key.as_str()) {
            let entity_id = EntityId(uuid);
            registered_texts.insert(entity_id);
            text_candidates.insert(entity_id);
        }
    }
    for &entity_id in sem.nodes.keys() {
        text_candidates.insert(entity_id);
    }
    for entity_id in text_candidates {
        let text = doc.get_text(format!("text:{}", entity_id.0));
        let mut runs = Vec::new();
        for delta in text.to_delta() {
            if let TextDelta::Insert { insert, attributes } = delta {
                let mut marks = BTreeMap::new();
                if let Some(attrs) = attributes {
                    for (mk, mv) in attrs {
                        if let Some(val_str) = loro_value_to_string(&mv) {
                            marks.insert(mk, val_str);
                        }
                    }
                }
                runs.push(RichTextRun {
                    text: insert,
                    marks,
                });
            }
        }
        let merged = coalesce_runs(&runs);
        if !merged.is_empty()
            || (registered_texts.contains(&entity_id) && sem.nodes.contains_key(&entity_id))
        {
            sem.texts.insert(entity_id, merged);
        }
    }

    // Project all registered movable lists (and any live node with surviving list items).
    let lists_reg = doc.get_map("lists_registry");
    let mut list_candidates: BTreeSet<EntityId> = BTreeSet::new();
    let mut registered_lists: BTreeSet<EntityId> = BTreeSet::new();
    for key in lists_reg.keys() {
        if let Ok(uuid) = Uuid::parse_str(key.as_str()) {
            let list_id = EntityId(uuid);
            registered_lists.insert(list_id);
            list_candidates.insert(list_id);
        }
    }
    for &entity_id in sem.nodes.keys() {
        list_candidates.insert(entity_id);
    }
    for list_id in list_candidates {
        let list = doc.get_movable_list(format!("list:{}", list_id.0));
        let mut items = Vec::with_capacity(list.len());
        for idx in 0..list.len() {
            if let Some(ValueOrContainer::Value(LoroValue::String(s))) = list.get(idx) {
                if let Some(item) = decode_list_item(s.as_ref()) {
                    items.push(item);
                }
            }
        }
        if !items.is_empty() || registered_lists.contains(&list_id) {
            sem.lists.insert(list_id, items);
        }
    }

    // Project document metadata.
    let doc_meta = doc.get_map("doc_meta");
    for key in doc_meta.keys() {
        if let Some(ValueOrContainer::Value(LoroValue::String(v))) = doc_meta.get(key.as_str()) {
            sem.metadata
                .insert(key.as_str().to_string(), v.as_ref().to_string());
        }
    }

    Ok(sem)
}

fn loro_value_to_string(v: &LoroValue) -> Option<String> {
    match v {
        LoroValue::String(s) => Some(s.as_ref().to_string()),
        LoroValue::Bool(b) => Some(if *b {
            String::from("true")
        } else {
            String::from("false")
        }),
        LoroValue::I64(n) => Some(n.to_string()),
        LoroValue::Double(f) => Some(f.to_string()),
        _ => None,
    }
}

#[derive(Default)]
struct LoroImportEvents {
    tree_items: Vec<(TreeID, TreeExternalDiff)>,
    attr_tree_ids: BTreeSet<TreeID>,
    text_entities: BTreeSet<EntityId>,
    list_entities: BTreeSet<EntityId>,
}

fn resolve_tree_meta_entity(
    tree: &LoroTree,
    tid_cache: &mut BTreeMap<TreeID, EntityId>,
    tid: TreeID,
) -> Option<EntityId> {
    if let Ok(meta) = tree.get_meta(tid) {
        if let Some(ValueOrContainer::Value(LoroValue::String(s))) = meta.get("entity_id") {
            if let Ok(uuid) = Uuid::parse_str(s.as_ref()) {
                let entity = EntityId(uuid);
                tid_cache.insert(tid, entity);
                return Some(entity);
            }
        }
    }
    // Fall back to cached TreeID -> EntityId mapping when remote undo of `CreateNode`
    // removes `"entity_id"` from the node's meta map in the same transaction as deletion.
    tid_cache.get(&tid).copied()
}

fn parse_loro_tree_meta_cid(cid: &str) -> Option<TreeID> {
    let inner = cid.strip_prefix("cid:")?.strip_suffix(":Map")?;
    let (counter_str, peer_str) = inner.split_once('@')?;
    let counter: i32 = counter_str.parse().ok()?;
    let peer: u64 = peer_str.parse().ok()?;
    Some(TreeID::new(peer, counter))
}

type NetTreePos = Option<(TreeParentId, usize)>;
type NetTreeMap = BTreeMap<TreeID, (NetTreePos, NetTreePos)>;

#[cfg(test)]
thread_local! {
    /// Ancestor steps taken by the liveness memos; lets tests bound import work.
    static LIVENESS_STEPS: core::cell::Cell<u64> = const { core::cell::Cell::new(0) };
}

#[inline]
fn count_liveness_step() {
    #[cfg(test)]
    LIVENESS_STEPS.with(|c| c.set(c.get() + 1));
}

/// Memoized ancestor-chain liveness. Every node's answer is cached together with every
/// ancestor visited on the way up, so a batch of queries costs O(distinct nodes walked)
/// instead of O(queries x depth).
#[derive(Default)]
struct LivenessMemo {
    memo: std::collections::HashMap<TreeID, bool>,
}

impl LivenessMemo {
    /// `step(cur)` returns `Ok(answer)` when `cur` decides the result on its own, or
    /// `Err(parent)` to continue at the parent.
    fn resolve(
        &mut self,
        start: TreeID,
        mut step: impl FnMut(TreeID) -> core::result::Result<bool, TreeID>,
    ) -> bool {
        if let Some(&known) = self.memo.get(&start) {
            return known;
        }
        let mut path: Vec<TreeID> = Vec::new();
        let mut on_path: std::collections::HashSet<TreeID> = std::collections::HashSet::new();
        let mut cur = start;
        let answer = loop {
            if let Some(&known) = self.memo.get(&cur) {
                break known;
            }
            if !on_path.insert(cur) {
                // Cycle: never reaches Root.
                break false;
            }
            path.push(cur);
            count_liveness_step();
            match step(cur) {
                Ok(answer) => break answer,
                Err(parent) => cur = parent,
            }
        };
        for tid in path {
            self.memo.insert(tid, answer);
        }
        answer
    }

    /// `true` iff `tid` is effectively live in the post-import `LoroTree`
    /// (not deleted itself and reachable from `TreeParentId::Root` through non-deleted ancestors).
    fn after(&mut self, tree: &LoroTree, tid: TreeID) -> bool {
        self.resolve(tid, |cur| {
            if tree.is_node_deleted(&cur).unwrap_or(true) {
                return Ok(false);
            }
            match tree.parent(cur) {
                Some(TreeParentId::Root) => Ok(true),
                Some(TreeParentId::Node(pid)) => Err(pid),
                _ => Ok(false),
            }
        })
    }

    /// `true` iff `tid` was effectively live immediately BEFORE this import
    /// (its pre-import ancestor chain reached `TreeParentId::Root`).
    fn before(&mut self, tree: &LoroTree, net_tree: &NetTreeMap, tid: TreeID) -> bool {
        self.resolve(tid, |cur| match loro_before_parent(tree, net_tree, cur) {
            Some(TreeParentId::Root) => Ok(true),
            Some(TreeParentId::Node(pid)) => Err(pid),
            _ => Ok(false),
        })
    }
}

/// Returns `tid`'s direct parent immediately BEFORE this import, combining `net_tree`'s
/// pre-import `before_pos` for touched nodes with `tree.parent(tid)` for untouched nodes.
fn loro_before_parent(tree: &LoroTree, net_tree: &NetTreeMap, tid: TreeID) -> Option<TreeParentId> {
    if let Some((before_pos, _)) = net_tree.get(&tid) {
        before_pos.map(|(p, _)| p)
    } else {
        tree.parent(tid)
    }
}

fn build_loro_import_effects(
    doc: &LoroDoc,
    tid_cache: &mut BTreeMap<TreeID, EntityId>,
    captured: LoroImportEvents,
) -> (BTreeSet<EntityId>, EffectSet) {
    let tree = doc.get_tree("nodes");
    let mut changed = BTreeSet::new();
    let mut effects = EffectSet::default();
    let mut seen: BTreeSet<(EntityId, EffectKind)> = BTreeSet::new();
    let mut created_or_deleted = BTreeSet::new();

    // Fold tree events per TreeID into a net `(before, after)` transition, adjusting each
    // recorded `before` slot across subsequent sibling creates/deletes/moves under the same
    // parent so deleting or inserting an earlier sibling never causes a false `NodeMove`, and
    // no-op round-trips (`X -> Q -> X`) or cycle replays (`before == after`) emit nothing.
    //
    // A node's recorded `before` parent never changes after its first event, so the slots
    // are indexed by that parent: each event only revisits the slots under the parent it
    // removes from or inserts into, never every node the import touched. K events under ONE
    // parent still cost O(K^2) slot updates (each shifts every recorded sibling slot); K is
    // bounded by the events of a single import.
    let mut net_tree: NetTreeMap = BTreeMap::new();
    let mut before_by_parent: std::collections::HashMap<TreeParentId, Vec<TreeID>> =
        std::collections::HashMap::new();
    let mut saw_create_or_delete: BTreeSet<TreeID> = BTreeSet::new();
    for (tid, action) in captured.tree_items {
        let (step_before, step_after) = match action {
            TreeExternalDiff::Create { parent, index, .. } => {
                saw_create_or_delete.insert(tid);
                (None, Some((parent, index)))
            }
            TreeExternalDiff::Delete {
                old_parent,
                old_index,
            } => {
                saw_create_or_delete.insert(tid);
                (Some((old_parent, old_index)), None)
            }
            TreeExternalDiff::Move {
                parent,
                index,
                old_parent,
                old_index,
                ..
            } => (Some((old_parent, old_index)), Some((parent, index))),
        };
        match net_tree.entry(tid) {
            std::collections::btree_map::Entry::Occupied(mut slot) => {
                slot.get_mut().1 = step_after;
            }
            std::collections::btree_map::Entry::Vacant(slot) => {
                slot.insert((step_before, step_after));
                if let Some((p, _)) = step_before {
                    before_by_parent.entry(p).or_default().push(tid);
                }
            }
        }

        // Project every other node's original `before` slot forward through this step's
        // sibling removal/insertion so `before` and `after` are compared in the same post-batch
        // coordinate frame (relative order among surviving siblings).
        if let Some((rm_p, rm_idx)) = step_before {
            for other in before_by_parent.get(&rm_p).into_iter().flatten() {
                if *other == tid {
                    continue;
                }
                if let Some((Some((_, idx)), _)) = net_tree.get_mut(other) {
                    if rm_idx < *idx {
                        *idx = idx.saturating_sub(1);
                    }
                }
            }
        }
        if let Some((ins_p, ins_idx)) = step_after {
            for other in before_by_parent.get(&ins_p).into_iter().flatten() {
                if *other == tid {
                    continue;
                }
                if let Some((Some((_, idx)), _)) = net_tree.get_mut(other) {
                    if ins_idx <= *idx {
                        *idx = idx.saturating_add(1);
                    }
                }
            }
        }
    }

    // Liveness before and after this import is memoized across every query below, and
    // descendant walks share one visited set, so the whole pass is O(nodes the import
    // touched or revived) rather than O(touched x depth).
    let mut after_live = LivenessMemo::default();
    let mut before_live = LivenessMemo::default();
    let mut visited_desc: BTreeSet<TreeID> = BTreeSet::new();

    for (&tid, &(before_pos, after_pos)) in &net_tree {
        let Some(entity) = resolve_tree_meta_entity(&tree, tid_cache, tid) else {
            continue;
        };
        // Mark `created_or_deleted` whenever ANY step for `tid` was Create or Delete,
        // including net `(None, None)` (`create -> attr -> delete` in one import), so
        // transient attribute writes never leak as visible `AttrWrite`.
        if saw_create_or_delete.contains(&tid) {
            created_or_deleted.insert(entity);
        }

        let was_live = before_live.before(&tree, &net_tree, tid);
        let now_live = after_live.after(&tree, tid);
        match (was_live, now_live) {
            (false, true) => {
                created_or_deleted.insert(entity);
                changed.insert(entity);
                if seen.insert((entity, EffectKind::NodeCreate)) {
                    effects.push(Effect {
                        entity,
                        kind: EffectKind::NodeCreate,
                        field: None,
                        shadowed: false,
                    });
                }
                // Walk live descendants that also transitioned from hidden/deleted to live
                // (e.g. reviving a deleted ancestor or moving a subtree out from under a
                // deleted parent, where Loro only emits a tree event for the moved/revived root).
                // Nodes with their own tree event are handled by this loop, and a subtree that
                // was already live before the import is skipped whole.
                let mut stack: Vec<TreeID> =
                    tree.children(TreeParentId::Node(tid)).unwrap_or_default();
                while let Some(desc_tid) = stack.pop() {
                    if net_tree.contains_key(&desc_tid) || !visited_desc.insert(desc_tid) {
                        continue;
                    }
                    if !after_live.after(&tree, desc_tid) {
                        continue;
                    }
                    if before_live.before(&tree, &net_tree, desc_tid) {
                        continue;
                    }
                    if let Some(desc_entity) = resolve_tree_meta_entity(&tree, tid_cache, desc_tid)
                    {
                        created_or_deleted.insert(desc_entity);
                        changed.insert(desc_entity);
                        if seen.insert((desc_entity, EffectKind::NodeCreate)) {
                            effects.push(Effect {
                                entity: desc_entity,
                                kind: EffectKind::NodeCreate,
                                field: None,
                                shadowed: false,
                            });
                        }
                    }
                    if let Some(grand_children) = tree.children(TreeParentId::Node(desc_tid)) {
                        stack.extend(grand_children);
                    }
                }
            }
            (true, false) => {
                created_or_deleted.insert(entity);
                // Root-only subtree-delete contract: suppress `NodeDelete` when the node's
                // pre-import parent also disappeared (became non-live) in the same import.
                let parent_also_deleted = match before_pos {
                    Some((TreeParentId::Node(pid), _)) => !after_live.after(&tree, pid),
                    _ => false,
                };
                if !parent_also_deleted {
                    changed.insert(entity);
                    if seen.insert((entity, EffectKind::NodeDelete)) {
                        effects.push(Effect {
                            entity,
                            kind: EffectKind::NodeDelete,
                            field: None,
                            shadowed: false,
                        });
                    }
                }
            }
            (true, true) => {
                if before_pos != after_pos {
                    changed.insert(entity);
                    if seen.insert((entity, EffectKind::NodeMove)) {
                        effects.push(Effect {
                            entity,
                            kind: EffectKind::NodeMove,
                            field: None,
                            shadowed: false,
                        });
                    }
                }
            }
            (false, false) => {
                created_or_deleted.insert(entity);
            }
        }
    }

    for tid in captured.attr_tree_ids {
        let Some(entity) = resolve_tree_meta_entity(&tree, tid_cache, tid) else {
            continue;
        };
        if created_or_deleted.contains(&entity) || !after_live.after(&tree, tid) {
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

    for entity in captured.text_entities {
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

    for entity in captured.list_entities {
        changed.insert(entity);
        if seen.insert((entity, EffectKind::ListEdit)) {
            effects.push(Effect {
                entity,
                kind: EffectKind::ListEdit,
                field: None,
                shadowed: false,
            });
        }
    }

    (changed, effects)
}

/// Resolve shadowed writes directly from each newly integrated op's `ContainerID` in O(edit).
///
/// Uses direct `TreeID` metadata lookups rather than scanning the entire tree or projecting the doc.
/// Never emits synthetic fallback effects for unresolved containers.
fn detect_shadowed_loro_writes(
    doc: &LoroDoc,
    tid_cache: &mut BTreeMap<TreeID, EntityId>,
    before_vv: &VersionVector,
    after_vv: &VersionVector,
    changed: &BTreeSet<EntityId>,
) -> Vec<Effect> {
    let mut out = Vec::new();
    let Ok(schema) = doc.export_json_updates_without_peer_compression(before_vv, after_vv) else {
        return out;
    };
    let Ok(json) = serde_json::to_value(&schema) else {
        return out;
    };
    let Some(changes) = json.get("changes").and_then(|v| v.as_array()) else {
        return out;
    };

    let tree = doc.get_tree("nodes");
    let mut after_live = LivenessMemo::default();
    let mut seen: BTreeSet<(EntityId, EffectKind, Option<String>)> = BTreeSet::new();
    for change in changes {
        let Some(ops) = change.get("ops").and_then(|v| v.as_array()) else {
            continue;
        };
        for op in ops {
            let Some(cid) = op.get("container").and_then(|c| c.as_str()) else {
                continue;
            };
            // 0. Root movable tree `cid:root-nodes:Tree` (losing concurrent move/delete).
            if cid == "cid:root-nodes:Tree" {
                if let Some(content) = op.get("content") {
                    let op_type = content.get("type").and_then(|t| t.as_str());
                    if let Some(target_str) = content.get("target").and_then(|t| t.as_str()) {
                        if let Ok(tid) = TreeID::try_from(target_str) {
                            if let Some(entity) = resolve_tree_meta_entity(&tree, tid_cache, tid) {
                                if !changed.contains(&entity) {
                                    let kind = match op_type {
                                        Some("delete") => EffectKind::NodeDelete,
                                        Some("create") => EffectKind::NodeCreate,
                                        _ => EffectKind::NodeMove,
                                    };
                                    if seen.insert((entity, kind, None)) {
                                        out.push(Effect {
                                            entity,
                                            kind,
                                            field: None,
                                            shadowed: true,
                                        });
                                    }
                                }
                            }
                        }
                    }
                }
                continue;
            }
            // 1. Node metadata map op (direct O(1) TreeID lookup from ContainerID).
            if let Some(tid) = parse_loro_tree_meta_cid(cid) {
                if let Some(entity) = resolve_tree_meta_entity(&tree, tid_cache, tid) {
                    if let Ok(meta) = tree.get_meta(tid) {
                        if let Some(content) = op.get("content") {
                            if let Some(key) = content.get("key").and_then(|k| k.as_str()) {
                                if let Some(attr) = key.strip_prefix("attr:") {
                                    let written = content.get("value").and_then(|v| v.as_str());
                                    let current = if !after_live.after(&tree, tid) {
                                        None
                                    } else {
                                        match meta.get(key) {
                                            Some(ValueOrContainer::Value(LoroValue::String(s))) => {
                                                Some(s.as_ref().to_string())
                                            }
                                            _ => None,
                                        }
                                    };
                                    if !changed.contains(&entity) || written != current.as_deref() {
                                        let field = Some(attr.to_string());
                                        if seen.insert((
                                            entity,
                                            EffectKind::AttrWrite,
                                            field.clone(),
                                        )) {
                                            out.push(Effect {
                                                entity,
                                                kind: EffectKind::AttrWrite,
                                                field,
                                                shadowed: true,
                                            });
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                continue;
            }
            // 2. Root text container `cid:root-text:<uuid>:Text`.
            if let Some(rest) = cid
                .strip_prefix("cid:root-text:")
                .and_then(|r| r.strip_suffix(":Text"))
            {
                if let Ok(uuid) = Uuid::parse_str(rest) {
                    let entity = EntityId(uuid);
                    if !changed.contains(&entity)
                        && seen.insert((entity, EffectKind::TextEdit, None))
                    {
                        out.push(Effect {
                            entity,
                            kind: EffectKind::TextEdit,
                            field: None,
                            shadowed: true,
                        });
                    }
                }
                continue;
            }
            // 3. Root list container `cid:root-list:<uuid>:MovableList`.
            if let Some(rest) = cid
                .strip_prefix("cid:root-list:")
                .and_then(|r| r.strip_suffix(":MovableList"))
            {
                if let Ok(uuid) = Uuid::parse_str(rest) {
                    let entity = EntityId(uuid);
                    if !changed.contains(&entity)
                        && seen.insert((entity, EffectKind::ListEdit, None))
                    {
                        out.push(Effect {
                            entity,
                            kind: EffectKind::ListEdit,
                            field: None,
                            shadowed: true,
                        });
                    }
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod import_cost_tests {
    use super::*;
    use maktab_protocol::collab::COLLAB_SCHEMA_VERSION;

    fn engine(doc: DocumentId, peer: u64) -> LoroEngine {
        LoroEngine::new(EngineConfig {
            doc_id: doc,
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            peer: PeerId(peer),
            manifest: Digest([0x42; 32]),
        })
        .expect("loro engine")
    }

    /// Importing a deep chain costs ancestor steps linear in the chain, not quadratic:
    /// liveness is memoized and descendant walks share one visited set.
    #[test]
    fn loro_deep_chain_import_effects_cost_is_linear() {
        const DEPTH: u128 = 10_000;
        let doc = DocumentId(Uuid::from_u128(0x5010_9901));
        // Build the chain on a bare Loro doc with the engine's node layout: going through
        // `transact` would spend the time on local intent lookups, not on the import under test.
        let writer = LoroDoc::new();
        writer.set_peer_id(41).expect("peer id");
        let tree = writer.get_tree("nodes");
        tree.enable_fractional_index(0);
        let mut parent = TreeParentId::Root;
        for n in 0..DEPTH {
            let tid = tree.create(parent).expect("create chain node");
            let meta = tree.get_meta(tid).expect("meta");
            meta.insert("entity_id", Uuid::from_u128(0xE0C0_0000 + n).to_string())
                .expect("entity id");
            meta.insert("node_kind", "section").expect("node kind");
            parent = TreeParentId::Node(tid);
        }
        writer.commit();
        let raw = writer
            .export(ExportMode::all_updates())
            .expect("export chain");

        let mut reader = engine(doc, 42);
        LIVENESS_STEPS.with(|c| c.set(0));
        let started = std::time::Instant::now();
        let applied = reader.import(&raw).expect("import chain");
        let elapsed = started.elapsed();
        let steps = LIVENESS_STEPS.with(|c| c.get());

        let creates = applied
            .effects
            .effects
            .iter()
            .filter(|e| e.kind == EffectKind::NodeCreate && !e.shadowed)
            .count();
        assert_eq!(creates as u128, DEPTH);
        // Each node is walked at most once per memo (before + after, plus the shadow pass).
        assert!(
            steps <= 4 * DEPTH as u64,
            "liveness walked {steps} ancestor steps for a {DEPTH}-deep chain"
        );
        assert!(
            elapsed < std::time::Duration::from_secs(20),
            "deep-chain import took {elapsed:?}"
        );
    }
}
