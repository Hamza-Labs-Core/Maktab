#![cfg(all(feature = "cloud", not(target_arch = "wasm32")))]
use maktab_protocol::{DocumentId, HomeRegion, OperationId};
use maktab_sdk::{mirror::*, runtime::CloudRuntime};
use std::{
    path::Path,
    sync::{Arc, Mutex},
};
use uuid::Uuid;
use zeroize::Zeroizing;

#[path = "desktop/folder.rs"]
mod folder;

fn scope() -> Scope {
    Scope {
        environment: "prod".into(),
        domain: "shared".into(),
        issuer: "issuer".into(),
        account: Uuid::nil(),
        tenant: Uuid::nil(),
        workspace: Uuid::nil(),
        region: HomeRegion::MeKsa,
    }
}
fn open(path: &Path) -> Mirror {
    Mirror::open(
        path,
        &scope(),
        Zeroizing::new([7; 32]),
        Grant::SharedUntil(100000),
        0,
    )
    .unwrap()
}
fn edit(i: u128) -> Batch {
    Batch {
        doc: DocumentId(Uuid::nil()),
        epoch: 1,
        acl: 1,
        version: i as i64 - 1,
        op: OperationId(Uuid::from_u128(i)),
        delta: b"private-body-canary".to_vec(),
        projection: vec![1],
        manifest: vec![2],
    }
}
// Stand-in for the regional ACK contract, outside the local mirror transaction.
fn accept(path: &Path, op: OperationId) -> usize {
    let server = rusqlite::Connection::open(path.with_extension("remote")).unwrap();
    server
        .execute_batch("CREATE TABLE IF NOT EXISTS effects(op BLOB PRIMARY KEY)")
        .unwrap();
    server
        .execute("INSERT OR IGNORE INTO effects VALUES(?)", [op.0.as_bytes()])
        .unwrap()
}
#[test]
fn crash_child() {
    if let Some(path) = std::env::var_os("MAKTAB_TEST_CRASH_DB") {
        let mut db = open(Path::new(&path));
        db.commit(&edit(1), 0).unwrap();
        let lease = db.acquire(1).unwrap();
        let item = db.claim(lease, 2).unwrap().unwrap();
        assert_eq!(accept(Path::new(&path), item.op), 1);
        std::process::exit(17)
    }
}
#[test]
fn interrupted_claim_reopens_once() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mirror");
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "crash_child"])
        .env("MAKTAB_TEST_CRASH_DB", &path)
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(17));
    let mut db = open(&path);
    assert_eq!(db.pending().unwrap(), 1);
    let receipt = db.commit(&edit(1), 3).unwrap();
    assert_eq!(db.pending().unwrap(), 1);
    let mut conflict = edit(1);
    conflict.delta.clear();
    assert_eq!(db.commit(&conflict, 4), Err(Error::Conflict));
    assert_eq!(db.acquire(10), Err(Error::Busy));
    let lease = db.acquire(16000).unwrap();
    let item = db.claim(lease, 16001).unwrap().unwrap();
    assert_eq!(item.op, receipt.op);
    assert_eq!(accept(&path, item.op), 0);
    db.ack(lease, item.op, 16002).unwrap();
    drop(db);
    let mut db = open(&path);
    assert_eq!(db.pending().unwrap(), 0);
    assert_eq!(db.commit(&edit(1), 17000).unwrap(), receipt);
}
#[test]
fn stale_owner_cannot_ack_or_advance_cursor() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mirror");
    let mut a = open(&path);
    let mut b = open(&path);
    let old = a.acquire(0).unwrap();
    b.commit(&edit(1), 1).unwrap();
    let op = a.claim(old, 2).unwrap().unwrap().op;
    a.renew(old, 5000).unwrap();
    assert_eq!(b.acquire(16000), Err(Error::Busy));
    let new = b.acquire(20001).unwrap();
    assert_eq!(a.ack(old, op, 20002), Err(Error::Stale));
    let delta = Delta {
        doc: edit(1).doc,
        epoch: 1,
        sequence: 1,
        op,
        bytes: vec![42],
    };
    assert_eq!(a.ingest(old, &delta, 20002), Err(Error::Stale));
    assert_eq!(b.ingest(new, &delta, 20002), Ok(1));
    assert_eq!(b.ingest(new, &delta, 20003), Ok(1));
    assert_eq!(
        b.ingest(
            new,
            &Delta {
                sequence: 3,
                ..delta
            },
            20004
        ),
        Err(Error::Gap)
    );
    assert_eq!(b.claim(new, 20005).unwrap().unwrap().op, op);
    assert_eq!(b.renew(new, 20000), Err(Error::Stale));
}
#[test]
fn retry_survives_reopen_and_blocks_dependent_edits() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mirror");
    let mut db = open(&path);
    let lease = db.acquire(0).unwrap();
    db.commit(&edit(1), 1).unwrap();
    db.commit(&edit(2), 2).unwrap();
    let op = db.claim(lease, 3).unwrap().unwrap().op;
    let due = db.retry(lease, op, 4).unwrap();
    assert!((504..=1004).contains(&due));
    db.release(lease, 5).unwrap();
    drop(db);
    let mut db = open(&path);
    let lease = db.acquire(6).unwrap();
    assert!(db.claim(lease, due - 1).unwrap().is_none());
    assert_eq!(db.claim(lease, due).unwrap().unwrap().op, op);
    db.reject(lease, op, due + 1).unwrap();
    assert_eq!(db.state(edit(1).doc, due + 2).unwrap(), SyncState::Recovery);
    assert!(db.claim(lease, due + 3).unwrap().is_none());
}
#[test]
fn scoped_encryption_and_policy() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mirror");
    let mut db = open(&path);
    db.commit(&edit(1), 0).unwrap();
    assert_eq!(db.commit(&edit(2), 100000), Err(Error::Locked));
    for file in std::fs::read_dir(dir.path()).unwrap() {
        assert!(!std::fs::read(file.unwrap().path())
            .unwrap()
            .windows(b"private-body-canary".len())
            .any(|w| w == b"private-body-canary"));
    }
    let mut wrong = scope();
    wrong.tenant = Uuid::from_u128(8);
    assert!(matches!(
        Mirror::open(
            &path,
            &wrong,
            Zeroizing::new([7; 32]),
            Grant::SharedUntil(100),
            0
        ),
        Err(Error::Recovery)
    ));
    assert!(matches!(
        Mirror::open(
            &path,
            &scope(),
            Zeroizing::new([7; 32]),
            Grant::Restricted,
            0
        ),
        Err(Error::Locked)
    ));
}
#[test]
fn concurrent_resume_and_shutdown_drain() {
    let runtime = CloudRuntime::default();
    assert!(!runtime.started());
    let ids = Arc::new(Mutex::new(Vec::new()));
    std::thread::scope(|s| {
        for _ in 0..8 {
            let ids = ids.clone();
            let rt = &runtime;
            s.spawn(move || {
                assert!(rt
                    .try_submit(async move {
                        ids.lock().unwrap().push(std::thread::current().id());
                    })
                    .is_ok())
            });
        }
    });
    assert!(runtime.started());
    runtime.shutdown().unwrap();
    let ids = ids.lock().unwrap();
    assert_eq!(ids.len(), 8);
    assert!(ids.iter().all(|id| *id == ids[0]));
}

#[test]
fn mirror_log_child() {
    let Some(root) = std::env::var_os("MAKTAB_TEST_MIRROR_LOG_ROOT") else {
        return;
    };
    let root = Path::new(&root);
    let subscriber = maktab_telemetry::subscriber(maktab_telemetry::TelemetryConfig {
        log_dir: root.join("logs"),
    })
    .unwrap();
    tracing::subscriber::with_default(subscriber, || {
        let mut db = open(&root.join("secret-path-canary"));
        let mut b = edit(1);
        b.manifest = b"Bearer secret-token-canary".to_vec();
        db.commit(&b, 0).unwrap();
        let lease = db.acquire(1).unwrap();
        db.claim(lease, 2).unwrap().unwrap();
        db.ack(lease, b.op, 3).unwrap();
    });
}

#[test]
fn logs_correlate_receipts_without_content_or_paths() {
    // Tracing caches callsite interest process-wide. Isolate the first mirror
    // commit from parallel tests that commit without a subscriber, and wait
    // for the writer to close before inspecting the files.
    let dir = tempfile::tempdir().unwrap();
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "mirror_log_child"])
        .env("MAKTAB_TEST_MIRROR_LOG_ROOT", dir.path())
        .status()
        .unwrap();
    assert!(status.success(), "mirror log child exited with {status}");
    let log_dir = dir.path().join("logs");
    let logs = std::fs::read_dir(log_dir)
        .unwrap()
        .map(|f| std::fs::read_to_string(f.unwrap().path()).unwrap())
        .collect::<String>();
    assert!(logs.contains("mirror.commit"));
    assert!(logs.contains(&edit(1).op.0.to_string()));
    assert!(!logs.contains("canary"));
}

#[test]
fn quota_failure_rolls_back_version_and_newer_schema_is_preserved() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mirror");
    let mut db = open(&path);
    let sql = rusqlite::Connection::open(&path).unwrap();
    sql.execute_batch(
        "CREATE TRIGGER full_disk BEFORE INSERT ON outbox BEGIN SELECT RAISE(ABORT,'full'); END;",
    )
    .unwrap();
    assert_eq!(db.commit(&edit(1), 0), Err(Error::Storage));
    assert!(db.changes_since(0).unwrap().is_empty());
    sql.execute_batch("DROP TRIGGER full_disk").unwrap();
    db.commit(&edit(1), 1).unwrap();
    assert!(db.load(edit(1).doc, 1, 2).unwrap() == edit(1));
    drop(db);
    sql.execute_batch("PRAGMA user_version=99").unwrap();
    assert!(matches!(
        Mirror::open(
            &path,
            &scope(),
            Zeroizing::new([7; 32]),
            Grant::SharedUntil(100),
            0
        ),
        Err(Error::Recovery)
    ));
    assert_eq!(
        sql.query_row("SELECT count(*) FROM outbox", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        1
    );
}

#[test]
fn shutdown_waits_for_blocking_receipt_and_replay() {
    use maktab_sdk::runtime::{Delivery, StoreLane};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mirror");
    let worker_path = path.clone();
    let runtime = CloudRuntime::default();
    assert!(runtime
        .try_submit(async move {
            let lane = StoreLane::open(move || {
                Mirror::open(
                    &worker_path,
                    &scope(),
                    Zeroizing::new([7; 32]),
                    Grant::SharedUntil(i64::MAX),
                    0,
                )
            })
            .await
            .unwrap();
            let lease = lane
                .run(|db| {
                    db.commit(&edit(1), 0)?;
                    let time = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap()
                        .as_millis() as i64;
                    db.acquire(time)
                })
                .await
                .unwrap();
            assert!(lane
                .replay_one(lease, |b| async move {
                    assert!(b == edit(1));
                    Delivery::Accepted
                })
                .await
                .unwrap());
        })
        .is_ok());
    runtime.shutdown().unwrap();
    let db = open(&path);
    assert_eq!(db.pending().unwrap(), 0);
    assert!(db.load(edit(1).doc, 1, 1).unwrap() == edit(1));
    assert_eq!(db.changes_since(0).unwrap().len(), 2);
}
