//! S06-03 SDK fixtures: golden Arabic/English search normalization, UTF-8 highlight mapping,
//! query bounds validation, regional route URLs and bilingual Templates Gallery filtering.

use maktab_protocol::auth::UnixTime;
use maktab_protocol::drive::{DriveErrorCode, ItemId, ItemKind};
use maktab_protocol::search::{
    escape_and_isolate_snippet, find_literal_byte_ranges, fold_query, normalize_for_search,
    ByteRange, ListTemplatesQuery, SearchMatchKind, SearchSnippet, TemplateCategory,
    TemplateEditionSummary, TemplateId, TemplateLocale, MAX_SEARCH_QUERY_SCALARS,
};
use maktab_protocol::{HomeRegion, WorkspaceId};
use maktab_sdk::search::{
    build_instantiate_request, filter_gallery_cards, snippet_segments, HighlightSegment,
    SearchQueryBuilder, WorkspaceSearchRoutes,
};
use uuid::Uuid;

#[test]
fn golden_arabic_english_normalization_matches_wathaeq_contract() {
    // Canonical acceptance criterion example: Arabic diacritics + taa marbuta + Arabic-Indic & Persian digits.
    let (norm_a, map_a) = normalize_for_search("إِدَارَة ١۲");
    let (norm_b, map_b) = normalize_for_search("اداره 12");
    assert_eq!(norm_a, "اداره 12");
    assert_eq!(norm_a, norm_b);
    assert_eq!(map_a.len(), norm_a.len());
    assert_eq!(map_b.len(), norm_b.len());

    // Alef/hamza variants, final ya / hamza on ya, taa marbuta, waw hamza.
    assert_eq!(normalize_for_search("أ إ آ ٱ").0, "ا ا ا ا");
    assert_eq!(
        normalize_for_search("على مئوية شؤون قراءة").0,
        "علي ميويه شؤون قراءه".replace('ؤ', "و")
    );
    assert_eq!(normalize_for_search("ى ئ ة ؤ").0, "ي ي ه و");

    // Tatweel and tashkeel (harakat + superscript alef + Quranic marks) removed.
    assert_eq!(normalize_for_search("مُـدِيـرٌ").0, "مدير");
    assert_eq!(
        normalize_for_search("كِتَابُ\u{0670} التَّطْوِيلِ").0,
        "كتاب التطويل"
    );

    // Both Arabic-Indic (٠-٩) and Persian (۰-۹) digit sets map to ASCII (0-9).
    assert_eq!(normalize_for_search("٠١٢٣٤٥٦٧٨٩").0, "0123456789");
    assert_eq!(normalize_for_search("۰۱۲۳۴۵۶۷۸۹").0, "0123456789");

    // Latin case folding, German eszett expansion, composed vs decomposed accents.
    assert_eq!(normalize_for_search("Straße").0, "strasse");
    assert_eq!(normalize_for_search("STRASSE").0, "strasse");
    assert_eq!(
        normalize_for_search("Cafe\u{0301}").0,
        normalize_for_search("CAFÉ").0
    );
    assert_eq!(normalize_for_search("Re\u{0301}sume\u{0301}").0, "résumé");

    // Exact original UTF-8 highlight boundaries preserved across expanding & combining sequences.
    let hay = "عقد إِدَارَة ١۲ في Straße و Cafe\u{0301}";
    let r1 = find_literal_byte_ranges(hay, "اداره 12", 8);
    assert_eq!(r1.len(), 1);
    assert_eq!(&hay[r1[0].start..r1[0].end], "إِدَارَة ١۲");

    let r2 = find_literal_byte_ranges(hay, "strasse", 8);
    assert_eq!(r2.len(), 1);
    assert_eq!(&hay[r2[0].start..r2[0].end], "Straße");

    let r3 = find_literal_byte_ranges(hay, "café", 8);
    assert_eq!(r3.len(), 1);
    assert_eq!(&hay[r3[0].start..r3[0].end], "Cafe\u{0301}");

    // Non-overlapping edge case from Wathaeq: `"sßss"` -> `"sssss"` searched for `"ss"` yields
    // `[0..3)` (`"sß"`) and skips the overlapping `[1..4)` to find `[3..5)` (`"ss"`).
    let overlaps = find_literal_byte_ranges("sßss", "ss", 8);
    assert_eq!(overlaps.len(), 2);
    assert_eq!(&"sßss"[overlaps[0].start..overlaps[0].end], "sß");
    assert_eq!(&"sßss"[overlaps[1].start..overlaps[1].end], "ss");
}

#[test]
fn snippet_segments_highlight_literal_hits_and_never_fabricate_stem_spans() {
    let original = "ملف إِدَارَة ١۲ السنوي";
    let orig_ranges = find_literal_byte_ranges(original, "اداره 12", 8);
    let (escaped, mapped) = escape_and_isolate_snippet(original, &orig_ranges);
    let literal = SearchSnippet {
        text: escaped,
        highlight_ranges: mapped,
        original_ranges: orig_ranges,
        match_kind: SearchMatchKind::Literal,
    };
    let segs = snippet_segments(&literal);
    assert!(segs.iter().any(|s| s.highlighted && s.text == "إِدَارَة ١۲"));
    let rejoined: String = segs.iter().map(|s| s.text).collect();
    assert_eq!(rejoined, literal.text);

    // Stem-only hit: even if highlight_ranges were populated defensively, never fabricate spans.
    let stem = SearchSnippet {
        text: String::from("\u{2068}العقود المعتمدة\u{2069}"),
        highlight_ranges: vec![ByteRange::new(3, 7)],
        original_ranges: Vec::new(),
        match_kind: SearchMatchKind::StemOrFuzzy,
    };
    assert_eq!(
        snippet_segments(&stem),
        vec![HighlightSegment {
            text: "\u{2068}العقود المعتمدة\u{2069}",
            highlighted: false,
        }]
    );
}

#[test]
fn search_query_builder_enforces_bounds_and_blank_after_folding() {
    // Only tatweel + diacritics + whitespace folds to blank -> rejected.
    assert_eq!(fold_query("  ـ\u{064E}\u{0650}  "), None);
    assert_eq!(
        SearchQueryBuilder::new("  ـ\u{064E}\u{0650}  ").build(),
        Err(DriveErrorCode::InvalidInput)
    );
    assert_eq!(
        SearchQueryBuilder::new("a".repeat(MAX_SEARCH_QUERY_SCALARS + 1)).build(),
        Err(DriveErrorCode::InvalidInput)
    );
    assert_eq!(
        SearchQueryBuilder::new("عقد").limit(51).build(),
        Err(DriveErrorCode::InvalidInput)
    );
    assert_eq!(
        SearchQueryBuilder::new("عقد").limit(0).build(),
        Err(DriveErrorCode::InvalidInput)
    );
    assert_eq!(
        SearchQueryBuilder::new("عقد").app(ItemKind::Folder).build(),
        Err(DriveErrorCode::InvalidInput)
    );

    let req = SearchQueryBuilder::new("إِدَارَة ١۲")
        .app(ItemKind::Nosos)
        .limit(25)
        .build()
        .expect("valid search query");
    assert_eq!(req.limit, Some(25));
    assert_eq!(req.app, Some(ItemKind::Nosos));
    assert!(!format!("{req:?}").contains("إِدَارَة"));
}

#[test]
fn regional_search_and_template_routes_resolve_per_region() {
    let ws = WorkspaceId(Uuid::from_u128(0xAA01));
    let ksa = WorkspaceSearchRoutes::new(HomeRegion::MeKsa, ws);
    assert_eq!(
        ksa.search_url(),
        format!(
            "https://me.maktab.hamzalabs.dev/v1/workspaces/{}/search",
            ws.0
        )
    );
    let url = ksa.list_templates_url(ListTemplatesQuery {
        locale: TemplateLocale::Ar,
        category: Some(TemplateCategory::Contract),
        app: Some(ItemKind::Nosos),
    });
    assert!(url.contains("/templates?locale=ar&category=contract&app=nosos"));

    let tpl = TemplateId(Uuid::from_u128(0xBB02));
    assert!(ksa
        .instantiate_url(tpl, 2)
        .ends_with(&format!("/templates/{}/editions/2/instantiate", tpl.0)));

    let eu = WorkspaceSearchRoutes::new(HomeRegion::Eu, ws);
    assert!(eu
        .search_url()
        .starts_with("https://eu.maktab.hamzalabs.dev/"));
}

#[test]
fn gallery_cards_filter_bilingually_with_arabic_variants_and_validate_instantiate() {
    let cards = vec![
        TemplateEditionSummary {
            template_id: TemplateId(Uuid::from_u128(1)),
            edition: 1,
            app: ItemKind::Nosos,
            category: TemplateCategory::Contract,
            title: String::from("عقد خدمات مهنية"),
            description: String::from("اتفاقية خدمات"),
            title_ar: String::from("عقد خدمات مهنية"),
            title_en: String::from("Professional Services Contract"),
            description_ar: String::from("اتفاقية خدمات لإدارة المشاريع ١۲"),
            description_en: String::from("Bilingual services agreement"),
            published_at: UnixTime(1_800_000_000),
        },
        TemplateEditionSummary {
            template_id: TemplateId(Uuid::from_u128(2)),
            edition: 1,
            app: ItemKind::Jadawel,
            category: TemplateCategory::Budget,
            title: String::from("ميزانية مشروع سنوية"),
            description: String::from("جدول مالي"),
            title_ar: String::from("ميزانية مشروع سنوية"),
            title_en: String::from("Annual Project Budget"),
            description_ar: String::from("جدول مالي للتدفق النقدي"),
            description_en: String::from("Structured financial workbook"),
            published_at: UnixTime(1_800_000_000),
        },
    ];

    // Normalized Arabic filter finds `لإدارة ... ١۲` via `اداره` / `12`.
    let ar_hits = filter_gallery_cards(&cards, None, None, TemplateLocale::Ar, Some("12"));
    assert_eq!(ar_hits.len(), 1);
    assert_eq!(ar_hits[0].category, TemplateCategory::Contract);

    let en_hits = filter_gallery_cards(
        &cards,
        Some(TemplateCategory::Budget),
        Some(ItemKind::Jadawel),
        TemplateLocale::En,
        Some("BUDGET"),
    );
    assert_eq!(en_hits.len(), 1);
    assert_eq!(en_hits[0].title_en, "Annual Project Budget");

    let folder = ItemId(Uuid::from_u128(9));
    assert!(build_instantiate_request(folder, "عقد جديد").is_ok());
    assert_eq!(
        build_instantiate_request(folder, "   "),
        Err(DriveErrorCode::InvalidInput)
    );
}
