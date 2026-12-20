//! S04-05 upload quarantine: an untrusted Standard upload stays private until a complete
//! validation inside every budget publishes it, exactly once.

#![cfg(not(target_arch = "wasm32"))]

mod storage_support;
mod upload_support;

use maktab_crypto::sha256;
use maktab_protocol::audit::{AuditEventCode, AuditOutcome};
use maktab_protocol::auth::UnixTime;
use maktab_protocol::sharing::ShareRole;
use maktab_protocol::upload::{
    CreateUploadRequest, Engine, Intake, UploadErrorCode, UploadId, UploadPublicStatus,
    UploadReason, Usage, Verdict, JOB_LEASE_SECS, MAX_QUEUED_JOBS_PER_TENANT, STAGING_TTL_SECS,
    UNLIMITED,
};
use maktab_protocol::{EncryptionMode, HomeRegion, WorkspaceId, WorkspaceRole};
use maktab_server::auth::MemberStatus;
use maktab_server::authz::RequestScope;
use maktab_server::http::{Method, RequestHead};
use maktab_server::storage::store::{BlobName, TxScope};
use maktab_server::upload::quarantine::{
    Change, Lease, OutboxEntry, OutboxKind, Reserved, UploadStoreError,
};
use maktab_server::upload::{handle, UploadRow, UploadStore, DIGEST_HEADER};
use maktab_server::worker::budgets::{SandboxExit, SandboxReport, ScanResult};
use maktab_server::worker::supervisor::{Supervisor, SupervisorError};
use serde_json::Value;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use storage_support::{contains, id, World};
use upload_support::{body, ceiling, Pipeline};

const CANARY: &[u8] = b"CANARY-upload-plaintext-51b7";

fn setup() -> (Pipeline, RequestScope, WorkspaceId) {
    let pipeline = Pipeline::new(HomeRegion::MeKsa);
    let (owner, workspace, _) = pipeline.world.provision();
    (pipeline, owner, workspace)
}

fn kinds(pipeline: &Pipeline, scope: &RequestScope) -> Vec<OutboxKind> {
    pipeline
        .uploads
        .outbox(&World::tx(scope))
        .unwrap()
        .iter()
        .map(|entry| entry.kind)
        .collect()
}

/// Run one upload until it stops being retried. Returns the number of jobs it took.
fn run_until_settled(pipeline: &Pipeline, scope: &RequestScope, upload: UploadId) -> u32 {
    let tx = World::tx(scope);
    for job in 1..=4 {
        let state = pipeline.supervisor.run_one(&tx, upload).unwrap();
        if state != Intake::Quarantined {
            return job;
        }
    }
    panic!("the upload was retried without bound");
}

#[test]
fn an_upload_stays_private_until_a_complete_validation_publishes_it() {
    let (p, owner, ws) = setup();
    let object = p.new_object(&owner, ws);
    let mut content = body(Engine::Nosos, 4096);
    content.extend_from_slice(CANARY);
    let blobs_before = p.world.blobs.len();

    let upload = p.upload(&owner, ws, object, Engine::Nosos, &content, 1);
    assert_eq!(
        p.service.status(&owner, upload).unwrap().status,
        UploadPublicStatus::Processing
    );
    let row = p.row(&owner, upload);
    assert_eq!(row.state, Intake::Quarantined);
    assert_eq!(row.actual_bytes, Some(content.len() as u64));
    assert_eq!(row.expires_at, p.world.now().plus(STAGING_TTL_SECS));
    // The staged copy is sealed, and nothing is readable, published or scanned yet.
    assert_eq!(p.world.blobs.len(), blobs_before + 1);
    assert!(p
        .world
        .blobs
        .dump()
        .iter()
        .all(|blob| !contains(blob, CANARY)));
    assert!(!p.has_version(&owner, ws, object, 1));
    assert!(p.world.read(&owner, ws, object, 1).is_err());
    assert_eq!((p.scanner.calls(), p.sandbox.calls()), (0, 0));
    assert_eq!(
        p.uploads.outbox(&World::tx(&owner)).unwrap(),
        [OutboxEntry {
            tenant: owner.tenant,
            op_id: row.ticket.op_id,
            kind: OutboxKind::Scan,
            payload_ref: upload.0,
        }]
    );
    assert!(p.events(owner.tenant).is_empty());

    assert_eq!(p.supervisor.run_queue(), Ok(1));
    let row = p.row(&owner, upload);
    assert_eq!(row.state, Intake::Published);
    assert_eq!(row.verdict, Some(Verdict::Complete));
    assert_eq!(row.attempts, 1);
    assert_eq!(
        p.service.status(&owner, upload).unwrap().status,
        UploadPublicStatus::Published
    );
    assert_eq!(p.world.read(&owner, ws, object, 1).unwrap(), content);
    // The staged copy is gone; only the published envelope remains, still sealed.
    assert_eq!(p.world.blobs.len(), blobs_before + 1);
    assert!(p
        .world
        .blobs
        .dump()
        .iter()
        .all(|blob| !contains(blob, CANARY)));
    assert_eq!(
        row.final_ref,
        Some(p.world.version_row(&owner, ws, object, 1).pointer.blob_ref)
    );
    // One scan and one validation of exactly the authenticated bytes, fully isolated.
    assert_eq!((p.scanner.calls(), p.sandbox.calls()), (1, 1));
    assert_eq!(p.sandbox.seen(), content);
    let policies = p.sandbox.policies();
    assert_eq!(policies.len(), 1);
    assert!(policies[0].is_isolated());
    assert_eq!(policies[0].engine, Engine::Nosos);
    assert_eq!(policies[0].budget, Engine::Nosos.budget());
    assert_eq!(kinds(&p, &owner), [OutboxKind::Scan, OutboxKind::Derive]);
    assert_eq!(
        p.events(owner.tenant),
        [(AuditEventCode::UploadPublished, AuditOutcome::Success)]
    );
    assert_eq!(p.limiter.active_jobs(owner.tenant), Ok(0));
    // Nothing is left to do.
    assert_eq!(p.supervisor.run_queue(), Ok(0));
    assert_eq!(p.scanner.calls(), 1);
}

#[test]
fn every_engine_accepts_its_ceilings_and_rejects_one_unit_over() {
    let (p, owner, ws) = setup();
    let tx = World::tx(&owner);
    let validate = |engine: Engine, usage: Usage| -> (UploadRow, bool) {
        // Ten upload starts fit one minute: pace them.
        p.advance(6);
        let object = p.new_object(&owner, ws);
        p.sandbox.set(SandboxReport {
            exit: SandboxExit::Completed,
            usage,
        });
        let upload = p.upload(&owner, ws, object, engine, &body(engine, 64), 1);
        p.supervisor.run_one(&tx, upload).unwrap();
        (p.row(&owner, upload), p.has_version(&owner, ws, object, 1))
    };
    macro_rules! one_over {
        ($at:expr, $($field:ident),+ $(,)?) => {
            [$({
                let mut usage: Usage = $at;
                // An unlimited dimension has no ceiling to cross.
                (usage.$field != UNLIMITED).then(|| {
                    usage.$field += 1;
                    (stringify!($field), usage)
                })
            }),+]
        };
    }
    for engine in Engine::all() {
        let at = ceiling(*engine);
        let (row, published) = validate(*engine, at);
        assert_eq!(row.state, Intake::Published, "{engine:?} at its ceilings");
        assert!(published);

        let over = one_over!(
            at,
            expanded_bytes,
            cpu_ms,
            wall_ms,
            rss_bytes,
            output_bytes,
            processes,
            scratch_bytes,
            entries,
            entry_bytes,
            ratio,
            xml_bytes,
            xml_nodes,
            depth,
            units,
            items,
            pixels,
            render_pixels,
            points,
            materialized_bytes,
        );
        let over: Vec<(&str, Usage)> = over.into_iter().flatten().collect();
        // Seven service dimensions and the entry count always have a ceiling.
        assert!(over.len() >= 8, "{engine:?}");
        for (field, usage) in over {
            // The child still claims success: the measured usage decides.
            let (row, published) = validate(*engine, usage);
            assert_eq!(row.state, Intake::Rejected, "{engine:?} over {field}");
            assert_eq!(row.reason, UploadReason::Limit, "{engine:?} over {field}");
            assert_eq!(row.verdict, Some(Verdict::LimitExceeded));
            assert_eq!(row.attempts, 1, "a limit violation is never retried");
            assert!(!published, "{engine:?} over {field}");
        }
    }
    // A killed job is over budget whatever it measured.
    p.sandbox.exit(SandboxExit::Killed);
    p.advance(6);
    let object = p.new_object(&owner, ws);
    let upload = p.upload(
        &owner,
        ws,
        object,
        Engine::Rosoom,
        &body(Engine::Rosoom, 64),
        1,
    );
    assert_eq!(p.supervisor.run_one(&tx, upload), Ok(Intake::Rejected));
    assert_eq!(p.row(&owner, upload).reason, UploadReason::Limit);
}

#[test]
fn a_declared_size_above_the_engine_cap_is_refused_before_anything_is_reserved() {
    let (p, owner, ws) = setup();
    let object = p.new_object(&owner, ws);
    for engine in Engine::all() {
        let cap = engine.limits().input_bytes;
        let refused = p
            .reserve(&owner, ws, object, *engine, cap + 1, 1)
            .unwrap_err();
        assert_eq!(refused.code, UploadErrorCode::TooLarge, "{engine:?}");
        assert_eq!(refused.code.http_status(), 413);
    }
    assert_eq!(p.uploads.count(Intake::Reserved), 0);
    assert_eq!(p.quota.bucket_count(), 0, "a refused size charges nothing");
    // Exactly at the cap is accepted for reservation.
    let cap = Engine::Rosoom.limits().input_bytes;
    let reserved = p
        .reserve(&owner, ws, object, Engine::Rosoom, cap, 1)
        .unwrap();
    assert_eq!(reserved.status, UploadPublicStatus::Receiving);
    // Zero bytes, version zero and a wrong next version are refused too.
    let code = |bytes, version| {
        p.reserve(&owner, ws, object, Engine::Nosos, bytes, version)
            .unwrap_err()
            .code
    };
    assert_eq!(code(0, 1), UploadErrorCode::InvalidRequest);
    assert_eq!(code(16, 0), UploadErrorCode::InvalidRequest);
    assert_eq!(code(16, 2), UploadErrorCode::StaleHead);
    assert_eq!(UploadErrorCode::StaleHead.http_status(), 412);
}

#[test]
fn a_scanner_outage_is_retried_twice_and_never_publishes() {
    let (p, owner, ws) = setup();
    let tx = World::tx(&owner);
    let object = p.new_object(&owner, ws);
    let blobs_before = p.world.blobs.len();
    let content = body(Engine::Wathaeq, 512);
    let upload = p.upload(&owner, ws, object, Engine::Wathaeq, &content, 1);

    p.scanner.set(ScanResult::Unavailable);
    assert_eq!(p.supervisor.run_one(&tx, upload), Ok(Intake::Quarantined));
    assert!(!p.has_version(&owner, ws, object, 1));
    assert_eq!(p.row(&owner, upload).verdict, Some(Verdict::Unavailable));
    assert_eq!(p.supervisor.run_one(&tx, upload), Ok(Intake::Quarantined));
    assert_eq!(
        p.service.status(&owner, upload).unwrap().status,
        UploadPublicStatus::Processing
    );
    // The third job is the second and last retry.
    assert_eq!(p.supervisor.run_one(&tx, upload), Ok(Intake::Rejected));
    let row = p.row(&owner, upload);
    assert_eq!(row.reason, UploadReason::Retries);
    assert_eq!(row.verdict, Some(Verdict::Unavailable));
    assert_eq!(row.attempts, 3);
    assert_eq!((p.scanner.calls(), p.sandbox.calls()), (3, 0));
    assert!(!p.has_version(&owner, ws, object, 1));
    assert_eq!(p.world.blobs.len(), blobs_before, "staging is dropped");
    assert_eq!(
        p.events(owner.tenant),
        [(AuditEventCode::UploadRejected, AuditOutcome::Failed)]
    );
    assert_eq!(kinds(&p, &owner), [OutboxKind::Scan]);
    // A rejected upload is terminal.
    p.scanner.set(ScanResult::Clean);
    assert_eq!(p.supervisor.run_one(&tx, upload), Ok(Intake::Rejected));
    assert_eq!(p.supervisor.run_queue(), Ok(0));
    assert_eq!(p.scanner.calls(), 3);

    // An outage that ends within the retry budget still publishes, after a full scan.
    let upload = p.upload(&owner, ws, object, Engine::Wathaeq, &content, 1);
    p.scanner.fail_next(2);
    assert_eq!(run_until_settled(&p, &owner, upload), 3);
    assert_eq!(p.row(&owner, upload).state, Intake::Published);
    assert_eq!(p.world.read(&owner, ws, object, 1).unwrap(), content);
}

#[test]
fn crashes_truncation_and_incomplete_scans_are_never_clean() {
    let (p, owner, ws) = setup();
    let object = p.new_object(&owner, ws);
    let content = body(Engine::Jadawel, 256);
    // (scan, sandbox exit, expected reason, verdict, jobs)
    let cases = [
        (
            ScanResult::Infected,
            SandboxExit::Completed,
            UploadReason::Unsafe,
            Verdict::Unsafe,
            1,
        ),
        (
            ScanResult::Clean,
            SandboxExit::Unsafe,
            UploadReason::Unsafe,
            Verdict::Unsafe,
            1,
        ),
        (
            ScanResult::Clean,
            SandboxExit::Killed,
            UploadReason::Limit,
            Verdict::LimitExceeded,
            1,
        ),
        (
            ScanResult::Clean,
            SandboxExit::Crashed,
            UploadReason::Retries,
            Verdict::Incomplete,
            3,
        ),
        (
            ScanResult::Clean,
            SandboxExit::Truncated,
            UploadReason::Retries,
            Verdict::Incomplete,
            3,
        ),
        (
            ScanResult::Incomplete,
            SandboxExit::Completed,
            UploadReason::Retries,
            Verdict::Incomplete,
            3,
        ),
        (
            ScanResult::Clean,
            SandboxExit::Unavailable,
            UploadReason::Retries,
            Verdict::Unavailable,
            3,
        ),
    ];
    for (scan, exit, reason, verdict, jobs) in cases {
        p.scanner.set(scan);
        p.sandbox.exit(exit);
        let upload = p.upload(&owner, ws, object, Engine::Jadawel, &content, 1);
        let label = format!("{scan:?}/{exit:?}");
        assert_eq!(run_until_settled(&p, &owner, upload), jobs, "{label}");
        let row = p.row(&owner, upload);
        assert_eq!(row.state, Intake::Rejected, "{label}");
        assert_eq!(row.reason, reason, "{label}");
        assert_eq!(row.verdict, Some(verdict), "{label}");
        assert!(!p.has_version(&owner, ws, object, 1), "{label}");
        assert_eq!(
            p.service.status(&owner, upload).unwrap().status,
            UploadPublicStatus::Rejected
        );
    }
    // An infected file never reaches the engine.
    p.scanner.set(ScanResult::Infected);
    p.sandbox.exit(SandboxExit::Completed);
    let before = p.sandbox.calls();
    let upload = p.upload(&owner, ws, object, Engine::Jadawel, &content, 1);
    assert_eq!(run_until_settled(&p, &owner, upload), 1);
    assert_eq!(p.sandbox.calls(), before);
    assert_eq!(p.uploads.count(Intake::Published), 0);
    assert_eq!(p.uploads.count(Intake::Clean), 0);
}

#[test]
fn duplicate_completions_and_stale_leases_cannot_publish_twice() {
    let (p, owner, ws) = setup();
    let tx = World::tx(&owner);
    let object = p.new_object(&owner, ws);
    let content = body(Engine::Shara2e7, 300);
    let upload = p.upload(&owner, ws, object, Engine::Shara2e7, &content, 1);

    // A first worker takes the lease and stalls.
    let stalled = Lease {
        job_id: id(),
        until: p.world.now().plus(JOB_LEASE_SECS),
    };
    let leased = p
        .uploads
        .apply(&tx, upload, p.world.now(), Change::Leased(stalled))
        .unwrap();
    assert_eq!((leased.state, leased.attempts), (Intake::Scanning, 1));
    // While that lease is live nobody else may scan.
    assert_eq!(p.supervisor.run_one(&tx, upload), Ok(Intake::Scanning));
    assert_eq!(p.supervisor.run_queue(), Ok(0));
    assert_eq!(p.scanner.calls(), 0);
    assert_eq!(p.limiter.active_jobs(owner.tenant), Ok(0));

    // The lease runs out and a second worker takes over and publishes.
    p.advance(JOB_LEASE_SECS + 1);
    assert_eq!(p.supervisor.run_queue(), Ok(1));
    let row = p.row(&owner, upload);
    assert_eq!((row.state, row.attempts), (Intake::Published, 2));

    // The stalled worker wakes up: none of its changes apply.
    let now = p.world.now();
    let job_id = stalled.job_id;
    for change in [
        Change::Clean { job_id },
        Change::Published { job_id },
        Change::Retry {
            job_id,
            verdict: Verdict::Unavailable,
        },
        Change::Rejected {
            job_id: Some(job_id),
            reason: UploadReason::Unsafe,
            verdict: Some(Verdict::Unsafe),
        },
        Change::Leased(stalled),
        Change::Expired,
    ] {
        assert_eq!(
            p.uploads.apply(&tx, upload, now, change),
            Err(UploadStoreError::Conflict),
            "{change:?}"
        );
    }
    assert_eq!(p.row(&owner, upload), row);

    // A duplicate completion is a no-op.
    assert_eq!(p.supervisor.run_one(&tx, upload), Ok(Intake::Published));
    assert_eq!((p.scanner.calls(), p.sandbox.calls()), (1, 1));
    assert!(p.has_version(&owner, ws, object, 1));
    assert!(!p.has_version(&owner, ws, object, 2));
    assert_eq!(kinds(&p, &owner), [OutboxKind::Scan, OutboxKind::Derive]);
    assert_eq!(
        p.events(owner.tenant),
        [(AuditEventCode::UploadPublished, AuditOutcome::Success)]
    );
}

#[test]
fn racing_workers_publish_one_version() {
    let (p, owner, ws) = setup();
    let tx = World::tx(&owner);
    let object = p.new_object(&owner, ws);
    let content = body(Engine::Nosos, 2048);
    let upload = p.upload(&owner, ws, object, Engine::Nosos, &content, 1);
    let workers: Vec<Supervisor> = (0..4).map(|_| p.supervisor.clone()).collect();
    std::thread::scope(|scope| {
        for worker in &workers {
            scope.spawn(move || {
                // Losing the lease or a job slot is fine; publishing twice is not.
                let _ = worker.run_one(&tx, upload);
            });
        }
    });
    // Whoever held the lease finished; a loser changes nothing.
    assert_eq!(p.row(&owner, upload).state, Intake::Published);
    assert_eq!((p.scanner.calls(), p.sandbox.calls()), (1, 1));
    assert_eq!(p.world.read(&owner, ws, object, 1).unwrap(), content);
    assert!(!p.has_version(&owner, ws, object, 2));
    assert_eq!(kinds(&p, &owner), [OutboxKind::Scan, OutboxKind::Derive]);
    assert_eq!(p.events(owner.tenant).len(), 1);
    assert_eq!(p.limiter.active_jobs(owner.tenant), Ok(0));
}

#[test]
fn staged_bytes_that_changed_are_rejected_before_any_scan() {
    let (p, owner, ws) = setup();
    let tx = World::tx(&owner);
    let object = p.new_object(&owner, ws);
    let content = body(Engine::Nosos, 1024);
    let flip = |bytes: &mut Vec<u8>| {
        if let Some(last) = bytes.last_mut() {
            *last ^= 0x01;
        }
    };

    let upload = p.upload(&owner, ws, object, Engine::Nosos, &content, 1);
    p.world.blobs.tamper(flip);
    assert_eq!(p.supervisor.run_one(&tx, upload), Ok(Intake::Rejected));
    let row = p.row(&owner, upload);
    assert_eq!(row.reason, UploadReason::Changed);
    assert_eq!((p.scanner.calls(), p.sandbox.calls()), (0, 0));
    assert!(!p.has_version(&owner, ws, object, 1));

    // A staged blob that disappeared is the same failure.
    let upload = p.upload(&owner, ws, object, Engine::Nosos, &content, 1);
    let staging = p.row(&owner, upload).staging.unwrap();
    p.world
        .drive
        .drop_staged(owner.tenant, ws, &staging)
        .unwrap();
    assert_eq!(p.supervisor.run_one(&tx, upload), Ok(Intake::Rejected));
    assert_eq!(p.row(&owner, upload).reason, UploadReason::Changed);
    assert_eq!(p.scanner.calls(), 0);

    // A blob outage is infrastructure: the upload stays private and is retried.
    let upload = p.upload(&owner, ws, object, Engine::Nosos, &content, 1);
    p.world.blobs.set_unavailable(true);
    assert_eq!(p.supervisor.run_one(&tx, upload), Ok(Intake::Quarantined));
    p.world.blobs.set_unavailable(false);
    assert_eq!(p.supervisor.run_one(&tx, upload), Ok(Intake::Published));
    assert_eq!(p.row(&owner, upload).attempts, 2);
}

#[test]
fn rights_mode_and_head_are_rechecked_before_scan_and_before_publication() {
    let (p, owner, ws) = setup();
    let tx = World::tx(&owner);
    let object = p.new_object(&owner, ws);
    let content = body(Engine::Nosos, 700);
    let editor = p.world.member(owner.tenant, WorkspaceRole::Member);
    p.world
        .grant(&owner, ws, object, editor.actor, ShareRole::Editor);
    let remove = |world: &World| {
        world.set_member(
            owner.tenant,
            editor.actor,
            WorkspaceRole::Member,
            MemberStatus::Removed,
        );
    };
    let restore = |world: &World| {
        world.set_member(
            owner.tenant,
            editor.actor,
            WorkspaceRole::Member,
            MemberStatus::Active,
        );
    };

    // Removed before the job starts: nothing is scanned.
    let upload = p.upload(&editor, ws, object, Engine::Nosos, &content, 1);
    remove(&p.world);
    assert_eq!(
        p.supervisor.run_one(&World::tx(&editor), upload),
        Ok(Intake::Rejected)
    );
    assert_eq!(p.row(&editor, upload).reason, UploadReason::StaleGrant);
    assert_eq!((p.scanner.calls(), p.sandbox.calls()), (0, 0));
    restore(&p.world);

    // Removed while the validation runs: a clean result is still not published.
    let upload = p.upload(&editor, ws, object, Engine::Nosos, &content, 1);
    let store = p.world.store.clone();
    let (tenant, actor) = (owner.tenant, editor.actor);
    p.sandbox.during(move || {
        store.put_membership(maktab_server::auth::Membership {
            tenant,
            actor,
            role: WorkspaceRole::Member,
            status: MemberStatus::Removed,
        });
    });
    assert_eq!(
        p.supervisor.run_one(&World::tx(&editor), upload),
        Ok(Intake::Rejected)
    );
    let row = p.row(&editor, upload);
    assert_eq!(row.reason, UploadReason::StaleGrant);
    assert_eq!(row.verdict, Some(Verdict::Complete));
    assert_eq!(p.sandbox.calls(), 1);
    assert!(!p.has_version(&owner, ws, object, 1));
    p.sandbox.during(|| {});
    restore(&p.world);

    // A revoked grant alone is enough: the member stays, the edit right goes.
    let upload = p.upload(&editor, ws, object, Engine::Nosos, &content, 1);
    p.world
        .grant(&owner, ws, object, editor.actor, ShareRole::Viewer);
    assert_eq!(
        p.supervisor.run_one(&World::tx(&editor), upload),
        Ok(Intake::Rejected)
    );
    assert_eq!(p.row(&editor, upload).reason, UploadReason::StaleGrant);
    // The content request is refused as well once the right is gone.
    let late = p.reserve(&editor, ws, object, Engine::Nosos, 700, 1);
    assert!(late.is_err());

    // Someone else publishes the version first: the upload lost the head.
    let upload = p.upload(&owner, ws, object, Engine::Nosos, &content, 1);
    p.world
        .write(&owner, ws, object, 0, b"written first")
        .unwrap();
    assert_eq!(p.supervisor.run_one(&tx, upload), Ok(Intake::Rejected));
    assert_eq!(p.row(&owner, upload).reason, UploadReason::StaleHead);
    assert_eq!(
        p.world.read(&owner, ws, object, 1).unwrap(),
        b"written first"
    );
    assert!(!p.has_version(&owner, ws, object, 2));
    assert_eq!(p.uploads.count(Intake::Published), 0);
}

#[test]
fn vault_objects_never_enter_the_pipeline() {
    let (p, owner, ws) = setup();
    let vault = p.world.create(&owner, ws, EncryptionMode::Vault, None);
    let refused = p
        .reserve(&owner, ws, vault, Engine::Wathaeq, 1024, 1)
        .unwrap_err();
    assert_eq!(refused.code, UploadErrorCode::ModeMismatch);
    assert_eq!(refused.code.http_status(), 409);
    for state in Intake::all() {
        assert_eq!(p.uploads.count(*state), 0);
    }
    assert_eq!(p.supervisor.run_queue(), Ok(0));
    assert_eq!((p.scanner.calls(), p.sandbox.calls()), (0, 0));
    assert_eq!(p.quota.bucket_count(), 0);
    assert!(p.uploads.outbox(&World::tx(&owner)).unwrap().is_empty());
}

#[test]
fn the_queue_replays_after_a_restart_without_duplicates() {
    let (p, owner, ws) = setup();
    let first = p.new_object(&owner, ws);
    let second = p.new_object(&owner, ws);
    let content = body(Engine::Rosoom, 900);
    let one = p.upload(&owner, ws, first, Engine::Rosoom, &content, 1);
    let two = p.upload(&owner, ws, second, Engine::Rosoom, &content, 1);
    // The worker process is replaced: the new one only has the regional stores.
    let store: Arc<dyn UploadStore> = p.uploads.clone();
    let restarted = Supervisor::new(
        p.world.drive.clone(),
        store,
        p.replica_limiter(),
        p.audit.clone(),
        p.scanner.clone(),
        p.sandbox.clone(),
    )
    .unwrap();
    assert_eq!(restarted.run_queue(), Ok(2));
    assert_eq!(restarted.run_queue(), Ok(0));
    assert_eq!(p.supervisor.run_queue(), Ok(0));
    for (upload, object) in [(one, first), (two, second)] {
        assert_eq!(p.row(&owner, upload).state, Intake::Published);
        assert_eq!(p.world.read(&owner, ws, object, 1).unwrap(), content);
        assert!(!p.has_version(&owner, ws, object, 2));
    }
    assert_eq!(p.scanner.calls(), 2);
    assert_eq!(
        kinds(&p, &owner),
        [
            OutboxKind::Scan,
            OutboxKind::Scan,
            OutboxKind::Derive,
            OutboxKind::Derive
        ]
    );
    assert_eq!(p.events(owner.tenant).len(), 2);
}

/// Upload tables that lose the connection once, right when a publication is recorded.
struct DropsPublished {
    inner: Arc<dyn UploadStore>,
    armed: AtomicBool,
}

impl UploadStore for DropsPublished {
    fn find_key(
        &self,
        tx: &TxScope,
        key_digest: [u8; 32],
    ) -> Result<Option<(CreateUploadRequest, UploadRow)>, UploadStoreError> {
        self.inner.find_key(tx, key_digest)
    }

    fn reserve(
        &self,
        tx: &TxScope,
        key_digest: [u8; 32],
        request: CreateUploadRequest,
        row: UploadRow,
    ) -> Result<Reserved, UploadStoreError> {
        self.inner.reserve(tx, key_digest, request, row)
    }

    fn get(&self, tx: &TxScope, upload: UploadId) -> Result<Option<UploadRow>, UploadStoreError> {
        self.inner.get(tx, upload)
    }

    fn apply(
        &self,
        tx: &TxScope,
        upload: UploadId,
        now: UnixTime,
        change: Change,
    ) -> Result<UploadRow, UploadStoreError> {
        let published = matches!(change, Change::Published { .. });
        if published && self.armed.swap(false, Ordering::SeqCst) {
            return Err(UploadStoreError::Unavailable);
        }
        self.inner.apply(tx, upload, now, change)
    }

    fn queue(&self, now: UnixTime) -> Result<Vec<(TxScope, UploadId)>, UploadStoreError> {
        self.inner.queue(now)
    }

    fn expired(&self, now: UnixTime) -> Result<Vec<(TxScope, UploadId)>, UploadStoreError> {
        self.inner.expired(now)
    }

    fn outbox(&self, tx: &TxScope) -> Result<Vec<OutboxEntry>, UploadStoreError> {
        self.inner.outbox(tx)
    }
}

#[test]
fn an_interrupted_promotion_is_finished_once_and_never_repeated() {
    let p = Pipeline::with_store(HomeRegion::MeKsa, |inner| {
        Arc::new(DropsPublished {
            inner,
            armed: AtomicBool::new(true),
        })
    });
    let (owner, ws, _) = p.world.provision();
    let tx = World::tx(&owner);
    let object = p.new_object(&owner, ws);
    let content = body(Engine::Nosos, 1500);
    let upload = p.upload(&owner, ws, object, Engine::Nosos, &content, 1);

    // The pointer is committed, then the worker loses the database.
    assert_eq!(
        p.supervisor.run_one(&tx, upload),
        Err(SupervisorError::Unavailable)
    );
    let row = p.row(&owner, upload);
    assert_eq!(row.state, Intake::Clean);
    let committed = p.world.version_row(&owner, ws, object, 1).pointer.blob_ref;
    assert_eq!(row.final_ref, Some(committed));
    assert_eq!(kinds(&p, &owner), [OutboxKind::Scan]);

    // The lease is still live: nobody repeats the work yet.
    assert_eq!(p.supervisor.run_queue(), Ok(0));
    // After it runs out the next worker recognizes its own publication and finishes it.
    p.advance(JOB_LEASE_SECS + 1);
    assert_eq!(p.supervisor.run_queue(), Ok(1));
    let row = p.row(&owner, upload);
    assert_eq!(row.state, Intake::Published);
    assert_eq!(
        row.attempts, 1,
        "resuming a clean upload is not a new attempt"
    );
    assert_eq!((p.scanner.calls(), p.sandbox.calls()), (1, 1));
    assert_eq!(
        p.world.version_row(&owner, ws, object, 1).pointer.blob_ref,
        committed
    );
    assert_eq!(p.world.read(&owner, ws, object, 1).unwrap(), content);
    assert!(!p.has_version(&owner, ws, object, 2));
    assert_eq!(kinds(&p, &owner), [OutboxKind::Scan, OutboxKind::Derive]);
    assert_eq!(
        p.events(owner.tenant),
        [(AuditEventCode::UploadPublished, AuditOutcome::Success)]
    );
    assert_eq!(p.supervisor.run_queue(), Ok(0));
}

#[test]
fn receipt_meters_the_stream_and_checks_length_digest_and_type() {
    let (p, owner, ws) = setup();
    let object = p.new_object(&owner, ws);
    let content = body(Engine::Nosos, 1000);
    let digest = sha256(&content);
    let reserve = || {
        p.reserve(&owner, ws, object, Engine::Nosos, 1000, 1)
            .unwrap()
            .upload_id
    };
    let blobs_before = p.world.blobs.len();

    // A wrong length header is refused before the stream is touched.
    let upload = reserve();
    let refused = p
        .service
        .receive(&owner, upload, Some(999), &digest, [&content[..]])
        .unwrap_err();
    assert_eq!(refused.code, UploadErrorCode::InvalidRequest);
    assert_eq!(p.row(&owner, upload).state, Intake::Reserved);

    // Without a header the stream is still metered: one byte too many.
    let mut long = content.clone();
    long.push(0x20);
    let refused = p
        .service
        .receive(&owner, upload, None, &sha256(&long), long.chunks(64))
        .unwrap_err();
    assert_eq!(refused.code, UploadErrorCode::TooLarge);
    let row = p.row(&owner, upload);
    assert_eq!(
        (row.state, row.reason),
        (Intake::Rejected, UploadReason::Length)
    );

    // A stream that ends early.
    let upload = reserve();
    let refused = p
        .service
        .receive(&owner, upload, None, &digest, [&content[..999]])
        .unwrap_err();
    assert_eq!(refused.code, UploadErrorCode::ValidationFailed);
    assert_eq!(refused.code.http_status(), 422);
    assert_eq!(p.row(&owner, upload).reason, UploadReason::Length);

    // The right length with other bytes.
    let upload = reserve();
    let mut other = content.clone();
    other[500] ^= 0x01;
    let refused = p
        .service
        .receive(&owner, upload, Some(1000), &digest, [&other[..]])
        .unwrap_err();
    assert_eq!(refused.code, UploadErrorCode::ValidationFailed);
    assert_eq!(p.row(&owner, upload).reason, UploadReason::Digest);

    // The wrong container for the declared engine.
    let upload = reserve();
    let pdf = body(Engine::Wathaeq, 1000);
    let refused = p.send(&owner, upload, &pdf).unwrap_err();
    assert_eq!(refused.code, UploadErrorCode::UnsupportedType);
    assert_eq!(refused.code.http_status(), 415);
    assert_eq!(p.row(&owner, upload).reason, UploadReason::Type);

    // None of these staged anything, queued a scan or reached the scanner.
    assert_eq!(p.world.blobs.len(), blobs_before);
    assert!(p.uploads.outbox(&World::tx(&owner)).unwrap().is_empty());
    assert_eq!(p.supervisor.run_queue(), Ok(0));
    assert_eq!(p.scanner.calls(), 0);
    assert_eq!(p.uploads.count(Intake::Rejected), 4);
    assert_eq!(p.events(owner.tenant).len(), 4);
    // A rejected upload accepts no second content request.
    let again = p.send(&owner, upload, &content).unwrap_err();
    assert_eq!(again.code, UploadErrorCode::Conflict);

    // The stream may arrive in pieces. Once accepted, content cannot be sent again.
    let upload = reserve();
    let accepted = p
        .service
        .receive(&owner, upload, Some(1000), &digest, content.chunks(7))
        .unwrap();
    assert_eq!(accepted.status, UploadPublicStatus::Processing);
    let again = p.send(&owner, upload, &content).unwrap_err();
    assert_eq!(again.code, UploadErrorCode::Conflict);
    assert_eq!(p.row(&owner, upload).state, Intake::Quarantined);

    // Uploads are visible to their uploader only.
    let colleague = p.world.member(owner.tenant, WorkspaceRole::Admin);
    let (outsider, _, _) = p.world.provision();
    for other in [&colleague, &outsider] {
        let hidden = p.service.status(other, upload).unwrap_err();
        assert_eq!(hidden.code, UploadErrorCode::NotFound);
        let hidden = p.send(other, upload, &content).unwrap_err();
        assert_eq!(hidden.code, UploadErrorCode::NotFound);
    }
    let unknown = p.service.status(&owner, UploadId(id())).unwrap_err();
    assert_eq!(unknown.code, UploadErrorCode::NotFound);
}

#[test]
fn reservations_are_idempotent_and_bounded_per_tenant() {
    let (p, owner, ws) = setup();
    let object = p.new_object(&owner, ws);
    let request = CreateUploadRequest {
        object_id: object,
        engine: Engine::Nosos,
        expected_bytes: 2048,
        version: 1,
    };
    let first = p.service.reserve(&owner, ws, "key-1", &request).unwrap();
    // A retry, even from a new request, returns the same upload.
    let retry = p
        .service
        .reserve(&p.world.fresh(&owner), ws, "key-1", &request)
        .unwrap();
    assert_eq!(retry, first);
    assert_eq!(p.uploads.count(Intake::Reserved), 1);
    // The same key for a different request is a conflict.
    let changed = CreateUploadRequest {
        expected_bytes: 4096,
        ..request
    };
    let conflict = p
        .service
        .reserve(&owner, ws, "key-1", &changed)
        .unwrap_err();
    assert_eq!(conflict.code, UploadErrorCode::Conflict);
    // Keys are scoped to the actor.
    let editor = p.world.member(owner.tenant, WorkspaceRole::Member);
    p.world
        .grant(&owner, ws, object, editor.actor, ShareRole::Editor);
    let other = p.service.reserve(&editor, ws, "key-1", &request).unwrap();
    assert_ne!(other.upload_id, first.upload_id);
    let long = "k".repeat(129);
    for bad in ["", "has space", "ключ", long.as_str()] {
        let invalid = p.service.reserve(&owner, ws, bad, &request).unwrap_err();
        assert_eq!(invalid.code, UploadErrorCode::InvalidRequest, "{bad}");
    }

    // At most 32 unfinished uploads per tenant; the next one is throttled, not queued.
    let mut reserved = p.uploads.count(Intake::Reserved);
    while reserved < MAX_QUEUED_JOBS_PER_TENANT {
        p.advance(6);
        p.reserve(&owner, ws, object, Engine::Nosos, 16, 1).unwrap();
        reserved += 1;
    }
    p.advance(6);
    let full = p
        .reserve(&owner, ws, object, Engine::Nosos, 16, 1)
        .unwrap_err();
    assert_eq!(full.code, UploadErrorCode::RateLimited);
    assert_eq!(full.code.http_status(), 429);
    assert!(full.retry_after_secs.is_some());
    assert_eq!(
        p.uploads.count(Intake::Reserved),
        MAX_QUEUED_JOBS_PER_TENANT
    );
    // Another tenant is not affected.
    let (neighbour, their_ws, _) = p.world.provision();
    let theirs = p.new_object(&neighbour, their_ws);
    p.reserve(&neighbour, their_ws, theirs, Engine::Nosos, 16, 1)
        .unwrap();
}

#[test]
fn unfinished_uploads_expire_after_a_day_unless_the_workspace_is_on_hold() {
    let (p, owner, ws) = setup();
    let tx = World::tx(&owner);
    let object = p.new_object(&owner, ws);
    let content = body(Engine::Nosos, 640);
    let blobs_before = p.world.blobs.len();
    let never_sent = p
        .reserve(&owner, ws, object, Engine::Nosos, 640, 1)
        .unwrap()
        .upload_id;
    let stuck = p.upload(&owner, ws, object, Engine::Nosos, &content, 1);
    p.scanner.set(ScanResult::Unavailable);
    assert_eq!(p.supervisor.run_one(&tx, stuck), Ok(Intake::Quarantined));
    assert_eq!(p.world.blobs.len(), blobs_before + 1);

    // Nothing expires early.
    p.advance(STAGING_TTL_SECS - 1);
    assert_eq!(p.supervisor.expire(), Ok(0));
    // A workspace under legal hold keeps everything past the deadline.
    p.advance(1);
    p.world.store.set_legal_hold(owner.tenant, ws, true);
    assert_eq!(p.supervisor.expire(), Ok(0));
    assert_eq!(p.row(&owner, stuck).state, Intake::Quarantined);
    assert_eq!(p.world.blobs.len(), blobs_before + 1);
    // Past the deadline the worker no longer picks the upload up either.
    p.scanner.set(ScanResult::Clean);
    assert_eq!(p.supervisor.run_queue(), Ok(0));
    assert!(p
        .send(&owner, never_sent, &content)
        .is_err_and(|error| error.code == UploadErrorCode::Conflict));

    p.world.store.set_legal_hold(owner.tenant, ws, false);
    assert_eq!(p.supervisor.expire(), Ok(2));
    for upload in [never_sent, stuck] {
        assert_eq!(p.row(&owner, upload).state, Intake::Expired);
        assert_eq!(
            p.service.status(&owner, upload).unwrap().status,
            UploadPublicStatus::Expired
        );
    }
    assert_eq!(p.world.blobs.len(), blobs_before, "staging is deleted");
    assert!(!p.has_version(&owner, ws, object, 1));
    assert_eq!(p.supervisor.expire(), Ok(0));
    assert_eq!(p.supervisor.run_queue(), Ok(0));
    let expired = (AuditEventCode::UploadExpired, AuditOutcome::Failed);
    assert_eq!(p.events(owner.tenant), [expired, expired]);
    p.tick();
    assert!(p.verify(owner.tenant).is_clean());
}

#[test]
fn publication_waits_while_the_audit_chain_cannot_be_anchored() {
    let (p, owner, ws) = setup();
    let tx = World::tx(&owner);
    let object = p.new_object(&owner, ws);
    let content = body(Engine::Nosos, 800);
    // Give the tenant a chain: a rejected upload leaves one record.
    let rejected = p
        .reserve(&owner, ws, object, Engine::Nosos, 800, 1)
        .unwrap()
        .upload_id;
    assert!(p
        .send(&owner, rejected, &body(Engine::Wathaeq, 800))
        .is_err());
    p.tick();
    let upload = p.upload(&owner, ws, object, Engine::Nosos, &content, 1);

    // The checkpointer stops. Two minutes later the chain is stale.
    p.world.clock.advance(121);
    assert_eq!(p.audit.is_stale(owner.tenant), Ok(true));
    let frozen = p
        .reserve(&owner, ws, object, Engine::Nosos, 800, 1)
        .unwrap_err();
    assert_eq!(frozen.code, UploadErrorCode::Unavailable);
    assert_eq!(frozen.code.http_status(), 503);
    assert!(frozen.retry_after_secs.is_some());
    // Validation may finish, publication may not.
    assert_eq!(p.supervisor.run_one(&tx, upload), Ok(Intake::Clean));
    assert!(!p.has_version(&owner, ws, object, 1));
    assert_eq!(
        p.service.status(&owner, upload).unwrap().status,
        UploadPublicStatus::Processing
    );

    // The checkpointer returns: the clean upload is published without a second scan.
    p.tick();
    assert_eq!(p.audit.is_stale(owner.tenant), Ok(false));
    p.advance(JOB_LEASE_SECS + 1);
    assert_eq!(p.supervisor.run_queue(), Ok(1));
    assert_eq!(p.row(&owner, upload).state, Intake::Published);
    assert_eq!((p.scanner.calls(), p.sandbox.calls()), (1, 1));
    assert_eq!(p.world.read(&owner, ws, object, 1).unwrap(), content);
    p.reserve(&owner, ws, object, Engine::Nosos, 800, 2)
        .unwrap();

    // An unreachable audit store fails closed the same way.
    p.audit_store.set_unavailable(true);
    let down = p
        .reserve(&owner, ws, object, Engine::Nosos, 800, 2)
        .unwrap_err();
    assert_eq!(down.code, UploadErrorCode::Unavailable);
    p.audit_store.set_unavailable(false);
}

#[test]
fn a_tenant_runs_two_jobs_at_a_time_and_the_rest_stay_queued() {
    let (p, owner, ws) = setup();
    let tx = World::tx(&owner);
    let object = p.new_object(&owner, ws);
    let upload = p.upload(
        &owner,
        ws,
        object,
        Engine::Nosos,
        &body(Engine::Nosos, 64),
        1,
    );
    let until = p.world.now().plus(JOB_LEASE_SECS);
    let (job_a, job_b) = (id(), id());
    p.limiter.acquire_job(owner.tenant, job_a, until).unwrap();
    p.limiter.acquire_job(owner.tenant, job_b, until).unwrap();
    assert_eq!(
        p.supervisor.run_one(&tx, upload),
        Err(SupervisorError::Busy)
    );
    assert_eq!(p.supervisor.run_queue(), Ok(0));
    let row = p.row(&owner, upload);
    assert_eq!((row.state, row.attempts), (Intake::Quarantined, 0));
    assert_eq!(p.scanner.calls(), 0);
    // Another tenant's jobs are unaffected.
    let (neighbour, their_ws, _) = p.world.provision();
    let theirs = p.new_object(&neighbour, their_ws);
    let other = p.upload(
        &neighbour,
        their_ws,
        theirs,
        Engine::Nosos,
        &body(Engine::Nosos, 64),
        1,
    );
    assert_eq!(
        p.supervisor.run_one(&World::tx(&neighbour), other),
        Ok(Intake::Published)
    );
    // A released slot lets the queue move.
    p.limiter.release_job(owner.tenant, job_a).unwrap();
    assert_eq!(p.supervisor.run_queue(), Ok(1));
    assert_eq!(p.row(&owner, upload).state, Intake::Published);
    // An unreachable quota store keeps uploads private and queued.
    let next = p.upload(
        &owner,
        ws,
        object,
        Engine::Nosos,
        &body(Engine::Nosos, 64),
        2,
    );
    p.quota.set_unavailable(true);
    assert_eq!(
        p.supervisor.run_one(&tx, next),
        Err(SupervisorError::Unavailable)
    );
    p.quota.set_unavailable(false);
    assert_eq!(p.row(&owner, next).state, Intake::Quarantined);
}

#[test]
fn a_scanner_or_sandbox_outside_the_region_is_refused() {
    let p = Pipeline::new(HomeRegion::MeKsa);
    let store: Arc<dyn UploadStore> = p.uploads.clone();
    let foreign_scanner = Arc::new(upload_support::FakeScanner::new(HomeRegion::Eu));
    let foreign_sandbox = Arc::new(upload_support::FakeSandbox::new(HomeRegion::Us));
    let refused = Supervisor::new(
        p.world.drive.clone(),
        store.clone(),
        p.limiter.clone(),
        p.audit.clone(),
        foreign_scanner,
        p.sandbox.clone(),
    );
    assert!(matches!(refused, Err(SupervisorError::Residency)));
    let refused = Supervisor::new(
        p.world.drive.clone(),
        store,
        p.limiter.clone(),
        p.audit.clone(),
        p.scanner.clone(),
        foreign_sandbox,
    );
    assert!(matches!(refused, Err(SupervisorError::Residency)));
}

fn json(body: &[u8]) -> Value {
    serde_json::from_slice(body).unwrap()
}

#[test]
fn the_http_api_reserves_receives_and_reports_sanitized_status() {
    let (p, owner, ws) = setup();
    let object = p.new_object(&owner, ws);
    let content = body(Engine::Wathaeq, 3000);
    let digest =
        base64::Engine::encode(&base64::engine::general_purpose::STANDARD, sha256(&content));
    let request = serde_json::to_vec(&CreateUploadRequest {
        object_id: object,
        engine: Engine::Wathaeq,
        expected_bytes: 3000,
        version: 1,
    })
    .unwrap();
    let post = || {
        RequestHead::new(Method::Post, format!("/workspaces/{}/uploads", ws.0))
            .with_header("content-type", "application/json; charset=utf-8")
    };

    // The idempotency key is required.
    let missing = handle(&p.service, &owner, &post(), &request);
    assert_eq!(missing.head.status, 400);
    let keyed = post().with_header("idempotency-key", "reserve-1");
    let created = handle(&p.service, &owner, &keyed, &request);
    assert_eq!(created.head.status, 201);
    assert_eq!(created.head.get("cache-control"), Some("private, no-store"));
    let created = json(&created.body);
    assert_eq!(created["status"], "receiving");
    let upload_id = created["upload_id"].as_str().unwrap().to_owned();
    assert_eq!(created.as_object().unwrap().len(), 2);
    // Nothing is inferred: unknown fields and unknown engines are refused.
    for bad in [
        format!(
            r#"{{"object_id":"{}","engine":"exe","expected_bytes":1,"version":1}}"#,
            object.0
        ),
        format!(
            r#"{{"object_id":"{}","engine":"nosos","expected_bytes":1,"version":1,"name":"a.docx"}}"#,
            object.0
        ),
        String::from("{}"),
    ] {
        let keyed = post().with_header("idempotency-key", "reserve-2");
        assert_eq!(
            handle(&p.service, &owner, &keyed, bad.as_bytes())
                .head
                .status,
            400
        );
    }

    let put = |media: &str, digest: &str| {
        RequestHead::new(Method::Put, format!("/uploads/{upload_id}/content"))
            .with_header("content-type", media)
            .with_header("content-length", content.len().to_string())
            .with_header(DIGEST_HEADER, format!("sha-256=:{digest}:"))
    };
    let wrong_media = handle(
        &p.service,
        &owner,
        &put("application/pdf", &digest),
        &content,
    );
    assert_eq!(wrong_media.head.status, 415);
    let no_digest = RequestHead::new(Method::Put, format!("/uploads/{upload_id}/content"))
        .with_header("content-type", "application/octet-stream");
    assert_eq!(
        handle(&p.service, &owner, &no_digest, &content).head.status,
        400
    );
    let accepted = handle(
        &p.service,
        &owner,
        &put("application/octet-stream", &digest),
        &content,
    );
    assert_eq!(accepted.head.status, 202);
    assert_eq!(json(&accepted.body)["status"], "processing");

    let get = RequestHead::new(Method::Get, format!("/uploads/{upload_id}"));
    let status = handle(&p.service, &owner, &get, b"");
    assert_eq!(status.head.status, 200);
    assert_eq!(json(&status.body)["status"], "processing");
    assert_eq!(p.supervisor.run_queue(), Ok(1));
    let status = json(&handle(&p.service, &owner, &get, b"").body);
    assert_eq!(status["status"], "published");
    assert_eq!(status["upload_id"], upload_id.as_str());
    assert_eq!(p.world.read(&owner, ws, object, 1).unwrap(), content);

    // Failures are generic and bilingual, with nothing about the file.
    let (outsider, _, _) = p.world.provision();
    let hidden = handle(&p.service, &outsider, &get, b"");
    assert_eq!(hidden.head.status, 404);
    let hidden = json(&hidden.body);
    assert_eq!(hidden["error"], "not_found");
    assert!(!hidden["message"]["en"].as_str().unwrap().is_empty());
    assert!(!hidden["message"]["ar"].as_str().unwrap().is_empty());
    assert_eq!(hidden.as_object().unwrap().len(), 2);
    let unknown = RequestHead::new(Method::Get, "/uploads");
    assert_eq!(handle(&p.service, &owner, &unknown, b"").head.status, 404);
}

#[test]
fn the_deployment_policy_files_match_the_code() {
    use maktab_protocol::audit::{
        CHECKPOINT_INTERVAL_SECS, CHECKPOINT_MAX_RECORDS, CHECKPOINT_STALE_SECS, RETENTION_SECS,
    };
    use maktab_protocol::upload::{
        MAX_ACTIVE_JOBS_PER_TENANT, MAX_INFRASTRUCTURE_RETRIES, MAX_JOB_PROCESSES,
        MAX_JOB_SCRATCH_BYTES,
    };
    use maktab_server::worker::budgets::{SandboxPolicy, PROFILE_VER};

    let deployments = [
        (
            include_str!("../../../deploy/cranl/worker/sandbox-policy.toml"),
            include_str!("../../../deploy/cranl/worker/worm-policy.toml"),
            include_str!("../../../deploy/cranl/worker/kms-policy.toml"),
        ),
        (
            include_str!("../../../deploy/enterprise-gcc/worker/sandbox-policy.toml"),
            include_str!("../../../deploy/enterprise-gcc/worker/worm-policy.toml"),
            include_str!("../../../deploy/enterprise-gcc/worker/kms-policy.toml"),
        ),
    ];
    let policy = SandboxPolicy::for_engine(Engine::Nosos);
    assert!(policy.is_isolated());
    let budget = policy.budget;
    for (sandbox, worm, kms) in deployments {
        let has = |file: &str, line: String| {
            assert!(
                file.lines().any(|found| found.trim() == line),
                "missing `{line}`"
            );
        };
        has(sandbox, format!("profile_ver = {PROFILE_VER}"));
        for denied in [
            "network",
            "credentials",
            "inherited_sockets",
            "writable_persistent_mounts",
            "privilege_changes",
            "shell",
            "active_content",
        ] {
            has(sandbox, format!("{denied} = false"));
        }
        has(sandbox, String::from("read_only_runtime = true"));
        has(sandbox, String::from("restricted_syscalls = true"));
        has(sandbox, format!("max_processes = {MAX_JOB_PROCESSES}"));
        has(sandbox, format!("scratch_bytes = {MAX_JOB_SCRATCH_BYTES}"));
        has(sandbox, format!("rss_bytes = {}", budget.rss_bytes));
        has(sandbox, format!("cpu_ms = {}", budget.cpu_ms));
        has(sandbox, format!("wall_ms = {}", budget.wall_ms));
        has(sandbox, format!("output_bytes = {}", budget.output_bytes));
        has(sandbox, format!("lease_secs = {JOB_LEASE_SECS}"));
        has(
            sandbox,
            format!("max_active_per_tenant = {MAX_ACTIVE_JOBS_PER_TENANT}"),
        );
        has(
            sandbox,
            format!("max_queued_per_tenant = {MAX_QUEUED_JOBS_PER_TENANT}"),
        );
        has(
            sandbox,
            format!("max_infrastructure_retries = {MAX_INFRASTRUCTURE_RETRIES}"),
        );
        has(sandbox, format!("staging_ttl_secs = {STAGING_TTL_SECS}"));
        has(worm, format!("interval_secs = {CHECKPOINT_INTERVAL_SECS}"));
        has(worm, format!("max_records = {CHECKPOINT_MAX_RECORDS}"));
        has(worm, format!("stale_after_secs = {CHECKPOINT_STALE_SECS}"));
        has(worm, format!("min_secs = {RETENTION_SECS}"));
        has(worm, String::from("overwrite = false"));
        has(kms, String::from("local_signer_allowed = false"));
        has(kms, String::from("exportable = false"));
        // Keys are named, never written down.
        for file in [sandbox, worm, kms] {
            assert!(!file.contains("-----BEGIN"));
            assert!(!file.contains("kms://"));
        }
    }
}

#[test]
fn the_final_reference_of_a_clean_upload_is_written_once() {
    let (p, owner, ws) = setup();
    let tx = World::tx(&owner);
    let object = p.new_object(&owner, ws);
    let content = body(Engine::Shara2e7, 300);
    let upload = p.upload(&owner, ws, object, Engine::Shara2e7, &content, 1);
    let now = p.world.now();
    let lease = Lease {
        job_id: id(),
        until: now.plus(JOB_LEASE_SECS),
    };
    let job_id = lease.job_id;
    p.uploads
        .apply(&tx, upload, now, Change::Leased(lease))
        .unwrap();
    p.uploads
        .apply(&tx, upload, now, Change::Clean { job_id })
        .unwrap();
    let first = BlobName([7; 32]);
    let other = BlobName([8; 32]);
    let row = p
        .uploads
        .apply(
            &tx,
            upload,
            now,
            Change::FinalRef {
                job_id,
                blob_ref: first,
            },
        )
        .unwrap();
    assert_eq!(row.final_ref, Some(first));
    // Confirming the same reference is harmless; a different one is refused.
    assert!(p
        .uploads
        .apply(
            &tx,
            upload,
            now,
            Change::FinalRef {
                job_id,
                blob_ref: first,
            },
        )
        .is_ok());
    assert_eq!(
        p.uploads.apply(
            &tx,
            upload,
            now,
            Change::FinalRef {
                job_id,
                blob_ref: other,
            },
        ),
        Err(UploadStoreError::Conflict)
    );
    assert_eq!(p.row(&owner, upload).final_ref, Some(first));
}
