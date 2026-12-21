//! Sandboxed text extraction, UTF-8 chunking and revision-fenced search indexing (S06-03).
//!
//! Extraction is strictly network-free, executes no formulas, calls no external OCR, and
//! excludes hidden, policy-redacted, comment and secret blocks. Part 0 is always reserved
//! for the item title (`field = 'title'`). At publish time the indexer locks the workspace
//! and item, compares live `head_id`, `revision`, Vault and Trash eligibility, replaces
//! prior rows atomically, and discards stale attempts.

use crate::clock::Clock;
use crate::drive::blobs::DriveBlobService;
use crate::drive::{DriveDbRole, DriveError, DriveTxBackend, OutboxInsert, ScopedTx};
use core::fmt;
use maktab_crypto::blob::WorkspaceBlobKeys;
use maktab_crypto::SecureRandom;
use maktab_protocol::auth::UnixTime;
use maktab_protocol::drive::{
    DriveErrorCode, DriveScope, EventId, ItemId, ItemKind, Revision, VersionId,
};
use maktab_protocol::search::{
    normalize_arabic_light, normalize_for_search, SearchElapsedBucket, SearchField, SearchLocator,
    SearchTelemetryOutcome, MAX_SEARCH_CHUNK_BYTES, NORMALIZER_REV,
};
use maktab_protocol::OperationId;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use uuid::Uuid;

/// Outbox topic for revision-keyed indexing jobs queued on commit, rename, restore or
/// normalizer upgrade. Matches S06-01 `blobs.rs`.
pub const TOPIC_INDEX_VERSION: &str = "drive.index.version";

/// Visibility class of an extracted block. Only [`Self::Visible`] enters `search_chunks`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockVisibility {
    Visible,
    Hidden,
    PolicyRedacted,
    Comment,
    Secret,
    /// Raw spreadsheet formula source; never executed or indexed (only displayed values are).
    FormulaSource,
}

/// One logical text block in a versioned projection document.
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
pub struct ExtractableBlock {
    pub locator: SearchLocator,
    pub text: String,
    pub visibility: BlockVisibility,
}

impl fmt::Debug for ExtractableBlock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExtractableBlock")
            .field("locator", &self.locator)
            .field("visibility", &self.visibility)
            .field("byte_len", &self.text.len())
            .finish()
    }
}

/// Versioned sandbox projection document extracted from native formats (Nosos, Jadawel,
/// Shara2e7, Rosoom, Wathaeq, plain File) without network, formula execution or external OCR.
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
pub struct ProjectionDocument {
    pub schema_version: u32,
    pub kind: ItemKind,
    pub blocks: Vec<ExtractableBlock>,
}

impl fmt::Debug for ProjectionDocument {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProjectionDocument")
            .field("schema_version", &self.schema_version)
            .field("kind", &self.kind)
            .field("block_count", &self.blocks.len())
            .finish()
    }
}

impl ProjectionDocument {
    pub const CURRENT_SCHEMA: u32 = 1;

    pub fn new(kind: ItemKind, blocks: Vec<ExtractableBlock>) -> Self {
        Self {
            schema_version: Self::CURRENT_SCHEMA,
            kind,
            blocks,
        }
    }

    pub fn from_json_bytes(bytes: &[u8]) -> Result<Self, IndexError> {
        let doc: Self =
            serde_json::from_slice(bytes).map_err(|_| IndexError::MalformedProjection)?;
        if doc.schema_version != Self::CURRENT_SCHEMA || doc.kind.is_folder() {
            return Err(IndexError::MalformedProjection);
        }
        Ok(doc)
    }

    pub fn to_json_bytes(&self) -> Vec<u8> {
        serde_json::to_vec(self).unwrap_or_default()
    }
}

/// Immutable version snapshot handed to a [`SearchAdapter`] in the network-free sandbox.
#[derive(Clone)]
pub struct FrozenVersion {
    pub item_id: ItemId,
    pub version_id: VersionId,
    pub source_revision: Revision,
    pub kind: ItemKind,
    pub title: String,
    pub projection: ProjectionDocument,
}

impl fmt::Debug for FrozenVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FrozenVersion")
            .field("item_id", &self.item_id)
            .field("version_id", &self.version_id)
            .field("source_revision", &self.source_revision)
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

/// Bounded resource limits for sandbox extraction and chunk partitioning.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Limits {
    /// Maximum UTF-8 bytes per chunk (clamped to `<= 8192`).
    pub max_chunk_bytes: usize,
    /// Maximum total body chunks (excluding part 0 title).
    pub max_body_chunks: usize,
    /// Maximum cumulative UTF-8 bytes across all body chunks before truncating.
    pub max_total_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_chunk_bytes: MAX_SEARCH_CHUNK_BYTES,
            max_body_chunks: 512,
            max_total_bytes: 2 * 1024 * 1024,
        }
    }
}

/// One extracted, pre-normalized chunk ready for `search_chunks`.
#[derive(Clone, Eq, PartialEq)]
pub struct Chunk {
    pub part: i32,
    pub field: SearchField,
    pub locator: SearchLocator,
    pub original_text: String,
    /// Lightly normalized text preserving `ة` and `ى` for `pg_catalog.arabic` Snowball stemming.
    pub ar_light: String,
    /// Fully folded text for `pg_catalog.english`, `pg_trgm` fuzzy matching and literal matching.
    pub folded: String,
}

impl fmt::Debug for Chunk {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Chunk")
            .field("part", &self.part)
            .field("field", &self.field)
            .field("locator", &self.locator)
            .field("byte_len", &self.original_text.len())
            .finish()
    }
}

/// Database row written into `search_chunks`.
#[derive(Clone, Eq, PartialEq)]
pub struct SearchChunkRow {
    pub item_id: ItemId,
    pub version_id: VersionId,
    pub part: i32,
    pub field: SearchField,
    pub locator_json: String,
    pub original_text: String,
    pub ar_light: String,
    pub folded: String,
    pub normalizer_rev: i32,
    pub source_revision: Revision,
}

impl fmt::Debug for SearchChunkRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SearchChunkRow")
            .field("item_id", &self.item_id)
            .field("version_id", &self.version_id)
            .field("part", &self.part)
            .field("field", &self.field)
            .field("normalizer_rev", &self.normalizer_rev)
            .field("source_revision", &self.source_revision)
            .finish_non_exhaustive()
    }
}

/// Errors produced by a sandboxed [`SearchAdapter`]. Carries no document text or secrets.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IndexError {
    MalformedProjection,
    UnsupportedKind,
    InvalidLimits,
    Encoding,
}

impl fmt::Display for IndexError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MalformedProjection => f.write_str("malformed_projection"),
            Self::UnsupportedKind => f.write_str("unsupported_kind"),
            Self::InvalidLimits => f.write_str("invalid_limits"),
            Self::Encoding => f.write_str("encoding"),
        }
    }
}

impl std::error::Error for IndexError {}

/// S06-03 sandboxed extraction and folding contract.
pub trait SearchAdapter: Send + Sync {
    fn chunks(&self, source: &FrozenVersion, limits: Limits) -> Result<Vec<Chunk>, IndexError>;
    fn fold(&self, text: &str) -> (String, Vec<(usize, usize)>);
}

/// Extraction outcome including explicit partial-indexing reporting.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExtractedChunks {
    pub chunks: Vec<Chunk>,
    pub truncated: bool,
}

/// Default sandboxed adapter supporting Nosos, Jadawel, Shara2e7, Rosoom, Wathaeq and File.
///
/// Extracts visible text in logical order, ignores hidden/redacted/comment/secret/formula
/// blocks, reserves part 0 for the file title, and partitions body blocks into `<= 8 KiB`
/// UTF-8 chunks with stable app locators.
#[derive(Clone, Copy, Debug, Default)]
pub struct DefaultSearchAdapter;

impl DefaultSearchAdapter {
    pub fn extract_with_status(
        &self,
        source: &FrozenVersion,
        limits: Limits,
    ) -> Result<ExtractedChunks, IndexError> {
        if source.kind.is_folder() || source.projection.kind != source.kind {
            return Err(IndexError::UnsupportedKind);
        }
        let max_chunk_bytes = limits.max_chunk_bytes.min(MAX_SEARCH_CHUNK_BYTES);
        if max_chunk_bytes < 4 {
            return Err(IndexError::InvalidLimits);
        }

        let mut chunks = Vec::new();
        let title_text = truncate_utf8(&source.title, max_chunk_bytes);
        let title_ar_light = normalize_arabic_light(title_text);
        let (title_folded, _) = self.fold(title_text);
        chunks.push(Chunk {
            part: 0,
            field: SearchField::Title,
            locator: SearchLocator::Title,
            original_text: String::from(title_text),
            ar_light: title_ar_light,
            folded: title_folded,
        });

        let mut truncated = false;
        let mut total_body_bytes = 0usize;
        let mut next_part: i32 = 1;

        for block in &source.projection.blocks {
            if block.visibility != BlockVisibility::Visible {
                continue;
            }
            let text = block.text.trim();
            if text.is_empty() {
                continue;
            }
            for piece in split_utf8_chunks(text, max_chunk_bytes) {
                if usize::try_from(next_part - 1).unwrap_or(usize::MAX) >= limits.max_body_chunks {
                    truncated = true;
                    break;
                }
                let remaining = limits.max_total_bytes.saturating_sub(total_body_bytes);
                if remaining == 0 {
                    truncated = true;
                    break;
                }
                let slice = if piece.len() > remaining {
                    truncated = true;
                    truncate_utf8(piece, remaining)
                } else {
                    piece
                };
                if slice.is_empty() {
                    truncated = true;
                    break;
                }
                let ar_light = normalize_arabic_light(slice);
                let (folded, _) = self.fold(slice);
                chunks.push(Chunk {
                    part: next_part,
                    field: SearchField::Body,
                    locator: block.locator.clone(),
                    original_text: String::from(slice),
                    ar_light,
                    folded,
                });
                total_body_bytes = total_body_bytes.saturating_add(slice.len());
                next_part = next_part.checked_add(1).ok_or(IndexError::InvalidLimits)?;
                if truncated {
                    break;
                }
            }
            if truncated {
                break;
            }
        }

        Ok(ExtractedChunks { chunks, truncated })
    }
}

impl SearchAdapter for DefaultSearchAdapter {
    fn chunks(&self, source: &FrozenVersion, limits: Limits) -> Result<Vec<Chunk>, IndexError> {
        Ok(self.extract_with_status(source, limits)?.chunks)
    }

    fn fold(&self, text: &str) -> (String, Vec<(usize, usize)>) {
        normalize_for_search(text)
    }
}

fn truncate_utf8(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

fn split_utf8_chunks(text: &str, max_bytes: usize) -> Vec<&str> {
    if text.len() <= max_bytes {
        return vec![text];
    }
    let mut out = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        if rest.len() <= max_bytes {
            out.push(rest);
            break;
        }
        let candidate = truncate_utf8(rest, max_bytes);
        // Prefer splitting on a whitespace boundary when available in the second half.
        let split_at = candidate
            .rfind(char::is_whitespace)
            .filter(|&idx| idx > max_bytes / 2)
            .unwrap_or(candidate.len());
        let split_at = if split_at == 0 {
            candidate.len()
        } else {
            split_at
        };
        let (head, tail) = rest.split_at(split_at);
        let head = head.trim_end();
        if !head.is_empty() {
            out.push(head);
        }
        rest = tail.trim_start();
    }
    out
}

/// Result of publishing an indexing attempt.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct IndexPublishReport {
    pub outcome: SearchTelemetryOutcome,
    pub indexed_chunks: usize,
    pub truncated: bool,
    pub normalizer_rev: i32,
}

/// Revision-fenced index publisher.
pub struct IndexerService {
    adapter: Arc<dyn SearchAdapter>,
    clock: Arc<dyn Clock>,
    rng: Arc<dyn SecureRandom>,
    keys: WorkspaceBlobKeys,
    normalizer_rev: i32,
    limits: Limits,
}

impl IndexerService {
    pub fn new(clock: Arc<dyn Clock>, rng: Arc<dyn SecureRandom>, keys: WorkspaceBlobKeys) -> Self {
        Self {
            adapter: Arc::new(DefaultSearchAdapter),
            clock,
            rng,
            keys,
            normalizer_rev: NORMALIZER_REV,
            limits: Limits::default(),
        }
    }

    pub fn with_adapter(mut self, adapter: Arc<dyn SearchAdapter>) -> Self {
        self.adapter = adapter;
        self
    }

    pub fn with_normalizer_rev(mut self, rev: i32) -> Self {
        self.normalizer_rev = rev.max(1);
        self
    }

    pub fn with_limits(mut self, limits: Limits) -> Self {
        self.limits = limits;
        self
    }

    pub fn normalizer_rev(&self) -> i32 {
        self.normalizer_rev
    }

    /// Read an item's live `content_revision` (bumped only on title/head changes).
    pub fn content_revision(
        &self,
        tx: &mut ScopedTx<'_>,
        item_id: ItemId,
    ) -> Result<Revision, DriveError> {
        let scope = tx.scope();
        tx.backend().get_item_content_revision(scope, item_id)
    }

    /// Lock the workspace and item, compare live `head_id`, `revision`, Vault and Trash
    /// eligibility, replace prior `search_chunks` atomically, and discard stale attempts.
    pub fn publish(
        &self,
        tx: &mut ScopedTx<'_>,
        op_id: OperationId,
        source: &FrozenVersion,
    ) -> Result<IndexPublishReport, DriveError> {
        let started = self.clock.now();
        let scope = tx.scope();
        let _span = tracing::info_span!(
            "index.publish",
            tenant_id = scope.tenant_id.0.as_u128(),
            workspace_id = scope.workspace_id.0.as_u128(),
            doc_id = source.item_id.0.as_u128(),
            region = scope.region.as_str(),
            op_id = op_id.0.as_u128(),
        )
        .entered();

        if tx.role() != DriveDbRole::App {
            self.emit_publish(started, SearchTelemetryOutcome::Denied);
            return Err(DriveError::new(DriveErrorCode::Forbidden));
        }

        // 1. Lock workspace first, then target item.
        let _ws = tx.backend().lock_workspace(scope)?;
        let locked = tx.backend().lock_items_sorted(scope, &[source.item_id])?;
        let Some(item) = locked.into_iter().next() else {
            self.emit_publish(started, SearchTelemetryOutcome::Discarded);
            return Ok(IndexPublishReport {
                outcome: SearchTelemetryOutcome::Discarded,
                indexed_chunks: 0,
                truncated: false,
                normalizer_rev: self.normalizer_rev,
            });
        };

        // 2. Reject Vault items, folders, or trashed paths immediately.
        if item.vault || item.kind.is_folder() || !tx.backend().is_item_live(scope, item.item_id)? {
            self.emit_publish(started, SearchTelemetryOutcome::Discarded);
            return Ok(IndexPublishReport {
                outcome: SearchTelemetryOutcome::Discarded,
                indexed_chunks: 0,
                truncated: false,
                normalizer_rev: self.normalizer_rev,
            });
        }

        // 3. Compare live head_id and content_revision; discard stale attempts.
        //    Non-content updates (move, boundary, owner transfer, trash/restore) do not bump
        //    `content_revision`, so chunks stay valid without churn.
        let live_content_rev = tx
            .backend()
            .get_item_content_revision(scope, item.item_id)?;
        if item.head_id != Some(source.version_id) || live_content_rev != source.source_revision {
            self.emit_publish(started, SearchTelemetryOutcome::StaleDiscarded);
            return Ok(IndexPublishReport {
                outcome: SearchTelemetryOutcome::StaleDiscarded,
                indexed_chunks: 0,
                truncated: false,
                normalizer_rev: self.normalizer_rev,
            });
        }

        // 4. Filter to visible blocks BEFORE invoking any adapter (default or custom) so
        //    custom adapters can never see or index hidden, redacted, comment, secret or
        //    formula-source blocks.
        let visible_blocks: Vec<ExtractableBlock> = source
            .projection
            .blocks
            .iter()
            .filter(|b| b.visibility == BlockVisibility::Visible)
            .cloned()
            .collect();
        let effective_source = FrozenVersion {
            title: item.name.clone(),
            projection: ProjectionDocument {
                schema_version: source.projection.schema_version,
                kind: source.projection.kind,
                blocks: visible_blocks,
            },
            ..source.clone()
        };
        let max_chunk_bytes = self.limits.max_chunk_bytes.min(MAX_SEARCH_CHUNK_BYTES);
        let (chunks, truncated) = {
            let default = DefaultSearchAdapter;
            let extracted = default
                .extract_with_status(&effective_source, self.limits)
                .map_err(|_| DriveError::new(DriveErrorCode::InvalidInput))?;
            let adapter_chunks = self
                .adapter
                .chunks(&effective_source, self.limits)
                .map_err(|_| DriveError::new(DriveErrorCode::InvalidInput))?;
            validate_adapter_chunks(&adapter_chunks, self.limits, max_chunk_bytes)?;
            (adapter_chunks, extracted.truncated)
        };

        let mut rows = Vec::with_capacity(chunks.len());
        for chunk in chunks {
            let locator_json = serde_json::to_string(&chunk.locator)
                .map_err(|_| DriveError::new(DriveErrorCode::InvalidInput))?;
            // Recompute normalized text defensively so custom adapters cannot inject
            // unnormalized or divergent searchable terms.
            let ar_light = normalize_arabic_light(&chunk.original_text);
            let (folded, _) = normalize_for_search(&chunk.original_text);
            rows.push(SearchChunkRow {
                item_id: item.item_id,
                version_id: source.version_id,
                part: chunk.part,
                field: chunk.field,
                locator_json,
                original_text: chunk.original_text,
                ar_light,
                folded,
                normalizer_rev: self.normalizer_rev,
                source_revision: live_content_rev,
            });
        }

        // 5. Replace prior chunks atomically for this item.
        let indexed_chunks = rows.len();
        tx.backend()
            .replace_search_chunks(scope, item.item_id, &rows)?;

        let outcome = if truncated {
            SearchTelemetryOutcome::Partial
        } else {
            SearchTelemetryOutcome::Published
        };
        self.emit_publish(started, outcome);

        Ok(IndexPublishReport {
            outcome,
            indexed_chunks,
            truncated,
            normalizer_rev: self.normalizer_rev,
        })
    }

    /// Queue revision-keyed reindex jobs for every live standard item whose chunks are
    /// absent or indexed at an older normalizer revision.
    pub fn enqueue_normalizer_upgrade(&self, tx: &mut ScopedTx<'_>) -> Result<usize, DriveError> {
        if tx.role() != DriveDbRole::App {
            return Err(DriveError::new(DriveErrorCode::Forbidden));
        }
        let scope = tx.scope();
        let outdated = tx
            .backend()
            .list_items_needing_reindex(scope, self.normalizer_rev)?;
        let now = self.clock.now();
        for (item_id, head_id, revision) in &outdated {
            enqueue_index_event_in(
                tx.backend(),
                scope,
                &self.keys,
                self.rng.as_ref(),
                now,
                *item_id,
                *head_id,
                *revision,
                &self.normalizer_rev.to_be_bytes(),
            )?;
        }
        Ok(outdated.len())
    }

    fn emit_publish(&self, started: UnixTime, outcome: SearchTelemetryOutcome) {
        let elapsed_ms = self
            .clock
            .now()
            .secs()
            .saturating_sub(started.secs())
            .saturating_mul(1_000);
        let bucket = SearchElapsedBucket::from_millis(elapsed_ms);
        let index_revision = u64::try_from(self.normalizer_rev).unwrap_or(0);
        tracing::info!(
            name: "index.publish",
            index_revision = index_revision,
            elapsed_bucket = bucket.as_str(),
            outcome = outcome.as_str(),
        );
    }
}

/// Queue a revision-keyed encrypted outbox event for indexing a live standard item.
///
/// The same item, version and revision are queued once per `cause`. A job that was already
/// consumed has to be asked for again under a cause of its own: an empty one stands for the
/// change that made the revision.
#[allow(clippy::too_many_arguments)]
pub(crate) fn enqueue_index_event_in(
    backend: &mut dyn DriveTxBackend,
    scope: DriveScope,
    keys: &WorkspaceBlobKeys,
    rng: &dyn SecureRandom,
    now: UnixTime,
    item_id: ItemId,
    version_id: VersionId,
    revision: Revision,
    cause: &[u8],
) -> Result<(), DriveError> {
    let event_bytes: [u8; 16] =
        maktab_crypto::random_array(rng).map_err(|_| DriveErrorCode::Unavailable)?;
    let event_id = EventId(Uuid::from_bytes(event_bytes));
    let revision_bytes = revision.0.to_be_bytes();
    let mut key: Vec<&[u8]> = vec![
        item_id.0.as_bytes(),
        version_id.0.as_bytes(),
        &revision_bytes,
    ];
    if !cause.is_empty() {
        key.push(cause);
    }
    let dedupe = keys
        .compute_request_mac(TOPIC_INDEX_VERSION, &key)
        .as_bytes()
        .to_vec();
    let payload = serde_json::json!({
        "item_id": item_id.0,
        "version_id": version_id.0,
        "revision": revision.0,
        "vault": false,
    })
    .to_string();
    let payload_cipher = keys
        .seal_outbox_payload(rng, TOPIC_INDEX_VERSION, event_id, payload.as_bytes())
        .map_err(|_| DriveErrorCode::Unavailable)?;
    backend.enqueue_outbox(
        scope,
        &OutboxInsert {
            event_id,
            topic: String::from(TOPIC_INDEX_VERSION),
            dedupe,
            payload_cipher,
            due_at: now,
        },
    )
}

fn validate_adapter_chunks(
    chunks: &[Chunk],
    limits: Limits,
    max_chunk_bytes: usize,
) -> Result<(), DriveError> {
    if chunks.is_empty() {
        return Err(DriveError::new(DriveErrorCode::InvalidInput));
    }
    let mut total_body_bytes = 0usize;
    let mut body_count = 0usize;
    for (idx, chunk) in chunks.iter().enumerate() {
        let expected_part =
            i32::try_from(idx).map_err(|_| DriveError::new(DriveErrorCode::InvalidInput))?;
        if chunk.part != expected_part || chunk.original_text.len() > max_chunk_bytes {
            return Err(DriveError::new(DriveErrorCode::InvalidInput));
        }
        if idx == 0 {
            if chunk.field != SearchField::Title || chunk.locator != SearchLocator::Title {
                return Err(DriveError::new(DriveErrorCode::InvalidInput));
            }
        } else {
            if chunk.field != SearchField::Body {
                return Err(DriveError::new(DriveErrorCode::InvalidInput));
            }
            body_count += 1;
            total_body_bytes = total_body_bytes.saturating_add(chunk.original_text.len());
            if body_count > limits.max_body_chunks || total_body_bytes > limits.max_total_bytes {
                return Err(DriveError::new(DriveErrorCode::InvalidInput));
            }
        }
    }
    Ok(())
}

/// One leased row from `outbox` handed to [`IndexWorker`].
#[derive(Clone)]
pub struct OutboxLeaseRow {
    pub event_id: EventId,
    pub topic: String,
    pub payload_cipher: Vec<u8>,
    pub attempts: i32,
}

impl fmt::Debug for OutboxLeaseRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OutboxLeaseRow")
            .field("event_id", &self.event_id)
            .field("topic", &self.topic)
            .field("attempts", &self.attempts)
            .finish_non_exhaustive()
    }
}

/// Retry, lease and dead-letter settings for [`IndexWorker`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct IndexWorkerConfig {
    /// Maximum events leased per batch.
    pub batch_size: u32,
    /// Duration of one worker lease in seconds.
    pub lease_secs: u64,
    /// Initial retry backoff in seconds (doubled on each failure up to `max_backoff_secs`).
    pub base_backoff_secs: u64,
    /// Upper bound on exponential retry backoff in seconds.
    pub max_backoff_secs: u64,
    /// Attempts before an event is marked dead-lettered (`dead_at = now`).
    pub max_attempts: i32,
}

impl Default for IndexWorkerConfig {
    fn default() -> Self {
        Self {
            batch_size: 32,
            lease_secs: 30,
            base_backoff_secs: 5,
            max_backoff_secs: 300,
            max_attempts: 5,
        }
    }
}

impl IndexWorkerConfig {
    /// Compute bounded exponential backoff in seconds for `attempt` (1-indexed).
    pub fn backoff_secs(self, attempt: i32) -> u64 {
        let shift = u32::try_from(attempt.saturating_sub(1))
            .unwrap_or(0)
            .min(20);
        let mult = 1u64.checked_shl(shift).unwrap_or(u64::MAX);
        self.base_backoff_secs
            .saturating_mul(mult)
            .min(self.max_backoff_secs.max(1))
    }
}

/// Outcome counters from one [`IndexWorker::process_batch`] pass.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct IndexWorkerReport {
    pub leased: usize,
    pub published: usize,
    pub discarded: usize,
    pub retried: usize,
    pub dead_lettered: usize,
}

#[derive(Deserialize)]
struct IndexEventPayload {
    item_id: Uuid,
    version_id: Uuid,
    #[serde(default)]
    vault: bool,
}

/// Regional outbox consumer for `drive.index.version` that decrypts queued events, loads
/// the committed Standard projection blob, calls [`IndexerService::publish`], and applies
/// exponential backoff retries and dead-lettering on repeated failures.
pub struct IndexWorker {
    indexer: Arc<IndexerService>,
    blobs: Arc<DriveBlobService>,
    clock: Arc<dyn Clock>,
    rng: Arc<dyn SecureRandom>,
    keys: WorkspaceBlobKeys,
    config: IndexWorkerConfig,
}

impl IndexWorker {
    pub fn new(
        indexer: Arc<IndexerService>,
        blobs: Arc<DriveBlobService>,
        clock: Arc<dyn Clock>,
        rng: Arc<dyn SecureRandom>,
        keys: WorkspaceBlobKeys,
    ) -> Self {
        Self {
            indexer,
            blobs,
            clock,
            rng,
            keys,
            config: IndexWorkerConfig::default(),
        }
    }

    pub fn with_config(mut self, config: IndexWorkerConfig) -> Self {
        self.config = config;
        self
    }

    /// Lease up to `config.batch_size` due `drive.index.version` events and process them.
    pub fn process_batch(&self, tx: &mut ScopedTx<'_>) -> Result<IndexWorkerReport, DriveError> {
        if tx.role() != DriveDbRole::App {
            return Err(DriveError::new(DriveErrorCode::Forbidden));
        }
        let scope = tx.scope();
        let now = self.clock.now();
        let lease_id = Uuid::from_bytes(
            maktab_crypto::random_array::<16>(self.rng.as_ref())
                .map_err(|_| DriveErrorCode::Unavailable)?,
        );
        let lease_until = now.plus(self.config.lease_secs.max(1));
        let leased = tx.backend().lease_outbox_events(
            scope,
            TOPIC_INDEX_VERSION,
            lease_id,
            now,
            lease_until,
            self.config.batch_size.max(1),
        )?;

        let mut report = IndexWorkerReport {
            leased: leased.len(),
            ..IndexWorkerReport::default()
        };

        for event in leased {
            // Each job stands alone: a database error in one would otherwise abort the
            // transaction, and with it the results and retry counts of all the others.
            tx.backend().savepoint()?;
            let outcome = self.handle_event(tx, &event);
            if outcome.is_ok() {
                tx.backend().release_savepoint()?;
            } else {
                tx.backend().rollback_to_savepoint()?;
            }
            match outcome {
                Ok(EventOutcome::Published) => {
                    tx.backend()
                        .complete_outbox_event(scope, event.event_id, lease_id, now)?;
                    report.published += 1;
                }
                Ok(EventOutcome::Discarded) => {
                    tx.backend()
                        .complete_outbox_event(scope, event.event_id, lease_id, now)?;
                    report.discarded += 1;
                }
                Err(_) => {
                    if event.attempts >= self.config.max_attempts.max(1) {
                        tx.backend().dead_letter_outbox_event(
                            scope,
                            event.event_id,
                            lease_id,
                            now,
                        )?;
                        report.dead_lettered += 1;
                    } else {
                        let delay = self.config.backoff_secs(event.attempts);
                        tx.backend().retry_outbox_event(
                            scope,
                            event.event_id,
                            lease_id,
                            now.plus(delay),
                        )?;
                        report.retried += 1;
                    }
                }
            }
        }

        Ok(report)
    }

    fn handle_event(
        &self,
        tx: &mut ScopedTx<'_>,
        event: &OutboxLeaseRow,
    ) -> Result<EventOutcome, DriveError> {
        let scope = tx.scope();
        let plain = self
            .keys
            .open_outbox_payload(TOPIC_INDEX_VERSION, event.event_id, &event.payload_cipher)
            .map_err(|_| DriveError::new(DriveErrorCode::Conflict))?;
        let payload: IndexEventPayload = serde_json::from_slice(plain.expose())
            .map_err(|_| DriveError::new(DriveErrorCode::InvalidInput))?;
        if payload.vault {
            return Ok(EventOutcome::Discarded);
        }

        let item_id = ItemId(payload.item_id);
        let version_id = VersionId(payload.version_id);

        let Some(item) = tx.backend().get_item(scope, item_id)? else {
            return Ok(EventOutcome::Discarded);
        };
        if item.vault || item.kind.is_folder() || !tx.backend().is_item_live(scope, item.item_id)? {
            return Ok(EventOutcome::Discarded);
        }
        if item.head_id != Some(version_id) {
            return Ok(EventOutcome::Discarded);
        }

        let live_content_rev = tx
            .backend()
            .get_item_content_revision(scope, item.item_id)?;
        let proj_bytes = self
            .blobs
            .read_projection_for_indexer(tx, item.item_id, version_id)?;
        let projection = ProjectionDocument::from_json_bytes(proj_bytes.expose())
            .map_err(|_| DriveError::new(DriveErrorCode::InvalidInput))?;
        let frozen = FrozenVersion {
            item_id: item.item_id,
            version_id,
            source_revision: live_content_rev,
            kind: item.kind,
            title: item.name,
            projection,
        };
        let op_id = OperationId(event.event_id.0);
        let published = self.indexer.publish(tx, op_id, &frozen)?;
        match published.outcome {
            SearchTelemetryOutcome::Published | SearchTelemetryOutcome::Partial => {
                Ok(EventOutcome::Published)
            }
            _ => Ok(EventOutcome::Discarded),
        }
    }
}

enum EventOutcome {
    Published,
    Discarded,
}
