//! Bilingual RTL/LTR Search results and Templates Gallery presentation helpers (S06-03).
//!
//! Provides localized category tabs, keyboard-activatable template cards with accessible
//! ARIA labels, bidi-isolated search hit views with exact literal highlight segments (and
//! never fabricated spans for stem/fuzzy hits), and Arabic-Indic / ASCII digit formatting.

use crate::locale::{format_localized_count, isolate_bidi_text, Direction, Locale, LocaleStrings};
use maktab_protocol::drive::{ItemId, ItemKind, VersionId};
use maktab_protocol::search::{
    ByteRange, SearchField, SearchHit, SearchLocator, SearchMatchKind, SearchSnippet,
    SearchSuggestion, TemplateCategory, TemplateEditionSummary, TemplateId, TemplateLocale,
};

/// Convert the web shell [`Locale`] to the protocol [`TemplateLocale`].
pub const fn to_template_locale(locale: Locale) -> TemplateLocale {
    match locale {
        Locale::Ar => TemplateLocale::Ar,
        Locale::En => TemplateLocale::En,
    }
}

/// Localized template category label in Arabic or English.
pub const fn category_label(category: TemplateCategory, locale: Locale) -> &'static str {
    match locale {
        Locale::Ar => category.label_ar(),
        Locale::En => category.label_en(),
    }
}

/// Localized app name for a Drive item kind.
pub fn app_label(kind: ItemKind, locale: Locale) -> String {
    let s = LocaleStrings::load(locale);
    match kind {
        ItemKind::Nosos => s.app_nosos.clone(),
        ItemKind::Jadawel => s.app_jadawel.clone(),
        ItemKind::Shara2e7 => s.app_shara2e7.clone(),
        ItemKind::Rosoom => s.app_rosoom.clone(),
        ItemKind::Wathaeq => s.app_wathaeq.clone(),
        ItemKind::Folder => s.drive_root.clone(),
        ItemKind::File => match locale {
            Locale::Ar => String::from("ملف"),
            Locale::En => String::from("File"),
        },
    }
}

/// Accessible category filter tab for the Templates Gallery.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CategoryTabView {
    pub category: Option<TemplateCategory>,
    pub label: String,
    pub direction: Direction,
    pub selected: bool,
    pub role: &'static str,
    pub tabindex: i8,
}

/// Build the full localized category tab bar (All + every [`TemplateCategory`]).
pub fn gallery_category_tabs(
    active: Option<TemplateCategory>,
    locale: Locale,
) -> Vec<CategoryTabView> {
    let strings = LocaleStrings::load(locale);
    let mut tabs = Vec::with_capacity(TemplateCategory::ALL.len() + 1);
    tabs.push(CategoryTabView {
        category: None,
        label: strings.gallery_all_categories.clone(),
        direction: locale.dir(),
        selected: active.is_none(),
        role: "tab",
        tabindex: if active.is_none() { 0 } else { -1 },
    });
    for &cat in TemplateCategory::ALL {
        let selected = active == Some(cat);
        tabs.push(CategoryTabView {
            category: Some(cat),
            label: String::from(category_label(cat, locale)),
            direction: locale.dir(),
            selected,
            role: "tab",
            tabindex: if selected { 0 } else { -1 },
        });
    }
    tabs
}

/// Keyboard-activatable, screen-reader-ready presentation model for one Templates Gallery card.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TemplateCardView {
    pub template_id: TemplateId,
    pub edition: i32,
    pub direction: Direction,
    pub isolated_title: String,
    pub isolated_description: String,
    pub category_label: &'static str,
    pub app_label: String,
    pub edition_badge: String,
    pub use_template_label: String,
    pub preview_label: String,
    pub aria_label: String,
    /// Keyboard activation keys (`Enter`, `Space`) for accessible card selection.
    pub activation_keys: [&'static str; 2],
}

/// Format a [`TemplateEditionSummary`] for RTL/LTR rendering with locale-appropriate digits.
pub fn format_template_card(summary: &TemplateEditionSummary, locale: Locale) -> TemplateCardView {
    let strings = LocaleStrings::load(locale);
    let (raw_title, raw_desc) = match locale {
        Locale::Ar => (&summary.title_ar, &summary.description_ar),
        Locale::En => (&summary.title_en, &summary.description_en),
    };
    let isolated_title = isolate_bidi_text(raw_title);
    let isolated_description = isolate_bidi_text(raw_desc);
    let cat_label = category_label(summary.category, locale);
    let app = app_label(summary.app, locale);
    let edition_num = format_localized_count(locale, usize::try_from(summary.edition).unwrap_or(1));
    let edition_badge = match locale {
        Locale::Ar => format!("الإصدار {edition_num}"),
        Locale::En => format!("Edition {edition_num}"),
    };
    let aria_label = format!("{isolated_title} · {cat_label} · {app} · {edition_badge}");
    TemplateCardView {
        template_id: summary.template_id,
        edition: summary.edition,
        direction: locale.dir(),
        isolated_title,
        isolated_description,
        category_label: cat_label,
        app_label: app,
        edition_badge,
        use_template_label: strings.gallery_use_template.clone(),
        preview_label: strings.gallery_preview.clone(),
        aria_label,
        activation_keys: ["Enter", " "],
    }
}

/// One plain, bidi-isolated snippet segment for safe DOM text-node rendering (never
/// `innerHTML`). Wire HTML entities (`&amp;`, `&lt;`, `&gt;`, `&quot;`, `&#x27;`) are decoded
/// once so text nodes do not double-escape them.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SnippetPart {
    pub text: String,
    pub highlighted: bool,
}

/// Presentation model for one authorized search hit row.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SearchHitView {
    pub item_id: ItemId,
    pub version_id: VersionId,
    pub direction: Direction,
    pub app_label: String,
    pub locator_label: String,
    pub field: SearchField,
    pub match_kind: SearchMatchKind,
    pub snippet_parts: Vec<SnippetPart>,
    pub aria_label: String,
}

/// Format a [`SearchHit`] into an accessible, bidi-isolated view with literal highlight parts
/// (and zero fabricated highlight spans on stem-only/fuzzy hits).
pub fn format_search_hit(hit: &SearchHit, locale: Locale) -> SearchHitView {
    let app = app_label(hit.kind, locale);
    let locator_label = format_locator(&hit.locator, locale);
    let snippet_parts = build_snippet_parts(&hit.snippet);
    let plain_snippet = decode_wire_html_entities(&hit.snippet.text);
    let aria_label = format!("{app} · {locator_label} · {plain_snippet}");
    SearchHitView {
        item_id: hit.item_id,
        version_id: hit.version_id,
        direction: locale.dir(),
        app_label: app,
        locator_label,
        field: hit.field,
        match_kind: hit.snippet.match_kind,
        snippet_parts,
        aria_label,
    }
}

/// Format a stable [`SearchLocator`] with locale-appropriate digits.
pub fn format_locator(locator: &SearchLocator, locale: Locale) -> String {
    match locator {
        SearchLocator::Title => String::from(match locale {
            Locale::Ar => "العنوان",
            Locale::En => "Title",
        }),
        SearchLocator::Nosos { block_id } => match locale {
            Locale::Ar => format!("فقرة {}", isolate_bidi_text(block_id)),
            Locale::En => format!("Paragraph {}", isolate_bidi_text(block_id)),
        },
        SearchLocator::Jadawel { sheet_id, cell } => match locale {
            Locale::Ar => format!(
                "ورقة {} · خلية {}",
                isolate_bidi_text(sheet_id),
                isolate_bidi_text(cell)
            ),
            Locale::En => format!(
                "Sheet {} · Cell {}",
                isolate_bidi_text(sheet_id),
                isolate_bidi_text(cell)
            ),
        },
        SearchLocator::Shara2e7 { slide_id, .. } => match locale {
            Locale::Ar => format!("شريحة {}", isolate_bidi_text(slide_id)),
            Locale::En => format!("Slide {}", isolate_bidi_text(slide_id)),
        },
        SearchLocator::Rosoom { node_id } => match locale {
            Locale::Ar => format!("عقدة {}", isolate_bidi_text(node_id)),
            Locale::En => format!("Node {}", isolate_bidi_text(node_id)),
        },
        SearchLocator::Wathaeq { page } => {
            let num = format_localized_count(locale, (*page as usize).saturating_add(1));
            match locale {
                Locale::Ar => format!("صفحة {num}"),
                Locale::En => format!("Page {num}"),
            }
        }
        SearchLocator::File { section } => {
            let num = format_localized_count(locale, (*section as usize).saturating_add(1));
            match locale {
                Locale::Ar => format!("قسم {num}"),
                Locale::En => format!("Section {num}"),
            }
        }
    }
}

/// Split a wire [`SearchSnippet`] into plain/highlighted segments for DOM text-node rendering.
///
/// Decodes the five wire HTML entities (`&amp;`, `&lt;`, `&gt;`, `&quot;`, `&#x27;`) in a
/// single non-recursive pass per slice so text nodes never double-escape them while keeping
/// Unicode FSI/PDI bidi isolation intact.
pub fn build_snippet_parts(snippet: &SearchSnippet) -> Vec<SnippetPart> {
    if snippet.match_kind != SearchMatchKind::Literal || snippet.highlight_ranges.is_empty() {
        return vec![SnippetPart {
            text: decode_wire_html_entities(&snippet.text),
            highlighted: false,
        }];
    }
    let text = &snippet.text;
    let mut parts = Vec::new();
    let mut cursor = 0usize;
    for ByteRange { start, end } in &snippet.highlight_ranges {
        if *start < cursor
            || *end > text.len()
            || start >= end
            || !text.is_char_boundary(*start)
            || !text.is_char_boundary(*end)
        {
            continue;
        }
        if *start > cursor {
            parts.push(SnippetPart {
                text: decode_wire_html_entities(&text[cursor..*start]),
                highlighted: false,
            });
        }
        parts.push(SnippetPart {
            text: decode_wire_html_entities(&text[*start..*end]),
            highlighted: true,
        });
        cursor = *end;
    }
    if cursor < text.len() {
        parts.push(SnippetPart {
            text: decode_wire_html_entities(&text[cursor..]),
            highlighted: false,
        });
    }
    parts
}

/// Decode the five HTML entities emitted by `escape_and_isolate_snippet` in a single
/// non-recursive left-to-right pass for DOM text nodes (never `innerHTML`).
fn decode_wire_html_entities(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp..];
        if let Some(tail) = after.strip_prefix("&amp;") {
            out.push('&');
            rest = tail;
        } else if let Some(tail) = after.strip_prefix("&lt;") {
            out.push('<');
            rest = tail;
        } else if let Some(tail) = after.strip_prefix("&gt;") {
            out.push('>');
            rest = tail;
        } else if let Some(tail) = after.strip_prefix("&quot;") {
            out.push('"');
            rest = tail;
        } else if let Some(tail) = after.strip_prefix("&#x27;") {
            out.push('\'');
            rest = tail;
        } else {
            out.push('&');
            rest = &after[1..];
        }
    }
    out.push_str(rest);
    out
}

/// Accessible "Did you mean ...?" suggestion banner for Drive Search or Templates Gallery.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DidYouMeanView {
    pub prompt: String,
    pub suggestion_query: String,
    pub direction: Direction,
    pub aria_label: String,
}

/// Format a Drive Search "Did you mean ...?" suggestion in Arabic or English with bidi
/// isolation on the suggested term.
pub fn format_search_suggestion(suggestion: &SearchSuggestion, locale: Locale) -> DidYouMeanView {
    let strings = LocaleStrings::load(locale);
    let isolated = isolate_bidi_text(&suggestion.text);
    let prompt = strings
        .drive_search_did_you_mean
        .replace("{query}", &isolated);
    DidYouMeanView {
        aria_label: prompt.clone(),
        prompt,
        suggestion_query: suggestion.query.clone(),
        direction: locale.dir(),
    }
}

/// Format a Templates Gallery "Did you mean ...?" suggestion in Arabic or English with bidi
/// isolation on the suggested term.
pub fn format_gallery_suggestion(suggestion: &SearchSuggestion, locale: Locale) -> DidYouMeanView {
    let strings = LocaleStrings::load(locale);
    let isolated = isolate_bidi_text(&suggestion.text);
    let prompt = strings.gallery_did_you_mean.replace("{query}", &isolated);
    DidYouMeanView {
        aria_label: prompt.clone(),
        prompt,
        suggestion_query: suggestion.query.clone(),
        direction: locale.dir(),
    }
}

/// Format localized returned-hit summary (for current page only; never implies excluded totals).
pub fn format_page_results_status(returned: usize, has_more: bool, locale: Locale) -> String {
    if returned == 0 {
        return LocaleStrings::load(locale).drive_search_no_results.clone();
    }
    let digits = format_localized_count(locale, returned);
    match (locale, has_more) {
        (Locale::Ar, true) => format!("عرض {digits} نتائج · تتوفر المزيد"),
        (Locale::Ar, false) => format!("عرض {digits} نتائج"),
        (Locale::En, true) => format!("Showing {digits} results · More available"),
        (Locale::En, false) => format!("Showing {digits} results"),
    }
}
