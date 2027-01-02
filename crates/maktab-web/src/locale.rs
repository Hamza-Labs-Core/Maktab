//! Bilingual Arabic/English locale resolution, catalog loading, and bidi isolation.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::OnceLock;

/// Supported shell UI locales. Arabic is the platform default when no explicit
/// or browser preference matches.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Locale {
    Ar,
    En,
}

impl Locale {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ar => "ar",
            Self::En => "en",
        }
    }

    pub const fn dir(self) -> Direction {
        match self {
            Self::Ar => Direction::Rtl,
            Self::En => Direction::Ltr,
        }
    }

    pub const fn toggle(self) -> Self {
        match self {
            Self::Ar => Self::En,
            Self::En => Self::Ar,
        }
    }

    /// Parse a BCP-47 language tag (e.g. `"ar-SA"`, `"en-US"`, `"ar"`, `"EN"`).
    pub fn from_language_tag(tag: &str) -> Option<Self> {
        let primary = tag
            .trim()
            .split(['-', '_'])
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        match primary.as_str() {
            "ar" => Some(Self::Ar),
            "en" => Some(Self::En),
            _ => None,
        }
    }
}

/// Root document writing direction.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    Rtl,
    Ltr,
}

impl Direction {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Rtl => "rtl",
            Self::Ltr => "ltr",
        }
    }
}

/// Resolve shell locale using S01-01 precedence:
/// 1. Explicit user choice (if provided)
/// 2. First supported browser `navigator.languages` tag
/// 3. Arabic (`Locale::Ar`) default
pub fn resolve_locale<S: AsRef<str>>(explicit: Option<Locale>, browser_prefs: &[S]) -> Locale {
    if let Some(choice) = explicit {
        return choice;
    }
    for tag in browser_prefs {
        if let Some(locale) = Locale::from_language_tag(tag.as_ref()) {
            return locale;
        }
    }
    Locale::Ar
}

/// Strip dangerous bidirectional override/control characters from an untrusted filename
/// and wrap it in Unicode First-Strong Isolate (`U+2068` .. `U+2069`) for safe text-only
/// rendering in mixed RTL/LTR contexts.
pub fn isolate_bidi_text(input: &str) -> String {
    let mut cleaned = String::with_capacity(input.len() + 6);
    cleaned.push('\u{2068}');
    for ch in input.chars() {
        let is_bidi_ctrl = matches!(
            ch,
            '\u{061C}'
                | '\u{200E}'
                | '\u{200F}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2066}'..='\u{2069}'
        );
        if !is_bidi_ctrl && !ch.is_control() {
            cleaned.push(ch);
        }
    }
    cleaned.push('\u{2069}');
    cleaned
}

/// Strip control and bidi-override characters for DOM `<bdi>` element text content.
pub fn sanitize_display_filename(input: &str) -> String {
    let mut cleaned = String::with_capacity(input.len());
    for ch in input.chars() {
        let is_bidi_ctrl = matches!(
            ch,
            '\u{061C}'
                | '\u{200E}'
                | '\u{200F}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2066}'..='\u{2069}'
        );
        if !is_bidi_ctrl && !ch.is_control() {
            cleaned.push(ch);
        }
    }
    cleaned
}

/// A file name as the part that may be cut when there is no room, and the extension that
/// always shows. A name that starts right to left stays whole: letters of the other
/// direction before its extension would change places with it if the two were apart.
pub fn split_filename(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(dot)
            if dot > 0
                && (2..=8).contains(&(name.len() - dot))
                && name[dot + 1..].chars().all(|ch| ch.is_ascii_alphanumeric())
                && !crate::overlay::is_rtl_text(name) =>
        {
            name.split_at(dot)
        }
        _ => (name, ""),
    }
}

/// UI counters use Western digits in both locales. Document text is untouched.
pub fn format_localized_count(_locale: Locale, value: usize) -> String {
    value.to_string()
}

/// The texts as people write them. The launcher has them without their keys, see `build.rs`.
pub const AR_JSON: &str = include_str!("../locales/ar.json");
pub const EN_JSON: &str = include_str!("../locales/en.json");

/// Declares the catalog and the one list of its fields that loading and printing walk.
/// Derived code for each of these would handle every field on its own, which costs the
/// launcher download several kilobytes.
macro_rules! texts {
    ($(#[$meta:meta])* pub struct $name:ident {
        $($(#[serde(rename = $key:literal)])? pub $field:ident: String,)*
    }) => {
        $(#[$meta])*
        pub struct $name { $(pub $field: String,)* }

        impl $name {
            #[cfg(not(target_arch = "wasm32"))]
            const FIELDS: &'static [&'static str] = &[$(stringify!($field)),*];

            #[cfg(not(target_arch = "wasm32"))]
            fn slots(&self) -> Vec<&String> {
                vec![$(&self.$field),*]
            }

            /// Fill in every field in its order. A list of them all would be built entry by
            /// entry, with more code than the texts of a panel take.
            fn fill(&mut self, mut raw: std::str::Split<'_, char>) {
                $(take(&mut self.$field, &mut raw);)*
            }
        }
    };
}

#[inline(never)]
fn take(slot: &mut String, raw: &mut std::str::Split<'_, char>) {
    if let Some(text) = raw.next() {
        text.clone_into(slot);
    }
}

texts! {
/// The texts of one language, from `locales/{ar,en}.json`.
#[derive(Default)]
pub struct Texts {
    pub brand: String,
    pub skip_to_main: String,
    pub toolbar_label: String,
    pub lang_switcher_label: String,
    pub workspace_label: String,
    pub dropzone_label: String,
    pub editor_label: String,
    pub side_rail_label: String,
    pub open_file: String,
    pub save_copy: String,
    pub queued_files: String,
    pub next_file: String,
    pub retry_download: String,
    pub discard_edits: String,
    pub close_prompt: String,
    pub save_failed: String,
    pub picker_failed: String,
    pub restart_failed: String,
    pub binary_draft: String,
    pub read_only: String,
    pub keep_editing: String,
    pub untitled_file: String,
    pub local_only: String,
    pub drop_lead: String,
    pub drop_accent: String,
    pub back_to_launcher: String,
    pub preview_note: String,
    pub apps_heading: String,
    pub app_wathaeq: String,
    pub type_wathaeq: String,
    pub app_nosos: String,
    pub type_nosos: String,
    pub app_jadawel: String,
    pub type_jadawel: String,
    pub app_shara2e7: String,
    pub type_shara2e7: String,
    pub app_rosoom: String,
    pub type_rosoom: String,
    #[serde(rename = "regionSA")]
    pub region_sa: String,
    #[serde(rename = "regionEU")]
    pub region_eu: String,
    #[serde(rename = "regionUS")]
    pub region_us: String,
    #[serde(rename = "regionAE")]
    pub region_ae: String,
    pub coming_soon: String,
    pub shortcuts_title: String,
    pub switch_lang: String,
    pub status_local: String,
    pub status_ready: String,
    pub status_offline: String,
    pub status_dirty: String,
    pub status_recovered: String,
    pub toast_saved: String,
    pub toast_download_offered: String,
    pub toast_opened: String,
    pub toast_unsupported: String,
    pub toast_redirected_copy: String,
    pub toast_recovering: String,
    pub recovery_title: String,
    pub recovery_hint: String,
    pub recovery_restart: String,
    pub recovery_save: String,
    pub recovery_open: String,
    pub dirty_prompt_title: String,
    pub dirty_prompt_body: String,
    pub dirty_prompt_discard: String,
    pub dirty_prompt_cancel: String,
    pub words_label: String,
    pub placeholder: String,
    pub app_bareed: String,
    pub suite_switcher_label: String,
    pub suite_heading: String,
    pub suite_current: String,
    pub new_tab_hint: String,
    pub command_placeholder: String,
    pub command_palette_label: String,
    pub command_no_results: String,
    pub theme_to_light: String,
    pub theme_to_dark: String,
    pub saved_on_device: String,
    pub titlebar_label: String,
    pub engine_label: String,
    pub engine_starting: String,
    pub engine_loading_fonts: String,
    pub engine_opening: String,
    pub engine_recovering: String,
    pub engine_ready: String,
    pub engine_fonts_unavailable: String,
    pub engine_stopped: String,
    pub engine_retry: String,
    pub engine_recover_edits: String,
    pub engine_substituted: String,
    pub engine_partial: String,
    pub engine_unreadable: String,
    pub ime_conflict: String,
    pub engine_unsynced: String,
    pub engine_discard_edits: String,
    pub engine_checkpoint_note: String,
    pub engine_checkpoint: String,
    pub rich_toolbar_label: String,
    pub rich_bold: String,
    pub rich_italic: String,
    pub rich_underline: String,
    pub rich_clear_format: String,
    pub rich_normal: String,
    pub rich_heading1: String,
    pub rich_heading2: String,
    pub rich_heading3: String,
    pub rich_align_start: String,
    pub rich_align_center: String,
    pub rich_align_end: String,
    pub rich_justify: String,
    pub rich_ltr: String,
    pub rich_rtl: String,
    pub rich_bullets: String,
    pub rich_numbers: String,
    pub rich_undo: String,
    pub rich_redo: String,
    pub rich_surface_label: String,
    pub rich_leave: String,
    pub rich_larger: String,
    pub rich_fit: String,
    pub rich_paragraph_label: String,
    pub rich_cell_label: String,
    pub rich_over_table: String,
    pub rich_unset: String,
    pub rich_mode_editing: String,
    pub rich_mode_reading: String,
    pub rich_held_signed: String,
    pub rich_held_restricted: String,
    pub rich_save_refused: String,
    pub rich_save_too_large: String,
    pub rich_too_long: String,
    pub rich_rejected: String,
    pub rich_untaken: String,
    pub rich_uncopied: String,
    pub rich_waiting: String,
    pub rich_full: String,
    pub rich_unopened: String,
    pub rich_not_opened: String,
    pub rich_format_on: String,
    pub rich_format_off: String,
    pub rich_format_cleared: String,
    pub rich_list_level: String,
    pub rich_list_left: String,
    pub draft_review_title: String,
    pub draft_apply: String,
    pub draft_discard: String,
    pub drive_title: String,
    pub drive_root: String,
    pub drive_new_folder: String,
    pub drive_move_item: String,
    pub drive_trash_title: String,
    pub drive_trash_recovery_hint: String,
    pub drive_restore: String,
    pub drive_quota_label: String,
    pub drive_quota_exceeded: String,
    pub drive_vault_badge: String,
    pub drive_legal_hold_badge: String,
    pub pdf_viewer_label: String,
    pub pdf_toolbar_label: String,
    pub pdf_organizer_label: String,
    pub pdf_prev_page: String,
    pub pdf_next_page: String,
    pub pdf_page_jump_label: String,
    pub page_area_diagram: String,
    pub page_area_slide: String,
    pub page_area_pdf: String,
    pub pdf_zoom_out: String,
    pub pdf_zoom_in: String,
    pub pdf_rotate_view: String,
    pub pdf_search_placeholder: String,
    pub pdf_search_label: String,
    pub pdf_search_prev: String,
    pub pdf_search_next: String,
    pub pdf_search_no_matches: String,
    pub pdf_search_capped: String,
    pub pdf_move_earlier: String,
    pub pdf_move_later: String,
    pub pdf_rotate_page: String,
    pub pdf_delete_page: String,
    pub pdf_undo: String,
    pub pdf_redo: String,
    pub pdf_page_unreadable: String,
    pub pdf_page_partly_unreadable: String,
    pub pdf_partial_badge: String,
    pub pdf_signature_unverified: String,
    pub pdf_signature_note: String,
    pub pdf_encrypted_read_only: String,
    pub pdf_restricted_read_only: String,
    pub pdf_delete_warning: String,
    pub pdf_image_only: String,
    pub pdf_password_title: String,
    pub pdf_password_hint: String,
    pub pdf_password_placeholder: String,
    pub pdf_password_unlock: String,
    pub pdf_password_cancel: String,
    pub pdf_password_wrong: String,
    pub pdf_locked_status: String,
    pub pdf_delete_confirm_title: String,
    pub pdf_delete_confirm_body: String,
    pub pdf_link_confirm_title: String,
    pub pdf_link_confirm_body: String,
    pub pdf_link_confirm_open: String,
    pub pdf_blocked_link: String,
    pub pdf_save_refused: String,
    pub pdf_reading_label: String,
    pub sheet_workspace_label: String,
    pub sheet_toolbar_label: String,
    pub sheet_formula_bar_label: String,
    pub sheet_formula_placeholder: String,
    pub sheet_name_box_label: String,
    pub sheet_zoom_label: String,
    pub sheet_recalc: String,
    pub sheet_fill_down: String,
    pub sheet_create_table: String,
    pub sheet_table_headers: String,
    pub sheet_table_hint: String,
    pub sheet_table_one_row: String,
    pub sheet_table_refused: String,
    pub sheet_table_unsafe_header: String,
    pub sheet_table_hidden: String,
    pub sheet_table_spill: String,
    pub sheet_table_limit: String,
    pub sheet_table_created: String,
    pub sheet_export_xlsx: String,
    pub sheet_export_csv: String,
    pub sheet_tabs_label: String,
    pub sheet_grid_label: String,
    pub sheet_inline_editor_label: String,
    pub sheet_cache_only_banner: String,
    pub sheet_incomplete_banner: String,
    pub sheet_stale_banner: String,
    pub sheet_protected_banner: String,
    pub sheet_truncated_banner: String,
    pub sheet_external_refs_banner: String,
    pub sheet_conflict_banner: String,
    pub sheet_draft_candidate: String,
    pub sheet_reapply_draft: String,
    pub sheet_csv_confirm_title: String,
    pub sheet_csv_confirm_body: String,
    pub sheet_csv_confirm_btn: String,
    pub sheet_export_refused: String,
    pub sheet_save_refused: String,
    pub sheet_protected_edit_refused: String,
    pub sheet_finish_first: String,
    pub sheet_busy: String,
    pub sheet_paste_refused: String,
    pub sheet_clipboard_failed: String,
    pub sheet_clipboard_wait: String,
    pub sheet_cut_copied: String,
    pub sheet_cut_ready: String,
    pub sheet_move_confirm: String,
    pub sheet_input_spill: String,
    pub sheet_move_results: String,
    pub sheet_move_merge: String,
    pub sheet_move_header: String,
    pub sheet_results_unclear: String,
    pub sheet_refused_entry: String,
    pub sheet_refused_cell_holds: String,
    pub sheet_refused_count: String,
    pub sheet_not_saved_entry: String,
    pub sheet_not_saved_discarded: String,
    pub sheet_not_saved_edit: String,
    pub sheet_step_dropped: String,
    pub sheet_steps_dropped: String,
    pub sheet_step_undo: String,
    pub sheet_step_redo: String,
    pub sheet_step_fill: String,
    pub sheet_leave_out_title: String,
    pub sheet_leave_out_body: String,
    pub sheet_leave_out_more: String,
    pub sheet_leave_out_how: String,
    pub sheet_leave_out_btn: String,
    pub sheet_stale_title: String,
    pub sheet_stale_keeps: String,
    pub sheet_stale_loses: String,
    pub sheet_edit_refused: String,
    pub sheet_dismiss_refused: String,
    pub sheet_fill_merge_refused: String,
    pub drive_search_placeholder: String,
    pub drive_search_label: String,
    pub drive_search_no_results: String,
    pub drive_search_did_you_mean: String,
    pub gallery_title: String,
    pub gallery_all_categories: String,
    pub gallery_use_template: String,
    pub gallery_preview: String,
    pub gallery_empty: String,
    pub gallery_did_you_mean: String,
    pub rosoom_editor_label: String,
    pub rosoom_outline_label: String,
    pub rosoom_add_rect: String,
    pub rosoom_add_rounded: String,
    pub rosoom_add_ellipse: String,
    pub rosoom_add_diamond: String,
    pub rosoom_add_text: String,
    pub rosoom_connect: String,
    pub rosoom_connect_cancel: String,
    pub rosoom_bring_front: String,
    pub rosoom_send_back: String,
    pub rosoom_rotate15: String,
    pub rosoom_resize_larger: String,
    pub rosoom_resize_smaller: String,
    pub rosoom_delete: String,
    pub rosoom_label_placeholder: String,
    pub rosoom_export_svg: String,
    pub rosoom_simplified_warning: String,
    pub rosoom_read_only_svg: String,
    pub rosoom_view_only: String,
    pub rosoom_hidden_label: String,
    pub rosoom_partial_warning: String,
    pub rosoom_nudge_up: String,
    pub rosoom_nudge_down: String,
    pub rosoom_nudge_left: String,
    pub rosoom_nudge_right: String,
    pub shara2e7_editor_label: String,
    pub shara2e7_slide_rail_label: String,
    pub shara2e7_view_mode_banner: String,
    pub shara2e7_begin_edit: String,
    pub shara2e7_add_slide: String,
    pub shara2e7_duplicate_slide: String,
    pub shara2e7_hide_slide: String,
    pub shara2e7_unhide_slide: String,
    pub shara2e7_delete_slide: String,
    pub shara2e7_add_shape: String,
    pub shara2e7_shape_text_label: String,
    pub shara2e7_flattened_warning: String,
    pub shara2e7_save_separate_copy: String,
    pub shara2e7_slide_hidden_badge: String,
    pub shara2e7_shapes_label: String,
    pub present_start: String,
    pub present_console_label: String,
    pub presenter_notes: String,
    pub presenter_notes_placeholder: String,
    pub present_next: String,
    pub present_prev: String,
    pub present_pause: String,
    pub present_resume: String,
    pub present_blank: String,
    pub present_white: String,
    pub present_unblank: String,
    pub present_fullscreen: String,
    pub present_end: String,
    pub present_next_preview: String,
    pub present_end_of_show: String,
    pub present_empty_sequence: String,
    pub present_recovering_notice: String,
    pub present_popup_closed_notice: String,
    pub present_inline_fallback_notice: String,
    pub audience_view_label: String,
    pub audience_waiting: String,
    pub audience_blanked: String,
    pub audience_ended: String,
    pub scene_too_large: String,
    pub scene_tools_failed: String,
    pub scene_edit_text: String,
    pub scene_text_too_long: String,
    pub scene_text_discarded: String,
    pub scene_text_refused: String,
    pub scene_text_waits: String,
    pub scene_text_came_back: String,
    pub scene_text_stuck: String,
    pub scene_text_drop_ask: String,
    pub shara2e7_save_loses: String,
    pub present_next_loading: String,
    pub scene_slide_number: String,
    pub scene_later_edits_lost: String,
    pub scene_edits_held: String,
    pub scene_not_done: String,
    pub save_other_failed: String,
    pub save_closed: String,
    pub save_not_made: String,
    pub save_answer_first: String,
    pub save_finish_word: String,
    pub save_busy: String,
    pub open_waits: String,
    pub open_no_room: String,
    pub open_stopped: String,
    pub open_unreadable: String,
    pub open_twice: String,
    pub open_slow: String,
    pub open_stop: String,
    pub save_waits: String,
    pub save_without_draft: String,
    pub rosoom_zoom_in: String,
    pub rosoom_zoom_out: String,
    pub rosoom_fit_page: String,
    pub rosoom_zoom_level: String,
    pub rosoom_pages: String,
    pub scene_resize: String,
    pub scene_rotate: String,
    pub scene_connect_from: String,
    pub scene_top: String,
    pub scene_bottom: String,
    pub scene_left: String,
    pub scene_right: String,
    pub line_start: String,
    pub line_end: String,
    pub line_attached: String,
    pub line_at_point: String,
    pub line_free: String,
    pub line_unnamed: String,
    pub line_bend: String,
    pub line_leg: String,
    pub line_upright: String,
    pub line_level: String,
    pub line_end_hint: String,
    pub line_leg_hint: String,
    pub line_bend_hint: String,
    pub line_place: String,
    pub shara2e7_slide_too_large: String,
    pub shape_text: String,
    pub shape_look: String,
    pub shape_font: String,
    pub shape_arabic_font: String,
    pub shape_font_theme: String,
    pub shape_fonts_shown: String,
    pub shape_fonts_saved: String,
    pub shape_font_saved: String,
    pub shape_font_note: String,
    pub shape_italic_note: String,
    pub shape_mixed: String,
    pub shape_none: String,
    pub shape_color_auto: String,
    pub shape_color_auto_button: String,
    pub shape_font_mixed_note: String,
    pub shape_fill_picture: String,
    pub shape_fill_gradient: String,
    pub shape_fill_other: String,
    pub shape_width: String,
    pub shape_height: String,
    pub shape_angle: String,
    pub shape_size: String,
    pub shape_size_larger: String,
    pub shape_size_smaller: String,
    pub shape_text_color: String,
    pub shape_align_left: String,
    pub shape_align_center: String,
    pub shape_align_right: String,
    pub shape_justify: String,
    pub shape_fill: String,
    pub shape_no_fill: String,
    pub shape_outline: String,
    pub shape_no_outline: String,
    pub shape_no_line: String,
    pub slide_note_connector: String,
    pub shape_size_wrong: String,
    pub shape_line: String,
    pub shape_line_width: String,
    pub shape_line_width_wrong: String,
    pub shape_dashed: String,
    pub shape_note_view_only: String,
    pub shape_note_locked: String,
    pub shape_note_connector: String,
    pub shape_note_text_box: String,
    pub shape_note_dashes: String,
    pub shape_note_some_locked: String,
    pub shape_note_all_words: String,
    pub shape_note_size_step: String,
    pub shape_size_step_line: String,
    pub shape_font_unnamed: String,
    pub shape_size_step_off: String,
    pub shape_justify_off: String,
    pub shape_side_off: String,
    pub rosoom_select_several: String,
    pub rosoom_several: String,
    pub shara2e7_shapes_unlisted: String,
    pub present_fullscreen_hint: String,
    pub present_fullscreen_refused: String,
    pub audience_fullscreen: String,
    pub studio_merge: String,
    pub studio_pivot: String,
    pub studio_designs: String,
    pub studio_layers: String,
    pub studio_pdf: String,
    pub studio_close: String,
    pub studio_too_much: String,
    pub studio_refused: String,
    pub studio_locked: String,
    pub studio_number_wrong: String,
    pub studio_name_needed: String,
    pub studio_working: String,
    pub studio_apply: String,
    pub studio_name: String,
    pub studio_left: String,
    pub studio_right: String,
    pub studio_top: String,
    pub studio_bottom: String,
    pub studio_width: String,
    pub studio_height: String,
    pub studio_color: String,
    pub studio_remove: String,
    pub studio_recipients: String,
    pub studio_recipient_count: String,
    pub studio_list_hint: String,
    pub studio_choose_list: String,
    pub studio_list_large: String,
    pub studio_list_unread: String,
    pub studio_merge_fields: String,
    pub studio_in_letter: String,
    pub studio_insert_field: String,
    pub studio_field_name: String,
    pub studio_fields_unknown: String,
    pub studio_more: String,
    pub studio_preview: String,
    pub studio_recipient_of: String,
    pub studio_previous: String,
    pub studio_next: String,
    pub studio_letters: String,
    pub studio_from: String,
    pub studio_to: String,
    pub studio_range_wrong: String,
    pub studio_letters_many: String,
    pub studio_make_letters: String,
    pub studio_letters_unknown: String,
    pub studio_letters_failed: String,
    pub studio_source: String,
    pub studio_pivot_made: String,
    pub studio_use_selection: String,
    pub studio_pivot_headings: String,
    pub studio_fields: String,
    pub studio_rows: String,
    pub studio_columns: String,
    pub studio_filter: String,
    pub studio_values: String,
    pub studio_sum: String,
    pub studio_count: String,
    pub studio_count_numbers: String,
    pub studio_average: String,
    pub studio_smallest: String,
    pub studio_largest: String,
    pub studio_summed_by: String,
    pub studio_kept_of: String,
    pub studio_blank: String,
    pub studio_values_partial: String,
    pub studio_pivot_at: String,
    pub studio_pivot_values: String,
    pub studio_cell_wrong: String,
    pub studio_make_pivot: String,
    pub studio_refresh: String,
    pub studio_pivot_place: String,
    pub studio_deck_viewing: String,
    pub studio_edit_slides: String,
    pub studio_slide_layout: String,
    pub studio_this_slide: String,
    pub studio_all_slides: String,
    pub studio_theme: String,
    pub studio_theme_name: String,
    pub studio_master: String,
    pub studio_a_master: String,
    pub studio_a_layout: String,
    pub studio_edited_master: String,
    pub studio_background: String,
    pub studio_add_object: String,
    pub studio_rectangle: String,
    pub studio_ellipse: String,
    pub studio_rounded: String,
    pub studio_triangle: String,
    pub studio_title_box: String,
    pub studio_body_box: String,
    pub studio_other_object: String,
    pub studio_layers_head: String,
    pub studio_show_layer: String,
    pub studio_hide_layer: String,
    pub studio_unlock_layer: String,
    pub studio_lock_layer: String,
    pub studio_rename: String,
    pub studio_new_layer: String,
    pub studio_add_layer: String,
    pub studio_lanes: String,
    pub studio_new_lane: String,
    pub studio_add_lane: String,
    pub studio_pool_title: String,
    pub studio_lane_count: String,
    pub studio_pool_down: String,
    pub studio_add_pool: String,
    pub studio_arrange: String,
    pub studio_arrange_as: String,
    pub studio_top_down: String,
    pub studio_left_right: String,
    pub studio_right_left: String,
    pub studio_tree: String,
    pub studio_organization: String,
    pub studio_circle: String,
    pub studio_organic: String,
    pub studio_mind_map: String,
    pub studio_compact: String,
    pub studio_arrange_now: String,
    pub studio_save_visio: String,
    pub studio_form: String,
    pub studio_pages: String,
    pub studio_redact: String,
    pub studio_no_fields: String,
    pub studio_adobe_only: String,
    pub studio_missing: String,
    pub studio_none_missing: String,
    pub studio_field_number: String,
    pub studio_more_fields: String,
    pub studio_clear_form: String,
    pub studio_fault_read_only: String,
    pub studio_fault_date: String,
    pub studio_fault_number: String,
    pub studio_fault_digits: String,
    pub studio_fault_letter: String,
    pub studio_fault_long: String,
    pub studio_save_fault: String,
    pub studio_crop: String,
    pub studio_crop_hint: String,
    pub studio_all_pages: String,
    pub studio_crop_wrong: String,
    pub studio_crop_none: String,
    pub studio_add_pdf: String,
    pub studio_add_pdf_hint: String,
    pub studio_choose_pdf: String,
    pub studio_pdf_large: String,
    pub studio_pdf_unread: String,
    pub studio_redact_hint: String,
    pub studio_mark_area: String,
    pub studio_mark_found: String,
    pub studio_add_area: String,
    pub studio_area_number: String,
    pub studio_area_hint: String,
    pub studio_marks: String,
    pub studio_drop_marks: String,
    pub studio_marks_dropped: String,
    pub studio_redact_now: String,
    pub studio_redact_none: String,
    pub studio_redact_unsure: String,
}
}

/// Typed catalog of localized UI strings. Each language is read once and then shared, so a
/// copy costs nothing.
#[derive(Clone)]
pub struct LocaleStrings(&'static Texts);

impl std::ops::Deref for LocaleStrings {
    type Target = Texts;

    fn deref(&self) -> &Texts {
        self.0
    }
}

impl PartialEq for LocaleStrings {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self.0, other.0)
    }
}

impl Eq for LocaleStrings {}

#[cfg(not(target_arch = "wasm32"))]
impl std::fmt::Debug for LocaleStrings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut s = f.debug_struct("LocaleStrings");
        for (field, value) in Texts::FIELDS.iter().zip(self.slots()) {
            s.field(field, value);
        }
        s.finish()
    }
}

impl LocaleStrings {
    /// Load the strongly-typed string catalog for the selected locale.
    pub fn load(locale: Locale) -> Self {
        static AR: OnceLock<Texts> = OnceLock::new();
        static EN: OnceLock<Texts> = OnceLock::new();
        let (texts, raw) = match locale {
            Locale::Ar => (&AR, include_str!(concat!(env!("OUT_DIR"), "/ar.txt"))),
            Locale::En => (&EN, include_str!(concat!(env!("OUT_DIR"), "/en.txt"))),
        };
        Self(texts.get_or_init(|| {
            let mut texts = Texts::default();
            texts.fill(raw.split('\0'));
            texts
        }))
    }
}

/// Extracts sorted `{placeholder}` tokens from a locale template string.
fn extract_placeholders(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find('{') {
        let after = &rest[start + 1..];
        let Some(end) = after.find('}') else {
            break;
        };
        let name = &after[..end];
        if !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            out.push(name.to_owned());
        }
        rest = &after[end + 1..];
    }
    out.sort();
    out
}

/// Verify that `ar.json` and `en.json` contain the exact same non-empty key set
/// and matching `{placeholder}` tokens for every key.
pub fn verify_locale_key_parity() -> Result<usize, String> {
    let ar: BTreeMap<String, String> =
        serde_json::from_str(AR_JSON).map_err(|e| format!("invalid ar.json: {e}"))?;
    let en: BTreeMap<String, String> =
        serde_json::from_str(EN_JSON).map_err(|e| format!("invalid en.json: {e}"))?;

    for (key, value) in &ar {
        if value.trim().is_empty() {
            return Err(format!("empty Arabic string for key `{key}`"));
        }
        let Some(en_val) = en.get(key) else {
            return Err(format!("missing key `{key}` in en.json"));
        };
        let ar_ph = extract_placeholders(value);
        let en_ph = extract_placeholders(en_val);
        if ar_ph != en_ph {
            return Err(format!(
                "placeholder mismatch for key `{key}`: ar={ar_ph:?} vs en={en_ph:?}"
            ));
        }
    }
    for (key, value) in &en {
        if value.trim().is_empty() {
            return Err(format!("empty English string for key `{key}`"));
        }
        if !ar.contains_key(key) {
            return Err(format!("missing key `{key}` in ar.json"));
        }
    }

    // Every text is in the field of its key, so what the build wrote fits to the fields.
    #[cfg(not(target_arch = "wasm32"))]
    for (locale, json) in [(Locale::Ar, &ar), (Locale::En, &en)] {
        let strings = LocaleStrings::load(locale);
        let slots = strings.slots();
        if slots.len() != json.len() {
            return Err(format!("{} texts, {} fields", json.len(), slots.len()));
        }
        let plain = |key: &str| key.replace('_', "").to_ascii_lowercase();
        let by_key: BTreeMap<String, &String> =
            json.iter().map(|(key, text)| (plain(key), text)).collect();
        for (field, text) in Texts::FIELDS.iter().zip(slots) {
            if by_key.get(&plain(field)) != Some(&text) {
                return Err(format!("`{field}` has another text than its key"));
            }
        }
    }
    Ok(ar.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locale_placeholders_match_between_arabic_and_english() {
        let count = verify_locale_key_parity().expect("locale keys and placeholders must match");
        assert!(count > 0);
        assert_eq!(
            extract_placeholders("الفقرة {n} من {total}"),
            extract_placeholders("Paragraph {n} of {total}")
        );
    }
}
