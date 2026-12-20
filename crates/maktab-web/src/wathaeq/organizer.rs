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

/// Move `slot` from `from` to `to` within a document of `total_pages` using an O(1) edit.
pub fn move_slot_to(
    slot: PageSlotId,
    from: usize,
    to: usize,
    total_pages: usize,
) -> Option<PdfEdit> {
    if from >= total_pages || to >= total_pages || from == to {
        return None;
    }
    let to_u32 = u32::try_from(to).ok()?;
    Some(PdfEdit::Move { slot, to: to_u32 })
}

/// Move `slot` one position earlier in document order (O(1) wire edit).
pub fn move_slot_earlier_at(slot: PageSlotId, index: usize, total_pages: usize) -> Option<PdfEdit> {
    if index == 0 || index >= total_pages {
        return None;
    }
    move_slot_to(slot, index, index - 1, total_pages)
}

/// Move `slot` one position later in document order (O(1) wire edit).
pub fn move_slot_later_at(slot: PageSlotId, index: usize, total_pages: usize) -> Option<PdfEdit> {
    if index + 1 >= total_pages {
        return None;
    }
    move_slot_to(slot, index, index + 1, total_pages)
}

/// Move `slot` one position earlier in document order.
pub fn move_slot_earlier(pages: &[PageSummary], slot: PageSlotId) -> Option<PdfEdit> {
    let idx = pages.iter().position(|p| p.slot == slot)?;
    move_slot_earlier_at(slot, idx, pages.len())
}

/// Move `slot` one position later in document order.
pub fn move_slot_later(pages: &[PageSummary], slot: PageSlotId) -> Option<PdfEdit> {
    let idx = pages.iter().position(|p| p.slot == slot)?;
    move_slot_later_at(slot, idx, pages.len())
}

/// Drag-and-drop reorder: move `dragged` to `target_index`, producing the exact same
/// O(1) [`PdfEdit::Move`] as keyboard reordering.
pub fn reorder_slot_to_index(
    pages: &[PageSummary],
    dragged: PageSlotId,
    target_index: usize,
) -> Option<PdfEdit> {
    let from = pages.iter().position(|p| p.slot == dragged)?;
    move_slot_to(dragged, from, target_index, pages.len())
}

pub fn rotate_slot_cw(slot: PageSlotId) -> PdfEdit {
    PdfEdit::Rotate(vec![slot], 90)
}

pub fn rotate_slot_ccw(slot: PageSlotId) -> PdfEdit {
    PdfEdit::Rotate(vec![slot], -90)
}

/// Build a delete edit only when at least one page will remain (works past 512 pages).
pub fn delete_slot_count(slot: PageSlotId, total_pages: usize) -> Option<PdfEdit> {
    if total_pages <= 1 {
        return None;
    }
    Some(PdfEdit::Delete(vec![slot]))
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

/// Translate keyboard events inside the organizer for any page index `0..total_pages`
/// (including pages beyond the initial summary window). Suppresses shortcuts during IME.
#[allow(clippy::too_many_arguments)]
pub fn handle_organizer_key_at(
    key: &str,
    alt: bool,
    ctrl_or_meta: bool,
    shift: bool,
    is_composing: bool,
    active: PageSlotId,
    active_index: usize,
    total_pages: usize,
    can_undo: bool,
    can_redo: bool,
) -> Option<OrganizerIntent> {
    if is_composing || active_index >= total_pages {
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
            "ArrowUp" => {
                return move_slot_earlier_at(active, active_index, total_pages)
                    .map(OrganizerIntent::Edit);
            }
            "ArrowDown" => {
                return move_slot_later_at(active, active_index, total_pages)
                    .map(OrganizerIntent::Edit);
            }
            _ => return None,
        }
    }
    if !alt && !ctrl_or_meta {
        match key {
            "r" | "R" => return Some(OrganizerIntent::Edit(rotate_slot_cw(active))),
            "Delete" if total_pages > 1 => return Some(OrganizerIntent::RequestDelete(active)),
            _ => {}
        }
    }
    None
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
    let active_index = pages.iter().position(|p| p.slot == active)?;
    handle_organizer_key_at(
        key,
        alt,
        ctrl_or_meta,
        shift,
        is_composing,
        active,
        active_index,
        pages.len(),
        can_undo,
        can_redo,
    )
}
