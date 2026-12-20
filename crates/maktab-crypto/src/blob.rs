//! Workspace-private blob HMACs, Epic 4 §4A MKS1 chunked AES-256-GCM envelopes,
//! RFC 5869 HKDF-SHA256, canonical RFC 8949 CBOR and KMS DEK wrapping (S06-01).
//!
//! Two workspace-private MAC keys ensure deduplication survives randomized encryption
//! without creating any cross-workspace equality oracle:
//! - `blob_id = HMAC-SHA-256(K_dedup[workspace, purpose], SHA-256(bytes))`
//! - `storage_mac = HMAC-SHA-256(workspace_address_key, SHA-256(sealed_bytes))`

use crate::{sha256, CryptoError, Mac32, SecretBytes, SecureRandom};
use aes_gcm::aead::{Aead, Payload};
use aes_gcm::{Aes256Gcm, KeyInit};
use core::fmt;
use hmac::{Hmac, Mac};
use maktab_protocol::drive::{BlobId, BlobPurpose, DekId, EventId, ObjectId, StorageMac};
use maktab_protocol::{HomeRegion, TenantId, WorkspaceId};
use sha2::Sha256;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

type HmacSha256 = Hmac<Sha256>;

/// MKS1 Standard envelope magic string.
pub const MKS1_MAGIC: &str = "MKS1";
/// Current MKS1 envelope schema version.
pub const MKS1_SCHEMA_VER: u64 = 1;
/// Default regional root-key version bound into workspace HKDF info.
pub const DEFAULT_ROOT_KEY_VERSION: u32 = 1;
/// Maximum plaintext bytes per AES-256-GCM chunk (4 MiB).
pub const MKS1_MAX_CHUNK_BYTES: usize = 4 * 1024 * 1024;
/// Maximum chunks in a single MKS1 write (including 1 chunk for empty data).
pub const MKS1_MAX_CHUNKS: u64 = 16_384;
/// Per-write HKDF salt length in bytes.
pub const MKS1_SALT_LEN: usize = 32;
/// AES-256-GCM authentication tag length in bytes.
pub const MKS1_TAG_LEN: usize = 16;
/// AES-256 key length in bytes.
pub const DEK_LEN: usize = 32;
const NONCE_LEN: usize = 12;
const MAX_CBOR_DEPTH: usize = 8;

fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut mac =
        <HmacSha256 as Mac>::new_from_slice(key).expect("HMAC-SHA256 accepts keys of any length");
    mac.update(data);
    mac.finalize().into_bytes().into()
}

/// RFC 5869 HKDF-Extract with SHA-256.
///
/// An empty salt pads to a full zero block in HMAC-SHA256, which is identical to RFC 5869's
/// `HashLen`-zero default salt.
pub fn hkdf_extract(salt: &[u8], ikm: &[u8]) -> [u8; 32] {
    hmac_sha256(salt, ikm)
}

/// RFC 5869 HKDF-Expand with SHA-256.
pub fn hkdf_expand(prk: &[u8; 32], info: &[u8], out: &mut [u8]) -> Result<(), CryptoError> {
    if out.len() > 255 * 32 {
        return Err(CryptoError::InvalidKey);
    }
    if out.is_empty() {
        return Ok(());
    }
    let mut prev: Option<Zeroizing<[u8; 32]>> = None;
    let mut counter: u8 = 1;
    let mut offset = 0usize;
    while offset < out.len() {
        let mut mac =
            <HmacSha256 as Mac>::new_from_slice(prk).expect("HMAC-SHA256 accepts 32-byte PRK");
        if let Some(p) = prev.as_deref() {
            mac.update(p);
        }
        mac.update(info);
        mac.update(&[counter]);
        let block = Zeroizing::new(<[u8; 32]>::from(mac.finalize().into_bytes()));
        let take = (out.len() - offset).min(32);
        out[offset..offset + take].copy_from_slice(&block[..take]);
        if let Some(mut old) = prev.replace(block) {
            old.zeroize();
        }
        offset += take;
        counter = counter.wrapping_add(1);
    }
    if let Some(mut last) = prev.take() {
        last.zeroize();
    }
    Ok(())
}

/// Derive a 32-byte key with RFC 5869 HKDF-SHA256, zeroizing the intermediate PRK.
pub fn hkdf_sha256_32(salt: &[u8], ikm: &[u8], info: &[u8]) -> [u8; 32] {
    let mut prk = Zeroizing::new(hkdf_extract(salt, ikm));
    let mut mac = <HmacSha256 as Mac>::new_from_slice(prk.as_slice())
        .expect("HMAC-SHA256 accepts 32-byte PRK");
    mac.update(info);
    mac.update(&[1u8]);
    let okm: [u8; 32] = mac.finalize().into_bytes().into();
    prk.zeroize();
    okm
}

/// Canonical subset of RFC 8949 CBOR used for MKS1 headers, AAD, key info and KMS contexts.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CborVal {
    Uint(u64),
    Bytes(Vec<u8>),
    Text(String),
    Array(Vec<CborVal>),
}

impl CborVal {
    /// Encode in RFC 8949 §4.2 deterministic canonical form.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        self.encode_into(&mut out);
        out
    }

    fn encode_into(&self, out: &mut Vec<u8>) {
        match self {
            Self::Uint(n) => encode_head(0, *n, out),
            Self::Bytes(b) => {
                encode_head(2, b.len() as u64, out);
                out.extend_from_slice(b);
            }
            Self::Text(s) => {
                encode_head(3, s.len() as u64, out);
                out.extend_from_slice(s.as_bytes());
            }
            Self::Array(items) => {
                encode_head(4, items.len() as u64, out);
                for item in items {
                    item.encode_into(out);
                }
            }
        }
    }

    /// Decode one canonical CBOR item and return any remaining bytes.
    /// Rejects indefinite lengths, non-minimal integers, unsupported types and deep nesting.
    pub fn decode_next(input: &[u8]) -> Result<(Self, &[u8]), CryptoError> {
        decode_item(input, 0)
    }

    /// Decode an entire byte slice as one canonical CBOR item with zero trailing bytes.
    pub fn decode_exact(input: &[u8]) -> Result<Self, CryptoError> {
        let (val, rest) = Self::decode_next(input)?;
        if !rest.is_empty() {
            return Err(CryptoError::Encoding);
        }
        Ok(val)
    }
}

fn encode_head(major: u8, value: u64, out: &mut Vec<u8>) {
    let prefix = major << 5;
    if value < 24 {
        out.push(prefix | (value as u8));
    } else if value <= u8::MAX as u64 {
        out.push(prefix | 24);
        out.push(value as u8);
    } else if value <= u16::MAX as u64 {
        out.push(prefix | 25);
        out.extend_from_slice(&(value as u16).to_be_bytes());
    } else if value <= u32::MAX as u64 {
        out.push(prefix | 26);
        out.extend_from_slice(&(value as u32).to_be_bytes());
    } else {
        out.push(prefix | 27);
        out.extend_from_slice(&value.to_be_bytes());
    }
}

fn decode_head(input: &[u8]) -> Result<(u8, u64, &[u8]), CryptoError> {
    let (&initial, rest) = input.split_first().ok_or(CryptoError::Encoding)?;
    let major = initial >> 5;
    let ai = initial & 0x1f;
    match ai {
        0..=23 => Ok((major, u64::from(ai), rest)),
        24 => {
            let (&b, tail) = rest.split_first().ok_or(CryptoError::Encoding)?;
            if b < 24 {
                return Err(CryptoError::Encoding);
            }
            Ok((major, u64::from(b), tail))
        }
        25 => {
            if rest.len() < 2 {
                return Err(CryptoError::Encoding);
            }
            let val = u16::from_be_bytes([rest[0], rest[1]]);
            if val <= u8::MAX as u16 {
                return Err(CryptoError::Encoding);
            }
            Ok((major, u64::from(val), &rest[2..]))
        }
        26 => {
            if rest.len() < 4 {
                return Err(CryptoError::Encoding);
            }
            let val = u32::from_be_bytes([rest[0], rest[1], rest[2], rest[3]]);
            if val <= u16::MAX as u32 {
                return Err(CryptoError::Encoding);
            }
            Ok((major, u64::from(val), &rest[4..]))
        }
        27 => {
            if rest.len() < 8 {
                return Err(CryptoError::Encoding);
            }
            let val = u64::from_be_bytes([
                rest[0], rest[1], rest[2], rest[3], rest[4], rest[5], rest[6], rest[7],
            ]);
            if val <= u32::MAX as u64 {
                return Err(CryptoError::Encoding);
            }
            Ok((major, val, &rest[8..]))
        }
        _ => Err(CryptoError::Encoding),
    }
}

fn decode_item(input: &[u8], depth: usize) -> Result<(CborVal, &[u8]), CryptoError> {
    if depth > MAX_CBOR_DEPTH {
        return Err(CryptoError::Encoding);
    }
    let (major, len_or_val, rest) = decode_head(input)?;
    match major {
        0 => Ok((CborVal::Uint(len_or_val), rest)),
        2 => {
            let len = usize::try_from(len_or_val).map_err(|_| CryptoError::Encoding)?;
            if len > rest.len() {
                return Err(CryptoError::Encoding);
            }
            let (bytes, tail) = rest.split_at(len);
            Ok((CborVal::Bytes(bytes.to_vec()), tail))
        }
        3 => {
            let len = usize::try_from(len_or_val).map_err(|_| CryptoError::Encoding)?;
            if len > rest.len() {
                return Err(CryptoError::Encoding);
            }
            let (bytes, tail) = rest.split_at(len);
            let text = core::str::from_utf8(bytes)
                .map_err(|_| CryptoError::Encoding)?
                .to_owned();
            Ok((CborVal::Text(text), tail))
        }
        4 => {
            let count = usize::try_from(len_or_val).map_err(|_| CryptoError::Encoding)?;
            // Every CBOR element consumes at least 1 byte, preventing allocation DoS.
            if count > rest.len() {
                return Err(CryptoError::Encoding);
            }
            let mut items = Vec::with_capacity(count);
            let mut cursor = rest;
            for _ in 0..count {
                let (item, next) = decode_item(cursor, depth + 1)?;
                items.push(item);
                cursor = next;
            }
            Ok((CborVal::Array(items), cursor))
        }
        _ => Err(CryptoError::Encoding),
    }
}

/// Separate workspace-private keys for deduplication, physical storage addressing,
/// idempotency request MACs and regional outbox payload encryption.
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct WorkspaceBlobKeys {
    #[zeroize(skip)]
    region: HomeRegion,
    #[zeroize(skip)]
    tenant_id: TenantId,
    #[zeroize(skip)]
    workspace_id: WorkspaceId,
    #[zeroize(skip)]
    root_key_version: u32,
    dedup_root: [u8; 32],
    address_key: [u8; 32],
    request_mac_key: [u8; 32],
    outbox_key: [u8; 32],
}

impl WorkspaceBlobKeys {
    /// Derive independent workspace-scoped keys from a regional root secret (>=32 bytes)
    /// using [`DEFAULT_ROOT_KEY_VERSION`].
    pub fn derive_from_regional_root(
        region: HomeRegion,
        tenant_id: TenantId,
        workspace_id: WorkspaceId,
        regional_root: &SecretBytes,
    ) -> Result<Self, CryptoError> {
        Self::derive_from_regional_root_versioned(
            region,
            tenant_id,
            workspace_id,
            DEFAULT_ROOT_KEY_VERSION,
            regional_root,
        )
    }

    /// Derive independent workspace-scoped keys from a versioned regional root secret (>=32 bytes).
    /// Binding `root_key_version` (>= 1) into the HKDF info domain-separates root-secret rotations.
    pub fn derive_from_regional_root_versioned(
        region: HomeRegion,
        tenant_id: TenantId,
        workspace_id: WorkspaceId,
        root_key_version: u32,
        regional_root: &SecretBytes,
    ) -> Result<Self, CryptoError> {
        if root_key_version == 0 || regional_root.len() < crate::secret::MIN_ROOT_SECRET_BYTES {
            return Err(CryptoError::InvalidKey);
        }
        let salt = CborVal::Array(vec![
            CborVal::Text(region.as_str().to_owned()),
            CborVal::Bytes(tenant_id.0.as_bytes().to_vec()),
            CborVal::Bytes(workspace_id.0.as_bytes().to_vec()),
        ])
        .encode();
        let derive = |domain: &str| {
            let info = CborVal::Array(vec![
                CborVal::Text(domain.to_owned()),
                CborVal::Uint(u64::from(root_key_version)),
                CborVal::Text(region.as_str().to_owned()),
                CborVal::Bytes(tenant_id.0.as_bytes().to_vec()),
                CborVal::Bytes(workspace_id.0.as_bytes().to_vec()),
            ])
            .encode();
            hkdf_sha256_32(&salt, regional_root.expose(), &info)
        };
        Ok(Self {
            region,
            tenant_id,
            workspace_id,
            root_key_version,
            dedup_root: derive("maktab.drive.workspace_dedup_root.v1"),
            address_key: derive("maktab.drive.workspace_address_key.v1"),
            request_mac_key: derive("maktab.drive.workspace_request_mac.v1"),
            outbox_key: derive("maktab.drive.workspace_outbox_key.v1"),
        })
    }

    pub fn root_key_version(&self) -> u32 {
        self.root_key_version
    }

    pub fn region(&self) -> HomeRegion {
        self.region
    }

    pub fn tenant_id(&self) -> TenantId {
        self.tenant_id
    }

    pub fn workspace_id(&self) -> WorkspaceId {
        self.workspace_id
    }

    /// Derive purpose-separated deduplication key `K_dedup[workspace, purpose]`.
    fn dedup_key(&self, purpose: BlobPurpose) -> [u8; 32] {
        let salt = CborVal::Array(vec![
            CborVal::Bytes(self.tenant_id.0.as_bytes().to_vec()),
            CborVal::Bytes(self.workspace_id.0.as_bytes().to_vec()),
        ])
        .encode();
        let info = CborVal::Array(vec![
            CborVal::Text(String::from("maktab.drive.dedup.v1")),
            CborVal::Text(self.region.as_str().to_owned()),
            CborVal::Uint(u64::from(purpose.code())),
        ])
        .encode();
        hkdf_sha256_32(&salt, &self.dedup_root, &info)
    }

    /// `blob_id = HMAC-SHA-256(K_dedup[workspace, purpose], SHA-256(bytes))`.
    ///
    /// Pass exact content bytes for Standard blobs or exact client ciphertext for Vault blobs.
    pub fn compute_blob_id(&self, purpose: BlobPurpose, bytes: &[u8]) -> BlobId {
        let mut key = self.dedup_key(purpose);
        let digest = sha256(bytes);
        let mac = hmac_sha256(&key, &digest);
        key.zeroize();
        BlobId::from_bytes(mac)
    }

    /// `storage_mac = HMAC-SHA-256(workspace_address_key, SHA-256(sealed_bytes))`.
    pub fn compute_storage_mac(&self, sealed_bytes: &[u8]) -> StorageMac {
        let digest = sha256(sealed_bytes);
        StorageMac::from_bytes(hmac_sha256(&self.address_key, &digest))
    }

    /// Private regional object-storage key under the workspace prefix.
    /// Never expose this path or any raw storage URL to clients.
    pub fn storage_object_key(&self, storage_mac: &StorageMac) -> String {
        format!(
            "workspaces/{}/blobs/{}",
            self.workspace_id.0,
            storage_mac.to_hex()
        )
    }

    /// Keyed canonical request MAC for mutation idempotency and outbox deduplication.
    pub fn compute_request_mac(&self, domain: &str, parts: &[&[u8]]) -> Mac32 {
        let mut mac = <HmacSha256 as Mac>::new_from_slice(&self.request_mac_key)
            .expect("HMAC-SHA256 accepts 32-byte key");
        update_len_prefixed(&mut mac, domain.as_bytes());
        update_len_prefixed(&mut mac, self.region.as_str().as_bytes());
        update_len_prefixed(&mut mac, self.tenant_id.0.as_bytes());
        update_len_prefixed(&mut mac, self.workspace_id.0.as_bytes());
        for part in parts {
            update_len_prefixed(&mut mac, part);
        }
        Mac32::from_bytes(mac.finalize().into_bytes().into())
    }

    /// Encrypt an outbox payload with AES-256-GCM bound to region, tenant, workspace,
    /// topic and event ID.
    pub fn seal_outbox_payload(
        &self,
        rng: &dyn SecureRandom,
        topic: &str,
        event_id: EventId,
        plaintext: &[u8],
    ) -> Result<Vec<u8>, CryptoError> {
        let cipher = <Aes256Gcm as KeyInit>::new_from_slice(&self.outbox_key)
            .map_err(|_| CryptoError::InvalidKey)?;
        let nonce_bytes: [u8; NONCE_LEN] = crate::random_array(rng)?;
        let aad = outbox_aad(
            self.region,
            self.tenant_id,
            self.workspace_id,
            topic,
            event_id,
        );
        let ct = cipher
            .encrypt(
                &nonce_bytes.into(),
                Payload {
                    msg: plaintext,
                    aad: &aad,
                },
            )
            .map_err(|_| CryptoError::Seal)?;
        let mut out = Vec::with_capacity(1 + NONCE_LEN + ct.len());
        out.push(1);
        out.extend_from_slice(&nonce_bytes);
        out.extend_from_slice(&ct);
        Ok(out)
    }

    /// Decrypt and authenticate a regional outbox payload.
    pub fn open_outbox_payload(
        &self,
        topic: &str,
        event_id: EventId,
        sealed: &[u8],
    ) -> Result<SecretBytes, CryptoError> {
        let cipher = <Aes256Gcm as KeyInit>::new_from_slice(&self.outbox_key)
            .map_err(|_| CryptoError::InvalidKey)?;
        let (ver, rest) = sealed.split_first().ok_or(CryptoError::Open)?;
        if *ver != 1 || rest.len() < NONCE_LEN + MKS1_TAG_LEN {
            return Err(CryptoError::Open);
        }
        let (nonce_slice, ct) = rest.split_at(NONCE_LEN);
        let nonce_bytes =
            <[u8; NONCE_LEN]>::try_from(nonce_slice).map_err(|_| CryptoError::Open)?;
        let aad = outbox_aad(
            self.region,
            self.tenant_id,
            self.workspace_id,
            topic,
            event_id,
        );
        cipher
            .decrypt(&nonce_bytes.into(), Payload { msg: ct, aad: &aad })
            .map(SecretBytes::new)
            .map_err(|_| CryptoError::Open)
    }
}

impl fmt::Debug for WorkspaceBlobKeys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WorkspaceBlobKeys")
            .field("region", &self.region)
            .field("tenant_id", &self.tenant_id)
            .field("workspace_id", &self.workspace_id)
            .finish_non_exhaustive()
    }
}

fn update_len_prefixed(mac: &mut HmacSha256, part: &[u8]) {
    mac.update(&(part.len() as u64).to_be_bytes());
    mac.update(part);
}

fn outbox_aad(
    region: HomeRegion,
    tenant_id: TenantId,
    workspace_id: WorkspaceId,
    topic: &str,
    event_id: EventId,
) -> Vec<u8> {
    CborVal::Array(vec![
        CborVal::Text(String::from("maktab.drive.outbox.v1")),
        CborVal::Text(region.as_str().to_owned()),
        CborVal::Bytes(tenant_id.0.as_bytes().to_vec()),
        CborVal::Bytes(workspace_id.0.as_bytes().to_vec()),
        CborVal::Text(topic.to_owned()),
        CborVal::Bytes(event_id.0.as_bytes().to_vec()),
    ])
    .encode()
}

/// Authenticated context for wrapping/unwrapping a workspace DEK via regional KMS.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DekContext {
    pub region: HomeRegion,
    pub tenant_id: TenantId,
    pub workspace_id: WorkspaceId,
    pub dek_id: DekId,
    pub key_version: i32,
}

impl DekContext {
    /// Canonical CBOR KMS context `[region, tenant_id, workspace_id, dek_id, generation, "standard"]`.
    pub fn canonical_aad(&self) -> Result<Vec<u8>, CryptoError> {
        let generation = u64::try_from(self.key_version).map_err(|_| CryptoError::InvalidKey)?;
        Ok(CborVal::Array(vec![
            CborVal::Text(self.region.as_str().to_owned()),
            CborVal::Bytes(self.tenant_id.0.as_bytes().to_vec()),
            CborVal::Bytes(self.workspace_id.0.as_bytes().to_vec()),
            CborVal::Bytes(self.dek_id.0.as_bytes().to_vec()),
            CborVal::Uint(generation),
            CborVal::Text(String::from("standard")),
        ])
        .encode())
    }
}

/// KMS-wrapped workspace DEK stored in regional metadata (never plaintext).
#[derive(Clone, Eq, PartialEq)]
pub struct WrappedDek {
    pub dek_id: DekId,
    pub key_version: i32,
    pub kek_version: u32,
    pub ciphertext: Vec<u8>,
}

impl fmt::Debug for WrappedDek {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WrappedDek")
            .field("dek_id", &self.dek_id)
            .field("key_version", &self.key_version)
            .field("kek_version", &self.kek_version)
            .field("ciphertext_len", &self.ciphertext.len())
            .finish()
    }
}

/// Regional KMS key broker abstraction. Production adapters talk to KSA/EU/US regional KMS;
/// KEKs never leave the region.
pub trait KmsKeyBroker: Send + Sync {
    fn region(&self) -> HomeRegion;
    fn wrap_dek(&self, ctx: &DekContext, dek: &SecretBytes) -> Result<WrappedDek, CryptoError>;
    fn unwrap_dek(
        &self,
        ctx: &DekContext,
        wrapped: &WrappedDek,
    ) -> Result<SecretBytes, CryptoError>;
    fn rewrap_dek(&self, ctx: &DekContext, wrapped: &WrappedDek)
        -> Result<WrappedDek, CryptoError>;
}

struct KekState {
    active_version: u32,
    keks: BTreeMap<u32, SecretBytes>,
    disabled_workspaces: BTreeSet<(TenantId, WorkspaceId)>,
}

/// Thread-safe in-memory KMS broker for unit and PostgreSQL integration tests.
/// Supports KEK rotation (rewrap) and workspace key disabling.
pub struct InMemoryKmsBroker {
    region: HomeRegion,
    state: Mutex<KekState>,
    rng: Box<dyn SecureRandom>,
}

impl InMemoryKmsBroker {
    pub fn new(
        region: HomeRegion,
        initial_kek: SecretBytes,
        rng: Box<dyn SecureRandom>,
    ) -> Result<Self, CryptoError> {
        if initial_kek.len() != DEK_LEN {
            return Err(CryptoError::InvalidKey);
        }
        let mut keks = BTreeMap::new();
        keks.insert(1, initial_kek);
        Ok(Self {
            region,
            state: Mutex::new(KekState {
                active_version: 1,
                keks,
                disabled_workspaces: BTreeSet::new(),
            }),
            rng,
        })
    }

    /// Install a new active regional KEK version for rotation. Previous versions remain
    /// readable for unwrapping and rewrapping until retired.
    pub fn rotate_kek(&self, new_kek: SecretBytes) -> Result<u32, CryptoError> {
        if new_kek.len() != DEK_LEN {
            return Err(CryptoError::InvalidKey);
        }
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let next = state
            .active_version
            .checked_add(1)
            .ok_or(CryptoError::InvalidKey)?;
        state.keks.insert(next, new_kek);
        state.active_version = next;
        Ok(next)
    }

    /// Disable key operations for a workspace immediately.
    pub fn disable_workspace(&self, tenant_id: TenantId, workspace_id: WorkspaceId) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.disabled_workspaces.insert((tenant_id, workspace_id));
    }

    fn seal_with_kek(
        &self,
        kek: &SecretBytes,
        aad: &[u8],
        dek: &SecretBytes,
    ) -> Result<Vec<u8>, CryptoError> {
        if dek.len() != DEK_LEN {
            return Err(CryptoError::InvalidKey);
        }
        let cipher = <Aes256Gcm as KeyInit>::new_from_slice(kek.expose())
            .map_err(|_| CryptoError::InvalidKey)?;
        let nonce_bytes: [u8; NONCE_LEN] = crate::random_array(self.rng.as_ref())?;
        let ct = cipher
            .encrypt(
                &nonce_bytes.into(),
                Payload {
                    msg: dek.expose(),
                    aad,
                },
            )
            .map_err(|_| CryptoError::Seal)?;
        let mut out = Vec::with_capacity(NONCE_LEN + ct.len());
        out.extend_from_slice(&nonce_bytes);
        out.extend_from_slice(&ct);
        Ok(out)
    }

    fn open_with_kek(
        kek: &SecretBytes,
        aad: &[u8],
        ciphertext: &[u8],
    ) -> Result<SecretBytes, CryptoError> {
        if ciphertext.len() < NONCE_LEN + MKS1_TAG_LEN {
            return Err(CryptoError::Open);
        }
        let cipher = <Aes256Gcm as KeyInit>::new_from_slice(kek.expose())
            .map_err(|_| CryptoError::InvalidKey)?;
        let (nonce_slice, ct) = ciphertext.split_at(NONCE_LEN);
        let nonce_bytes =
            <[u8; NONCE_LEN]>::try_from(nonce_slice).map_err(|_| CryptoError::Open)?;
        let dek = cipher
            .decrypt(&nonce_bytes.into(), Payload { msg: ct, aad })
            .map_err(|_| CryptoError::Open)?;
        if dek.len() != DEK_LEN {
            return Err(CryptoError::Open);
        }
        Ok(SecretBytes::new(dek))
    }
}

impl KmsKeyBroker for InMemoryKmsBroker {
    fn region(&self) -> HomeRegion {
        self.region
    }

    fn wrap_dek(&self, ctx: &DekContext, dek: &SecretBytes) -> Result<WrappedDek, CryptoError> {
        if ctx.region != self.region {
            return Err(CryptoError::InvalidKey);
        }
        let aad = ctx.canonical_aad()?;
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state
            .disabled_workspaces
            .contains(&(ctx.tenant_id, ctx.workspace_id))
        {
            return Err(CryptoError::InvalidKey);
        }
        let kek_version = state.active_version;
        let kek = state
            .keks
            .get(&kek_version)
            .ok_or(CryptoError::InvalidKey)?;
        let ciphertext = self.seal_with_kek(kek, &aad, dek)?;
        Ok(WrappedDek {
            dek_id: ctx.dek_id,
            key_version: ctx.key_version,
            kek_version,
            ciphertext,
        })
    }

    fn unwrap_dek(
        &self,
        ctx: &DekContext,
        wrapped: &WrappedDek,
    ) -> Result<SecretBytes, CryptoError> {
        if ctx.region != self.region
            || wrapped.dek_id != ctx.dek_id
            || wrapped.key_version != ctx.key_version
        {
            return Err(CryptoError::Open);
        }
        let aad = ctx.canonical_aad()?;
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state
            .disabled_workspaces
            .contains(&(ctx.tenant_id, ctx.workspace_id))
        {
            return Err(CryptoError::Open);
        }
        let kek = state
            .keks
            .get(&wrapped.kek_version)
            .ok_or(CryptoError::Open)?;
        Self::open_with_kek(kek, &aad, &wrapped.ciphertext)
    }

    fn rewrap_dek(
        &self,
        ctx: &DekContext,
        wrapped: &WrappedDek,
    ) -> Result<WrappedDek, CryptoError> {
        let dek = self.unwrap_dek(ctx, wrapped)?;
        self.wrap_dek(ctx, &dek)
    }
}

/// Authenticated metadata bound into an Epic 4 §4A `MKS1` envelope header `H`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BlobEnvelopeContext {
    pub region: HomeRegion,
    pub tenant_id: TenantId,
    pub workspace_id: WorkspaceId,
    pub object_id: ObjectId,
    pub object_version: u64,
    pub purpose: BlobPurpose,
    pub schema_ver: u64,
    pub dek_id: DekId,
}

impl BlobEnvelopeContext {
    /// Canonical CBOR value `A = [tenant_id, workspace_id, object_id, version, purpose, schema_ver]`.
    pub fn canonical_a(&self) -> CborVal {
        CborVal::Array(vec![
            CborVal::Bytes(self.tenant_id.0.as_bytes().to_vec()),
            CborVal::Bytes(self.workspace_id.0.as_bytes().to_vec()),
            CborVal::Bytes(self.object_id.0.as_bytes().to_vec()),
            CborVal::Uint(self.object_version),
            CborVal::Uint(u64::from(self.purpose.code())),
            CborVal::Uint(self.schema_ver),
        ])
    }

    /// Per-write AES-256 key derived via HKDF-SHA256 with `CBOR(["maktab.standard.key.v1", region, dek_id, A])`.
    fn derive_write_key(
        &self,
        dek: &SecretBytes,
        salt: &[u8; MKS1_SALT_LEN],
    ) -> Result<[u8; 32], CryptoError> {
        if dek.len() != DEK_LEN {
            return Err(CryptoError::InvalidKey);
        }
        let info = CborVal::Array(vec![
            CborVal::Text(String::from("maktab.standard.key.v1")),
            CborVal::Text(self.region.as_str().to_owned()),
            CborVal::Bytes(self.dek_id.0.as_bytes().to_vec()),
            self.canonical_a(),
        ])
        .encode();
        Ok(hkdf_sha256_32(salt, dek.expose(), &info))
    }

    fn header_val(&self, salt: &[u8; MKS1_SALT_LEN], count: u64, total_len: u64) -> CborVal {
        CborVal::Array(vec![
            CborVal::Text(String::from(MKS1_MAGIC)),
            CborVal::Text(self.region.as_str().to_owned()),
            CborVal::Bytes(self.dek_id.0.as_bytes().to_vec()),
            CborVal::Bytes(salt.to_vec()),
            self.canonical_a(),
            CborVal::Uint(count),
            CborVal::Uint(total_len),
        ])
    }
}

/// Parsed public dimensions from an `MKS1` wire header.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Mks1HeaderSummary {
    pub chunk_count: u64,
    pub total_len: u64,
    pub salt: [u8; MKS1_SALT_LEN],
}

fn chunk_nonce(index: u64) -> [u8; NONCE_LEN] {
    let full = u128::from(index).to_be_bytes();
    core::array::from_fn(|i| full[i + 4])
}

fn chunk_aad(header: &CborVal, index: u64) -> Vec<u8> {
    CborVal::Array(vec![header.clone(), CborVal::Uint(index)]).encode()
}

/// Seal plaintext (or opaque Vault ciphertext) into an Epic 4 §4A `MKS1` chunked envelope.
///
/// Uses `chunk_size <= 4 MiB`, at most 16,384 chunks (including 1 chunk for empty data),
/// per-write HKDF-SHA256 key, index nonces `0x00000000 || u64be(index)`, and AAD `CBOR([H, index])`.
pub fn seal_standard_envelope(
    dek: &SecretBytes,
    salt: [u8; MKS1_SALT_LEN],
    ctx: &BlobEnvelopeContext,
    plaintext: &[u8],
    chunk_size: usize,
) -> Result<Vec<u8>, CryptoError> {
    if chunk_size == 0 || chunk_size > MKS1_MAX_CHUNK_BYTES {
        return Err(CryptoError::Seal);
    }
    let count = if plaintext.is_empty() {
        1u64
    } else {
        let chunks = plaintext.len().div_ceil(chunk_size) as u64;
        if chunks > MKS1_MAX_CHUNKS {
            return Err(CryptoError::Seal);
        }
        chunks
    };
    let total_len = plaintext.len() as u64;
    let mut write_key = ctx.derive_write_key(dek, &salt)?;
    let cipher =
        <Aes256Gcm as KeyInit>::new_from_slice(&write_key).map_err(|_| CryptoError::InvalidKey)?;
    write_key.zeroize();

    let header = ctx.header_val(&salt, count, total_len);
    let mut out = header.encode();

    for index in 0..count {
        let start = (index as usize).saturating_mul(chunk_size);
        let end = start.saturating_add(chunk_size).min(plaintext.len());
        let slice = &plaintext[start..end];
        let nonce = chunk_nonce(index);
        let aad = chunk_aad(&header, index);
        let encrypted = cipher
            .encrypt(
                &nonce.into(),
                Payload {
                    msg: slice,
                    aad: &aad,
                },
            )
            .map_err(|_| CryptoError::Seal)?;
        if encrypted.len() < MKS1_TAG_LEN {
            return Err(CryptoError::Seal);
        }
        let split = encrypted.len() - MKS1_TAG_LEN;
        let (ct, tag) = encrypted.split_at(split);
        let record = CborVal::Array(vec![
            CborVal::Uint(index),
            CborVal::Bytes(ct.to_vec()),
            CborVal::Bytes(tag.to_vec()),
        ]);
        record.encode_into(&mut out);
    }
    Ok(out)
}

/// Inspect and validate the wire header of an `MKS1` envelope against the expected
/// database-derived context. Does not decrypt chunks; call [`open_standard_envelope`]
/// to authenticate all chunk tags.
pub fn inspect_standard_envelope_header(
    expected_ctx: &BlobEnvelopeContext,
    expected_salt: Option<[u8; MKS1_SALT_LEN]>,
    sealed: &[u8],
) -> Result<(Mks1HeaderSummary, CborVal, usize), CryptoError> {
    let (header_val, rest) = CborVal::decode_next(sealed)?;
    let header_len = sealed.len() - rest.len();
    let CborVal::Array(ref items) = header_val else {
        return Err(CryptoError::Open);
    };
    if items.len() != 7 {
        return Err(CryptoError::Open);
    }
    let CborVal::Text(ref magic) = items[0] else {
        return Err(CryptoError::Open);
    };
    if magic != MKS1_MAGIC {
        return Err(CryptoError::Open);
    }
    let CborVal::Text(ref region_str) = items[1] else {
        return Err(CryptoError::Open);
    };
    if region_str != expected_ctx.region.as_str() {
        return Err(CryptoError::Open);
    }
    let CborVal::Bytes(ref dek_bytes) = items[2] else {
        return Err(CryptoError::Open);
    };
    if dek_bytes.as_slice() != expected_ctx.dek_id.0.as_bytes() {
        return Err(CryptoError::Open);
    }
    let CborVal::Bytes(ref salt_bytes) = items[3] else {
        return Err(CryptoError::Open);
    };
    let salt =
        <[u8; MKS1_SALT_LEN]>::try_from(salt_bytes.as_slice()).map_err(|_| CryptoError::Open)?;
    if let Some(exp) = expected_salt {
        if salt != exp {
            return Err(CryptoError::Open);
        }
    }
    if items[4] != expected_ctx.canonical_a() {
        return Err(CryptoError::Open);
    }
    let CborVal::Uint(chunk_count) = items[5] else {
        return Err(CryptoError::Open);
    };
    let CborVal::Uint(total_len) = items[6] else {
        return Err(CryptoError::Open);
    };
    if chunk_count == 0 || chunk_count > MKS1_MAX_CHUNKS {
        return Err(CryptoError::Open);
    }
    if total_len == 0 && chunk_count != 1 {
        return Err(CryptoError::Open);
    }
    Ok((
        Mks1HeaderSummary {
            chunk_count,
            total_len,
            salt,
        },
        header_val,
        header_len,
    ))
}

/// Open and fully authenticate an `MKS1` envelope against the expected context derived
/// from authorized regional database rows.
///
/// Rejects truncation, extra records, trailing bytes, chunk reordering, tampered tags,
/// mismatched context (`region`, `tenant_id`, `workspace_id`, `object_id`, `object_version`,
/// `purpose`, `schema_ver`, `dek_id`, `salt`), or oversized chunks.
pub fn open_standard_envelope(
    dek: &SecretBytes,
    expected_ctx: &BlobEnvelopeContext,
    expected_salt: Option<[u8; MKS1_SALT_LEN]>,
    sealed: &[u8],
) -> Result<SecretBytes, CryptoError> {
    let (summary, header_val, header_len) =
        inspect_standard_envelope_header(expected_ctx, expected_salt, sealed)?;
    let mut write_key = expected_ctx.derive_write_key(dek, &summary.salt)?;
    let cipher =
        <Aes256Gcm as KeyInit>::new_from_slice(&write_key).map_err(|_| CryptoError::InvalidKey)?;
    write_key.zeroize();

    let total_usize = usize::try_from(summary.total_len).map_err(|_| CryptoError::Open)?;
    let mut plaintext = Vec::with_capacity(total_usize.min(sealed.len()));
    let mut cursor = &sealed[header_len..];

    for expected_index in 0..summary.chunk_count {
        let (record, next) = CborVal::decode_next(cursor).map_err(|_| CryptoError::Open)?;
        cursor = next;
        let CborVal::Array(mut fields) = record else {
            return Err(CryptoError::Open);
        };
        if fields.len() != 3 {
            return Err(CryptoError::Open);
        }
        let CborVal::Bytes(tag) = fields.pop().ok_or(CryptoError::Open)? else {
            return Err(CryptoError::Open);
        };
        let CborVal::Bytes(mut ct) = fields.pop().ok_or(CryptoError::Open)? else {
            return Err(CryptoError::Open);
        };
        let CborVal::Uint(index) = fields.pop().ok_or(CryptoError::Open)? else {
            return Err(CryptoError::Open);
        };
        if index != expected_index || tag.len() != MKS1_TAG_LEN || ct.len() > MKS1_MAX_CHUNK_BYTES {
            return Err(CryptoError::Open);
        }
        if summary.total_len > 0 && ct.is_empty() {
            return Err(CryptoError::Open);
        }
        ct.extend_from_slice(&tag);
        let nonce = chunk_nonce(index);
        let aad = chunk_aad(&header_val, index);
        let decrypted = cipher
            .decrypt(
                &nonce.into(),
                Payload {
                    msg: &ct,
                    aad: &aad,
                },
            )
            .map_err(|_| CryptoError::Open)?;
        plaintext.extend_from_slice(&decrypted);
    }

    if !cursor.is_empty() || plaintext.len() as u64 != summary.total_len {
        plaintext.zeroize();
        return Err(CryptoError::Open);
    }

    Ok(SecretBytes::new(plaintext))
}

fn cbor_complete_len(input: &[u8], depth: usize) -> Result<Option<usize>, CryptoError> {
    if depth > MAX_CBOR_DEPTH {
        return Err(CryptoError::Encoding);
    }
    let Some(&initial) = input.first() else {
        return Ok(None);
    };
    let major = initial >> 5;
    let ai = initial & 0x1f;
    let (head_len, len_or_val) = match ai {
        0..=23 => (1usize, u64::from(ai)),
        24 => {
            if input.len() < 2 {
                return Ok(None);
            }
            let b = input[1];
            if b < 24 {
                return Err(CryptoError::Encoding);
            }
            (2, u64::from(b))
        }
        25 => {
            if input.len() < 3 {
                return Ok(None);
            }
            let v = u16::from_be_bytes([input[1], input[2]]);
            if v <= u8::MAX as u16 {
                return Err(CryptoError::Encoding);
            }
            (3, u64::from(v))
        }
        26 => {
            if input.len() < 5 {
                return Ok(None);
            }
            let v = u32::from_be_bytes([input[1], input[2], input[3], input[4]]);
            if v <= u16::MAX as u32 {
                return Err(CryptoError::Encoding);
            }
            (5, u64::from(v))
        }
        27 => {
            if input.len() < 9 {
                return Ok(None);
            }
            let v = u64::from_be_bytes([
                input[1], input[2], input[3], input[4], input[5], input[6], input[7], input[8],
            ]);
            if v <= u32::MAX as u64 {
                return Err(CryptoError::Encoding);
            }
            (9, v)
        }
        _ => return Err(CryptoError::Encoding),
    };
    match major {
        0 => Ok(Some(head_len)),
        2 | 3 => {
            let body_len = usize::try_from(len_or_val).map_err(|_| CryptoError::Encoding)?;
            let total = head_len
                .checked_add(body_len)
                .ok_or(CryptoError::Encoding)?;
            if input.len() < total {
                Ok(None)
            } else {
                Ok(Some(total))
            }
        }
        4 => {
            let count = usize::try_from(len_or_val).map_err(|_| CryptoError::Encoding)?;
            let mut cursor = head_len;
            for _ in 0..count {
                let Some(item_len) = cbor_complete_len(&input[cursor..], depth + 1)? else {
                    return Ok(None);
                };
                cursor = cursor.checked_add(item_len).ok_or(CryptoError::Encoding)?;
            }
            Ok(Some(cursor))
        }
        _ => Err(CryptoError::Encoding),
    }
}

/// Bounded streaming `MKS1` envelope opener for range-based R2/object-store downloads.
///
/// Authenticates the `MKS1` CBOR header and each `<= 4 MiB` AES-256-GCM chunk record
/// incrementally before releasing plaintext bytes, keeping memory bounded to at most
/// one chunk record plus the current wire slice.
pub struct Mks1StreamOpener {
    dek: SecretBytes,
    expected_ctx: BlobEnvelopeContext,
    expected_salt: Option<[u8; MKS1_SALT_LEN]>,
    header_val: Option<CborVal>,
    summary: Option<Mks1HeaderSummary>,
    cipher: Option<Aes256Gcm>,
    next_index: u64,
    plaintext_written: u64,
    buf: Vec<u8>,
}

impl Mks1StreamOpener {
    pub fn new(
        dek: &SecretBytes,
        expected_ctx: BlobEnvelopeContext,
        expected_salt: Option<[u8; MKS1_SALT_LEN]>,
    ) -> Result<Self, CryptoError> {
        if dek.len() != DEK_LEN {
            return Err(CryptoError::InvalidKey);
        }
        Ok(Self {
            dek: dek.clone(),
            expected_ctx,
            expected_salt,
            header_val: None,
            summary: None,
            cipher: None,
            next_index: 0,
            plaintext_written: 0,
            buf: Vec::new(),
        })
    }

    /// Feed wire bytes from the next sequential range response and emit authenticated
    /// plaintext chunks to `on_plaintext`.
    pub fn push<E>(
        &mut self,
        wire_slice: &[u8],
        mut on_plaintext: impl FnMut(&[u8]) -> Result<(), E>,
    ) -> Result<Result<(), E>, CryptoError> {
        // Bound internal buffer against malformed/huge CBOR items (> 2 * 4 MiB + overhead).
        const MAX_STREAM_BUF: usize = (2 * MKS1_MAX_CHUNK_BYTES) + 65_536;
        if self.buf.len().saturating_add(wire_slice.len()) > MAX_STREAM_BUF {
            return Err(CryptoError::Open);
        }
        self.buf.extend_from_slice(wire_slice);

        if self.header_val.is_none() {
            let Some(hdr_len) = cbor_complete_len(&self.buf, 0)? else {
                return Ok(Ok(()));
            };
            let (summary, header_val, parsed_len) = inspect_standard_envelope_header(
                &self.expected_ctx,
                self.expected_salt,
                &self.buf[..hdr_len],
            )?;
            if parsed_len != hdr_len {
                return Err(CryptoError::Open);
            }
            let mut write_key = self
                .expected_ctx
                .derive_write_key(&self.dek, &summary.salt)?;
            let cipher = <Aes256Gcm as KeyInit>::new_from_slice(&write_key)
                .map_err(|_| CryptoError::InvalidKey)?;
            write_key.zeroize();
            self.header_val = Some(header_val);
            self.summary = Some(summary);
            self.cipher = Some(cipher);
            self.buf.drain(..hdr_len);
        }

        while let Some(rec_len) = cbor_complete_len(&self.buf, 0)? {
            let summary = self.summary.ok_or(CryptoError::Open)?;
            if self.next_index >= summary.chunk_count {
                return Err(CryptoError::Open);
            }
            let record =
                CborVal::decode_exact(&self.buf[..rec_len]).map_err(|_| CryptoError::Open)?;
            self.buf.drain(..rec_len);

            let CborVal::Array(mut fields) = record else {
                return Err(CryptoError::Open);
            };
            if fields.len() != 3 {
                return Err(CryptoError::Open);
            }
            let CborVal::Bytes(tag) = fields.pop().ok_or(CryptoError::Open)? else {
                return Err(CryptoError::Open);
            };
            let CborVal::Bytes(mut ct) = fields.pop().ok_or(CryptoError::Open)? else {
                return Err(CryptoError::Open);
            };
            let CborVal::Uint(index) = fields.pop().ok_or(CryptoError::Open)? else {
                return Err(CryptoError::Open);
            };
            if index != self.next_index
                || tag.len() != MKS1_TAG_LEN
                || ct.len() > MKS1_MAX_CHUNK_BYTES
            {
                return Err(CryptoError::Open);
            }
            if summary.total_len > 0 && ct.is_empty() {
                return Err(CryptoError::Open);
            }
            ct.extend_from_slice(&tag);
            let nonce = chunk_nonce(index);
            let aad = chunk_aad(self.header_val.as_ref().ok_or(CryptoError::Open)?, index);
            let cipher = self.cipher.as_ref().ok_or(CryptoError::Open)?;
            let mut decrypted = cipher
                .decrypt(
                    &nonce.into(),
                    Payload {
                        msg: &ct,
                        aad: &aad,
                    },
                )
                .map_err(|_| CryptoError::Open)?;
            self.next_index += 1;
            self.plaintext_written = self
                .plaintext_written
                .checked_add(decrypted.len() as u64)
                .ok_or(CryptoError::Open)?;
            let cb_res = on_plaintext(&decrypted);
            decrypted.zeroize();
            if let Err(err) = cb_res {
                return Ok(Err(err));
            }
        }
        Ok(Ok(()))
    }

    /// Finalize stream authentication: requires complete header, exact chunk count,
    /// exact total plaintext length, and zero trailing bytes.
    pub fn finish(self) -> Result<Mks1HeaderSummary, CryptoError> {
        let summary = self.summary.ok_or(CryptoError::Open)?;
        if !self.buf.is_empty()
            || self.next_index != summary.chunk_count
            || self.plaintext_written != summary.total_len
        {
            return Err(CryptoError::Open);
        }
        Ok(summary)
    }
}

/// Compute the exact canonical CBOR wire length (bytes) of an `MKS1` envelope for
/// `total_plaintext_len` bytes sealed with `chunk_size` (header + all chunk CBOR headers + tags).
///
/// Runs without allocating the payload so streaming uploaders can reject oversized wire objects
/// before issuing any grant or staging any part.
pub fn mks1_exact_wire_len(
    ctx: &BlobEnvelopeContext,
    total_plaintext_len: u64,
    chunk_size: usize,
) -> Result<u64, CryptoError> {
    fn cbor_uint_len(n: u64) -> u64 {
        match n {
            0..=23 => 1,
            24..=0xff => 2,
            0x100..=0xffff => 3,
            0x1_0000..=0xffff_ffff => 5,
            _ => 9,
        }
    }

    if chunk_size == 0 || chunk_size > MKS1_MAX_CHUNK_BYTES {
        return Err(CryptoError::Seal);
    }
    let chunk_size_u64 = chunk_size as u64;
    let chunk_count = if total_plaintext_len == 0 {
        1u64
    } else {
        let chunks = total_plaintext_len.div_ceil(chunk_size_u64);
        if chunks > MKS1_MAX_CHUNKS {
            return Err(CryptoError::Seal);
        }
        chunks
    };
    // Compute exact CBOR length of `header_val` purely arithmetically without materializing
    // a dummy salt buffer: Array(7) [1] + Text(magic) + Text(region) + Bytes(dek_id)
    // + Bytes(MKS1_SALT_LEN) + canonical_a + Uint(chunk_count) + Uint(total_plaintext_len).
    let magic_len = MKS1_MAGIC.len() as u64;
    let region_len = ctx.region.as_str().len() as u64;
    let dek_id_len = ctx.dek_id.0.as_bytes().len() as u64;
    let salt_len = MKS1_SALT_LEN as u64;
    let header_len = 1u64
        + cbor_uint_len(magic_len)
        + magic_len
        + cbor_uint_len(region_len)
        + region_len
        + cbor_uint_len(dek_id_len)
        + dek_id_len
        + cbor_uint_len(salt_len)
        + salt_len
        + (ctx.canonical_a().encode().len() as u64)
        + cbor_uint_len(chunk_count)
        + cbor_uint_len(total_plaintext_len);
    let mut total = header_len;
    let tag_item_len = 1u64 + (MKS1_TAG_LEN as u64); // 1-byte CBOR header (16 <= 23) + 16-byte tag
    for index in 0..chunk_count {
        let ct_len = if total_plaintext_len == 0 {
            0u64
        } else if index + 1 < chunk_count {
            chunk_size_u64
        } else {
            let rem = total_plaintext_len % chunk_size_u64;
            if rem == 0 {
                chunk_size_u64
            } else {
                rem
            }
        };
        // Record = Array(3) [1 byte] + Uint(index) + Bytes(ct_len) + Bytes(16).
        let record_len = 1u64
            .checked_add(cbor_uint_len(index))
            .and_then(|v| v.checked_add(cbor_uint_len(ct_len)))
            .and_then(|v| v.checked_add(ct_len))
            .and_then(|v| v.checked_add(tag_item_len))
            .ok_or(CryptoError::Seal)?;
        total = total.checked_add(record_len).ok_or(CryptoError::Seal)?;
    }
    Ok(total)
}

/// Bounded streaming `MKS1` envelope sealer for multi-part uploads.
///
/// Produces byte-for-byte identical output to [`seal_standard_envelope`] while holding
/// only one `<= 4 MiB` plaintext/ciphertext chunk in memory at a time.
pub struct Mks1StreamSealer {
    header: CborVal,
    header_bytes: Option<Vec<u8>>,
    cipher: Aes256Gcm,
    chunk_size: usize,
    chunk_count: u64,
    total_len: u64,
    next_index: u64,
    plaintext_sealed: u64,
}

impl Mks1StreamSealer {
    pub fn new(
        dek: &SecretBytes,
        salt: [u8; MKS1_SALT_LEN],
        ctx: &BlobEnvelopeContext,
        total_len: u64,
        chunk_size: usize,
    ) -> Result<Self, CryptoError> {
        if chunk_size == 0 || chunk_size > MKS1_MAX_CHUNK_BYTES {
            return Err(CryptoError::Seal);
        }
        let chunk_count = if total_len == 0 {
            1u64
        } else {
            let chunks = total_len.div_ceil(chunk_size as u64);
            if chunks > MKS1_MAX_CHUNKS {
                return Err(CryptoError::Seal);
            }
            chunks
        };
        let mut write_key = ctx.derive_write_key(dek, &salt)?;
        let cipher = <Aes256Gcm as KeyInit>::new_from_slice(&write_key)
            .map_err(|_| CryptoError::InvalidKey)?;
        write_key.zeroize();

        let header = ctx.header_val(&salt, chunk_count, total_len);
        let header_bytes = header.encode();
        Ok(Self {
            header,
            header_bytes: Some(header_bytes),
            cipher,
            chunk_size,
            chunk_count,
            total_len,
            next_index: 0,
            plaintext_sealed: 0,
        })
    }

    /// Take the canonical CBOR `MKS1` header bytes (once, before emitting chunk records).
    pub fn take_header_bytes(&mut self) -> Option<Vec<u8>> {
        self.header_bytes.take()
    }

    pub fn chunk_count(&self) -> u64 {
        self.chunk_count
    }

    /// Seal the next sequential plaintext chunk (`<= chunk_size`) into one canonical
    /// `MKS1` CBOR record `[index, ciphertext, tag]`.
    pub fn seal_next_chunk(&mut self, plaintext_chunk: &[u8]) -> Result<Vec<u8>, CryptoError> {
        if self.next_index >= self.chunk_count || plaintext_chunk.len() > self.chunk_size {
            return Err(CryptoError::Seal);
        }
        let is_final = self.next_index + 1 == self.chunk_count;
        if self.total_len == 0 {
            if !plaintext_chunk.is_empty() {
                return Err(CryptoError::Seal);
            }
        } else if (!is_final && plaintext_chunk.len() != self.chunk_size)
            || plaintext_chunk.is_empty()
        {
            return Err(CryptoError::Seal);
        }
        let new_total = self
            .plaintext_sealed
            .checked_add(plaintext_chunk.len() as u64)
            .ok_or(CryptoError::Seal)?;
        if new_total > self.total_len || (is_final && new_total != self.total_len) {
            return Err(CryptoError::Seal);
        }

        let index = self.next_index;
        let nonce = chunk_nonce(index);
        let aad = chunk_aad(&self.header, index);
        let encrypted = self
            .cipher
            .encrypt(
                &nonce.into(),
                Payload {
                    msg: plaintext_chunk,
                    aad: &aad,
                },
            )
            .map_err(|_| CryptoError::Seal)?;
        if encrypted.len() < MKS1_TAG_LEN {
            return Err(CryptoError::Seal);
        }
        let split = encrypted.len() - MKS1_TAG_LEN;
        let (ct, tag) = encrypted.split_at(split);
        let mut out = Vec::with_capacity(ct.len() + MKS1_TAG_LEN + 32);
        CborVal::Array(vec![
            CborVal::Uint(index),
            CborVal::Bytes(ct.to_vec()),
            CborVal::Bytes(tag.to_vec()),
        ])
        .encode_into(&mut out);

        self.next_index += 1;
        self.plaintext_sealed = new_total;
        Ok(out)
    }

    /// Verify all expected chunks and plaintext bytes were sealed.
    pub fn finish(self) -> Result<(), CryptoError> {
        if self.header_bytes.is_some()
            || self.next_index != self.chunk_count
            || self.plaintext_sealed != self.total_len
        {
            return Err(CryptoError::Seal);
        }
        Ok(())
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use crate::OsRandom;
    use uuid::Uuid;

    fn hex_to_bytes(hex: &str) -> Vec<u8> {
        assert_eq!(hex.len() % 2, 0);
        (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect()
    }

    fn bytes_to_hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn hkdf_sha256_matches_rfc5869_appendix_a_vectors() {
        // RFC 5869 Appendix A.1 (Basic test case with SHA-256)
        let ikm = hex_to_bytes("0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b");
        let salt = hex_to_bytes("000102030405060708090a0b0c");
        let info = hex_to_bytes("f0f1f2f3f4f5f6f7f8f9");
        let prk = hkdf_extract(&salt, &ikm);
        assert_eq!(
            bytes_to_hex(&prk),
            "077709362c2e32df0ddc3f0dc47bba6390b6c73bb50f9c3122ec844ad7c2b3e5"
        );
        let mut okm = [0u8; 42];
        hkdf_expand(&prk, &info, &mut okm).unwrap();
        assert_eq!(
            bytes_to_hex(&okm),
            "3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf34007208d5b887185865"
        );
        assert_eq!(hkdf_sha256_32(&salt, &ikm, &info).as_slice(), &okm[..32]);

        // RFC 5869 Appendix A.3 (Zero-length salt/info)
        let prk3 = hkdf_extract(&[], &ikm);
        assert_eq!(
            bytes_to_hex(&prk3),
            "19ef24a32c717b167f33a91d6f648bdf96596776afdb6377ac434c1c293ccb04"
        );
        let mut okm3 = [0u8; 42];
        hkdf_expand(&prk3, &[], &mut okm3).unwrap();
        assert_eq!(
            bytes_to_hex(&okm3),
            "8da4e775a563c18f715f802a063c5a31b8a11f5c5ee1879ec3454e5f3c738d2d9d201395faa4b61a96c8"
        );
        assert_eq!(hkdf_sha256_32(&[], &ikm, &[]).as_slice(), &okm3[..32]);

        // MKS1 chunk nonce KATs: 0x00000000 || u64be(index).
        assert_eq!(chunk_nonce(0), [0u8; NONCE_LEN]);
        assert_eq!(chunk_nonce(1), [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]);
        assert_eq!(
            chunk_nonce(0x0102_0304_0506_0708),
            [0, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8]
        );
    }

    #[test]
    fn cbor_codec_is_strictly_canonical() {
        let val = CborVal::Array(vec![
            CborVal::Text(String::from("MKS1")),
            CborVal::Uint(0),
            CborVal::Uint(23),
            CborVal::Uint(24),
            CborVal::Uint(256),
            CborVal::Uint(70_000),
            CborVal::Uint(u64::from(u32::MAX) + 1),
            CborVal::Bytes(vec![1, 2, 3]),
        ]);
        let encoded = val.encode();
        assert_eq!(CborVal::decode_exact(&encoded).unwrap(), val);

        // Non-minimal integer (0 encoded as 1-byte uint 0x18 0x00) must fail.
        assert!(CborVal::decode_exact(&[0x18, 0x00]).is_err());
        // Indefinite-length array (0x9f ... 0xff) must fail.
        assert!(CborVal::decode_exact(&[0x9f, 0xff]).is_err());
        // Trailing bytes must fail decode_exact.
        let mut trailing = encoded;
        trailing.push(0x00);
        assert!(CborVal::decode_exact(&trailing).is_err());
    }

    #[test]
    fn workspace_hmacs_deduplicate_locally_and_isolate_across_workspaces_and_purposes() {
        let root = SecretBytes::random(&OsRandom, 32).unwrap();
        let tenant = TenantId(Uuid::from_u128(1));
        let ws_a = WorkspaceId(Uuid::from_u128(10));
        let ws_b = WorkspaceId(Uuid::from_u128(20));
        let keys_a =
            WorkspaceBlobKeys::derive_from_regional_root(HomeRegion::MeKsa, tenant, ws_a, &root)
                .unwrap();
        let keys_b =
            WorkspaceBlobKeys::derive_from_regional_root(HomeRegion::MeKsa, tenant, ws_b, &root)
                .unwrap();

        let payload = b"Arabic contract bytes - \xd8\xb9\xd9\x82\xd8\xaf";
        let id_a1 = keys_a.compute_blob_id(BlobPurpose::Original, payload);
        let id_a2 = keys_a.compute_blob_id(BlobPurpose::Original, payload);
        assert_eq!(
            id_a1, id_a2,
            "same workspace+purpose+bytes must deduplicate"
        );

        let id_a_proj = keys_a.compute_blob_id(BlobPurpose::Projection, payload);
        assert_ne!(
            id_a1, id_a_proj,
            "different purpose must produce distinct blob_id"
        );

        let id_b = keys_b.compute_blob_id(BlobPurpose::Original, payload);
        assert_ne!(id_a1, id_b, "different workspaces must never share blob_id");

        // Address key is distinct from dedup key and produces distinct storage_mac across workspaces.
        let mac_a = keys_a.compute_storage_mac(payload);
        let mac_b = keys_b.compute_storage_mac(payload);
        assert_ne!(mac_a, mac_b);
        assert_ne!(mac_a.as_bytes(), id_a1.as_bytes());
        assert!(keys_a
            .storage_object_key(&mac_a)
            .starts_with(&format!("workspaces/{}/blobs/", ws_a.0)));

        // Root-key version is bound into workspace HKDF info; version 0 is rejected.
        assert!(WorkspaceBlobKeys::derive_from_regional_root_versioned(
            HomeRegion::MeKsa,
            tenant,
            ws_a,
            0,
            &root
        )
        .is_err());
        let keys_a_v2 = WorkspaceBlobKeys::derive_from_regional_root_versioned(
            HomeRegion::MeKsa,
            tenant,
            ws_a,
            2,
            &root,
        )
        .unwrap();
        assert_eq!(keys_a.root_key_version(), 1);
        assert_eq!(keys_a_v2.root_key_version(), 2);
        assert_ne!(
            id_a1,
            keys_a_v2.compute_blob_id(BlobPurpose::Original, payload)
        );
        assert_ne!(mac_a, keys_a_v2.compute_storage_mac(payload));
    }

    #[test]
    fn mks1_envelope_round_trips_empty_and_multi_chunk_and_rejects_tampering() {
        let dek = SecretBytes::random(&OsRandom, DEK_LEN).unwrap();
        let salt: [u8; 32] = crate::random_array(&OsRandom).unwrap();
        let ctx = BlobEnvelopeContext {
            region: HomeRegion::MeKsa,
            tenant_id: TenantId(Uuid::from_u128(1)),
            workspace_id: WorkspaceId(Uuid::from_u128(2)),
            object_id: ObjectId(Uuid::from_u128(3)),
            object_version: 1,
            purpose: BlobPurpose::Original,
            schema_ver: MKS1_SCHEMA_VER,
            dek_id: DekId(Uuid::from_u128(4)),
        };

        // Empty data uses 1 authenticated chunk.
        let sealed_empty = seal_standard_envelope(&dek, salt, &ctx, b"", 16).unwrap();
        let (hdr, _, _) =
            inspect_standard_envelope_header(&ctx, Some(salt), &sealed_empty).unwrap();
        assert_eq!(hdr.chunk_count, 1);
        assert_eq!(hdr.total_len, 0);
        assert_eq!(
            open_standard_envelope(&dek, &ctx, Some(salt), &sealed_empty)
                .unwrap()
                .expose(),
            b""
        );

        // Multi-chunk round trip (3 chunks of 16 bytes + 5 byte tail = 53 bytes).
        let data = b"0123456789abcdef0123456789ABCDEF0123456789abcdef12345";
        let sealed = seal_standard_envelope(&dek, salt, &ctx, data, 16).unwrap();
        let (hdr2, _, _) = inspect_standard_envelope_header(&ctx, Some(salt), &sealed).unwrap();
        assert_eq!(hdr2.chunk_count, 4);
        assert_eq!(hdr2.total_len, data.len() as u64);
        assert_eq!(
            open_standard_envelope(&dek, &ctx, Some(salt), &sealed)
                .unwrap()
                .expose(),
            data
        );

        // Fresh salt produces distinct ciphertext for identical plaintext.
        let salt2: [u8; 32] = crate::random_array(&OsRandom).unwrap();
        let sealed2 = seal_standard_envelope(&dek, salt2, &ctx, data, 16).unwrap();
        assert_ne!(sealed, sealed2);

        // Flip any ciphertext/tag byte -> open must fail.
        let mut corrupted = sealed.clone();
        let last = corrupted.len() - 1;
        corrupted[last] ^= 0x01;
        assert!(open_standard_envelope(&dek, &ctx, Some(salt), &corrupted).is_err());

        // Truncated envelope -> open must fail.
        assert!(
            open_standard_envelope(&dek, &ctx, Some(salt), &sealed[..sealed.len() - 5]).is_err()
        );

        // Trailing garbage -> open must fail.
        let mut extra = sealed.clone();
        extra.push(0x00);
        assert!(open_standard_envelope(&dek, &ctx, Some(salt), &extra).is_err());

        // Wrong region / workspace / object / version / purpose / dek_id / salt -> open must fail.
        let mut wrong_region = ctx;
        wrong_region.region = HomeRegion::Eu;
        assert!(open_standard_envelope(&dek, &wrong_region, Some(salt), &sealed).is_err());

        let mut wrong_ws = ctx;
        wrong_ws.workspace_id = WorkspaceId(Uuid::from_u128(99));
        assert!(open_standard_envelope(&dek, &wrong_ws, Some(salt), &sealed).is_err());

        let mut wrong_purpose = ctx;
        wrong_purpose.purpose = BlobPurpose::Snapshot;
        assert!(open_standard_envelope(&dek, &wrong_purpose, Some(salt), &sealed).is_err());

        let mut wrong_ver = ctx;
        wrong_ver.object_version = 2;
        assert!(open_standard_envelope(&dek, &wrong_ver, Some(salt), &sealed).is_err());

        assert!(open_standard_envelope(&dek, &ctx, Some(salt2), &sealed).is_err());
    }

    #[test]
    fn kms_broker_wraps_rewraps_on_kek_rotation_and_enforces_workspace_disable() {
        let kek1 = SecretBytes::random(&OsRandom, DEK_LEN).unwrap();
        let kek2 = SecretBytes::random(&OsRandom, DEK_LEN).unwrap();
        let broker = InMemoryKmsBroker::new(HomeRegion::MeKsa, kek1, Box::new(OsRandom)).unwrap();
        let ctx = DekContext {
            region: HomeRegion::MeKsa,
            tenant_id: TenantId(Uuid::from_u128(1)),
            workspace_id: WorkspaceId(Uuid::from_u128(2)),
            dek_id: DekId(Uuid::from_u128(3)),
            key_version: 1,
        };
        let dek = SecretBytes::random(&OsRandom, DEK_LEN).unwrap();
        let wrapped1 = broker.wrap_dek(&ctx, &dek).unwrap();
        assert_eq!(wrapped1.kek_version, 1);
        assert_eq!(broker.unwrap_dek(&ctx, &wrapped1).unwrap(), dek);

        // Wrong context fails unwrap.
        let mut other_ws = ctx;
        other_ws.workspace_id = WorkspaceId(Uuid::from_u128(999));
        assert!(broker.unwrap_dek(&other_ws, &wrapped1).is_err());

        // Rotate KEK and rewrap DEK without changing plaintext DEK.
        let v2 = broker.rotate_kek(kek2).unwrap();
        assert_eq!(v2, 2);
        let wrapped2 = broker.rewrap_dek(&ctx, &wrapped1).unwrap();
        assert_eq!(wrapped2.kek_version, 2);
        assert_eq!(broker.unwrap_dek(&ctx, &wrapped2).unwrap(), dek);

        // Disabling workspace immediately denies unwrap and wrap.
        broker.disable_workspace(ctx.tenant_id, ctx.workspace_id);
        assert!(broker.unwrap_dek(&ctx, &wrapped2).is_err());
        assert!(broker.wrap_dek(&ctx, &dek).is_err());
    }
}
