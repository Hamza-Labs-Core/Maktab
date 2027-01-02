//! Accessible virtual grid projection (`role=grid`, one-based ARIA indices, spans,
//! `aria-activedescendant`) and bilingual status announcements for Jadawel.

use crate::jadawel::a1_address;
use crate::jadawel::queue::Dropped;
use crate::locale::{format_localized_count, isolate_bidi_text, Locale, LocaleStrings};
use crate::small::put_in_order;
use maktab_protocol::web::sheet::{
    CellRef, CellSummary, CellValueState, GridEdit, GridPatch, RecalcStatus, SheetTabSummary,
};
use maktab_protocol::web::WebErrorCode;

/// Stable DOM element ID for a projected grid cell (`grid-cell-r{row}-c{col}`).
pub fn cell_dom_id(row: u32, col: u32) -> String {
    format!("grid-cell-r{row}-c{col}")
}

/// One projected accessible row grouped from a bounded [`GridPatch`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProjectedRow {
    pub row_index: u32,
    /// One-based `aria-rowindex`.
    pub aria_rowindex: u32,
    pub cells: Vec<ProjectedCell>,
}

/// One projected accessible cell inside a [`ProjectedRow`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProjectedCell {
    pub dom_id: String,
    pub row_index: u32,
    pub col_index: u32,
    /// One-based `aria-colindex`.
    pub aria_colindex: u32,
    pub aria_rowspan: Option<u32>,
    pub aria_colspan: Option<u32>,
    pub address: String,
    pub display: String,
    pub state: CellValueState,
    pub is_formula: bool,
    pub rtl: bool,
    pub active: bool,
    pub selected: bool,
}

/// Group flat [`GridPatch::cells`] into sorted accessible rows with one-based ARIA
/// indices, merge spans, and exact active-descendant tracking.
pub fn project_accessible_rows(patch: &GridPatch) -> Vec<ProjectedRow> {
    project_accessible_rows_with_selection(
        patch,
        (
            patch.active_row_index,
            patch.active_col_index,
            patch.active_row_index,
            patch.active_col_index,
        ),
    )
}

/// Group flat [`GridPatch::cells`] into sorted accessible rows, marking `selected` on every
/// cell inside the inclusive Shift-range selection `(r0, c0, r1, c1)`.
pub fn project_accessible_rows_with_selection(
    patch: &GridPatch,
    selection: (u32, u32, u32, u32),
) -> Vec<ProjectedRow> {
    let (sel_r0, sel_c0, sel_r1, sel_c1) = selection;
    let mut by_row: Vec<(u32, Vec<&CellSummary>)> = Vec::new();
    for cell in &patch.cells {
        // The cells of a row mostly come one after the other.
        match by_row
            .iter_mut()
            .rev()
            .find(|(row, _)| *row == cell.row_index)
        {
            Some((_, cells)) => cells.push(cell),
            None => by_row.push((cell.row_index, vec![cell])),
        }
    }
    put_in_order(&mut by_row, |a, b| a.0 < b.0);
    by_row
        .into_iter()
        .map(|(row_index, mut cells)| {
            put_in_order(&mut cells, |a, b| a.col_index < b.col_index);
            let projected = cells
                .into_iter()
                .map(|c| {
                    let active = c.row_index == patch.active_row_index
                        && c.col_index == patch.active_col_index;
                    let r_end = c.merge.map_or(c.row_index, |m| {
                        c.row_index.saturating_add(m.row_span.saturating_sub(1))
                    });
                    let c_end = c.merge.map_or(c.col_index, |m| {
                        c.col_index.saturating_add(m.col_span.saturating_sub(1))
                    });
                    let selected = active
                        || (c.row_index <= sel_r1
                            && r_end >= sel_r0
                            && c.col_index <= sel_c1
                            && c_end >= sel_c0);
                    ProjectedCell {
                        dom_id: cell_dom_id(c.row_index, c.col_index),
                        row_index: c.row_index,
                        col_index: c.col_index,
                        aria_colindex: c.col_index.saturating_add(1),
                        aria_rowspan: c.merge.filter(|m| m.row_span > 1).map(|m| m.row_span),
                        aria_colspan: c.merge.filter(|m| m.col_span > 1).map(|m| m.col_span),
                        address: a1_address(c.row_index, c.col_index),
                        display: c.display.clone(),
                        state: c.state,
                        is_formula: c.is_formula,
                        rtl: c.rtl,
                        active,
                        selected,
                    }
                })
                .collect();
            ProjectedRow {
                row_index,
                aria_rowindex: row_index.saturating_add(1),
                cells: projected,
            }
        })
        .collect()
}

/// Bilingual label for a cell's value provenance so calculated vs cached vs unsupported
/// vs circular vs limit states are always distinguishable.
pub fn cell_state_label(locale: Locale, state: CellValueState) -> &'static str {
    match (locale, state) {
        (Locale::En, CellValueState::Literal) => "Value",
        (Locale::Ar, CellValueState::Literal) => "قيمة",
        (Locale::En, CellValueState::Calculated) => "Calculated",
        (Locale::Ar, CellValueState::Calculated) => "محسوبة",
        (Locale::En, CellValueState::Cached) => "Cached value",
        (Locale::Ar, CellValueState::Cached) => "قيمة مخزّنة",
        (Locale::En, CellValueState::Unsupported) => "Unsupported formula · Cached",
        (Locale::Ar, CellValueState::Unsupported) => "صيغة غير مدعومة · قيمة مخزّنة",
        (Locale::En, CellValueState::Circular) => "Circular reference",
        (Locale::Ar, CellValueState::Circular) => "مرجع دائري",
        (Locale::En, CellValueState::Limit) => "Calculation limit reached",
        (Locale::Ar, CellValueState::Limit) => "تم بلوغ حد الحساب",
        (Locale::En, CellValueState::Error) => "Formula error",
        (Locale::Ar, CellValueState::Error) => "خطأ في الصيغة",
    }
}

/// Concise bilingual polite live announcement when the active cell changes.
pub fn announce_active_cell(
    locale: Locale,
    row: u32,
    col: u32,
    display: &str,
    state: CellValueState,
) -> String {
    let addr = a1_address(row, col);
    let badge = cell_state_label(locale, state);
    match locale {
        Locale::En => {
            if display.is_empty() {
                format!("{addr}, empty")
            } else if state == CellValueState::Literal {
                format!("{addr}: {display}")
            } else {
                format!("{addr}: {display} ({badge})")
            }
        }
        Locale::Ar => {
            if display.is_empty() {
                format!("{addr}، فارغة")
            } else if state == CellValueState::Literal {
                format!("{addr}: {display}")
            } else {
                format!("{addr}: {display} ({badge})")
            }
        }
    }
}

/// Concise bilingual recalculation status banner / live announcement.
pub fn announce_recalc_status(locale: Locale, status: RecalcStatus) -> String {
    if status.incomplete {
        return match locale {
            Locale::En => {
                if status.timed_out {
                    "Recalculation incomplete · Deadline reached · Showing cached values".into()
                } else {
                    format!(
                        "Recalculation incomplete · {} unsupported formula(s) using cached values",
                        status.unsupported
                    )
                }
            }
            Locale::Ar => {
                if status.timed_out {
                    "لم تكتمل إعادة الحساب · تم تجاوز المهلة · تُعرض القيم المخزّنة".into()
                } else {
                    format!(
                        "لم تكتمل إعادة الحساب · {} صيغة غير مدعومة تستخدم قيمة مخزّنة",
                        format_localized_count(Locale::Ar, status.unsupported as usize)
                    )
                }
            }
        };
    }
    if status.cache_only {
        return match locale {
            Locale::En => "Showing cached values · Formulas not recalculated on open".into(),
            Locale::Ar => "تُعرض القيم المخزّنة · لم تُعَدْ حساب الصيغ عند الفتح".into(),
        };
    }
    if status.circular > 0 {
        return match locale {
            Locale::En => format!("Circular reference in {} cell(s)", status.circular),
            Locale::Ar => format!(
                "مرجع دائري في {} خلية",
                format_localized_count(Locale::Ar, status.circular as usize)
            ),
        };
    }
    match locale {
        Locale::En => "Calculated".into(),
        Locale::Ar => "اكتملت إعادة الحساب".into(),
    }
}

/// Why a workbook could not be saved, in the user's language.
pub fn sheet_save_refusal(s: &LocaleStrings, code: WebErrorCode) -> String {
    match code {
        WebErrorCode::UnsafeExport | WebErrorCode::Permission => s.sheet_export_refused.clone(),
        // The engine refuses when it cannot keep the opened file whole. Macros in a file named
        // .xlsx and a digital signature are left out without a word, see issue 149.
        WebErrorCode::Limit | WebErrorCode::Unsupported => s.sheet_save_refused.clone(),
        _ => s.save_failed.clone(),
    }
}

/// Say which steps were dropped because an edit before them was not made, or nothing. A save
/// that was dropped has its own notice, see [`sheet_not_saved`].
pub fn sheet_dropped(s: &LocaleStrings, locale: Locale, dropped: Dropped) -> String {
    let said: Vec<String> = [
        (dropped.undo, &s.sheet_step_undo),
        (dropped.redo, &s.sheet_step_redo),
        (dropped.fill, &s.sheet_step_fill),
    ]
    .into_iter()
    .filter(|(count, _)| *count > 0)
    .map(|(count, name)| match count {
        1 => name.clone(),
        _ => format!("{name} ({})", format_localized_count(locale, count)),
    })
    .collect();
    let text = match dropped.steps() {
        0 => return String::new(),
        1 => &s.sheet_step_dropped,
        _ => &s.sheet_steps_dropped,
    };
    text.replace("{steps}", &said.join(list_separator(locale)))
}

fn list_separator(locale: Locale) -> &'static str {
    match locale {
        Locale::En => ", ",
        Locale::Ar => "، ",
    }
}

/// The address of a cell, with the name of its sheet if there are several.
fn cell_and_sheet(at: CellRef, sheets: &[SheetTabSummary]) -> String {
    let cell = isolate_bidi_text(&a1_address(at.row.0, at.col.0));
    match sheets.iter().find(|tab| tab.id == at.sheet) {
        Some(tab) if sheets.len() > 1 => format!("{cell} ({})", isolate_bidi_text(&tab.name)),
        _ => cell,
    }
}

/// Say that a save was not made because of an edit before it, or of an entry the user has
/// `discarded` since.
pub fn sheet_not_saved(
    s: &LocaleStrings,
    entry: Option<CellRef>,
    discarded: bool,
    sheets: &[SheetTabSummary],
) -> String {
    let text = match entry {
        Some(_) if discarded => &s.sheet_not_saved_discarded,
        Some(_) => &s.sheet_not_saved_entry,
        None => return s.sheet_not_saved_edit.clone(),
    };
    text.replace(
        "{cell}",
        &entry.map_or_else(String::new, |at| cell_and_sheet(at, sheets)),
    )
}

/// More cells than this are counted instead of named.
const MAX_NAMED_CELLS: usize = 20;

/// The question before a save that leaves out what was typed in these cells. In a workbook
/// with several sheets each cell has the name of its sheet.
pub fn sheet_leave_out(
    s: &LocaleStrings,
    locale: Locale,
    cells: &[CellRef],
    sheets: &[SheetTabSummary],
) -> String {
    let mut named: Vec<String> = cells
        .iter()
        .take(MAX_NAMED_CELLS)
        .map(|at| cell_and_sheet(*at, sheets))
        .collect();
    let more = cells.len().saturating_sub(MAX_NAMED_CELLS);
    if more > 0 {
        named.push(
            s.sheet_leave_out_more
                .replace("{n}", &format_localized_count(locale, more)),
        );
    }
    s.sheet_leave_out_body
        .replace("{cells}", &named.join(list_separator(locale)))
}

/// Why a sheet edit was refused, in the user's language.
pub fn sheet_edit_refusal(
    s: &LocaleStrings,
    code: WebErrorCode,
    edit: Option<&GridEdit>,
) -> String {
    match code {
        WebErrorCode::TableHeader => s.sheet_table_unsafe_header.clone(),
        WebErrorCode::TableHidden => s.sheet_table_hidden.clone(),
        WebErrorCode::InputSpill if matches!(edit, Some(GridEdit::CreateTable { .. })) => {
            s.sheet_table_spill.clone()
        }
        WebErrorCode::InputSpill => s.sheet_input_spill.clone(),
        WebErrorCode::MoveResults => s.sheet_move_results.clone(),
        WebErrorCode::ResultsUnclear => s.sheet_results_unclear.clone(),
        _ if matches!(edit, Some(GridEdit::MoveRange { .. })) => match code {
            WebErrorCode::MergeSize => s.sheet_move_merge.clone(),
            WebErrorCode::MoveHeader => s.sheet_move_header.clone(),
            _ => s.sheet_clipboard_failed.clone(),
        },
        _ if matches!(edit, Some(GridEdit::Paste { .. })) => s.sheet_paste_refused.clone(),
        WebErrorCode::Permission => s.sheet_protected_edit_refused.clone(),
        _ if matches!(edit, Some(GridEdit::CreateTable { .. })) => match code {
            WebErrorCode::Limit => s.sheet_table_limit.clone(),
            WebErrorCode::Conflict => s.sheet_busy.clone(),
            _ => s.sheet_table_refused.clone(),
        },
        WebErrorCode::MergeSize => s.sheet_fill_merge_refused.clone(),
        _ => s.save_failed.clone(),
    }
}
