//! Bilingual Drive search and Templates Gallery client helpers (S06-03).
//!
//! * [`SearchQueryBuilder`] validates query bounds (non-blank after folding, <= 256 scalars,
//!   bounded `<= 50` page size) and builds regional `POST /v1/workspaces/{w}/search` payloads
//!   without ever accepting or sending an allowed-ID list from the client.
//! * [`HighlightSegment`] splits a [`SearchSnippet`] into alternating plain/highlighted
//!   segments using exact UTF-8 byte ranges for literal matches, and yields a single plain
//!   segment for stem-only/fuzzy hits (never fabricating highlight spans).
//! * [`TemplateGalleryClient`] builds regional gallery endpoint paths, filters localized
//!   template cards, and builds idempotent `instantiate` requests.

use maktab_protocol::drive::{DriveErrorCode, ItemId, ItemKind};
use maktab_protocol::search::{
    fold_query, ByteRange, InstantiateTemplateRequest, ListTemplatesQuery, SearchMatchKind,
    SearchRequest, SearchSnippet, TemplateCategory, TemplateEditionSummary, TemplateId,
    TemplateLocale, DEFAULT_SEARCH_PAGE_SIZE, MAX_SEARCH_PAGE_SIZE,
};
use maktab_protocol::{HomeRegion, WorkspaceId};

/// Regional Drive search & templates endpoint paths for one workspace.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WorkspaceSearchRoutes {
    region: HomeRegion,
    workspace_id: WorkspaceId,
}

impl WorkspaceSearchRoutes {
    pub const fn new(region: HomeRegion, workspace_id: WorkspaceId) -> Self {
        Self {
            region,
            workspace_id,
        }
    }

    pub fn base_url(self) -> String {
        format!(
            "https://{}/v1/workspaces/{}",
            self.region.hostname(),
            self.workspace_id.0
        )
    }

    /// `POST W/search`
    pub fn search_url(self) -> String {
        format!("{}/search", self.base_url())
    }

    /// `GET W/templates?locale=&category=&app=`
    pub fn list_templates_url(self, query: ListTemplatesQuery) -> String {
        let mut url = format!("{}/templates?locale={}", self.base_url(), query.locale);
        if let Some(cat) = query.category {
            url.push_str("&category=");
            url.push_str(cat.as_str());
        }
        if let Some(app) = query.app {
            url.push_str("&app=");
            url.push_str(app.as_str());
        }
        url
    }

    /// `GET W/templates/{id}/editions/{n}`
    pub fn template_edition_url(self, template_id: TemplateId, edition: i32) -> String {
        format!(
            "{}/templates/{}/editions/{edition}",
            self.base_url(),
            template_id.0
        )
    }

    /// `POST W/templates/{id}/editions/{n}/instantiate`
    pub fn instantiate_url(self, template_id: TemplateId, edition: i32) -> String {
        format!(
            "{}/templates/{}/editions/{edition}/instantiate",
            self.base_url(),
            template_id.0
        )
    }

    /// `POST W/items/{i}/templates`
    pub fn publish_template_url(self, item_id: ItemId) -> String {
        format!("{}/items/{}/templates", self.base_url(), item_id.0)
    }
}

/// Validated builder for `POST W/search` requests.
#[derive(Clone, Debug)]
pub struct SearchQueryBuilder {
    q: String,
    app: Option<ItemKind>,
    folder: Option<ItemId>,
    cursor: Option<String>,
    limit: u32,
}

impl SearchQueryBuilder {
    pub fn new(q: impl Into<String>) -> Self {
        Self {
            q: q.into(),
            app: None,
            folder: None,
            cursor: None,
            limit: DEFAULT_SEARCH_PAGE_SIZE,
        }
    }

    pub fn app(mut self, app: ItemKind) -> Self {
        self.app = Some(app);
        self
    }

    pub fn folder(mut self, folder: ItemId) -> Self {
        self.folder = Some(folder);
        self
    }

    pub fn cursor(mut self, cursor: impl Into<String>) -> Self {
        self.cursor = Some(cursor.into());
        self
    }

    pub fn limit(mut self, limit: u32) -> Self {
        self.limit = limit;
        self
    }

    /// Build a validated [`SearchRequest`], rejecting blank-after-folding queries, queries
    /// above 256 Unicode scalars, folder app filters, and page sizes outside `1..=50`.
    pub fn build(self) -> Result<SearchRequest, DriveErrorCode> {
        if self.limit == 0 || self.limit > MAX_SEARCH_PAGE_SIZE {
            return Err(DriveErrorCode::InvalidInput);
        }
        let req = SearchRequest {
            q: self.q,
            app: self.app,
            folder: self.folder,
            cursor: self.cursor,
            limit: Some(self.limit),
        };
        let _ = req.validate_bounds()?;
        if fold_query(&req.q).is_none() {
            return Err(DriveErrorCode::InvalidInput);
        }
        Ok(req)
    }
}

/// One display segment of a search snippet (either plain text or an exact literal highlight).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HighlightSegment<'a> {
    pub text: &'a str,
    pub highlighted: bool,
}

/// Split a [`SearchSnippet`] into ordered plain and highlighted UTF-8 slices.
///
/// For stem-only or fuzzy hits (`SearchMatchKind::StemOrFuzzy`), never fabricates a highlight
/// span and returns a single unhighlighted segment covering the escaped, bidi-isolated text.
pub fn snippet_segments(snippet: &SearchSnippet) -> Vec<HighlightSegment<'_>> {
    if snippet.match_kind != SearchMatchKind::Literal || snippet.highlight_ranges.is_empty() {
        return vec![HighlightSegment {
            text: &snippet.text,
            highlighted: false,
        }];
    }
    split_highlighted(&snippet.text, &snippet.highlight_ranges)
}

/// Split arbitrary UTF-8 `text` by sorted, non-overlapping half-open byte ranges.
pub fn split_highlighted<'a>(text: &'a str, ranges: &[ByteRange]) -> Vec<HighlightSegment<'a>> {
    let mut segments = Vec::new();
    let mut cursor = 0usize;
    for range in ranges {
        if range.start < cursor
            || range.end > text.len()
            || range.is_empty()
            || !text.is_char_boundary(range.start)
            || !text.is_char_boundary(range.end)
        {
            continue;
        }
        if range.start > cursor {
            segments.push(HighlightSegment {
                text: &text[cursor..range.start],
                highlighted: false,
            });
        }
        segments.push(HighlightSegment {
            text: &text[range.start..range.end],
            highlighted: true,
        });
        cursor = range.end;
    }
    if cursor < text.len() {
        segments.push(HighlightSegment {
            text: &text[cursor..],
            highlighted: false,
        });
    }
    segments
}

/// Build a validated `POST W/templates/{id}/editions/{n}/instantiate` request body.
pub fn build_instantiate_request(
    folder: ItemId,
    name: impl Into<String>,
) -> Result<InstantiateTemplateRequest, DriveErrorCode> {
    let req = InstantiateTemplateRequest {
        folder,
        name: name.into(),
    };
    req.validate()?;
    Ok(req)
}

/// Client-side bilingual filter for already-authorized gallery cards.
pub fn filter_gallery_cards<'a>(
    cards: &'a [TemplateEditionSummary],
    category: Option<TemplateCategory>,
    app: Option<ItemKind>,
    locale: TemplateLocale,
    search_filter: Option<&str>,
) -> Vec<&'a TemplateEditionSummary> {
    let folded_filter = search_filter.and_then(fold_query);
    cards
        .iter()
        .filter(|card| category.is_none_or(|c| card.category == c))
        .filter(|card| app.is_none_or(|a| card.app == a))
        .filter(|card| {
            let Some(ref needle) = folded_filter else {
                return true;
            };
            let (title, desc) = match locale {
                TemplateLocale::Ar => (&card.title_ar, &card.description_ar),
                TemplateLocale::En => (&card.title_en, &card.description_en),
            };
            let folded_title = fold_query(title).unwrap_or_default();
            let folded_desc = fold_query(desc).unwrap_or_default();
            folded_title.contains(needle) || folded_desc.contains(needle)
        })
        .collect()
}
