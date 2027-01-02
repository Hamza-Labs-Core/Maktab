//! Kill a real offline writer at a known point in its SQL transaction.
//! The disposable authority completes each request in its own process.
use super::authority::{Authority, Stop, AT};
use super::restart::{identity_dirs, key};
use super::*;
use maktab_protocol::drive::DriveScope;
use maktab_server::auth::inventory::{
    CurrentInventory, HistoryKind, InventoryScope, InventoryStore, InventoryUpdate,
    InventoryWriter, TrustedInventories,
};
use maktab_server::auth::ledger_files::SingleTenantBindingLedger;
use maktab_server::clock::ManualClock;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::os::unix::process::ExitStatusExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

const CHILD: &str = "MAKTAB_TEST_WRITER_CHILD";

struct BarrierStore {
    authority: Authority,
    stop: Stop,
}

impl BarrierStore {
    fn pause(&self, point: Stop) {
        if self.stop == point {
            // The parent holds stdin open until SIGKILL. If it disappears,
            // exit without ever allowing the writer to proceed to commit.
            std::io::stderr().write_all(b"paused").unwrap();
            let _ = std::io::stdin().read_exact(&mut [0]);
            std::process::exit(1);
        }
    }
}

impl TrustedInventories for BarrierStore {
    fn current(&self, scope: InventoryScope) -> Result<Option<CurrentInventory>, StoreError> {
        self.authority.current(scope)
    }
}

impl InventoryStore for BarrierStore {
    fn reserve(&self, update: &InventoryUpdate<'_>) -> Result<(), StoreError> {
        self.authority.reserve(update)?;
        self.pause(Stop::AfterReserve);
        Ok(())
    }

    fn publish(&self, update: &InventoryUpdate<'_>) -> Result<(), StoreError> {
        // The real writer has already synced the receipt and its directory.
        self.pause(Stop::AfterSync);
        self.authority.publish(update)?;
        self.pause(Stop::AfterPublish);
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
struct WriterInput {
    scope: InventoryScope,
    history: Uuid,
    tenure: Uuid,
    ledger: PathBuf,
    storage: PathBuf,
    stop: Stop,
    login: String,
}

#[test]
fn child_writer() {
    if std::env::var_os(CHILD).is_none() {
        return;
    }
    let mut line = String::new();
    std::io::stdin().read_line(&mut line).unwrap();
    let input: WriterInput = serde_json::from_str(&line).unwrap();
    let mut client = Client::connect(&input.login, NoTls).unwrap();
    let scope = input.scope;
    let writer = InventoryWriter::new(
        scope.environment,
        Arc::new(BarrierStore {
            authority: Authority::new(&input.storage),
            stop: input.stop,
        }),
        Arc::new(ManualClock::new(AT)),
    );
    match scope.kind {
        HistoryKind::DriveMembership(workspace_id) => {
            let workspace = DriveScope {
                region: scope.region,
                tenant_id: scope.tenant,
                workspace_id,
            };
            let mut drive = MembershipLedger::recover_with_inventory(
                &input.ledger,
                workspace,
                input.history,
                writer,
            )
            .unwrap();
            drive
                .revoke_membership(
                    &mut client,
                    ActorId(A),
                    input.tenure,
                    Restriction::Ends(UnixTime(4_000_000_000)),
                )
                .unwrap();
        }
        HistoryKind::Identity => {
            let ledger = SingleTenantBindingLedger::open_with_inventory(
                &input.ledger,
                scope.region,
                scope.tenant,
                input.history,
                writer,
            )
            .unwrap();
            let (restore, _) =
                PgIdentityRestore::open(scope.region, client, Arc::new(ledger), AT).unwrap();
            restore
                .revoke_org_membership(
                    scope.tenant,
                    ActorId(A),
                    input.tenure,
                    MemberStatus::Suspended,
                    AT,
                )
                .unwrap();
        }
    }
    panic!("writer passed the interruption point");
}

fn interrupt(input: &WriterInput) {
    // Only the relevant disposable role URL enters the writer, via stdin.
    // No request values or child diagnostics reach command lines or CI logs.
    let mut bytes = serde_json::to_vec(input).unwrap();
    bytes.push(b'\n');
    let (mut signal, peer) = UnixStream::pair().unwrap();
    signal
        .set_read_timeout(Some(Duration::from_secs(60)))
        .unwrap();
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "writer_exit::child_writer", "--nocapture"])
        .env_clear()
        .env(CHILD, "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(OwnedFd::from(peer))
        .spawn()
        .unwrap();
    let mut marker = [0; 6];
    let ready = child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(&bytes)
        .and_then(|()| signal.read_exact(&mut marker));
    // Always reap the child, including on timeout or an unexpected early exit.
    let killed = child.kill();
    let status = child.wait().unwrap();
    assert!(
        ready.is_ok() && &marker == b"paused",
        "writer missed its barrier"
    );
    killed.unwrap();
    assert_eq!(status.signal(), Some(9));
}

fn startup(
    db: &IdentityDb,
    region: HomeRegion,
    ledger: SingleTenantBindingLedger,
) -> (PgIdentityRestore, Startup) {
    let client = Client::connect(&db.restore_url, NoTls).unwrap();
    PgIdentityRestore::open(region, client, Arc::new(ledger), AT).unwrap()
}

// The identity directory stays in place throughout. A published suspension
// must survive the writer's lost transaction and replay exactly once.
fn interrupt_identity(db: &IdentityDb, owner: &mut Client, input: WriterInput) {
    let scope = input.scope;
    let root = &input.ledger;
    let history = input.history;
    let stop = input.stop;
    interrupt(&input);
    owner
        .batch_execute("SELECT 1 FROM org_members FOR UPDATE")
        .unwrap();
    assert!(flag(
        owner,
        "SELECT status='active' AND NOT EXISTS (SELECT FROM auth_ledger_applied) FROM org_members"
    ));
    let files = fs::read_dir(root.join("regional-binding-removals"))
        .unwrap()
        .map(|entry| entry.unwrap())
        .filter(|entry| entry.file_name() != "manifest")
        .count();
    assert_eq!(files, usize::from(stop != Stop::AfterReserve));
    let cold = Authority::new(&input.storage);
    let open = || {
        SingleTenantBindingLedger::open_with_inventory(
            root,
            scope.region,
            scope.tenant,
            history,
            cold.writer(),
        )
    };
    if stop == Stop::AfterPublish {
        for redone in [1, 0] {
            let (_restore, started) = startup(db, scope.region, open().unwrap());
            assert_eq!(started, Startup::Ready { redone });
            assert!(flag(owner,
                "SELECT status='suspended' AND (SELECT count(*)=1 FROM auth_ledger_applied) FROM org_members"
            ));
        }
    } else {
        assert!(cold.current(scope).unwrap().is_none());
        assert!(open().is_err());
    }
}

#[test]
fn killed_writers_leave_pending_scopes_closed_and_published_receipts_replayable() {
    for (region, label, stop) in [
        (HomeRegion::MeKsa, "kill_reserved", Stop::AfterReserve),
        (HomeRegion::Eu, "kill_synced", Stop::AfterSync),
        (HomeRegion::Us, "kill_published", Stop::AfterPublish),
    ] {
        let Some(db) = IdentityDb::with_fixture(label, |_| {}) else {
            return;
        };
        let mut owner = db.superuser();
        let scope = regional_workspace(&mut owner, region);
        enable_history_lock(&mut owner);
        enable_org_operations(&mut owner);
        enable_drive_observation(&mut owner);
        let storage = tempfile::tempdir().unwrap();
        let store = Authority::new(storage.path());
        let identity = tempfile::tempdir().unwrap();
        let root = identity.path().canonicalize().unwrap();
        identity_dirs(&root);
        let identity_id = fresh();
        let identity_key = key(region, HistoryKind::Identity);
        store.authorize(identity_key, identity_id).unwrap();
        let ledger = SingleTenantBindingLedger::provision_with_inventory(
            &root,
            region,
            scope.tenant_id,
            identity_id,
            store.writer(),
        )
        .unwrap();
        let (restore, started) = startup(&db, region, ledger);
        assert_eq!(started, Startup::Ready { redone: 0 });
        let evidence = removal_evidence(region, "restore-user", "restore-subject");
        let clock = ManualClock::new(AT);
        let check = |drive: &MembershipLedger, reader: &dyn TrustedInventories| {
            restore.check_regional_membership(scope, drive, reader, 1, &evidence, &clock)
        };

        // Start from a committed, nonempty prefix. Retain both the open
        // handle and a complete copy of the Drive directory at this point.
        let workspace = tempfile::tempdir().unwrap();
        let mount = workspace.path().canonicalize().unwrap();
        let dir = mount.join("current");
        let backup = mount.join("backup");
        let retained = mount.join("retained");
        fs::create_dir(&dir).unwrap();
        fs::create_dir(&backup).unwrap();
        let drive_id = fresh();
        let drive_key = key(region, HistoryKind::DriveMembership(scope.workspace_id));
        store.authorize(drive_key, drive_id).unwrap();
        let mut stale =
            MembershipLedger::provision_with_inventory(&dir, scope, drive_id, store.writer())
                .unwrap();
        let mut admin = db.db.connect_admin_role().0;
        let head = stale
            .revoke_membership(
                &mut admin,
                ActorId(A),
                drive_tenure(&mut owner, A),
                Restriction::Ends(UnixTime(4_102_444_800)),
            )
            .unwrap();
        drop(admin);
        for entry in fs::read_dir(&dir).unwrap() {
            let entry = entry.unwrap();
            fs::copy(entry.path(), backup.join(entry.file_name())).unwrap();
        }
        let cached = FixtureInventories::snapshot(
            store.current(identity_key).unwrap().unwrap(),
            store.current(drive_key).unwrap().unwrap(),
        );
        assert_eq!(check(&stale, &cached), Ok(()));
        interrupt(&WriterInput {
            scope: drive_key,
            history: drive_id,
            tenure: drive_tenure(&mut owner, A),
            ledger: dir.clone(),
            storage: storage.path().into(),
            stop,
            login: db.db.admin_role_url().to_owned(),
        });
        // Waiting on the same row proves PostgreSQL released the dead
        // writer's transaction before we inspect its effects.
        owner
            .batch_execute("SET lock_timeout='15s'; SELECT 1 FROM workspaces FOR UPDATE")
            .unwrap();
        assert!(flag(
            &mut owner,
            "SELECT expires_at=to_timestamp(4102444800)
             AND (SELECT count(*)=1 FROM drive_ledger_applied) FROM workspace_members"
        ));
        assert_eq!(
            dir.join("00000000000000000002").exists(),
            stop != Stop::AfterReserve
        );
        let cold = Authority::new(storage.path());
        let recover =
            || MembershipLedger::recover_with_inventory(&dir, scope, drive_id, cold.writer());
        if stop != Stop::AfterPublish {
            assert!(cold.current(drive_key).unwrap().is_none());
            assert!(recover().is_err());
        }

        // The whole older directory, cached evidence, SQL and head agree.
        // The independent authority still remembers the interrupted write.
        fs::rename(&dir, &retained).unwrap();
        fs::rename(&backup, &dir).unwrap();
        assert!(recover().is_err());
        assert!(
            MembershipLedger::open_with_inventory(&dir, scope, drive_id, head, cold.writer())
                .is_err()
        );
        assert_eq!(check(&stale, &cached), Err(StoreError::Unavailable));
        drop(stale);
        fs::rename(&dir, &backup).unwrap();
        fs::rename(&retained, &dir).unwrap();
        if stop == Stop::AfterPublish {
            let active = cold.current(drive_key).unwrap().unwrap().inventory;
            let latest = active.files[&InventoryFile::DriveMembership(2)];
            assert_ne!(latest, head);
            let mut admin = db.db.connect_admin_role().0;
            let mut app = db.db.connect_app().0;
            for pass in 0..2 {
                let drive = recover().unwrap();
                assert_eq!(drive.head(), latest);
                if pass == 0 {
                    assert_eq!(check(&drive, &cold), Err(StoreError::Unavailable));
                }
                drive
                    .reconcile_membership(&mut app, &mut admin, ActorId(A), now())
                    .unwrap();
                assert_eq!(check(&drive, &cold), Ok(()));
                assert!(flag(
                    &mut owner,
                    "SELECT expires_at=to_timestamp(4000000000)
                     AND (SELECT count(*)=3 FROM drive_ledger_applied) FROM workspace_members"
                ));
            }
        } else {
            assert!(recover().is_err());
        }
        drop(restore);

        let tenure = owner
            .query_one("SELECT tenure FROM org_members", &[])
            .unwrap()
            .get(0);
        interrupt_identity(
            &db,
            &mut owner,
            WriterInput {
                scope: identity_key,
                history: identity_id,
                tenure,
                ledger: root,
                storage: storage.path().into(),
                stop,
                login: db.restore_url.clone(),
            },
        );
    }
}
