//! ACL-first Arabic and English Drive search service (S06-03).
//!
//! Search matches through PostgreSQL's `search_ar`, `search_en` and `search_trgm` GIN
//! indexes first and intersects candidate items with the exact S06-02 ACL path/boundary/org
//! ceiling inside a single SQL statement (`permitted_items AS MATERIALIZED`) before any
//! scoring, ranking, pagination or suggestion extraction runs.
//!
//! Link-only sessions are rejected unconditionally through the same S06-02 [`decide`] matrix.
//! Pagination cursors are authenticated with a workspace-keyed MAC bound to scope
//! (`region`, `tenant_id`, `workspace_id`), actor, filters, query MAC, `acl_epoch`,
//! `normalizer_rev` and the last `(score, item_id)` key; stale epochs are rejected and
//! winners are reauthorized against the primary before release.

use crate::clock::Clock;
use crate::drive::acl::{
    cap_role, decide, AclAuthority, Actor, Authority, Authorizer, LinkCap, Standing,
};
use crate::drive::indexer::{OutboxLeaseRow, SearchChunkRow};
use crate::drive::{DriveDbRole, DriveError, ScopedTx};
use maktab_crypto::blob::WorkspaceBlobKeys;
use maktab_crypto::{base64url_decode, base64url_encode, constant_time_eq, Mac32};
use maktab_protocol::auth::UnixTime;
use maktab_protocol::drive::{
    AclEpoch, DriveErrorCode, DriveScope, EventId, ItemId, ItemKind, Revision, VersionId,
};
use maktab_protocol::search::{
    escape_and_isolate_snippet, find_literal_byte_ranges, fold_query, fold_query_arabic_light,
    is_fuzzy_eligible, normalize_for_search, split_mixed_script_query, ByteRange,
    SearchElapsedBucket, SearchField, SearchHit, SearchLocator, SearchMatchKind, SearchRequest,
    SearchResponse, SearchSnippet, SearchSuggestion, SearchTelemetryOutcome, MAX_SNIPPET_CHARS,
    NORMALIZER_REV,
};
use maktab_protocol::sharing::{ShareAction, ShareRole};
use maktab_protocol::ActorId;
use std::collections::BTreeSet;
use std::sync::Arc;
use uuid::Uuid;

/// Maximum literal match highlights extracted per returned snippet.
const MAX_HIGHLIGHTS_PER_SNIPPET: usize = 16;

/// Maximum consecutive SQL keyset fetch rounds when winners on a page fail re-authorization,
/// preventing both premature pagination termination and unbounded scanning.
const MAX_REAUTH_ROUNDS: usize = 8;

/// Strict word-similarity threshold (`pg_trgm.strict_word_similarity_threshold`) used for
/// fuzzy typo matching. Calibrated on PostgreSQL 16 so typos like `mangment` -> `management`
/// (~0.43) and `contarct` -> `contract` (~0.385) match while unrelated words like
/// `report` -> `import` (~0.27) do not.
pub const FUZZY_STRICT_WORD_THRESHOLD: &str = "0.38";

/// Looser `strict_word_similarity` threshold used ONLY over ACL-authorized chunks to build
/// "Did you mean ...?" suggestions when exact/stem hits are absent.
pub const SUGGESTION_STRICT_WORD_THRESHOLD: &str = "0.28";

/// Minimum local trigram Dice similarity between a query token and a candidate word from an
/// authorized chunk before emitting a "Did you mean ...?" suggestion.
const MIN_SUGGESTION_TOKEN_SIMILARITY: f64 = 0.25;

/// One winning chunk returned from the single-SQL index-backed ACL-filtered query.
#[derive(Clone, Debug)]
pub struct SearchBatchHit {
    pub item_id: ItemId,
    pub version_id: VersionId,
    pub kind: ItemKind,
    pub part: i32,
    pub field: SearchField,
    pub locator_json: String,
    pub original_text: String,
    pub score: f64,
    pub is_exact_or_stem: bool,
}

/// Parameters for the single-SQL index-backed ACL-filtered search and suggestion queries.
#[derive(Clone, Debug)]
pub struct SqlSearchParams<'a> {
    pub actor_id: ActorId,
    pub group_ids: &'a [Uuid],
    pub is_member: bool,
    pub min_role_rank: i16,
    pub ar_light_query: &'a str,
    pub folded_query: &'a str,
    pub mixed_ar: Option<&'a str>,
    pub mixed_en: Option<&'a str>,
    pub fuzzy_eligible: bool,
    pub normalizer_rev: i32,
    pub app: Option<ItemKind>,
    pub folder: Option<ItemId>,
    pub after_score: Option<f64>,
    pub after_item_id: Option<ItemId>,
    pub limit: u32,
}

/// Transactional PostgreSQL operations backing ACL-filtered search, indexing and the
/// `drive.index.version` outbox worker.
pub trait SearchTxBackend {
    /// Atomically replace every `search_chunks` row of `item_id` inside the scoped transaction.
    fn replace_search_chunks(
        &mut self,
        scope: DriveScope,
        item_id: ItemId,
        chunks: &[SearchChunkRow],
    ) -> Result<(), DriveError>;

    /// Read the server-managed `drive_items.content_revision` (bumped only on title/head
    /// changes, never on move, boundary, owner transfer or trash/restore).
    fn get_item_content_revision(
        &mut self,
        scope: DriveScope,
        item_id: ItemId,
    ) -> Result<Revision, DriveError>;

    /// Execute the single-SQL index-backed, ACL-filtered search query: matches via `search_ar`,
    /// `search_en` and `search_trgm` GIN indexes, intersects with the S06-02 ACL path/boundary
    /// inside `permitted_items AS MATERIALIZED`, and returns keyset-paginated item winners.
    fn search_acl_filtered(
        &mut self,
        scope: DriveScope,
        params: &SqlSearchParams<'_>,
    ) -> Result<Vec<SearchBatchHit>, DriveError>;

    /// Execute `EXPLAIN (FORMAT TEXT)` on the exact single-SQL ACL-filtered query.
    fn explain_acl_filtered(
        &mut self,
        scope: DriveScope,
        params: &SqlSearchParams<'_>,
    ) -> Result<String, DriveError>;

    /// Fetch up to `limit` top ACL-authorized chunks matching at the looser suggestion
    /// threshold when exact/stem hits are absent, for "Did you mean ...?" extraction.
    fn suggest_acl_filtered(
        &mut self,
        scope: DriveScope,
        params: &SqlSearchParams<'_>,
    ) -> Result<Vec<(ItemId, String)>, DriveError>;

    /// List live, non-vault, non-folder items whose `head_id` lacks chunks at `normalizer_rev`
    /// or lags behind `drive_items.content_revision`.
    fn list_items_needing_reindex(
        &mut self,
        scope: DriveScope,
        normalizer_rev: i32,
    ) -> Result<Vec<(ItemId, VersionId, Revision)>, DriveError>;

    /// Count stored `search_chunks` rows for one item (used by verification and purge checks).
    fn count_item_chunks(&mut self, scope: DriveScope, item_id: ItemId) -> Result<u64, DriveError>;

    /// Mark the point one job starts at, so a failed job can be undone on its own.
    fn savepoint(&mut self) -> Result<(), DriveError>;

    /// Keep what the job did since [`SearchTxBackend::savepoint`].
    fn release_savepoint(&mut self) -> Result<(), DriveError>;

    /// Undo what the job did since [`SearchTxBackend::savepoint`], database errors included.
    fn rollback_to_savepoint(&mut self) -> Result<(), DriveError>;

    /// Lease up to `limit` due outbox events for `topic` using `FOR UPDATE SKIP LOCKED`,
    /// incrementing `attempts` and setting `lease_id` and `lease_until`.
    fn lease_outbox_events(
        &mut self,
        scope: DriveScope,
        topic: &str,
        lease_id: Uuid,
        now: UnixTime,
        lease_until: UnixTime,
        limit: u32,
    ) -> Result<Vec<OutboxLeaseRow>, DriveError>;

    /// Mark a leased outbox event completed (`done_at = now`).
    fn complete_outbox_event(
        &mut self,
        scope: DriveScope,
        event_id: EventId,
        lease_id: Uuid,
        now: UnixTime,
    ) -> Result<(), DriveError>;

    /// Release a leased outbox event for retry at `next_due_at`.
    fn retry_outbox_event(
        &mut self,
        scope: DriveScope,
        event_id: EventId,
        lease_id: Uuid,
        next_due_at: UnixTime,
    ) -> Result<(), DriveError>;

    /// Mark a leased outbox event dead-lettered (`dead_at = now`) after exhausting retries.
    fn dead_letter_outbox_event(
        &mut self,
        scope: DriveScope,
        event_id: EventId,
        lease_id: Uuid,
        now: UnixTime,
    ) -> Result<(), DriveError>;
}

/// Regional ACL-filtered Drive search service.
pub struct SearchService {
    authority: Arc<AclAuthority>,
    clock: Arc<dyn Clock>,
    keys: WorkspaceBlobKeys,
    normalizer_rev: i32,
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
        }
    }

    pub fn with_normalizer_rev(mut self, rev: i32) -> Self {
        self.normalizer_rev = rev.max(1);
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

        if tx.role() != DriveDbRole::App || !actor.tenant_bound {
            self.emit_authorize(auth_start, SearchTelemetryOutcome::Denied);
            return Err(DriveError::new(DriveErrorCode::Forbidden));
        }

        // Verify workspace key scope matches the transaction scope before minting/verifying cursors.
        if !self.keys_match_scope(scope) {
            self.emit_authorize(auth_start, SearchTelemetryOutcome::Denied);
            return Err(DriveError::new(DriveErrorCode::Forbidden));
        }

        // 1. Validate query bounds & normalize (light Arabic for stemming, full fold for
        //    English / trigram / literal matching).
        let limit = match request.validate_bounds() {
            Ok(limit) => limit,
            Err(code) => {
                self.emit_authorize(auth_start, SearchTelemetryOutcome::Rejected);
                return Err(DriveError::new(code));
            }
        };
        let (Some(folded_query), Some(ar_light_query)) =
            (fold_query(&request.q), fold_query_arabic_light(&request.q))
        else {
            self.emit_authorize(auth_start, SearchTelemetryOutcome::Rejected);
            return Err(DriveError::new(DriveErrorCode::InvalidInput));
        };

        // 2. Read primary ACL epoch, actor standing/groups, and workspace org ceiling.
        let epoch = AclAuthority::primary_epoch(tx.backend(), scope).map_err(|d| {
            self.emit_authorize(auth_start, SearchTelemetryOutcome::Denied);
            DriveError::from(d)
        })?;
        let (principal, _valid_until) = self
            .authority
            .principal_in(tx.backend(), scope, actor.actor_id)
            .map_err(|d| {
                self.emit_authorize(auth_start, SearchTelemetryOutcome::Denied);
                DriveError::from(d)
            })?;
        let Some(policy_min) = self.authority.policy().search_min_role else {
            self.emit_authorize(auth_start, SearchTelemetryOutcome::Denied);
            return Err(DriveError::new(DriveErrorCode::Forbidden));
        };
        let workspace = tx.backend().get_workspace(scope)?;

        // 3. Validate and authenticate pagination cursor (bound to workspace scope, actor,
        //    filters, query MAC, primary acl_epoch and normalizer_rev).
        let query_mac = self.keys.compute_request_mac(
            "drive.search.query.v1",
            &[ar_light_query.as_bytes(), folded_query.as_bytes()],
        );
        let initial_after = match request.cursor.as_deref() {
            Some(cursor) => {
                let decoded = decode_search_cursor(
                    &self.keys,
                    scope,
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
        self.emit_authorize(auth_start, SearchTelemetryOutcome::Authorized);

        let rank_start = self.clock.now();
        let _rank_span = tracing::info_span!(
            "search.rank",
            tenant_id = scope.tenant_id.0.as_u128(),
            workspace_id = scope.workspace_id.0.as_u128(),
            region = scope.region.as_str(),
        )
        .entered();

        // Intersect policy search_min_role with workspace.ceiling (same cap_role as S06-02).
        let Some(min_role_rank) = minimum_uncapped_role_rank(policy_min, workspace.ceiling) else {
            self.emit_rank(rank_start, 0, SearchTelemetryOutcome::Ranked);
            return Ok(SearchResponse {
                hits: Vec::new(),
                next_cursor: None,
                suggestion: None,
            });
        };

        // 5. Execute single-SQL index-backed ACL-filtered search with bounded keyset re-fetch
        //    so pagination never stops early if winners fail primary re-authorization.
        let group_ids: Vec<Uuid> = principal.groups.iter().map(|g| g.0).collect();
        let is_member = principal.standing == Standing::Member;
        let (mixed_ar_owned, mixed_en_owned) =
            build_mixed_script_pair(&ar_light_query, &folded_query);
        let fuzzy_eligible = is_fuzzy_eligible(&folded_query);

        let page_len = limit as usize;
        let mut released_hits: Vec<SearchHit> = Vec::with_capacity(page_len);
        let mut released_originals: Vec<String> = Vec::new();
        let mut exact_stem_count: usize = 0;
        let mut scan_after = initial_after;
        let mut last_cursor_key: Option<(u64, ItemId)> = None;
        let mut has_more = false;
        let mut seen_items: BTreeSet<ItemId> = BTreeSet::new();

        for _round in 0..MAX_REAUTH_ROUNDS {
            let needed = page_len.saturating_sub(released_hits.len());
            if needed == 0 {
                break;
            }
            let fetch_limit = u32::try_from(needed.saturating_add(1)).unwrap_or(u32::MAX);
            let params = SqlSearchParams {
                actor_id: principal.actor_id,
                group_ids: &group_ids,
                is_member,
                min_role_rank,
                ar_light_query: &ar_light_query,
                folded_query: &folded_query,
                mixed_ar: mixed_ar_owned.as_deref(),
                mixed_en: mixed_en_owned.as_deref(),
                fuzzy_eligible,
                normalizer_rev: self.normalizer_rev,
                app: request.app,
                folder: request.folder,
                after_score: scan_after.map(|(bits, _)| f64::from_bits(bits)),
                after_item_id: scan_after.map(|(_, id)| id),
                limit: fetch_limit,
            };
            let mut batch = tx.backend().search_acl_filtered(scope, &params)?;

            // Re-check primary acl_epoch before releasing any winners.
            let epoch_after = AclAuthority::primary_epoch(tx.backend(), scope).map_err(|d| {
                self.emit_rank(rank_start, 0, SearchTelemetryOutcome::Denied);
                DriveError::from(d)
            })?;
            if epoch_after != epoch {
                self.emit_rank(rank_start, 0, SearchTelemetryOutcome::Rejected);
                return Err(DriveError::new(DriveErrorCode::Conflict));
            }

            let batch_has_more = batch.len() > needed;
            if batch_has_more {
                batch.truncate(needed);
            }
            if batch.is_empty() {
                has_more = false;
                break;
            }

            let mut advanced = false;
            for hit in batch {
                let hit_key = (canonical_score_bits(hit.score), hit.item_id);
                scan_after = Some(hit_key);
                advanced = true;
                if !seen_items.insert(hit.item_id) {
                    continue;
                }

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
                let Ok(eff) = self.authority.resolve_in(
                    tx.backend(),
                    scope,
                    actor.actor_id,
                    hit.item_id,
                    false,
                ) else {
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

                let locator: SearchLocator =
                    serde_json::from_str(&hit.locator_json).unwrap_or(SearchLocator::Title);
                let snippet = build_snippet(&hit.original_text, &folded_query);
                if hit.is_exact_or_stem {
                    exact_stem_count += 1;
                }
                released_originals.push(hit.original_text);
                last_cursor_key = Some(hit_key);
                released_hits.push(SearchHit {
                    item_id: hit.item_id,
                    version_id: hit.version_id,
                    kind: live_row.kind,
                    field: hit.field,
                    locator,
                    snippet,
                });
                if released_hits.len() >= page_len {
                    break;
                }
            }

            has_more = batch_has_more;
            if released_hits.len() >= page_len || !batch_has_more || !advanced {
                break;
            }
        }

        // If every scanned winner failed re-auth and we hit MAX_REAUTH_ROUNDS while rows remain,
        // emit the last scanned key so the caller can continue pagination without stalling.
        let cursor_key = if released_hits.is_empty() {
            scan_after
        } else {
            last_cursor_key.or(scan_after)
        };
        let next_cursor = if has_more {
            cursor_key.map(|(score_bits, item_id)| {
                encode_search_cursor(
                    &self.keys,
                    scope,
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

        // 6. Optional "Did you mean ...?" suggestion on page 1 when exact/stem hits are absent,
        //    derived strictly from ACL-authorized chunks (never from hidden items).
        let suggestion = if request.cursor.is_none() && fuzzy_eligible && exact_stem_count == 0 {
            let mut suggestion = extract_suggestion_from_texts(&folded_query, &released_originals);
            if suggestion.is_none() && released_hits.is_empty() {
                let suggest_params = SqlSearchParams {
                    actor_id: principal.actor_id,
                    group_ids: &group_ids,
                    is_member,
                    min_role_rank,
                    ar_light_query: &ar_light_query,
                    folded_query: &folded_query,
                    mixed_ar: mixed_ar_owned.as_deref(),
                    mixed_en: mixed_en_owned.as_deref(),
                    fuzzy_eligible: true,
                    normalizer_rev: self.normalizer_rev,
                    app: request.app,
                    folder: request.folder,
                    after_score: None,
                    after_item_id: None,
                    limit: 5,
                };
                let candidates = tx.backend().suggest_acl_filtered(scope, &suggest_params)?;
                let mut auth_texts = Vec::new();
                for (item_id, text) in candidates {
                    if let Ok(eff) = self.authority.resolve_in(
                        tx.backend(),
                        scope,
                        actor.actor_id,
                        item_id,
                        false,
                    ) {
                        let auth = Authority::Account {
                            item_id,
                            effective: eff,
                        };
                        if self
                            .authority
                            .require(tx, &auth, ShareAction::Search)
                            .is_ok()
                        {
                            auth_texts.push(text);
                        }
                    }
                }
                suggestion = extract_suggestion_from_texts(&folded_query, &auth_texts);
            }
            suggestion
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
            suggestion,
        })
    }

    /// Inspect PostgreSQL's `EXPLAIN (FORMAT TEXT)` for the exact single-SQL index-backed
    /// ACL-filtered search query executed for `actor` and `request`.
    pub fn explain_plan(
        &self,
        tx: &mut ScopedTx<'_>,
        actor: &Actor,
        request: &SearchRequest,
    ) -> Result<String, DriveError> {
        let limit = request.validate_bounds().map_err(DriveError::new)?;
        let folded_query =
            fold_query(&request.q).ok_or_else(|| DriveError::new(DriveErrorCode::InvalidInput))?;
        let ar_light_query = fold_query_arabic_light(&request.q)
            .ok_or_else(|| DriveError::new(DriveErrorCode::InvalidInput))?;
        let scope = tx.scope();
        let (principal, _) = self
            .authority
            .principal_in(tx.backend(), scope, actor.actor_id)?;
        let policy_min = self
            .authority
            .policy()
            .search_min_role
            .ok_or_else(|| DriveError::new(DriveErrorCode::Forbidden))?;
        let workspace = tx.backend().get_workspace(scope)?;
        let min_role_rank = minimum_uncapped_role_rank(policy_min, workspace.ceiling)
            .ok_or_else(|| DriveError::new(DriveErrorCode::Forbidden))?;

        let group_ids: Vec<Uuid> = principal.groups.iter().map(|g| g.0).collect();
        let (mixed_ar_owned, mixed_en_owned) =
            build_mixed_script_pair(&ar_light_query, &folded_query);
        let params = SqlSearchParams {
            actor_id: principal.actor_id,
            group_ids: &group_ids,
            is_member: principal.standing == Standing::Member,
            min_role_rank,
            ar_light_query: &ar_light_query,
            folded_query: &folded_query,
            mixed_ar: mixed_ar_owned.as_deref(),
            mixed_en: mixed_en_owned.as_deref(),
            fuzzy_eligible: is_fuzzy_eligible(&folded_query),
            normalizer_rev: self.normalizer_rev,
            app: request.app,
            folder: request.folder,
            after_score: None,
            after_item_id: None,
            limit: limit.saturating_add(1),
        };
        tx.backend().explain_acl_filtered(scope, &params)
    }

    fn keys_match_scope(&self, scope: DriveScope) -> bool {
        self.keys.region() == scope.region
            && self.keys.tenant_id() == scope.tenant_id
            && self.keys.workspace_id() == scope.workspace_id
    }

    fn emit_authorize(&self, started: UnixTime, outcome: SearchTelemetryOutcome) {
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

    fn emit_rank(&self, started: UnixTime, returned_count: u64, outcome: SearchTelemetryOutcome) {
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

/// Find the smallest uncapped [`ShareRole`] rank whose capped role under `ceiling` satisfies
/// `policy_min.max(ShareRole::Viewer)`. Returns `None` when the org ceiling forbids search.
fn minimum_uncapped_role_rank(
    policy_min: ShareRole,
    ceiling: maktab_protocol::acl::Permissions,
) -> Option<i16> {
    let required = policy_min.max(ShareRole::Viewer);
    [
        ShareRole::Viewer,
        ShareRole::Commenter,
        ShareRole::Editor,
        ShareRole::Owner,
    ]
    .into_iter()
    .find(|&role| cap_role(role, ceiling) >= required)
    .map(ShareRole::rank)
}

/// Build mixed-script `(arabic_light_tokens, english_folded_tokens)` when a query mixes
/// Arabic and Latin scripts.
fn build_mixed_script_pair(ar_light: &str, folded: &str) -> (Option<String>, Option<String>) {
    let Some((_, en_part)) = split_mixed_script_query(folded) else {
        return (None, None);
    };
    let ar_part = split_mixed_script_query(ar_light)
        .map(|(a, _)| a)
        .unwrap_or_else(|| String::from(ar_light));
    (Some(ar_part), Some(en_part))
}

/// Extract a "Did you mean ...?" suggestion from ACL-authorized chunk texts by replacing
/// each misspelled query token with the closest authorized vocabulary word.
fn extract_suggestion_from_texts(
    folded_query: &str,
    authorized_texts: &[String],
) -> Option<SearchSuggestion> {
    if authorized_texts.is_empty() {
        return None;
    }
    let query_tokens: Vec<&str> = folded_query.split_whitespace().collect();
    if query_tokens.is_empty() {
        return None;
    }

    // Collect distinct candidate words `(folded, display)` strictly from authorized texts.
    let mut vocab: Vec<(String, String)> = Vec::new();
    let mut seen_folded: BTreeSet<String> = BTreeSet::new();
    for text in authorized_texts {
        for raw_word in text.split(|c: char| !c.is_alphanumeric()) {
            if raw_word.chars().count() < 3 {
                continue;
            }
            let (folded_word, _) = normalize_for_search(raw_word);
            if folded_word.chars().count() < 3 || folded_word.chars().all(|c| c.is_ascii_digit()) {
                continue;
            }
            if seen_folded.insert(folded_word.clone()) {
                vocab.push((folded_word, String::from(raw_word)));
            }
        }
    }
    if vocab.is_empty() {
        return None;
    }

    let mut suggested_tokens = Vec::with_capacity(query_tokens.len());
    let mut changed = false;

    for &qtok in &query_tokens {
        if qtok.chars().all(|c| c.is_ascii_digit()) {
            suggested_tokens.push(String::from(qtok));
            continue;
        }
        // Keep exact vocabulary matches as-is.
        if let Some((_, disp)) = vocab.iter().find(|(f, _)| f == qtok) {
            suggested_tokens.push(disp.clone());
            continue;
        }
        let mut best: Option<(f64, &str)> = None;
        for (cand_folded, cand_disp) in &vocab {
            let sim = trigram_dice_similarity(qtok, cand_folded);
            if sim >= MIN_SUGGESTION_TOKEN_SIMILARITY && best.is_none_or(|(b, _)| sim > b) {
                best = Some((sim, cand_disp.as_str()));
            }
        }
        if let Some((_, best_disp)) = best {
            suggested_tokens.push(String::from(best_disp));
            changed = true;
        } else {
            suggested_tokens.push(String::from(qtok));
        }
    }

    if !changed {
        return None;
    }
    let candidate = suggested_tokens.join(" ");
    let (candidate_folded, _) = normalize_for_search(&candidate);
    if candidate_folded == folded_query {
        return None;
    }
    Some(SearchSuggestion {
        text: candidate.clone(),
        query: candidate,
    })
}

fn trigram_set(word: &str) -> BTreeSet<[char; 3]> {
    let mut padded = Vec::with_capacity(word.chars().count() + 3);
    padded.push(' ');
    padded.push(' ');
    padded.extend(word.chars());
    padded.push(' ');
    let mut out = BTreeSet::new();
    for win in padded.windows(3) {
        out.insert([win[0], win[1], win[2]]);
    }
    out
}

fn trigram_dice_similarity(a: &str, b: &str) -> f64 {
    let ta = trigram_set(a);
    let tb = trigram_set(b);
    if ta.is_empty() || tb.is_empty() {
        return 0.0;
    }
    let inter = ta.intersection(&tb).count() as f64;
    let union = ta.union(&tb).count() as f64;
    if union == 0.0 {
        0.0
    } else {
        inter / union
    }
}

/// Convert a non-negative finite score to a total-order sortable `u64` key so `score DESC`
/// pagination is completely deterministic across floats.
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
    scope: DriveScope,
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
    let mac = cursor_mac(keys, scope, actor_id, app, folder, query_mac, &payload);
    payload.extend_from_slice(&mac.as_bytes()[..16]);
    base64url_encode(&payload)
}

fn decode_search_cursor(
    keys: &WorkspaceBlobKeys,
    scope: DriveScope,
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
    let expected = cursor_mac(keys, scope, actor_id, app, folder, query_mac, payload);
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
    scope: DriveScope,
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
            scope.region.as_str().as_bytes(),
            scope.tenant_id.0.as_bytes(),
            scope.workspace_id.0.as_bytes(),
            actor_id.0.as_bytes(),
            app_bytes,
            folder_slice,
            query_mac.as_bytes(),
            payload,
        ],
    )
}
