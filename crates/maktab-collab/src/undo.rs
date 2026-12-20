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
        // Refuse to undo creating a parent node if a collaborator has live descendants inside it.
        for &parent_id in &top.created_nodes {
            let has_external_child = current_doc.nodes.values().any(|node| {
                node.parent == Some(parent_id) && !top.created_nodes.contains(&node.id)
            });
            if has_external_child {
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
