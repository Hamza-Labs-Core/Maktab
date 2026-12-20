//! Standard `MKS1` envelope: per-write HKDF-SHA256 keys and chunked AES-256-GCM.
//!
//! ```text
//! A   = CBOR([tenant_id, workspace_id, object_id, version, purpose, schema_ver])
//! key = HKDF-SHA256(ikm = workspace DEK, salt = fresh 32 bytes,
//!                   info = CBOR(["maktab.standard.key.v1", region, dek_id, A]))
//! H   = CBOR(["MKS1", region, dek_id, salt, A, count, total_len])
//! wire = H || CBOR([index, ciphertext, tag]) for index in 0..count
//! nonce(index) = 0x00000000 || u64be(index)
//! aad(index)   = CBOR([H, index])
//! ```
//!
//! `A` is carried inline as the nested array, IDs are 16-byte strings and every integer
//! uses the shortest head. This module is the only `MKS1` codec: the Drive blob API in
//! [`crate::blob`] converts its context and calls it, so both produce the same bytes. A write has between one chunk (empty data) and 16,384 chunks of at most
//! 4 MiB. Each write must use a fresh salt reserved as unique per `(dek_id, salt)` before
//! encryption, so a key and nonce pair is never reused for different plaintext.
//!
//! [`open`] takes the *expected* context reconstructed from authorized database rows. The
//! header is compared against it before any key is derived, the associated data is rebuilt
//! from the expected values, and truncation, extra or reordered records, a missing tag and
//! trailing bytes all fail before plaintext is released.

use crate::kdf::{hkdf_sha256, DataKey};
use crate::wire::{Decoder, Encoder, WireError};
use crate::{CryptoError, SecureRandom};
use aes_gcm::aead::{Aead, Payload};
use aes_gcm::{Aes256Gcm, KeyInit};
use maktab_protocol::objects::{
    ObjectScope, ENVELOPE_MAGIC, MAX_CHUNKS, MAX_CHUNK_BYTES, SALT_BYTES, TAG_BYTES,
};
use maktab_protocol::{HomeRegion, KeyId, TenantId, WorkspaceId};
use zeroize::Zeroizing;

const KEY_LABEL: &str = "maktab.standard.key.v1";
const WRAP_LABEL: &str = "standard";
const NONCE_BYTES: usize = 12;
/// `nonce(12) || wrapped key(32) || tag(16)`.
pub const LOCAL_WRAPPED_KEY_BYTES: usize = NONCE_BYTES + 32 + TAG_BYTES;

/// Expected context of one Standard representation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StandardContext {
    pub region: HomeRegion,
    pub dek_id: KeyId,
    pub scope: ObjectScope,
}

/// Envelope failures. No variant carries key material, plaintext or input bytes. Callers
/// treat every variant as fail-closed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EnvelopeError {
    /// The write exceeds the chunk size or chunk count limits.
    Limit,
    /// Key derivation or cipher setup failed.
    Key,
    /// The header is malformed or not canonical.
    Header,
    /// The header names a different region, key, scope, version, purpose or schema.
    Context,
    /// Count, total length or a chunk length is out of bounds or inconsistent.
    Bounds,
    /// Records are missing, duplicated or out of order.
    Order,
    /// The envelope ends early.
    Truncated,
    /// Bytes follow the final record.
    Trailing,
    /// A tag is missing, short or does not authenticate.
    Tag,
}

impl EnvelopeError {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Limit => "limit",
            Self::Key => "key",
            Self::Header => "header",
            Self::Context => "context",
            Self::Bounds => "bounds",
            Self::Order => "order",
            Self::Truncated => "truncated",
            Self::Trailing => "trailing",
            Self::Tag => "tag",
        }
    }
}

impl core::fmt::Display for EnvelopeError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::error::Error for EnvelopeError {}

impl From<WireError> for EnvelopeError {
    fn from(error: WireError) -> Self {
        match error {
            WireError::Truncated => Self::Truncated,
            WireError::Trailing => Self::Trailing,
            _ => Self::Header,
        }
    }
}

/// Publicly checkable dimensions of a sealed envelope.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EnvelopeLayout {
    pub salt: [u8; SALT_BYTES],
    pub chunks: u64,
    pub total_len: u64,
}

/// `A = CBOR([tenant_id, workspace_id, object_id, version, purpose, schema_ver])`.
pub fn scope_context(scope: &ObjectScope) -> Vec<u8> {
    let mut encoder = Encoder::new();
    encoder
        .array(6)
        .bytes(scope.tenant_id.0.as_bytes())
        .bytes(scope.workspace_id.0.as_bytes())
        .bytes(scope.object_id.0.as_bytes())
        .uint(scope.version)
        .uint(u64::from(scope.purpose.code()))
        .uint(u64::from(scope.schema_ver));
    encoder.finish()
}

/// KMS wrapping context of one workspace key generation:
/// `CBOR([region, tenant_id, workspace_id, dek_id, generation, "standard"])`.
pub fn wrap_context(
    region: HomeRegion,
    tenant: TenantId,
    workspace: WorkspaceId,
    dek_id: KeyId,
    generation: u64,
) -> Vec<u8> {
    let mut encoder = Encoder::new();
    encoder
        .array(6)
        .text(region.as_str())
        .bytes(tenant.0.as_bytes())
        .bytes(workspace.0.as_bytes())
        .bytes(dek_id.0.as_bytes())
        .uint(generation)
        .text(WRAP_LABEL);
    encoder.finish()
}

fn key_info(context: &StandardContext, scope: &[u8]) -> Vec<u8> {
    let mut encoder = Encoder::new();
    encoder
        .array(4)
        .text(KEY_LABEL)
        .text(context.region.as_str())
        .bytes(context.dek_id.0.as_bytes())
        .raw(scope);
    encoder.finish()
}

fn header(
    context: &StandardContext,
    salt: &[u8; SALT_BYTES],
    scope: &[u8],
    count: u64,
    total_len: u64,
) -> Vec<u8> {
    let mut encoder = Encoder::new();
    encoder
        .array(7)
        .text(ENVELOPE_MAGIC)
        .text(context.region.as_str())
        .bytes(context.dek_id.0.as_bytes())
        .bytes(salt)
        .raw(scope)
        .uint(count)
        .uint(total_len);
    encoder.finish()
}

fn chunk_aad(header: &[u8], index: u64) -> Vec<u8> {
    let mut encoder = Encoder::new();
    encoder.array(2).raw(header).uint(index);
    encoder.finish()
}

/// 96-bit big-endian chunk counter: the low twelve bytes of the widened index. The key
/// is unique per envelope (fresh salt), so a counter never repeats under one key.
fn nonce(index: u64) -> [u8; NONCE_BYTES] {
    let [_, _, _, _, nonce @ ..] = u128::from(index).to_be_bytes();
    nonce
}

fn write_cipher(
    context: &StandardContext,
    dek: &[u8; 32],
    salt: &[u8; SALT_BYTES],
    scope: &[u8],
) -> Result<Aes256Gcm, EnvelopeError> {
    let mut key: DataKey = Zeroizing::new([0u8; 32]);
    hkdf_sha256(dek, salt, &key_info(context, scope), key.as_mut_slice())
        .map_err(|_| EnvelopeError::Key)?;
    <Aes256Gcm as KeyInit>::new_from_slice(key.as_slice()).map_err(|_| EnvelopeError::Key)
}

/// Seal `plaintext` in 4 MiB chunks. `salt` must be fresh and already reserved.
pub fn seal(
    context: &StandardContext,
    dek: &[u8; 32],
    salt: &[u8; SALT_BYTES],
    plaintext: &[u8],
) -> Result<Vec<u8>, EnvelopeError> {
    seal_chunked(context, dek, salt, plaintext, MAX_CHUNK_BYTES)
}

/// Seal with an explicit chunk size of at most 4 MiB.
pub fn seal_chunked(
    context: &StandardContext,
    dek: &[u8; 32],
    salt: &[u8; SALT_BYTES],
    plaintext: &[u8],
    chunk_bytes: usize,
) -> Result<Vec<u8>, EnvelopeError> {
    if chunk_bytes == 0 || chunk_bytes > MAX_CHUNK_BYTES {
        return Err(EnvelopeError::Limit);
    }
    let count = plaintext.len().div_ceil(chunk_bytes).max(1) as u64;
    if count > MAX_CHUNKS {
        return Err(EnvelopeError::Limit);
    }
    let scope = scope_context(&context.scope);
    let cipher = write_cipher(context, dek, salt, &scope)?;
    let header = header(context, salt, &scope, count, plaintext.len() as u64);
    let mut wire = Encoder::new();
    wire.raw(&header);
    // Empty data is still one authenticated chunk.
    let chunks: Vec<&[u8]> = if plaintext.is_empty() {
        vec![plaintext]
    } else {
        plaintext.chunks(chunk_bytes).collect()
    };
    for (index, chunk) in chunks.into_iter().enumerate() {
        let index = index as u64;
        let aad = chunk_aad(&header, index);
        let sealed = cipher
            .encrypt(
                &nonce(index).into(),
                Payload {
                    msg: chunk,
                    aad: &aad,
                },
            )
            .map_err(|_| EnvelopeError::Key)?;
        let (ciphertext, tag) = sealed.split_at(sealed.len() - TAG_BYTES);
        wire.array(3).uint(index).bytes(ciphertext).bytes(tag);
    }
    Ok(wire.finish())
}

struct Parsed<'a> {
    layout: EnvelopeLayout,
    scope: Vec<u8>,
    records: Vec<(&'a [u8], &'a [u8])>,
}

/// Read and check the header `H` against the expected context. Returns the dimensions
/// and the canonical `A` they were checked against.
fn parse_header(
    context: &StandardContext,
    decoder: &mut Decoder<'_>,
) -> Result<(EnvelopeLayout, Vec<u8>), EnvelopeError> {
    decoder.expect_array(7)?;
    if decoder.text(ENVELOPE_MAGIC.len())? != ENVELOPE_MAGIC {
        return Err(EnvelopeError::Header);
    }
    let expected_scope = scope_context(&context.scope);
    if decoder.text(16)? != context.region.as_str() {
        return Err(EnvelopeError::Context);
    }
    if decoder.bytes(16)? != context.dek_id.0.as_bytes() {
        return Err(EnvelopeError::Context);
    }
    let salt: [u8; SALT_BYTES] = decoder
        .bytes(SALT_BYTES)?
        .try_into()
        .map_err(|_| EnvelopeError::Header)?;
    if !decoder.expect_raw(&expected_scope)? {
        return Err(EnvelopeError::Context);
    }
    let chunks = decoder.uint()?;
    let total_len = decoder.uint()?;
    if chunks == 0 || chunks > MAX_CHUNKS || total_len > chunks * MAX_CHUNK_BYTES as u64 {
        return Err(EnvelopeError::Bounds);
    }
    // Empty data is exactly one chunk.
    if total_len == 0 && chunks != 1 {
        return Err(EnvelopeError::Bounds);
    }
    Ok((
        EnvelopeLayout {
            salt,
            chunks,
            total_len,
        },
        expected_scope,
    ))
}

fn parse<'a>(context: &StandardContext, sealed: &'a [u8]) -> Result<Parsed<'a>, EnvelopeError> {
    let mut decoder = Decoder::new(sealed);
    let (layout, expected_scope) = parse_header(context, &mut decoder)?;
    let EnvelopeLayout {
        chunks, total_len, ..
    } = layout;
    let mut records = Vec::new();
    let mut seen: u64 = 0;
    for expected in 0..chunks {
        if decoder.is_empty() {
            return Err(EnvelopeError::Truncated);
        }
        decoder.expect_array(3)?;
        if decoder.uint()? != expected {
            return Err(EnvelopeError::Order);
        }
        let ciphertext = decoder.bytes(MAX_CHUNK_BYTES)?;
        let tag = match decoder.bytes(TAG_BYTES) {
            Ok(tag) if tag.len() == TAG_BYTES => tag,
            Err(WireError::Truncated) => return Err(EnvelopeError::Truncated),
            _ => return Err(EnvelopeError::Tag),
        };
        // Empty data is exactly one empty chunk. Otherwise no chunk is empty.
        if ciphertext.is_empty() != (total_len == 0) {
            return Err(EnvelopeError::Bounds);
        }
        seen += ciphertext.len() as u64;
        records.push((ciphertext, tag));
    }
    if !decoder.is_empty() {
        return Err(EnvelopeError::Trailing);
    }
    if seen != total_len {
        return Err(EnvelopeError::Bounds);
    }
    Ok(Parsed {
        layout,
        scope: expected_scope,
        records,
    })
}

/// Validate header, bounds, order and lengths against the expected context without a key.
pub fn inspect(context: &StandardContext, sealed: &[u8]) -> Result<EnvelopeLayout, EnvelopeError> {
    parse(context, sealed).map(|parsed| parsed.layout)
}

/// Authenticate and decrypt every chunk. Nothing is returned unless all tags verify.
pub fn open(
    context: &StandardContext,
    dek: &[u8; 32],
    sealed: &[u8],
) -> Result<Zeroizing<Vec<u8>>, EnvelopeError> {
    let parsed = parse(context, sealed)?;
    let layout = parsed.layout;
    let cipher = write_cipher(context, dek, &layout.salt, &parsed.scope)?;
    let header = header(
        context,
        &layout.salt,
        &parsed.scope,
        layout.chunks,
        layout.total_len,
    );
    let capacity = usize::try_from(layout.total_len).map_err(|_| EnvelopeError::Bounds)?;
    let mut plaintext = Zeroizing::new(Vec::with_capacity(capacity));
    for (index, (ciphertext, tag)) in parsed.records.iter().enumerate() {
        let index = index as u64;
        let aad = chunk_aad(&header, index);
        let mut joined = Vec::with_capacity(ciphertext.len() + TAG_BYTES);
        joined.extend_from_slice(ciphertext);
        joined.extend_from_slice(tag);
        let chunk = Zeroizing::new(
            cipher
                .decrypt(
                    &nonce(index).into(),
                    Payload {
                        msg: &joined,
                        aad: &aad,
                    },
                )
                .map_err(|_| EnvelopeError::Tag)?,
        );
        plaintext.extend_from_slice(&chunk);
    }
    Ok(plaintext)
}

/// Validate a header `H` alone, with nothing after it, against the expected context.
pub(crate) fn inspect_header(
    context: &StandardContext,
    header: &[u8],
) -> Result<EnvelopeLayout, EnvelopeError> {
    let mut decoder = Decoder::new(header);
    let (layout, _) = parse_header(context, &mut decoder)?;
    if !decoder.is_empty() {
        return Err(EnvelopeError::Trailing);
    }
    Ok(layout)
}

/// One write, a record at a time, for the streaming sealer and opener of [`crate::blob`].
/// The key, header, nonces and associated data are those of [`seal_chunked`] and [`open`],
/// so a stream and a one-shot call produce and accept the same bytes.
pub(crate) struct RecordCipher {
    cipher: Aes256Gcm,
    header: Vec<u8>,
}

impl RecordCipher {
    /// `salt` must be fresh and already reserved when sealing.
    pub(crate) fn new(
        context: &StandardContext,
        dek: &[u8; 32],
        salt: &[u8; SALT_BYTES],
        count: u64,
        total_len: u64,
    ) -> Result<Self, EnvelopeError> {
        if count == 0
            || count > MAX_CHUNKS
            || total_len > count * MAX_CHUNK_BYTES as u64
            || (total_len == 0 && count != 1)
        {
            return Err(EnvelopeError::Bounds);
        }
        let scope = scope_context(&context.scope);
        Ok(Self {
            cipher: write_cipher(context, dek, salt, &scope)?,
            header: header(context, salt, &scope, count, total_len),
        })
    }

    /// The canonical header `H` that starts the wire form.
    pub(crate) fn header(&self) -> &[u8] {
        &self.header
    }

    /// `CBOR([index, ciphertext, tag])` for one chunk.
    pub(crate) fn seal_record(&self, index: u64, chunk: &[u8]) -> Result<Vec<u8>, EnvelopeError> {
        if chunk.len() > MAX_CHUNK_BYTES {
            return Err(EnvelopeError::Limit);
        }
        let aad = chunk_aad(&self.header, index);
        let sealed = self
            .cipher
            .encrypt(
                &nonce(index).into(),
                Payload {
                    msg: chunk,
                    aad: &aad,
                },
            )
            .map_err(|_| EnvelopeError::Key)?;
        let (ciphertext, tag) = sealed.split_at(sealed.len() - TAG_BYTES);
        let mut record = Encoder::new();
        record.array(3).uint(index).bytes(ciphertext).bytes(tag);
        Ok(record.finish())
    }

    /// Authenticate and decrypt one chunk.
    pub(crate) fn open_record(
        &self,
        index: u64,
        ciphertext: &[u8],
        tag: &[u8],
    ) -> Result<Zeroizing<Vec<u8>>, EnvelopeError> {
        if tag.len() != TAG_BYTES || ciphertext.len() > MAX_CHUNK_BYTES {
            return Err(EnvelopeError::Tag);
        }
        let aad = chunk_aad(&self.header, index);
        let mut joined = Vec::with_capacity(ciphertext.len() + TAG_BYTES);
        joined.extend_from_slice(ciphertext);
        joined.extend_from_slice(tag);
        self.cipher
            .decrypt(
                &nonce(index).into(),
                Payload {
                    msg: &joined,
                    aad: &aad,
                },
            )
            .map(Zeroizing::new)
            .map_err(|_| EnvelopeError::Tag)
    }
}

/// AES-256-GCM key wrap used only by the local in-memory KMS: `nonce || ciphertext || tag`
/// with the full wrapping context as associated data.
pub fn wrap_key_local(
    kek: &[u8; 32],
    rng: &dyn SecureRandom,
    aad: &[u8],
    key: &[u8; 32],
) -> Result<Vec<u8>, CryptoError> {
    let cipher =
        <Aes256Gcm as KeyInit>::new_from_slice(kek).map_err(|_| CryptoError::InvalidKey)?;
    let nonce: [u8; NONCE_BYTES] = crate::random_array(rng)?;
    let sealed = cipher
        .encrypt(&nonce.into(), Payload { msg: key, aad })
        .map_err(|_| CryptoError::Seal)?;
    let mut wrapped = Vec::with_capacity(LOCAL_WRAPPED_KEY_BYTES);
    wrapped.extend_from_slice(&nonce);
    wrapped.extend_from_slice(&sealed);
    Ok(wrapped)
}

/// Inverse of [`wrap_key_local`]. Any change to the context or bytes fails.
pub fn unwrap_key_local(
    kek: &[u8; 32],
    aad: &[u8],
    wrapped: &[u8],
) -> Result<DataKey, CryptoError> {
    if wrapped.len() != LOCAL_WRAPPED_KEY_BYTES {
        return Err(CryptoError::Open);
    }
    let cipher =
        <Aes256Gcm as KeyInit>::new_from_slice(kek).map_err(|_| CryptoError::InvalidKey)?;
    let (nonce, sealed) = wrapped.split_at(NONCE_BYTES);
    let nonce: [u8; NONCE_BYTES] = nonce.try_into().map_err(|_| CryptoError::Open)?;
    let opened = Zeroizing::new(
        cipher
            .decrypt(&nonce.into(), Payload { msg: sealed, aad })
            .map_err(|_| CryptoError::Open)?,
    );
    let mut key: DataKey = Zeroizing::new([0u8; 32]);
    if opened.len() != key.len() {
        return Err(CryptoError::Open);
    }
    key.copy_from_slice(&opened);
    Ok(key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use maktab_protocol::objects::{Purpose, STANDARD_SCHEMA_VER};
    use maktab_protocol::ObjectId;
    use uuid::Uuid;

    // Golden values below were produced by an independent implementation (Python
    // `cryptography` AES-GCM and HKDF plus a separate CBOR encoder), not by this crate.
    const GOLDEN_SCOPE: &str = "8650101112131415161718191a1b1c1d1e1f50202122232425262728292a2b2c2d2e2f50303132333435363738393a3b3c3d3e3f030101";
    const GOLDEN_TWO_CHUNKS: &str = "87644d4b5331666d652d6b736150404142434445464748494a4b4c4d4e4f5820a0a1a2a3a4a5a6a7a8a9aaabacadaeafb0b1b2b3b4b5b6b7b8b9babbbcbdbebf8650101112131415161718191a1b1c1d1e1f50202122232425262728292a2b2c2d2e2f50303132333435363738393a3b3c3d3e3f03010102181883005025be4cf7e4a07b53e745d8f669c1a77950ea11f87a695678a17c6a9a301e78be5f83014815fed11c836a5f71507e4d58a8e848c39d800fe9c461635231";
    const GOLDEN_EMPTY: &str = "87644d4b5331666d652d6b736150404142434445464748494a4b4c4d4e4f5820a0a1a2a3a4a5a6a7a8a9aaabacadaeafb0b1b2b3b4b5b6b7b8b9babbbcbdbebf8650101112131415161718191a1b1c1d1e1f50202122232425262728292a2b2c2d2e2f50303132333435363738393a3b3c3d3e3f03010101008300405007ee774e06d8cdb7745d93f0551859f0";
    const GOLDEN_WRAP_CONTEXT: &str = "86666d652d6b736150101112131415161718191a1b1c1d1e1f50202122232425262728292a2b2c2d2e2f50404142434445464748494a4b4c4d4e4f07687374616e64617264";
    const GOLDEN_PLAINTEXT: &[u8] = b"maktab standard envelope";

    fn unhex(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|at| u8::from_str_radix(&text[at..at + 2], 16).unwrap())
            .collect()
    }

    fn id(first: u8) -> Uuid {
        let mut bytes = [0u8; 16];
        for (offset, byte) in bytes.iter_mut().enumerate() {
            *byte = first + offset as u8;
        }
        Uuid::from_bytes(bytes)
    }

    fn context() -> StandardContext {
        StandardContext {
            region: HomeRegion::MeKsa,
            dek_id: KeyId(id(0x40)),
            scope: ObjectScope {
                tenant_id: TenantId(id(0x10)),
                workspace_id: WorkspaceId(id(0x20)),
                object_id: ObjectId(id(0x30)),
                version: 3,
                purpose: Purpose::Original,
                schema_ver: STANDARD_SCHEMA_VER,
            },
        }
    }

    fn dek() -> [u8; 32] {
        core::array::from_fn(|index| index as u8)
    }

    fn salt() -> [u8; 32] {
        core::array::from_fn(|index| 0xa0 + index as u8)
    }

    struct CountingRandom(std::sync::atomic::AtomicU8);

    impl SecureRandom for CountingRandom {
        fn generate(&self, len: usize) -> Result<Vec<u8>, CryptoError> {
            let start = self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok((0..len).map(|at| start.wrapping_add(at as u8)).collect())
        }
    }

    /// Byte ranges of the header and of every record.
    fn layout_of(sealed: &[u8]) -> (usize, Vec<(usize, usize)>) {
        let mut decoder = Decoder::new(sealed);
        decoder.expect_array(7).unwrap();
        decoder.text(8).unwrap();
        decoder.text(16).unwrap();
        decoder.bytes(16).unwrap();
        decoder.bytes(32).unwrap();
        assert!(decoder
            .expect_raw(&scope_context(&context().scope))
            .unwrap());
        let count = decoder.uint().unwrap();
        decoder.uint().unwrap();
        let header_end = decoder.position();
        let mut records = Vec::new();
        for _ in 0..count {
            let start = decoder.position();
            decoder.expect_array(3).unwrap();
            decoder.uint().unwrap();
            decoder.bytes(MAX_CHUNK_BYTES).unwrap();
            decoder.bytes(TAG_BYTES).unwrap();
            records.push((start, decoder.position()));
        }
        decoder.finish().unwrap();
        (header_end, records)
    }

    /// McGrew and Viega AES-256-GCM test cases 13 and 14 (also in NIST CAVP).
    #[test]
    fn aes_256_gcm_primitive_matches_published_vectors() {
        // The published cases use the all-zero key and nonce.
        let key: [u8; 32] = core::array::from_fn(|_| u8::MIN);
        let nonce: [u8; NONCE_BYTES] = core::array::from_fn(|_| u8::MIN);
        let cipher = <Aes256Gcm as KeyInit>::new_from_slice(&key).unwrap();
        let empty = cipher
            .encrypt(&nonce.into(), Payload { msg: &[], aad: &[] })
            .unwrap();
        assert_eq!(empty, unhex("530f8afbc74536b9a963b4f1c4cb738b"));
        let block = cipher
            .encrypt(
                &nonce.into(),
                Payload {
                    msg: &[0u8; 16],
                    aad: &[],
                },
            )
            .unwrap();
        assert_eq!(
            block,
            unhex("cea7403d4d606b6e074ec5d3baf39d18d0d1c8a799996bf0265b98b5d48ab919")
        );
    }

    #[test]
    fn deterministic_contexts_match_independent_vectors() {
        assert_eq!(scope_context(&context().scope), unhex(GOLDEN_SCOPE));
        let context = context();
        assert_eq!(
            wrap_context(
                context.region,
                context.scope.tenant_id,
                context.scope.workspace_id,
                context.dek_id,
                7
            ),
            unhex(GOLDEN_WRAP_CONTEXT)
        );
        assert_eq!(nonce(0), [0u8; 12]);
        assert_eq!(nonce(1), [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]);
        assert_eq!(
            nonce(0x0102_0304_0506_0708),
            [0, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8]
        );
    }

    #[test]
    fn sealing_matches_independent_golden_envelopes() {
        let two = seal_chunked(&context(), &dek(), &salt(), GOLDEN_PLAINTEXT, 16).unwrap();
        assert_eq!(two, unhex(GOLDEN_TWO_CHUNKS));
        let empty = seal_chunked(&context(), &dek(), &salt(), b"", 16).unwrap();
        assert_eq!(empty, unhex(GOLDEN_EMPTY));
        assert_eq!(
            open(&context(), &dek(), &unhex(GOLDEN_TWO_CHUNKS))
                .unwrap()
                .as_slice(),
            GOLDEN_PLAINTEXT
        );
        assert!(open(&context(), &dek(), &unhex(GOLDEN_EMPTY))
            .unwrap()
            .is_empty());
        assert_eq!(
            inspect(&context(), &two).unwrap(),
            EnvelopeLayout {
                salt: salt(),
                chunks: 2,
                total_len: 24
            }
        );
        assert_eq!(inspect(&context(), &empty).unwrap().chunks, 1);
    }

    #[test]
    fn empty_partial_and_multi_chunk_data_round_trip() {
        for len in [0usize, 1, 15, 16, 17, 31, 32, 33, 160] {
            let plaintext: Vec<u8> = (0..len).map(|at| (at * 7) as u8).collect();
            let sealed = seal_chunked(&context(), &dek(), &salt(), &plaintext, 16).unwrap();
            let layout = inspect(&context(), &sealed).unwrap();
            assert_eq!(layout.total_len, len as u64);
            assert_eq!(layout.chunks, len.div_ceil(16).max(1) as u64);
            assert_eq!(
                open(&context(), &dek(), &sealed).unwrap().as_slice(),
                plaintext.as_slice()
            );
        }
        let default = seal(&context(), &dek(), &salt(), GOLDEN_PLAINTEXT).unwrap();
        assert_eq!(inspect(&context(), &default).unwrap().chunks, 1);
        assert_eq!(
            open(&context(), &dek(), &default).unwrap().as_slice(),
            GOLDEN_PLAINTEXT
        );
    }

    #[test]
    fn a_fresh_salt_changes_every_ciphertext_byte_stream() {
        let first = seal_chunked(&context(), &dek(), &salt(), GOLDEN_PLAINTEXT, 16).unwrap();
        let mut other_salt = salt();
        other_salt[31] ^= 1;
        let second = seal_chunked(&context(), &dek(), &other_salt, GOLDEN_PLAINTEXT, 16).unwrap();
        let (_, first_records) = layout_of(&first);
        let (_, second_records) = layout_of(&second);
        for (a, b) in first_records.iter().zip(&second_records) {
            assert_ne!(first[a.0..a.1], second[b.0..b.1]);
        }
        // Identical inputs are byte-identical, so a retry can only repeat sealed bytes.
        assert_eq!(
            first,
            seal_chunked(&context(), &dek(), &salt(), GOLDEN_PLAINTEXT, 16).unwrap()
        );
    }

    #[test]
    fn every_context_field_is_authenticated() {
        let sealed = unhex(GOLDEN_TWO_CHUNKS);
        let base = context();
        let mut variants = Vec::new();
        for region in [HomeRegion::Eu, HomeRegion::Us, HomeRegion::Ae] {
            variants.push(StandardContext { region, ..base });
        }
        variants.push(StandardContext {
            dek_id: KeyId(id(0x41)),
            ..base
        });
        let scopes = [
            ObjectScope {
                tenant_id: TenantId(id(0x11)),
                ..base.scope
            },
            ObjectScope {
                workspace_id: WorkspaceId(id(0x21)),
                ..base.scope
            },
            ObjectScope {
                object_id: ObjectId(id(0x31)),
                ..base.scope
            },
            ObjectScope {
                version: 4,
                ..base.scope
            },
            ObjectScope {
                purpose: Purpose::Quarantine,
                ..base.scope
            },
            ObjectScope {
                schema_ver: 2,
                ..base.scope
            },
        ];
        for scope in scopes {
            variants.push(StandardContext { scope, ..base });
        }
        for purpose in Purpose::ALL {
            if purpose != Purpose::Original {
                variants.push(StandardContext {
                    scope: ObjectScope {
                        purpose,
                        ..base.scope
                    },
                    ..base
                });
            }
        }
        for variant in variants {
            assert_eq!(
                open(&variant, &dek(), &sealed).unwrap_err(),
                EnvelopeError::Context
            );
            assert_eq!(inspect(&variant, &sealed), Err(EnvelopeError::Context));
            // An envelope sealed for the other context never opens under this one.
            let foreign = seal_chunked(&variant, &dek(), &salt(), GOLDEN_PLAINTEXT, 16).unwrap();
            assert_eq!(
                open(&base, &dek(), &foreign).unwrap_err(),
                EnvelopeError::Context
            );
        }
    }

    #[test]
    fn wrong_keys_and_forged_headers_fail_authentication() {
        let sealed = unhex(GOLDEN_TWO_CHUNKS);
        let mut wrong = dek();
        wrong[0] ^= 1;
        assert_eq!(
            open(&context(), &wrong, &sealed).unwrap_err(),
            EnvelopeError::Tag
        );
        // Salt is bytes 29..61 of the header: changing it changes the derived key.
        let salt_at = sealed
            .windows(32)
            .position(|window| window == salt())
            .unwrap();
        let mut forged = sealed.clone();
        forged[salt_at] ^= 1;
        assert_eq!(
            open(&context(), &dek(), &forged).unwrap_err(),
            EnvelopeError::Tag
        );
        // Count and total length are the last two header bytes of this vector (2, 24).
        let (header_end, _) = layout_of(&sealed);
        assert_eq!(&sealed[header_end - 3..header_end], [0x02, 0x18, 0x18]);
        let mut count = sealed.clone();
        count[header_end - 3] = 0x03;
        assert_eq!(
            open(&context(), &dek(), &count).unwrap_err(),
            EnvelopeError::Truncated
        );
        let mut count = sealed.clone();
        count[header_end - 3] = 0x01;
        assert_eq!(
            open(&context(), &dek(), &count).unwrap_err(),
            EnvelopeError::Trailing
        );
        let mut count = sealed.clone();
        count[header_end - 3] = 0x00;
        assert_eq!(
            open(&context(), &dek(), &count).unwrap_err(),
            EnvelopeError::Bounds
        );
        let mut total = sealed.clone();
        total[header_end - 1] = 0x19;
        assert_eq!(
            open(&context(), &dek(), &total).unwrap_err(),
            EnvelopeError::Bounds
        );
        let mut magic = sealed.clone();
        magic[4] = b'2';
        assert_eq!(
            open(&context(), &dek(), &magic).unwrap_err(),
            EnvelopeError::Header
        );
    }

    #[test]
    fn truncation_reordering_duplication_and_extra_records_fail() {
        let sealed = unhex(GOLDEN_TWO_CHUNKS);
        let (header_end, records) = layout_of(&sealed);
        let header = &sealed[..header_end];
        let first = &sealed[records[0].0..records[0].1];
        let second = &sealed[records[1].0..records[1].1];
        let build = |parts: &[&[u8]]| parts.concat();

        assert_eq!(
            open(&context(), &dek(), &build(&[header, first])).unwrap_err(),
            EnvelopeError::Truncated
        );
        assert_eq!(
            open(&context(), &dek(), header).unwrap_err(),
            EnvelopeError::Truncated
        );
        assert_eq!(
            open(&context(), &dek(), &build(&[header, second, first])).unwrap_err(),
            EnvelopeError::Order
        );
        assert_eq!(
            open(&context(), &dek(), &build(&[header, first, first])).unwrap_err(),
            EnvelopeError::Order
        );
        assert_eq!(
            open(&context(), &dek(), &build(&[header, first, second, second])).unwrap_err(),
            EnvelopeError::Trailing
        );
        assert_eq!(
            open(&context(), &dek(), &build(&[header, first, second, &[0]])).unwrap_err(),
            EnvelopeError::Trailing
        );
        // Re-indexed second record: order passes, authentication fails.
        let mut relabelled = second.to_vec();
        assert_eq!(relabelled[1], 0x01);
        relabelled[1] = 0x00;
        let mut first_as_second = first.to_vec();
        first_as_second[1] = 0x01;
        assert!(open(
            &context(),
            &dek(),
            &build(&[header, &relabelled, &first_as_second])
        )
        .is_err());
        // A record without its tag, and a short tag.
        let mut no_tag = second[..second.len() - 17].to_vec();
        no_tag[0] = 0x82;
        assert!(open(&context(), &dek(), &build(&[header, first, &no_tag])).is_err());
        let mut short_tag = second[..second.len() - 1].to_vec();
        let tag_head = short_tag.len() - 16;
        assert_eq!(short_tag[tag_head], 0x50);
        short_tag[tag_head] = 0x4f;
        assert_eq!(
            open(&context(), &dek(), &build(&[header, first, &short_tag])).unwrap_err(),
            EnvelopeError::Tag
        );
        for cut in 0..sealed.len() {
            assert!(
                open(&context(), &dek(), &sealed[..cut]).is_err(),
                "cut {cut}"
            );
        }
    }

    #[test]
    fn every_single_bit_flip_is_rejected() {
        for golden in [GOLDEN_TWO_CHUNKS, GOLDEN_EMPTY] {
            let sealed = unhex(golden);
            for at in 0..sealed.len() {
                for bit in 0..8 {
                    let mut mutated = sealed.clone();
                    mutated[at] ^= 1 << bit;
                    assert!(
                        open(&context(), &dek(), &mutated).is_err(),
                        "byte {at} bit {bit}"
                    );
                }
            }
        }
    }

    #[test]
    fn writes_are_bounded_to_16384_chunks_of_at_most_4_mib() {
        let data = vec![0u8; MAX_CHUNKS as usize + 1];
        assert_eq!(
            seal_chunked(&context(), &dek(), &salt(), &data, 1).unwrap_err(),
            EnvelopeError::Limit
        );
        let full =
            seal_chunked(&context(), &dek(), &salt(), &data[..MAX_CHUNKS as usize], 1).unwrap();
        assert_eq!(inspect(&context(), &full).unwrap().chunks, MAX_CHUNKS);
        for chunk_bytes in [0, MAX_CHUNK_BYTES + 1] {
            assert_eq!(
                seal_chunked(&context(), &dek(), &salt(), b"x", chunk_bytes).unwrap_err(),
                EnvelopeError::Limit
            );
        }
        for error in [
            EnvelopeError::Limit,
            EnvelopeError::Key,
            EnvelopeError::Header,
            EnvelopeError::Context,
            EnvelopeError::Bounds,
            EnvelopeError::Order,
            EnvelopeError::Truncated,
            EnvelopeError::Trailing,
            EnvelopeError::Tag,
        ] {
            assert_eq!(error.to_string(), error.as_str());
        }
    }

    #[test]
    fn local_key_wrap_binds_the_wrapping_context() {
        let rng = CountingRandom(std::sync::atomic::AtomicU8::new(1));
        let kek: [u8; 32] = crate::random_array(&crate::OsRandom).unwrap();
        let other_kek: [u8; 32] = crate::random_array(&crate::OsRandom).unwrap();
        let context = context();
        let aad = wrap_context(
            context.region,
            context.scope.tenant_id,
            context.scope.workspace_id,
            context.dek_id,
            1,
        );
        let wrapped = wrap_key_local(&kek, &rng, &aad, &dek()).unwrap();
        assert_eq!(wrapped.len(), LOCAL_WRAPPED_KEY_BYTES);
        assert_eq!(*unwrap_key_local(&kek, &aad, &wrapped).unwrap(), dek());
        let again = wrap_key_local(&kek, &rng, &aad, &dek()).unwrap();
        assert_ne!(wrapped, again, "fresh nonce per wrap");
        let other_generation = wrap_context(
            context.region,
            context.scope.tenant_id,
            context.scope.workspace_id,
            context.dek_id,
            2,
        );
        let other_region = wrap_context(
            HomeRegion::Eu,
            context.scope.tenant_id,
            context.scope.workspace_id,
            context.dek_id,
            1,
        );
        for bad in [&other_generation, &other_region] {
            assert!(unwrap_key_local(&kek, bad, &wrapped).is_err());
        }
        assert!(unwrap_key_local(&other_kek, &aad, &wrapped).is_err());
        assert!(unwrap_key_local(&kek, &aad, &wrapped[..59]).is_err());
        let mut tampered = wrapped.clone();
        tampered[20] ^= 1;
        assert!(unwrap_key_local(&kek, &aad, &tampered).is_err());
    }

    /// The Drive blob API and this module are one codec: the same context, key and salt
    /// give the same bytes as the independent vectors, and each opens what the other seals.
    #[test]
    fn the_drive_blob_api_produces_and_opens_the_same_envelopes() {
        use crate::blob::{
            inspect_standard_envelope_header, mks1_exact_wire_len, open_standard_envelope,
            seal_standard_envelope, BlobEnvelopeContext, Mks1StreamOpener, Mks1StreamSealer,
        };
        use crate::SecretBytes;
        use maktab_protocol::drive::{BlobPurpose, DekId, ObjectId as DriveObjectId};

        let blob_context = BlobEnvelopeContext {
            region: HomeRegion::MeKsa,
            tenant_id: TenantId(id(0x10)),
            workspace_id: WorkspaceId(id(0x20)),
            object_id: DriveObjectId(id(0x30)),
            object_version: 3,
            purpose: BlobPurpose::Original,
            schema_ver: u64::from(STANDARD_SCHEMA_VER),
            dek_id: DekId(id(0x40)),
        };
        let key = SecretBytes::from_slice(&dek());
        let two =
            seal_standard_envelope(&key, salt(), &blob_context, GOLDEN_PLAINTEXT, 16).unwrap();
        assert_eq!(two, unhex(GOLDEN_TWO_CHUNKS));
        let empty = seal_standard_envelope(&key, salt(), &blob_context, b"", 16).unwrap();
        assert_eq!(empty, unhex(GOLDEN_EMPTY));
        // Sealed by the blob API, opened here.
        assert_eq!(
            open(&context(), &dek(), &two).unwrap().as_slice(),
            GOLDEN_PLAINTEXT
        );
        // Sealed here, opened by the blob API.
        let sealed = seal_chunked(&context(), &dek(), &salt(), GOLDEN_PLAINTEXT, 7).unwrap();
        assert_eq!(
            open_standard_envelope(&key, &blob_context, Some(salt()), &sealed)
                .unwrap()
                .expose(),
            GOLDEN_PLAINTEXT
        );
        // The streaming sealer and opener of the gateway are the same codec again: the
        // golden vectors come out of the stream, and the stream opens them.
        for (plaintext, golden) in [
            (GOLDEN_PLAINTEXT, GOLDEN_TWO_CHUNKS),
            (b"".as_slice(), GOLDEN_EMPTY),
        ] {
            let mut sealer =
                Mks1StreamSealer::new(&key, salt(), &blob_context, plaintext.len() as u64, 16)
                    .unwrap();
            let mut streamed = sealer.take_header_bytes().unwrap();
            if plaintext.is_empty() {
                streamed.extend_from_slice(&sealer.seal_next_chunk(b"").unwrap());
            }
            for chunk in plaintext.chunks(16) {
                streamed.extend_from_slice(&sealer.seal_next_chunk(chunk).unwrap());
            }
            sealer.finish().unwrap();
            assert_eq!(streamed, unhex(golden));
            assert_eq!(
                mks1_exact_wire_len(&blob_context, plaintext.len() as u64, 16).unwrap(),
                streamed.len() as u64
            );

            let mut opener = Mks1StreamOpener::new(&key, blob_context, Some(salt())).unwrap();
            let mut opened = Vec::new();
            for piece in unhex(golden).chunks(5) {
                opener
                    .push::<()>(piece, |chunk| {
                        opened.extend_from_slice(chunk);
                        Ok(())
                    })
                    .unwrap()
                    .unwrap();
            }
            assert_eq!(opener.finish().unwrap().total_len, plaintext.len() as u64);
            assert_eq!(opened, plaintext);
        }
        // A stream for another object refuses the header before any key is used.
        let mut other = blob_context;
        other.object_version = 4;
        let mut wrong = Mks1StreamOpener::new(&key, other, Some(salt())).unwrap();
        assert!(wrong
            .push::<()>(&unhex(GOLDEN_TWO_CHUNKS), |_| Ok(()))
            .is_err());

        let summary =
            inspect_standard_envelope_header(&blob_context, Some(salt()), &sealed).unwrap();
        assert_eq!((summary.chunk_count, summary.total_len), (4, 24));
        // Every purpose code means the same in both APIs.
        for purpose in Purpose::ALL {
            let blob_purpose = BlobPurpose::from_u16(u16::from(purpose.code())).unwrap();
            let mut ours = context();
            ours.scope.purpose = purpose;
            let theirs = BlobEnvelopeContext {
                purpose: blob_purpose,
                ..blob_context
            };
            let sealed = seal(&ours, &dek(), &salt(), b"x").unwrap();
            assert_eq!(
                seal_standard_envelope(&key, salt(), &theirs, b"x", MAX_CHUNK_BYTES).unwrap(),
                sealed
            );
        }
        // The blob API also pins the reserved salt.
        let mut wrong_salt = salt();
        wrong_salt[0] ^= 1;
        assert!(open_standard_envelope(&key, &blob_context, Some(wrong_salt), &sealed).is_err());
    }
}
