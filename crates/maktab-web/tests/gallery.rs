//! Bilingual RTL/LTR, mixed bidi, digit-set, keyboard activation and accessibility
//! fixtures for Drive Search and the Templates Gallery (S06-03).

use maktab_protocol::auth::UnixTime;
use maktab_protocol::drive::{ItemId, ItemKind, VersionId};
use maktab_protocol::search::{
    escape_and_isolate_snippet, find_literal_byte_ranges, SearchField, SearchHit, SearchLocator,
    SearchMatchKind, SearchSnippet, SearchSuggestion, TemplateCategory, TemplateEditionSummary,
    TemplateId,
};
use maktab_web::gallery::{
    category_label, format_gallery_suggestion, format_locator, format_page_results_status,
    format_search_hit, format_search_suggestion, format_template_card, gallery_category_tabs,
};
use maktab_web::locale::{verify_locale_key_parity, Direction, Locale, LocaleStrings};
use uuid::Uuid;

fn has_arabic(text: &str) -> bool {
    text.chars().any(|c| ('\u{0600}'..='\u{06FF}').contains(&c))
}

#[test]
fn locale_catalogs_stay_in_parity_with_search_and_gallery_keys() {
    let count = verify_locale_key_parity().expect("ar.json and en.json key parity");
    assert!(count > 100);
    let ar = LocaleStrings::load(Locale::Ar);
    let en = LocaleStrings::load(Locale::En);
    assert!(has_arabic(&ar.gallery_title));
    assert_eq!(en.gallery_title, "Templates Gallery");
    assert!(has_arabic(&ar.drive_search_placeholder));
    assert!(!has_arabic(&en.drive_search_placeholder));
    assert!(en.drive_search_placeholder.contains('…'));
}

#[test]
fn every_template_category_and_tab_bar_is_bilingual_and_keyboard_accessible() {
    for &cat in TemplateCategory::ALL {
        assert!(has_arabic(category_label(cat, Locale::Ar)));
        assert!(category_label(cat, Locale::En).is_ascii());
    }
    let ar_tabs = gallery_category_tabs(Some(TemplateCategory::Contract), Locale::Ar);
    assert_eq!(ar_tabs.len(), TemplateCategory::ALL.len() + 1);
    assert!(ar_tabs
        .iter()
        .all(|t| t.direction == Direction::Rtl && t.role == "tab"));
    let selected: Vec<_> = ar_tabs.iter().filter(|t| t.selected).collect();
    assert_eq!(selected.len(), 1);
    assert_eq!(selected[0].category, Some(TemplateCategory::Contract));
    assert_eq!(selected[0].tabindex, 0);
    assert!(ar_tabs
        .iter()
        .filter(|t| !t.selected)
        .all(|t| t.tabindex == -1));

    let en_tabs = gallery_category_tabs(None, Locale::En);
    assert_eq!(en_tabs[0].direction, Direction::Ltr);
    assert!(en_tabs[0].selected);
    assert_eq!(en_tabs[0].label, "All categories");
}

#[test]
fn template_cards_render_rtl_ltr_bidi_isolated_with_locale_digits_and_keyboard_keys() {
    let summary = TemplateEditionSummary {
        template_id: TemplateId(Uuid::from_u128(42)),
        edition: 3,
        app: ItemKind::Nosos,
        category: TemplateCategory::Contract,
        title: String::from("عقد خدمات مهنية"),
        description: String::from("وصف"),
        title_ar: String::from("عقد خدمات \u{202E}evil"),
        title_en: String::from("Services Contract \u{202E}evil"),
        description_ar: String::from("اتفاقية ثنائية اللغة"),
        description_en: String::from("Bilingual agreement"),
        published_at: UnixTime(1_800_000_000),
    };

    let ar = format_template_card(&summary, Locale::Ar);
    assert_eq!(ar.direction, Direction::Rtl);
    assert!(ar.isolated_title.starts_with('\u{2068}') && ar.isolated_title.ends_with('\u{2069}'));
    assert!(!ar.isolated_title.contains('\u{202E}'));
    assert_eq!(ar.edition_badge, "الإصدار ٣");
    assert_eq!(ar.activation_keys, ["Enter", " "]);
    assert!(ar.aria_label.contains("الإصدار ٣"));

    let en = format_template_card(&summary, Locale::En);
    assert_eq!(en.direction, Direction::Ltr);
    assert_eq!(en.edition_badge, "Edition 3");
    assert!(!en.isolated_title.contains('\u{202E}'));
    assert!(en.aria_label.contains("Edition 3"));
}

#[test]
fn search_hit_views_preserve_literal_highlights_escape_html_and_use_locale_digits() {
    let raw = "تقرير <b>إِدَارَة ١۲</b> السنوي";
    let orig_ranges = find_literal_byte_ranges(raw, "اداره 12", 4);
    let (escaped, mapped) = escape_and_isolate_snippet(raw, &orig_ranges);
    let hit = SearchHit {
        item_id: ItemId(Uuid::from_u128(10)),
        version_id: VersionId(Uuid::from_u128(11)),
        kind: ItemKind::Wathaeq,
        field: SearchField::Body,
        locator: SearchLocator::Wathaeq { page: 4 },
        snippet: SearchSnippet {
            text: escaped,
            highlight_ranges: mapped,
            original_ranges: orig_ranges,
            match_kind: SearchMatchKind::Literal,
        },
    };

    let ar = format_search_hit(&hit, Locale::Ar);
    assert_eq!(ar.direction, Direction::Rtl);
    assert_eq!(ar.locator_label, "صفحة ٥");
    assert!(ar
        .snippet_parts
        .iter()
        .any(|p| p.highlighted && p.text == "إِدَارَة ١۲"));
    // DOM text-node parts decode wire HTML entities once so `<` / `&` never double-escape
    // to literal `&lt;` / `&amp;` when rendered without innerHTML.
    let joined: String = ar.snippet_parts.iter().map(|p| p.text.as_str()).collect();
    assert!(joined.contains("<b>إِدَارَة ١۲</b>"), "joined={joined:?}");
    assert!(!joined.contains("&lt;b&gt;"), "double-escaped: {joined:?}");
    assert!(!ar.aria_label.contains("&lt;b&gt;"));

    // Literal `&lt;` in source text decodes back to `&lt;` (single non-recursive pass).
    let raw_amp = "R&D &lt;team&gt;";
    let (esc_amp, _) = escape_and_isolate_snippet(raw_amp, &[]);
    let amp_hit = SearchHit {
        snippet: SearchSnippet {
            text: esc_amp,
            highlight_ranges: Vec::new(),
            original_ranges: Vec::new(),
            match_kind: SearchMatchKind::StemOrFuzzy,
        },
        ..hit.clone()
    };
    let amp_view = format_search_hit(&amp_hit, Locale::En);
    assert_eq!(
        amp_view.snippet_parts[0].text,
        "\u{2068}R&D &lt;team&gt;\u{2069}"
    );

    // Bilingual "Did you mean ...?" formatting for Search and Templates Gallery.
    let sug = SearchSuggestion {
        text: String::from("management"),
        query: String::from("management"),
    };
    let sug_en = format_search_suggestion(&sug, Locale::En);
    assert_eq!(sug_en.direction, Direction::Ltr);
    assert!(sug_en.prompt.starts_with("Did you mean "));
    assert!(sug_en.prompt.contains("management"));
    assert_eq!(sug_en.suggestion_query, "management");

    let sug_ar = format_search_suggestion(&sug, Locale::Ar);
    assert_eq!(sug_ar.direction, Direction::Rtl);
    assert!(sug_ar.prompt.contains("هل تقصد"));
    assert!(sug_ar.prompt.contains("management"));

    let gal_en = format_gallery_suggestion(&sug, Locale::En);
    assert!(gal_en.prompt.contains("Did you mean template"));
    let gal_ar = format_gallery_suggestion(&sug, Locale::Ar);
    assert!(gal_ar.prompt.contains("هل تقصد قالب"));

    let en = format_search_hit(&hit, Locale::En);
    assert_eq!(en.direction, Direction::Ltr);
    assert_eq!(en.locator_label, "Page 5");

    // Stem-only hit never fabricates a highlight segment.
    let stem_hit = SearchHit {
        snippet: SearchSnippet {
            text: String::from("\u{2068}العقود السنوية\u{2069}"),
            highlight_ranges: Vec::new(),
            original_ranges: Vec::new(),
            match_kind: SearchMatchKind::StemOrFuzzy,
        },
        ..hit
    };
    let stem_view = format_search_hit(&stem_hit, Locale::Ar);
    assert_eq!(stem_view.snippet_parts.len(), 1);
    assert!(!stem_view.snippet_parts[0].highlighted);

    // Locators & page status use Arabic-Indic vs ASCII digits without exposing excluded totals.
    assert_eq!(
        format_locator(&SearchLocator::File { section: 11 }, Locale::Ar),
        "قسم ١٢"
    );
    assert_eq!(
        format_locator(&SearchLocator::File { section: 11 }, Locale::En),
        "Section 12"
    );
    assert_eq!(
        format_page_results_status(12, true, Locale::Ar),
        "عرض ١٢ نتائج · تتوفر المزيد"
    );
    assert_eq!(
        format_page_results_status(12, false, Locale::En),
        "Showing 12 results"
    );
    assert_eq!(
        format_page_results_status(0, false, Locale::En),
        "No matching results"
    );
}
