//! ACL-first Arabic and English Drive search service (S06-03).
//!
//! Every candidate item is filtered through the S06-02 [`AclAuthority`] and its
//! [`crate::drive::acl::ShareOrgPolicy`] org ceiling — never a separate authorization path.
//! Authorized current chunks are materialized before any text matching, scoring, ranking or
//! pagination runs. Link-only sessions are rejected unconditionally. Pagination cursors are
//! authenticated with a workspace-keyed MAC bound to actor, filters, query MAC, `acl_epoch`,
//! `normalizer_rev` and the last `(score, item_id)` key; stale epochs are rejected and
//! winners are reauthorized against the primary before release.

use crate::clock::Clock;
use crate::drive::acl::{decide, AclAuthority, Actor, Authority, Authorizer, LinkCap};
use crate::drive::indexer::SearchChunkRow;
use crate::drive::{DriveDbRole, DriveError, DriveItemRow, ScopedTx};
use maktab_crypto::blob::WorkspaceBlobKeys;
use maktab_crypto::{base64url_decode, base64url_encode, constant_time_eq, Mac32};
use maktab_protocol::drive::{
    AclEpoch, DriveErrorCode, DriveScope, ItemId, ItemKind, Revision, VersionId,
};
use maktab_protocol::search::{
    escape_and_isolate_snippet, find_literal_byte_ranges, fold_query, split_mixed_script_query,
    ByteRange, SearchElapsedBucket, SearchField, SearchHit, SearchLocator, SearchMatchKind,
    SearchRequest, SearchResponse, SearchSnippet, SearchTelemetryOutcome, MAX_SNIPPET_CHARS,
    NORMALIZER_REV,
};
use maktab_protocol::sharing::ShareAction;
use maktab_protocol::ActorId;
use std::collections::BTreeMap;
use std::sync::Arc;
use uuid::Uuid;

/// Default bounded batch size for streaming authorized item UUIDs into the `permitted` CTE.
pub const DEFAULT_SEARCH_BATCH_SIZE: usize = 1_000;

/// Maximum literal match highlights extracted per returned snippet.
const MAX_HIGHLIGHTS_PER_SNIPPET: usize = 16;

/// One winning chunk returned from a single authorized batch query.
#[derive(Clone, Debug)]
pub struct SearchBatchHit {
    pub item_id: ItemId,
    pub version_id: VersionId,
    pub part: i32,
    pub field: SearchField,
    pub locator_json: String,
    pub original_text: String,
    pub score: f64,
}

/// Transactional PostgreSQL operations backing ACL-first search and indexing.
pub trait SearchTxBackend {
    /// Atomically replace every `search_chunks` row of `item_id` inside the scoped transaction.
    fn replace_search_chunks(
        &mut self,
        scope: DriveScope,
        item_id: ItemId,
        chunks: &[SearchChunkRow],
    ) -> Result<(), DriveError>;

    /// List live, non-vault, non-folder items with a committed `head_id` in scope (optionally
    /// narrowed by `app` kind and/or live `folder` subtree via `item_ancestors`).
    ///
    /// Returns candidate rows ONLY for ACL evaluation through [`AclAuthority`]; none of these
    /// items are matched, scored or exposed until authorized.
    fn list_searchable_candidates(
        &mut self,
        scope: DriveScope,
        app: Option<ItemKind>,
        folder: Option<ItemId>,
    ) -> Result<Vec<DriveItemRow>, DriveError>;

    /// Execute the ACL-first `WITH permitted AS MATERIALIZED (...)` query over a bounded batch
    /// of already-authorized item IDs.
    #[allow(clippy::too_many_arguments)]
    fn search_permitted_batch(
        &mut self,
        scope: DriveScope,
        permitted_ids: &[ItemId],
        folded_query: &str,
        mixed_ar: Option<&str>,
        mixed_en: Option<&str>,
        normalizer_rev: i32,
    ) -> Result<Vec<SearchBatchHit>, DriveError>;

    /// Return `EXPLAIN (FORMAT JSON)` for the exact ACL-first query over `permitted_ids` so
    /// tests and rollout checks can assert the `permitted` materialization barrier.
    fn explain_permitted_batch(
        &mut self,
        scope: DriveScope,
        permitted_ids: &[ItemId],
        folded_query: &str,
        mixed_ar: Option<&str>,
        mixed_en: Option<&str>,
        normalizer_rev: i32,
    ) -> Result<String, DriveError>;

    /// List live, non-vault, non-folder items whose `head_id` lacks chunks at `normalizer_rev`
    /// or lags behind `drive_items.revision`.
    fn list_items_needing_reindex(
        &mut self,
        scope: DriveScope,
        normalizer_rev: i32,
    ) -> Result<Vec<(ItemId, VersionId, Revision)>, DriveError>;

    /// Count stored `search_chunks` rows for one item (used by verification and purge checks).
    fn count_item_chunks(&mut self, scope: DriveScope, item_id: ItemId) -> Result<u64, DriveError>;
}

/// Regional ACL-first Drive search service.
pub struct SearchService {
    authority: Arc<AclAuthority>,
    clock: Arc<dyn Clock>,
    keys: WorkspaceBlobKeys,
    normalizer_rev: i32,
    batch_size: usize,
}

impl SearchService {
    pub fn new(
        authority: Arc<AclAuthority>,
        clock: Arc<dyn Clock>,
        keys: WorkspaceBlobKeys,
    ) -> Self {
        Self {
            authority,
            clock,
            keys,
            normalizer_rev: NORMALIZER_REV,
            batch_size: DEFAULT_SEARCH_BATCH_SIZE,
        }
    }

    pub fn with_normalizer_rev(mut self, rev: i32) -> Self {
        self.normalizer_rev = rev.max(1);
        self
    }

    /// Override the per-batch UUID limit (useful for multi-batch merge tests).
    pub fn with_batch_size(mut self, batch_size: usize) -> Self {
        self.batch_size = batch_size.max(1);
        self
    }

    /// Explicitly reject a share-link session attempting Drive search through the same
    /// [`decide`] authority matrix. Link sessions can never search workspace content.
    pub fn search_as_link(
        &self,
        item_id: ItemId,
        cap: LinkCap,
    ) -> Result<SearchResponse, DriveError> {
        let authority = Authority::Link { item_id, cap };
        decide(&authority, ShareAction::Search, self.authority.policy())?;
        // Unreachable because `decide` always denies `ShareAction::Search` for links.
        Err(DriveError::new(DriveErrorCode::Forbidden))
    }

    /// Execute `POST W/search {q, app?, folder?, cursor?, limit?}` under a scoped transaction.
    pub fn search(
        &self,
        tx: &mut ScopedTx<'_>,
        actor: &Actor,
        request: &SearchRequest,
    ) -> Result<SearchResponse, DriveError> {
        let auth_start = self.clock.now();
        let scope = tx.scope();
        let _span = tracing::info_span!(
            "search.authorize",
            tenant_id = scope.tenant_id.0.as_u128(),
            workspace_id = scope.workspace_id.0.as_u128(),
            region = scope.region.as_str(),
        )
        .entered();

        if tx.role() != DriveDbRole::App {
            self.emit_authorize(auth_start, SearchTelemetryOutcome::Denied);
            return Err(DriveError::new(DriveErrorCode::Forbidden));
        }
        if !actor.tenant_bound {
            self.emit_authorize(auth_start, SearchTelemetryOutcome::Denied);
            return Err(DriveError::new(DriveErrorCode::Forbidden));
        }

        // 1. Validate query bounds & fold query. Reject blank after folding and > 256 scalars.
        let limit = match request.validate_bounds() {
            Ok(limit) => limit,
            Err(code) => {
                self.emit_authorize(auth_start, SearchTelemetryOutcome::Rejected);
                return Err(DriveError::new(code));
            }
        };
        let Some(folded_query) = fold_query(&request.q) else {
            self.emit_authorize(auth_start, SearchTelemetryOutcome::Rejected);
            return Err(DriveError::new(DriveErrorCode::InvalidInput));
        };

        // 2. Read primary ACL epoch and check actor membership + org search policy ceiling.
        let epoch = AclAuthority::primary_epoch(tx.backend(), scope).map_err(|d| {
            self.emit_authorize(auth_start, SearchTelemetryOutcome::Denied);
            DriveError::from(d)
        })?;
        // Verify active, unexpired workspace standing before touching any candidates.
        let (_principal, _valid_until) = self
            .authority
            .principal_in(tx.backend(), scope, actor.actor_id)
            .map_err(|d| {
                self.emit_authorize(auth_start, SearchTelemetryOutcome::Denied);
                DriveError::from(d)
            })?;
        if self.authority.policy().search_min_role.is_none() {
            self.emit_authorize(auth_start, SearchTelemetryOutcome::Denied);
            return Err(DriveError::new(DriveErrorCode::Forbidden));
        }

        // 3. Validate and authenticate pagination cursor (bound to actor, filters, query MAC,
        //    primary acl_epoch and normalizer_rev). Reject stale epochs immediately.
        let query_mac = self
            .keys
            .compute_request_mac("drive.search.query.v1", &[folded_query.as_bytes()]);
        let after_key = match request.cursor.as_deref() {
            Some(cursor) => {
                let decoded = decode_search_cursor(
                    &self.keys,
                    actor.actor_id,
                    request.app,
                    request.folder,
                    &query_mac,
                    cursor,
                )?;
                if decoded.epoch != epoch || decoded.normalizer_rev != self.normalizer_rev {
                    self.emit_authorize(auth_start, SearchTelemetryOutcome::Rejected);
                    return Err(DriveError::new(DriveErrorCode::Conflict));
                }
                Some((decoded.last_score_bits, decoded.last_item_id))
            }
            None => None,
        };

        // 4. If a folder filter is specified, authorize it through S06-02 AclAuthority first.
        if let Some(folder_id) = request.folder {
            let Some(folder_row) = tx.backend().get_item(scope, folder_id)? else {
                self.emit_authorize(auth_start, SearchTelemetryOutcome::Denied);
                return Err(DriveError::new(DriveErrorCode::NotFound));
            };
            if folder_row.vault
                || !folder_row.kind.is_folder()
                || !tx.backend().is_item_live(scope, folder_id)?
            {
                self.emit_authorize(auth_start, SearchTelemetryOutcome::Denied);
                return Err(DriveError::new(DriveErrorCode::NotFound));
            }
            let eff = self.authority.resolve(tx, actor, folder_id).map_err(|d| {
                self.emit_authorize(auth_start, SearchTelemetryOutcome::Denied);
                DriveError::from(d)
            })?;
            let folder_auth = Authority::Account {
                item_id: folder_id,
                effective: eff,
            };
            decide(&folder_auth, ShareAction::List, self.authority.policy()).map_err(|d| {
                self.emit_authorize(auth_start, SearchTelemetryOutcome::Denied);
                DriveError::from(d)
            })?;
        }

        // 5. Compute eligible item IDs through the exact S06-02 ACL resolver + org ceiling.
        let candidates =
            tx.backend()
                .list_searchable_candidates(scope, request.app, request.folder)?;
        let mut allowed_meta: BTreeMap<ItemId, (ItemKind, Option<VersionId>, Revision)> =
            BTreeMap::new();
        let mut allowed_ids: Vec<ItemId> = Vec::new();
        for item in candidates {
            if item.vault || item.kind.is_folder() || item.trashed_at.is_some() {
                continue;
            }
            let Ok(effective) =
                self.authority
                    .resolve_in(tx.backend(), scope, actor.actor_id, item.item_id, false)
            else {
                continue;
            };
            let auth = Authority::Account {
                item_id: item.item_id,
                effective,
            };
            if decide(&auth, ShareAction::Search, self.authority.policy()).is_ok() {
                allowed_ids.push(item.item_id);
                allowed_meta.insert(item.item_id, (item.kind, item.head_id, item.revision));
            }
        }
        self.emit_authorize(auth_start, SearchTelemetryOutcome::Authorized);

        // 6. Execute batched ACL-first queries where ONLY authorized current chunks enter
        //    matching, scoring and ranking.
        let rank_start = self.clock.now();
        let _rank_span = tracing::info_span!(
            "search.rank",
            tenant_id = scope.tenant_id.0.as_u128(),
            workspace_id = scope.workspace_id.0.as_u128(),
            region = scope.region.as_str(),
        )
        .entered();

        if allowed_ids.is_empty() {
            self.emit_rank(rank_start, 0, SearchTelemetryOutcome::Ranked);
            return Ok(SearchResponse {
                hits: Vec::new(),
                next_cursor: None,
            });
        }

        let mixed = split_mixed_script_query(&folded_query);
        let mixed_ar = mixed.as_ref().map(|(a, _)| a.as_str());
        let mixed_en = mixed.as_ref().map(|(_, e)| e.as_str());

        let mut winners: Vec<SearchBatchHit> = Vec::new();
        for batch in allowed_ids.chunks(self.batch_size) {
            let batch_hits = tx.backend().search_permitted_batch(
                scope,
                batch,
                &folded_query,
                mixed_ar,
                mixed_en,
                self.normalizer_rev,
            )?;
            winners.extend(batch_hits);
        }

        // 7. Merge batch winners deterministically: score DESC, then item UUID ASC.
        winners.sort_by(|a, b| {
            canonical_score_bits(b.score)
                .cmp(&canonical_score_bits(a.score))
                .then_with(|| a.item_id.cmp(&b.item_id))
        });

        // Apply keyset pagination filter if a cursor was supplied.
        if let Some((last_score_bits, last_item_id)) = after_key {
            winners.retain(|hit| {
                let bits = canonical_score_bits(hit.score);
                bits < last_score_bits || (bits == last_score_bits && hit.item_id > last_item_id)
            });
        }

        let page_len = limit as usize;
        let has_more = winners.len() > page_len;
        winners.truncate(page_len);

        // 8. Re-check primary acl_epoch and reauthorize every winning item before release.
        let epoch_after = AclAuthority::primary_epoch(tx.backend(), scope).map_err(|d| {
            self.emit_rank(rank_start, 0, SearchTelemetryOutcome::Denied);
            DriveError::from(d)
        })?;
        if epoch_after != epoch {
            self.emit_rank(rank_start, 0, SearchTelemetryOutcome::Rejected);
            return Err(DriveError::new(DriveErrorCode::Conflict));
        }

        let mut released_hits: Vec<SearchHit> = Vec::with_capacity(winners.len());
        let mut last_released_key: Option<(u64, ItemId)> = None;

        for hit in winners {
            let Some(live_row) = tx.backend().get_item(scope, hit.item_id)? else {
                continue;
            };
            if live_row.vault
                || live_row.trashed_at.is_some()
                || live_row.head_id != Some(hit.version_id)
                || !tx.backend().is_item_live(scope, hit.item_id)?
            {
                continue;
            }
            let Ok(eff) =
                self.authority
                    .resolve_in(tx.backend(), scope, actor.actor_id, hit.item_id, false)
            else {
                continue;
            };
            let auth = Authority::Account {
                item_id: hit.item_id,
                effective: eff,
            };
            if self
                .authority
                .require(tx, &auth, ShareAction::Search)
                .is_err()
            {
                continue;
            }

            let kind = allowed_meta
                .get(&hit.item_id)
                .map(|(k, _, _)| *k)
                .unwrap_or(live_row.kind);
            let locator: SearchLocator =
                serde_json::from_str(&hit.locator_json).unwrap_or(SearchLocator::Title);
            let snippet = build_snippet(&hit.original_text, &folded_query);

            last_released_key = Some((canonical_score_bits(hit.score), hit.item_id));
            released_hits.push(SearchHit {
                item_id: hit.item_id,
                version_id: hit.version_id,
                kind,
                field: hit.field,
                locator,
                snippet,
            });
        }

        let next_cursor = if has_more {
            last_released_key.map(|(score_bits, item_id)| {
                encode_search_cursor(
                    &self.keys,
                    actor.actor_id,
                    request.app,
                    request.folder,
                    &query_mac,
                    epoch,
                    self.normalizer_rev,
                    score_bits,
                    item_id,
                )
            })
        } else {
            None
        };

        self.emit_rank(
            rank_start,
            released_hits.len() as u64,
            SearchTelemetryOutcome::Ranked,
        );

        Ok(SearchResponse {
            hits: released_hits,
            next_cursor,
        })
    }

    /// Inspect PostgreSQL's `EXPLAIN (FORMAT JSON)` for the exact ACL-first query executed for
    /// `actor` and `request`, allowing CI and rollout tests to verify the `permitted`
    /// materialization barrier before matching/scoring.
    pub fn explain_plan(
        &self,
        tx: &mut ScopedTx<'_>,
        actor: &Actor,
        request: &SearchRequest,
    ) -> Result<String, DriveError> {
        let _limit = request.validate_bounds().map_err(DriveError::new)?;
        let folded_query =
            fold_query(&request.q).ok_or_else(|| DriveError::new(DriveErrorCode::InvalidInput))?;
        let scope = tx.scope();
        let candidates =
            tx.backend()
                .list_searchable_candidates(scope, request.app, request.folder)?;
        let mut allowed_ids = Vec::new();
        for item in candidates {
            if item.vault || item.kind.is_folder() || item.trashed_at.is_some() {
                continue;
            }
            if let Ok(effective) =
                self.authority
                    .resolve_in(tx.backend(), scope, actor.actor_id, item.item_id, false)
            {
                let auth = Authority::Account {
                    item_id: item.item_id,
                    effective,
                };
                if decide(&auth, ShareAction::Search, self.authority.policy()).is_ok() {
                    allowed_ids.push(item.item_id);
                }
            }
        }
        let mixed = split_mixed_script_query(&folded_query);
        let mixed_ar = mixed.as_ref().map(|(a, _)| a.as_str());
        let mixed_en = mixed.as_ref().map(|(_, e)| e.as_str());
        tx.backend().explain_permitted_batch(
            scope,
            &allowed_ids,
            &folded_query,
            mixed_ar,
            mixed_en,
            self.normalizer_rev,
        )
    }

    fn emit_authorize(
        &self,
        started: maktab_protocol::auth::UnixTime,
        outcome: SearchTelemetryOutcome,
    ) {
        let elapsed_ms = self
            .clock
            .now()
            .secs()
            .saturating_sub(started.secs())
            .saturating_mul(1_000);
        let bucket = SearchElapsedBucket::from_millis(elapsed_ms);
        let index_revision = u64::try_from(self.normalizer_rev).unwrap_or(0);
        tracing::info!(
            name: "search.authorize",
            index_revision = index_revision,
            elapsed_bucket = bucket.as_str(),
            outcome = outcome.as_str(),
        );
    }

    fn emit_rank(
        &self,
        started: maktab_protocol::auth::UnixTime,
        returned_count: u64,
        outcome: SearchTelemetryOutcome,
    ) {
        let elapsed_ms = self
            .clock
            .now()
            .secs()
            .saturating_sub(started.secs())
            .saturating_mul(1_000);
        let bucket = SearchElapsedBucket::from_millis(elapsed_ms);
        let index_revision = u64::try_from(self.normalizer_rev).unwrap_or(0);
        tracing::info!(
            name: "search.rank",
            index_revision = index_revision,
            elapsed_bucket = bucket.as_str(),
            returned_count = returned_count,
            outcome = outcome.as_str(),
        );
    }
}

/// Convert a non-negative finite score to a total-order sortable `u64` key so `score DESC`
/// pagination is completely deterministic across floats and batches.
fn canonical_score_bits(score: f64) -> u64 {
    if !score.is_finite() || score <= 0.0 {
        0
    } else {
        score.to_bits()
    }
}

/// Build an escaped, bidi-isolated snippet. Literal hits carry exact original byte ranges and
/// mapped snippet highlight ranges; stem-only/fuzzy hits carry NO fabricated highlight spans.
pub(crate) fn build_snippet(original_text: &str, folded_query: &str) -> SearchSnippet {
    let original_ranges =
        find_literal_byte_ranges(original_text, folded_query, MAX_HIGHLIGHTS_PER_SNIPPET);
    let match_kind = if original_ranges.is_empty() {
        SearchMatchKind::StemOrFuzzy
    } else {
        SearchMatchKind::Literal
    };

    // Select a bounded window on UTF-8 char boundaries around the first literal match (or start).
    let (window, window_start) = extract_window(original_text, original_ranges.first().copied());
    let local_ranges: Vec<ByteRange> = original_ranges
        .iter()
        .filter_map(|r| {
            if r.start >= window_start && r.end <= window_start + window.len() {
                Some(ByteRange::new(r.start - window_start, r.end - window_start))
            } else {
                None
            }
        })
        .collect();

    let (escaped_text, highlight_ranges) = escape_and_isolate_snippet(window, &local_ranges);
    SearchSnippet {
        text: escaped_text,
        highlight_ranges,
        original_ranges,
        match_kind,
    }
}

fn extract_window(text: &str, focus: Option<ByteRange>) -> (&str, usize) {
    let char_offsets: Vec<(usize, char)> = text.char_indices().collect();
    if char_offsets.len() <= MAX_SNIPPET_CHARS {
        return (text, 0);
    }
    let start_char_idx = match focus {
        Some(range) => {
            let match_char_idx = char_offsets
                .iter()
                .position(|(b, _)| *b >= range.start)
                .unwrap_or(0);
            match_char_idx.saturating_sub(MAX_SNIPPET_CHARS / 4)
        }
        None => 0,
    };
    let end_char_idx = (start_char_idx + MAX_SNIPPET_CHARS).min(char_offsets.len());
    let byte_start = char_offsets[start_char_idx].0;
    let byte_end = if end_char_idx == char_offsets.len() {
        text.len()
    } else {
        char_offsets[end_char_idx].0
    };
    (&text[byte_start..byte_end], byte_start)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct DecodedSearchCursor {
    epoch: AclEpoch,
    normalizer_rev: i32,
    last_score_bits: u64,
    last_item_id: ItemId,
}

const CURSOR_DOMAIN: &str = "drive.search.cursor.v1";
/// Layout: epoch (8) + normalizer_rev (4) + last_score_bits (8) + last_item_id (16) + mac (16) = 52 bytes.
const CURSOR_PAYLOAD_LEN: usize = 36;
const CURSOR_TOTAL_LEN: usize = 52;

#[allow(clippy::too_many_arguments)]
fn encode_search_cursor(
    keys: &WorkspaceBlobKeys,
    actor_id: ActorId,
    app: Option<ItemKind>,
    folder: Option<ItemId>,
    query_mac: &Mac32,
    epoch: AclEpoch,
    normalizer_rev: i32,
    last_score_bits: u64,
    last_item_id: ItemId,
) -> String {
    let mut payload = Vec::with_capacity(CURSOR_TOTAL_LEN);
    payload.extend_from_slice(&epoch.0.to_be_bytes());
    payload.extend_from_slice(&normalizer_rev.to_be_bytes());
    payload.extend_from_slice(&last_score_bits.to_be_bytes());
    payload.extend_from_slice(last_item_id.0.as_bytes());
    let mac = cursor_mac(keys, actor_id, app, folder, query_mac, &payload);
    payload.extend_from_slice(&mac.as_bytes()[..16]);
    base64url_encode(&payload)
}

fn decode_search_cursor(
    keys: &WorkspaceBlobKeys,
    actor_id: ActorId,
    app: Option<ItemKind>,
    folder: Option<ItemId>,
    query_mac: &Mac32,
    cursor: &str,
) -> Result<DecodedSearchCursor, DriveError> {
    let raw =
        base64url_decode(cursor).map_err(|_| DriveError::new(DriveErrorCode::InvalidInput))?;
    if raw.len() != CURSOR_TOTAL_LEN {
        return Err(DriveError::new(DriveErrorCode::InvalidInput));
    }
    let (payload, tag) = raw.split_at(CURSOR_PAYLOAD_LEN);
    let expected = cursor_mac(keys, actor_id, app, folder, query_mac, payload);
    if !constant_time_eq(tag, &expected.as_bytes()[..16]) {
        return Err(DriveError::new(DriveErrorCode::InvalidInput));
    }
    let epoch = i64::from_be_bytes(
        <[u8; 8]>::try_from(&payload[0..8]).map_err(|_| DriveErrorCode::InvalidInput)?,
    );
    let normalizer_rev = i32::from_be_bytes(
        <[u8; 4]>::try_from(&payload[8..12]).map_err(|_| DriveErrorCode::InvalidInput)?,
    );
    let last_score_bits = u64::from_be_bytes(
        <[u8; 8]>::try_from(&payload[12..20]).map_err(|_| DriveErrorCode::InvalidInput)?,
    );
    let item_bytes =
        <[u8; 16]>::try_from(&payload[20..36]).map_err(|_| DriveErrorCode::InvalidInput)?;
    Ok(DecodedSearchCursor {
        epoch: AclEpoch(epoch),
        normalizer_rev,
        last_score_bits,
        last_item_id: ItemId(Uuid::from_bytes(item_bytes)),
    })
}

fn cursor_mac(
    keys: &WorkspaceBlobKeys,
    actor_id: ActorId,
    app: Option<ItemKind>,
    folder: Option<ItemId>,
    query_mac: &Mac32,
    payload: &[u8],
) -> Mac32 {
    let app_bytes = app.map_or(&b""[..], |kind| kind.as_str().as_bytes());
    let folder_bytes = folder.map(|id| *id.0.as_bytes());
    let folder_slice = folder_bytes.as_ref().map_or(&[][..], |b| &b[..]);
    keys.compute_request_mac(
        CURSOR_DOMAIN,
        &[
            actor_id.0.as_bytes(),
            app_bytes,
            folder_slice,
            query_mac.as_bytes(),
            payload,
        ],
    )
}
