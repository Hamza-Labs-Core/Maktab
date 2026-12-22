//! S04-05 on PostgreSQL: the Drive upload path behind quarantine, the per-tenant limits
//! under concurrency, the rate buckets and the audit chain, each through its Postgres
//! adapter and the restricted functions of `0606_quarantine_audit.sql`.
//!
//! Every test needs `MAKTAB_TEST_DATABASE_URL` (CI provides a throwaway PostgreSQL) and
//! is skipped without it. All content is synthetic.

#![cfg(not(target_arch = "wasm32"))]

#[path = "support/share_db.rs"]
mod share_db;

use maktab_crypto::audit::checkpoint_bytes;
use maktab_crypto::blob::WorkspaceBlobKeys;
use maktab_crypto::{OsRandom, SecretBytes};
use maktab_protocol::audit::{
    AuditEntryInput, AuditEventCode, AuditHead, AuditOutcome, Checkpoint, PRE_AUTH_TENANT,
};
use maktab_protocol::auth::UnixTime;
use maktab_protocol::drive::{
    BlobId, BlobPurpose, DriveErrorCode, DriveScope, ItemId, VersionId, VersionKind,
};
use maktab_protocol::upload::{Intake, LimitDimension, UploadId, UploadReason};
use maktab_protocol::{HomeRegion, OperationId};
use maktab_server::audit::pg::PgAuditStore;
use maktab_server::audit::{
    Appended, AuditError, AuditStore, CheckpointSigner, LocalCheckpointSigner,
};
use maktab_server::drive::blobs::{StagedBlob, UploadLease, VersionParts};
use maktab_server::drive::trash::{DriveTrashService, PurgeReport};
use maktab_server::drive::tree::{DriveTree, Trash};
use maktab_server::drive::{DriveError, InMemoryRetentionHolds};
use maktab_server::middleware::limits::{BucketKey, Charge, QuotaError, QuotaStore};
use maktab_server::middleware::pg::PgQuotaStore;
use maktab_server::upload::pg::{JobResult, PgIntake};
use maktab_server::worker::budgets::{ScanResult, Scanner, PROFILE_VER};
use postgres::{Client, Transaction};
use share_db::intake::{self, fresh_digest, fresh_uuid, CleanSandbox, CleanScanner};
use share_db::{TestDb, World};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// A scanner that reports one fixed result.
struct FixedScanner(HomeRegion, ScanResult);

impl Scanner for FixedScanner {
    fn region(&self) -> HomeRegion {
        self.0
    }

    fn scan(&self, _bytes: &[u8]) -> ScanResult {
        self.1
    }
}

/// Synthetic bytes with the container signature of a word-processing document.
fn document(tag: &[u8]) -> Vec<u8> {
    [b"PK\x03\x04".as_slice(), tag].concat()
}

struct Derived {
    snapshot: StagedBlob,
    manifest: StagedBlob,
    projection: StagedBlob,
}

fn derived(world: &World, lease: &UploadLease, body: &[u8]) -> Derived {
    let part = |purpose: BlobPurpose, tag: &[u8]| world.stage(lease, purpose, [body, tag].concat());
    Derived {
        snapshot: part(BlobPurpose::Snapshot, b" snapshot"),
        manifest: part(BlobPurpose::Manifest, b" manifest"),
        projection: part(BlobPurpose::Projection, b" projection"),
    }
}

fn parts(
    world: &World,
    lease: &UploadLease,
    head: Option<VersionId>,
    original: StagedBlob,
    rest: &Derived,
) -> VersionParts {
    VersionParts {
        op_id: lease.op_id,
        actor_id: lease.actor_id,
        item_id: lease.item_id,
        version_id: VersionId(world.fresh()),
        expected_head: head,
        kind: if head.is_none() {
            VersionKind::Import
        } else {
            VersionKind::Auto
        },
        restored_from: None,
        frontier: vec![1],
        original,
        snapshot: rest.snapshot.clone(),
        manifest: rest.manifest.clone(),
        projection: rest.projection.clone(),
    }
}

fn commit(world: &World, parts: VersionParts) -> Result<VersionId, DriveError> {
    let version_id = parts.version_id;
    world
        .try_app(|tx| world.uploader().blobs.finalize_version(tx, parts))
        .map(|_| version_id)
}

fn read_original(world: &World, item: ItemId, version: VersionId) -> Vec<u8> {
    world
        .app(|tx| {
            world.uploader().blobs.read_version_blob(
                tx,
                world.owner.actor_id,
                item,
                version,
                BlobPurpose::Original,
            )
        })
        .expect("read original")
        .expose()
        .to_vec()
}

fn count(client: &mut Client, sql: &str, sc: DriveScope) -> i64 {
    client
        .query_one(sql, &[&sc.tenant_id.0, &sc.workspace_id.0])
        .expect("count")
        .get(0)
}

fn sqlstate(error: &postgres::Error) -> Option<&str> {
    error.code().map(|state| state.code())
}

const VERSIONS: &str = "SELECT count(*) FROM versions WHERE tenant_id = $1 AND workspace_id = $2";
const READY_ORIGINALS: &str = "SELECT count(*) FROM blobs \
      WHERE tenant_id = $1 AND workspace_id = $2 AND purpose = 'original' AND state = 'ready'";

#[test]
fn a_drive_upload_cannot_commit_without_a_clean_published_quarantine_upload() {
    let Some(world) = World::new("s0405_gate") else {
        return;
    };
    let sc = world.sc;
    let blobs = &world.uploader().blobs;
    let (mut client, verified) = world.db.connect_app();
    let (mut scanner_db, scanner_login) = intake::connect_scanner(&mut client);
    let mut raw = world.db.connect_superuser();
    let file = world.file(world.root, "report");
    let body = document(b"synthetic report body");

    // 1. No quarantine row at all: the four parts are sealed and stored, and the
    //    database still refuses the version. The upload stays open.
    let lease = world.lease(file, false);
    let rest = derived(&world, &lease, &body);
    let direct = world.stage(&lease, BlobPurpose::Original, body.clone());
    let refused = commit(&world, parts(&world, &lease, None, direct.clone(), &rest)).unwrap_err();
    assert_eq!(refused.code, DriveErrorCode::Conflict);
    assert_eq!(count(&mut raw, VERSIONS, sc), 0);
    assert_eq!(count(&mut raw, READY_ORIGINALS, sc), 0);
    // Not even the owner of the tables can mark the Drive upload committed.
    let forced = raw
        .execute(
            "UPDATE uploads SET state = 'committed' WHERE op_id = $1",
            &[&lease.op_id.0],
        )
        .unwrap_err();
    assert_eq!(sqlstate(&forced), Some("MK409"));

    // 2. Received but not validated: still nothing.
    let upload = intake::quarantine(blobs, &mut client, &verified, sc, &lease, &body);
    let refused = commit(&world, parts(&world, &lease, None, direct.clone(), &rest)).unwrap_err();
    assert_eq!(refused.code, DriveErrorCode::Conflict);

    // 3. The scanner finds something: the upload is rejected and nothing is published.
    let sandbox = CleanSandbox(sc.region);
    let infected = FixedScanner(sc.region, ScanResult::Infected);
    let rejecting = PgIntake {
        blobs,
        scanner: &infected,
        sandbox: &sandbox,
        rng: &OsRandom,
    };
    match rejecting
        .run_one(
            &mut client,
            &verified,
            &mut scanner_db,
            &scanner_login,
            sc,
            upload,
        )
        .expect("job")
    {
        JobResult::Rejected(reason) => assert_eq!(reason, UploadReason::Unsafe),
        other => panic!("an infected upload was not rejected: {other:?}"),
    }
    let status = rejecting
        .status(&mut client, &verified, sc, lease.actor_id, upload)
        .expect("status");
    assert_eq!(status.state, Intake::Rejected);
    let refused = commit(&world, parts(&world, &lease, None, direct, &rest)).unwrap_err();
    assert_eq!(refused.code, DriveErrorCode::Conflict);
    assert_eq!(count(&mut raw, VERSIONS, sc), 0);
    assert_eq!(count(&mut raw, READY_ORIGINALS, sc), 0);

    // 4. A clean upload is published, and only then Drive commits the version with it.
    let lease = world.lease(file, false);
    let rest = derived(&world, &lease, &body);
    let clean = CleanScanner(sc.region);
    let accepting = PgIntake {
        blobs,
        scanner: &clean,
        sandbox: &sandbox,
        rng: &OsRandom,
    };
    let upload = intake::quarantine(blobs, &mut client, &verified, sc, &lease, &body);
    let original = match accepting
        .run_one(
            &mut client,
            &verified,
            &mut scanner_db,
            &scanner_login,
            sc,
            upload,
        )
        .expect("job")
    {
        JobResult::Published { original, version } => {
            assert_eq!(version, 1);
            *original
        }
        other => panic!("a clean upload was not published: {other:?}"),
    };
    let status = accepting
        .status(&mut client, &verified, sc, lease.actor_id, upload)
        .expect("status");
    assert_eq!(status.state, Intake::Published);
    assert_eq!(count(&mut raw, READY_ORIGINALS, sc), 1);
    let first = commit(&world, parts(&world, &lease, None, original, &rest)).expect("commit");
    assert_eq!(read_original(&world, file, first), body);
    assert_eq!(count(&mut raw, VERSIONS, sc), 1);

    // 5. The next version needs its own publication: other bytes that never left
    //    quarantine are refused, and so is the published original at a version it was
    //    not published for under another item.
    let other = document(b"bytes nobody validated");
    let lease = world.lease(file, false);
    let rest = derived(&world, &lease, &other);
    let direct = world.stage(&lease, BlobPurpose::Original, other.clone());
    let refused = commit(&world, parts(&world, &lease, Some(first), direct, &rest)).unwrap_err();
    assert_eq!(refused.code, DriveErrorCode::Conflict);
    assert_eq!(count(&mut raw, VERSIONS, sc), 1);

    let second_file = world.file(world.root, "copy");
    let lease = world.lease(second_file, false);
    let rest = derived(&world, &lease, &body);
    let direct = world.stage(&lease, BlobPurpose::Original, body.clone());
    let refused = commit(&world, parts(&world, &lease, None, direct, &rest)).unwrap_err();
    assert_eq!(
        refused.code,
        DriveErrorCode::Conflict,
        "bytes published for one item do not clear another item"
    );
    assert_eq!(count(&mut raw, VERSIONS, sc), 1);
}

#[test]
fn a_publication_drive_never_commits_is_withdrawn_and_its_version_is_free_again() {
    let Some(world) = World::new("s0405_orphan") else {
        return;
    };
    let sc = world.sc;
    let blobs = &world.uploader().blobs;
    let (mut client, verified) = world.db.connect_app();
    let (mut scanner_db, scanner_login) = intake::connect_scanner(&mut client);
    let mut raw = world.db.connect_superuser();
    let scanner = CleanScanner(sc.region);
    let sandbox = CleanSandbox(sc.region);
    let service = PgIntake {
        blobs,
        scanner: &scanner,
        sandbox: &sandbox,
        rng: &OsRandom,
    };
    let file = world.file(world.root, "report");
    let body = document(b"published and then abandoned");

    let lease = world.lease(file, false);
    let upload = intake::quarantine(blobs, &mut client, &verified, sc, &lease, &body);
    let original = match service
        .run_one(
            &mut client,
            &verified,
            &mut scanner_db,
            &scanner_login,
            sc,
            upload,
        )
        .expect("job")
    {
        JobResult::Published { original, version } => {
            assert_eq!(version, 1);
            *original
        }
        other => panic!("not published: {other:?}"),
    };
    // While Drive may still commit, nothing is taken back.
    assert!(service
        .withdraw_orphans(&mut client, &verified, sc, 10)
        .expect("sweep")
        .is_empty());

    // Drive reaps the upload without a version (its lease ran out).
    raw.execute(
        "UPDATE uploads SET state = 'expired' WHERE op_id = $1",
        &[&lease.op_id.0],
    )
    .expect("reap the Drive upload");
    let withdrawn = service
        .withdraw_orphans(&mut client, &verified, sc, 10)
        .expect("sweep");
    assert_eq!(withdrawn, vec![original.blob_id]);
    let status = service
        .status(&mut client, &verified, sc, lease.actor_id, upload)
        .expect("status");
    assert_eq!(status.state, Intake::Expired);
    assert!(status.withdrawn);
    assert_eq!(
        count(&mut raw, READY_ORIGINALS, sc),
        0,
        "the orphaned original is handed to blob collection"
    );
    assert!(service
        .withdraw_orphans(&mut client, &verified, sc, 10)
        .expect("sweep")
        .is_empty());
    // The withdrawn original admits no version.
    let lease = world.lease(file, false);
    let rest = derived(&world, &lease, &body);
    let refused = commit(&world, parts(&world, &lease, None, original, &rest)).unwrap_err();
    assert_eq!(
        refused.code,
        DriveErrorCode::Unavailable,
        "a blob that is being collected serves no version"
    );
    assert_eq!(count(&mut raw, VERSIONS, sc), 0);

    // The version it held is free: the next upload is published and committed as 1.
    let next = document(b"the upload that replaced it");
    let lease = world.lease(file, false);
    let rest = derived(&world, &lease, &next);
    let upload = intake::quarantine(blobs, &mut client, &verified, sc, &lease, &next);
    let original = match service
        .run_one(
            &mut client,
            &verified,
            &mut scanner_db,
            &scanner_login,
            sc,
            upload,
        )
        .expect("job")
    {
        JobResult::Published { original, version } => {
            assert_eq!(version, 1);
            *original
        }
        other => panic!("not published: {other:?}"),
    };
    let version = commit(&world, parts(&world, &lease, None, original, &rest)).expect("commit");
    assert_eq!(read_original(&world, file, version), next);
}

/// Reserve the intake of one open Drive upload, as the request role, for version 1.
fn reserve_sql(
    tx: &mut Transaction<'_>,
    item: ItemId,
    op: OperationId,
) -> Result<Uuid, postgres::Error> {
    let key = fresh_digest();
    let request = fresh_digest();
    let key: &[u8] = &key;
    let request: &[u8] = &request;
    Ok(tx
        .query_one(
            "SELECT public.quarantine_reserve($1, $2, 'nosos', 10::bigint, 1::bigint, $3, $4, \
                    (SELECT acl_epoch FROM workspaces), $5, $6)",
            &[&item.0, &fresh_uuid(), &key, &request, &fresh_uuid(), &op.0],
        )?
        .get(0))
}

fn lease_sql(tx: &mut Transaction<'_>, upload: UploadId) -> Result<i32, postgres::Error> {
    Ok(tx
        .query_one(
            "SELECT public.quarantine_lease($1, $2, $3)",
            &[&upload.0, &(PROFILE_VER as i32), &fresh_uuid()],
        )?
        .get(0))
}

/// Run `waiter` in a second session while `holder` is still open. The second session
/// must wait for the first (on the per-tenant lock); only then is `holder` committed.
/// `scanner` runs the second session as the scanner login, for the scanner's steps.
fn after_the_holder_commits<T: Send>(
    db: &TestDb,
    sc: DriveScope,
    actor: Uuid,
    scanner: bool,
    holder: Transaction<'_>,
    waiter: impl FnOnce(&mut Transaction<'_>) -> Result<T, postgres::Error> + Send,
) -> Result<T, postgres::Error> {
    let mut other = db.connect_app_raw();
    if scanner {
        other = intake::connect_scanner_raw(&mut other);
    }
    let mut watcher = db.connect_superuser();
    std::thread::scope(|threads| {
        let second = threads.spawn(move || {
            let mut tx = if scanner {
                intake::scanner_tx(&mut other, sc, Some(actor))
            } else {
                intake::request_tx(&mut other, sc, Some(actor))
            };
            let result = waiter(&mut tx);
            if result.is_ok() {
                tx.commit().expect("commit the second session");
            }
            result
        });
        let mut waiting = false;
        for _ in 0..500 {
            let blocked: i64 = watcher
                .query_one(
                    "SELECT count(*) FROM pg_locks l \
                       JOIN pg_database d ON d.oid = l.database \
                      WHERE d.datname = current_database() \
                        AND l.locktype = 'advisory' AND NOT l.granted",
                    &[],
                )
                .expect("lock view")
                .get(0);
            if blocked > 0 {
                waiting = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            waiting,
            "the second session never waited for the per-tenant lock"
        );
        assert!(!second.is_finished());
        holder.commit().expect("commit the first session");
        second.join().expect("second session")
    })
}

#[test]
fn two_sessions_cannot_both_take_the_last_job_slot_or_the_last_upload() {
    let Some(world) = World::new("s0405_limits") else {
        return;
    };
    let sc = world.sc;
    let blobs = &world.uploader().blobs;
    let owner = world.owner.actor_id.0;
    let (mut client, verified) = world.db.connect_app();
    let mut first = world.db.connect_app_raw();
    let mut scanner = intake::connect_scanner_raw(&mut client);
    let mut first_scanner = intake::connect_scanner_raw(&mut client);
    let file = world.file(world.root, "report");
    let body = document(b"limits");

    // Three uploads wait for validation.
    let staged: Vec<UploadId> = (0..3)
        .map(|_| {
            let lease = world.lease(file, false);
            intake::quarantine(blobs, &mut client, &verified, sc, &lease, &body)
        })
        .collect();

    // 1. Two parse jobs per tenant. One slot is taken; the first session takes the last
    //    one and has not committed when the second session asks.
    {
        // The application cannot lease: only the scanner worker takes a job.
        let mut tx = intake::request_tx(&mut client, sc, Some(owner));
        let refused = lease_sql(&mut tx, staged[0]).unwrap_err();
        assert_eq!(sqlstate(&refused), Some("42501"));
        drop(tx);
        let mut tx = intake::scanner_tx(&mut scanner, sc, Some(owner));
        assert_eq!(lease_sql(&mut tx, staged[0]).expect("first job"), 1);
        tx.commit().expect("commit");
    }
    let mut holder = intake::scanner_tx(&mut first_scanner, sc, Some(owner));
    assert_eq!(lease_sql(&mut holder, staged[1]).expect("second job"), 1);
    let third = staged[2];
    let refused = after_the_holder_commits(&world.db, sc, owner, true, holder, move |tx| {
        lease_sql(tx, third)
    })
    .unwrap_err();
    assert_eq!(sqlstate(&refused), Some("MK429"));

    // 2. Thirty-two unfinished uploads per tenant. Thirty-one exist; the first session
    //    reserves the last one and has not committed when the second session asks.
    for _ in 3..31 {
        let lease = world.lease(file, false);
        let mut tx = intake::request_tx(&mut client, sc, Some(owner));
        reserve_sql(&mut tx, file, lease.op_id).expect("reserve");
        tx.commit().expect("commit");
    }
    let last = world.lease(file, false);
    let late = world.lease(file, false);
    let mut holder = intake::request_tx(&mut first, sc, Some(owner));
    reserve_sql(&mut holder, file, last.op_id).expect("the last free upload");
    let late_op = late.op_id;
    let refused = after_the_holder_commits(&world.db, sc, owner, false, holder, move |tx| {
        reserve_sql(tx, file, late_op)
    })
    .unwrap_err();
    assert_eq!(sqlstate(&refused), Some("MK429"));

    let mut raw = world.db.connect_superuser();
    let unfinished: i64 = raw
        .query_one(
            "SELECT count(*) FROM quarantine_uploads WHERE tenant_id = $1 \
                AND state NOT IN ('published', 'rejected', 'expired', 'withdrawn')",
            &[&sc.tenant_id.0],
        )
        .expect("count")
        .get(0);
    assert_eq!(unfinished, 32);
    let live: i64 = raw
        .query_one(
            "SELECT count(*) FROM parse_jobs WHERE tenant_id = $1 AND released_at IS NULL",
            &[&sc.tenant_id.0],
        )
        .expect("count")
        .get(0);
    assert_eq!(live, 2);
}

fn charge(dimension: LimitDimension, subject: [u8; 32], cost: u64) -> Charge {
    Charge {
        key: BucketKey { dimension, subject },
        cost,
    }
}

#[test]
fn rate_buckets_on_postgres_charge_all_or_nothing_and_survive_a_long_idle_period() {
    let Some(world) = World::new("s0405_buckets") else {
        return;
    };
    let sc = world.sc;
    let mut raw = world.db.connect_superuser();
    let store = PgQuotaStore::new(sc.region, world.db.connect_app_raw()).expect("quota store");
    let failures = fresh_digest();
    let one = [charge(LimitDimension::ChallengeFailureSubject, failures, 1)];

    // Five failures a minute, then a wait.
    for _ in 0..5 {
        store.charge(0, &one, false).expect("inside the limit");
    }
    match store.charge(0, &one, false) {
        Err(QuotaError::Throttled { retry_after_secs }) => {
            assert!((1..=12).contains(&retry_after_secs))
        }
        other => panic!("the sixth failure was not throttled: {other:?}"),
    }
    // A request that cannot pay one bucket pays none.
    let api = fresh_digest();
    let both = [charge(LimitDimension::ApiActor, api, 1), one[0]];
    assert!(matches!(
        store.charge(0, &both, false),
        Err(QuotaError::Throttled { .. })
    ));
    store
        .charge(0, &[charge(LimitDimension::ApiActor, api, 270)], false)
        .expect("the API bucket is still full");
    // The reserved share is spent by priority calls only.
    assert!(matches!(
        store.charge(0, &[charge(LimitDimension::ApiActor, api, 2)], false),
        Err(QuotaError::Throttled { .. })
    ));
    store
        .charge(0, &[charge(LimitDimension::ApiActor, api, 2)], true)
        .expect("priority spends the reserve");
    // Returned tokens can be spent again.
    store.refund(0, &one).expect("refund");
    store.charge(0, &one, false).expect("refunded token");

    // A bucket nobody touched for decades is simply full again: the refill is capped at
    // one minute, so the gap cannot overflow and block the bucket for good.
    let tenant = fresh_digest();
    let minute = LimitDimension::UploadBytesTenant.per_minute();
    let whole = [charge(LimitDimension::UploadBytesTenant, tenant, minute)];
    store.charge(0, &whole, false).expect("a minute of bytes");
    assert!(matches!(
        store.charge(0, &whole, false),
        Err(QuotaError::Throttled { .. })
    ));
    let subject: &[u8] = &tenant;
    let moved = raw
        .execute(
            "UPDATE rate_buckets SET updated_ms = 0 \
              WHERE dimension = 'upload_bytes_tenant' AND subject = $1",
            &[&subject],
        )
        .expect("age the bucket");
    assert_eq!(moved, 1);
    store.charge(0, &whole, false).expect("full after the gap");
    assert!(matches!(
        store.charge(0, &whole, false),
        Err(QuotaError::Throttled { .. })
    ));

    // Buckets idle for more than a minute are swept by later charges.
    raw.batch_execute(
        "INSERT INTO rate_buckets (dimension, subject, level, updated_ms) \
         SELECT 'api_tenant', sha256(int4send(i)), 0, 1000 FROM generate_series(1, 40) AS i",
    )
    .expect("idle buckets");
    for _ in 0..4 {
        store.refund(0, &one).expect("refund");
        store.charge(0, &one, false).expect("charge");
    }
    let idle: i64 = raw
        .query_one(
            "SELECT count(*) FROM rate_buckets WHERE dimension = 'api_tenant'",
            &[],
        )
        .expect("count")
        .get(0);
    assert_eq!(idle, 0);

    assert_eq!(
        store
            .active_jobs(UnixTime(0), sc.tenant_id)
            .expect("live jobs"),
        0
    );
}

#[test]
fn the_audit_chain_on_postgres_appends_deduplicates_and_anchors_checkpoints() {
    let Some(world) = World::new("s0405_audit") else {
        return;
    };
    let sc = world.sc;
    let region = sc.region;
    let tenant = sc.tenant_id;
    let mut raw = world.db.connect_superuser();
    let store = PgAuditStore::new(world.db.connect_app_raw(), world.db.connect_signer_raw())
        .expect("audit store");
    assert_eq!(
        store.head(region, tenant).expect("head"),
        AuditHead::GENESIS
    );
    assert_eq!(store.started_ms(region, tenant).expect("start"), None);

    let input = AuditEntryInput {
        tenant,
        actor_id: world.owner.actor_id.0,
        event: AuditEventCode::Access,
        target_id: fresh_uuid(),
        outcome: AuditOutcome::Success,
        op_id: OperationId(fresh_uuid()),
    };
    let first = match store.append(region, &input, 0).expect("append") {
        Appended::New(entry) => entry,
        other => panic!("the first append was not new: {other:?}"),
    };
    assert_eq!(first.record.seq, 1);
    assert_eq!(first.record.prev_hash, AuditHead::GENESIS.hash);
    assert!(first.record.time_ms > 0, "stamped by the database clock");
    // A retry of the same logical event returns the stored record.
    assert_eq!(
        store.append(region, &input, 0).expect("retry"),
        Appended::Duplicate(first)
    );
    let denied = AuditEntryInput {
        event: AuditEventCode::AccessDenied,
        outcome: AuditOutcome::Denied,
        ..input
    };
    let second = match store.append(region, &denied, 0).expect("append") {
        Appended::New(entry) => entry,
        other => panic!("a denial is its own event: {other:?}"),
    };
    assert_eq!(second.record.seq, 2);
    assert_eq!(second.record.prev_hash, first.entry_hash);
    assert!(second.record.time_ms >= first.record.time_ms);

    let head = store.head(region, tenant).expect("head");
    assert_eq!(
        head,
        AuditHead {
            seq: 2,
            hash: second.entry_hash
        }
    );
    assert_eq!(
        store.entries(region, tenant, 0, 10).expect("entries"),
        vec![first, second]
    );
    assert_eq!(
        store.entries(region, tenant, 1, 10).expect("entries"),
        vec![second]
    );
    assert_eq!(
        store.started_ms(region, tenant).expect("start"),
        Some(first.record.time_ms)
    );
    let tenants = store.tenants(region).expect("tenants");
    assert!(tenants.contains(&tenant) && tenants.contains(&PRE_AUTH_TENANT));
    // Nothing of another region is visible through the store.
    let elsewhere = if region == HomeRegion::Eu {
        HomeRegion::Us
    } else {
        HomeRegion::Eu
    };
    assert_eq!(
        store.head(elsewhere, tenant).expect("head"),
        AuditHead::GENESIS
    );

    // A checkpoint names the head, a key valid at its time and the database clock.
    let signer = LocalCheckpointSigner::new(region, "pg", &fresh_digest());
    let public_key = signer.public_key();
    let public_key: &[u8] = &public_key;
    raw.execute(
        "INSERT INTO audit_signing_keys (region, kid, public_key, valid_from_ms, valid_until_ms) \
         VALUES ($1, $2, $3, 0, NULL)",
        &[&region.as_str(), &signer.kid(), &public_key],
    )
    .expect("register the signing key");
    let now_ms: i64 = raw
        .query_one("SELECT public.storage_now_ms()", &[])
        .expect("database clock")
        .get(0);
    let at_ms = u64::try_from(now_ms).expect("clock");
    let sign = |seq: u64, hash: [u8; 32], at_ms: u64| Checkpoint {
        region,
        tenant,
        seq,
        hash,
        at_ms,
        kid: signer.kid(),
        signature: signer
            .sign(&checkpoint_bytes(region, tenant, seq, &hash, at_ms))
            .expect("sign"),
    };
    // A hash that is not the chain's, and a time ahead of the database clock.
    assert_eq!(
        store.put_checkpoint(sign(head.seq, first.entry_hash, at_ms)),
        Err(AuditError::Unavailable)
    );
    assert_eq!(
        store.put_checkpoint(sign(head.seq, head.hash, at_ms + 3_600_000)),
        Err(AuditError::Unavailable)
    );
    let checkpoint = sign(head.seq, head.hash, at_ms);
    store
        .put_checkpoint(checkpoint.clone())
        .expect("checkpoint");
    assert_eq!(
        store.checkpoints(region, tenant).expect("checkpoints"),
        vec![checkpoint]
    );

    // The stored chain cannot be rewritten, not even by the owner of the table.
    let rewrite = raw
        .execute(
            "UPDATE audit_entries SET outcome = 'failed' WHERE tenant_id = $1",
            &[&tenant.0],
        )
        .unwrap_err();
    assert_eq!(sqlstate(&rewrite), Some("MK409"));
}

/// The upload that published the original of `item`.
fn publication(raw: &mut Client, item: ItemId) -> UploadId {
    UploadId(
        raw.query_one(
            "SELECT upload_id FROM quarantine_uploads WHERE item_id = $1 AND state = 'published'",
            &[&item.0],
        )
        .expect("publication")
        .get(0),
    )
}

/// The state of a blob, `None` once its row is gone.
fn blob_state(raw: &mut Client, blob: &[u8; 32]) -> Option<String> {
    raw.query_opt(
        "SELECT state FROM blobs WHERE blob_id = $1",
        &[&blob.as_slice()],
    )
    .expect("blob state")
    .map(|row| row.get(0))
}

const USED_BYTES: &str =
    "SELECT used_bytes FROM workspaces WHERE tenant_id = $1 AND workspace_id = $2";
const STORED_BYTES: &str = "SELECT COALESCE(sum(size_bytes), 0)::bigint FROM blobs \
                             WHERE tenant_id = $1 AND workspace_id = $2";

/// What the blob collector does after it deleted the objects.
fn confirm_deleted(world: &World, blobs: &[BlobId]) {
    for blob in blobs {
        world
            .purge(|tx| world.uploader().blobs.confirm_blob_deleted(tx, *blob))
            .expect("confirm")
            .expect("the bytes are given back");
    }
}

/// Trash `item` and purge it once its time is up.
fn trash_and_purge(world: &World, item: ItemId) -> PurgeReport {
    world
        .try_app(|tx| {
            world.tree.trash(
                tx,
                Trash {
                    actor_id: world.owner.actor_id,
                    op_id: OperationId(world.fresh()),
                    item_id: item,
                },
            )
        })
        .expect("trash");
    world.clock.advance(31 * 24 * 3600);
    let keys = WorkspaceBlobKeys::derive_from_regional_root(
        world.sc.region,
        world.sc.tenant_id,
        world.sc.workspace_id,
        &SecretBytes::from_slice(&[7; 32]),
    )
    .expect("keys");
    let service = DriveTrashService::new(
        world.authority.clone(),
        Arc::new(InMemoryRetentionHolds::new()),
        world.clock.clone(),
        Arc::new(OsRandom),
        keys,
    );
    world
        .purge(|tx| service.purge_due(tx, OperationId(world.fresh())))
        .expect("purge")
}

#[test]
fn purging_a_file_collects_its_preview_tile_and_no_other() {
    let Some(world) = World::new("s0405_tilepurge") else {
        return;
    };
    let sc = world.sc;
    let mut raw = world.db.connect_superuser();
    // Two files with the same bytes share the stored original, not the tile.
    let (gone, kept) = (
        world.file(world.root, "gone"),
        world.file(world.root, "kept"),
    );
    let body = document(b"shared original");
    for file in [gone, kept] {
        world.upload_version(file, &body);
    }
    let before = count(&mut raw, USED_BYTES, sc);
    let [gone_tile, kept_tile] = [gone, kept].map(|file| {
        let upload = publication(&mut raw, file);
        intake::register_tile(&mut raw, sc, upload)
    });
    assert_eq!(
        count(&mut raw, USED_BYTES, sc),
        before + 2 * intake::TILE_BYTES
    );

    let report = trash_and_purge(&world, gone);
    assert_eq!(report.purged_items, 1);
    assert_eq!(
        report.blobs_marked_deleting,
        vec![BlobId::from_bytes(gone_tile)],
        "the original still belongs to the other file"
    );
    assert_eq!(
        blob_state(&mut raw, &gone_tile).as_deref(),
        Some("deleting")
    );
    assert_eq!(blob_state(&mut raw, &kept_tile).as_deref(), Some("ready"));
    assert_eq!(
        count(
            &mut raw,
            "SELECT count(*) FROM outbox WHERE tenant_id = $1 AND workspace_id = $2 \
                AND topic = 'drive.blob.delete'",
            sc
        ),
        1,
        "the tile's object is queued for deletion"
    );
    confirm_deleted(&world, &report.blobs_marked_deleting);
    assert_eq!(blob_state(&mut raw, &gone_tile), None);
    assert_eq!(count(&mut raw, USED_BYTES, sc), before + intake::TILE_BYTES);

    // Purging the other file leaves nothing stored and nothing charged.
    let report = trash_and_purge(&world, kept);
    confirm_deleted(&world, &report.blobs_marked_deleting);
    assert_eq!(count(&mut raw, STORED_BYTES, sc), 0);
    assert_eq!(count(&mut raw, USED_BYTES, sc), 0);
}

#[test]
fn withdrawing_a_publication_collects_its_preview_tile() {
    let Some(world) = World::new("s0405_tileorphan") else {
        return;
    };
    let sc = world.sc;
    let blobs = &world.uploader().blobs;
    let (mut client, verified) = world.db.connect_app();
    let (mut scanner_db, scanner_login) = intake::connect_scanner(&mut client);
    let mut raw = world.db.connect_superuser();
    let scanner = CleanScanner(sc.region);
    let sandbox = CleanSandbox(sc.region);
    let service = PgIntake {
        blobs,
        scanner: &scanner,
        sandbox: &sandbox,
        rng: &OsRandom,
    };
    // Another file is committed with the same bytes, so the original itself stays.
    let body = document(b"published twice, committed once");
    let committed = world.file(world.root, "committed");
    world.upload_version(committed, &body);
    let kept_upload = publication(&mut raw, committed);
    let kept_tile = intake::register_tile(&mut raw, sc, kept_upload);

    let file = world.file(world.root, "abandoned");
    let before = count(&mut raw, USED_BYTES, sc);
    for (bytes, shared) in [
        (body, true),
        (document(b"published and then abandoned"), false),
    ] {
        let lease = world.lease(file, false);
        let upload = intake::quarantine(blobs, &mut client, &verified, sc, &lease, &bytes);
        let original = match service
            .run_one(
                &mut client,
                &verified,
                &mut scanner_db,
                &scanner_login,
                sc,
                upload,
            )
            .expect("job")
        {
            JobResult::Published { original, .. } => original.blob_id,
            other => panic!("not published: {other:?}"),
        };
        let tile = intake::register_tile(&mut raw, sc, upload);
        raw.execute(
            "UPDATE uploads SET state = 'expired' WHERE op_id = $1",
            &[&lease.op_id.0],
        )
        .expect("reap the Drive upload");
        let withdrawn = service
            .withdraw_orphans(&mut client, &verified, sc, 10)
            .expect("sweep");
        let tile_id = BlobId::from_bytes(tile);
        if shared {
            assert_eq!(withdrawn, vec![tile_id]);
        } else {
            assert_eq!(withdrawn, vec![original, tile_id]);
        }
        assert_eq!(blob_state(&mut raw, &tile).as_deref(), Some("deleting"));
        assert_eq!(blob_state(&mut raw, &kept_tile).as_deref(), Some("ready"));
        confirm_deleted(&world, &withdrawn);
        assert_eq!(count(&mut raw, USED_BYTES, sc), before);
    }
}

#[test]
fn the_request_role_cannot_touch_the_scanner_tasks() {
    let Some(world) = World::new("s0405_tasklease") else {
        return;
    };
    let sc = world.sc;
    let mut raw = world.db.connect_superuser();
    let file = world.file(world.root, "report");
    world.upload_version(file, &document(b"to be rendered"));
    let upload = publication(&mut raw, file);
    // An entry of another topic stays the request role's to lease.
    raw.execute(
        "INSERT INTO outbox (tenant_id, workspace_id, event_id, topic, dedupe, payload_cipher, \
                             due_at) \
         VALUES ($1, $2, $3, 'drive.test', '\\x01', '\\x01', now())",
        &[&sc.tenant_id.0, &sc.workspace_id.0, &fresh_uuid()],
    )
    .expect("another entry");
    let bind = |tx: &mut Transaction<'_>, role: &str| {
        tx.batch_execute(&format!("SET LOCAL ROLE {role}"))
            .expect("bind the role");
        tx.query_one(
            "SELECT pg_catalog.set_config('maktab.tenant_id', $1, true), \
                    pg_catalog.set_config('maktab.workspace_id', $2, true), \
                    pg_catalog.set_config('maktab.region', $3, true)",
            &[
                &sc.tenant_id.0.to_string(),
                &sc.workspace_id.0.to_string(),
                &sc.region.as_str(),
            ],
        )
        .expect("bind scope");
    };
    let (mut app_conn, _) = world.db.connect_app();
    let (mut purge_conn, _) = world.db.connect_purge();
    for (role, conn) in [
        ("maktab_drive_app", &mut app_conn),
        ("maktab_drive_purge", &mut purge_conn),
    ] {
        let mut tx = conn.transaction().expect("begin");
        bind(&mut tx, role);
        let moved = tx
            .query(
                "UPDATE outbox SET lease_id = $1, lease_until = now() + interval '1 day', \
                                   done_at = now(), dead_at = now(), attempts = attempts + 1 \
                 RETURNING topic",
                &[&fresh_uuid()],
            )
            .expect("update");
        let topics: Vec<String> = moved.iter().map(|row| row.get(0)).collect();
        assert!(topics.iter().any(|topic| topic == "drive.test"), "{role}");
        assert!(
            !topics.iter().any(|topic| topic.starts_with("upload.")),
            "{role} moved a scanner task: {topics:?}"
        );
        tx.rollback().expect("rollback");
        for topic in ["upload.scan", "upload.derive"] {
            let mut tx = conn.transaction().expect("begin");
            bind(&mut tx, role);
            let refused = tx
                .execute(
                    "INSERT INTO outbox (tenant_id, workspace_id, event_id, topic, dedupe, \
                                         payload_cipher, due_at) \
                     VALUES ($1, $2, $3, $4, '\\x02', '\\x02', now())",
                    &[&sc.tenant_id.0, &sc.workspace_id.0, &fresh_uuid(), &topic],
                )
                .expect_err("a scanner task made by hand");
            assert_eq!(sqlstate(&refused), Some("42501"), "{role} {topic}");
        }
    }
    // The task is untouched: the scanner leases it and registers the tile.
    intake::register_tile(&mut raw, sc, upload);
}
