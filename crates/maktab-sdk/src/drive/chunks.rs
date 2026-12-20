//! Bounded chunked streaming client for EU/US Cloudflare R2 blob gateways (`S03-01`).
//!
//! Invariants:
//! - Hard KSA residency guard: `HomeRegion::MeKsa` and `HomeRegion::Ae` are rejected before
//!   any grant or gateway call (`SdkChunkError::ResidencyViolation`).
//! - Uses Epic 4 §4A / S06-01 `MKS1` chunked AES-256-GCM envelopes ([`maktab_crypto::blob`])
//!   with `<= 4 MiB` aligned R2 range transfers (`MAX_BLOB_CHUNK_BYTES`). Never buffers the
//!   full object in memory and never falls back to a direct R2 bucket URL.
//! - Whole-chunk authentication before emitting plaintext: every MKS1 CBOR chunk record's
//!   AES-256-GCM tag and `CBOR([H, index])` AAD are verified in full before plaintext bytes
//!   reach the sink.
//! - Mandatory full-object SHA-256 verification (`expected_plaintext_sha256` is required);
//!   staged downloads discard output on mismatch.
//! - Fresh grant + fresh proof on every chunk and every retry after retryable `503`.
//! - Viewers can request only `BlobRepresentation::WatermarkedTile` and never `CiphertextChunk`.

use core::fmt;
use maktab_crypto::blob::{
    mks1_exact_wire_len, BlobEnvelopeContext, Mks1StreamOpener, Mks1StreamSealer,
    MKS1_MAX_CHUNK_BYTES, MKS1_SALT_LEN,
};
use maktab_crypto::blob_grant::{
    compute_parts_manifest_sha256, grant_token_hash, sha256_hex, Es256KeyPair,
};
use maktab_crypto::{base64url_encode, random_array, SecretBytes, SecureRandom};
use maktab_protocol::auth::UnixTime;
use maktab_protocol::drive_gateway::{
    BlobDenyReason, BlobMethod, BlobProofClaims, BlobRegion, BlobRepresentation, ByteInterval,
    StagedPartRef, MAX_BLOB_CHUNK_BYTES, MAX_BLOB_OBJECT_BYTES, MAX_STAGED_PARTS,
};
use maktab_protocol::{DocumentId, HomeRegion};
use sha2::{Digest, Sha256};
use std::io::{Cursor, Read, Write};
use std::sync::Arc;

/// Maximum aligned R2 range transfer size (4 MiB).
pub const CHUNK_WIRE_MAX_BYTES: usize = MAX_BLOB_CHUNK_BYTES as usize;
/// Default bounded retry limit for transient `503` authority outages (fresh grant per retry).
pub const DEFAULT_MAX_RETRIES: usize = 3;

/// Client clock trait (no `SystemTime` required so wasm32 builds cleanly).
pub trait SdkClock: Send + Sync {
    fn now(&self) -> UnixTime;
}

/// Request sent to the regional API to obtain a 30 s signed blob grant.
/// Contains zero object bytes.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ClientGrantRequest {
    pub doc_id: DocumentId,
    pub subject_id: String,
    pub method: BlobMethod,
    pub representation: BlobRepresentation,
    pub range: ByteInterval,
    pub cnf_jkt: String,
    pub expected_sha256: Option<String>,
    pub upload_id: Option<String>,
    pub target_version: Option<String>,
}

/// Grant response from the regional API (headers-only metadata, zero cookies/keys).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ClientGrantResponse {
    pub grant_token: String,
    pub gateway_url: String,
    pub range: ByteInterval,
    pub expires_at: UnixTime,
}

/// Direct client <-> Worker request for one aligned range chunk or finalize call.
#[derive(Clone)]
pub struct GatewayChunkRequest {
    pub url: String,
    pub http_method: &'static str,
    pub grant_token: String,
    pub proof_token: String,
    pub range: Option<ByteInterval>,
    pub chunk_sha256: Option<String>,
    pub body: Vec<u8>,
    pub staged_parts: Option<Vec<StagedPartRef>>,
}

impl fmt::Debug for GatewayChunkRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GatewayChunkRequest")
            .field("url", &self.url)
            .field("http_method", &self.http_method)
            .field("body_len", &self.body.len())
            .finish_non_exhaustive()
    }
}

/// Direct Worker -> client response for one chunk or finalize call.
#[derive(Clone)]
pub struct GatewayChunkResponse {
    pub status: u16,
    pub content_range: Option<String>,
    pub cache_control: Option<String>,
    pub decision_id: Option<String>,
    pub body: Vec<u8>,
}

impl fmt::Debug for GatewayChunkResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GatewayChunkResponse")
            .field("status", &self.status)
            .field("body_len", &self.body.len())
            .finish_non_exhaustive()
    }
}

/// Errors produced by [`ChunkedBlobClient`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SdkChunkError {
    ResidencyViolation,
    ViewerSourceForbidden,
    Denied(BlobDenyReason),
    RetryExhausted,
    ProtocolViolation,
    AuthenticationFailed,
    DigestMismatch,
    RangeOutOfBounds,
    IoError,
    CryptoError,
}

impl fmt::Display for SdkChunkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for SdkChunkError {}

/// Transport separating the regional grant API from the direct Cloudflare Worker blob host.
pub trait BlobGatewayTransport: Send + Sync {
    fn request_grant(
        &self,
        request: &ClientGrantRequest,
    ) -> Result<ClientGrantResponse, SdkChunkError>;

    fn execute_gateway(
        &self,
        request: &GatewayChunkRequest,
    ) -> Result<GatewayChunkResponse, SdkChunkError>;
}

/// Transactional sink that stages streaming plaintext and ONLY commits when every MKS1 chunk
/// authenticates and the final full-object SHA-256 digest matches; otherwise
/// [`StagedDownloadSink::abort`] discards it.
pub trait StagedDownloadSink: Write {
    fn commit(self) -> Result<(), SdkChunkError>;
    fn abort(self);
}

/// Summary of a verified MKS1 chunked stream transfer.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StreamSummary {
    pub chunks_transferred: u32,
    pub wire_bytes: u64,
    pub plaintext_bytes: u64,
    pub sha256_hex: String,
    pub peak_chunk_buffer_bytes: usize,
    pub retries_used: u32,
}

/// Parameters describing an `MKS1` encrypted object stored behind the EU/US R2 gateway.
#[derive(Clone, Debug)]
pub struct EncryptedObjectDescriptor {
    pub doc_id: DocumentId,
    pub subject_id: String,
    /// Authenticated Epic 4 §4A `MKS1` envelope context derived from authorized regional metadata.
    pub envelope_ctx: BlobEnvelopeContext,
    /// Optional expected per-write 32-byte HKDF salt bound in the database `blobs` row.
    pub expected_salt: Option<[u8; MKS1_SALT_LEN]>,
    /// Exact total wire length in bytes of the sealed `MKS1` object stored in R2.
    pub total_wire_bytes: u64,
    /// Mandatory lowercase 64-hex SHA-256 of the reassembled plaintext.
    pub expected_plaintext_sha256: String,
}

/// Parameters for a staged multi-part `MKS1` encrypted upload.
#[derive(Clone, Debug)]
pub struct StagedUploadDescriptor {
    pub doc_id: DocumentId,
    pub subject_id: String,
    pub upload_id: String,
    pub target_version: String,
    /// Authenticated Epic 4 §4A `MKS1` envelope context for the new object version.
    pub envelope_ctx: BlobEnvelopeContext,
}

/// Result of sealing, staging, and two-phase finalizing an `MKS1` object upload.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UploadedMks1Object {
    pub staged_refs: Vec<StagedPartRef>,
    pub total_wire_bytes: u64,
    pub salt: [u8; MKS1_SALT_LEN],
}

/// Cross-platform `MKS1` chunked blob streaming client for EU/US Cloudflare R2 gateways.
pub struct ChunkedBlobClient {
    region: BlobRegion,
    proof_key: Es256KeyPair,
    transport: Arc<dyn BlobGatewayTransport>,
    clock: Arc<dyn SdkClock>,
    rng: Arc<dyn SecureRandom>,
    max_retries: usize,
}

impl ChunkedBlobClient {
    /// Rejects `HomeRegion::MeKsa` and `HomeRegion::Ae` (`ResidencyViolation`).
    pub fn new(
        region: HomeRegion,
        proof_key: Es256KeyPair,
        transport: Arc<dyn BlobGatewayTransport>,
        clock: Arc<dyn SdkClock>,
        rng: Arc<dyn SecureRandom>,
    ) -> Result<Self, SdkChunkError> {
        let blob_region =
            BlobRegion::try_from(region).map_err(|_| SdkChunkError::ResidencyViolation)?;
        Ok(Self {
            region: blob_region,
            proof_key,
            transport,
            clock,
            rng,
            max_retries: DEFAULT_MAX_RETRIES,
        })
    }

    pub fn with_max_retries(mut self, max_retries: usize) -> Self {
        self.max_retries = max_retries;
        self
    }

    pub fn region(&self) -> BlobRegion {
        self.region
    }

    pub fn proof_jkt(&self) -> String {
        self.proof_key.jwk_thumbprint()
    }

    /// Stream an `MKS1` encrypted object into a transactional sink; automatically aborts and
    /// discards staged output if any MKS1 chunk authentication fails or the final SHA-256 mismatches.
    pub fn download_encrypted_to_staged_sink<S: StagedDownloadSink>(
        &self,
        desc: &EncryptedObjectDescriptor,
        dek: &SecretBytes,
        view_only: bool,
        mut sink: S,
    ) -> Result<StreamSummary, SdkChunkError> {
        match self.download_encrypted_to_writer(desc, dek, view_only, &mut sink) {
            Ok(summary) => {
                sink.commit()?;
                Ok(summary)
            }
            Err(err) => {
                sink.abort();
                Err(err)
            }
        }
    }

    /// Stream an `MKS1` encrypted object in aligned `<= 4 MiB` ranges, authenticating EVERY
    /// `MKS1` chunk tag against `CBOR([H, index])` before writing plaintext to `sink`, and
    /// verifying the mandatory full-object plaintext SHA-256 digest.
    pub fn download_encrypted_to_writer<W: Write>(
        &self,
        desc: &EncryptedObjectDescriptor,
        dek: &SecretBytes,
        view_only: bool,
        sink: &mut W,
    ) -> Result<StreamSummary, SdkChunkError> {
        if view_only {
            return Err(SdkChunkError::ViewerSourceForbidden);
        }
        if desc.envelope_ctx.region != self.region.home_region() {
            return Err(SdkChunkError::ResidencyViolation);
        }
        if desc.total_wire_bytes == 0 || !is_valid_sha256_hex(&desc.expected_plaintext_sha256) {
            return Err(SdkChunkError::DigestMismatch);
        }
        if desc.total_wire_bytes > MAX_BLOB_OBJECT_BYTES {
            return Err(SdkChunkError::Denied(BlobDenyReason::OversizedBody));
        }

        let mut opener = Mks1StreamOpener::new(dek, desc.envelope_ctx, desc.expected_salt)
            .map_err(|_| SdkChunkError::CryptoError)?;
        let mut hasher = Sha256::new();
        let mut wire_bytes: u64 = 0;
        let mut plaintext_bytes: u64 = 0;
        let mut peak_buf: usize = 0;
        let mut retries_used: u32 = 0;
        let mut range_count: u32 = 0;

        let mut offset: u64 = 0;
        while offset < desc.total_wire_bytes {
            let chunk_len = (desc.total_wire_bytes - offset).min(MAX_BLOB_CHUNK_BYTES);
            let range =
                ByteInterval::new(offset, offset + chunk_len - 1).map_err(SdkChunkError::Denied)?;

            let (response, chunk_retries) = self.fetch_chunk_with_fresh_grant_retries(
                desc.doc_id,
                &desc.subject_id,
                BlobMethod::Get,
                BlobRepresentation::CiphertextChunk,
                range,
            )?;
            retries_used = retries_used.saturating_add(chunk_retries);

            if response.body.len() > CHUNK_WIRE_MAX_BYTES
                || (response.body.len() as u64) != chunk_len
            {
                return Err(SdkChunkError::ProtocolViolation);
            }
            if response
                .cache_control
                .as_deref()
                .is_none_or(|cc| !cc.contains("no-store"))
            {
                return Err(SdkChunkError::ProtocolViolation);
            }
            peak_buf = peak_buf.max(response.body.len());

            let push_res = opener
                .push(&response.body, |pt| {
                    hasher.update(pt);
                    plaintext_bytes = plaintext_bytes.saturating_add(pt.len() as u64);
                    sink.write_all(pt).map_err(|_| SdkChunkError::IoError)
                })
                .map_err(|_| SdkChunkError::AuthenticationFailed)?;
            push_res?;

            wire_bytes = wire_bytes.saturating_add(chunk_len);
            offset = offset.saturating_add(chunk_len);
            range_count = range_count.saturating_add(1);
        }

        let summary = opener
            .finish()
            .map_err(|_| SdkChunkError::AuthenticationFailed)?;
        if summary.total_len != plaintext_bytes {
            return Err(SdkChunkError::AuthenticationFailed);
        }

        let digest_bytes: [u8; 32] = hasher.finalize().into();
        let actual_hex = hex_32(digest_bytes);
        if actual_hex != desc.expected_plaintext_sha256 {
            return Err(SdkChunkError::DigestMismatch);
        }

        tracing::info!(
            name: "drive.blob_authorize",
            region = self.region.as_str(),
            outcome = "allowed",
            method = BlobMethod::Get.as_str(),
            representation = BlobRepresentation::CiphertextChunk.as_str(),
            chunks = u64::from(range_count),
            bytes = plaintext_bytes,
            "completed verified MKS1 chunked download"
        );

        Ok(StreamSummary {
            chunks_transferred: range_count,
            wire_bytes,
            plaintext_bytes,
            sha256_hex: actual_hex,
            peak_chunk_buffer_bytes: peak_buf,
            retries_used,
        })
    }

    /// Fetch a server-watermarked tile for view-only sessions (never touches original ciphertext).
    pub fn fetch_watermarked_tile(
        &self,
        doc_id: DocumentId,
        subject_id: &str,
        tile_bytes: u64,
    ) -> Result<Vec<u8>, SdkChunkError> {
        if tile_bytes == 0 || tile_bytes > MAX_BLOB_CHUNK_BYTES {
            return Err(SdkChunkError::RangeOutOfBounds);
        }
        let range = ByteInterval::new(0, tile_bytes - 1).map_err(SdkChunkError::Denied)?;
        let (response, _) = self.fetch_chunk_with_fresh_grant_retries(
            doc_id,
            subject_id,
            BlobMethod::Get,
            BlobRepresentation::WatermarkedTile,
            range,
        )?;
        Ok(response.body)
    }

    /// Stream plaintext from `reader` (`total_plaintext_bytes <= MAX_BLOB_OBJECT_BYTES`) into
    /// an Epic 4 §4A `MKS1` chunked envelope one `<= 4 MiB` chunk at a time, uploading aligned
    /// `<= 4 MiB` staged parts without buffering the entire object in memory, then two-phase
    /// finalize the published `workspaces/{ws}/blobs/{storage_mac}` object.
    pub fn upload_encrypted_reader<R: Read>(
        &self,
        desc: &StagedUploadDescriptor,
        dek: &SecretBytes,
        reader: &mut R,
        total_plaintext_bytes: u64,
        mks1_chunk_size: usize,
    ) -> Result<UploadedMks1Object, SdkChunkError> {
        if desc.envelope_ctx.region != self.region.home_region() {
            return Err(SdkChunkError::ResidencyViolation);
        }
        if mks1_chunk_size == 0 || mks1_chunk_size > MKS1_MAX_CHUNK_BYTES {
            return Err(SdkChunkError::RangeOutOfBounds);
        }
        let exact_wire_len =
            mks1_exact_wire_len(&desc.envelope_ctx, total_plaintext_bytes, mks1_chunk_size)
                .map_err(|_| SdkChunkError::Denied(BlobDenyReason::OversizedBody))?;
        if exact_wire_len > MAX_BLOB_OBJECT_BYTES
            || exact_wire_len.div_ceil(MAX_BLOB_CHUNK_BYTES) > u64::from(MAX_STAGED_PARTS)
        {
            return Err(SdkChunkError::Denied(BlobDenyReason::OversizedBody));
        }
        let salt: [u8; MKS1_SALT_LEN] =
            random_array(self.rng.as_ref()).map_err(|_| SdkChunkError::CryptoError)?;
        let mut sealer = Mks1StreamSealer::new(
            dek,
            salt,
            &desc.envelope_ctx,
            total_plaintext_bytes,
            mks1_chunk_size,
        )
        .map_err(|_| SdkChunkError::CryptoError)?;

        let mut staged_refs: Vec<StagedPartRef> = Vec::new();
        let mut wire_buf: Vec<u8> = Vec::with_capacity(CHUNK_WIRE_MAX_BYTES);
        let mut total_wire_bytes: u64 = 0;

        let flush_part = |part_bytes: &[u8],
                          staged_refs: &mut Vec<StagedPartRef>,
                          total_wire_bytes: &mut u64|
         -> Result<(), SdkChunkError> {
            let part_index = u32::try_from(staged_refs.len())
                .map_err(|_| SdkChunkError::Denied(BlobDenyReason::OversizedBody))?;
            if part_index >= MAX_STAGED_PARTS {
                return Err(SdkChunkError::Denied(BlobDenyReason::OversizedBody));
            }
            let start = u64::from(part_index) * MAX_BLOB_CHUNK_BYTES;
            let len = part_bytes.len() as u64;
            let end_inclusive = start
                .checked_add(len)
                .and_then(|v| v.checked_sub(1))
                .ok_or(SdkChunkError::Denied(BlobDenyReason::OversizedBody))?;
            if end_inclusive >= MAX_BLOB_OBJECT_BYTES {
                return Err(SdkChunkError::Denied(BlobDenyReason::OversizedBody));
            }
            let range = ByteInterval::new(start, end_inclusive).map_err(SdkChunkError::Denied)?;
            let part_sha = sha256_hex(part_bytes);
            self.upload_part_with_fresh_grant_retries(desc, range, &part_sha, part_bytes)?;
            *total_wire_bytes = total_wire_bytes
                .checked_add(len)
                .ok_or(SdkChunkError::Denied(BlobDenyReason::OversizedBody))?;
            if *total_wire_bytes > MAX_BLOB_OBJECT_BYTES {
                return Err(SdkChunkError::Denied(BlobDenyReason::OversizedBody));
            }
            staged_refs.push(StagedPartRef {
                part_index,
                range,
                sha256: part_sha,
            });
            Ok(())
        };

        let push_wire = |mut bytes: &[u8],
                         wire_buf: &mut Vec<u8>,
                         staged_refs: &mut Vec<StagedPartRef>,
                         total_wire_bytes: &mut u64|
         -> Result<(), SdkChunkError> {
            while !bytes.is_empty() {
                let space = CHUNK_WIRE_MAX_BYTES - wire_buf.len();
                let take = space.min(bytes.len());
                wire_buf.extend_from_slice(&bytes[..take]);
                bytes = &bytes[take..];
                if wire_buf.len() == CHUNK_WIRE_MAX_BYTES {
                    flush_part(wire_buf, staged_refs, total_wire_bytes)?;
                    wire_buf.clear();
                }
            }
            Ok(())
        };

        if let Some(header) = sealer.take_header_bytes() {
            push_wire(
                &header,
                &mut wire_buf,
                &mut staged_refs,
                &mut total_wire_bytes,
            )?;
        }

        let mut plain_buf = vec![0u8; mks1_chunk_size];
        let mut remaining = total_plaintext_bytes;
        if total_plaintext_bytes == 0 {
            let record = sealer
                .seal_next_chunk(&[])
                .map_err(|_| SdkChunkError::CryptoError)?;
            push_wire(
                &record,
                &mut wire_buf,
                &mut staged_refs,
                &mut total_wire_bytes,
            )?;
        } else {
            while remaining > 0 {
                let want = remaining.min(mks1_chunk_size as u64) as usize;
                read_exact_bounded(reader, &mut plain_buf[..want])?;
                let record = sealer
                    .seal_next_chunk(&plain_buf[..want])
                    .map_err(|_| SdkChunkError::CryptoError)?;
                push_wire(
                    &record,
                    &mut wire_buf,
                    &mut staged_refs,
                    &mut total_wire_bytes,
                )?;
                remaining -= want as u64;
            }
        }
        sealer.finish().map_err(|_| SdkChunkError::CryptoError)?;

        if !wire_buf.is_empty() {
            flush_part(&wire_buf, &mut staged_refs, &mut total_wire_bytes)?;
            wire_buf.clear();
        }
        if staged_refs.is_empty() {
            return Err(SdkChunkError::ProtocolViolation);
        }

        let manifest_digest = compute_parts_manifest_sha256(&staged_refs);
        self.finalize_with_fresh_grant_retries(desc, &manifest_digest, &staged_refs)?;
        Ok(UploadedMks1Object {
            staged_refs,
            total_wire_bytes,
            salt,
        })
    }

    /// Convenience wrapper sealing a plaintext slice via the streaming `MKS1` uploader.
    pub fn upload_encrypted_staged(
        &self,
        desc: &StagedUploadDescriptor,
        dek: &SecretBytes,
        plaintext: &[u8],
        mks1_chunk_size: usize,
    ) -> Result<UploadedMks1Object, SdkChunkError> {
        let mut cursor = Cursor::new(plaintext);
        self.upload_encrypted_reader(
            desc,
            dek,
            &mut cursor,
            plaintext.len() as u64,
            mks1_chunk_size,
        )
    }

    fn fetch_chunk_with_fresh_grant_retries(
        &self,
        doc_id: DocumentId,
        subject_id: &str,
        method: BlobMethod,
        representation: BlobRepresentation,
        range: ByteInterval,
    ) -> Result<(GatewayChunkResponse, u32), SdkChunkError> {
        let mut attempts: usize = 0;
        loop {
            let grant = self.transport.request_grant(&ClientGrantRequest {
                doc_id,
                subject_id: subject_id.to_owned(),
                method,
                representation,
                range,
                cnf_jkt: self.proof_jkt(),
                expected_sha256: None,
                upload_id: None,
                target_version: None,
            })?;
            let proof = self.sign_proof(method, &grant)?;
            let resp = self.transport.execute_gateway(&GatewayChunkRequest {
                url: grant.gateway_url,
                http_method: method.http_method(),
                grant_token: grant.grant_token,
                proof_token: proof,
                range: Some(range),
                chunk_sha256: None,
                body: Vec::new(),
                staged_parts: None,
            })?;
            match resp.status {
                200 | 206 => return Ok((resp, attempts as u32)),
                503 if attempts < self.max_retries => {
                    attempts += 1;
                }
                503 => return Err(SdkChunkError::RetryExhausted),
                403 => return Err(SdkChunkError::Denied(BlobDenyReason::Revoked)),
                _ => return Err(SdkChunkError::ProtocolViolation),
            }
        }
    }

    fn upload_part_with_fresh_grant_retries(
        &self,
        desc: &StagedUploadDescriptor,
        range: ByteInterval,
        part_sha: &str,
        wire_bytes: &[u8],
    ) -> Result<(), SdkChunkError> {
        let mut attempts: usize = 0;
        loop {
            let grant = self.transport.request_grant(&ClientGrantRequest {
                doc_id: desc.doc_id,
                subject_id: desc.subject_id.clone(),
                method: BlobMethod::PutPart,
                representation: BlobRepresentation::StagedPart,
                range,
                cnf_jkt: self.proof_jkt(),
                expected_sha256: Some(part_sha.to_owned()),
                upload_id: Some(desc.upload_id.clone()),
                target_version: Some(desc.target_version.clone()),
            })?;
            let proof = self.sign_proof(BlobMethod::PutPart, &grant)?;
            let resp = self.transport.execute_gateway(&GatewayChunkRequest {
                url: grant.gateway_url,
                http_method: BlobMethod::PutPart.http_method(),
                grant_token: grant.grant_token,
                proof_token: proof,
                range: Some(range),
                chunk_sha256: Some(part_sha.to_owned()),
                body: wire_bytes.to_vec(),
                staged_parts: None,
            })?;
            match resp.status {
                200 | 201 => return Ok(()),
                503 if attempts < self.max_retries => attempts += 1,
                503 => return Err(SdkChunkError::RetryExhausted),
                403 => return Err(SdkChunkError::Denied(BlobDenyReason::Revoked)),
                _ => return Err(SdkChunkError::ProtocolViolation),
            }
        }
    }

    fn finalize_with_fresh_grant_retries(
        &self,
        desc: &StagedUploadDescriptor,
        manifest_digest: &str,
        staged_refs: &[StagedPartRef],
    ) -> Result<(), SdkChunkError> {
        let mut attempts: usize = 0;
        let anchor_range = staged_refs[0].range;
        loop {
            let grant = self.transport.request_grant(&ClientGrantRequest {
                doc_id: desc.doc_id,
                subject_id: desc.subject_id.clone(),
                method: BlobMethod::FinalizeUpload,
                representation: BlobRepresentation::StagedPart,
                range: anchor_range,
                cnf_jkt: self.proof_jkt(),
                expected_sha256: Some(manifest_digest.to_owned()),
                upload_id: Some(desc.upload_id.clone()),
                target_version: Some(desc.target_version.clone()),
            })?;
            let proof = self.sign_proof(BlobMethod::FinalizeUpload, &grant)?;
            let resp = self.transport.execute_gateway(&GatewayChunkRequest {
                url: grant.gateway_url,
                http_method: BlobMethod::FinalizeUpload.http_method(),
                grant_token: grant.grant_token,
                proof_token: proof,
                range: None,
                chunk_sha256: Some(manifest_digest.to_owned()),
                body: Vec::new(),
                staged_parts: Some(staged_refs.to_vec()),
            })?;
            match resp.status {
                200 => return Ok(()),
                503 if attempts < self.max_retries => attempts += 1,
                503 => return Err(SdkChunkError::RetryExhausted),
                403 => return Err(SdkChunkError::Denied(BlobDenyReason::Revoked)),
                _ => return Err(SdkChunkError::ProtocolViolation),
            }
        }
    }

    fn sign_proof(
        &self,
        method: BlobMethod,
        grant: &ClientGrantResponse,
    ) -> Result<String, SdkChunkError> {
        let nonce: [u8; 16] =
            random_array(self.rng.as_ref()).map_err(|_| SdkChunkError::CryptoError)?;
        let claims = BlobProofClaims {
            jti: base64url_encode(&nonce),
            htm: String::from(method.http_method()),
            htu: grant.gateway_url.clone(),
            iat: self.clock.now(),
            grant_hash: grant_token_hash(&grant.grant_token),
        };
        self.proof_key
            .sign_blob_proof(&claims)
            .map_err(|_| SdkChunkError::CryptoError)
    }
}

fn read_exact_bounded<R: Read>(reader: &mut R, mut dst: &mut [u8]) -> Result<(), SdkChunkError> {
    while !dst.is_empty() {
        match reader.read(dst) {
            Ok(0) => return Err(SdkChunkError::IoError),
            Ok(n) => dst = &mut dst[n..],
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return Err(SdkChunkError::IoError),
        }
    }
    Ok(())
}

fn is_valid_sha256_hex(hex: &str) -> bool {
    hex.len() == 64 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn hex_32(bytes: [u8; 32]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for byte in bytes {
        out.push(char::from(HEX[usize::from(byte >> 4)]));
        out.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    out
}
