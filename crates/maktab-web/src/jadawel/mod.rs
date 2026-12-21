//! Jadawel spreadsheet UI state machines, formula bar, virtual grid semantics
//! and RTL/bilingual helpers for `maktab-web`.
//!
//! Zero engine crates are linked here: all parsing, formula evaluation, layout and
//! rendering execute inside the dedicated `jadawel` WASM worker.

pub mod formula_bar;
pub mod grid;
pub mod queue;
pub mod semantics;
#[cfg(target_arch = "wasm32")]
pub mod views;

use maktab_protocol::web::sheet::CivilDate;

/// Normalize browser RTL `scrollLeft` (which may be negative or reversed across engines)
/// into a positive logical horizontal sheet offset in CSS pixels.
pub fn normalize_rtl_scroll(raw_scroll_left: f64) -> u32 {
    if !raw_scroll_left.is_finite() {
        return 0;
    }
    raw_scroll_left
        .abs()
        .round()
        .clamp(0.0, f64::from(u32::MAX)) as u32
}

/// Convert Arabic-Indic (`٠-٩`) and Eastern Arabic-Indic (`۰-۹`) digits into ASCII `0-9`
/// for explicit numeric UI controls only (zoom percentage, name-box jump).
/// Never call this on raw cell text or quoted formula strings.
pub fn normalize_numeric_control(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '\u{0660}'..='\u{0669}' => {
                let digit = (ch as u32 - 0x0660) as u8;
                out.push((b'0' + digit) as char);
            }
            '\u{06F0}'..='\u{06F9}' => {
                let digit = (ch as u32 - 0x06F0) as u8;
                out.push((b'0' + digit) as char);
            }
            '\u{066B}' => out.push('.'),
            _ => out.push(ch),
        }
    }
    out
}

/// Format a 0-based column index (`0..16384`) as Excel column letters (`A`, `B`, ..., `XFD`).
pub fn col_letters(mut col: u32) -> String {
    let mut chars = Vec::new();
    loop {
        let rem = (col % 26) as u8;
        chars.push((b'A' + rem) as char);
        if col < 26 {
            break;
        }
        col = col / 26 - 1;
    }
    chars.into_iter().rev().collect()
}

/// Format a 0-based `(row, col)` coordinate as an A1 cell address (e.g. `(0, 0)` -> `"A1"`).
pub fn a1_address(row: u32, col: u32) -> String {
    format!("{}{}", col_letters(col), row.saturating_add(1))
}

/// Parse an A1 jump reference from the Name Box (accepting Arabic-Indic digits for the row
/// portion, e.g. `"B١٢"` -> `(11, 1)`).
pub fn parse_a1_jump(input: &str) -> Option<(u32, u32)> {
    let norm = normalize_numeric_control(input.trim());
    let mut col_end = 0;
    for (idx, ch) in norm.char_indices() {
        if ch.is_ascii_alphabetic() {
            col_end = idx + ch.len_utf8();
        } else {
            break;
        }
    }
    if col_end == 0 || col_end > 3 || col_end == norm.len() {
        return None;
    }
    let mut col: u32 = 0;
    for b in norm[..col_end].bytes() {
        let up = b.to_ascii_uppercase();
        if !up.is_ascii_uppercase() {
            return None;
        }
        col = col.checked_mul(26)?.checked_add(u32::from(up - b'A') + 1)?;
    }
    let col_idx = col.checked_sub(1)?;
    let row_1based: u32 = norm[col_end..].parse().ok()?;
    let row_idx = row_1based.checked_sub(1)?;
    if row_idx >= maktab_protocol::web::sheet::MAX_GRID_ROWS
        || col_idx >= maktab_protocol::web::sheet::MAX_GRID_COLS
    {
        return None;
    }
    Some((row_idx, col_idx))
}

/// Sample the local civil calendar date in the browser (using local calendar components of
/// JS `Date`, never truncating UTC time). Native tests pass explicit dates.
pub fn local_civil_date() -> CivilDate {
    #[cfg(target_arch = "wasm32")]
    {
        let dt = js_sys::Date::new_0();
        let year = i32::try_from(dt.get_full_year()).unwrap_or(2026);
        let month = u8::try_from(dt.get_month() + 1).unwrap_or(1);
        let day = u8::try_from(dt.get_date()).unwrap_or(1);
        CivilDate::new(year, month, day).unwrap_or(CivilDate {
            year: 2026,
            month: 1,
            day: 1,
        })
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        CivilDate {
            year: 2026,
            month: 6,
            day: 15,
        }
    }
}
