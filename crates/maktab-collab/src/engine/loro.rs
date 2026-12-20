//! Primary `CollabEngine` adapter backed by Loro `=1.21.1` (`Codec::LoroV1`).

use crate::engine::{
    build_visible_effects, validate_intent_read_only, validate_local_origin, validate_stamp_compat,
    CollabEngine, EngineConfig, IntentQuery, PreparedKind, PreparedTransaction, Result,
};
use crate::identity::mint_op_id;
use crate::semantic::{coalesce_runs, RichTextRun, SemanticDoc, SemanticListItem, SemanticNode};
use crate::undo::ScopedUndoTracker;
use loro::{
    CommitOptions, ContainerTrait, ExpandType, ExportMode, Frontiers, LoroDoc, LoroTree, LoroValue,
    StyleConfig, StyleConfigMap, TextDelta, TreeID, TreeParentId, UndoManager, ValueOrContainer,
    VersionVector,
};
use maktab_protocol::collab::{
    Applied, Batch, Checkpoint, Codec, CollabError, CorruptInputCode, Cut, Digest, Effect,
    EffectKind, EntityId, Intent, IntentErrorCode, LocalOrigin, PeerId, Stamp, UndoBlockReason,
    MAX_UPDATE_FRAME_BYTES,
};
use maktab_protocol::DocumentId;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

const EXCLUDED_ORIGIN_PREFIX: &str = "maktab:excluded:";
const LOCAL_ORIGIN_PREFIX: &str = "maktab:local:";

struct LoroShadow {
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
    undo_tracker: ScopedUndoTracker,
    undo_mgr: UndoManager,
    doc: LoroDoc,
    shadow: LoroShadow,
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
        let undo_mgr = init_undo_manager(&doc);
        let shadow_doc = init_loro_doc(config.peer)?;
        let shadow_undo = init_undo_manager(&shadow_doc);
        Ok(Self {
            doc_id: config.doc_id,
            schema: config.schema,
            epoch: config.epoch,
            peer: config.peer,
            manifest: config.manifest,
            min_op_seq: 0,
            undo_tracker: ScopedUndoTracker::new(config.epoch),
            undo_mgr,
            doc,
            shadow: LoroShadow {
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

    fn has_pending_updates(&self) -> bool {
        self.doc.export_pending_updates().ok().flatten().is_some()
    }

    fn pending_count_metric(&self) -> u64 {
        u64::from(self.has_pending_updates())
    }

    fn next_op_seq(&self, post_engine_clock: u64) -> u64 {
        post_engine_clock.max(self.min_op_seq.saturating_add(1))
    }

    fn ensure_shadow_synced(&mut self) -> Result<()> {
        if !self.shadow.dirty {
            return Ok(());
        }
        let fresh = self.doc.fork();
        fresh
            .set_peer_id(self.peer.0)
            .map_err(|_| CollabError::ReusedPeer { peer: self.peer })?;
        fresh.config_text_style(default_text_styles());
        fresh.get_tree("nodes").enable_fractional_index(0);
        let fresh_undo = init_undo_manager(&fresh);
        self.shadow.doc = fresh;
        self.shadow.undo_mgr = fresh_undo;
        self.shadow.dirty = false;
        self.shadow.staged = None;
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

fn init_undo_manager(doc: &LoroDoc) -> UndoManager {
    let mut mgr = UndoManager::new(doc);
    // Disable time-based merging and use explicit `group_start()` / `group_end()` keyed by
    // `LocalOrigin::action_group` so distinct groups never merge regardless of wall-clock speed.
    mgr.set_merge_interval(0);
    mgr.add_exclude_origin_prefix(EXCLUDED_ORIGIN_PREFIX);
    mgr
}

fn peer_clock_from_vv(vv: &VersionVector, peer: PeerId) -> u64 {
    vv.get(&peer.0).copied().unwrap_or(0).max(0) as u64
}

impl CollabEngine for LoroEngine {
    fn stamp(&self) -> Stamp {
        Stamp {
            codec: Codec::LoroV1,
            schema: self.schema,
            epoch: self.epoch,
            vector: self.doc.oplog_vv().encode(),
            frontier: self.doc.oplog_frontiers().encode(),
        }
    }

    fn prepare_transact(
        &mut self,
        origin: LocalOrigin,
        intent: Intent,
    ) -> Result<PreparedTransaction> {
        validate_local_origin(self.doc_id, self.peer, origin)?;
        validate_intent_read_only(&LoroIntentQuery { doc: &self.doc }, &intent)?;
        self.ensure_shadow_synced()?;

        let base_stamp = self.stamp();
        let base_vv = self.doc.oplog_vv();

        let origin_tag = if origin.source.is_undoable() {
            let (account_reset, new_group) = self.undo_tracker.preview_local_edit(origin);
            if account_reset {
                self.shadow.undo_mgr.group_end();
                self.shadow.undo_mgr.clear();
            }
            if new_group {
                self.shadow.undo_mgr.group_end();
                let _ = self.shadow.undo_mgr.group_start();
            }
            format!("{LOCAL_ORIGIN_PREFIX}{}", origin.action_group)
        } else {
            self.shadow.undo_mgr.group_end();
            format!("{EXCLUDED_ORIGIN_PREFIX}{}", origin.source.as_str())
        };

        if let Err(err) = apply_intent(&self.shadow.doc, &intent) {
            self.shadow.dirty = true;
            self.shadow.staged = None;
            return Err(err);
        }
        self.shadow
            .doc
            .commit_with(CommitOptions::new().origin(&origin_tag));

        let raw = self
            .shadow
            .doc
            .export(ExportMode::updates(&base_vv))
            .map_err(|_| CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            })?;
        let post_engine_clock = peer_clock_from_vv(&self.shadow.doc.oplog_vv(), self.peer);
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

        if let Some(ref staged) = self.shadow.staged {
            if staged.kind == PreparedKind::Undo && self.matches_live_base(&staged.batch.base)? {
                let mut reused = staged.clone();
                reused.origin = origin;
                return Ok(reused);
            }
        }

        self.ensure_shadow_synced()?;
        let base_stamp = self.stamp();
        let base_vv = self.doc.oplog_vv();
        self.shadow.undo_mgr.group_end();
        let undone = self
            .shadow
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
            .shadow
            .doc
            .export(ExportMode::updates(&base_vv))
            .map_err(|_| CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            })?;
        let post_engine_clock = peer_clock_from_vv(&self.shadow.doc.oplog_vv(), self.peer);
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

        if let Some(ref staged) = self.shadow.staged {
            if staged.kind == PreparedKind::Redo && self.matches_live_base(&staged.batch.base)? {
                let mut reused = staged.clone();
                reused.origin = origin;
                return Ok(reused);
            }
        }

        self.ensure_shadow_synced()?;
        let base_stamp = self.stamp();
        let base_vv = self.doc.oplog_vv();
        self.shadow.undo_mgr.group_end();
        let redone = self
            .shadow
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
            .shadow
            .doc
            .export(ExportMode::updates(&base_vv))
            .map_err(|_| CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            })?;
        let post_engine_clock = peer_clock_from_vv(&self.shadow.doc.oplog_vv(), self.peer);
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
        validate_stamp_compat(Codec::LoroV1, self.schema, self.epoch, &prepared.batch.base)?;
        let expected_vv = VersionVector::decode(&prepared.batch.base.vector)
            .map_err(|_| CollabError::MissingBase)?;
        if self.doc.oplog_vv() != expected_vv {
            return Err(CollabError::MissingBase);
        }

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
                // Validate completely BEFORE touching live doc, undo_mgr, or undo_tracker.
                validate_intent_read_only(&LoroIntentQuery { doc: &self.doc }, &intent)?;

                let origin_tag = if origin.source.is_undoable() {
                    let (account_reset, new_group) = self.undo_tracker.preview_local_edit(origin);
                    if account_reset {
                        self.undo_mgr.group_end();
                        self.undo_mgr.clear();
                    }
                    if new_group {
                        self.undo_mgr.group_end();
                        let _ = self.undo_mgr.group_start();
                    }
                    format!("{LOCAL_ORIGIN_PREFIX}{}", origin.action_group)
                } else {
                    self.undo_mgr.group_end();
                    format!("{EXCLUDED_ORIGIN_PREFIX}{}", origin.source.as_str())
                };

                apply_intent(&self.doc, &intent)?;
                self.doc
                    .commit_with(CommitOptions::new().origin(&origin_tag));

                let actual_clock = peer_clock_from_vv(&self.doc.oplog_vv(), self.peer);
                let actual_raw =
                    self.doc
                        .export(ExportMode::updates(&expected_vv))
                        .map_err(|_| CollabError::CorruptInput {
                            code: CorruptInputCode::InvalidUpdateBytes,
                        })?;
                if actual_clock != prepared.post_engine_clock || actual_raw != prepared.batch.raw {
                    return Err(CollabError::MissingBase);
                }

                // Update undo tracker ONLY AFTER live apply + delta verification succeed.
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
                let current_doc = self.project()?;
                self.undo_tracker
                    .validate_undo(origin, self.epoch, &current_doc)?;
                self.undo_mgr.group_end();
                let undone = self.undo_mgr.undo().map_err(|_| CollabError::BlockedUndo {
                    reason: UndoBlockReason::EmptyStack,
                })?;
                if !undone {
                    return Err(CollabError::BlockedUndo {
                        reason: UndoBlockReason::EmptyStack,
                    });
                }
                let actual_clock = peer_clock_from_vv(&self.doc.oplog_vv(), self.peer);
                let actual_raw =
                    self.doc
                        .export(ExportMode::updates(&expected_vv))
                        .map_err(|_| CollabError::CorruptInput {
                            code: CorruptInputCode::InvalidUpdateBytes,
                        })?;
                if actual_clock != prepared.post_engine_clock || actual_raw != prepared.batch.raw {
                    return Err(CollabError::MissingBase);
                }
                let _ = self.undo_tracker.on_undo_committed();
                self.min_op_seq = self.next_op_seq(actual_clock);
                self.shadow.staged = None;
                self.shadow.dirty = !matches_staged;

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
                self.undo_tracker.validate_redo(origin, self.epoch)?;
                self.undo_mgr.group_end();
                let redone = self.undo_mgr.redo().map_err(|_| CollabError::BlockedUndo {
                    reason: UndoBlockReason::EmptyStack,
                })?;
                if !redone {
                    return Err(CollabError::BlockedUndo {
                        reason: UndoBlockReason::EmptyStack,
                    });
                }
                let actual_clock = peer_clock_from_vv(&self.doc.oplog_vv(), self.peer);
                let actual_raw =
                    self.doc
                        .export(ExportMode::updates(&expected_vv))
                        .map_err(|_| CollabError::CorruptInput {
                            code: CorruptInputCode::InvalidUpdateBytes,
                        })?;
                if actual_clock != prepared.post_engine_clock || actual_raw != prepared.batch.raw {
                    return Err(CollabError::MissingBase);
                }
                let _ = self.undo_tracker.on_redo_committed();
                self.min_op_seq = self.next_op_seq(actual_clock);
                self.shadow.staged = None;
                self.shadow.dirty = !matches_staged;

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
        if raw.is_empty() {
            return Err(CollabError::CorruptInput {
                code: CorruptInputCode::EmptyPayload,
            });
        }
        if raw.len() > MAX_UPDATE_FRAME_BYTES {
            return Err(CollabError::BudgetExceeded);
        }

        // Validate incoming bytes on a disposable fork so corrupt bytes never mutate live state.
        let scratch = self.doc.fork();
        scratch.config_text_style(default_text_styles());
        scratch
            .import_with(raw, "maktab:excluded:remote_probe")
            .map_err(|_| CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            })?;

        let before_vv = self.doc.oplog_vv();
        let before_doc = self.project()?;

        let status = self
            .doc
            .import_with(raw, "maktab:excluded:remote")
            .map_err(|_| CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            })?;

        // Remote changes always break local undo capture.
        self.undo_tracker.break_capture();
        self.undo_mgr.group_end();
        self.shadow.staged = None;
        if !self.shadow.dirty {
            if self
                .shadow
                .doc
                .import_with(raw, "maktab:excluded:remote")
                .is_ok()
            {
                self.shadow.undo_mgr.group_end();
            } else {
                self.shadow.dirty = true;
            }
        }

        let after_vv = self.doc.oplog_vv();
        let after_doc = self.project()?;
        let changed = after_doc.dirty_entities(&before_doc);
        let mut effects = build_visible_effects(&before_doc, &after_doc, &changed);

        // Resolve shadowed writes directly from each imported op's ContainerID (no fallback).
        if after_vv != before_vv {
            for shadowed in
                detect_shadowed_loro_writes(&self.doc, &before_vv, &after_vv, &after_doc, &changed)
            {
                effects.push(shadowed);
            }
        }

        let pending = status.pending.is_some() || self.has_pending_updates();
        let outcome = if pending { "pending" } else { "imported" };
        tracing::info!(
            name: "engine.import",
            codec = Codec::LoroV1.as_str(),
            schema = u64::from(self.schema),
            epoch = u64::from(self.epoch),
            pending_count = u64::from(pending),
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
        let (snapshot, pending) = match cut {
            Cut::Full => {
                let snap = self.doc.export(ExportMode::Snapshot).map_err(|_| {
                    CollabError::CorruptInput {
                        code: CorruptInputCode::InvalidUpdateBytes,
                    }
                })?;
                let pend =
                    self.doc
                        .export_pending_updates()
                        .map_err(|_| CollabError::CorruptInput {
                            code: CorruptInputCode::InvalidUpdateBytes,
                        })?;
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
        if let Some(ref pending_bytes) = cp.pending {
            fresh
                .import_with(pending_bytes, "maktab:excluded:restore_pending")
                .map_err(|_| CollabError::CorruptInput {
                    code: CorruptInputCode::InvalidUpdateBytes,
                })?;
        }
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
        let fresh_undo = init_undo_manager(&fresh);
        let shadow_doc = fresh.fork();
        shadow_doc
            .set_peer_id(self.peer.0)
            .map_err(|_| CollabError::ReusedPeer { peer: self.peer })?;
        shadow_doc.config_text_style(default_text_styles());
        shadow_doc.get_tree("nodes").enable_fractional_index(0);
        let shadow_undo = init_undo_manager(&shadow_doc);
        let restored_clock = peer_clock_from_vv(&fresh.oplog_vv(), self.peer);
        self.doc = fresh;
        self.undo_mgr = fresh_undo;
        self.shadow = LoroShadow {
            undo_mgr: shadow_undo,
            doc: shadow_doc,
            dirty: false,
            staged: None,
        };
        self.min_op_seq = self.min_op_seq.max(restored_clock);
        self.undo_tracker.reset_for_epoch(self.epoch);
        self.manifest = cp.manifest;
        Ok(())
    }

    fn project(&self) -> Result<SemanticDoc> {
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
    for tid in tree.nodes() {
        if tree.is_node_deleted(&tid).unwrap_or(true) {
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

    // Project all registered rich-text containers.
    let texts_reg = doc.get_map("texts_registry");
    for key in texts_reg.keys() {
        if let Ok(uuid) = Uuid::parse_str(key.as_str()) {
            let entity_id = EntityId(uuid);
            let text = doc.get_text(format!("text:{uuid}"));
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
            if !merged.is_empty() || sem.nodes.contains_key(&entity_id) {
                sem.texts.insert(entity_id, merged);
            }
        }
    }

    // Project all registered movable lists.
    let lists_reg = doc.get_map("lists_registry");
    for key in lists_reg.keys() {
        if let Ok(uuid) = Uuid::parse_str(key.as_str()) {
            let list_id = EntityId(uuid);
            let list = doc.get_movable_list(format!("list:{uuid}"));
            let mut items = Vec::with_capacity(list.len());
            for idx in 0..list.len() {
                if let Some(ValueOrContainer::Value(LoroValue::String(s))) = list.get(idx) {
                    if let Some(item) = decode_list_item(s.as_ref()) {
                        items.push(item);
                    }
                }
            }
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

/// Resolve shadowed writes directly from each newly integrated op's `ContainerID`.
///
/// Never emits synthetic fallback effects for unresolved containers.
fn detect_shadowed_loro_writes(
    doc: &LoroDoc,
    before_vv: &VersionVector,
    after_vv: &VersionVector,
    after_doc: &SemanticDoc,
    changed: &[EntityId],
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

    // Map every live (and tombstoned) tree node's meta ContainerID -> its exact EntityId.
    let tree = doc.get_tree("nodes");
    let mut meta_cid_to_entity: BTreeMap<String, EntityId> = BTreeMap::new();
    for tid in tree.nodes() {
        if let Ok(meta) = tree.get_meta(tid) {
            if let Some(ValueOrContainer::Value(LoroValue::String(s))) = meta.get("entity_id") {
                if let Ok(uuid) = Uuid::parse_str(s.as_ref()) {
                    meta_cid_to_entity.insert(meta.id().to_string(), EntityId(uuid));
                }
            }
        }
    }

    let mut seen: BTreeSet<(EntityId, EffectKind, Option<String>)> = BTreeSet::new();
    for change in changes {
        let Some(ops) = change.get("ops").and_then(|v| v.as_array()) else {
            continue;
        };
        for op in ops {
            let Some(cid) = op.get("container").and_then(|c| c.as_str()) else {
                continue;
            };
            // 1. Node metadata map op (exact ContainerID match).
            if let Some(&entity) = meta_cid_to_entity.get(cid) {
                if let Some(content) = op.get("content") {
                    if let Some(key) = content.get("key").and_then(|k| k.as_str()) {
                        if let Some(attr) = key.strip_prefix("attr:") {
                            let written = content.get("value").and_then(|v| v.as_str());
                            let current = after_doc
                                .nodes
                                .get(&entity)
                                .and_then(|n| n.attrs.get(attr))
                                .map(String::as_str);
                            if !changed.contains(&entity) || written != current {
                                let field = Some(attr.to_string());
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
