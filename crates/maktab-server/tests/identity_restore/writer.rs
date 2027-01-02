//! Disposable authority. Only the test administrator allocates a new pair
//! of histories. The store itself never reads a directory or a database.
use super::*;
use maktab_crypto::sha256;
use maktab_protocol::drive::DriveScope;
use maktab_protocol::WorkspaceId;
use maktab_server::auth::inventory::{
    CurrentInventory, HistoryInventory, HistoryKind, InventoryScope, InventoryStore,
    InventoryUpdate, InventoryWriter, TrustedInventories,
};
use maktab_server::auth::ledger_files::SingleTenantBindingLedger;
use maktab_server::clock::ManualClock;
use std::fs;
use std::path::Path;
use std::sync::Mutex;

const QA: AuthEnvironment = AuthEnvironment::Qa;
const AT: UnixTime = UnixTime(support::START_TIME);
const DENIED: StoreError = StoreError::Unavailable;

#[derive(Clone, Copy, PartialEq)]
enum Fault {
    None,
    Unavailable,
    LostReservationReply,
    Publish,
    LostPublishReply,
    FailVerifyingRead,
}

enum Slot {
    Authorized(Uuid),
    Pending(HistoryInventory),
    Published(HistoryInventory),
}

struct State {
    identity: Slot,
    drive: Slot,
    fault: Fault,
}

#[derive(Clone)]
pub(super) struct DisposableStore {
    scope: DriveScope,
    pub(super) identity_id: Uuid,
    pub(super) drive_id: Uuid,
    state: Arc<Mutex<State>>,
}

impl DisposableStore {
    pub(super) fn new(scope: DriveScope) -> Self {
        let identity_id = fresh();
        let drive_id = fresh();
        Self {
            scope,
            identity_id,
            drive_id,
            state: Arc::new(Mutex::new(State {
                identity: Slot::Authorized(identity_id),
                drive: Slot::Authorized(drive_id),
                fault: Fault::None,
            })),
        }
    }

    pub(super) fn writer(&self) -> InventoryWriter {
        InventoryWriter::new(QA, Arc::new(self.clone()), Arc::new(ManualClock::new(AT)))
    }

    pub(super) fn workspace(&self) -> (tempfile::TempDir, MembershipLedger) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let drive = MembershipLedger::provision_with_inventory(
            &root,
            self.scope,
            self.drive_id,
            self.writer(),
        )
        .unwrap();
        (dir, drive)
    }

    pub(super) fn identity(&self, root: &Path) -> Arc<SingleTenantBindingLedger> {
        Arc::new(
            SingleTenantBindingLedger::provision_with_inventory(
                root,
                self.scope.region,
                self.scope.tenant_id,
                self.identity_id,
                self.writer(),
            )
            .unwrap(),
        )
    }

    pub(super) fn restore(
        &self,
        db: &IdentityDb,
        owner: &mut Client,
        root: &Path,
    ) -> (PgIdentityRestore, Arc<SingleTenantBindingLedger>) {
        let root = root.canonicalize().unwrap();
        directories(&root);
        let ledger = self.identity(&root);
        enable_history_lock(owner);
        enable_org_operations(owner);
        let connection = Client::connect(&db.restore_url, NoTls).unwrap();
        let (restore, started) =
            PgIdentityRestore::open(self.scope.region, connection, ledger.clone(), AT).unwrap();
        assert_eq!(started, Startup::Ready { redone: 0 });
        (restore, ledger)
    }

    fn key(&self, kind: HistoryKind) -> InventoryScope {
        InventoryScope {
            environment: QA,
            region: self.scope.region,
            tenant: self.scope.tenant_id,
            kind,
        }
    }

    fn drive_kind(&self) -> HistoryKind {
        HistoryKind::DriveMembership(self.scope.workspace_id)
    }

    fn slot<'a>(
        &self,
        state: &'a mut State,
        key: InventoryScope,
    ) -> Result<&'a mut Slot, StoreError> {
        if state.fault == Fault::Unavailable {
            return Err(DENIED);
        }
        if key == self.key(HistoryKind::Identity) {
            Ok(&mut state.identity)
        } else if key == self.key(self.drive_kind()) {
            Ok(&mut state.drive)
        } else {
            Err(DENIED)
        }
    }

    fn published(&self, kind: HistoryKind) -> CurrentInventory {
        self.current(self.key(kind)).unwrap().unwrap()
    }

    pub(super) fn snapshot(&self) -> FixtureInventories {
        FixtureInventories::snapshot(
            self.published(HistoryKind::Identity),
            self.published(self.drive_kind()),
        )
    }

    pub(super) fn assert_file(&self, file: InventoryFile, path: &Path) {
        let kind = match file {
            InventoryFile::DriveMembership(_) => self.drive_kind(),
            _ => HistoryKind::Identity,
        };
        assert_eq!(
            self.published(kind).inventory.files[&file],
            sha256(&fs::read(path).unwrap())
        );
    }
}

impl TrustedInventories for DisposableStore {
    fn current(&self, scope: InventoryScope) -> Result<Option<CurrentInventory>, StoreError> {
        let mut state = self.state.lock().unwrap();
        Ok(match self.slot(&mut state, scope)? {
            Slot::Authorized(_) | Slot::Pending(_) => None,
            Slot::Published(inventory) => Some(CurrentInventory {
                inventory: inventory.clone(),
                valid_from: AT,
                expires_at: AT.plus(600),
            }),
        })
    }
}

impl InventoryStore for DisposableStore {
    fn reserve(&self, update: &InventoryUpdate<'_>) -> Result<(), StoreError> {
        let mut state = self.state.lock().unwrap();
        let next = update.next;
        let slot = self.slot(&mut state, next.scope)?;
        match (&*slot, update.previous) {
            (Slot::Authorized(id), None) if *id == next.history_id && next.files.is_empty() => {}
            (Slot::Published(active), Some(prior))
                if active == prior
                    && active.history_id == next.history_id
                    && active.manifest_sha256 == next.manifest_sha256
                    && next.files.len() == active.files.len() + 1
                    && active
                        .files
                        .iter()
                        .all(|(k, v)| next.files.get(k) == Some(v)) => {}
            _ => return Err(DENIED),
        }
        *slot = Slot::Pending(next.clone());
        if state.fault == Fault::LostReservationReply {
            return Err(DENIED);
        }
        Ok(())
    }

    fn publish(&self, update: &InventoryUpdate<'_>) -> Result<(), StoreError> {
        let mut state = self.state.lock().unwrap();
        if state.fault == Fault::Publish {
            return Err(DENIED);
        }
        let slot = self.slot(&mut state, update.next.scope)?;
        if !matches!(&*slot, Slot::Pending(next) if next == update.next) {
            return Err(DENIED);
        }
        *slot = Slot::Published(update.next.clone());
        // The update is already visible. Neither failure undoes publication.
        match state.fault {
            Fault::LostPublishReply => return Err(DENIED),
            Fault::FailVerifyingRead => state.fault = Fault::Unavailable,
            _ => {}
        }
        Ok(())
    }
}

fn directories(root: &Path) {
    for name in ["identity-revocations", "regional-binding-removals"] {
        fs::create_dir(root.join(name)).unwrap();
    }
}

fn binding() -> IdentityRevocation {
    IdentityRevocation::Binding {
        tenant: TenantId(T),
        binding_ver: 2,
        enabled: false,
    }
}

#[test]
fn provisioning_needs_an_unused_authorization_and_reopen_never_imports_local_files() {
    for region in [HomeRegion::MeKsa, HomeRegion::Eu, HomeRegion::Us] {
        let scope = DriveScope {
            region,
            tenant_id: TenantId(T),
            workspace_id: WorkspaceId(fresh()),
        };
        let store = DisposableStore::new(scope);
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        directories(&root);
        let manifest = root.join("regional-binding-removals/manifest");
        let provision = |id| {
            SingleTenantBindingLedger::provision_with_inventory(
                &root,
                region,
                scope.tenant_id,
                id,
                store.writer(),
            )
        };
        let open = |writer| {
            SingleTenantBindingLedger::open_with_inventory(
                &root,
                region,
                scope.tenant_id,
                store.identity_id,
                writer,
            )
        };
        assert!(provision(fresh()).is_err());
        assert!(!manifest.exists());
        let ledger = store.identity(&root);
        let (drive_dir, drive) = store.workspace();
        let workspace = drive_dir.path().canonicalize().unwrap();
        let head = drive.head();
        drop(drive);
        for (kind, path) in [
            (HistoryKind::Identity, manifest.clone()),
            (store.drive_kind(), workspace.join("manifest")),
        ] {
            let inventory = store.published(kind).inventory;
            assert_eq!(inventory.manifest_sha256, sha256(&fs::read(path).unwrap()));
            assert!(inventory.files.is_empty());
        }
        assert!(SingleTenantBindingLedger::open(
            &root,
            region,
            QA,
            scope.tenant_id,
            store.identity_id
        )
        .is_err());
        assert!(MembershipLedger::open(&workspace, scope, store.drive_id, head).is_err());
        assert!(open(DisposableStore::new(scope).writer()).is_err());
        let expired = InventoryWriter::new(
            QA,
            Arc::new(store.clone()),
            Arc::new(ManualClock::new(AT.plus(600))),
        );
        assert!(open(expired).is_err());

        let id = fresh();
        IdentityRecorder::new(ledger, Arc::new(OsRandom))
            .append(id, binding(), AT)
            .unwrap();
        let file = root.join("identity-revocations").join(id.to_string());
        store.assert_file(InventoryFile::Binding(id), &file);
        assert_eq!(open(store.writer()).unwrap().read_all().unwrap().len(), 1);
        fs::remove_file(file).unwrap();
        assert!(open(store.writer()).is_err());
        fs::remove_file(&manifest).unwrap();
        assert!(provision(store.identity_id).is_err());
        assert!(provision(fresh()).is_err());
        assert!(!manifest.exists());
        fs::remove_file(workspace.join("manifest")).unwrap();
        assert!(MembershipLedger::provision_with_inventory(
            &workspace,
            scope,
            store.drive_id,
            store.writer()
        )
        .is_err());
        assert!(!workspace.join("manifest").exists());
    }
}

#[test]
fn interrupted_provisioning_cannot_be_retried_as_a_new_history() {
    let scope = DriveScope {
        region: HomeRegion::Eu,
        tenant_id: TenantId(T),
        workspace_id: WorkspaceId(fresh()),
    };
    let store = DisposableStore::new(scope);
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let provision =
        || MembershipLedger::provision_with_inventory(&root, scope, store.drive_id, store.writer());
    store.state.lock().unwrap().fault = Fault::Publish;
    assert!(provision().is_err());
    let path = root.join("manifest");
    let head = sha256(&fs::read(&path).unwrap());
    store.state.lock().unwrap().fault = Fault::None;
    assert!(store
        .current(store.key(store.drive_kind()))
        .unwrap()
        .is_none());
    assert!(MembershipLedger::open_with_inventory(
        &root,
        scope,
        store.drive_id,
        head,
        store.writer()
    )
    .is_err());
    fs::remove_file(path).unwrap();
    assert!(provision().is_err());
}

#[test]
fn unavailable_and_pending_authorities_block_even_a_matching_old_snapshot() {
    for (label, fault) in [
        ("lost_reserve", Fault::LostReservationReply),
        ("lost_publish", Fault::Publish),
    ] {
        let Some(db) = IdentityDb::with_fixture(label, |_| {}) else {
            return;
        };
        let mut owner = db.superuser();
        let scope = regional_workspace(&mut owner, HomeRegion::Eu);
        let store = DisposableStore::new(scope);
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let (restore, ledger) = store.restore(&db, &mut owner, &root);
        enable_drive_observation(&mut owner);
        let (_workspace, drive) = store.workspace();
        let original = store.snapshot();
        let clock = ManualClock::new(AT);
        let evidence = removal_evidence(scope.region, "restore-user", "restore-subject");
        let check = |source: &dyn TrustedInventories| {
            restore.check_regional_membership(scope, &drive, source, 1, &evidence, &clock)
        };
        assert_eq!(check(&store), Ok(()));
        let recorder = IdentityRecorder::new(ledger, Arc::new(OsRandom));
        let id = fresh();
        let file = root.join("identity-revocations").join(id.to_string());
        store.state.lock().unwrap().fault = Fault::Unavailable;
        assert_eq!(recorder.append(id, binding(), AT), Err(DENIED));
        assert!(!file.exists());
        assert_eq!(check(&store), Err(DENIED));
        assert_eq!(check(&original), Err(DENIED));
        store.state.lock().unwrap().fault = fault;
        assert_eq!(recorder.append(id, binding(), AT), Err(DENIED));
        store.state.lock().unwrap().fault = Fault::None;
        assert_eq!(file.exists(), fault == Fault::Publish);
        if file.exists() {
            fs::remove_file(&file).unwrap();
        }
        assert!(store
            .current(store.key(HistoryKind::Identity))
            .unwrap()
            .is_none());
        assert_eq!(check(&store), Err(DENIED));
        assert_eq!(check(&original), Err(DENIED));
        assert_eq!(recorder.append(id, binding(), AT), Err(DENIED));
        assert!(SingleTenantBindingLedger::open_with_inventory(
            &root,
            scope.region,
            scope.tenant_id,
            store.identity_id,
            store.writer()
        )
        .is_err());
    }
}

#[test]
fn ambiguous_drive_publication_requires_the_authoritative_head_and_sql_replay() {
    for (label, fault) in [
        ("drive_lost_reply", Fault::LostPublishReply),
        ("drive_verify_read", Fault::FailVerifyingRead),
    ] {
        let Some(db) = IdentityDb::with_fixture(label, |_| {}) else {
            return;
        };
        let mut owner = db.superuser();
        let scope = regional_workspace(&mut owner, HomeRegion::Us);
        let store = DisposableStore::new(scope);
        let identity = tempfile::tempdir().unwrap();
        let (restore, _) = store.restore(&db, &mut owner, identity.path());
        enable_drive_observation(&mut owner);
        let (dir, mut drive) = store.workspace();
        let root = dir.path().canonicalize().unwrap();
        let clock = ManualClock::new(AT);
        let evidence = removal_evidence(scope.region, "restore-user", "restore-subject");
        let check = |ledger: &MembershipLedger| {
            restore.check_regional_membership(scope, ledger, &store, 1, &evidence, &clock)
        };
        assert_eq!(check(&drive), Ok(()));
        let stale = drive.head();
        let mut admin = db.db.connect_admin_role().0;
        store.state.lock().unwrap().fault = fault;
        assert!(drive
            .revoke_membership(
                &mut admin,
                ActorId(A),
                drive_tenure(&mut owner, A),
                Restriction::Ends(UnixTime(4_102_444_800)),
            )
            .is_err());
        store.state.lock().unwrap().fault = Fault::None;
        assert_eq!(drive.head(), stale);
        assert_eq!(check(&drive), Err(DENIED));
        drop(drive);
        assert!(flag(
            &mut owner,
            "SELECT NOT EXISTS (SELECT FROM drive_ledger_applied)"
        ));

        let reopen = |head| {
            MembershipLedger::open_with_inventory(
                &root,
                scope,
                store.drive_id,
                head,
                store.writer(),
            )
        };
        assert!(reopen(stale).is_err());
        let active = store.published(store.drive_kind()).inventory;
        assert_eq!(active.history_id, store.drive_id);
        assert_eq!(active.files.len(), 1);
        let latest = active.files[&InventoryFile::DriveMembership(1)];
        assert_ne!(latest, stale);
        let recovered = reopen(latest).unwrap();
        assert_eq!(
            check(&recovered),
            Err(DENIED),
            "SQL still lacks the receipt"
        );
        let mut app = db.db.connect_app().0;
        recovered
            .reconcile_membership(&mut app, &mut admin, ActorId(A), now())
            .unwrap();
        assert_eq!(check(&recovered), Ok(()));
        assert!(store.published(store.drive_kind()).inventory == active);
    }
}

#[test]
fn failed_drive_publication_rolls_back_sql_and_withholds_the_old_head() {
    let Some(db) = IdentityDb::with_fixture("drive_publish", |_| {}) else {
        return;
    };
    let mut owner = db.superuser();
    let scope = regional_workspace(&mut owner, HomeRegion::Us);
    let store = DisposableStore::new(scope);
    let identity = tempfile::tempdir().unwrap();
    let (restore, _) = store.restore(&db, &mut owner, identity.path());
    enable_drive_observation(&mut owner);
    let (dir, mut drive) = store.workspace();
    let original = store.snapshot();
    let clock = ManualClock::new(AT);
    let evidence = removal_evidence(scope.region, "restore-user", "restore-subject");
    let check = |ledger: &MembershipLedger, source: &dyn TrustedInventories| {
        restore.check_regional_membership(scope, ledger, source, 1, &evidence, &clock)
    };
    assert_eq!(check(&drive, &store), Ok(()));
    let tenure = drive_tenure(&mut owner, A);
    let mut admin = db.db.connect_admin_role().0;
    store.state.lock().unwrap().fault = Fault::Publish;
    assert!(drive
        .revoke_membership(&mut admin, ActorId(A), tenure, Restriction::Remove)
        .is_err());
    store.state.lock().unwrap().fault = Fault::None;
    assert_eq!(drive_tenure(&mut owner, A), tenure);
    assert!(flag(
        &mut owner,
        "SELECT NOT EXISTS (SELECT FROM drive_ledger_applied)"
    ));
    // Even a complete local file cannot stand in for a pending publication.
    let root = dir.path().canonicalize().unwrap();
    let file = root.join("00000000000000000001");
    let unpublished = sha256(&fs::read(&file).unwrap());
    assert!(MembershipLedger::open_with_inventory(
        &root,
        scope,
        store.drive_id,
        unpublished,
        store.writer()
    )
    .is_err());
    fs::remove_file(file).unwrap();
    assert_eq!(check(&drive, &store), Err(DENIED));
    assert_eq!(check(&drive, &original), Err(DENIED));
}
