//! S04-05 regional rate limits: atomic multi-dimension token buckets shared by every
//! replica, driven by virtual time.

#![cfg(not(target_arch = "wasm32"))]

mod storage_support;
mod upload_support;

use maktab_crypto::{OsRandom, SecretBytes, SecureRandom};
use maktab_protocol::auth::UnixTime;
use maktab_protocol::upload::{
    Engine, Intake, LimitDimension, UploadErrorCode, UploadId, JOB_LEASE_SECS,
};
use maktab_protocol::{ActorId, HomeRegion, TenantId};
use maktab_server::clock::{Clock, ManualClock};
use maktab_server::http::{Method, RequestHead};
use maktab_server::middleware::limits::{
    peer_network, BucketKey, Charge, InMemoryQuotaStore, Limiter, QuotaError, QuotaStore,
    MAX_BUCKETS, MAX_RETRY_AFTER_SECS,
};
use maktab_server::upload::handle;
use serde_json::Value;
use std::sync::Arc;
use storage_support::id;
use upload_support::Pipeline;

const MIB: u64 = 1024 * 1024;

fn throttled(retry_after_secs: u64) -> Result<(), QuotaError> {
    Err(QuotaError::Throttled { retry_after_secs })
}

fn pipeline() -> Pipeline {
    Pipeline::new(HomeRegion::MeKsa)
}

fn someone() -> (TenantId, ActorId) {
    (TenantId(id()), ActorId(id()))
}

#[test]
fn replicas_share_one_bucket_and_logout_keeps_a_reserved_share() {
    let p = pipeline();
    let (tenant, actor) = someone();
    let first = p.limiter.clone();
    let second = p.replica_limiter();
    // 300 calls a minute per actor, a tenth of them reserved: 270 ordinary calls fit,
    // whichever replica serves them.
    for call in 0..270 {
        let replica = [&first, &second][call % 2];
        assert_eq!(replica.api_call(tenant, actor, false), Ok(()), "{call}");
    }
    // One token refills in 200 ms: wait one whole second.
    assert_eq!(first.api_call(tenant, actor, false), throttled(1));
    assert_eq!(second.api_call(tenant, actor, false), throttled(1));
    // A flood cannot stop the user from ending the session.
    for _ in 0..30 {
        assert_eq!(second.api_call(tenant, actor, true), Ok(()));
    }
    assert_eq!(first.api_call(tenant, actor, true), throttled(1));
    // Ordinary calls first have to refill the reserved share: 31 tokens, 6.2 seconds.
    assert_eq!(first.api_call(tenant, actor, false), throttled(7));
    // Another actor of the tenant has their own bucket.
    assert_eq!(first.api_call(tenant, ActorId(id()), false), Ok(()));

    p.world.clock.advance(6);
    assert_eq!(second.api_call(tenant, actor, false), throttled(1));
    p.world.clock.advance(1);
    assert_eq!(second.api_call(tenant, actor, false), Ok(()));
    // A full minute refills the bucket and no more than the bucket.
    p.world.clock.advance(600);
    for call in 0..270 {
        assert_eq!(first.api_call(tenant, actor, false), Ok(()), "{call}");
    }
    assert_eq!(first.api_call(tenant, actor, false), throttled(1));
    let error = QuotaError::Throttled {
        retry_after_secs: 1,
    };
    assert_eq!(error.code(), UploadErrorCode::RateLimited);
    assert_eq!(error.code().http_status(), 429);
    assert_eq!(error.retry_after_secs(), 1);
}

#[test]
fn the_tenant_bucket_limits_all_actors_together() {
    let p = pipeline();
    let tenant = TenantId(id());
    // 3,000 a minute per tenant with 300 reserved: ten busy actors use all of it.
    for _ in 0..10 {
        let actor = ActorId(id());
        for _ in 0..270 {
            assert_eq!(p.limiter.api_call(tenant, actor, false), Ok(()));
        }
    }
    let late = ActorId(id());
    assert_eq!(p.limiter.api_call(tenant, late, false), throttled(1));
    // Their logout still goes through, and another tenant is not affected.
    assert_eq!(p.limiter.api_call(tenant, late, true), Ok(()));
    assert_eq!(p.limiter.api_call(TenantId(id()), late, false), Ok(()));
    p.world.clock.advance(1);
    assert_eq!(p.limiter.api_call(tenant, late, false), Ok(()));
}

#[test]
fn every_dimension_pays_or_none_does() {
    let p = pipeline();
    let (tenant, actor) = someone();
    // Nine one-byte uploads leave one start token and almost all bytes.
    for _ in 0..9 {
        p.limiter.reserve_upload(tenant, actor, 1).unwrap();
    }
    // The byte bucket cannot pay a full minute's worth any more. Had the start bucket
    // been charged anyway, the next small upload would be refused.
    assert_eq!(
        p.limiter.reserve_upload(tenant, actor, 128 * MIB),
        Err(QuotaError::Throttled {
            retry_after_secs: 1
        })
    );
    p.limiter.reserve_upload(tenant, actor, 1).unwrap();
    // Ten starts a minute: one token every six seconds.
    assert_eq!(
        p.limiter.reserve_upload(tenant, actor, 1),
        Err(QuotaError::Throttled {
            retry_after_secs: 6
        })
    );
    p.world.clock.advance(6);
    p.limiter.reserve_upload(tenant, actor, 1).unwrap();

    // More than a bucket ever holds can never be paid.
    let (tenant, actor) = someone();
    assert_eq!(
        p.limiter.reserve_upload(tenant, actor, 128 * MIB + 1),
        Err(QuotaError::Throttled {
            retry_after_secs: MAX_RETRY_AFTER_SECS
        })
    );
    // Returned reservations can be used again, and a bucket never overfills.
    let reservation = p.limiter.reserve_upload(tenant, actor, 128 * MIB).unwrap();
    assert!(p.limiter.reserve_upload(tenant, actor, MIB).is_err());
    p.limiter.return_upload(&reservation, 128 * MIB).unwrap();
    p.limiter.return_upload(&reservation, 128 * MIB).unwrap();
    p.limiter.reserve_upload(tenant, actor, 128 * MIB).unwrap();
    assert!(p.limiter.reserve_upload(tenant, actor, 1).is_err());

    // 512 MiB a minute per tenant across all of its actors.
    let tenant = TenantId(id());
    for _ in 0..4 {
        p.limiter
            .reserve_upload(tenant, ActorId(id()), 128 * MIB)
            .unwrap();
    }
    assert_eq!(
        p.limiter.reserve_upload(tenant, ActorId(id()), 1),
        Err(QuotaError::Throttled {
            retry_after_secs: 1
        })
    );
}

#[test]
fn login_challenge_and_refresh_budgets_refill_on_the_regional_clock() {
    let p = pipeline();
    let limiter = &p.limiter;
    // Ten login starts a minute per source, sixty per organization.
    for _ in 0..10 {
        assert_eq!(limiter.login_start(b"203.0.113.9", b"org-a"), Ok(()));
    }
    assert_eq!(limiter.login_start(b"203.0.113.9", b"org-a"), throttled(6));
    assert_eq!(limiter.login_start(b"203.0.113.9", b"org-b"), throttled(6));
    assert_eq!(limiter.login_start(b"203.0.113.10", b"org-a"), Ok(()));
    p.world.clock.advance(6);
    assert_eq!(limiter.login_start(b"203.0.113.9", b"org-a"), Ok(()));
    assert_eq!(limiter.login_start(b"203.0.113.9", b"org-a"), throttled(6));
    for source in 0u8..6 {
        for _ in 0..10 {
            assert_eq!(
                limiter.login_start(&[198, 51, 100, source], b"org-c"),
                Ok(())
            );
        }
    }
    assert_eq!(
        limiter.login_start(&[198, 51, 100, 77], b"org-c"),
        throttled(1)
    );

    // Five failed Maktab challenges a minute per transaction and per subject.
    for _ in 0..5 {
        assert_eq!(limiter.challenge_failure(b"txn-1", b"subject-1"), Ok(()));
    }
    assert_eq!(
        limiter.challenge_failure(b"txn-1", b"subject-1"),
        throttled(12)
    );
    assert_eq!(
        limiter.challenge_failure(b"txn-2", b"subject-1"),
        throttled(12)
    );
    assert_eq!(
        limiter.challenge_failure(b"txn-1", b"subject-2"),
        throttled(12)
    );
    assert_eq!(limiter.challenge_failure(b"txn-2", b"subject-2"), Ok(()));

    // Twelve refreshes a minute per device.
    for _ in 0..12 {
        assert_eq!(limiter.refresh(b"device-1"), Ok(()));
    }
    assert_eq!(limiter.refresh(b"device-1"), throttled(5));
    assert_eq!(limiter.refresh(b"device-2"), Ok(()));
    p.world.clock.advance(60);
    for _ in 0..12 {
        assert_eq!(limiter.refresh(b"device-1"), Ok(()));
    }
    for _ in 0..5 {
        assert_eq!(limiter.challenge_failure(b"txn-1", b"subject-1"), Ok(()));
    }
}

#[test]
fn a_replica_with_a_slow_clock_neither_refills_nor_rewinds_a_bucket() {
    let p = pipeline();
    let (tenant, actor) = someone();
    let slow_clock = Arc::new(ManualClock::new(UnixTime(p.world.now().secs() - 30)));
    let slow = p.limiter_with(slow_clock.clone(), 1);
    for _ in 0..270 {
        assert_eq!(p.limiter.api_call(tenant, actor, false), Ok(()));
    }
    // The slow replica sees the same empty bucket.
    assert_eq!(slow.api_call(tenant, actor, false), throttled(1));
    slow_clock.advance(29);
    assert_eq!(slow.api_call(tenant, actor, false), throttled(1));
    // Real time passes. The bucket refills once, when a replica with the current time
    // touches it; the slow replica then spends from the same level.
    p.world.clock.advance(60);
    for _ in 0..70 {
        assert_eq!(p.limiter.api_call(tenant, actor, false), Ok(()));
    }
    for _ in 0..200 {
        assert_eq!(slow.api_call(tenant, actor, false), Ok(()));
    }
    assert_eq!(p.limiter.api_call(tenant, actor, false), throttled(1));
    assert_eq!(slow.api_call(tenant, actor, false), throttled(1));
    assert!(slow_clock.now() < p.world.now());
}

#[test]
fn an_unreachable_quota_store_fails_closed() {
    let p = pipeline();
    let (owner, ws, _) = p.world.provision();
    let object = p.new_object(&owner, ws);
    p.quota.set_unavailable(true);
    let down: Result<(), QuotaError> = Err(QuotaError::Unavailable);
    assert_eq!(p.limiter.api_call(owner.tenant, owner.actor, false), down);
    // Not even the reserved share is waved through.
    assert_eq!(p.limiter.api_call(owner.tenant, owner.actor, true), down);
    assert_eq!(p.limiter.login_start(b"203.0.113.9", b"org-a"), down);
    assert_eq!(p.limiter.refresh(b"device-1"), down);
    assert_eq!(p.limiter.challenge_failure(b"txn-1", b"subject-1"), down);
    assert_eq!(QuotaError::Unavailable.code(), UploadErrorCode::Unavailable);
    assert_eq!(QuotaError::Unavailable.retry_after_secs(), 5);

    let refused = p
        .reserve(&owner, ws, object, Engine::Nosos, 64, 1)
        .unwrap_err();
    assert_eq!(refused.code, UploadErrorCode::Unavailable);
    assert_eq!(refused.retry_after_secs, Some(5));
    for state in Intake::all() {
        assert_eq!(p.uploads.count(*state), 0);
    }
    let get = RequestHead::new(Method::Get, format!("/uploads/{}", id()));
    let response = handle(&p.service, &owner, &get, b"");
    assert_eq!(response.head.status, 503);
    assert_eq!(response.head.get("retry-after"), Some("5"));
    let body: Value = serde_json::from_slice(&response.body).unwrap();
    assert_eq!(body["error"], "unavailable");

    p.quota.set_unavailable(false);
    assert_eq!(p.limiter.api_call(owner.tenant, owner.actor, false), Ok(()));
    p.reserve(&owner, ws, object, Engine::Nosos, 64, 1).unwrap();
}

#[test]
fn the_api_answers_429_with_retry_after_and_charges_before_any_work() {
    let p = pipeline();
    let (owner, ws, _) = p.world.provision();
    let object = p.new_object(&owner, ws);
    let get = RequestHead::new(Method::Get, format!("/uploads/{}", id()));
    for _ in 0..270 {
        assert_eq!(handle(&p.service, &owner, &get, b"").head.status, 404);
    }
    let response = handle(&p.service, &owner, &get, b"");
    assert_eq!(response.head.status, 429);
    assert_eq!(response.head.get("retry-after"), Some("1"));
    assert_eq!(
        response.head.get("cache-control"),
        Some("private, no-store")
    );
    let body: Value = serde_json::from_slice(&response.body).unwrap();
    assert_eq!(body["error"], "rate_limited");
    assert!(!body["message"]["en"].as_str().unwrap().is_empty());
    assert!(!body["message"]["ar"].as_str().unwrap().is_empty());
    // A throttled reservation request does no work at all.
    let post = RequestHead::new(Method::Post, format!("/workspaces/{}/uploads", ws.0))
        .with_header("content-type", "application/json")
        .with_header("idempotency-key", "throttled-1");
    let request = format!(
        r#"{{"object_id":"{}","engine":"nosos","expected_bytes":64,"version":1}}"#,
        object.0
    );
    assert_eq!(
        handle(&p.service, &owner, &post, request.as_bytes())
            .head
            .status,
        429
    );
    assert_eq!(p.uploads.count(Intake::Reserved), 0);

    // Upload starts have their own budget: ten a minute per actor.
    p.world.clock.advance(60);
    for _ in 0..10 {
        p.reserve(&owner, ws, object, Engine::Nosos, 64, 1).unwrap();
    }
    let refused = p
        .reserve(&owner, ws, object, Engine::Nosos, 64, 1)
        .unwrap_err();
    assert_eq!(refused.code, UploadErrorCode::RateLimited);
    assert_eq!(refused.retry_after_secs, Some(6));
    assert_eq!(p.uploads.count(Intake::Reserved), 10);
    let unknown = p.service.status(&owner, UploadId(id())).unwrap_err();
    assert_eq!(unknown.code, UploadErrorCode::NotFound);
}

#[test]
fn source_identifiers_are_kept_only_as_keyed_digests() {
    let p = pipeline();
    let peer = b"203.0.113.9 device-serial-51b7";
    let dimension = LimitDimension::LoginStartSource;
    let key = p.limiter.bucket(dimension, peer);
    assert_eq!(key.dimension, dimension);
    assert_ne!(key.subject, [0; 32]);
    assert_ne!(
        key.subject,
        maktab_crypto::sha256(peer),
        "the digest is keyed"
    );
    // Every replica of the region derives the same bucket.
    assert_eq!(p.replica_limiter().bucket(dimension, peer), key);
    // Dimensions, identifiers and key epochs are separated.
    let other = p.limiter.bucket(LimitDimension::RefreshDevice, peer);
    assert_ne!(other.subject, key.subject);
    assert_ne!(
        p.limiter.bucket(dimension, b"203.0.113.10").subject,
        key.subject
    );
    let clock: Arc<dyn Clock> = p.world.clock.clone();
    let rotated = p.limiter_with(clock.clone(), 2);
    assert_ne!(rotated.bucket(dimension, peer).subject, key.subject);
    // The debug form shows no key.
    assert!(!format!("{:?}", p.limiter).contains("key"));

    // A short root secret is refused.
    let quota = Arc::new(InMemoryQuotaStore::new());
    let short = SecretBytes::new(OsRandom.generate(31).unwrap());
    assert!(Limiter::new(HomeRegion::MeKsa, quota, clock, &short, 1).is_none());
}

#[test]
fn concurrent_jobs_are_limited_per_tenant_and_stranded_leases_expire() {
    let p = pipeline();
    let tenant = TenantId(id());
    let neighbour = TenantId(id());
    let now = p.world.now();
    let until = now.plus(JOB_LEASE_SECS);
    let (first, second, third) = (id(), id(), id());
    assert_eq!(p.limiter.acquire_job(tenant, first, until), Ok(()));
    assert_eq!(p.limiter.acquire_job(tenant, second, now.plus(10)), Ok(()));
    // The third job waits for the lease that ends soonest.
    assert_eq!(p.limiter.acquire_job(tenant, third, until), throttled(10));
    assert_eq!(p.limiter.active_jobs(tenant), Ok(2));
    // Renewing a held slot is not a new job, and other tenants have their own slots.
    assert_eq!(p.limiter.acquire_job(tenant, first, until), Ok(()));
    assert_eq!(p.limiter.acquire_job(neighbour, third, until), Ok(()));
    // Releasing frees a slot at once. Releasing twice is harmless.
    assert_eq!(p.limiter.release_job(tenant, second), Ok(()));
    assert_eq!(p.limiter.release_job(tenant, second), Ok(()));
    assert_eq!(p.limiter.acquire_job(tenant, third, until), Ok(()));
    assert_eq!(p.limiter.acquire_job(tenant, second, until), throttled(60));
    // A crashed worker never releases: its lease simply runs out.
    p.world.clock.advance(JOB_LEASE_SECS);
    assert_eq!(p.limiter.active_jobs(tenant), Ok(0));
    let later = p.world.now().plus(JOB_LEASE_SECS);
    assert_eq!(p.limiter.acquire_job(tenant, second, later), Ok(()));
    assert_eq!(p.limiter.active_jobs(tenant), Ok(1));
    // Job slots fail closed like every other quota.
    p.quota.set_unavailable(true);
    assert_eq!(
        p.limiter.acquire_job(tenant, first, later),
        Err(QuotaError::Unavailable)
    );
    assert_eq!(p.limiter.active_jobs(tenant), Err(QuotaError::Unavailable));
}

#[test]
fn the_in_memory_store_forgets_full_buckets_and_fails_closed_at_its_cap() {
    let store = InMemoryQuotaStore::new();
    let one = |subject: u64| {
        let mut bytes = [0u8; 32];
        bytes[..8].copy_from_slice(&subject.to_be_bytes());
        [Charge {
            key: BucketKey {
                dimension: LimitDimension::ApiActor,
                subject: bytes,
            },
            cost: 1,
        }]
    };
    // A bucket that is full again carries no information and is not kept.
    assert_eq!(store.charge(0, &one(0), false), Ok(()));
    assert_eq!(store.bucket_count(), 1);
    assert_eq!(store.refund(0, &one(0)), Ok(()));
    assert_eq!(store.bucket_count(), 0);

    // The store keeps at most MAX_BUCKETS subjects and then refuses new ones (503); it
    // never grows without bound and never lets an unknown subject through uncharged.
    for subject in 0..MAX_BUCKETS as u64 {
        assert_eq!(store.charge(0, &one(subject), false), Ok(()));
    }
    assert_eq!(store.bucket_count(), MAX_BUCKETS);
    assert_eq!(
        store.charge(0, &one(u64::MAX), false),
        Err(QuotaError::Unavailable)
    );
    assert_eq!(QuotaError::Unavailable.code().http_status(), 503);
    // A subject that already has a bucket is still served.
    assert_eq!(store.charge(0, &one(1), false), Ok(()));
    assert_eq!(store.bucket_count(), MAX_BUCKETS);

    // A minute later every bucket has refilled: they are dropped and new subjects fit.
    assert_eq!(store.charge(60_000, &one(u64::MAX), false), Ok(()));
    assert_eq!(store.bucket_count(), 1);
}

#[test]
fn ipv6_sources_are_limited_by_their_64_network() {
    let v6 = |network: u8, host: u8| {
        let mut address = [0u8; 16];
        address[..4].copy_from_slice(&[0x20, 0x01, 0x0d, 0xb8]);
        address[7] = network;
        address[15] = host;
        address
    };
    assert_eq!(peer_network(&v6(1, 1)), &v6(1, 1)[..8]);
    assert_eq!(peer_network(&v6(1, 1)), peer_network(&v6(1, 200)));
    assert_ne!(peer_network(&v6(1, 1)), peer_network(&v6(2, 1)));
    // IPv4, also when it arrives mapped into IPv6, is limited per address.
    let mut mapped = [0u8; 16];
    mapped[10] = 0xff;
    mapped[11] = 0xff;
    mapped[12..].copy_from_slice(&[203, 0, 113, 9]);
    assert_eq!(peer_network(&mapped), &[203, 0, 113, 9]);
    assert_eq!(peer_network(&[203, 0, 113, 9]), &[203, 0, 113, 9]);

    // One subscriber cannot dodge the login limit by walking through its own /64.
    let p = pipeline();
    for host in 0..10 {
        assert_eq!(p.limiter.login_start(&v6(1, host), b"org-a"), Ok(()));
    }
    assert_eq!(p.limiter.login_start(&v6(1, 99), b"org-a"), throttled(6));
    assert_eq!(p.limiter.login_start(&v6(2, 1), b"org-a"), Ok(()));
}
