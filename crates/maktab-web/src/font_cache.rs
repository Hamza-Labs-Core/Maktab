//! Pinned release manifest and the public font pack cache.
//!
//! Packs are opaque Brotli-9 bytes named only by a fixed public identifier. They are
//! read from IndexedDB `maktab-fonts-v1/packs`, rechecked on every hit, refetched once
//! with cache bypass when corrupt, and kept in memory when storage is denied. Only
//! packs listed in the pinned manifest are ever fetched or stored. No document data,
//! character, range or document font name reaches the cache or the asset host.

use crate::files::sha256_bytes;
use crate::small::SmallMap;
use maktab_protocol::web::frame::{PROTOCOL_VERSION, WEB_RELEASE};
use maktab_protocol::web::pack::{
    hex, is_allowlisted_pack_path, parse_sha256, PackId, PackRef, MAX_PACK_COMPRESSED_BYTES,
};
use maktab_protocol::web::{WebEngine, WebErrorCode};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::rc::Rc;

/// IndexedDB database and object store of the public pack cache.
pub const PACK_DATABASE: &str = "maktab-fonts-v1";
pub const PACK_STORE: &str = "packs";

/// One pinned pack and the only path it may be fetched from.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PackAsset {
    pub key: PackRef,
    pub path: String,
}

/// The parts of the pinned release manifest the worker runtime needs.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReleaseManifest {
    /// Public SHA-256 of the manifest, as pinned by the HTML. Safe to log.
    pub sha256: String,
    workers: Vec<(WebEngine, String)>,
    packs: Vec<PackAsset>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawPack {
    id: String,
    schema: u16,
    version: u32,
    path: String,
    br_len: u32,
    raw_len: u32,
    br_sha256: String,
    raw_sha256: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawManifest {
    release: String,
    protocol_version: u16,
    assets: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    workers: BTreeMap<String, String>,
    #[serde(default)]
    packs: Vec<RawPack>,
}

/// `/assets/<stem>.<12 hex>.<ext>` with nothing else in the path.
fn is_hashed_asset(path: &str, stem: &str, ext: &str) -> bool {
    path.strip_prefix("/assets/")
        .and_then(|rest| rest.strip_prefix(stem))
        .and_then(|rest| rest.strip_prefix('.'))
        .and_then(|rest| rest.strip_suffix(ext))
        .and_then(|rest| rest.strip_suffix('.'))
        .is_some_and(|digest| {
            digest.len() == 12
                && digest
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
}

impl ReleaseManifest {
    /// Parse and validate the manifest the launcher verified against the HTML pin.
    ///
    /// A release or protocol that differs from this shell is a version skew. Worker
    /// and pack paths must be content-addressed assets listed by the same manifest.
    pub fn parse(json: &str, sha256: &str) -> Result<Self, WebErrorCode> {
        let raw: RawManifest = serde_json::from_str(json).map_err(|_| WebErrorCode::BadFrame)?;
        if raw.release != WEB_RELEASE || raw.protocol_version != PROTOCOL_VERSION {
            return Err(WebErrorCode::BadVersion);
        }
        if parse_sha256(sha256).is_none() {
            return Err(WebErrorCode::BadFrame);
        }
        let mut workers = Vec::new();
        for engine in WebEngine::ALL {
            let Some(path) = raw.workers.get(engine.as_str()) else {
                continue;
            };
            let stem = format!("worker-{}", engine.as_str());
            if !is_hashed_asset(path, &stem, "js") || !raw.assets.contains_key(path) {
                return Err(WebErrorCode::BadFrame);
            }
            workers.push((engine, path.clone()));
        }
        if workers.len() != raw.workers.len() {
            return Err(WebErrorCode::BadFrame);
        }
        let mut packs = Vec::with_capacity(raw.packs.len());
        for pack in raw.packs {
            let key = PackRef {
                schema: pack.schema,
                id: PackId::parse(&pack.id).ok_or(WebErrorCode::BadFrame)?,
                version: pack.version,
                br_len: pack.br_len,
                raw_len: pack.raw_len,
                br_sha256: parse_sha256(&pack.br_sha256).ok_or(WebErrorCode::BadFrame)?,
                raw_sha256: parse_sha256(&pack.raw_sha256).ok_or(WebErrorCode::BadFrame)?,
            };
            key.validate()?;
            if !is_allowlisted_pack_path(&pack.path, &key)
                || !raw.assets.contains_key(&pack.path)
                || packs.iter().any(|known: &PackAsset| known.key.id == key.id)
            {
                return Err(WebErrorCode::BadFrame);
            }
            packs.push(PackAsset {
                key,
                path: pack.path,
            });
        }
        Ok(Self {
            sha256: sha256.to_owned(),
            workers,
            packs,
        })
    }

    /// Pinned entry module of one engine worker. Never derived from input.
    pub fn worker(&self, engine: WebEngine) -> Option<&str> {
        let mut workers = self.workers.iter();
        let found = workers.find(|(known, _)| *known == engine);
        found.map(|(_, path)| path.as_str())
    }

    pub fn pack(&self, id: PackId) -> Option<&PackAsset> {
        self.packs.iter().find(|pack| pack.key.id == id)
    }

    pub fn packs(&self) -> &[PackAsset] {
        &self.packs
    }
}

/// Recheck length and digest of compressed pack bytes.
pub fn verify_pack(key: &PackRef, bytes: &[u8]) -> Result<(), WebErrorCode> {
    key.validate()?;
    if bytes.len() > MAX_PACK_COMPRESSED_BYTES as usize {
        return Err(WebErrorCode::Limit);
    }
    if bytes.len() != key.br_len as usize || sha256_bytes(bytes) != key.br_sha256 {
        return Err(WebErrorCode::CorruptPack);
    }
    Ok(())
}

/// Where verified pack bytes came from.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PackSource {
    Memory,
    Cache,
    Network,
}

impl PackSource {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Memory => "memory",
            Self::Cache => "cache",
            Self::Network => "network",
        }
    }
}

/// One step for the host to perform for the loader.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LoadAction {
    /// Read the cache entry. Report the result with [`PackLoader::cache_read`].
    ReadCache { id: PackId, key: String },
    /// Fetch the pinned asset. Report the result with [`PackLoader::fetched`].
    Fetch {
        id: PackId,
        path: String,
        bypass_cache: bool,
    },
    /// Delete a corrupt cache entry.
    Evict { key: String },
    /// Delete every cache entry the active release no longer references.
    Prune { keep: Vec<String> },
    /// Store verified bytes. Report a failure with [`PackLoader::put_failed`].
    Put {
        id: PackId,
        key: String,
        bytes: Rc<[u8]>,
    },
    /// Verified bytes for every coalesced requester.
    Deliver {
        id: PackId,
        bytes: Rc<[u8]>,
        source: PackSource,
        waiters: u32,
    },
    /// The pack is unavailable. The session keeps its input and offers a retry.
    Fail {
        id: PackId,
        code: WebErrorCode,
        waiters: u32,
    },
}

struct Flight {
    waiters: u32,
    refetched: bool,
}

/// Sans-I/O pack loader: the host performs the storage and network steps it asks for.
pub struct PackLoader {
    manifest_sha256: String,
    assets: Vec<PackAsset>,
    memory: SmallMap<PackId, Rc<[u8]>>,
    flights: SmallMap<PackId, Flight>,
    persistent: bool,
    pruned: bool,
}

impl PackLoader {
    pub fn new(manifest: &ReleaseManifest) -> Self {
        Self {
            manifest_sha256: manifest.sha256.clone(),
            assets: manifest.packs().to_vec(),
            memory: SmallMap::default(),
            flights: SmallMap::default(),
            persistent: true,
            pruned: false,
        }
    }

    /// False once IndexedDB was denied, blocked or out of quota. Packs then live in
    /// memory for this tab only.
    pub fn persistent(&self) -> bool {
        self.persistent
    }

    pub fn in_flight(&self) -> usize {
        self.flights.len()
    }

    fn asset(&self, id: PackId) -> Option<&PackAsset> {
        self.assets.iter().find(|asset| asset.key.id == id)
    }

    fn report(
        &self,
        key: &PackRef,
        source: PackSource,
        outcome: &'static str,
        code: Option<WebErrorCode>,
    ) {
        match code {
            None => tracing::info!(
                name: "pack.verify",
                pack_id = key.id.as_str(),
                manifest_sha256 = self.manifest_sha256.as_str(),
                byte_len = key.br_len,
                source = source.as_str(),
                outcome,
                "font pack verified"
            ),
            Some(code) => tracing::warn!(
                name: "pack.verify",
                pack_id = key.id.as_str(),
                manifest_sha256 = self.manifest_sha256.as_str(),
                byte_len = key.br_len,
                source = source.as_str(),
                outcome,
                code = code.as_str(),
                "font pack rejected"
            ),
        }
    }

    fn fail(&mut self, id: PackId, code: WebErrorCode) -> Vec<LoadAction> {
        let waiters = self.flights.remove(id).map_or(1, |flight| flight.waiters);
        vec![LoadAction::Fail { id, code, waiters }]
    }

    /// Ask for one pack by its fixed identifier. Concurrent requests for the same
    /// pack share one read and one fetch.
    pub fn request(&mut self, id: PackId) -> Vec<LoadAction> {
        let Some(asset) = self.asset(id).cloned() else {
            return vec![LoadAction::Fail {
                id,
                code: WebErrorCode::MissingFont,
                waiters: 1,
            }];
        };
        if let Some(bytes) = self.memory.get(id).cloned() {
            if verify_pack(&asset.key, &bytes).is_ok() {
                self.report(&asset.key, PackSource::Memory, "ok", None);
                return vec![LoadAction::Deliver {
                    id,
                    bytes,
                    source: PackSource::Memory,
                    waiters: 1,
                }];
            }
            self.memory.remove(id);
        }
        if let Some(flight) = self.flights.get_mut(id) {
            flight.waiters += 1;
            return Vec::new();
        }
        self.flights.insert(
            id,
            Flight {
                waiters: 1,
                refetched: false,
            },
        );
        if self.persistent {
            vec![LoadAction::ReadCache {
                id,
                key: asset.key.cache_key(),
            }]
        } else {
            vec![LoadAction::Fetch {
                id,
                path: asset.path,
                bypass_cache: false,
            }]
        }
    }

    fn deliver(&mut self, asset: &PackAsset, bytes: Rc<[u8]>, source: PackSource) -> LoadAction {
        let id = asset.key.id;
        self.memory.insert(id, bytes.clone());
        let waiters = self.flights.remove(id).map_or(1, |flight| flight.waiters);
        self.report(&asset.key, source, "ok", None);
        LoadAction::Deliver {
            id,
            bytes,
            source,
            waiters,
        }
    }

    /// Result of a cache read. `Err` means storage is unavailable.
    pub fn cache_read(
        &mut self,
        id: PackId,
        result: Result<Option<Vec<u8>>, WebErrorCode>,
    ) -> Vec<LoadAction> {
        let Some(asset) = self.asset(id).cloned() else {
            return Vec::new();
        };
        if !self.flights.contains_key(id) {
            return Vec::new();
        }
        let fetch = |bypass_cache| LoadAction::Fetch {
            id,
            path: asset.path.clone(),
            bypass_cache,
        };
        match result {
            Err(_) => {
                // Privacy mode, a blocked upgrade or a broken database: memory only.
                self.persistent = false;
                vec![fetch(false)]
            }
            Ok(None) => vec![fetch(false)],
            Ok(Some(bytes)) => match verify_pack(&asset.key, &bytes) {
                Ok(()) => vec![self.deliver(&asset, bytes.into(), PackSource::Cache)],
                Err(code) => {
                    // Evict the corrupt entry and retry the pinned asset once, past
                    // the HTTP cache.
                    self.report(&asset.key, PackSource::Cache, "evicted", Some(code));
                    if let Some(flight) = self.flights.get_mut(id) {
                        flight.refetched = true;
                    }
                    vec![
                        LoadAction::Evict {
                            key: asset.key.cache_key(),
                        },
                        fetch(true),
                    ]
                }
            },
        }
    }

    /// Result of fetching the pinned asset. `Err` means the network failed.
    pub fn fetched(
        &mut self,
        id: PackId,
        result: Result<Vec<u8>, WebErrorCode>,
    ) -> Vec<LoadAction> {
        let Some(asset) = self.asset(id).cloned() else {
            return Vec::new();
        };
        let Some(refetched) = self.flights.get(id).map(|flight| flight.refetched) else {
            return Vec::new();
        };
        let bytes = match result {
            Ok(bytes) => bytes,
            Err(_) => {
                self.report(
                    &asset.key,
                    PackSource::Network,
                    "failed",
                    Some(WebErrorCode::MissingFont),
                );
                return self.fail(id, WebErrorCode::MissingFont);
            }
        };
        match verify_pack(&asset.key, &bytes) {
            Ok(()) => {
                let bytes: Rc<[u8]> = bytes.into();
                let mut actions = Vec::new();
                if self.persistent {
                    actions.push(LoadAction::Put {
                        id,
                        key: asset.key.cache_key(),
                        bytes: bytes.clone(),
                    });
                }
                actions.push(self.deliver(&asset, bytes, PackSource::Network));
                actions
            }
            Err(code) if !refetched => {
                self.report(&asset.key, PackSource::Network, "failed", Some(code));
                if let Some(flight) = self.flights.get_mut(id) {
                    flight.refetched = true;
                }
                vec![LoadAction::Fetch {
                    id,
                    path: asset.path,
                    bypass_cache: true,
                }]
            }
            Err(code) => {
                // Still wrong after one cache-bypassing retry: fail closed.
                self.report(&asset.key, PackSource::Network, "failed", Some(code));
                self.fail(id, WebErrorCode::CorruptPack)
            }
        }
    }

    /// A cache write failed. The first time, inactive packs from older releases are
    /// pruned and the write is retried once. After that the cache is memory only.
    pub fn put_failed(&mut self, id: PackId) -> Vec<LoadAction> {
        if !self.persistent {
            return Vec::new();
        }
        let retry = self
            .asset(id)
            .map(|asset| asset.key.cache_key())
            .zip(self.memory.get(id).cloned());
        match retry {
            Some((key, bytes)) if !self.pruned => {
                self.pruned = true;
                vec![
                    LoadAction::Prune {
                        keep: self.assets.iter().map(|a| a.key.cache_key()).collect(),
                    },
                    LoadAction::Put { id, key, bytes },
                ]
            }
            _ => {
                self.persistent = false;
                Vec::new()
            }
        }
    }

    /// Digest of the compressed bytes held in memory, for diagnostics in tests.
    pub fn held(&self, id: PackId) -> Option<String> {
        self.memory.get(id).map(|bytes| hex(&sha256_bytes(bytes)))
    }
}

#[cfg(target_arch = "wasm32")]
pub use browser::{fetch_pack, IdbPackStore};

#[cfg(target_arch = "wasm32")]
mod browser {
    use super::{PACK_DATABASE, PACK_STORE};
    use js_sys::{Array, ArrayBuffer, Promise, Uint8Array};
    use maktab_protocol::web::pack::MAX_PACK_COMPRESSED_BYTES;
    use maktab_protocol::web::WebErrorCode;
    use wasm_bindgen::prelude::Closure;
    use wasm_bindgen::{JsCast, JsValue};
    use wasm_bindgen_futures::JsFuture;
    use web_sys::{
        IdbDatabase, IdbObjectStore, IdbRequest, IdbTransaction, IdbTransactionMode, RequestCache,
        RequestCredentials, RequestInit, Response,
    };

    /// Every storage failure is the same to the loader: fall back to memory.
    const DENIED: WebErrorCode = WebErrorCode::Permission;

    fn settled(request: &IdbRequest) -> Promise {
        Promise::new(&mut |resolve, reject| {
            request.set_onsuccess(Some(&resolve));
            request.set_onerror(Some(&reject));
        })
    }

    fn completed(transaction: &IdbTransaction) -> Promise {
        Promise::new(&mut |resolve, reject| {
            transaction.set_oncomplete(Some(&resolve));
            transaction.set_onerror(Some(&reject));
            transaction.set_onabort(Some(&reject));
        })
    }

    /// The public pack cache in IndexedDB. It holds compressed public packs only.
    #[derive(Clone)]
    pub struct IdbPackStore {
        database: IdbDatabase,
    }

    impl IdbPackStore {
        /// Open the cache. Any denial, blocked upgrade or missing API is an error.
        pub async fn open() -> Result<Self, WebErrorCode> {
            let factory = web_sys::window()
                .and_then(|window| window.indexed_db().ok().flatten())
                .ok_or(DENIED)?;
            let request = factory
                .open_with_u32(PACK_DATABASE, 1)
                .map_err(|_| DENIED)?;
            let upgrading = request.clone();
            let upgrade = Closure::once_into_js(move || {
                if let Ok(database) = upgrading
                    .result()
                    .and_then(|db| db.dyn_into::<IdbDatabase>())
                {
                    let _ = database.create_object_store(PACK_STORE);
                }
            });
            request.set_onupgradeneeded(Some(upgrade.unchecked_ref()));
            let opened = Promise::new(&mut |resolve, reject| {
                request.set_onsuccess(Some(&resolve));
                request.set_onerror(Some(&reject));
                request.set_onblocked(Some(&reject));
            });
            JsFuture::from(opened).await.map_err(|_| DENIED)?;
            let database = request
                .result()
                .and_then(|db| db.dyn_into::<IdbDatabase>())
                .map_err(|_| DENIED)?;
            Ok(Self { database })
        }

        fn store(
            &self,
            mode: IdbTransactionMode,
        ) -> Result<(IdbTransaction, IdbObjectStore), WebErrorCode> {
            let transaction = self
                .database
                .transaction_with_str_and_mode(PACK_STORE, mode)
                .map_err(|_| DENIED)?;
            let store = transaction.object_store(PACK_STORE).map_err(|_| DENIED)?;
            Ok((transaction, store))
        }

        pub async fn read(&self, key: &str) -> Result<Option<Vec<u8>>, WebErrorCode> {
            let (_, store) = self.store(IdbTransactionMode::Readonly)?;
            let request = store.get(&JsValue::from_str(key)).map_err(|_| DENIED)?;
            JsFuture::from(settled(&request))
                .await
                .map_err(|_| DENIED)?;
            let value = request.result().map_err(|_| DENIED)?;
            let Ok(buffer) = value.dyn_into::<ArrayBuffer>() else {
                return Ok(None);
            };
            // An oversized entry is read as a short one and fails verification.
            if buffer.byte_length() > MAX_PACK_COMPRESSED_BYTES {
                return Ok(Some(Vec::new()));
            }
            Ok(Some(Uint8Array::new(&buffer).to_vec()))
        }

        pub async fn put(&self, key: &str, bytes: &[u8]) -> Result<(), WebErrorCode> {
            let (transaction, store) = self.store(IdbTransactionMode::Readwrite)?;
            let done = completed(&transaction);
            let value = Uint8Array::from(bytes).buffer();
            store
                .put_with_key(&value, &JsValue::from_str(key))
                .map_err(|_| DENIED)?;
            JsFuture::from(done).await.map(|_| ()).map_err(|_| DENIED)
        }

        pub async fn evict(&self, key: &str) -> Result<(), WebErrorCode> {
            let (transaction, store) = self.store(IdbTransactionMode::Readwrite)?;
            let done = completed(&transaction);
            store.delete(&JsValue::from_str(key)).map_err(|_| DENIED)?;
            JsFuture::from(done).await.map(|_| ()).map_err(|_| DENIED)
        }

        /// Delete every entry whose key is not referenced by the active release.
        pub async fn prune(&self, keep: &[String]) -> Result<(), WebErrorCode> {
            let (_, store) = self.store(IdbTransactionMode::Readonly)?;
            let request = store.get_all_keys().map_err(|_| DENIED)?;
            JsFuture::from(settled(&request))
                .await
                .map_err(|_| DENIED)?;
            let keys = Array::from(&request.result().map_err(|_| DENIED)?);
            for key in keys.iter() {
                let stale = key.as_string().is_none_or(|key| !keep.contains(&key));
                if stale {
                    let (transaction, store) = self.store(IdbTransactionMode::Readwrite)?;
                    let done = completed(&transaction);
                    store.delete(&key).map_err(|_| DENIED)?;
                    JsFuture::from(done).await.map_err(|_| DENIED)?;
                }
            }
            Ok(())
        }
    }

    /// Fetch one pinned, same-origin pack without credentials. The path always comes
    /// from the validated manifest. A corrupt-cache retry bypasses the HTTP cache.
    pub async fn fetch_pack(path: &str, bypass_cache: bool) -> Result<Vec<u8>, WebErrorCode> {
        let failed = |_| WebErrorCode::MissingFont;
        let window = web_sys::window().ok_or(WebErrorCode::MissingFont)?;
        let init = RequestInit::new();
        init.set_credentials(RequestCredentials::Omit);
        init.set_cache(if bypass_cache {
            RequestCache::Reload
        } else {
            RequestCache::Default
        });
        let response = JsFuture::from(window.fetch_with_str_and_init(path, &init))
            .await
            .map_err(failed)?
            .dyn_into::<Response>()
            .map_err(failed)?;
        if !response.ok() {
            return Err(WebErrorCode::MissingFont);
        }
        let buffer = JsFuture::from(response.array_buffer().map_err(failed)?)
            .await
            .map_err(failed)?
            .dyn_into::<ArrayBuffer>()
            .map_err(failed)?;
        if buffer.byte_length() > MAX_PACK_COMPRESSED_BYTES {
            return Err(WebErrorCode::Limit);
        }
        Ok(Uint8Array::new(&buffer).to_vec())
    }
}
