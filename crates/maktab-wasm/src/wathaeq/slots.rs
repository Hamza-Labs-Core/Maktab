//! Deterministic page-slot table and parallel undo/redo history for the Wathaeq organizer.
//!
//! `PageSlotId`s are derived deterministically from the canonical document digest and
//! zero-based source page index so worker-crash replay produces identical slot identities
//! and restores the active page by slot without guessing a base page.

use crate::fonts::sha256;
use maktab_protocol::web::pdf::{valid_rotation_delta, PageSlotId, PdfEdit, Slot};
use maktab_protocol::web::WebErrorCode;
use std::collections::BTreeSet;

/// Bounded undo history depth per open PDF session (matches `wathaeq_core::pages::MAX_UNDO_HISTORY`).
pub const MAX_UNDO_HISTORY: usize = wathaeq_core::pages::MAX_UNDO_HISTORY;

/// Derive a deterministic 128-bit slot identifier from the document digest and zero-based
/// source page index.
pub fn derive_slot_id(doc_digest: &[u8; 32], source_page: u32) -> PageSlotId {
    let mut input = [0u8; 22 + 32 + 4];
    input[..22].copy_from_slice(b"maktab-wathaeq-slot-v1");
    input[22..54].copy_from_slice(doc_digest);
    input[54..58].copy_from_slice(&source_page.to_le_bytes());
    let hash = sha256(&input);
    let mut id = [0u8; 16];
    id.copy_from_slice(&hash[..16]);
    PageSlotId(id)
}

/// Slot-based page organizer state with parallel undo/redo history.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SlotTable {
    initial: Vec<Slot>,
    live: Vec<Slot>,
    undo_stack: Vec<Vec<Slot>>,
    redo_stack: Vec<Vec<Slot>>,
}

impl SlotTable {
    pub fn from_page_count(doc_digest: &[u8; 32], page_count: u32) -> Self {
        let count = page_count as usize;
        let mut slots = Vec::with_capacity(count);
        for index in 0..page_count {
            slots.push(Slot {
                id: derive_slot_id(doc_digest, index),
                source_page: index,
                rotation: 0,
            });
        }
        Self {
            initial: slots.clone(),
            live: slots,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
        }
    }

    /// The pages of a file that was written anew. They keep their identities, and what was
    /// done to them is part of the file now.
    pub fn of_pages(ids: Vec<PageSlotId>) -> Self {
        let slots: Vec<Slot> = ids
            .into_iter()
            .zip(0u32..)
            .map(|(id, source_page)| Slot {
                id,
                source_page,
                rotation: 0,
            })
            .collect();
        Self {
            initial: slots.clone(),
            live: slots,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
        }
    }

    pub fn forget_redo(&mut self) {
        self.redo_stack.clear();
    }

    pub fn live(&self) -> &[Slot] {
        &self.live
    }

    pub fn initial_count(&self) -> usize {
        self.initial.len()
    }

    pub fn position_of(&self, id: PageSlotId) -> Option<usize> {
        self.live.iter().position(|slot| slot.id == id)
    }

    pub fn slot_by_id(&self, id: PageSlotId) -> Option<Slot> {
        self.live.iter().copied().find(|slot| slot.id == id)
    }

    pub fn is_dirty(&self) -> bool {
        self.live != self.initial
    }

    pub fn has_deleted_pages(&self) -> bool {
        self.live.len() < self.initial.len()
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    /// Validate and atomically commit one organizer mutation. On any error, the slot
    /// vector and history stacks are left completely unchanged.
    pub fn apply(&mut self, edit: &PdfEdit) -> Result<(), WebErrorCode> {
        match edit {
            PdfEdit::Reorder(order) => {
                if order.len() != self.live.len() || order.is_empty() {
                    return Err(WebErrorCode::Conflict);
                }
                let mut seen = BTreeSet::new();
                let mut next = Vec::with_capacity(order.len());
                for &id in order {
                    if !seen.insert(id) {
                        return Err(WebErrorCode::Conflict);
                    }
                    let slot = self.slot_by_id(id).ok_or(WebErrorCode::Conflict)?;
                    next.push(slot);
                }
                self.push_undo();
                self.live = next;
                self.redo_stack.clear();
                Ok(())
            }
            PdfEdit::Move { slot, to } => {
                let from = self.position_of(*slot).ok_or(WebErrorCode::Conflict)?;
                let target = *to as usize;
                if target >= self.live.len() || from == target {
                    return Err(WebErrorCode::Conflict);
                }
                self.push_undo();
                let moved = self.live.remove(from);
                self.live.insert(target, moved);
                self.redo_stack.clear();
                Ok(())
            }
            PdfEdit::Rotate(targets, delta) => {
                if targets.is_empty() || !valid_rotation_delta(*delta) {
                    return Err(WebErrorCode::BadFrame);
                }
                let mut seen = BTreeSet::new();
                for &id in targets {
                    if !seen.insert(id) || self.position_of(id).is_none() {
                        return Err(WebErrorCode::Conflict);
                    }
                }
                if *delta == 0 {
                    return Ok(());
                }
                let mut next = self.live.clone();
                for slot in &mut next {
                    if seen.contains(&slot.id) {
                        let updated =
                            (i32::from(slot.rotation) + i32::from(*delta)).rem_euclid(360);
                        slot.rotation = updated as u16;
                    }
                }
                self.push_undo();
                self.live = next;
                self.redo_stack.clear();
                Ok(())
            }
            PdfEdit::Delete(targets) => {
                if targets.is_empty() {
                    return Err(WebErrorCode::BadFrame);
                }
                let mut seen = BTreeSet::new();
                for &id in targets {
                    if !seen.insert(id) || self.position_of(id).is_none() {
                        return Err(WebErrorCode::Conflict);
                    }
                }
                // Deleting the last remaining page is always rejected.
                if seen.len() >= self.live.len() {
                    return Err(WebErrorCode::Conflict);
                }
                let next: Vec<Slot> = self
                    .live
                    .iter()
                    .copied()
                    .filter(|slot| !seen.contains(&slot.id))
                    .collect();
                self.push_undo();
                self.live = next;
                self.redo_stack.clear();
                Ok(())
            }
            PdfEdit::ImportXfdf(_) => {
                self.push_undo();
                self.redo_stack.clear();
                Ok(())
            }
            PdfEdit::Undo => {
                let previous = self.undo_stack.pop().ok_or(WebErrorCode::Conflict)?;
                let current = std::mem::replace(&mut self.live, previous);
                self.redo_stack.push(current);
                Ok(())
            }
            PdfEdit::Redo => {
                let next = self.redo_stack.pop().ok_or(WebErrorCode::Conflict)?;
                let current = std::mem::replace(&mut self.live, next);
                self.undo_stack.push(current);
                Ok(())
            }
        }
    }

    fn push_undo(&mut self) {
        if self.undo_stack.len() >= MAX_UNDO_HISTORY {
            self.undo_stack.remove(0);
        }
        self.undo_stack.push(self.live.clone());
    }

    /// Append canonical slot state to `out` for deterministic state fingerprinting.
    pub fn write_fingerprint(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&(self.live.len() as u64).to_le_bytes());
        for slot in &self.live {
            out.extend_from_slice(&slot.id.0);
            out.extend_from_slice(&slot.source_page.to_le_bytes());
            out.extend_from_slice(&slot.rotation.to_le_bytes());
        }
        out.extend_from_slice(&(self.undo_stack.len() as u32).to_le_bytes());
        out.extend_from_slice(&(self.redo_stack.len() as u32).to_le_bytes());
    }
}
