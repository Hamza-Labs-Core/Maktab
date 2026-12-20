//! Revocable EU/US R2 blob gateway contracts, regional plane verification, and cost counters.
//!
//! Hard sovereignty invariant: `HomeRegion::MeKsa` and `HomeRegion::Ae` are unrepresentable
//! as [`BlobRegion`] values. Every R2 grant, authorization, and plane validation rejects KSA
//! and UAE before any bucket or Worker route can be constructed.

use crate::auth::UnixTime;
use crate::{DocumentRole, HomeRegion, MaktabErrorCode};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;
use serde::{Deserialize, Serialize};

/// Maximum single aligned chunk or upload part permitted per grant (4 MiB).
pub const MAX_BLOB_CHUNK_BYTES: u64 = 4 * 1024 * 1024;
/// Minimum byte size for every non-final Cloudflare R2 multipart upload part (5 MiB).
pub const R2_MIN_MULTIPART_PART_BYTES: u64 = 5 * 1024 * 1024;
/// Number of 4 MiB staged parts combined into each 8 MiB R2 multipart upload part.
pub const R2_STAGED_PARTS_PER_MULTIPART: u32 = 2;
/// Maximum number of 4 MiB staged parts permitted in one multi-part upload.
///
/// Finalize combines pairs of staged parts into 8 MiB R2 multipart parts (<= 256 R2 parts,
/// << R2's 10,000-part limit) and executes `4 + N + ceil(N / 2) <= 772` subrequests per
/// finalize invocation — safely below both Cloudflare Paid Workers' conservative 1,000
/// subrequest baseline and the current 10,000 default subrequest limit.
/// Measured maximum object size: `512 * 4 MiB = 2 GiB` (`2_147_483_648` bytes).
pub const MAX_STAGED_PARTS: u32 = 512;
/// Maximum total wire size in bytes of a single blob object (`MAX_STAGED_PARTS * 4 MiB` = 2 GiB).
pub const MAX_BLOB_OBJECT_BYTES: u64 = (MAX_STAGED_PARTS as u64) * MAX_BLOB_CHUNK_BYTES;
/// Base TTL (seconds) for a Phase-1 pending finalize record before Phase-2 commit.
pub const PENDING_FINALIZE_BASE_TTL_SECS: u64 = 60;
/// Additional TTL allowance (seconds) per staged part during multipart finalize.
pub const PENDING_FINALIZE_PER_PART_TTL_SECS: u64 = 2;
/// Maximum TTL cap (seconds) for a Phase-1 pending finalize record (15 minutes).
pub const PENDING_FINALIZE_MAX_TTL_SECS: u64 = 15 * 60;

/// Compute the bounded Phase-1 pending finalize TTL scaled by staged part count.
pub const fn pending_finalize_ttl_secs(part_count: usize) -> u64 {
    let scaled = PENDING_FINALIZE_BASE_TTL_SECS
        .saturating_add((part_count as u64).saturating_mul(PENDING_FINALIZE_PER_PART_TTL_SECS));
    if scaled > PENDING_FINALIZE_MAX_TTL_SECS {
        PENDING_FINALIZE_MAX_TTL_SECS
    } else {
        scaled
    }
}
/// Maximum signed grant lifetime (30 seconds).
pub const BLOB_GRANT_TTL_SECS: u64 = 30;
/// Bounded clock skew tolerated for short-lived grants and proofs.
pub const MAX_GRANT_CLOCK_SKEW_SECS: u64 = 5;
/// Minimum grace period (seconds) before an unreferenced published object may be swept for GC
/// (`PENDING_FINALIZE_MAX_TTL_SECS + MAX_GRANT_CLOCK_SKEW_SECS` = 905 s).
pub const ORPHAN_SWEEP_MIN_GRACE_SECS: u64 =
    PENDING_FINALIZE_MAX_TTL_SECS + MAX_GRANT_CLOCK_SKEW_SECS;
/// Short-lived asymmetric ES256 ticket validity window (seconds) for Worker cron orphan GC deletions.
pub const GC_TICKET_TTL_SECS: u64 = 300;
/// Hard deadline for Worker -> Regional API `POST /internal/blob/authorize` and `commit`/`confirm`.
pub const AUTHORIZE_DEADLINE_MS: u64 = 2_000;
/// Longer dedicated deadline (ms) for Worker `scheduled()` cron -> Regional API `POST /internal/blob/gc/sweep`.
pub const GC_SWEEP_DEADLINE_MS: u64 = 10_000;
/// Server-side time budget (ms) for `POST /internal/blob/gc/sweep` so partial minted tickets
/// return well before [`GC_SWEEP_DEADLINE_MS`].
pub const GC_SWEEP_SERVER_BUDGET_MS: u64 = 6_000;
/// Minimum remaining ticket lifetime (seconds) required by the Worker before issuing `BLOBS.delete`
/// (`ceil(AUTHORIZE_DEADLINE_MS / 1000) + MAX_GRANT_CLOCK_SKEW_SECS` = 7 s).
pub const GC_DELETE_MIN_REMAINING_SECS: u64 =
    AUTHORIZE_DEADLINE_MS.div_ceil(1_000) + MAX_GRANT_CLOCK_SKEW_SECS;
/// Minimum age (seconds) of `pending_delete_at` before an admin may clear a mark
/// (`GC_TICKET_TTL_SECS + MAX_GRANT_CLOCK_SKEW_SECS + ceil(AUTHORIZE_DEADLINE_MS / 1000)` = 307 s).
pub const ADMIN_CLEAR_MIN_AGE_SECS: u64 =
    GC_TICKET_TTL_SECS + MAX_GRANT_CLOCK_SKEW_SECS + AUTHORIZE_DEADLINE_MS.div_ceil(1_000);
/// Exact JOSE `typ` for signed blob grants.
pub const BLOB_GRANT_TYP: &str = "maktab-blob-grant+jwt";
/// Exact JOSE `typ` for client proof-of-possession tokens.
pub const BLOB_PROOF_TYP: &str = "maktab-blob-proof+jwt";
/// Exact JOSE `typ` for server-signed ES256 orphan GC deletion tickets.
pub const BLOB_GC_TICKET_TYP: &str = "maktab-gc-ticket+jwt";
/// Request header carrying the signed short-lived blob grant (never cookies).
pub const BLOB_GRANT_HEADER: &str = "x-maktab-blob-grant";
/// Request header carrying the single-use ES256 proof-of-possession JWS.
pub const BLOB_PROOF_HEADER: &str = "x-maktab-blob-proof";
/// Header carrying the hex SHA-256 digest of a staged chunk or verified response.
pub const BLOB_DIGEST_HEADER: &str = "x-maktab-chunk-sha256";
/// Header carrying an opaque random decision correlation ID.
pub const DECISION_ID_HEADER: &str = "x-maktab-decision-id";
/// Fixed internal authorization path on the regional API.
pub const INTERNAL_AUTHORIZE_PATH: &str = "/internal/blob/authorize";
/// Fixed internal two-phase upload commit path on the regional API (called ONLY after R2 publish).
pub const INTERNAL_COMMIT_PATH: &str = "/internal/blob/commit";
/// Fixed internal stage-1 orphan GC sweep path on the regional API (called by Worker `scheduled()` cron).
pub const INTERNAL_GC_SWEEP_PATH: &str = "/internal/blob/gc/sweep";
/// Fixed internal stage-2 orphan GC confirmation path on the regional API (called ONLY after R2 delete).
pub const INTERNAL_GC_CONFIRM_PATH: &str = "/internal/blob/gc/confirm";
/// Fixed authenticated channel header between the regional Worker and regional API.
pub const CHANNEL_AUTH_HEADER: &str = "x-maktab-channel-auth";
/// Canonical blob data endpoint on `blobs.{eu,us}.maktab.hamzalabs.dev`.
pub const BLOB_DATA_PATH: &str = "/v1/blob";
/// Canonical staged-upload finalization endpoint on `blobs.{eu,us}.maktab.hamzalabs.dev`.
pub const BLOB_FINALIZE_PATH: &str = "/v1/blob/finalize";

/// Regions permitted to use the Cloudflare R2 blob gateway (`eu` and `us` ONLY).
///
/// `me-ksa` MUST stream exclusively from KSA-local S3 and never route blobs through R2.
/// `ae` remains disabled until independent UAE assessment completes.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BlobRegion {
    Eu,
    Us,
}

impl BlobRegion {
    pub const ALL: [Self; 2] = [Self::Eu, Self::Us];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Eu => "eu",
            Self::Us => "us",
        }
    }

    pub const fn home_region(self) -> HomeRegion {
        match self {
            Self::Eu => HomeRegion::Eu,
            Self::Us => HomeRegion::Us,
        }
    }

    pub const fn blob_host(self) -> &'static str {
        match self {
            Self::Eu => "blobs.eu.maktab.hamzalabs.dev",
            Self::Us => "blobs.us.maktab.hamzalabs.dev",
        }
    }

    pub const fn gateway_audience(self) -> &'static str {
        match self {
            Self::Eu => "https://blobs.eu.maktab.hamzalabs.dev",
            Self::Us => "https://blobs.us.maktab.hamzalabs.dev",
        }
    }

    /// Distinct audience for server-signed ES256 orphan GC deletion tickets (`<gateway>/gc`),
    /// separating GC ticket tokens from user-facing blob grants at the `aud` layer in addition to `typ`.
    pub const fn gc_ticket_audience(self) -> &'static str {
        match self {
            Self::Eu => "https://blobs.eu.maktab.hamzalabs.dev/gc",
            Self::Us => "https://blobs.us.maktab.hamzalabs.dev/gc",
        }
    }

    pub const fn auth_origin(self) -> &'static str {
        match self {
            Self::Eu => "https://eu.maktab.hamzalabs.dev",
            Self::Us => "https://us.maktab.hamzalabs.dev",
        }
    }

    pub const fn bucket_name(self) -> &'static str {
        match self {
            Self::Eu => "maktab-eu-private",
            Self::Us => "maktab-us-private",
        }
    }

    pub const fn expected_jurisdiction(self) -> &'static str {
        self.as_str()
    }

    pub fn blob_url(self, method: BlobMethod) -> String {
        match method {
            BlobMethod::FinalizeUpload => {
                format!("{}{BLOB_FINALIZE_PATH}", self.gateway_audience())
            }
            BlobMethod::Get | BlobMethod::Head | BlobMethod::PutPart => {
                format!("{}{BLOB_DATA_PATH}", self.gateway_audience())
            }
        }
    }

    pub fn from_code(value: &str) -> Option<Self> {
        match value {
            "eu" => Some(Self::Eu),
            "us" => Some(Self::Us),
            _ => None,
        }
    }
}

impl TryFrom<HomeRegion> for BlobRegion {
    type Error = MaktabErrorCode;

    fn try_from(region: HomeRegion) -> Result<Self, Self::Error> {
        match region {
            HomeRegion::Eu => Ok(Self::Eu),
            HomeRegion::Us => Ok(Self::Us),
            HomeRegion::MeKsa | HomeRegion::Ae => Err(MaktabErrorCode::ResidencyViolation),
        }
    }
}

/// Allowed operations on the R2 blob gateway.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlobMethod {
    Get,
    Head,
    PutPart,
    FinalizeUpload,
}

impl BlobMethod {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Get => "get",
            Self::Head => "head",
            Self::PutPart => "put_part",
            Self::FinalizeUpload => "finalize_upload",
        }
    }

    pub const fn http_method(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Head => "HEAD",
            Self::PutPart => "PUT",
            Self::FinalizeUpload => "POST",
        }
    }

    pub fn from_code(value: &str) -> Option<Self> {
        match value {
            "get" => Some(Self::Get),
            "head" => Some(Self::Head),
            "put_part" => Some(Self::PutPart),
            "finalize_upload" => Some(Self::FinalizeUpload),
            _ => None,
        }
    }

    pub const fn is_write(self) -> bool {
        matches!(self, Self::PutPart | Self::FinalizeUpload)
    }
}

/// Allowed object representation bound inside a signed grant.
///
/// Viewers (`DocumentRole::Viewer` or `view_only = true`) are strictly limited to
/// [`BlobRepresentation::WatermarkedTile`] and can never obtain [`BlobRepresentation::CiphertextChunk`].
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlobRepresentation {
    CiphertextChunk,
    WatermarkedTile,
    StagedPart,
}

impl BlobRepresentation {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CiphertextChunk => "ciphertext_chunk",
            Self::WatermarkedTile => "watermarked_tile",
            Self::StagedPart => "staged_part",
        }
    }

    pub fn from_code(value: &str) -> Option<Self> {
        match value {
            "ciphertext_chunk" => Some(Self::CiphertextChunk),
            "watermarked_tile" => Some(Self::WatermarkedTile),
            "staged_part" => Some(Self::StagedPart),
            _ => None,
        }
    }

    /// Enforce role and view-only representation boundaries.
    pub const fn is_allowed_for(
        self,
        role: DocumentRole,
        view_only: bool,
        method: BlobMethod,
    ) -> bool {
        if view_only || matches!(role, DocumentRole::Viewer | DocumentRole::Commenter) {
            return matches!(self, Self::WatermarkedTile)
                && matches!(method, BlobMethod::Get | BlobMethod::Head);
        }
        matches!(
            (role, self, method),
            (
                DocumentRole::Owner | DocumentRole::Editor,
                Self::CiphertextChunk | Self::WatermarkedTile,
                BlobMethod::Get | BlobMethod::Head,
            ) | (
                DocumentRole::Owner | DocumentRole::Editor,
                Self::StagedPart,
                BlobMethod::PutPart | BlobMethod::FinalizeUpload,
            )
        )
    }
}

/// Exact single aligned byte interval (`<= 4 MiB`), aligned to a single 4 MiB chunk slot.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ByteInterval {
    pub start: u64,
    pub end_inclusive: u64,
}

impl ByteInterval {
    /// Construct and validate a single aligned interval of `1..=MAX_BLOB_CHUNK_BYTES`.
    pub fn new(start: u64, end_inclusive: u64) -> Result<Self, BlobDenyReason> {
        if start > end_inclusive {
            return Err(BlobDenyReason::RangeMismatch);
        }
        let Some(len) = end_inclusive
            .checked_sub(start)
            .and_then(|d| d.checked_add(1))
        else {
            return Err(BlobDenyReason::RangeMismatch);
        };
        if len == 0 || len > MAX_BLOB_CHUNK_BYTES || end_inclusive >= MAX_BLOB_OBJECT_BYTES {
            return Err(BlobDenyReason::OversizedBody);
        }
        if !start.is_multiple_of(MAX_BLOB_CHUNK_BYTES) {
            return Err(BlobDenyReason::RangeMismatch);
        }
        if start / MAX_BLOB_CHUNK_BYTES != end_inclusive / MAX_BLOB_CHUNK_BYTES {
            return Err(BlobDenyReason::RangeMismatch);
        }
        Ok(Self {
            start,
            end_inclusive,
        })
    }

    pub const fn len(self) -> u64 {
        (self.end_inclusive - self.start) + 1
    }

    pub const fn is_empty(self) -> bool {
        false
    }

    pub const fn chunk_index(self) -> u32 {
        (self.start / MAX_BLOB_CHUNK_BYTES) as u32
    }

    pub fn format_http_range(self) -> String {
        format!("bytes={}-{}", self.start, self.end_inclusive)
    }

    pub fn format_content_range(self, total_bytes: u64) -> String {
        format!("bytes {}-{}/{total_bytes}", self.start, self.end_inclusive)
    }

    /// Strict parser for a single HTTP `Range: bytes=<start>-<end>` header.
    /// Rejects multi-range, open-ended, suffix, leading zeros, whitespace, and >4 MiB ranges.
    pub fn parse_http_range(header: &str) -> Result<Self, BlobDenyReason> {
        let Some(spec) = header.strip_prefix("bytes=") else {
            return Err(BlobDenyReason::RangeMismatch);
        };
        if spec.contains(',') || spec.contains(' ') || spec.contains('\t') {
            return Err(BlobDenyReason::RangeMismatch);
        }
        let Some((raw_start, raw_end)) = spec.split_once('-') else {
            return Err(BlobDenyReason::RangeMismatch);
        };
        if raw_start.is_empty() || raw_end.is_empty() || raw_end.contains('-') {
            return Err(BlobDenyReason::RangeMismatch);
        }
        if !is_canonical_u64(raw_start) || !is_canonical_u64(raw_end) {
            return Err(BlobDenyReason::RangeMismatch);
        }
        let start = raw_start
            .parse::<u64>()
            .map_err(|_| BlobDenyReason::RangeMismatch)?;
        let end_inclusive = raw_end
            .parse::<u64>()
            .map_err(|_| BlobDenyReason::RangeMismatch)?;
        Self::new(start, end_inclusive)
    }
}

fn is_canonical_u64(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) && (s.len() == 1 || !s.starts_with('0'))
}

/// Allowlisted opaque denial reasons emitted in metrics and structured telemetry.
/// Never carries filenames, object keys, tokens, IPs, or raw inputs.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlobDenyReason {
    Allowed,
    ResidencyViolation,
    InvalidGrant,
    ExpiredGrant,
    WrongRegion,
    WrongAudience,
    InvalidProof,
    ReplayedNonce,
    MethodMismatch,
    RangeMismatch,
    VersionMismatch,
    OversizedBody,
    DigestMismatch,
    ViewerSourceForbidden,
    Revoked,
    EpochMismatch,
    ConcurrentChunkLimit,
    AccessDenied,
    RolloutClosed,
    AuthorityUnavailable,
    StorageUnavailable,
}

impl BlobDenyReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Allowed => "allowed",
            Self::ResidencyViolation => "residency_violation",
            Self::InvalidGrant => "invalid_grant",
            Self::ExpiredGrant => "expired_grant",
            Self::WrongRegion => "wrong_region",
            Self::WrongAudience => "wrong_audience",
            Self::InvalidProof => "invalid_proof",
            Self::ReplayedNonce => "replayed_nonce",
            Self::MethodMismatch => "method_mismatch",
            Self::RangeMismatch => "range_mismatch",
            Self::VersionMismatch => "version_mismatch",
            Self::OversizedBody => "oversized_body",
            Self::DigestMismatch => "digest_mismatch",
            Self::ViewerSourceForbidden => "viewer_source_forbidden",
            Self::Revoked => "revoked",
            Self::EpochMismatch => "epoch_mismatch",
            Self::ConcurrentChunkLimit => "concurrent_chunk_limit",
            Self::AccessDenied => "access_denied",
            Self::RolloutClosed => "rollout_closed",
            Self::AuthorityUnavailable => "authority_unavailable",
            Self::StorageUnavailable => "storage_unavailable",
        }
    }

    pub fn from_code(value: &str) -> Option<Self> {
        match value {
            "allowed" => Some(Self::Allowed),
            "residency_violation" => Some(Self::ResidencyViolation),
            "invalid_grant" => Some(Self::InvalidGrant),
            "expired_grant" => Some(Self::ExpiredGrant),
            "wrong_region" => Some(Self::WrongRegion),
            "wrong_audience" => Some(Self::WrongAudience),
            "invalid_proof" => Some(Self::InvalidProof),
            "replayed_nonce" => Some(Self::ReplayedNonce),
            "method_mismatch" => Some(Self::MethodMismatch),
            "range_mismatch" => Some(Self::RangeMismatch),
            "version_mismatch" => Some(Self::VersionMismatch),
            "oversized_body" => Some(Self::OversizedBody),
            "digest_mismatch" => Some(Self::DigestMismatch),
            "viewer_source_forbidden" => Some(Self::ViewerSourceForbidden),
            "revoked" => Some(Self::Revoked),
            "epoch_mismatch" => Some(Self::EpochMismatch),
            "concurrent_chunk_limit" => Some(Self::ConcurrentChunkLimit),
            "access_denied" => Some(Self::AccessDenied),
            "rollout_closed" => Some(Self::RolloutClosed),
            "authority_unavailable" => Some(Self::AuthorityUnavailable),
            "storage_unavailable" => Some(Self::StorageUnavailable),
            _ => None,
        }
    }
}

impl fmt::Display for BlobDenyReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl core::error::Error for BlobDenyReason {}

/// Short-lived (<=30 s) ES256 signed blob grant issued by the regional API.
/// Carried strictly in headers (`X-Maktab-Blob-Grant`). Never contains cookies, master keys,
/// or raw share link capabilities.
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlobGrantClaims {
    pub iss: String,
    pub aud: String,
    pub region: BlobRegion,
    pub epoch: u64,
    pub jti: String,
    pub iat: UnixTime,
    pub exp: UnixTime,
    pub workspace_handle: String,
    pub subject_id: String,
    pub object_version: String,
    pub representation: BlobRepresentation,
    pub method: BlobMethod,
    pub range: ByteInterval,
    pub generation: u64,
    pub cnf_jkt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_sha256: Option<String>,
    pub max_bytes: u64,
}

impl fmt::Debug for BlobGrantClaims {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BlobGrantClaims")
            .field("region", &self.region)
            .field("epoch", &self.epoch)
            .field("representation", &self.representation)
            .field("method", &self.method)
            .field("generation", &self.generation)
            .field("max_bytes", &self.max_bytes)
            .finish_non_exhaustive()
    }
}

impl BlobGrantClaims {
    /// Validate structural invariants independent of the database state.
    pub fn validate_for_region(
        &self,
        expected_region: BlobRegion,
        expected_epoch: u64,
        now: UnixTime,
    ) -> Result<(), BlobDenyReason> {
        if self.region != expected_region {
            return Err(BlobDenyReason::WrongRegion);
        }
        if self.iss != expected_region.auth_origin() {
            return Err(BlobDenyReason::InvalidGrant);
        }
        if self.aud != expected_region.gateway_audience() {
            return Err(BlobDenyReason::WrongAudience);
        }
        if self.epoch != expected_epoch {
            return Err(BlobDenyReason::EpochMismatch);
        }
        if self.jti.is_empty()
            || self.workspace_handle.is_empty()
            || self.subject_id.is_empty()
            || self.object_version.is_empty()
            || self.cnf_jkt.is_empty()
        {
            return Err(BlobDenyReason::InvalidGrant);
        }
        if self.exp.secs() <= self.iat.secs()
            || self.exp.secs().saturating_sub(self.iat.secs()) > BLOB_GRANT_TTL_SECS
        {
            return Err(BlobDenyReason::InvalidGrant);
        }
        if now.secs() > self.exp.secs() {
            return Err(BlobDenyReason::ExpiredGrant);
        }
        if self.iat.secs() > now.secs().saturating_add(MAX_GRANT_CLOCK_SKEW_SECS) {
            return Err(BlobDenyReason::InvalidGrant);
        }
        let validated_range = ByteInterval::new(self.range.start, self.range.end_inclusive)?;
        if self.max_bytes == 0
            || self.max_bytes > MAX_BLOB_CHUNK_BYTES
            || (!matches!(self.method, BlobMethod::FinalizeUpload)
                && self.max_bytes > validated_range.len())
        {
            return Err(BlobDenyReason::OversizedBody);
        }
        Ok(())
    }
}

/// Client proof-of-possession JWS claims bound to the exact grant, method, and URL.
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlobProofClaims {
    pub jti: String,
    pub htm: String,
    pub htu: String,
    pub iat: UnixTime,
    pub grant_hash: String,
}

impl fmt::Debug for BlobProofClaims {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BlobProofClaims")
            .field("htm", &self.htm)
            .field("iat", &self.iat)
            .finish_non_exhaustive()
    }
}

/// Staged upload part reference verified on `POST /v1/blob/finalize`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StagedPartRef {
    pub part_index: u32,
    pub range: ByteInterval,
    pub sha256: String,
}

/// Canonical manifest preimage hashed with SHA-256 to bind every staged part's index,
/// byte interval, and SHA-256 digest into one server-verified content digest.
pub fn parts_manifest_preimage(parts: &[StagedPartRef]) -> String {
    let mut out = String::from("maktab.drive.parts_manifest.v1\n");
    for part in parts {
        out.push_str(&format!(
            "{}:{}:{}:{}\n",
            part.part_index, part.range.start, part.range.end_inclusive, part.sha256
        ));
    }
    out
}

/// Control-plane authorization request sent by the Worker to `POST /internal/blob/authorize`.
/// Carries zero object body bytes.
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuthorizeBlobRequest {
    pub decision_id: String,
    pub region: BlobRegion,
    pub grant_token: String,
    pub proof_token: String,
    pub http_method: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<ByteInterval>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_length: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub staged_parts: Option<Vec<StagedPartRef>>,
}

impl fmt::Debug for AuthorizeBlobRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AuthorizeBlobRequest")
            .field("decision_id", &self.decision_id)
            .field("region", &self.region)
            .field("http_method", &self.http_method)
            .field("content_length", &self.content_length)
            .finish_non_exhaustive()
    }
}

/// Control-plane authorization response returned by `POST /internal/blob/authorize`.
/// Carries zero object body bytes; supplies only the exact server-derived immutable R2 key.
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuthorizeBlobResponse {
    pub decision_id: String,
    pub allowed: bool,
    pub reason: BlobDenyReason,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub staged_storage_keys: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chunk_sha256: Option<String>,
    /// Unix deadline (seconds) by which Phase-2 finalize commit must arrive (`FinalizeUpload` only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finalize_expires_at: Option<UnixTime>,
    pub max_bytes: u64,
}

impl fmt::Debug for AuthorizeBlobResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AuthorizeBlobResponse")
            .field("decision_id", &self.decision_id)
            .field("allowed", &self.allowed)
            .field("reason", &self.reason)
            .field("max_bytes", &self.max_bytes)
            .finish_non_exhaustive()
    }
}

/// Phase-2 finalize commit request sent by the Worker to `POST /internal/blob/commit` ONLY
/// after the Worker has assembled and written all staged parts to the published R2 key.
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommitBlobRequest {
    pub decision_id: String,
    pub region: BlobRegion,
    pub storage_key: String,
    pub total_bytes: u64,
    pub manifest_sha256: String,
}

impl fmt::Debug for CommitBlobRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CommitBlobRequest")
            .field("decision_id", &self.decision_id)
            .field("region", &self.region)
            .field("total_bytes", &self.total_bytes)
            .finish_non_exhaustive()
    }
}

/// Phase-2 finalize commit response returned by `POST /internal/blob/commit`.
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommitBlobResponse {
    pub decision_id: String,
    pub committed: bool,
    pub reason: BlobDenyReason,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub object_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_bytes: Option<u64>,
}

impl fmt::Debug for CommitBlobResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CommitBlobResponse")
            .field("decision_id", &self.decision_id)
            .field("committed", &self.committed)
            .field("reason", &self.reason)
            .finish_non_exhaustive()
    }
}

/// Claims signed inside a server-only ES256 (`maktab-gc-ticket+jwt`) orphan GC deletion ticket.
/// Signed by the server's private P-256 key (`GrantKeyRing`) and verified by the Worker against
/// its pinned public JWK (`GRANT_VERIFY_KEYS_JSON`) — never using `AUTHORIZER_CHANNEL_SECRET`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GcTicketClaims {
    pub iss: String,
    pub aud: String,
    pub region: BlobRegion,
    pub tenant_id: crate::TenantId,
    pub workspace_id: crate::WorkspaceId,
    pub storage_key: String,
    pub pending_delete_at: UnixTime,
    pub iat: UnixTime,
    pub exp: UnixTime,
}

/// Stage-1 orphan GC sweep request sent by the Worker's `scheduled()` cron handler to
/// `POST /internal/blob/gc/sweep`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GcSweepRequest {
    pub decision_id: String,
    pub region: BlobRegion,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tenant_id: Option<crate::TenantId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<crate::WorkspaceId>,
    pub limit: u32,
}

/// Server-signed ES256 deletion ticket wrapper returned by `POST /internal/blob/gc/sweep`.
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GcDeleteTicket {
    pub ticket_token: String,
}

impl fmt::Debug for GcDeleteTicket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GcDeleteTicket").finish_non_exhaustive()
    }
}

/// Stage-1 orphan GC sweep response returned by `POST /internal/blob/gc/sweep`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GcSweepResponse {
    pub decision_id: String,
    pub tickets: Vec<GcDeleteTicket>,
}

/// Stage-2 orphan GC confirmation request sent by the Worker `scheduled()` cron to
/// `POST /internal/blob/gc/confirm` ONLY after R2 `DELETE` succeeds.
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfirmDeleteBlobRequest {
    pub decision_id: String,
    pub region: BlobRegion,
    pub ticket_token: String,
}

impl fmt::Debug for ConfirmDeleteBlobRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConfirmDeleteBlobRequest")
            .field("decision_id", &self.decision_id)
            .field("region", &self.region)
            .finish_non_exhaustive()
    }
}

/// Stage-2 orphan GC confirmation response returned by `POST /internal/blob/gc/confirm`.
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfirmDeleteBlobResponse {
    pub decision_id: String,
    pub confirmed: bool,
    pub reason: BlobDenyReason,
}

impl ConfirmDeleteBlobResponse {
    /// Canonical HTTP status for `POST /internal/blob/gc/confirm`:
    /// - `200 OK`: confirmed deleted
    /// - `409 Conflict`: refused confirm (row not marked, `pending_delete_at` mismatch, or re-referenced)
    /// - `403 Forbidden`: channel auth, region, or ticket MAC/expiry failure
    /// - `503 Service Unavailable`: transient DB/transport outage (retryable)
    pub const fn http_status(&self) -> u16 {
        if self.confirmed {
            return 200;
        }
        match self.reason {
            BlobDenyReason::VersionMismatch => 409,
            BlobDenyReason::AuthorityUnavailable | BlobDenyReason::StorageUnavailable => 503,
            _ => 403,
        }
    }
}

impl fmt::Debug for ConfirmDeleteBlobResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConfirmDeleteBlobResponse")
            .field("decision_id", &self.decision_id)
            .field("confirmed", &self.confirmed)
            .field("reason", &self.reason)
            .finish_non_exhaustive()
    }
}

/// Rollout and rollback posture for the blob gateway.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RolloutMode {
    /// Reject every blob request and grant issuance (initial deploy and emergency rollback).
    DenyFirst,
    /// Allow only explicitly listed synthetic canary workspaces.
    Canary,
    /// Normal regional operation.
    Enabled,
}

/// Signed regional infrastructure inventory verified before constructing any storage plane.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegionalPlaneInventory {
    pub region: HomeRegion,
    pub api_origin: String,
    pub storage_backend: StorageBackendInventory,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum StorageBackendInventory {
    /// Domestic KSA S3-compatible storage only (no R2, no Worker data route).
    DomesticKsaS3 {
        primary_city: String,
        dr_city: String,
        endpoint_url: String,
    },
    /// Regional Cloudflare R2 bucket accessed strictly via the matching signed Worker gateway.
    CloudflareR2Gateway {
        blob_region: BlobRegion,
        blob_host: String,
        bucket_name: String,
        attested_jurisdiction: String,
    },
}

/// Sealed regional plane proof constructed ONLY via [`RegionPolicy::validate`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VerifiedPlane {
    region: HomeRegion,
    r2_region: Option<BlobRegion>,
}

impl VerifiedPlane {
    pub const fn region(&self) -> HomeRegion {
        self.region
    }

    /// Returns `None` for `me-ksa` (domestic S3 only) and `Some(BlobRegion)` for `eu`/`us`.
    pub const fn r2_gateway(&self) -> Option<BlobRegion> {
        self.r2_region
    }
}

/// Regional residency policy validator enforcing zero R2 leakage for KSA and exact bindings for EU/US.
pub struct RegionPolicy;

impl RegionPolicy {
    pub fn validate(inventory: &RegionalPlaneInventory) -> Result<VerifiedPlane, MaktabErrorCode> {
        let _span =
            tracing::info_span!("region.plane_validate", region = inventory.region.as_str())
                .entered();
        let expected_origin = format!("https://{}", inventory.region.hostname());
        if inventory.api_origin != expected_origin {
            return Err(MaktabErrorCode::ResidencyViolation);
        }
        match (inventory.region, &inventory.storage_backend) {
            (
                HomeRegion::MeKsa,
                StorageBackendInventory::DomesticKsaS3 {
                    primary_city,
                    dr_city,
                    endpoint_url,
                },
            ) => {
                let expected_storage = format!("https://{}/storage", HomeRegion::MeKsa.hostname());
                if primary_city != "riyadh-1"
                    || dr_city != "jeddah-1"
                    || endpoint_url != &expected_storage
                {
                    return Err(MaktabErrorCode::ResidencyViolation);
                }
                Ok(VerifiedPlane {
                    region: HomeRegion::MeKsa,
                    r2_region: None,
                })
            }
            (HomeRegion::MeKsa, StorageBackendInventory::CloudflareR2Gateway { .. }) => {
                tracing::error!(name: "region.residency_rejected", service = "storage");
                Err(MaktabErrorCode::ResidencyViolation)
            }
            (
                HomeRegion::Eu | HomeRegion::Us,
                StorageBackendInventory::CloudflareR2Gateway {
                    blob_region,
                    blob_host,
                    bucket_name,
                    attested_jurisdiction,
                },
            ) => {
                let expected_blob = BlobRegion::try_from(inventory.region)?;
                if *blob_region != expected_blob
                    || blob_host != expected_blob.blob_host()
                    || bucket_name != expected_blob.bucket_name()
                    || attested_jurisdiction != expected_blob.expected_jurisdiction()
                {
                    return Err(MaktabErrorCode::ResidencyViolation);
                }
                Ok(VerifiedPlane {
                    region: inventory.region,
                    r2_region: Some(expected_blob),
                })
            }
            _ => Err(MaktabErrorCode::ResidencyViolation),
        }
    }
}

/// Opaque operational and cost counters for R2 + Worker + Origin authorization tracking.
/// Separates $0 R2 internet egress from storage, Class A/B ops, Worker requests, and origin calls.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct R2CostCounters {
    pub grants_issued: u64,
    pub authorize_allowed: u64,
    pub authorize_denied: u64,
    pub r2_class_a_ops: u64,
    pub r2_class_b_ops: u64,
    pub worker_requests: u64,
    pub origin_control_calls: u64,
    pub chunks_transferred: u64,
    pub bytes_transferred: u64,
    pub total_decision_latency_ms: u64,
}

/// Separate monthly cost breakdown (in integer micro-dollars, USD * 1_000_000) so R2 storage/ops
/// remain distinct from Worker and origin authorization costs while internet egress is $0.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct R2CostEstimateMicroUsd {
    pub r2_storage_micro_usd: u64,
    pub r2_class_a_micro_usd: u64,
    pub r2_class_b_micro_usd: u64,
    pub r2_egress_micro_usd: u64,
    pub worker_requests_micro_usd: u64,
    pub origin_control_calls: u64,
}

impl R2CostCounters {
    /// Estimate monthly R2 + Worker costs before free allowances, rounding GB and per-million
    /// operation units upward per Epic 3 §6. `storage_rate_micro_usd_per_gb` is e.g. `15_000`
    /// ($0.015/GB-month) or `18_500` ($0.0185/GB-month).
    pub fn estimate_micro_usd(
        &self,
        stored_bytes: u64,
        storage_rate_micro_usd_per_gb: u64,
    ) -> R2CostEstimateMicroUsd {
        const GB: u64 = 1_000_000_000;
        const MILLION: u64 = 1_000_000;
        let billed_gb = stored_bytes.div_ceil(GB);
        let class_a_millions = self.r2_class_a_ops.div_ceil(MILLION);
        let class_b_millions = self.r2_class_b_ops.div_ceil(MILLION);
        let worker_millions = self.worker_requests.div_ceil(MILLION);
        R2CostEstimateMicroUsd {
            r2_storage_micro_usd: billed_gb.saturating_mul(storage_rate_micro_usd_per_gb),
            // R2 Standard: $4.50 / 1M Class A ops, $0.36 / 1M Class B ops, $0 internet egress.
            r2_class_a_micro_usd: class_a_millions.saturating_mul(4_500_000),
            r2_class_b_micro_usd: class_b_millions.saturating_mul(360_000),
            r2_egress_micro_usd: 0,
            // Workers Paid: $0.30 / 1M requests (tracked separately from R2).
            worker_requests_micro_usd: worker_millions.saturating_mul(300_000),
            origin_control_calls: self.origin_control_calls,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ksa_and_ae_cannot_become_blob_regions_or_r2_planes() {
        assert_eq!(
            BlobRegion::try_from(HomeRegion::MeKsa),
            Err(MaktabErrorCode::ResidencyViolation)
        );
        assert_eq!(
            BlobRegion::try_from(HomeRegion::Ae),
            Err(MaktabErrorCode::ResidencyViolation)
        );
        assert_eq!(BlobRegion::try_from(HomeRegion::Eu), Ok(BlobRegion::Eu));
        assert_eq!(BlobRegion::try_from(HomeRegion::Us), Ok(BlobRegion::Us));

        let bad_ksa_r2 = RegionalPlaneInventory {
            region: HomeRegion::MeKsa,
            api_origin: String::from("https://me.maktab.hamzalabs.dev"),
            storage_backend: StorageBackendInventory::CloudflareR2Gateway {
                blob_region: BlobRegion::Eu,
                blob_host: String::from("blobs.eu.maktab.hamzalabs.dev"),
                bucket_name: String::from("maktab-eu-private"),
                attested_jurisdiction: String::from("eu"),
            },
        };
        assert_eq!(
            RegionPolicy::validate(&bad_ksa_r2),
            Err(MaktabErrorCode::ResidencyViolation)
        );

        let good_ksa = RegionalPlaneInventory {
            region: HomeRegion::MeKsa,
            api_origin: String::from("https://me.maktab.hamzalabs.dev"),
            storage_backend: StorageBackendInventory::DomesticKsaS3 {
                primary_city: String::from("riyadh-1"),
                dr_city: String::from("jeddah-1"),
                endpoint_url: String::from("https://me.maktab.hamzalabs.dev/storage"),
            },
        };
        let ksa_plane = RegionPolicy::validate(&good_ksa).unwrap();
        assert_eq!(ksa_plane.region(), HomeRegion::MeKsa);
        assert_eq!(ksa_plane.r2_gateway(), None);

        let good_eu = RegionalPlaneInventory {
            region: HomeRegion::Eu,
            api_origin: String::from("https://eu.maktab.hamzalabs.dev"),
            storage_backend: StorageBackendInventory::CloudflareR2Gateway {
                blob_region: BlobRegion::Eu,
                blob_host: String::from("blobs.eu.maktab.hamzalabs.dev"),
                bucket_name: String::from("maktab-eu-private"),
                attested_jurisdiction: String::from("eu"),
            },
        };
        assert_eq!(
            RegionPolicy::validate(&good_eu).unwrap().r2_gateway(),
            Some(BlobRegion::Eu)
        );

        // Cross-region R2 binding (EU API bound to US bucket) must fail.
        let cross_region = RegionalPlaneInventory {
            region: HomeRegion::Eu,
            api_origin: String::from("https://eu.maktab.hamzalabs.dev"),
            storage_backend: StorageBackendInventory::CloudflareR2Gateway {
                blob_region: BlobRegion::Us,
                blob_host: String::from("blobs.us.maktab.hamzalabs.dev"),
                bucket_name: String::from("maktab-us-private"),
                attested_jurisdiction: String::from("us"),
            },
        };
        assert_eq!(
            RegionPolicy::validate(&cross_region),
            Err(MaktabErrorCode::ResidencyViolation)
        );
    }

    #[test]
    fn byte_interval_enforces_single_aligned_4mib_chunk() {
        let first = ByteInterval::parse_http_range("bytes=0-4194303").unwrap();
        assert_eq!(first.len(), MAX_BLOB_CHUNK_BYTES);
        assert_eq!(first.chunk_index(), 0);
        assert_eq!(first.format_http_range(), "bytes=0-4194303");
        assert_eq!(
            first.format_content_range(67_108_864),
            "bytes 0-4194303/67108864"
        );

        let second = ByteInterval::parse_http_range("bytes=4194304-8388607").unwrap();
        assert_eq!(second.chunk_index(), 1);

        // Partial tail chunk aligned to chunk start is valid.
        let tail = ByteInterval::parse_http_range("bytes=4194304-4194400").unwrap();
        assert_eq!(tail.len(), 97);

        // Intervals at or above MAX_BLOB_OBJECT_BYTES (2 GiB) are rejected.
        let last_valid_start = (u64::from(MAX_STAGED_PARTS) - 1) * MAX_BLOB_CHUNK_BYTES;
        let last_valid = ByteInterval::new(last_valid_start, MAX_BLOB_OBJECT_BYTES - 1).unwrap();
        assert_eq!(last_valid.chunk_index(), MAX_STAGED_PARTS - 1);
        assert_eq!(
            ByteInterval::new(MAX_BLOB_OBJECT_BYTES, MAX_BLOB_OBJECT_BYTES + 1023),
            Err(BlobDenyReason::OversizedBody)
        );
        assert_eq!(pending_finalize_ttl_secs(1), 62);
        assert_eq!(pending_finalize_ttl_secs(33), 126);
        assert_eq!(
            pending_finalize_ttl_secs(MAX_STAGED_PARTS as usize),
            PENDING_FINALIZE_MAX_TTL_SECS
        );
        assert_eq!(
            ORPHAN_SWEEP_MIN_GRACE_SECS,
            PENDING_FINALIZE_MAX_TTL_SECS + MAX_GRANT_CLOCK_SKEW_SECS
        );

        for invalid in [
            "bytes=0-4194304",       // 4 MiB + 1 byte
            "bytes=1-4194303",       // unaligned start
            "bytes=0-10,20-30",      // multi-range
            "bytes=0-",              // open-ended
            "bytes=-500",            // suffix
            "bytes=10-5",            // inverted
            "bytes=00-10",           // non-canonical leading zero
            "items=0-10",            // wrong unit
            "bytes=0-10 ",           // trailing whitespace
            "bytes=4194303-4194304", // crosses chunk boundary
        ] {
            assert!(
                ByteInterval::parse_http_range(invalid).is_err(),
                "expected error for {invalid}"
            );
        }
    }

    #[test]
    fn viewer_and_view_only_cannot_request_ciphertext_source() {
        assert!(!BlobRepresentation::CiphertextChunk.is_allowed_for(
            DocumentRole::Viewer,
            false,
            BlobMethod::Get
        ));
        assert!(!BlobRepresentation::CiphertextChunk.is_allowed_for(
            DocumentRole::Owner,
            true,
            BlobMethod::Get
        ));
        assert!(BlobRepresentation::WatermarkedTile.is_allowed_for(
            DocumentRole::Viewer,
            true,
            BlobMethod::Get
        ));
        assert!(BlobRepresentation::WatermarkedTile.is_allowed_for(
            DocumentRole::Viewer,
            true,
            BlobMethod::Head
        ));
        assert!(!BlobRepresentation::WatermarkedTile.is_allowed_for(
            DocumentRole::Viewer,
            false,
            BlobMethod::PutPart
        ));
        assert!(BlobRepresentation::CiphertextChunk.is_allowed_for(
            DocumentRole::Editor,
            false,
            BlobMethod::Get
        ));
        assert!(BlobRepresentation::StagedPart.is_allowed_for(
            DocumentRole::Editor,
            false,
            BlobMethod::PutPart
        ));
    }

    #[test]
    fn r2_cost_estimator_matches_epic3_pricing_and_zero_egress() {
        // Epic 3 §6: 100 GB + 1M Class A + 10M Class B = $9.60 at $0.015, $9.95 at $0.0185.
        let counters = R2CostCounters {
            r2_class_a_ops: 1_000_000,
            r2_class_b_ops: 10_000_000,
            worker_requests: 11_000_000,
            origin_control_calls: 11_000_000,
            ..R2CostCounters::default()
        };
        let at_015 = counters.estimate_micro_usd(100_000_000_000, 15_000);
        assert_eq!(at_015.r2_egress_micro_usd, 0);
        assert_eq!(
            at_015.r2_storage_micro_usd + at_015.r2_class_a_micro_usd + at_015.r2_class_b_micro_usd,
            9_600_000
        );
        let at_0185 = counters.estimate_micro_usd(100_000_000_000, 18_500);
        assert_eq!(
            at_0185.r2_storage_micro_usd
                + at_0185.r2_class_a_micro_usd
                + at_0185.r2_class_b_micro_usd,
            9_950_000
        );
        assert_eq!(at_0185.worker_requests_micro_usd, 3_300_000);
    }
}
