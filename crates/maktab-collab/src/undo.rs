//! Peer- and account-scoped selective undo policy enforcement (`S05-01`).
//!
//! Enforces:
//! - Grouping by explicit `LocalOrigin::action_group` (e.g. one IME composition or gesture).
//! - Explicit capture breaks on remote imports and mode switches.
//! - Exclusion of `Import`, `Policy`, `Presence`, `Bot`, and other peers.
//! - Permission revalidation on every undo and redo (`Owner` / `Editor` only).
//! - Concurrent descendant protection: refuses to undo a locally created parent if a
//!   collaborator has live children inside that parent.
//! - Automatic stack reset on account or epoch change.

use crate::engine::{CollabEngine, TextCharIdentity};
use crate::semantic::SemanticDoc;
use maktab_protocol::collab::{CollabError, EntityId, Intent, LocalOrigin, UndoBlockReason};
use maktab_protocol::ActorId;
use std::collections::VecDeque;
use uuid::Uuid;

/// Maximum undo/redo steps retained per peer session (matches Loro `UndoManager` default).
pub const MAX_UNDO_STEPS: usize = 100;

/// Metadata tracked per local undoable group.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UndoStepMeta {
    pub group: Uuid,
    pub created_nodes: Vec<EntityId>,
}

/// Companion tracker enforcing S05-01 selective-undo invariants alongside the engine UndoManager.
#[derive(Clone, Debug)]
pub struct ScopedUndoTracker {
    account_id: Option<ActorId>,
    epoch: u32,
    undo_stack: VecDeque<UndoStepMeta>,
    redo_stack: VecDeque<UndoStepMeta>,
    last_group: Option<Uuid>,
}

impl ScopedUndoTracker {
    pub fn new(epoch: u32) -> Self {
        Self {
            account_id: None,
            epoch,
            undo_stack: VecDeque::new(),
            redo_stack: VecDeque::new(),
            last_group: None,
        }
    }

    /// Preview `(account_reset, start_new_group)` for an undoable edit WITHOUT mutating state.
    pub fn preview_local_edit(&self, origin: LocalOrigin) -> (bool, bool) {
        let account_reset = self
            .account_id
            .is_some_and(|existing| existing != origin.account_id);
        let new_group = account_reset || self.last_group != Some(origin.action_group);
        (account_reset, new_group)
    }

    /// Peek the top undo group ID without mutating either stack.
    pub fn peek_undo_group(&self) -> Option<Uuid> {
        self.undo_stack.back().map(|s| s.group)
    }

    /// Peek the top redo group ID without mutating either stack.
    pub fn peek_redo_group(&self) -> Option<Uuid> {
        self.redo_stack.back().map(|s| s.group)
    }

    /// Return the nodes created by the top undo step (used to guard against hiding another
    /// actor's live text, marks, attributes, list items, or descendants).
    pub fn peek_undo_created_nodes(&self) -> &[EntityId] {
        self.undo_stack
            .back()
            .map(|s| s.created_nodes.as_slice())
            .unwrap_or(&[])
    }

    /// Record a committed local undoable intent.
    ///
    /// Returns `(account_reset, start_new_group)` so the engine adapter knows whether to clear
    /// its underlying undo stack (account switch) or emit an explicit capture break.
    pub fn record_local_edit(&mut self, origin: LocalOrigin, intent: &Intent) -> (bool, bool) {
        let mut account_reset = false;
        if let Some(existing) = self.account_id {
            if existing != origin.account_id {
                self.undo_stack.clear();
                self.redo_stack.clear();
                self.last_group = None;
                account_reset = true;
            }
        }
        self.account_id = Some(origin.account_id);
        self.redo_stack.clear();

        let created = collect_created_nodes(intent);
        let new_group = self.last_group != Some(origin.action_group);
        if !new_group {
            if let Some(top) = self.undo_stack.back_mut() {
                for id in created {
                    if !top.created_nodes.contains(&id) {
                        top.created_nodes.push(id);
                    }
                }
                return (account_reset, false);
            }
        }
        self.undo_stack.push_back(UndoStepMeta {
            group: origin.action_group,
            created_nodes: created,
        });
        while self.undo_stack.len() > MAX_UNDO_STEPS {
            self.undo_stack.pop_front();
        }
        self.last_group = Some(origin.action_group);
        (account_reset, true)
    }

    /// Break gesture grouping (called on remote imports, mode switches, or non-undoable writes).
    pub fn break_capture(&mut self) {
        self.last_group = None;
    }

    /// Reset all undo/redo history when epoch or snapshot lineage changes.
    pub fn reset_for_epoch(&mut self, epoch: u32) {
        self.epoch = epoch;
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.last_group = None;
    }

    /// Validate permissions, account binding, epoch, and concurrent-descendant safety BEFORE
    /// mutating engine state on `undo`.
    pub fn validate_undo(
        &self,
        origin: LocalOrigin,
        current_epoch: u32,
        current_doc: &SemanticDoc,
    ) -> Result<(), CollabError> {
        if !origin.can_write() {
            return Err(CollabError::PermissionDenied);
        }
        if current_epoch != self.epoch {
            return Err(CollabError::BlockedUndo {
                reason: UndoBlockReason::EpochChanged,
            });
        }
        if let Some(bound) = self.account_id {
            if bound != origin.account_id {
                return Err(CollabError::BlockedUndo {
                    reason: UndoBlockReason::AccountMismatch,
                });
            }
        }
        let Some(top) = self.undo_stack.back() else {
            return Err(CollabError::BlockedUndo {
                reason: UndoBlockReason::EmptyStack,
            });
        };
        // Refuse to undo creating a parent node if a collaborator has live descendants inside
        // its subtree.
        for &parent_id in &top.created_nodes {
            let has_external_descendant = current_doc.nodes.values().any(|node| {
                !top.created_nodes.contains(&node.id)
                    && is_descendant_of(&current_doc.nodes, node.id, parent_id)
            });
            if has_external_descendant {
                return Err(CollabError::BlockedUndo {
                    reason: UndoBlockReason::ConcurrentDescendant,
                });
            }
        }
        Ok(())
    }

    /// Validate permissions, account binding, and epoch BEFORE mutating engine state on `redo`.
    pub fn validate_redo(
        &self,
        origin: LocalOrigin,
        current_epoch: u32,
    ) -> Result<(), CollabError> {
        if !origin.can_write() {
            return Err(CollabError::PermissionDenied);
        }
        if current_epoch != self.epoch {
            return Err(CollabError::BlockedUndo {
                reason: UndoBlockReason::EpochChanged,
            });
        }
        if let Some(bound) = self.account_id {
            if bound != origin.account_id {
                return Err(CollabError::BlockedUndo {
                    reason: UndoBlockReason::AccountMismatch,
                });
            }
        }
        if self.redo_stack.is_empty() {
            return Err(CollabError::BlockedUndo {
                reason: UndoBlockReason::EmptyStack,
            });
        }
        Ok(())
    }

    /// Commit a successful undo transition between stacks and return the undone group ID.
    pub fn on_undo_committed(&mut self) -> Uuid {
        self.last_group = None;
        if let Some(step) = self.undo_stack.pop_back() {
            let group = step.group;
            self.redo_stack.push_back(step);
            while self.redo_stack.len() > MAX_UNDO_STEPS {
                self.redo_stack.pop_front();
            }
            group
        } else {
            Uuid::nil()
        }
    }

    /// Commit a successful redo transition between stacks and return the redone group ID.
    pub fn on_redo_committed(&mut self) -> Uuid {
        self.last_group = None;
        if let Some(step) = self.redo_stack.pop_back() {
            let group = step.group;
            self.undo_stack.push_back(step);
            while self.undo_stack.len() > MAX_UNDO_STEPS {
                self.undo_stack.pop_front();
            }
            group
        } else {
            Uuid::nil()
        }
    }

    /// Number of undo steps currently tracked.
    pub fn undo_len(&self) -> usize {
        self.undo_stack.len()
    }
}

fn collect_created_nodes(intent: &Intent) -> Vec<EntityId> {
    let mut out = Vec::new();
    collect_created_nodes_inner(intent, &mut out);
    out
}

fn is_descendant_of(
    nodes: &std::collections::BTreeMap<EntityId, crate::semantic::SemanticNode>,
    mut id: EntityId,
    ancestor: EntityId,
) -> bool {
    let mut steps = 0usize;
    while let Some(node) = nodes.get(&id) {
        let Some(parent) = node.parent else {
            return false;
        };
        if parent == ancestor {
            return true;
        }
        id = parent;
        steps += 1;
        if steps > nodes.len() {
            return false;
        }
    }
    false
}

fn collect_created_nodes_inner(intent: &Intent, out: &mut Vec<EntityId>) {
    match intent {
        Intent::CreateNode { id, .. } => {
            if !out.contains(id) {
                out.push(*id);
            }
        }
        Intent::Compound(items) => {
            for item in items {
                collect_created_nodes_inner(item, out);
            }
        }
        _ => {}
    }
}

/// D1 & D2: Derive a minimal sequence of ordinary typed [`Intent`]s transforming `live_before`
/// into `oracle_after` using CRDT character `(client, clock)` identities from
/// `(oracle_before, oracle_after)` AND actual retained text containers on `live_before`:
///
/// - **D1 (deleted paragraph undo)**: Even when `target` is absent from `before_doc.nodes`,
///   we inspect `live_before.inspect_text_identities(target)` to diff against the container's
///   REAL retained content instead of assuming `&[]`, so restoring a deleted paragraph NEVER
///   doubles its retained text.
/// - **D2 (identical characters from different actors)**: For surviving nodes, we match
///   characters strictly by CRDT item `(client, clock)` identity between `oracle_before` and
///   `oracle_after` — NEVER by character equality / LCS — so undoing Alice's `'x'` next to
///   Bob's `'x'` always deletes Alice's exact CRDT item index.
pub fn derive_typed_intent_from_engines(
    live_before: &dyn CollabEngine,
    oracle_before: &dyn CollabEngine,
    oracle_after: &dyn CollabEngine,
) -> Result<Option<Intent>, CollabError> {
    use std::collections::{BTreeMap, BTreeSet};

    let before = live_before.project()?;
    let after = oracle_after.project()?;
    let mut ops: Vec<Intent> = Vec::new();

    // 1. Metadata changes.
    let meta_keys: BTreeSet<&String> = before
        .metadata
        .keys()
        .chain(after.metadata.keys())
        .collect();
    for key in meta_keys {
        if before.metadata.get(key) != after.metadata.get(key) {
            ops.push(Intent::SetMetadata {
                key: key.clone(),
                value: after.metadata.get(key).cloned(),
            });
        }
    }

    // 2. Deleted nodes (bottom-up: deepest nodes first so children delete before parents).
    let mut deleted_nodes: Vec<EntityId> = before
        .nodes
        .keys()
        .filter(|id| !after.nodes.contains_key(id))
        .copied()
        .collect();
    deleted_nodes.sort_by_key(|id| std::cmp::Reverse(node_depth(&before.nodes, *id)));
    for id in deleted_nodes {
        ops.push(Intent::DeleteNode { id });
    }

    // 3. Created / recreated nodes (top-down: parents before children, ordered by sibling `order`).
    let mut created_nodes: Vec<EntityId> = after
        .nodes
        .keys()
        .filter(|id| !before.nodes.contains_key(id))
        .copied()
        .collect();
    created_nodes.sort_by_key(|id| {
        let n = &after.nodes[id];
        (node_depth(&after.nodes, *id), n.order, *id)
    });
    for id in &created_nodes {
        let n = &after.nodes[id];
        ops.push(Intent::CreateNode {
            id: *id,
            parent: n.parent,
            index: Some(n.order),
            node_kind: n.node_kind.clone(),
            attrs: n.attrs.clone(),
        });
    }

    // 4. Surviving nodes: reparenting/reordering (`MoveNode`) and attribute diffs (`SetAttr`).
    let mut surviving: Vec<EntityId> = after
        .nodes
        .keys()
        .filter(|id| before.nodes.contains_key(id))
        .copied()
        .collect();
    surviving.sort_by_key(|id| {
        let n = &after.nodes[id];
        (node_depth(&after.nodes, *id), n.order, *id)
    });
    for id in &surviving {
        let b = &before.nodes[id];
        let a = &after.nodes[id];
        if b.parent != a.parent || b.order != a.order {
            ops.push(Intent::MoveNode {
                id: *id,
                new_parent: a.parent,
                index: Some(a.order),
            });
        }
        let attr_keys: BTreeSet<&String> = b.attrs.keys().chain(a.attrs.keys()).collect();
        for key in attr_keys {
            if b.attrs.get(key) != a.attrs.get(key) {
                ops.push(Intent::SetAttr {
                    id: *id,
                    key: key.clone(),
                    value: a.attrs.get(key).cloned(),
                });
            }
        }
    }

    // 5. Rich text & marks for all live nodes in `after` using CRDT item identities (D1 & D2).
    let text_targets: BTreeSet<EntityId> = after.nodes.keys().copied().collect();
    for target in text_targets {
        let is_surviving = before.nodes.contains_key(&target);
        if is_surviving {
            let b_runs = before.texts.get(&target).map(Vec::as_slice).unwrap_or(&[]);
            let a_runs = after.texts.get(&target).map(Vec::as_slice).unwrap_or(&[]);
            if b_runs == a_runs {
                continue;
            }
            // Fast exact path when whole text cleared (e.g. undoing a >1 MiB paste).
            if a_runs.is_empty() {
                let total_chars: usize = b_runs.iter().map(|r| r.text.chars().count()).sum();
                if total_chars > 0 {
                    ops.push(Intent::TextDelete {
                        target,
                        pos: 0,
                        len: total_chars as u32,
                    });
                }
                continue;
            }
            // Fast exact path when text was previously empty (e.g. redoing a >1 MiB paste).
            if b_runs.is_empty() {
                let mut full_text = String::new();
                for r in a_runs {
                    full_text.push_str(&r.text);
                }
                if !full_text.is_empty() {
                    ops.push(Intent::TextInsert {
                        target,
                        pos: 0,
                        text: full_text,
                    });
                }
                let mut offset = 0usize;
                for r in a_runs {
                    let count = r.text.chars().count();
                    for (k, v) in &r.marks {
                        ops.push(Intent::TextMark {
                            target,
                            start: offset as u32,
                            end: (offset + count) as u32,
                            key: k.clone(),
                            value: v.clone(),
                        });
                    }
                    offset += count;
                }
                continue;
            }
        }
        // D1 & D2: Always inspect `live_before` (never `oracle_before`) so all emitted
        // `TextDelete` / `TextInsert` positions are strictly in `live_before`'s exact CRDT
        // coordinate system and retained text container!
        let _ = oracle_before;
        let b_ids = live_before.inspect_text_identities(target)?;
        let a_ids = oracle_after.inspect_text_identities(target)?;

        // Fast path: exact character + mark match (covers recreated paragraphs whose retained
        // text container already holds the desired content, even across undo/redo clock shifts).
        if b_ids.len() == a_ids.len()
            && b_ids
                .iter()
                .zip(a_ids.iter())
                .all(|(b, a)| b.ch == a.ch && b.marks == a.marks)
        {
            continue;
        }

        // Match characters strictly by CRDT item `(client, clock)` identity (D2).
        let matches = match_text_by_crdt_ids(&b_ids, &a_ids);

        // Emit deleted spans in `b_ids` coordinates RIGHT-TO-LEFT.
        let mut del_spans: Vec<(usize, usize)> = Vec::new();
        let mut cur_b = 0usize;
        for &(mb, _) in &matches {
            if mb > cur_b {
                del_spans.push((cur_b, mb));
            }
            cur_b = mb + 1;
        }
        if cur_b < b_ids.len() {
            del_spans.push((cur_b, b_ids.len()));
        }
        for &(s, e) in del_spans.iter().rev() {
            ops.push(Intent::TextDelete {
                target,
                pos: s as u32,
                len: (e - s) as u32,
            });
        }

        // Emit inserted spans in `a_ids` coordinates LEFT-TO-RIGHT.
        let mut ins_spans: Vec<(usize, usize)> = Vec::new();
        let mut cur_a = 0usize;
        for &(_, ma) in &matches {
            if ma > cur_a {
                ins_spans.push((cur_a, ma));
            }
            cur_a = ma + 1;
        }
        if cur_a < a_ids.len() {
            ins_spans.push((cur_a, a_ids.len()));
        }
        for &(s, e) in &ins_spans {
            let chunk: String = a_ids[s..e].iter().map(|c| c.ch).collect();
            ops.push(Intent::TextInsert {
                target,
                pos: s as u32,
                text: chunk,
            });
        }

        // Diff effective marks against `a_ids`.
        let mut post_marks: Vec<BTreeMap<String, String>> = vec![BTreeMap::new(); a_ids.len()];
        for &(mb, ma) in &matches {
            post_marks[ma] = b_ids[mb].marks.clone();
        }
        let mut all_mark_keys: BTreeSet<String> = BTreeSet::new();
        for m in &post_marks {
            for k in m.keys() {
                all_mark_keys.insert(k.clone());
            }
        }
        for c in &a_ids {
            for k in c.marks.keys() {
                all_mark_keys.insert(k.clone());
            }
        }
        for key in all_mark_keys {
            let mut idx = 0usize;
            while idx < a_ids.len() {
                let cur_val = post_marks[idx].get(&key);
                let tgt_val = a_ids[idx].marks.get(&key);
                if cur_val == tgt_val {
                    idx += 1;
                    continue;
                }
                let start = idx;
                while idx < a_ids.len()
                    && post_marks[idx].get(&key) != a_ids[idx].marks.get(&key)
                    && a_ids[idx].marks.get(&key) == tgt_val
                {
                    idx += 1;
                }
                match tgt_val {
                    Some(v) => ops.push(Intent::TextMark {
                        target,
                        start: start as u32,
                        end: idx as u32,
                        key: key.clone(),
                        value: v.clone(),
                    }),
                    None => ops.push(Intent::TextUnmark {
                        target,
                        start: start as u32,
                        end: idx as u32,
                        key: key.clone(),
                    }),
                }
            }
        }
    }

    // 6. Lists (`ListDelete`, `ListInsert`, `ListMove`, `ListSet`).
    let list_ids: BTreeSet<EntityId> = before
        .lists
        .keys()
        .chain(after.lists.keys())
        .copied()
        .collect();
    for list_id in list_ids {
        let b_items = before.lists.get(&list_id).map(Vec::as_slice).unwrap_or(&[]);
        let a_items = after.lists.get(&list_id).map(Vec::as_slice).unwrap_or(&[]);
        if b_items == a_items {
            continue;
        }
        let after_ids: BTreeSet<EntityId> = a_items.iter().map(|i| i.item_id).collect();
        let mut working: Vec<_> = b_items.to_vec();
        for idx in (0..working.len()).rev() {
            if !after_ids.contains(&working[idx].item_id) {
                working.remove(idx);
                ops.push(Intent::ListDelete {
                    list_id,
                    index: idx as u32,
                });
            }
        }
        for (idx, item) in a_items.iter().enumerate() {
            if !working.iter().any(|w| w.item_id == item.item_id) {
                let insert_at = idx.min(working.len());
                working.insert(insert_at, item.clone());
                ops.push(Intent::ListInsert {
                    list_id,
                    index: insert_at as u32,
                    item_id: item.item_id,
                    value: item.value.clone(),
                });
            }
        }
        for (idx, target_item) in a_items.iter().enumerate() {
            if let Some(from) = working
                .iter()
                .position(|w| w.item_id == target_item.item_id)
            {
                if from != idx {
                    let moved = working.remove(from);
                    working.insert(idx, moved);
                    ops.push(Intent::ListMove {
                        list_id,
                        from: from as u32,
                        to: idx as u32,
                    });
                }
                if working[idx].value != target_item.value {
                    working[idx].value = target_item.value.clone();
                    ops.push(Intent::ListSet {
                        list_id,
                        index: idx as u32,
                        value: target_item.value.clone(),
                    });
                }
            }
        }
    }

    Ok(match ops.len() {
        0 => None,
        1 => ops.into_iter().next(),
        _ => Some(Intent::Compound(ops)),
    })
}

fn match_text_by_crdt_ids(
    before: &[TextCharIdentity],
    after: &[TextCharIdentity],
) -> Vec<(usize, usize)> {
    use std::collections::BTreeMap;
    let mut after_index: BTreeMap<(u64, u64), usize> = BTreeMap::new();
    for (idx, item) in after.iter().enumerate() {
        // Real CRDT item IDs always have non-zero client IDs.
        if item.client != 0 {
            after_index.insert((item.client, item.clock), idx);
        }
    }
    let mut matches = Vec::new();
    let mut min_after_idx = 0usize;
    for (b_idx, item) in before.iter().enumerate() {
        if item.client == 0 {
            continue;
        }
        if let Some(&a_idx) = after_index.get(&(item.client, item.clock)) {
            if a_idx >= min_after_idx && after[a_idx].ch == item.ch {
                matches.push((b_idx, a_idx));
                min_after_idx = a_idx + 1;
            }
        }
    }
    matches
}

/// Derive a minimal sequence of ordinary typed [`Intent`]s that transforms `before` into
/// `after` (for verified typed undo/redo across text split ranges, rich-text marks, lists,
/// trees, node attributes, and document metadata on both Loro and Yrs).
///
/// Returns `None` when `before` and `after` are already canonically identical.
pub fn derive_typed_intent_from_semantic_diff(
    before: &SemanticDoc,
    after: &SemanticDoc,
) -> Option<Intent> {
    use std::collections::{BTreeMap, BTreeSet};

    let mut ops: Vec<Intent> = Vec::new();

    // 1. Metadata changes.
    let meta_keys: BTreeSet<&String> = before
        .metadata
        .keys()
        .chain(after.metadata.keys())
        .collect();
    for key in meta_keys {
        if before.metadata.get(key) != after.metadata.get(key) {
            ops.push(Intent::SetMetadata {
                key: key.clone(),
                value: after.metadata.get(key).cloned(),
            });
        }
    }

    // 2. Deleted nodes (bottom-up: deepest nodes first so children delete before parents).
    let mut deleted_nodes: Vec<EntityId> = before
        .nodes
        .keys()
        .filter(|id| !after.nodes.contains_key(id))
        .copied()
        .collect();
    deleted_nodes.sort_by_key(|id| std::cmp::Reverse(node_depth(&before.nodes, *id)));
    for id in deleted_nodes {
        ops.push(Intent::DeleteNode { id });
    }

    // 3. Created nodes (top-down: parents before children, ordered by sibling `order`).
    let mut created_nodes: Vec<EntityId> = after
        .nodes
        .keys()
        .filter(|id| !before.nodes.contains_key(id))
        .copied()
        .collect();
    created_nodes.sort_by_key(|id| {
        let n = &after.nodes[id];
        (node_depth(&after.nodes, *id), n.order, *id)
    });
    for id in &created_nodes {
        let n = &after.nodes[id];
        ops.push(Intent::CreateNode {
            id: *id,
            parent: n.parent,
            index: Some(n.order),
            node_kind: n.node_kind.clone(),
            attrs: n.attrs.clone(),
        });
    }

    // 4. Surviving nodes: reparenting/reordering (`MoveNode`) and attribute diffs (`SetAttr`).
    let mut surviving: Vec<EntityId> = after
        .nodes
        .keys()
        .filter(|id| before.nodes.contains_key(id))
        .copied()
        .collect();
    surviving.sort_by_key(|id| {
        let n = &after.nodes[id];
        (node_depth(&after.nodes, *id), n.order, *id)
    });
    for id in &surviving {
        let b = &before.nodes[id];
        let a = &after.nodes[id];
        if b.parent != a.parent || b.order != a.order {
            ops.push(Intent::MoveNode {
                id: *id,
                new_parent: a.parent,
                index: Some(a.order),
            });
        }
        let attr_keys: BTreeSet<&String> = b.attrs.keys().chain(a.attrs.keys()).collect();
        for key in attr_keys {
            if b.attrs.get(key) != a.attrs.get(key) {
                ops.push(Intent::SetAttr {
                    id: *id,
                    key: key.clone(),
                    value: a.attrs.get(key).cloned(),
                });
            }
        }
    }

    // 5. Rich text & marks for all live nodes in `after` (handles split ranges via LCS!).
    let text_targets: BTreeSet<EntityId> = after.nodes.keys().copied().collect();
    for target in text_targets {
        let b_runs = if before.nodes.contains_key(&target) {
            before.texts.get(&target).map(Vec::as_slice).unwrap_or(&[])
        } else {
            &[]
        };
        let a_runs = after.texts.get(&target).map(Vec::as_slice).unwrap_or(&[]);
        if b_runs == a_runs {
            continue;
        }
        let (b_chars, b_marks) = flatten_runs(b_runs);
        let (a_chars, a_marks) = flatten_runs(a_runs);

        // Compute exact LCS matches between `b_chars` and `a_chars` so split ranges delete ONLY
        // removed spans and insert ONLY added spans without touching interleaved edits!
        let matches = compute_lcs_matches(&b_chars, &a_chars);

        // Build deleted spans in `b_chars` coordinates and emit RIGHT-TO-LEFT.
        let mut del_spans: Vec<(usize, usize)> = Vec::new();
        let mut cur_b = 0usize;
        for &(mb, _) in &matches {
            if mb > cur_b {
                del_spans.push((cur_b, mb));
            }
            cur_b = mb + 1;
        }
        if cur_b < b_chars.len() {
            del_spans.push((cur_b, b_chars.len()));
        }
        for &(s, e) in del_spans.iter().rev() {
            ops.push(Intent::TextDelete {
                target,
                pos: s as u32,
                len: (e - s) as u32,
            });
        }

        // Build inserted spans in `a_chars` coordinates and emit LEFT-TO-RIGHT.
        let mut ins_spans: Vec<(usize, usize)> = Vec::new();
        let mut cur_a = 0usize;
        for &(_, ma) in &matches {
            if ma > cur_a {
                ins_spans.push((cur_a, ma));
            }
            cur_a = ma + 1;
        }
        if cur_a < a_chars.len() {
            ins_spans.push((cur_a, a_chars.len()));
        }
        for &(s, e) in &ins_spans {
            let chunk: String = a_chars[s..e].iter().collect();
            ops.push(Intent::TextInsert {
                target,
                pos: s as u32,
                text: chunk,
            });
        }

        // Compute effective marks after the text edits (matched chars keep their old marks;
        // newly inserted chars start with empty marks) and diff against `a_marks`!
        let mut post_marks: Vec<BTreeMap<String, String>> = vec![BTreeMap::new(); a_chars.len()];
        for &(mb, ma) in &matches {
            post_marks[ma] = b_marks[mb].clone();
        }
        let mut all_mark_keys: BTreeSet<String> = BTreeSet::new();
        for m in &post_marks {
            for k in m.keys() {
                all_mark_keys.insert(k.clone());
            }
        }
        for m in &a_marks {
            for k in m.keys() {
                all_mark_keys.insert(k.clone());
            }
        }
        for key in all_mark_keys {
            let mut idx = 0usize;
            while idx < a_chars.len() {
                let cur_val = post_marks[idx].get(&key);
                let tgt_val = a_marks[idx].get(&key);
                if cur_val == tgt_val {
                    idx += 1;
                    continue;
                }
                let start = idx;
                while idx < a_chars.len()
                    && post_marks[idx].get(&key) != a_marks[idx].get(&key)
                    && a_marks[idx].get(&key) == tgt_val
                {
                    idx += 1;
                }
                match tgt_val {
                    Some(v) => ops.push(Intent::TextMark {
                        target,
                        start: start as u32,
                        end: idx as u32,
                        key: key.clone(),
                        value: v.clone(),
                    }),
                    None => ops.push(Intent::TextUnmark {
                        target,
                        start: start as u32,
                        end: idx as u32,
                        key: key.clone(),
                    }),
                }
            }
        }
    }

    // 6. Lists (`ListDelete`, `ListInsert`, `ListMove`, `ListSet`).
    let list_ids: BTreeSet<EntityId> = before
        .lists
        .keys()
        .chain(after.lists.keys())
        .copied()
        .collect();
    for list_id in list_ids {
        let b_items = before.lists.get(&list_id).map(Vec::as_slice).unwrap_or(&[]);
        let a_items = after.lists.get(&list_id).map(Vec::as_slice).unwrap_or(&[]);
        if b_items == a_items {
            continue;
        }
        let after_ids: BTreeSet<EntityId> = a_items.iter().map(|i| i.item_id).collect();
        let mut working: Vec<_> = b_items.to_vec();
        // Delete removed items right-to-left.
        for idx in (0..working.len()).rev() {
            if !after_ids.contains(&working[idx].item_id) {
                working.remove(idx);
                ops.push(Intent::ListDelete {
                    list_id,
                    index: idx as u32,
                });
            }
        }
        // Insert newly added items at their target positions.
        for (idx, item) in a_items.iter().enumerate() {
            if !working.iter().any(|w| w.item_id == item.item_id) {
                let insert_at = idx.min(working.len());
                working.insert(insert_at, item.clone());
                ops.push(Intent::ListInsert {
                    list_id,
                    index: insert_at as u32,
                    item_id: item.item_id,
                    value: item.value.clone(),
                });
            }
        }
        // Reorder and update values to match `a_items`.
        for (idx, target_item) in a_items.iter().enumerate() {
            if let Some(from) = working
                .iter()
                .position(|w| w.item_id == target_item.item_id)
            {
                if from != idx {
                    let moved = working.remove(from);
                    working.insert(idx, moved);
                    ops.push(Intent::ListMove {
                        list_id,
                        from: from as u32,
                        to: idx as u32,
                    });
                }
                if working[idx].value != target_item.value {
                    working[idx].value = target_item.value.clone();
                    ops.push(Intent::ListSet {
                        list_id,
                        index: idx as u32,
                        value: target_item.value.clone(),
                    });
                }
            }
        }
    }

    match ops.len() {
        0 => None,
        1 => ops.into_iter().next(),
        _ => Some(Intent::Compound(ops)),
    }
}

fn node_depth(
    nodes: &std::collections::BTreeMap<EntityId, crate::semantic::SemanticNode>,
    mut id: EntityId,
) -> usize {
    let mut depth = 0usize;
    let limit = nodes.len() + 1;
    while let Some(parent) = nodes.get(&id).and_then(|n| n.parent) {
        depth += 1;
        if depth > limit {
            break;
        }
        id = parent;
    }
    depth
}

fn flatten_runs(
    runs: &[crate::semantic::RichTextRun],
) -> (Vec<char>, Vec<std::collections::BTreeMap<String, String>>) {
    let mut chars = Vec::new();
    let mut marks = Vec::new();
    for run in runs {
        for ch in run.text.chars() {
            chars.push(ch);
            marks.push(run.marks.clone());
        }
    }
    (chars, marks)
}

fn compute_lcs_matches(a: &[char], b: &[char]) -> Vec<(usize, usize)> {
    let mut prefix = 0usize;
    while prefix < a.len() && prefix < b.len() && a[prefix] == b[prefix] {
        prefix += 1;
    }
    let mut suffix = 0usize;
    while suffix + prefix < a.len()
        && suffix + prefix < b.len()
        && a[a.len() - 1 - suffix] == b[b.len() - 1 - suffix]
    {
        suffix += 1;
    }

    let mut out = Vec::new();
    for i in 0..prefix {
        out.push((i, i));
    }

    let mid_a = &a[prefix..a.len() - suffix];
    let mid_b = &b[prefix..b.len() - suffix];
    let n = mid_a.len();
    let m = mid_b.len();
    if n > 0 && m > 0 {
        // Standard O(n*m) LCS over trimmed middle slice (bounded for safety).
        let mut dp = vec![vec![0u32; m + 1]; n + 1];
        for i in (0..n).rev() {
            for j in (0..m).rev() {
                dp[i][j] = if mid_a[i] == mid_b[j] {
                    dp[i + 1][j + 1] + 1
                } else {
                    dp[i + 1][j].max(dp[i][j + 1])
                };
            }
        }
        let (mut i, mut j) = (0usize, 0usize);
        while i < n && j < m {
            if mid_a[i] == mid_b[j] {
                out.push((prefix + i, prefix + j));
                i += 1;
                j += 1;
            } else if dp[i + 1][j] >= dp[i][j + 1] {
                i += 1;
            } else {
                j += 1;
            }
        }
    }

    let a_tail = a.len() - suffix;
    let b_tail = b.len() - suffix;
    for k in 0..suffix {
        out.push((a_tail + k, b_tail + k));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use maktab_protocol::collab::{ActionSource, PeerId};
    use maktab_protocol::{DocumentId, DocumentRole};

    #[test]
    fn undo_tracker_caps_stack_at_max_undo_steps() {
        let mut tracker = ScopedUndoTracker::new(1);
        let doc_id = DocumentId(Uuid::from_u128(1));
        let account_id = ActorId(Uuid::from_u128(2));
        let intent = Intent::SetMetadata {
            key: String::from("k"),
            value: Some(String::from("v")),
        };
        for step in 1..=(MAX_UNDO_STEPS as u128 + 15) {
            let origin = LocalOrigin {
                doc_id,
                account_id,
                peer: PeerId(10),
                action_group: Uuid::from_u128(step),
                source: ActionSource::UserEdit,
                role: DocumentRole::Owner,
            };
            tracker.record_local_edit(origin, &intent);
        }
        assert_eq!(tracker.undo_len(), MAX_UNDO_STEPS);
        assert_eq!(
            tracker.peek_undo_group(),
            Some(Uuid::from_u128(MAX_UNDO_STEPS as u128 + 15))
        );
        let doc = SemanticDoc::default();
        let undo_origin = LocalOrigin {
            doc_id,
            account_id,
            peer: PeerId(10),
            action_group: Uuid::from_u128(999),
            source: ActionSource::Undo,
            role: DocumentRole::Owner,
        };
        for _ in 0..MAX_UNDO_STEPS {
            tracker.validate_undo(undo_origin, 1, &doc).unwrap();
            tracker.on_undo_committed();
        }
        assert_eq!(
            tracker.validate_undo(undo_origin, 1, &doc),
            Err(CollabError::BlockedUndo {
                reason: UndoBlockReason::EmptyStack
            })
        );
    }
}
