//! Shared wire types, bilingual Arabic/English search normalization, highlight mapping,
//! telemetry codes and Templates Gallery contracts (S06-03).
//!
//! Search queries, document text, snippets and cursors never format into `Debug` output or
//! diagnostics. Search byte offsets ([`ByteRange`]) are distinct from native revision anchors
//! and cannot stand in for review inputs.

use crate::auth::UnixTime;
use crate::drive::{validate_item_name, DriveErrorCode, ItemId, ItemKind, Revision, VersionId};
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Active search normalizer revision stored on every `search_chunks` row.
/// Raising this triggers reindexing of all live standard revisions.
pub const NORMALIZER_REV: i32 = 1;

/// Maximum accepted raw query length in Unicode scalar values.
pub const MAX_SEARCH_QUERY_SCALARS: usize = 256;

/// Maximum items returned per search page.
pub const MAX_SEARCH_PAGE_SIZE: u32 = 50;

/// Default items returned per search page when omitted.
pub const DEFAULT_SEARCH_PAGE_SIZE: u32 = 20;

/// Maximum UTF-8 byte length of a single indexed chunk (`<= 8 KiB`).
pub const MAX_SEARCH_CHUNK_BYTES: usize = 8192;

/// Maximum trimmed template title length in Unicode scalar values.
pub const MAX_TEMPLATE_TITLE_CHARS: usize = 255;

/// Maximum trimmed template description length in Unicode scalar values.
pub const MAX_TEMPLATE_DESC_CHARS: usize = 2000;

/// Maximum snippet display length in Unicode scalar values before truncation.
pub const MAX_SNIPPET_CHARS: usize = 240;

const REDACTED: &str = "[REDACTED]";

/// Opaque template identifier within a workspace.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TemplateId(pub Uuid);

macro_rules! search_codes {
    (
        $(#[$meta:meta])*
        pub enum $name:ident { $($(#[$vmeta:meta])* $variant:ident => $code:literal),+ $(,)? }
    ) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
        pub enum $name {
            $($(#[$vmeta])* #[serde(rename = $code)] $variant,)+
        }

        impl $name {
            pub const ALL: &'static [Self] = &[$(Self::$variant),+];

            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $code,)+
                }
            }

            pub fn from_code(code: &str) -> Option<Self> {
                match code {
                    $($code => Some(Self::$variant),)+
                    _ => None,
                }
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.as_str())
            }
        }
    };
}

search_codes! {
    /// Indexed chunk field (`search_chunks.field`). Part 0 is always `Title`.
    pub enum SearchField {
        Title => "title",
        Body => "body",
    }
}

search_codes! {
    /// Whether a search hit matched literally in the folded text or only via stemming/trigram.
    /// Stem/fuzzy hits never fabricate exact highlight spans.
    pub enum SearchMatchKind {
        Literal => "literal",
        StemOrFuzzy => "stem_or_fuzzy",
    }
}

search_codes! {
    /// Supported bilingual gallery locales.
    pub enum TemplateLocale {
        Ar => "ar",
        En => "en",
    }
}

search_codes! {
    /// Curated and workspace template categories with bilingual labels.
    pub enum TemplateCategory {
        Contract => "contract",
        Budget => "budget",
        PitchDeck => "pitch_deck",
        Flowchart => "flowchart",
        General => "general",
    }
}

impl TemplateCategory {
    pub const fn label_en(self) -> &'static str {
        match self {
            Self::Contract => "Contracts & Legal",
            Self::Budget => "Budgets & Finance",
            Self::PitchDeck => "Pitch Decks",
            Self::Flowchart => "Flowcharts & Diagrams",
            Self::General => "General",
        }
    }

    pub const fn label_ar(self) -> &'static str {
        match self {
            Self::Contract => "العقود والشؤون القانونية",
            Self::Budget => "الميزانيات والمالية",
            Self::PitchDeck => "العروض التقديمية",
            Self::Flowchart => "مخططات التدفق والرسوم",
            Self::General => "عام",
        }
    }
}

search_codes! {
    /// Coarse latency buckets for `index.publish`, `search.authorize`, `search.rank`, `template.clone`.
    pub enum SearchElapsedBucket {
        Lt16Ms => "lt_16ms",
        Lt100Ms => "lt_100ms",
        Lt1S => "lt_1s",
        Lt5S => "lt_5s",
        Ge5S => "ge_5s",
    }
}

impl SearchElapsedBucket {
    pub const fn from_millis(ms: u64) -> Self {
        if ms < 16 {
            Self::Lt16Ms
        } else if ms < 100 {
            Self::Lt100Ms
        } else if ms < 1_000 {
            Self::Lt1S
        } else if ms < 5_000 {
            Self::Lt5S
        } else {
            Self::Ge5S
        }
    }
}

search_codes! {
    /// Allowlisted outcome codes for `index.publish`, `search.authorize` and `search.rank`.
    pub enum SearchTelemetryOutcome {
        Published => "published",
        Partial => "partial",
        StaleDiscarded => "stale_discarded",
        Discarded => "discarded",
        Authorized => "authorized",
        Ranked => "ranked",
        Denied => "denied",
        Rejected => "rejected",
    }
}

search_codes! {
    /// Allowlisted clone outcomes for `template.clone`.
    pub enum TemplateCloneOutcome {
        Cloned => "cloned",
        Replayed => "replayed",
        Denied => "denied",
        Retired => "retired",
        QuotaExceeded => "quota_exceeded",
        Conflict => "conflict",
        Invalid => "invalid",
        Pending => "pending",
        Rejected => "rejected",
        Expired => "expired",
        Unavailable => "unavailable",
    }
}

/// Half-open UTF-8 byte range `[start, end)` within a text buffer.
///
/// Used exclusively for search match highlighting; never interchangeable with native
/// revision or visual-diff anchors.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct ByteRange {
    pub start: usize,
    pub end: usize,
}

impl ByteRange {
    pub const fn new(start: usize, end: usize) -> Self {
        Self { start, end }
    }

    pub const fn is_empty(self) -> bool {
        self.start >= self.end
    }
}

/// Stable app-specific chunk locator stored as JSONB in `search_chunks.locator`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SearchLocator {
    Title,
    Nosos { block_id: String },
    Jadawel { sheet_id: String, cell: String },
    Shara2e7 { slide_id: String, shape_id: String },
    Rosoom { node_id: String },
    Wathaeq { page: u32 },
    File { section: u32 },
}

/// Request body for `POST W/search {q, app?, folder?, cursor?, limit?}`.
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
pub struct SearchRequest {
    pub q: String,
    pub app: Option<ItemKind>,
    pub folder: Option<ItemId>,
    pub cursor: Option<String>,
    pub limit: Option<u32>,
}

impl fmt::Debug for SearchRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SearchRequest")
            .field("q", &REDACTED)
            .field("app", &self.app)
            .field("folder", &self.folder)
            .field("has_cursor", &self.cursor.is_some())
            .field("limit", &self.limit)
            .finish()
    }
}

impl SearchRequest {
    /// Validate query scalar limit, non-folder app filter and page size ceiling.
    pub fn validate_bounds(&self) -> Result<u32, DriveErrorCode> {
        if self.q.chars().count() > MAX_SEARCH_QUERY_SCALARS {
            return Err(DriveErrorCode::InvalidInput);
        }
        if matches!(self.app, Some(ItemKind::Folder)) {
            return Err(DriveErrorCode::InvalidInput);
        }
        let limit = self.limit.unwrap_or(DEFAULT_SEARCH_PAGE_SIZE);
        if limit == 0 || limit > MAX_SEARCH_PAGE_SIZE {
            return Err(DriveErrorCode::InvalidInput);
        }
        Ok(limit)
    }
}

/// Escaped, bidi-isolated search snippet with exact highlight ranges for literal hits only.
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
pub struct SearchSnippet {
    /// HTML-escaped and Unicode FSI/PDI bidi-isolated display passage.
    pub text: String,
    /// Half-open UTF-8 byte ranges inside `text` for literal matches; empty for stem/fuzzy hits.
    pub highlight_ranges: Vec<ByteRange>,
    /// Half-open UTF-8 byte ranges inside the chunk's `original_text` for literal matches;
    /// empty for stem/fuzzy hits (never fabricated).
    pub original_ranges: Vec<ByteRange>,
    /// Distinguishes literal matches from stem-only or trigram hits.
    pub match_kind: SearchMatchKind,
}

impl fmt::Debug for SearchSnippet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SearchSnippet")
            .field("text", &REDACTED)
            .field("highlight_count", &self.highlight_ranges.len())
            .field("match_kind", &self.match_kind)
            .finish()
    }
}

/// Single authorized search hit returned by `POST W/search`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SearchHit {
    pub item_id: ItemId,
    pub version_id: VersionId,
    pub kind: ItemKind,
    pub field: SearchField,
    pub locator: SearchLocator,
    pub snippet: SearchSnippet,
}

/// "Did you mean ...?" spelling suggestion derived strictly from ACL-authorized chunks
/// when exact/stem hits are absent or sparse. Never formats into `Debug`.
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
pub struct SearchSuggestion {
    /// Display suggestion term (escaped/bidi-safe plain text from an authorized chunk).
    pub text: String,
    /// Query string to re-run when the user accepts the suggestion.
    pub query: String,
}

impl fmt::Debug for SearchSuggestion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SearchSuggestion")
            .field("text", &REDACTED)
            .field("query", &REDACTED)
            .finish()
    }
}

/// Paginated response of `POST W/search`. Deliberately omits total or excluded counts.
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
pub struct SearchResponse {
    pub hits: Vec<SearchHit>,
    pub next_cursor: Option<String>,
    /// Optional "Did you mean ...?" suggestion computed solely from authorized content
    /// when exact/stem matches are absent or sparse.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggestion: Option<SearchSuggestion>,
}

impl fmt::Debug for SearchResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SearchResponse")
            .field("hit_count", &self.hits.len())
            .field("has_next_cursor", &self.next_cursor.is_some())
            .field("has_suggestion", &self.suggestion.is_some())
            .finish()
    }
}

/// Pinned immutable edition reference used at the visual-diff integration boundary.
/// Comparisons always use this pinned version, never the live head or folded search text.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct TemplateEditionRef {
    pub template_id: TemplateId,
    pub edition: i32,
    pub item_id: ItemId,
    pub version_id: VersionId,
}

/// Query parameters for `GET W/templates?locale=&category=&app=`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ListTemplatesQuery {
    pub locale: TemplateLocale,
    pub category: Option<TemplateCategory>,
    pub app: Option<ItemKind>,
}

impl Default for ListTemplatesQuery {
    fn default() -> Self {
        Self {
            locale: TemplateLocale::Ar,
            category: None,
            app: None,
        }
    }
}

/// Localized template gallery entry for a published, readable template edition.
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
pub struct TemplateEditionSummary {
    pub template_id: TemplateId,
    pub edition: i32,
    pub app: ItemKind,
    pub category: TemplateCategory,
    pub title: String,
    pub description: String,
    pub title_ar: String,
    pub title_en: String,
    pub description_ar: String,
    pub description_en: String,
    pub published_at: UnixTime,
}

impl fmt::Debug for TemplateEditionSummary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TemplateEditionSummary")
            .field("template_id", &self.template_id)
            .field("edition", &self.edition)
            .field("app", &self.app)
            .field("category", &self.category)
            .field("published_at", &self.published_at)
            .finish_non_exhaustive()
    }
}

/// Response of `GET W/templates`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ListTemplatesResponse {
    pub templates: Vec<TemplateEditionSummary>,
}

/// Response of `GET W/templates/{id}/editions/{n}` with a gated sanitized preview.
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
pub struct TemplatePreviewResponse {
    pub summary: TemplateEditionSummary,
    /// Escaped, bidi-isolated preview excerpt of the pinned sanitized edition.
    pub preview_excerpt: String,
    /// Immutable pinned version ID backing this edition.
    pub pinned_version_id: VersionId,
}

impl fmt::Debug for TemplatePreviewResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TemplatePreviewResponse")
            .field("summary", &self.summary)
            .field("pinned_version_id", &self.pinned_version_id)
            .field("preview_excerpt", &REDACTED)
            .finish()
    }
}

/// Request body for `POST I/templates`.
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
pub struct PublishTemplateRequest {
    pub template_id: TemplateId,
    /// Optional explicit version of item `I` to pin; defaults to live `head_id`.
    pub version_id: Option<VersionId>,
    pub category: TemplateCategory,
    pub title_ar: String,
    pub title_en: String,
    pub description_ar: String,
    pub description_en: String,
}

impl fmt::Debug for PublishTemplateRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PublishTemplateRequest")
            .field("template_id", &self.template_id)
            .field("version_id", &self.version_id)
            .field("category", &self.category)
            .finish_non_exhaustive()
    }
}

impl PublishTemplateRequest {
    pub fn validate(&self) -> Result<(), DriveErrorCode> {
        validate_bilingual_text(&self.title_ar, MAX_TEMPLATE_TITLE_CHARS)?;
        validate_bilingual_text(&self.title_en, MAX_TEMPLATE_TITLE_CHARS)?;
        validate_bilingual_text(&self.description_ar, MAX_TEMPLATE_DESC_CHARS)?;
        validate_bilingual_text(&self.description_en, MAX_TEMPLATE_DESC_CHARS)?;
        Ok(())
    }
}

fn validate_bilingual_text(text: &str, max_chars: usize) -> Result<(), DriveErrorCode> {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.chars().count() > max_chars {
        return Err(DriveErrorCode::InvalidInput);
    }
    if trimmed
        .chars()
        .any(|c| c == '\0' || (c.is_control() && !matches!(c, '\n' | '\r' | '\t')))
    {
        return Err(DriveErrorCode::InvalidInput);
    }
    Ok(())
}

/// Request body for `POST W/templates/{id}/editions/{n}/instantiate`.
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
pub struct InstantiateTemplateRequest {
    pub folder: ItemId,
    pub name: String,
}

impl fmt::Debug for InstantiateTemplateRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InstantiateTemplateRequest")
            .field("folder", &self.folder)
            .field("name", &REDACTED)
            .finish()
    }
}

impl InstantiateTemplateRequest {
    pub fn validate(&self) -> Result<(), DriveErrorCode> {
        validate_item_name(&self.name)
    }
}

/// Response of `POST W/templates/{id}/editions/{n}/instantiate` (201 Created).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct InstantiateTemplateResponse {
    pub item_id: ItemId,
    pub version_id: VersionId,
    pub revision: Revision,
}

/// Strip dangerous bidirectional override/control characters and HTML-escape a text passage,
/// wrapping it in Unicode First-Strong Isolate (`U+2068`..`U+2069`).
///
/// Maps any literal highlight byte ranges from `original` into exact UTF-8 byte ranges in
/// the returned escaped, isolated string.
pub fn escape_and_isolate_snippet(
    original: &str,
    original_ranges: &[ByteRange],
) -> (String, Vec<ByteRange>) {
    let mut out = String::with_capacity(original.len() + 16);
    out.push('\u{2068}');

    // Map each original byte boundary to the start/end offset in `out`.
    let mut char_spans: Vec<(usize, usize, usize, usize)> = Vec::new();
    for (orig_start, ch) in original.char_indices() {
        let orig_end = orig_start + ch.len_utf8();
        let is_bidi_ctrl = matches!(
            ch,
            '\u{061C}'
                | '\u{200E}'
                | '\u{200F}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2066}'..='\u{2069}'
        );
        if is_bidi_ctrl || (ch.is_control() && !matches!(ch, '\n' | '\r' | '\t')) {
            continue;
        }
        let out_start = out.len();
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#x27;"),
            '\n' | '\r' | '\t' => out.push(' '),
            other => out.push(other),
        }
        let out_end = out.len();
        char_spans.push((orig_start, orig_end, out_start, out_end));
    }
    out.push('\u{2069}');

    let mut mapped_ranges = Vec::with_capacity(original_ranges.len());
    for range in original_ranges {
        if range.is_empty() {
            continue;
        }
        let mut mapped_start: Option<usize> = None;
        let mut mapped_end: usize = 0;
        for &(orig_s, orig_e, out_s, out_e) in &char_spans {
            if orig_e > range.start && orig_s < range.end {
                if mapped_start.is_none() {
                    mapped_start = Some(out_s);
                }
                mapped_end = out_e;
            }
        }
        if let Some(start) = mapped_start {
            if mapped_end > start {
                mapped_ranges.push(ByteRange::new(start, mapped_end));
            }
        }
    }

    (out, mapped_ranges)
}

#[cfg(feature = "std")]
mod normalize {
    use super::ByteRange;
    use alloc::string::String;
    use alloc::vec::Vec;
    use unicode_casefold::UnicodeCaseFold;
    use unicode_normalization::UnicodeNormalization;

    /// Normalize text for bilingual EN/AR search while returning a per-output-byte map back
    /// to half-open UTF-8 byte ranges in `input`.
    ///
    /// Matches `Wathaeq`'s `wathaeq_core::normalize_for_search`:
    /// - Groups combining marks with their base character
    /// - Applies NFC and full Unicode case folding (including `ß` -> `ss`)
    /// - Strips tatweel (`U+0640`), harakat/tashkeel (`U+064B..=U+065F`, `U+0670`, `U+06D6..=U+06ED`)
    /// - Maps `أ إ آ ٱ` -> `ا`, `ى ئ` -> `ي`, `ة` -> `ه`, `ؤ` -> `و`
    /// - Maps Arabic-Indic (`٠..٩`) and Persian (`۰..۹`) digits -> ASCII (`0..9`)
    ///
    /// Never apply this fold to content equality or identity checks.
    pub fn normalize_for_search(input: &str) -> (String, Vec<(usize, usize)>) {
        let mut normalized = String::with_capacity(input.len());
        let mut map: Vec<(usize, usize)> = Vec::with_capacity(input.len());

        let chars: Vec<(usize, char)> = input.char_indices().collect();
        let mut i = 0usize;
        while i < chars.len() {
            let (byte_idx, ch) = chars[i];
            let mut group_end = byte_idx + ch.len_utf8();
            let mut next = i + 1;
            while next < chars.len() && is_combining_mark(chars[next].1) {
                let (nb, nc) = chars[next];
                group_end = nb + nc.len_utf8();
                next += 1;
            }

            let cluster = &input[byte_idx..group_end];
            for nfc_ch in cluster.nfc() {
                if is_ignored_arabic_mark(nfc_ch) {
                    continue;
                }
                let mapped = fold_arabic_char(nfc_ch);
                for folded in mapped.case_fold() {
                    let start = normalized.len();
                    normalized.push(folded);
                    for _ in start..normalized.len() {
                        map.push((byte_idx, group_end));
                    }
                }
            }
            i = next;
        }

        (normalized, map)
    }

    fn is_combining_mark(ch: char) -> bool {
        matches!(
            ch,
            '\u{0300}'..='\u{036F}'
                | '\u{064B}'..='\u{065F}'
                | '\u{0670}'
                | '\u{06D6}'..='\u{06ED}'
        )
    }

    fn is_ignored_arabic_mark(ch: char) -> bool {
        matches!(
            ch,
            '\u{0640}'
                | '\u{064B}'..='\u{065F}'
                | '\u{0670}'
                | '\u{06D6}'..='\u{06ED}'
        )
    }

    fn fold_arabic_char(ch: char) -> char {
        match ch {
            '\u{0622}' | '\u{0623}' | '\u{0625}' | '\u{0671}' => '\u{0627}',
            '\u{0649}' | '\u{0626}' => '\u{064A}',
            '\u{0629}' => '\u{0647}',
            '\u{0624}' => '\u{0648}',
            '\u{0660}'..='\u{0669}' => char::from(b'0' + (ch as u32 - 0x0660) as u8),
            '\u{06F0}'..='\u{06F9}' => char::from(b'0' + (ch as u32 - 0x06F0) as u8),
            other => other,
        }
    }

    /// Lightly normalize text for `pg_catalog.arabic` Snowball stemming:
    /// - Groups combining marks with their base character and applies NFC
    /// - Strips tatweel (`U+0640`) and harakat/tashkeel (`U+064B..=U+065F`, `U+0670`, `U+06D6..=U+06ED`)
    /// - Maps Arabic-Indic (`٠..٩`) and Persian (`۰..۹`) digits -> ASCII (`0..9`)
    /// - Case-folds Latin letters
    /// - Preserves `ة` (`U+0629`), `ى` (`U+0649`) and hamza forms so `pg_catalog.arabic`
    ///   stems words like `المدرسة`/`مدرستنا`, `الإدارة`/`إدارة` and `بالشركة`/`شركة` accurately.
    pub fn normalize_arabic_light(input: &str) -> String {
        let mut normalized = String::with_capacity(input.len());
        let chars: Vec<(usize, char)> = input.char_indices().collect();
        let mut i = 0usize;
        while i < chars.len() {
            let (byte_idx, ch) = chars[i];
            let mut group_end = byte_idx + ch.len_utf8();
            let mut next = i + 1;
            while next < chars.len() && is_combining_mark(chars[next].1) {
                let (nb, nc) = chars[next];
                group_end = nb + nc.len_utf8();
                next += 1;
            }
            let cluster = &input[byte_idx..group_end];
            for nfc_ch in cluster.nfc() {
                if is_ignored_arabic_mark(nfc_ch) {
                    continue;
                }
                let mapped = map_digits_only(nfc_ch);
                for folded in mapped.case_fold() {
                    normalized.push(folded);
                }
            }
            i = next;
        }
        normalized
    }

    fn map_digits_only(ch: char) -> char {
        match ch {
            '\u{0660}'..='\u{0669}' => char::from(b'0' + (ch as u32 - 0x0660) as u8),
            '\u{06F0}'..='\u{06F9}' => char::from(b'0' + (ch as u32 - 0x06F0) as u8),
            other => other,
        }
    }

    /// Lightly normalize and trim a search query for `pg_catalog.arabic` stemming.
    /// Returns `None` if blank after normalization.
    pub fn fold_query_arabic_light(raw: &str) -> Option<String> {
        let light = normalize_arabic_light(raw);
        let collapsed: Vec<&str> = light.split_whitespace().collect();
        if collapsed.is_empty() {
            None
        } else {
            Some(collapsed.join(" "))
        }
    }

    /// Minimum Unicode scalar length before fuzzy trigram matching applies.
    pub const MIN_FUZZY_QUERY_CHARS: usize = 4;

    /// Return whether a folded query is eligible for trigram fuzzy matching.
    ///
    /// Fuzzy matching is suppressed when:
    /// - Any whitespace token consists solely of ASCII digits (e.g. years like `"2024"`
    ///   must never fuzzy-match `"2023"`), OR
    /// - The query (or any token in it) is shorter than [`MIN_FUZZY_QUERY_CHARS`] (4 chars),
    ///   so short prefixes like `"con"` do not flood unrelated words like `"contract"`.
    pub fn is_fuzzy_eligible(folded_query: &str) -> bool {
        let tokens: Vec<&str> = folded_query.split_whitespace().collect();
        if tokens.is_empty() || folded_query.chars().count() < MIN_FUZZY_QUERY_CHARS {
            return false;
        }
        for tok in &tokens {
            if tok.chars().all(|c| c.is_ascii_digit()) {
                return false;
            }
            if tok.chars().count() < MIN_FUZZY_QUERY_CHARS {
                return false;
            }
        }
        true
    }

    /// Normalize and trim a search query. Returns `None` if blank after folding.
    pub fn fold_query(raw: &str) -> Option<String> {
        let (folded, _) = normalize_for_search(raw);
        let collapsed: Vec<&str> = folded.split_whitespace().collect();
        if collapsed.is_empty() {
            None
        } else {
            Some(collapsed.join(" "))
        }
    }

    /// Find all non-overlapping literal matches of `folded_query` in `original`, returning
    /// exact half-open UTF-8 byte ranges `[map[s].0, map[e - 1].1)` in `original`.
    ///
    /// Returns an empty vector when `folded_query` does not occur literally (e.g. stem-only
    /// or fuzzy typo hits).
    pub fn find_literal_byte_ranges(
        original: &str,
        folded_query: &str,
        max_matches: usize,
    ) -> Vec<ByteRange> {
        let needle = folded_query.trim();
        if needle.is_empty() || max_matches == 0 {
            return Vec::new();
        }
        let (norm_haystack, offset_map) = normalize_for_search(original);
        if norm_haystack.len() < needle.len() {
            return Vec::new();
        }

        let mut matches = Vec::new();
        let mut cursor = 0usize;
        let mut last_orig_end = 0usize;

        while cursor <= norm_haystack.len().saturating_sub(needle.len()) {
            let Some(rel) = norm_haystack[cursor..].find(needle) else {
                break;
            };
            let norm_start = cursor + rel;
            let norm_end = norm_start + needle.len();
            if let (Some(&(orig_start, _)), Some(&(_, orig_end))) =
                (offset_map.get(norm_start), offset_map.get(norm_end - 1))
            {
                if orig_start >= last_orig_end && orig_end > orig_start {
                    matches.push(ByteRange::new(orig_start, orig_end));
                    if matches.len() >= max_matches {
                        break;
                    }
                    last_orig_end = orig_end;
                    cursor = norm_end;
                    continue;
                }
            }
            let step = norm_haystack[norm_start..]
                .chars()
                .next()
                .map(char::len_utf8)
                .unwrap_or(1);
            cursor = norm_start.saturating_add(step);
        }

        matches
    }

    /// If a folded query mixes Arabic-script tokens and Latin-script tokens, split it into
    /// `(arabic_tokens, latin_tokens)` so PostgreSQL can stem the Arabic side with
    /// `pg_catalog.arabic` and the English side with `pg_catalog.english` simultaneously.
    /// Digits are kept on both sides so numeric tokens still participate in conjunction.
    pub fn split_mixed_script_query(folded_query: &str) -> Option<(String, String)> {
        let mut has_arabic = false;
        let mut has_latin = false;
        let mut ar_tokens = Vec::new();
        let mut en_tokens = Vec::new();

        for token in folded_query.split_whitespace() {
            let tok_ar = token.chars().any(is_arabic_letter);
            let tok_lat = token.chars().any(|c| c.is_ascii_alphabetic());
            if tok_ar {
                has_arabic = true;
                ar_tokens.push(token);
            }
            if tok_lat {
                has_latin = true;
                en_tokens.push(token);
            }
            if !tok_ar && !tok_lat && token.chars().any(|c| c.is_ascii_digit()) {
                ar_tokens.push(token);
                en_tokens.push(token);
            }
        }

        if has_arabic && has_latin {
            Some((ar_tokens.join(" "), en_tokens.join(" ")))
        } else {
            None
        }
    }

    fn is_arabic_letter(ch: char) -> bool {
        matches!(ch, '\u{0600}'..='\u{06FF}' | '\u{0750}'..='\u{077F}' | '\u{08A0}'..='\u{08FF}')
    }
}

#[cfg(feature = "std")]
pub use normalize::{
    find_literal_byte_ranges, fold_query, fold_query_arabic_light, is_fuzzy_eligible,
    normalize_arabic_light, normalize_for_search, split_mixed_script_query, MIN_FUZZY_QUERY_CHARS,
};

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::*;

    #[test]
    fn arabic_variants_and_digit_families_normalize_identically() {
        let (a, map_a) = normalize_for_search("إِدَارَة ١۲");
        let (b, _) = normalize_for_search("اداره 12");
        assert_eq!(a, "اداره 12");
        assert_eq!(a, b);
        assert_eq!(map_a.len(), a.len());

        // Highlight exact original UTF-8 byte boundaries.
        let ranges = find_literal_byte_ranges("تقرير إِدَارَة ١۲ السنوي", &b, 10);
        assert_eq!(ranges.len(), 1);
        let slice = &"تقرير إِدَارَة ١۲ السنوي"[ranges[0].start..ranges[0].end];
        assert_eq!(slice, "إِدَارَة ١۲");
    }

    #[test]
    fn alef_hamza_tatweel_ya_taa_marbuta_ss_and_composed_accents() {
        assert_eq!(normalize_for_search("أإآٱ").0, "اااا");
        assert_eq!(normalize_for_search("ىئ").0, "يي");
        assert_eq!(normalize_for_search("ة").0, "ه");
        assert_eq!(normalize_for_search("ؤ").0, "و");
        assert_eq!(normalize_for_search("مُـدِيـر").0, "مدير");
        assert_eq!(normalize_for_search("٠١٢٣٤٥٦٧٨٩").0, "0123456789");
        assert_eq!(normalize_for_search("۰۱۲۳۴۵۶۷۸۹").0, "0123456789");
        assert_eq!(normalize_for_search("Straße").0, "strasse");
        assert_eq!(
            normalize_for_search("Cafe\u{0301}").0,
            normalize_for_search("CAFÉ").0
        );
    }

    #[test]
    fn escaped_bidi_snippet_maps_ranges_and_strips_overrides() {
        let raw = "عقد <script>\u{202E}إِدَارَة ١۲";
        let ranges = find_literal_byte_ranges(raw, "اداره 12", 4);
        assert_eq!(ranges.len(), 1);
        let (snippet, mapped) = escape_and_isolate_snippet(raw, &ranges);
        assert!(snippet.starts_with('\u{2068}'));
        assert!(snippet.ends_with('\u{2069}'));
        assert!(!snippet.contains("<script>"));
        assert!(snippet.contains("&lt;script&gt;"));
        assert!(!snippet.contains('\u{202E}'));
        assert_eq!(mapped.len(), 1);
        assert_eq!(&snippet[mapped[0].start..mapped[0].end], "إِدَارَة ١۲");
    }

    #[test]
    fn mixed_script_splitter_detects_bilingual_queries() {
        assert_eq!(
            split_mixed_script_query("عقد contract 2026"),
            Some((String::from("عقد 2026"), String::from("contract 2026")))
        );
        assert_eq!(split_mixed_script_query("عقد 2026"), None);
        assert_eq!(split_mixed_script_query("contract 2026"), None);
    }

    #[test]
    fn search_request_redacts_query_and_enforces_bounds() {
        let req = SearchRequest {
            q: String::from("secret-query-canary"),
            app: None,
            folder: None,
            cursor: Some(String::from("opaque-cursor")),
            limit: Some(50),
        };
        let dbg = format!("{req:?}");
        assert!(!dbg.contains("secret-query-canary"));
        assert!(!dbg.contains("opaque-cursor"));
        assert_eq!(req.validate_bounds(), Ok(50));

        let too_long = SearchRequest {
            q: "a".repeat(MAX_SEARCH_QUERY_SCALARS + 1),
            app: None,
            folder: None,
            cursor: None,
            limit: None,
        };
        assert_eq!(
            too_long.validate_bounds(),
            Err(DriveErrorCode::InvalidInput)
        );

        let over_limit = SearchRequest {
            q: String::from("ok"),
            app: None,
            folder: None,
            cursor: None,
            limit: Some(51),
        };
        assert_eq!(
            over_limit.validate_bounds(),
            Err(DriveErrorCode::InvalidInput)
        );
    }

    #[test]
    fn light_arabic_normalization_preserves_taa_marbuta_and_alef_maqsura() {
        assert_eq!(normalize_arabic_light("الْمَدْرَسَـة ١٢"), "المدرسة 12");
        assert_eq!(normalize_arabic_light("إِدَارَة مُستَشْفَى"), "إدارة مستشفى");
        assert_eq!(
            fold_query_arabic_light("  الشَّرِكَةُ  ۲۰۲۶ "),
            Some(String::from("الشركة 2026"))
        );
    }

    #[test]
    fn fuzzy_eligibility_excludes_digits_and_short_tokens() {
        assert!(!is_fuzzy_eligible("2024"));
        assert!(!is_fuzzy_eligible("report 2024"));
        assert!(!is_fuzzy_eligible("con"));
        assert!(!is_fuzzy_eligible("abc"));
        assert!(!is_fuzzy_eligible("a management"));
        assert!(is_fuzzy_eligible("mangment"));
        assert!(is_fuzzy_eligible("contarct"));
        assert!(is_fuzzy_eligible("الاداره"));
        assert!(is_fuzzy_eligible("project mangment"));
    }

    #[test]
    fn search_suggestion_redacts_debug_output() {
        let s = SearchSuggestion {
            text: String::from("secret-term"),
            query: String::from("secret-term"),
        };
        let dbg = format!("{s:?}");
        assert!(!dbg.contains("secret-term"));
    }
}
