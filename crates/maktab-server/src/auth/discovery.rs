//! Pinned OIDC discovery and JWKS cache, indexed by `(environment, issuer, kid)`.
//!
//! - Discovery is fetched only from `<issuer>/.well-known/openid-configuration`. The
//!   metadata issuer must match byte for byte, `jwks_uri` must be exactly
//!   `<issuer>/.well-known/jwks.json`, and every other endpoint must be an HTTPS path under
//!   the issuer. Redirects (any 3xx) and foreign endpoints are rejected.
//! - Documents are bounded to 256 KiB and JWKS to 32 keys. Only ES256 P-256 public signing
//!   keys are kept. A `kid` listed more than once is ambiguous and never used.
//! - Freshness honors `no-store`, `no-cache` and shorter `max-age`, capped at 15 minutes,
//!   with `ETag` revalidation. A stale cache is never used when refresh fails.
//! - An unknown `kid` on a fresh cache triggers at most one refresh per issuer per 30
//!   seconds. Concurrent callers wait on the per-issuer lock (single flight).
//! - The emergency denylist takes effect immediately and also evicts the cached key.

use crate::clock::Clock;
use crate::http::{BackChannel, OutboundRequest, OutboundResponse};
use maktab_crypto::jose::{Es256PublicKey, ES256};
use maktab_protocol::auth::{AuthEnvironment, Issuer, LoginError, UnixTime};
use serde::Deserialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

pub const MAX_DOCUMENT_BYTES: usize = 256 * 1024;
pub const MAX_JWKS_KEYS: usize = 32;
pub const MAX_CACHE_TTL_SECS: u64 = 15 * 60;
pub const UNKNOWN_KID_REFRESH_INTERVAL_SECS: u64 = 30;
pub const DISCOVERY_PATH: &str = "/.well-known/openid-configuration";
pub const JWKS_PATH: &str = "/.well-known/jwks.json";
const MAX_ETAG_BYTES: usize = 256;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum KeyLookupError {
    Unavailable,
    UnknownKey,
    RateLimited,
    Denied,
    Ambiguous,
}

impl KeyLookupError {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unavailable => "unavailable",
            Self::UnknownKey => "unknown_kid",
            Self::RateLimited => "rate_limited",
            Self::Denied => "denied",
            Self::Ambiguous => "ambiguous",
        }
    }
}

impl From<KeyLookupError> for LoginError {
    fn from(error: KeyLookupError) -> Self {
        match error {
            KeyLookupError::Unavailable => LoginError::Unavailable,
            KeyLookupError::UnknownKey
            | KeyLookupError::RateLimited
            | KeyLookupError::Denied
            | KeyLookupError::Ambiguous => LoginError::InvalidClaims,
        }
    }
}

/// Pinned provider metadata.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProviderMetadata {
    pub issuer: Issuer,
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    pub jwks_uri: String,
    pub revocation_endpoint: Option<String>,
    pub introspection_endpoint: Option<String>,
    /// RFC 8628 endpoint, pinned under the issuer like every other endpoint.
    pub device_authorization_endpoint: Option<String>,
    pub authorization_response_iss_parameter_supported: bool,
}

#[derive(Deserialize)]
struct RawMetadata {
    issuer: String,
    authorization_endpoint: String,
    token_endpoint: String,
    jwks_uri: String,
    revocation_endpoint: Option<String>,
    introspection_endpoint: Option<String>,
    device_authorization_endpoint: Option<String>,
    id_token_signing_alg_values_supported: Option<Vec<String>>,
    code_challenge_methods_supported: Option<Vec<String>>,
    authorization_response_iss_parameter_supported: Option<bool>,
}

/// An HTTPS endpoint strictly under the issuer: same scheme, host and port, a non-empty
/// path, and no query, fragment, userinfo, traversal or whitespace.
pub fn pinned_endpoint(issuer: &Issuer, url: &str) -> Option<String> {
    let path = url.strip_prefix(issuer.as_str())?;
    let valid = path.len() > 1
        && path.starts_with('/')
        && path.is_ascii()
        && !path.contains("..")
        && !path.contains("//")
        && !path.bytes().any(|byte| {
            matches!(byte, b'?' | b'#' | b'@' | b'\\' | b'%') || byte <= b' ' || byte == 0x7f
        });
    if valid {
        Some(url.to_owned())
    } else {
        None
    }
}

fn is_json_document(body: &[u8]) -> bool {
    body.len() <= MAX_DOCUMENT_BYTES && body.first() == Some(&b'{')
}

fn parse_metadata(issuer: &Issuer, body: &[u8]) -> Result<ProviderMetadata, KeyLookupError> {
    if !is_json_document(body) {
        return Err(KeyLookupError::Unavailable);
    }
    let raw: RawMetadata = serde_json::from_slice(body).map_err(|_| KeyLookupError::Unavailable)?;
    let expected_jwks = format!("{}{JWKS_PATH}", issuer.as_str());
    let algorithms_ok = raw
        .id_token_signing_alg_values_supported
        .as_ref()
        .is_none_or(|algorithms| algorithms.iter().any(|alg| alg == ES256));
    let pkce_ok = raw
        .code_challenge_methods_supported
        .as_ref()
        .is_none_or(|methods| methods.iter().any(|method| method == "S256"));
    if raw.issuer != issuer.as_str() || raw.jwks_uri != expected_jwks || !algorithms_ok || !pkce_ok
    {
        return Err(KeyLookupError::Unavailable);
    }
    let pin = |url: &str| pinned_endpoint(issuer, url).ok_or(KeyLookupError::Unavailable);
    let optional = |url: Option<&String>| url.map(|url| pin(url)).transpose();
    Ok(ProviderMetadata {
        issuer: issuer.clone(),
        authorization_endpoint: pin(&raw.authorization_endpoint)?,
        token_endpoint: pin(&raw.token_endpoint)?,
        jwks_uri: expected_jwks,
        revocation_endpoint: optional(raw.revocation_endpoint.as_ref())?,
        introspection_endpoint: optional(raw.introspection_endpoint.as_ref())?,
        device_authorization_endpoint: optional(raw.device_authorization_endpoint.as_ref())?,
        authorization_response_iss_parameter_supported: raw
            .authorization_response_iss_parameter_supported
            .unwrap_or(false),
    })
}

type KeySet = (HashMap<String, Es256PublicKey>, HashSet<String>);

fn parse_jwks(body: &[u8]) -> Result<KeySet, KeyLookupError> {
    if !is_json_document(body) {
        return Err(KeyLookupError::Unavailable);
    }
    let document: Value = serde_json::from_slice(body).map_err(|_| KeyLookupError::Unavailable)?;
    let entries = document
        .get("keys")
        .and_then(Value::as_array)
        .ok_or(KeyLookupError::Unavailable)?;
    if entries.len() > MAX_JWKS_KEYS {
        return Err(KeyLookupError::Unavailable);
    }
    let mut seen: HashMap<&str, usize> = HashMap::new();
    for entry in entries {
        if let Some(kid) = entry.get("kid").and_then(Value::as_str) {
            *seen.entry(kid).or_insert(0) += 1;
        }
    }
    let ambiguous: HashSet<String> = seen
        .into_iter()
        .filter(|(_, count)| *count > 1)
        .map(|(kid, _)| kid.to_owned())
        .collect();
    let keys = entries
        .iter()
        .filter_map(|entry| Es256PublicKey::from_jwk(entry).ok())
        .filter(|key| !ambiguous.contains(key.kid()))
        .map(|key| (key.kid().to_owned(), key))
        .collect();
    Ok((keys, ambiguous))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct CachePolicy {
    fresh_until: UnixTime,
    no_store: bool,
}

/// `no-store` forbids storing/revalidating; `no-cache` forbids reuse without revalidation;
/// otherwise the shorter of `max-age` across all `Cache-Control` headers and the cap.
fn cache_policy(response: &OutboundResponse, now: UnixTime) -> CachePolicy {
    let mut ttl = MAX_CACHE_TTL_SECS;
    let mut no_store = false;
    let mut immediate = false;
    for cache_control in response.headers("cache-control") {
        for directive in cache_control.split(',') {
            let directive = directive.trim().to_ascii_lowercase();
            if directive == "no-store" {
                no_store = true;
                immediate = true;
            } else if directive == "no-cache" {
                immediate = true;
            } else if let Some(value) = directive.strip_prefix("max-age=") {
                match value.trim_matches('"').parse::<u64>() {
                    Ok(secs) => ttl = ttl.min(secs),
                    Err(_) => immediate = true,
                }
            }
        }
    }
    let fresh_until = if immediate { now } else { now.plus(ttl) };
    CachePolicy {
        fresh_until,
        no_store,
    }
}

fn etag_of(response: &OutboundResponse) -> Option<String> {
    response
        .header("etag")
        .filter(|etag| !etag.is_empty() && etag.len() <= MAX_ETAG_BYTES && etag.is_ascii())
        .map(str::to_owned)
}

#[derive(Default)]
struct IssuerEntry {
    metadata: Option<ProviderMetadata>,
    metadata_fresh_until: UnixTime,
    metadata_etag: Option<String>,
    keys: HashMap<String, Es256PublicKey>,
    ambiguous: HashSet<String>,
    keys_loaded: bool,
    keys_reusable: bool,
    keys_fresh_until: UnixTime,
    jwks_etag: Option<String>,
    last_unknown_kid_refresh: Option<UnixTime>,
}

impl IssuerEntry {
    fn clear_keys(&mut self) {
        self.keys.clear();
        self.ambiguous.clear();
        self.keys_loaded = false;
        self.keys_reusable = false;
        self.keys_fresh_until = UnixTime::default();
        self.jwks_etag = None;
    }

    fn clear_metadata(&mut self) {
        self.metadata = None;
        self.metadata_etag = None;
        self.metadata_fresh_until = UnixTime::default();
    }
}

type SharedEntry = Arc<Mutex<IssuerEntry>>;
type EntryMap = HashMap<(AuthEnvironment, Issuer), SharedEntry>;
type DenyKey = (AuthEnvironment, Issuer, String);

fn emit(environment: AuthEnvironment, outcome: &'static str) {
    tracing::info!(
        name: "oidc.keys",
        outcome,
        environment = environment.as_str()
    );
}

pub struct DiscoveryCache {
    backchannel: Arc<dyn BackChannel>,
    clock: Arc<dyn Clock>,
    entries: Mutex<EntryMap>,
    denylist: Mutex<HashSet<DenyKey>>,
}

impl DiscoveryCache {
    pub fn new(backchannel: Arc<dyn BackChannel>, clock: Arc<dyn Clock>) -> Self {
        Self {
            backchannel,
            clock,
            entries: Mutex::new(HashMap::new()),
            denylist: Mutex::new(HashSet::new()),
        }
    }

    fn entry(
        &self,
        environment: AuthEnvironment,
        issuer: &Issuer,
    ) -> Result<SharedEntry, KeyLookupError> {
        let mut entries = self
            .entries
            .lock()
            .map_err(|_| KeyLookupError::Unavailable)?;
        Ok(entries
            .entry((environment, issuer.clone()))
            .or_default()
            .clone())
    }

    /// Pinned metadata for the configured issuer (cached under the same freshness rules).
    pub fn metadata(
        &self,
        environment: AuthEnvironment,
        issuer: &Issuer,
    ) -> Result<ProviderMetadata, LoginError> {
        let shared = self.entry(environment, issuer)?;
        let mut entry = shared.lock().map_err(|_| LoginError::Unavailable)?;
        let now = self.clock.now();
        self.metadata_locked(environment, issuer, &mut entry, now)
            .map_err(LoginError::from)
    }

    fn metadata_locked(
        &self,
        environment: AuthEnvironment,
        issuer: &Issuer,
        entry: &mut IssuerEntry,
        now: UnixTime,
    ) -> Result<ProviderMetadata, KeyLookupError> {
        if now < entry.metadata_fresh_until {
            if let Some(metadata) = &entry.metadata {
                return Ok(metadata.clone());
            }
        }
        let mut request = OutboundRequest::get(
            format!("{}{DISCOVERY_PATH}", issuer.as_str()),
            MAX_DOCUMENT_BYTES,
        );
        if let (Some(_), Some(etag)) = (&entry.metadata, &entry.metadata_etag) {
            request
                .headers
                .push((String::from("if-none-match"), etag.clone()));
        }
        let Ok(response) = self.backchannel.send(&request) else {
            entry.clear_metadata();
            emit(environment, "unavailable");
            return Err(KeyLookupError::Unavailable);
        };
        let result = match (response.status, entry.metadata.clone()) {
            (304, Some(metadata)) => Ok(metadata),
            (200, _) => parse_metadata(issuer, &response.body),
            _ => Err(KeyLookupError::Unavailable),
        };
        match result {
            Ok(metadata) => {
                let policy = cache_policy(&response, now);
                if policy.no_store {
                    entry.clear_metadata();
                } else {
                    if response.status == 200 {
                        entry.metadata_etag = etag_of(&response);
                    }
                    entry.metadata = Some(metadata.clone());
                    entry.metadata_fresh_until = policy.fresh_until;
                }
                Ok(metadata)
            }
            Err(error) => {
                entry.clear_metadata();
                emit(environment, "unavailable");
                Err(error)
            }
        }
    }

    fn refresh_keys(
        &self,
        environment: AuthEnvironment,
        issuer: &Issuer,
        entry: &mut IssuerEntry,
        now: UnixTime,
    ) -> Result<(), KeyLookupError> {
        let metadata = self.metadata_locked(environment, issuer, entry, now)?;
        let mut request = OutboundRequest::get(metadata.jwks_uri, MAX_DOCUMENT_BYTES);
        if let (true, true, Some(etag)) = (entry.keys_loaded, entry.keys_reusable, &entry.jwks_etag)
        {
            request
                .headers
                .push((String::from("if-none-match"), etag.clone()));
        }
        let Ok(response) = self.backchannel.send(&request) else {
            emit(environment, "unavailable");
            return Err(KeyLookupError::Unavailable);
        };
        match response.status {
            304 if entry.keys_loaded && entry.keys_reusable => {
                let policy = cache_policy(&response, now);
                if policy.no_store {
                    entry.jwks_etag = None;
                    entry.keys_reusable = false;
                }
                entry.keys_fresh_until = policy.fresh_until;
                emit(environment, "not_modified");
                Ok(())
            }
            200 => {
                let Ok((keys, ambiguous)) = parse_jwks(&response.body) else {
                    emit(environment, "unavailable");
                    return Err(KeyLookupError::Unavailable);
                };
                let policy = cache_policy(&response, now);
                entry.keys = keys;
                entry.ambiguous = ambiguous;
                entry.keys_loaded = true;
                entry.keys_reusable = !policy.no_store;
                entry.jwks_etag = if policy.no_store {
                    None
                } else {
                    etag_of(&response)
                };
                entry.keys_fresh_until = policy.fresh_until;
                emit(environment, "refreshed");
                Ok(())
            }
            _ => {
                emit(environment, "unavailable");
                Err(KeyLookupError::Unavailable)
            }
        }
    }

    fn is_denied(
        &self,
        environment: AuthEnvironment,
        issuer: &Issuer,
        kid: &str,
    ) -> Result<bool, KeyLookupError> {
        let denylist = self
            .denylist
            .lock()
            .map_err(|_| KeyLookupError::Unavailable)?;
        Ok(denylist.contains(&(environment, issuer.clone(), kid.to_owned())))
    }

    /// Exactly one compatible ES256 P-256 key for `kid`, or a reason it is unusable.
    pub fn signing_key(
        &self,
        environment: AuthEnvironment,
        issuer: &Issuer,
        kid: &str,
    ) -> Result<Es256PublicKey, KeyLookupError> {
        let result = self.lookup(environment, issuer, kid);
        match &result {
            Ok(_) => emit(environment, "accepted"),
            Err(error) => emit(environment, error.as_str()),
        }
        result
    }

    fn lookup(
        &self,
        environment: AuthEnvironment,
        issuer: &Issuer,
        kid: &str,
    ) -> Result<Es256PublicKey, KeyLookupError> {
        if self.is_denied(environment, issuer, kid)? {
            return Err(KeyLookupError::Denied);
        }
        let shared = self.entry(environment, issuer)?;
        let mut entry = shared.lock().map_err(|_| KeyLookupError::Unavailable)?;
        let now = self.clock.now();
        if !entry.keys_loaded || now >= entry.keys_fresh_until {
            // Cold or stale: refresh, and never fall back to stale keys on failure.
            if let Err(error) = self.refresh_keys(environment, issuer, &mut entry, now) {
                entry.clear_keys();
                return Err(error);
            }
        } else if !entry.keys.contains_key(kid) && !entry.ambiguous.contains(kid) {
            let throttled = entry.last_unknown_kid_refresh.is_some_and(|last| {
                now.secs()
                    < last
                        .secs()
                        .saturating_add(UNKNOWN_KID_REFRESH_INTERVAL_SECS)
            });
            if throttled {
                return Err(KeyLookupError::RateLimited);
            }
            entry.last_unknown_kid_refresh = Some(now);
            self.refresh_keys(environment, issuer, &mut entry, now)?;
        }
        let key = if entry.ambiguous.contains(kid) {
            Err(KeyLookupError::Ambiguous)
        } else {
            entry
                .keys
                .get(kid)
                .cloned()
                .ok_or(KeyLookupError::UnknownKey)
        };
        if !entry.keys_reusable {
            entry.clear_keys();
        }
        let key = key?;
        drop(entry);
        if self.is_denied(environment, issuer, kid)? {
            return Err(KeyLookupError::Denied);
        }
        Ok(key)
    }

    /// Emergency denylist: effective immediately, and the key is evicted from the cache.
    pub fn deny_kid(&self, environment: AuthEnvironment, issuer: &Issuer, kid: &str) {
        self.denylist
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert((environment, issuer.clone(), kid.to_owned()));
        if let Ok(shared) = self.entry(environment, issuer) {
            let mut entry = shared
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            entry.keys.remove(kid);
        }
        emit(environment, "denied");
    }

    /// Currently cached, usable key ids (sorted), for operations and tests.
    pub fn cached_kids(&self, environment: AuthEnvironment, issuer: &Issuer) -> Vec<String> {
        let Ok(shared) = self.entry(environment, issuer) else {
            return Vec::new();
        };
        let entry = shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut kids: Vec<String> = entry.keys.keys().cloned().collect();
        kids.sort();
        kids
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response(cache_control: Option<&str>) -> OutboundResponse {
        OutboundResponse {
            status: 200,
            headers: cache_control
                .map(|value| vec![(String::from("cache-control"), value.to_owned())])
                .unwrap_or_default(),
            body: Vec::new(),
        }
    }

    #[test]
    fn freshness_honors_no_store_shorter_max_age_and_the_cap() {
        let now = UnixTime(1_000);
        assert_eq!(
            cache_policy(&response(None), now),
            CachePolicy {
                fresh_until: now.plus(MAX_CACHE_TTL_SECS),
                no_store: false,
            }
        );
        assert_eq!(
            cache_policy(&response(Some("no-store")), now),
            CachePolicy {
                fresh_until: now,
                no_store: true,
            }
        );
        assert_eq!(
            cache_policy(&response(Some("private, no-cache")), now),
            CachePolicy {
                fresh_until: now,
                no_store: false,
            }
        );
        assert_eq!(
            cache_policy(&response(Some("max-age=60")), now),
            CachePolicy {
                fresh_until: now.plus(60),
                no_store: false,
            }
        );
        assert_eq!(
            cache_policy(&response(Some("public, max-age=86400")), now),
            CachePolicy {
                fresh_until: now.plus(MAX_CACHE_TTL_SECS),
                no_store: false,
            }
        );
        assert_eq!(
            cache_policy(&response(Some("max-age=abc")), now),
            CachePolicy {
                fresh_until: now,
                no_store: false,
            }
        );
        let multi = OutboundResponse {
            status: 200,
            headers: vec![
                (String::from("cache-control"), String::from("max-age=300")),
                (String::from("cache-control"), String::from("no-store")),
            ],
            body: Vec::new(),
        };
        assert_eq!(
            cache_policy(&multi, now),
            CachePolicy {
                fresh_until: now,
                no_store: true,
            }
        );
    }

    #[test]
    fn endpoints_must_stay_under_the_pinned_issuer() {
        let issuer = Issuer::registered(AuthEnvironment::Qa);
        assert!(pinned_endpoint(&issuer, "https://auth.qa.hamzalabs.dev/token").is_some());
        for bad in [
            "https://auth.qa.hamzalabs.dev.evil.example/token",
            "https://auth.qa.hamzalabs.dev:8443/token",
            "https://evil.example/token",
            "http://auth.qa.hamzalabs.dev/token",
            "https://auth.qa.hamzalabs.dev/",
            "https://auth.qa.hamzalabs.dev/token?x=1",
            "https://auth.qa.hamzalabs.dev/token#x",
            "https://auth.qa.hamzalabs.dev/../token",
            "https://auth.qa.hamzalabs.dev//evil.example/token",
            "https://auth.qa.hamzalabs.dev/%2e%2e/token",
            "https://auth.qa.hamzalabs.dev@evil.example/token",
        ] {
            assert!(pinned_endpoint(&issuer, bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn jwks_bounds_and_ambiguity() {
        let too_many = serde_json::json!({
            "keys": (0..=MAX_JWKS_KEYS).map(|index| serde_json::json!({"kid": index.to_string()})).collect::<Vec<_>>()
        });
        assert_eq!(
            parse_jwks(too_many.to_string().as_bytes()).unwrap_err(),
            KeyLookupError::Unavailable
        );
        let oversized = vec![b' '; MAX_DOCUMENT_BYTES + 1];
        assert!(parse_jwks(&oversized).is_err());
        assert!(parse_jwks(b"[]").is_err());
        let duplicate = serde_json::json!({"keys": [{"kid": "a"}, {"kid": "a"}, {"kid": "b"}]});
        let (keys, ambiguous) = parse_jwks(duplicate.to_string().as_bytes()).unwrap();
        assert!(keys.is_empty());
        assert!(ambiguous.contains("a"));
        assert!(!ambiguous.contains("b"));
    }
}
