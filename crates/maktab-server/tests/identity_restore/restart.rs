//! Offline recovery with no authority memory shared between operations.
use super::authority::{Authority, Stop, AT};
use super::*;
use maktab_protocol::WorkspaceId;
use maktab_server::auth::inventory::{
    HistoryInventory, HistoryKind, InventoryScope, InventoryStore, InventoryUpdate,
    TrustedInventories,
};
use maktab_server::auth::ledger_files::SingleTenantBindingLedger;
use maktab_server::clock::ManualClock;
use std::fs;
use std::path::Path;
use std::sync::Barrier;

const DENIED: StoreError = StoreError::Unavailable;

pub(super) fn key(region: HomeRegion, kind: HistoryKind) -> InventoryScope {
    InventoryScope {
        environment: AuthEnvironment::Qa,
        region,
        tenant: TenantId(T),
        kind,
    }
}

fn empty(scope: InventoryScope) -> HistoryInventory {
    HistoryInventory {
        scope,
        history_id: fresh(),
        manifest_sha256: [7; 32],
        files: BTreeMap::new(),
    }
}

fn add(base: &HistoryInventory, file: InventoryFile, byte: u8) -> HistoryInventory {
    let mut next = base.clone();
    next.files.insert(file, [byte; 32]);
    next
}

#[test]
fn only_one_competing_successor_can_be_reserved_and_published() {
    let dir = tempfile::tempdir().unwrap();
    let store = Authority::new(dir.path());
    let scope = key(
        HomeRegion::Eu,
        HistoryKind::DriveMembership(WorkspaceId(fresh())),
    );
    let base = empty(scope);
    let initial = InventoryUpdate::for_test(None, &base);
    assert!(store.current(scope).is_err());
    assert_eq!(store.reserve(&initial), Err(DENIED));
    store.authorize(scope, base.history_id).unwrap();
    assert_eq!(store.authorize(scope, fresh()), Err(DENIED));
    assert_eq!(
        store.reserve(&InventoryUpdate::for_test(None, &empty(scope))),
        Err(DENIED)
    );
    let first = InventoryFile::DriveMembership(1);
    let a = add(&base, first, 1);
    let b = add(&base, first, 2);
    assert_eq!(
        store.reserve(&InventoryUpdate::for_test(None, &a)),
        Err(DENIED)
    );
    store.reserve(&initial).unwrap();
    assert!(store.current(scope).unwrap().is_none());
    store.publish(&initial).unwrap();
    assert_eq!(store.reserve(&initial), Err(DENIED));

    let propose =
        |next: &HistoryInventory| store.reserve(&InventoryUpdate::for_test(Some(&base), next));
    for invalid in [
        add(&base, InventoryFile::DriveMembership(0), 1),
        add(&base, InventoryFile::DriveMembership(2), 1),
        add(&a, InventoryFile::DriveMembership(2), 1),
        add(&base, InventoryFile::Binding(fresh()), 1),
        HistoryInventory {
            history_id: fresh(),
            ..a.clone()
        },
        HistoryInventory {
            manifest_sha256: [8; 32],
            ..a.clone()
        },
    ] {
        assert_eq!(propose(&invalid), Err(DENIED));
    }
    for other in [
        InventoryScope {
            region: HomeRegion::Us,
            ..scope
        },
        InventoryScope {
            environment: AuthEnvironment::Stage,
            ..scope
        },
        InventoryScope {
            tenant: TenantId(fresh()),
            ..scope
        },
        InventoryScope {
            kind: HistoryKind::DriveMembership(WorkspaceId(fresh())),
            ..scope
        },
    ] {
        assert!(store.current(other).is_err());
        assert_eq!(
            propose(&HistoryInventory {
                scope: other,
                ..a.clone()
            }),
            Err(DENIED)
        );
    }

    let start = Barrier::new(2);
    let (won, lost) = std::thread::scope(|threads| {
        let contender = threads.spawn(|| {
            start.wait();
            propose(&a)
        });
        start.wait();
        let second = propose(&b);
        match (contender.join().unwrap(), second) {
            (Ok(()), Err(DENIED)) => (&a, &b),
            (Err(DENIED), Ok(())) => (&b, &a),
            _ => panic!("expected exactly one reservation"),
        }
    });
    let winning = InventoryUpdate::for_test(Some(&base), won);
    assert_eq!(store.reserve(&winning), Err(DENIED));
    assert_eq!(
        store.publish(&InventoryUpdate::for_test(Some(&base), lost)),
        Err(DENIED)
    );
    assert!(store.current(scope).unwrap().is_none());
    store.publish(&winning).unwrap();
    assert_eq!(store.publish(&winning), Err(DENIED));
    assert_eq!(propose(lost), Err(DENIED));
    let second = InventoryFile::DriveMembership(2);
    let rewritten = add(lost, second, 3);
    // A valid successor to a stale predecessor, or a rewrite of the winning file.
    for prior in [lost, won] {
        assert_eq!(
            store.reserve(&InventoryUpdate::for_test(Some(prior), &rewritten)),
            Err(DENIED)
        );
    }
    assert!(store.current(scope).unwrap().unwrap().inventory == *won);
    fs::write(dir.path().join("drive"), b"torn").unwrap();
    assert!(store.current(scope).is_err());
    assert_eq!(store.reserve(&initial), Err(DENIED));
}

#[test]
fn even_identical_identity_successors_require_the_exact_reserved_predecessor() {
    let storage = tempfile::tempdir().unwrap();
    let store = Authority::new(storage.path());
    let scope = key(HomeRegion::Eu, HistoryKind::Identity);
    let base = empty(scope);
    store.authorize(scope, base.history_id).unwrap();
    let initial = InventoryUpdate::for_test(None, &base);
    store.reserve(&initial).unwrap();
    store.publish(&initial).unwrap();
    let binding = InventoryFile::Binding(fresh());
    let removal = InventoryFile::Regional(fresh());
    let active = add(&base, binding, 1);
    let other = add(&base, removal, 2);
    let first = InventoryUpdate::for_test(Some(&base), &active);
    store.reserve(&first).unwrap();
    store.publish(&first).unwrap();
    let next = add(&active, removal, 2);
    let reserved = InventoryUpdate::for_test(Some(&active), &next);
    store.reserve(&reserved).unwrap();
    assert_eq!(
        store.publish(&InventoryUpdate::for_test(Some(&other), &next)),
        Err(DENIED)
    );
    assert!(store.current(scope).unwrap().is_none());
    store.publish(&reserved).unwrap();
    assert!(store.current(scope).unwrap().unwrap().inventory == next);
}

pub(super) fn identity_dirs(root: &Path) {
    for name in ["identity-revocations", "regional-binding-removals"] {
        fs::create_dir(root.join(name)).unwrap();
    }
}

#[test]
fn authority_exit_at_reservation_sync_or_publication_never_reseeds_identity() {
    for stop in [Stop::AfterReserve, Stop::AfterSync, Stop::AfterPublish] {
        let storage = tempfile::tempdir().unwrap();
        let mut store = Authority::new(storage.path());
        let key = key(HomeRegion::Eu, HistoryKind::Identity);
        let history = fresh();
        store.authorize(key, history).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        identity_dirs(&root);
        let provision = |writer| {
            SingleTenantBindingLedger::provision_with_inventory(
                &root, key.region, key.tenant, history, writer,
            )
        };
        drop(provision(store.writer()).unwrap());
        let open = |writer| {
            SingleTenantBindingLedger::open_with_inventory(
                &root, key.region, key.tenant, history, writer,
            )
        };
        store.stop = stop;
        let ledger = Arc::new(open(store.writer()).unwrap());
        let id = fresh();
        let binding = IdentityRevocation::Binding {
            tenant: key.tenant,
            binding_ver: 2,
            enabled: false,
        };
        assert_eq!(
            IdentityRecorder::new(ledger, Arc::new(OsRandom)).append(id, binding, AT),
            Err(DENIED)
        );
        let path = root.join("identity-revocations").join(id.to_string());
        assert_eq!(path.exists(), stop != Stop::AfterReserve);

        let mut cold = Authority::new(storage.path());
        cold.now = AT.plus(86_400 * 365);
        if stop == Stop::AfterPublish {
            let active = cold.current(key).unwrap().unwrap().inventory;
            assert_eq!(open(cold.writer()).unwrap().read_all().unwrap().len(), 1);
            for file in [
                InventoryFile::Regional(id),
                InventoryFile::Binding(Uuid::nil()),
                InventoryFile::Regional(Uuid::nil()),
                InventoryFile::DriveMembership(1),
            ] {
                let next = add(&active, file, 3);
                assert_eq!(
                    cold.reserve(&InventoryUpdate::for_test(Some(&active), &next)),
                    Err(DENIED)
                );
            }
        } else {
            assert!(cold.current(key).unwrap().is_none());
            assert!(open(cold.writer()).is_err());
        }
        if path.exists() {
            fs::remove_file(path).unwrap();
        }
        assert!(open(cold.writer()).is_err());
        fs::remove_file(root.join("regional-binding-removals/manifest")).unwrap();
        assert!(provision(cold.writer()).is_err());
        assert_eq!(cold.authorize(key, fresh()), Err(DENIED));
    }
}

// Use a second organization member so the original observer can still pass
// after both replays, while the other member must remain suspended.
const OTHER: Uuid = Uuid::from_u128(0x1D_00B2);

fn seed_other(owner: &mut Client) {
    owner
        .execute(
            "INSERT INTO identities(id,iss,sub) VALUES ($1,$2,'restart-subject')",
            &[&OTHER, &ISS],
        )
        .unwrap();
    owner.execute(
        "INSERT INTO org_members(tenant_id,actor_id,role,status) VALUES ($1,$2,'member','active')",
        &[&T, &OTHER],
    ).unwrap();
}

#[test]
fn retained_histories_survive_joint_rollback_and_replay_exactly_once() {
    for (region, label) in [
        (HomeRegion::MeKsa, "restart_ksa"),
        (HomeRegion::Eu, "restart_eu"),
        (HomeRegion::Us, "restart_us"),
    ] {
        let Some(db) = IdentityDb::with_fixture(label, seed_other) else {
            return;
        };
        let mut owner = db.superuser();
        let scope = regional_workspace(&mut owner, region);
        enable_history_lock(&mut owner);
        enable_org_operations(&mut owner);
        enable_drive_observation(&mut owner);
        owner.batch_execute(
            "UPDATE seed_org_identity_bindings SET region=(SELECT region FROM org_identity_bindings);
             UPDATE seed_regional_auth_bindings SET client_id=(SELECT client_id FROM regional_auth_bindings);
             CREATE TEMP TABLE original AS TABLE workspace_members;
             CREATE TEMP TABLE backup AS TABLE workspaces;"
        ).unwrap();

        let storage = tempfile::tempdir().unwrap();
        let store = Authority::new(storage.path());
        let identity = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let root = identity.path().canonicalize().unwrap();
        let dir = workspace.path().canonicalize().unwrap();
        identity_dirs(&root);
        let identity_id = fresh();
        let drive_id = fresh();
        let drive_key = key(region, HistoryKind::DriveMembership(scope.workspace_id));
        store
            .authorize(key(region, HistoryKind::Identity), identity_id)
            .unwrap();
        store.authorize(drive_key, drive_id).unwrap();
        let ledger = SingleTenantBindingLedger::provision_with_inventory(
            &root,
            region,
            scope.tenant_id,
            identity_id,
            store.writer(),
        )
        .unwrap();
        let drive =
            MembershipLedger::provision_with_inventory(&dir, scope, drive_id, store.writer())
                .unwrap();
        let cached = drive.head();
        drop(drive);
        let mut drive =
            MembershipLedger::recover_with_inventory(&dir, scope, drive_id, store.writer())
                .unwrap();
        assert_eq!(drive.head(), cached);
        let start = |ledger: Arc<SingleTenantBindingLedger>, redone| {
            let client = Client::connect(&db.restore_url, NoTls).unwrap();
            let (restore, started) = PgIdentityRestore::open(region, client, ledger, AT).unwrap();
            assert_eq!(started, Startup::Ready { redone });
            restore
        };
        let ledger = Arc::new(ledger);
        let restore = start(ledger.clone(), 0);
        let evidence = removal_evidence(region, "restore-user", "restore-subject");
        let clock = ManualClock::new(AT);
        let check =
            |restore: &PgIdentityRestore, drive: &MembershipLedger, authority: &Authority| {
                restore.check_regional_membership(scope, drive, authority, 1, &evidence, &clock)
            };
        assert_eq!(check(&restore, &drive, &store), Ok(()));
        let tenure = owner
            .query_one(
                "SELECT tenure FROM org_members WHERE actor_id=$1",
                &[&OTHER],
            )
            .unwrap()
            .get(0);
        restore
            .revoke_org_membership(
                scope.tenant_id,
                ActorId(OTHER),
                tenure,
                MemberStatus::Suspended,
                AT,
            )
            .unwrap();
        let id = ledger.read_all().unwrap()[0].entry_id;
        let mut admin = db.db.connect_admin_role().0;
        let member = drive_tenure(&mut owner, A);
        drive
            .revoke_membership(
                &mut admin,
                ActorId(A),
                member,
                Restriction::Ends(UnixTime(4_102_444_800)),
            )
            .unwrap();
        let prefix = drive.head();
        assert_eq!(check(&restore, &drive, &store), Ok(()));
        drop((drive, ledger, restore));

        // One committed restriction and a later published restriction whose
        // SQL transaction failed. Exercise both sides of the publish reply.
        let mut interrupted = store.clone();
        if region == HomeRegion::Eu {
            interrupted.stop = Stop::AfterPublish;
        } else {
            owner
                .batch_execute(
                    "CREATE FUNCTION reject_commit() RETURNS trigger LANGUAGE plpgsql
                 AS $$ BEGIN RAISE EXCEPTION 'reject after publication'; END $$;
                 CREATE CONSTRAINT TRIGGER reject_commit AFTER INSERT ON drive_ledger_applied
                 DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION reject_commit()",
                )
                .unwrap();
        }
        let mut drive =
            MembershipLedger::recover_with_inventory(&dir, scope, drive_id, interrupted.writer())
                .unwrap();
        assert_eq!(drive.head(), prefix);
        assert!(drive
            .revoke_membership(
                &mut admin,
                ActorId(A),
                drive_tenure(&mut owner, A),
                Restriction::Ends(UnixTime(4_000_000_000)),
            )
            .is_err());
        if region == HomeRegion::Eu {
            assert_eq!(drive.head(), prefix);
        } else {
            assert_ne!(drive.head(), prefix);
            owner
                .batch_execute("DROP TRIGGER reject_commit ON drive_ledger_applied")
                .unwrap();
        }
        assert!(flag(
            &mut owner,
            "SELECT count(*)=1 FROM drive_ledger_applied"
        ));
        drop((drive, admin, store, interrupted));
        let receipts = [
            root.join("regional-binding-removals").join(id.to_string()),
            dir.join("00000000000000000001"),
            dir.join("00000000000000000002"),
        ];
        let saved = receipts.each_ref().map(|path| fs::read(path).unwrap());
        db.restore_backup();
        // Both restrictions shorten expiry. The member still references
        // the workspace, so restore the child rows in dependency order.
        owner
            .batch_execute(
                "DELETE FROM drive_ledger_applied;
             DELETE FROM workspace_members;
             DELETE FROM workspaces;
             INSERT INTO workspaces TABLE backup;
             INSERT INTO workspace_members TABLE original;",
            )
            .unwrap();
        for path in &receipts {
            fs::remove_file(path).unwrap();
        }
        let cold = Authority::new(storage.path());
        let open = || {
            SingleTenantBindingLedger::open_with_inventory(
                &root,
                region,
                scope.tenant_id,
                identity_id,
                cold.writer(),
            )
        };
        let recover =
            || MembershipLedger::recover_with_inventory(&dir, scope, drive_id, cold.writer());
        assert!(open().is_err());
        assert!(recover().is_err());
        assert!(MembershipLedger::open_with_inventory(
            &dir,
            scope,
            drive_id,
            cached,
            cold.writer()
        )
        .is_err());
        assert!(flag(
            &mut owner,
            "SELECT NOT EXISTS (SELECT FROM auth_ledger_applied)
             AND NOT EXISTS (SELECT FROM drive_ledger_applied)
             AND (SELECT bool_and(status='active') FROM org_members)"
        ));

        for (path, bytes) in receipts.iter().zip(&saved) {
            fs::write(path, bytes).unwrap();
        }
        // A complete listing with the wrong bytes is still unusable.
        fs::write(&receipts[1], &saved[2]).unwrap();
        assert!(recover().is_err());
        fs::write(&receipts[1], &saved[1]).unwrap();
        assert!(
            MembershipLedger::recover_with_inventory(&dir, scope, fresh(), cold.writer()).is_err()
        );
        let missing = tempfile::tempdir().unwrap();
        assert!(MembershipLedger::recover_with_inventory(
            &dir,
            scope,
            drive_id,
            Authority::new(missing.path()).writer(),
        )
        .is_err());
        let active = cold.current(drive_key).unwrap().unwrap().inventory;
        assert_eq!(active.files.len(), 2);
        let latest = active.files[&InventoryFile::DriveMembership(2)];
        assert_ne!(latest, prefix);
        let mut admin = db.db.connect_admin_role().0;
        let mut app = db.db.connect_app().0;
        for redone in [1, 0] {
            let restore = start(Arc::new(open().unwrap()), redone);
            let drive = recover().unwrap();
            assert_eq!(drive.head(), latest);
            if redone == 1 {
                assert_eq!(check(&restore, &drive, &cold), Err(DENIED));
            }
            drive
                .reconcile_membership(&mut app, &mut admin, ActorId(A), now())
                .unwrap();
            assert_eq!(check(&restore, &drive, &cold), Ok(()));
            assert!(flag(
                &mut owner,
                "SELECT (SELECT count(*)=1 FROM auth_ledger_applied)
                 AND (SELECT count(*)=1 FROM org_members WHERE status='suspended')
                 AND (SELECT expires_at=to_timestamp(4000000000) FROM workspace_members)
                 AND (SELECT count(*)=3 FROM drive_ledger_applied)"
            ));
            assert!(cold.current(drive_key).unwrap().unwrap().inventory == active);
        }
    }
}
