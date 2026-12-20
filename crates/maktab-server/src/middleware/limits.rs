//! Regional rate limits and parse-job concurrency.
//!
//! Limits are token buckets that start full and hold one minute of refill. A request
//! charges **every** applicable dimension in one atomic step before any expensive work:
//! either all buckets pay or none does. Time is the authoritative regional clock, never a
//! client value. Unused reservations are returned on cancellation.
//!
//! * A throttled request gets `429` with `Retry-After` in whole seconds.
//! * An unreachable quota store fails closed with `503`. Nothing is waved through.
//! * A share of the API buckets is reserved for logout and revocation, so a flood cannot
//!   stop a user from ending a session.
//! * Source identifiers (peer addresses, subjects, devices) are stored only as HMAC
//!   digests under a rotating regional key. The peer address comes from the trusted
//!   regional ingress connection; client-supplied forwarding headers are never read.
//! * Concurrent unreleased parse jobs are limited separately from request frequency, and
//!   a stranded lease expires on its own.
//!
//! Challenge budgets apply only to Maktab-controlled challenges. Upstream password and
//! one-time-code attempts stay under the issuer's controls.

use crate::clock::Clock;
use crate::upload::telemetry::{self, UploadTrace};
use maktab_crypto::kdf::{hkdf_sha256, source_digest, DataKey};
use maktab_crypto::SecretBytes;
use maktab_protocol::auth::UnixTime;
use maktab_protocol::upload::{
    LimitDimension, UploadErrorCode, UploadOutcome, UploadReason, MAX_ACTIVE_JOBS_PER_TENANT,
};
use maktab_protocol::{ActorId, HomeRegion, TenantId};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use uuid::Uuid;
use zeroize::Zeroizing;

/// Bucket units per token: one token refills in `60_000 / per_minute` milliseconds.
const UNITS_PER_TOKEN: u64 = 60_000;
/// `Retry-After` when a request can never fit its bucket, and for store outages.
pub const MAX_RETRY_AFTER_SECS: u64 = 60;
const SOURCE_KEY_LABEL: &[u8] = b"maktab.limits.source.v1";
/// Most buckets the in-memory store keeps. A bucket that is full again carries no
/// information and is dropped, so only subjects seen in the last minute count. At the
/// cap the store fails closed (`503`) instead of growing.
pub const MAX_BUCKETS: usize = 100_000;

/// The part of a peer address that is rate limited. An IPv4 address (4 octets, or an
/// IPv4-mapped IPv6 address) is limited as it is. An IPv6 address is limited by its /64
/// network: one subscriber holds a whole /64, so limiting single addresses would limit
/// nobody. Anything else is used unchanged.
pub fn peer_network(peer: &[u8]) -> &[u8] {
    const V4_MAPPED: [u8; 12] = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xff];
    match peer.len() {
        16 if peer[..12] == V4_MAPPED => &peer[12..],
        16 => &peer[..8],
        _ => peer,
    }
}

/// One bucket: a dimension and the keyed digest of who it limits.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct BucketKey {
    pub dimension: LimitDimension,
    pub subject: [u8; 32],
}

/// A cost against one bucket.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Charge {
    pub key: BucketKey,
    pub cost: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum QuotaError {
    /// At least one bucket cannot pay. Nothing was charged.
    Throttled { retry_after_secs: u64 },
    /// The regional quota store is unreachable. Fail closed.
    Unavailable,
}

impl QuotaError {
    pub const fn code(self) -> UploadErrorCode {
        match self {
            Self::Throttled { .. } => UploadErrorCode::RateLimited,
            Self::Unavailable => UploadErrorCode::Unavailable,
        }
    }

    /// Whole seconds for the `Retry-After` header.
    pub const fn retry_after_secs(self) -> u64 {
        match self {
            Self::Throttled { retry_after_secs } => retry_after_secs,
            Self::Unavailable => crate::drive::version_api::RETRY_AFTER_SECS,
        }
    }
}

/// Atomic regional bucket and lease storage shared by every replica.
pub trait QuotaStore: Send + Sync {
    /// Charge every bucket or none. `priority` may also spend the reserved share.
    fn charge(&self, now_ms: u64, charges: &[Charge], priority: bool) -> Result<(), QuotaError>;
    /// Return unused tokens. A bucket never holds more than its capacity.
    fn refund(&self, now_ms: u64, charges: &[Charge]) -> Result<(), QuotaError>;
    /// Take one of the tenant's concurrent job slots until `lease_until`.
    fn acquire_job(
        &self,
        now: UnixTime,
        tenant: TenantId,
        job: Uuid,
        lease_until: UnixTime,
    ) -> Result<(), QuotaError>;
    fn release_job(&self, tenant: TenantId, job: Uuid) -> Result<(), QuotaError>;
    /// Unexpired job leases of one tenant.
    fn active_jobs(&self, now: UnixTime, tenant: TenantId) -> Result<usize, QuotaError>;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Bucket {
    /// Level in units of `1 / UNITS_PER_TOKEN` tokens.
    level: u64,
    updated_ms: u64,
}

const fn capacity(dimension: LimitDimension) -> u64 {
    dimension.per_minute() * UNITS_PER_TOKEN
}

impl Bucket {
    fn refilled(self, dimension: LimitDimension, now_ms: u64) -> Self {
        // A replica whose clock is behind never drains or rewinds a bucket.
        let elapsed = now_ms.saturating_sub(self.updated_ms);
        Self {
            level: self
                .level
                .saturating_add(elapsed.saturating_mul(dimension.per_minute()))
                .min(capacity(dimension)),
            updated_ms: now_ms.max(self.updated_ms),
        }
    }

    /// Pay `cost` tokens, or report how many milliseconds until it could be paid.
    fn pay(self, dimension: LimitDimension, cost: u64, priority: bool) -> Result<Self, u64> {
        let floor = if priority {
            0
        } else {
            dimension.reserved() * UNITS_PER_TOKEN
        };
        let need = cost.saturating_mul(UNITS_PER_TOKEN);
        let needed_level = need.saturating_add(floor);
        if needed_level > capacity(dimension) {
            return Err(MAX_RETRY_AFTER_SECS * 1_000);
        }
        if self.level >= needed_level {
            Ok(Self {
                level: self.level - need,
                ..self
            })
        } else {
            Err((needed_level - self.level).div_ceil(dimension.per_minute()))
        }
    }
}

#[derive(Default)]
struct QuotaState {
    buckets: HashMap<BucketKey, Bucket>,
    jobs: HashMap<(TenantId, Uuid), UnixTime>,
    unavailable: bool,
}

/// Lock-protected in-memory quota store. One instance shared by several limiters behaves
/// like one regional store shared by several replicas.
#[derive(Default)]
pub struct InMemoryQuotaStore {
    state: Mutex<QuotaState>,
}

impl InMemoryQuotaStore {
    pub fn new() -> Self {
        Self::default()
    }

    fn admin(&self) -> MutexGuard<'_, QuotaState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn lock(&self) -> Result<MutexGuard<'_, QuotaState>, QuotaError> {
        let state = self.admin();
        if state.unavailable {
            return Err(QuotaError::Unavailable);
        }
        Ok(state)
    }

    pub fn set_unavailable(&self, unavailable: bool) {
        self.admin().unavailable = unavailable;
    }

    pub fn bucket_count(&self) -> usize {
        self.admin().buckets.len()
    }
}

/// Store `bucket`, or forget it when it is full again: a missing bucket reads as full.
fn keep(state: &mut QuotaState, key: BucketKey, bucket: Bucket) {
    if bucket.level >= capacity(key.dimension) {
        state.buckets.remove(&key);
    } else {
        state.buckets.insert(key, bucket);
    }
}

fn current(state: &QuotaState, key: &BucketKey, now_ms: u64) -> Bucket {
    state
        .buckets
        .get(key)
        .copied()
        .unwrap_or(Bucket {
            level: capacity(key.dimension),
            updated_ms: now_ms,
        })
        .refilled(key.dimension, now_ms)
}

impl QuotaStore for InMemoryQuotaStore {
    fn charge(&self, now_ms: u64, charges: &[Charge], priority: bool) -> Result<(), QuotaError> {
        let mut state = self.lock()?;
        let mut paid: HashMap<BucketKey, Bucket> = HashMap::new();
        let mut wait_ms = 0u64;
        for charge in charges {
            let bucket = paid
                .get(&charge.key)
                .copied()
                .unwrap_or_else(|| current(&state, &charge.key, now_ms));
            match bucket.pay(charge.key.dimension, charge.cost, priority) {
                Ok(bucket) => {
                    paid.insert(charge.key, bucket);
                }
                Err(needed_ms) => wait_ms = wait_ms.max(needed_ms),
            }
        }
        if wait_ms > 0 {
            return Err(QuotaError::Throttled {
                retry_after_secs: wait_ms.div_ceil(1_000).clamp(1, MAX_RETRY_AFTER_SECS),
            });
        }
        let added = paid
            .keys()
            .filter(|key| !state.buckets.contains_key(*key))
            .count();
        if state.buckets.len().saturating_add(added) > MAX_BUCKETS {
            // Drop every bucket that has refilled, then fail closed if that is not enough.
            state.buckets.retain(|key, bucket| {
                bucket.refilled(key.dimension, now_ms).level < capacity(key.dimension)
            });
            let added = paid
                .keys()
                .filter(|key| !state.buckets.contains_key(*key))
                .count();
            if state.buckets.len().saturating_add(added) > MAX_BUCKETS {
                return Err(QuotaError::Unavailable);
            }
        }
        for (key, bucket) in paid {
            keep(&mut state, key, bucket);
        }
        Ok(())
    }

    fn refund(&self, now_ms: u64, charges: &[Charge]) -> Result<(), QuotaError> {
        let mut state = self.lock()?;
        for charge in charges {
            let dimension = charge.key.dimension;
            let mut bucket = current(&state, &charge.key, now_ms);
            bucket.level = bucket
                .level
                .saturating_add(charge.cost.saturating_mul(UNITS_PER_TOKEN))
                .min(capacity(dimension));
            keep(&mut state, charge.key, bucket);
        }
        Ok(())
    }

    fn acquire_job(
        &self,
        now: UnixTime,
        tenant: TenantId,
        job: Uuid,
        lease_until: UnixTime,
    ) -> Result<(), QuotaError> {
        let mut state = self.lock()?;
        // Stranded leases expire on their own.
        state.jobs.retain(|_, until| now < *until);
        let held = state.jobs.contains_key(&(tenant, job));
        let active = state
            .jobs
            .keys()
            .filter(|(owner, _)| *owner == tenant)
            .count();
        if !held && active >= MAX_ACTIVE_JOBS_PER_TENANT {
            let soonest = state
                .jobs
                .iter()
                .filter(|((owner, _), _)| *owner == tenant)
                .map(|(_, until)| until.secs().saturating_sub(now.secs()))
                .min()
                .unwrap_or(1);
            return Err(QuotaError::Throttled {
                retry_after_secs: soonest.clamp(1, MAX_RETRY_AFTER_SECS),
            });
        }
        state.jobs.insert((tenant, job), lease_until);
        Ok(())
    }

    fn release_job(&self, tenant: TenantId, job: Uuid) -> Result<(), QuotaError> {
        self.lock()?.jobs.remove(&(tenant, job));
        Ok(())
    }

    fn active_jobs(&self, now: UnixTime, tenant: TenantId) -> Result<usize, QuotaError> {
        let state = self.lock()?;
        Ok(state
            .jobs
            .iter()
            .filter(|((owner, _), until)| *owner == tenant && now < **until)
            .count())
    }
}

/// Tokens reserved for one upload. Returned through [`Limiter::return_upload`] when the
/// upload is cancelled or receives fewer bytes than declared.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct UploadReservation {
    pub tenant: TenantId,
    pub actor: ActorId,
    pub bytes: u64,
}

/// The regional limiter. Cheap to clone; every replica shares the same [`QuotaStore`].
#[derive(Clone)]
pub struct Limiter {
    region: HomeRegion,
    store: Arc<dyn QuotaStore>,
    clock: Arc<dyn Clock>,
    source_key: Arc<DataKey>,
}

impl Limiter {
    /// `key_epoch` selects the rotating source-identifier key derived from `root`.
    pub fn new(
        region: HomeRegion,
        store: Arc<dyn QuotaStore>,
        clock: Arc<dyn Clock>,
        root: &SecretBytes,
        key_epoch: u64,
    ) -> Option<Self> {
        if root.len() < maktab_crypto::secret::MIN_ROOT_SECRET_BYTES {
            return None;
        }
        // The label, the region and the epoch separate this key from every other key
        // derived from the same root. The root is uniformly random, so no salt is used.
        let mut info = Vec::from(SOURCE_KEY_LABEL);
        info.extend_from_slice(region.as_str().as_bytes());
        info.extend_from_slice(&key_epoch.to_be_bytes());
        let mut key = Zeroizing::new([0u8; 32]);
        hkdf_sha256(root.expose(), &[], &info, &mut key[..]).ok()?;
        Some(Self {
            region,
            store,
            clock,
            source_key: Arc::new(key),
        })
    }

    /// Bucket of `identifier` in one dimension. Only the keyed digest is kept.
    pub fn bucket(&self, dimension: LimitDimension, identifier: &[u8]) -> BucketKey {
        BucketKey {
            dimension,
            subject: source_digest(&self.source_key, dimension.as_str(), identifier),
        }
    }

    fn charge(
        &self,
        tenant: Option<TenantId>,
        charges: &[Charge],
        priority: bool,
    ) -> Result<(), QuotaError> {
        let _span = tracing::info_span!("quota.charge").entered();
        let result = self.store.charge(self.clock.now_ms(), charges, priority);
        if let Err(error) = result {
            let trace = UploadTrace::tenant(self.region, tenant);
            match error {
                QuotaError::Throttled { .. } => {
                    telemetry::quota(&trace, UploadOutcome::Throttled, UploadReason::Quota);
                }
                QuotaError::Unavailable => {
                    telemetry::quota(&trace, UploadOutcome::Unavailable, UploadReason::Store);
                }
            }
        }
        result
    }

    fn one(&self, dimension: LimitDimension, identifier: &[u8], cost: u64) -> Charge {
        Charge {
            key: self.bucket(dimension, identifier),
            cost,
        }
    }

    /// One authenticated API call: the actor and the tenant bucket both pay. `priority`
    /// is for logout and revocation only and may use the reserved share.
    pub fn api_call(
        &self,
        tenant: TenantId,
        actor: ActorId,
        priority: bool,
    ) -> Result<(), QuotaError> {
        self.charge(
            Some(tenant),
            &[
                self.one(LimitDimension::ApiActor, actor.0.as_bytes(), 1),
                self.one(LimitDimension::ApiTenant, tenant.0.as_bytes(), 1),
            ],
            priority,
        )
    }

    /// One login start. `peer` is the address octets of the ingress connection and `org`
    /// the organization hint; both are kept only as keyed digests. An IPv6 peer is
    /// limited by its /64 network ([`peer_network`]).
    pub fn login_start(&self, peer: &[u8], org: &[u8]) -> Result<(), QuotaError> {
        self.charge(
            None,
            &[
                self.one(LimitDimension::LoginStartSource, peer_network(peer), 1),
                self.one(LimitDimension::LoginStartOrg, org, 1),
            ],
            false,
        )
    }

    /// One failed Maktab-controlled challenge.
    pub fn challenge_failure(&self, transaction: &[u8], subject: &[u8]) -> Result<(), QuotaError> {
        self.charge(
            None,
            &[
                self.one(LimitDimension::ChallengeFailureTransaction, transaction, 1),
                self.one(LimitDimension::ChallengeFailureSubject, subject, 1),
            ],
            false,
        )
    }

    /// One token refresh of a device.
    pub fn refresh(&self, device: &[u8]) -> Result<(), QuotaError> {
        self.charge(
            None,
            &[self.one(LimitDimension::RefreshDevice, device, 1)],
            false,
        )
    }

    fn upload_charges(&self, reservation: &UploadReservation, starts: u64) -> Vec<Charge> {
        let actor = reservation.actor.0;
        let tenant = reservation.tenant.0;
        let mut charges = vec![
            self.one(
                LimitDimension::UploadBytesActor,
                actor.as_bytes(),
                reservation.bytes,
            ),
            self.one(
                LimitDimension::UploadBytesTenant,
                tenant.as_bytes(),
                reservation.bytes,
            ),
        ];
        if starts > 0 {
            charges.push(self.one(LimitDimension::UploadStartActor, actor.as_bytes(), starts));
        }
        charges
    }

    /// Reserve one upload start and its declared bytes before anything is buffered.
    pub fn reserve_upload(
        &self,
        tenant: TenantId,
        actor: ActorId,
        bytes: u64,
    ) -> Result<UploadReservation, QuotaError> {
        let reservation = UploadReservation {
            tenant,
            actor,
            bytes,
        };
        self.charge(Some(tenant), &self.upload_charges(&reservation, 1), false)?;
        Ok(reservation)
    }

    /// Return `unused` reserved bytes (cancellation, rejection before receipt).
    pub fn return_upload(
        &self,
        reservation: &UploadReservation,
        unused: u64,
    ) -> Result<(), QuotaError> {
        let returned = UploadReservation {
            bytes: unused.min(reservation.bytes),
            ..*reservation
        };
        self.store
            .refund(self.clock.now_ms(), &self.upload_charges(&returned, 0))
    }

    /// Take a concurrent parse-job slot of the tenant.
    pub fn acquire_job(
        &self,
        tenant: TenantId,
        job: Uuid,
        lease_until: UnixTime,
    ) -> Result<(), QuotaError> {
        let result = self
            .store
            .acquire_job(self.clock.now(), tenant, job, lease_until);
        if let Err(error) = result {
            let trace = UploadTrace::tenant(self.region, Some(tenant));
            let (outcome, reason) = match error {
                QuotaError::Throttled { .. } => (UploadOutcome::Throttled, UploadReason::Lease),
                QuotaError::Unavailable => (UploadOutcome::Unavailable, UploadReason::Store),
            };
            telemetry::quota(&trace, outcome, reason);
        }
        result
    }

    pub fn release_job(&self, tenant: TenantId, job: Uuid) -> Result<(), QuotaError> {
        self.store.release_job(tenant, job)
    }

    pub fn active_jobs(&self, tenant: TenantId) -> Result<usize, QuotaError> {
        self.store.active_jobs(self.clock.now(), tenant)
    }
}

impl core::fmt::Debug for Limiter {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Limiter")
            .field("region", &self.region)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bucket_starts_full_refills_linearly_and_keeps_its_reserve() {
        let dimension = LimitDimension::ApiActor;
        let full = Bucket {
            level: capacity(dimension),
            updated_ms: 0,
        };
        // 270 ordinary calls fit; the last 30 tokens are reserved.
        let mut bucket = full;
        for _ in 0..270 {
            bucket = bucket.pay(dimension, 1, false).unwrap();
        }
        // One token refills in 200 ms at 300 per minute.
        assert_eq!(bucket.pay(dimension, 1, false), Err(200));
        for _ in 0..30 {
            bucket = bucket.pay(dimension, 1, true).unwrap();
        }
        assert_eq!(bucket.level, 0);
        assert_eq!(bucket.pay(dimension, 1, true), Err(200));
        let later = bucket.refilled(dimension, 60_000);
        assert_eq!(later.level, capacity(dimension));
        let half = bucket.refilled(dimension, 30_000);
        assert_eq!(half.level, capacity(dimension) / 2);
        // A clock that runs backwards changes nothing.
        let behind = half.refilled(dimension, 10_000);
        assert_eq!((behind.level, behind.updated_ms), (half.level, 30_000));
        // A cost above the capacity can never be paid.
        assert_eq!(
            full.pay(dimension, 301, true),
            Err(MAX_RETRY_AFTER_SECS * 1_000)
        );
    }
}
