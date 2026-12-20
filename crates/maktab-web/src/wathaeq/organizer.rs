//! Keyboard and pointer page organizer intents producing identical slot-based [`PdfEdit`]s.
//!
//! Every organizer keyboard shortcut is suppressed while an IME composition is active.
//! Deleting the last remaining page is refused here and enforced again inside the worker.

use maktab_protocol::web::pdf::{PageSlotId, PageSummary, PdfEdit};

/// User intent produced by either keyboard controls or pointer drag-and-drop.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum OrganizerIntent {
    Edit(PdfEdit),
    RequestDelete(PageSlotId),
}

/// Move `slot` one position earlier in document order.
pub fn move_slot_earlier(pages: &[PageSummary], slot: PageSlotId) -> Option<PdfEdit> {
    let idx = pages.iter().position(|p| p.slot == slot)?;
    if idx == 0 {
        return None;
    }
    let mut order: Vec<PageSlotId> = pages.iter().map(|p| p.slot).collect();
    order.swap(idx - 1, idx);
    Some(PdfEdit::Reorder(order))
}

/// Move `slot` one position later in document order.
pub fn move_slot_later(pages: &[PageSummary], slot: PageSlotId) -> Option<PdfEdit> {
    let idx = pages.iter().position(|p| p.slot == slot)?;
    if idx + 1 >= pages.len() {
        return None;
    }
    let mut order: Vec<PageSlotId> = pages.iter().map(|p| p.slot).collect();
    order.swap(idx, idx + 1);
    Some(PdfEdit::Reorder(order))
}

/// Drag-and-drop reorder: move `dragged` to `target_index`, producing the exact same
/// complete unique slot permutation as keyboard reordering.
pub fn reorder_slot_to_index(
    pages: &[PageSummary],
    dragged: PageSlotId,
    target_index: usize,
) -> Option<PdfEdit> {
    let from = pages.iter().position(|p| p.slot == dragged)?;
    if target_index >= pages.len() || from == target_index {
        return None;
    }
    let mut order: Vec<PageSlotId> = pages.iter().map(|p| p.slot).collect();
    let moved = order.remove(from);
    order.insert(target_index, moved);
    Some(PdfEdit::Reorder(order))
}

pub fn rotate_slot_cw(slot: PageSlotId) -> PdfEdit {
    PdfEdit::Rotate(vec![slot], 90)
}

pub fn rotate_slot_ccw(slot: PageSlotId) -> PdfEdit {
    PdfEdit::Rotate(vec![slot], -90)
}

/// Build a delete edit only when at least one page will remain.
pub fn delete_slot(pages: &[PageSummary], slot: PageSlotId) -> Option<PdfEdit> {
    if pages.len() <= 1 || !pages.iter().any(|p| p.slot == slot) {
        return None;
    }
    Some(PdfEdit::Delete(vec![slot]))
}

pub fn undo_edit(can_undo: bool) -> Option<PdfEdit> {
    can_undo.then_some(PdfEdit::Undo)
}

pub fn redo_edit(can_redo: bool) -> Option<PdfEdit> {
    can_redo.then_some(PdfEdit::Redo)
}

/// Translate keyboard events inside the organizer into equivalent [`OrganizerIntent`]s.
/// Suppresses all organizer shortcuts during IME composition.
#[allow(clippy::too_many_arguments)]
pub fn handle_organizer_key(
    key: &str,
    alt: bool,
    ctrl_or_meta: bool,
    shift: bool,
    is_composing: bool,
    pages: &[PageSummary],
    active: PageSlotId,
    can_undo: bool,
    can_redo: bool,
) -> Option<OrganizerIntent> {
    if is_composing {
        return None;
    }
    if ctrl_or_meta && !alt {
        let lower = key.to_ascii_lowercase();
        if lower == "z" && !shift {
            return undo_edit(can_undo).map(OrganizerIntent::Edit);
        }
        if (lower == "z" && shift) || lower == "y" {
            return redo_edit(can_redo).map(OrganizerIntent::Edit);
        }
        return None;
    }
    if alt && !ctrl_or_meta {
        match key {
            "ArrowUp" => return move_slot_earlier(pages, active).map(OrganizerIntent::Edit),
            "ArrowDown" => return move_slot_later(pages, active).map(OrganizerIntent::Edit),
            _ => return None,
        }
    }
    if !alt && !ctrl_or_meta {
        match key {
            "r" | "R" => return Some(OrganizerIntent::Edit(rotate_slot_cw(active))),
            "Delete" if pages.len() > 1 => return Some(OrganizerIntent::RequestDelete(active)),
            _ => {}
        }
    }
    None
}
