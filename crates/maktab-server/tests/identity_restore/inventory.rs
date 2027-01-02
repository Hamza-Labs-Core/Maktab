//! Static reader fixtures for independent corruption and legacy ledger tests.
use super::*;
use maktab_crypto::sha256;
use maktab_protocol::drive::DriveScope;
use maktab_protocol::WorkspaceId;
use maktab_server::auth::inventory::{
    CurrentInventory, HistoryInventory, HistoryKind, InventoryScope, TrustedInventories,
};
use maktab_server::auth::ledger_files::SingleTenantBindingLedger;
use maktab_server::clock::{Clock, ManualClock};
use std::cell::{Cell, RefCell};
use std::fs;
use std::path::Path;

#[derive(Clone)]
pub(super) struct FixtureInventories {
    identity: RefCell<CurrentInventory>,
    drive: RefCell<CurrentInventory>,
}

impl FixtureInventories {
    pub(super) fn snapshot(identity: CurrentInventory, drive: CurrentInventory) -> Self {
        Self {
            identity: RefCell::new(identity),
            drive: RefCell::new(drive),
        }
    }

    pub(super) fn provisioned(scope: DriveScope, identity: &Path, drive: &Path) -> Self {
        let capture = |root: &Path, kind, key: &str| {
            let manifest = fs::read(root.join("manifest")).unwrap();
            let fields: serde_json::Value = serde_json::from_slice(&manifest).unwrap();
            let at = UnixTime(support::START_TIME);
            RefCell::new(CurrentInventory {
                valid_from: at,
                expires_at: at.plus(600),
                inventory: HistoryInventory {
                    scope: InventoryScope {
                        environment: AuthEnvironment::Qa,
                        tenant: scope.tenant_id,
                        region: scope.region,
                        kind,
                    },
                    history_id: fields[key].as_str().unwrap().parse().unwrap(),
                    manifest_sha256: sha256(&manifest),
                    files: BTreeMap::new(),
                },
            })
        };
        Self {
            identity: capture(
                &identity.join("regional-binding-removals"),
                HistoryKind::Identity,
                "history_id",
            ),
            drive: capture(
                drive,
                HistoryKind::DriveMembership(scope.workspace_id),
                "history",
            ),
        }
    }

    pub(super) fn record(&self, root: &Path, file: InventoryFile) {
        let (slot, path) = match file {
            InventoryFile::Binding(id) => (
                &self.identity,
                root.join("identity-revocations").join(id.to_string()),
            ),
            InventoryFile::Regional(id) => (
                &self.identity,
                root.join("regional-binding-removals").join(id.to_string()),
            ),
            InventoryFile::DriveMembership(n) => (&self.drive, root.join(format!("{n:020}"))),
        };
        let digest = sha256(&fs::read(path).unwrap());
        assert!(slot
            .borrow_mut()
            .inventory
            .files
            .insert(file, digest)
            .is_none());
    }

    // Called with a known-good observation. Corrupt or omit each file in
    // isolation, including earlier entries while leaving the tail intact.
    pub(super) fn require_every_file(&self, check: impl Fn(&Self) -> Result<(), StoreError>) {
        assert_eq!(check(self), Ok(()));
        for history in [&self.identity, &self.drive] {
            for &file in history.borrow().inventory.files.keys() {
                let altered = self.clone();
                let slot = match file {
                    InventoryFile::DriveMembership(_) => &altered.drive,
                    _ => &altered.identity,
                };
                slot.borrow_mut().inventory.files.get_mut(&file).unwrap()[0] ^= 1;
                assert_eq!(check(&altered), Err(StoreError::Unavailable));
                let mut digest = slot.borrow_mut().inventory.files.remove(&file).unwrap();
                assert_eq!(check(&altered), Err(StoreError::Unavailable));
                digest[0] ^= 1;
                let wrong_name = match file {
                    InventoryFile::Binding(id) => InventoryFile::Regional(id),
                    InventoryFile::Regional(id) => InventoryFile::Binding(id),
                    InventoryFile::DriveMembership(_) => InventoryFile::DriveMembership(u64::MAX),
                };
                slot.borrow_mut().inventory.files.insert(wrong_name, digest);
                assert_eq!(check(&altered), Err(StoreError::Unavailable));
            }
        }
    }
}

impl TrustedInventories for FixtureInventories {
    fn current(&self, scope: InventoryScope) -> Result<Option<CurrentInventory>, StoreError> {
        let slot = match scope.kind {
            HistoryKind::Identity => &self.identity,
            HistoryKind::DriveMembership(_) => &self.drive,
        };
        let answer = slot.borrow();
        Ok((scope == answer.inventory.scope).then(|| answer.clone()))
    }
}

struct Reader<F>(F);

impl<F> TrustedInventories for Reader<F>
where
    F: Fn(InventoryScope) -> Result<Option<CurrentInventory>, StoreError>,
{
    fn current(&self, scope: InventoryScope) -> Result<Option<CurrentInventory>, StoreError> {
        (self.0)(scope)
    }
}

#[test]
fn legacy_identity_scan_checks_each_digest_and_directory_without_a_writer() {
    let scope = DriveScope {
        region: HomeRegion::Eu,
        tenant_id: TenantId(T),
        workspace_id: WorkspaceId(fresh()),
    };
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    for name in ["identity-revocations", "regional-binding-removals"] {
        fs::create_dir(root.join(name)).unwrap();
    }
    let ledger = Arc::new(
        SingleTenantBindingLedger::provision(
            &root,
            scope.region,
            AuthEnvironment::Qa,
            scope.tenant_id,
            fresh(),
        )
        .unwrap(),
    );
    let (workspace, _drive) = workspace_ledger(scope);
    let source = FixtureInventories::provisioned(scope, &root, workspace.path());
    let recorder = IdentityRecorder::new(ledger.clone(), Arc::new(OsRandom));
    let binding = fresh();
    let removal = fresh();
    let at = UnixTime(support::START_TIME);
    recorder
        .append(
            binding,
            IdentityRevocation::Binding {
                tenant: scope.tenant_id,
                binding_ver: 2,
                enabled: false,
            },
            at,
        )
        .unwrap();
    source.record(&root, InventoryFile::Binding(binding));
    recorder
        .append(removal, regional_removal(fresh()), at)
        .unwrap();
    source.record(&root, InventoryFile::Regional(removal));

    // No attached authority can reject altered evidence ahead of the scan.
    source.require_every_file(|reader| {
        ledger
            .read_verified(&reader.identity.borrow().inventory)
            .map(|_| ())
    });
}

#[test]
fn both_passes_require_current_evidence_for_the_exact_deployment_and_history() {
    let Some(db) = IdentityDb::with_fixture("inventory_scope", |_| {}) else {
        return;
    };
    let mut owner = db.superuser();
    let scope = regional_workspace(&mut owner, HomeRegion::Us);
    let identity = tempfile::tempdir().unwrap();
    let (restore, _) = open_offline_org(&db, scope.region, &mut owner, identity.path());
    enable_drive_observation(&mut owner);
    let (dir, drive) = workspace_ledger(scope);
    let source = FixtureInventories::provisioned(scope, identity.path(), dir.path());
    let at = UnixTime(support::START_TIME);
    let clock = ManualClock::new(at);
    let evidence = removal_evidence(scope.region, "restore-user", "restore-subject");
    let check = |reader: &dyn TrustedInventories| {
        restore.check_regional_membership(scope, &drive, reader, 1, &evidence, &clock)
    };
    assert_eq!(check(&source), Ok(()));
    for target in [
        HistoryKind::Identity,
        HistoryKind::DriveMembership(scope.workspace_id),
    ] {
        let other_kind = match target {
            HistoryKind::Identity => HistoryKind::DriveMembership(scope.workspace_id),
            HistoryKind::DriveMembership(_) => HistoryKind::Identity,
        };
        let extra = match target {
            HistoryKind::Identity => InventoryFile::Binding(fresh()),
            HistoryKind::DriveMembership(_) => InventoryFile::DriveMembership(1),
        };
        let expected = match target {
            HistoryKind::Identity => source.identity.borrow(),
            HistoryKind::DriveMembership(_) => source.drive.borrow(),
        };
        let reject = |label: &str, reply: Result<Option<CurrentInventory>, StoreError>| {
            for pass in [1, 2] {
                let reads = Cell::new(0);
                let reader = Reader(|key: InventoryScope| {
                    if key.kind == target {
                        reads.set(reads.get() + 1);
                        if reads.get() == pass {
                            return reply.clone();
                        }
                    }
                    source.current(key)
                });
                assert_eq!(
                    check(&reader),
                    Err(StoreError::Unavailable),
                    "{label} on pass {pass}"
                );
                assert_eq!(reads.get(), pass);
            }
        };
        reject("missing", Ok(None));
        reject("unavailable", Err(StoreError::Unavailable));
        let mismatch = |label: &str, change: &dyn Fn(&mut CurrentInventory)| {
            let mut answer = expected.clone();
            change(&mut answer);
            reject(label, Ok(Some(answer)));
        };
        mismatch("expired", &|e| e.expires_at = at);
        mismatch("future", &|e| e.valid_from = at.plus(1));
        mismatch("environment", &|e| {
            e.inventory.scope.environment = AuthEnvironment::Stage
        });
        mismatch("region", &|e| e.inventory.scope.region = HomeRegion::MeKsa);
        mismatch("tenant", &|e| e.inventory.scope.tenant = TenantId(fresh()));
        mismatch("kind", &|e| e.inventory.scope.kind = other_kind);
        mismatch("workspace", &|e| {
            e.inventory.scope.kind = HistoryKind::DriveMembership(WorkspaceId(fresh()))
        });
        mismatch("history", &|e| e.inventory.history_id = fresh());
        mismatch("manifest", &|e| e.inventory.manifest_sha256[0] ^= 1);
        mismatch("new append", &|e| {
            e.inventory.files.insert(extra, [1; 32]);
        });
    }
    assert_eq!(check(&source), Ok(()));

    // The first answer expires while the second scan is in progress. Both
    // passes saw matching current evidence and the exchange is still valid.
    struct Tick(ManualClock);
    impl Clock for Tick {
        fn now(&self) -> UnixTime {
            let time = self.0.now();
            self.0.advance(1);
            time
        }
    }
    let reads = Cell::new(0);
    let expiring = Reader(|key: InventoryScope| {
        let mut answer = source.current(key)?.unwrap();
        if reads.replace(reads.get() + 1) == 0 {
            answer.expires_at = at.plus(3);
        }
        Ok::<_, StoreError>(Some(answer))
    });
    assert_eq!(
        restore.check_regional_membership(
            scope,
            &drive,
            &expiring,
            1,
            &evidence,
            &Tick(ManualClock::new(at))
        ),
        Err(StoreError::Unavailable),
    );
    assert_eq!(reads.get(), 4);
}

#[test]
fn a_cold_restore_cannot_validate_a_database_and_directories_rolled_back_together() {
    let Some(db) = IdentityDb::with_fixture("inventory_rollback", |_| {}) else {
        return;
    };
    let mut owner = db.superuser();
    let scope = regional_workspace(&mut owner, HomeRegion::Eu);
    let identity = tempfile::tempdir().unwrap();
    let root = identity.path().canonicalize().unwrap();
    let (restore, ledger) = open_offline_org(&db, scope.region, &mut owner, &root);
    enable_drive_observation(&mut owner);
    let (dir, mut drive) = workspace_ledger(scope);
    let workspace = dir.path().canonicalize().unwrap();
    let source = FixtureInventories::provisioned(scope, &root, &workspace);
    let original = source.clone();
    let head = drive.head();
    let at = UnixTime(support::START_TIME);
    let clock = ManualClock::new(at);
    let evidence = removal_evidence(scope.region, "restore-user", "restore-subject");
    assert_eq!(
        restore.check_regional_membership(scope, &drive, &source, 1, &evidence, &clock),
        Ok(())
    );
    owner
        .batch_execute(
            "CREATE TEMP TABLE original AS TABLE workspace_members;
         CREATE TEMP TABLE backup AS TABLE workspaces;",
        )
        .unwrap();

    let enrollment = owner
        .query_one("SELECT enrollment_id FROM regional_auth_bindings", &[])
        .unwrap()
        .get(0);
    let id = fresh();
    IdentityRecorder::new(ledger.clone(), Arc::new(OsRandom))
        .append(id, regional_removal(enrollment), at)
        .unwrap();
    source.record(&root, InventoryFile::Regional(id));
    assert_eq!(
        restore
            .apply_missing(&ledger.read_all().unwrap(), at)
            .unwrap(),
        Some(1)
    );
    let mut admin = db.db.connect_admin_role().0;
    drive
        .revoke_membership(
            &mut admin,
            ActorId(A),
            drive_tenure(&mut owner, A),
            Restriction::Remove,
        )
        .unwrap();
    source.record(&workspace, InventoryFile::DriveMembership(1));
    drop((restore, ledger, drive, admin));

    db.restore_backup();
    owner
        .batch_execute(
            "DELETE FROM drive_ledger_applied;
         DELETE FROM workspaces;
         INSERT INTO workspaces TABLE backup;
         INSERT INTO workspace_members TABLE original;",
        )
        .unwrap();
    fs::remove_file(root.join("regional-binding-removals").join(id.to_string())).unwrap();
    fs::remove_file(workspace.join("00000000000000000001")).unwrap();
    // New handles have no memory of the missing files. The old head, both
    // manifests and all SQL receipts agree with the restored directories.
    let ledger = SingleTenantBindingLedger::open(
        &root,
        scope.region,
        AuthEnvironment::Qa,
        scope.tenant_id,
        original.identity.borrow().inventory.history_id,
    )
    .unwrap();
    let drive = MembershipLedger::open(
        &workspace,
        scope,
        original.drive.borrow().inventory.history_id,
        head,
    )
    .unwrap();
    let connection = Client::connect(&db.restore_url, NoTls).unwrap();
    let (restore, started) =
        PgIdentityRestore::open(scope.region, connection, Arc::new(ledger), at).unwrap();
    assert_eq!(started, Startup::Ready { redone: 0 });
    assert!(flag(
        &mut owner,
        "SELECT EXISTS (SELECT FROM regional_auth_bindings)
        AND EXISTS (SELECT FROM workspace_members WHERE active)
        AND NOT EXISTS (SELECT FROM auth_ledger_applied)
        AND NOT EXISTS (SELECT FROM drive_ledger_applied)"
    ));
    let identity_only = FixtureInventories {
        identity: source.identity.clone(),
        drive: original.drive,
    };
    let drive_only = FixtureInventories {
        identity: original.identity,
        drive: source.drive.clone(),
    };
    for reader in [&identity_only, &drive_only, &source] {
        assert_eq!(
            restore.check_regional_membership(scope, &drive, reader, 1, &evidence, &clock),
            Err(StoreError::Unavailable)
        );
    }
    assert_eq!(restore.checkpoint().unwrap(), None);
}
