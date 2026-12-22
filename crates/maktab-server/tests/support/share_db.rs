//! Shared PostgreSQL harness for the S06-02 sharing tests.
//!
//! Each [`World`] owns a fresh database with every migration applied in order, one
//! bootstrapped workspace, and the real services wired to the real backend. Connections
//! use non-superuser, `NOINHERIT` logins that are members of exactly one service role.

#![allow(dead_code)]

#[path = "drive_keys.rs"]
pub mod drive_keys;
#[path = "intake.rs"]
pub mod intake;

use drive_keys::TestWorkspaceKeys;
use maktab_crypto::blob::WorkspaceBlobKeys;
use maktab_crypto::share::{PasscodeProfile, ShareKeys, ShareToken};
use maktab_crypto::{OsRandom, SecretBytes, SecretString, SecureRandom};
use maktab_protocol::auth::UnixTime;
use maktab_protocol::drive::{BlobPurpose, DriveScope, ItemId, ItemKind, VersionId, VersionKind};
use maktab_protocol::drive_gateway::BlobRegion;
use maktab_protocol::sharing::{
    ChallengeId, CreateLinkRequest, GateErrorCode, GroupId, LinkAudience, LinkId,
    PermissionsResponse, PutPermissionRequest, ShareRole,
};
use maktab_protocol::{ActorId, HomeRegion, OperationId, TenantId, WorkspaceId};
use maktab_server::clock::{Clock, ManualClock};
use maktab_server::drive::acl::{
    AclAuthority, AclSubject, Actor, IdentityFence, MemberRow, PermissionCache, PermissionsService,
    ShareAuditRecord, ShareOrgPolicy, ShareOutbox, Standing, TOPIC_CODE_MAIL, TOPIC_SHARE_AUDIT,
};
use maktab_server::drive::blobs::{
    ByteStream, DriveBlobService, StagedBlob, UploadLease, VersionParts,
};
use maktab_server::drive::gateway::ObjectLockedLedgerSink;
use maktab_server::drive::invites::{
    BasicMailboxCanonicalizer, InMemoryMailer, InviteService, VerifiedIdentity,
};
use maktab_server::drive::links::LinkService;
use maktab_server::drive::pg::{
    apply_all_migrations, verify_locator_login, verify_runtime_login_role, PgDriveTx,
    PgShareLocator, VerifiedLocator, VerifiedLogin,
};
use maktab_server::drive::quota::{DriveQuotaService, ReserveUpload};
use maktab_server::drive::share_gateway::{
    ChallengeInput, FixedWindowLimiter, Gate, GateRequest, LinkLocation, NetworkKey, OpaqueSession,
    PasscodeLanes, Redemption, ShareGateway, ShareLocator,
};
use maktab_server::drive::tree::{BootstrapWorkspace, CreateItem, DriveTreeService};
use maktab_server::drive::{
    DriveDbRole, DriveError, InMemoryObjectStorage, InMemoryRetentionHolds, ScopedTx,
};
use postgres::{Client, NoTls};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

pub const APP_LOGIN: &str = "maktab_test_s0602_app_login";
pub const ADMIN_LOGIN: &str = "maktab_test_s0602_admin_login";
pub const LOCATOR_LOGIN: &str = "maktab_test_s0602_locator_login";
pub const PURGE_LOGIN: &str = "maktab_test_s0602_purge_login";
pub const SIGNER_LOGIN: &str = "maktab_test_s0405_signer_login";

/// Cheap Argon2id profile so tests stay fast. Production uses `PasscodeProfile::INITIAL`.
pub const TEST_PROFILE: PasscodeProfile = PasscodeProfile {
    memory_kib: 64,
    iterations: 1,
    lanes: 1,
};

pub const ORIGIN: &str = "https://eu.maktab.test";

pub fn now_unix() -> UnixTime {
    UnixTime(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock after unix epoch")
            .as_secs(),
    )
}

pub fn base_database_url() -> Option<String> {
    match std::env::var("DATABASE_URL") {
        Ok(url) if !url.trim().is_empty() => Some(url),
        _ => {
            if std::env::var("MAKTAB_REQUIRE_POSTGRES").ok().as_deref() == Some("1") {
                panic!("MAKTAB_REQUIRE_POSTGRES=1 requires DATABASE_URL to be set");
            }
            None
        }
    }
}

fn with_db_name(base_url: &str, db_name: &str) -> String {
    let (prefix, _) = base_url
        .rsplit_once('/')
        .expect("DATABASE_URL must contain /dbname");
    format!("{prefix}/{db_name}")
}

fn role_url(base_url: &str, role: &str, credential: &str, db_name: &str) -> String {
    let after_scheme = base_url
        .strip_prefix("postgres://")
        .or_else(|| base_url.strip_prefix("postgresql://"))
        .expect("DATABASE_URL must start with postgres://");
    let (_, host_and_db) = after_scheme
        .split_once('@')
        .expect("DATABASE_URL must include credentials");
    let (host_port, _) = host_and_db
        .rsplit_once('/')
        .expect("DATABASE_URL must include /dbname");
    format!("postgres://{role}:{credential}@{host_port}/{db_name}")
}

fn test_role_credential() -> &'static str {
    static VALUE: OnceLock<String> = OnceLock::new();
    VALUE.get_or_init(|| {
        let bytes = OsRandom.generate(24).expect("random test role credential");
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    })
}

fn ensure_cluster_roles(base_url: &str) {
    static INIT: OnceLock<()> = OnceLock::new();
    INIT.get_or_init(|| {
        let credential = test_role_credential();
        let mut admin = Client::connect(base_url, NoTls).expect("connect admin postgres");
        let mut sql = String::from("DO $$ BEGIN ");
        for service in [
            "maktab_drive_app",
            "maktab_drive_purge",
            "maktab_drive_admin",
            "maktab_drive_locator",
            "maktab_audit_signer",
        ] {
            sql.push_str(&format!(
                "BEGIN CREATE ROLE {service} NOLOGIN NOSUPERUSER NOBYPASSRLS; \
                 EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; END; "
            ));
        }
        for login in [
            APP_LOGIN,
            ADMIN_LOGIN,
            LOCATOR_LOGIN,
            PURGE_LOGIN,
            SIGNER_LOGIN,
        ] {
            sql.push_str(&format!(
                "BEGIN CREATE ROLE {login} LOGIN NOINHERIT NOSUPERUSER NOBYPASSRLS; \
                 EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; END; "
            ));
        }
        sql.push_str("END $$; ");
        for login in [
            APP_LOGIN,
            ADMIN_LOGIN,
            LOCATOR_LOGIN,
            PURGE_LOGIN,
            SIGNER_LOGIN,
        ] {
            sql.push_str(&format!(
                "ALTER ROLE {login} LOGIN NOINHERIT NOBYPASSRLS PASSWORD '{credential}'; "
            ));
        }
        sql.push_str(&format!(
            "GRANT maktab_drive_app TO {APP_LOGIN} WITH INHERIT FALSE, SET TRUE; \
             GRANT maktab_drive_admin TO {ADMIN_LOGIN} WITH INHERIT FALSE, SET TRUE; \
             GRANT maktab_drive_locator TO {LOCATOR_LOGIN} WITH INHERIT FALSE, SET TRUE; \
             GRANT maktab_drive_purge TO {PURGE_LOGIN} WITH INHERIT FALSE, SET TRUE; \
             GRANT maktab_audit_signer TO {SIGNER_LOGIN} WITH INHERIT FALSE, SET TRUE;"
        ));
        admin
            .batch_execute(&sql)
            .expect("bootstrap cluster test roles");
    });
}

/// One throwaway database with every migration applied.
pub struct TestDb {
    admin_url: String,
    db_name: String,
    db_url: String,
    app_url: String,
    admin_role_url: String,
    locator_url: String,
    purge_url: String,
    signer_url: String,
}

impl TestDb {
    pub fn create(suffix: &str) -> Option<Self> {
        static SETUP_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        let _guard = SETUP_LOCK
            .get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let base_url = base_database_url()?;
        ensure_cluster_roles(&base_url);
        let db_name = format!("maktab_s06_02_{suffix}");
        let mut admin = Client::connect(&base_url, NoTls).expect("connect admin");
        admin
            .batch_execute(&format!("DROP DATABASE IF EXISTS {db_name} WITH (FORCE)"))
            .expect("drop old test db");
        admin
            .batch_execute(&format!("CREATE DATABASE {db_name}"))
            .expect("create test db");
        let db_url = with_db_name(&base_url, &db_name);
        let mut migrator = Client::connect(&db_url, NoTls).expect("connect test db");
        apply_all_migrations(&mut migrator).expect("apply every migration in order");
        migrator
            .batch_execute(&format!(
                "GRANT CONNECT ON DATABASE {db_name} \
                 TO {APP_LOGIN}, {ADMIN_LOGIN}, {LOCATOR_LOGIN}, {PURGE_LOGIN}, {SIGNER_LOGIN};"
            ))
            .expect("grant connect to login roles");
        let credential = test_role_credential();
        Some(Self {
            app_url: role_url(&base_url, APP_LOGIN, credential, &db_name),
            admin_role_url: role_url(&base_url, ADMIN_LOGIN, credential, &db_name),
            locator_url: role_url(&base_url, LOCATOR_LOGIN, credential, &db_name),
            purge_url: role_url(&base_url, PURGE_LOGIN, credential, &db_name),
            signer_url: role_url(&base_url, SIGNER_LOGIN, credential, &db_name),
            admin_url: base_url,
            db_name,
            db_url,
        })
    }

    /// Superuser connection, for assertions about stored bytes and catalog state.
    pub fn connect_superuser(&self) -> Client {
        Client::connect(&self.db_url, NoTls).expect("connect test db superuser")
    }

    /// Connection string of the application login, for a store that connects itself.
    pub fn admin_role_url(&self) -> &str {
        &self.admin_role_url
    }

    pub fn app_url(&self) -> &str {
        &self.app_url
    }

    pub fn connect_app_raw(&self) -> Client {
        Client::connect(&self.app_url, NoTls).expect("connect as app login")
    }

    pub fn connect_app(&self) -> (Client, VerifiedLogin) {
        let mut client = self.connect_app_raw();
        let verified =
            verify_runtime_login_role(&mut client, DriveDbRole::App).expect("verify app login");
        (client, verified)
    }

    pub fn connect_admin_role(&self) -> (Client, VerifiedLogin) {
        let mut client =
            Client::connect(&self.admin_role_url, NoTls).expect("connect as admin login");
        let verified =
            verify_runtime_login_role(&mut client, DriveDbRole::Admin).expect("verify admin login");
        (client, verified)
    }

    pub fn connect_purge(&self) -> (Client, VerifiedLogin) {
        let mut client = Client::connect(&self.purge_url, NoTls).expect("connect as purge login");
        let verified =
            verify_runtime_login_role(&mut client, DriveDbRole::Purge).expect("verify purge login");
        (client, verified)
    }

    /// A login of the audit signer role only.
    pub fn connect_signer_raw(&self) -> Client {
        Client::connect(&self.signer_url, NoTls).expect("connect as audit signer login")
    }

    pub fn connect_locator_raw(&self) -> Client {
        Client::connect(&self.locator_url, NoTls).expect("connect as locator login")
    }

    pub fn connect_locator(&self) -> (Client, VerifiedLocator) {
        let mut client = self.connect_locator_raw();
        let verified = verify_locator_login(&mut client).expect("verify locator login");
        (client, verified)
    }
}

impl Drop for TestDb {
    fn drop(&mut self) {
        if let Ok(mut admin) = Client::connect(&self.admin_url, NoTls) {
            let _ = admin.batch_execute(&format!(
                "DROP DATABASE IF EXISTS {} WITH (FORCE)",
                self.db_name
            ));
        }
    }
}

pub fn scope(tenant: u128, workspace: u128) -> DriveScope {
    DriveScope {
        tenant_id: TenantId(Uuid::from_u128(tenant)),
        workspace_id: WorkspaceId(Uuid::from_u128(workspace)),
        region: HomeRegion::Eu,
    }
}

pub fn actor(id: u128) -> Actor {
    Actor::bound(ActorId(Uuid::from_u128(id)))
}

pub fn member_row() -> MemberRow {
    MemberRow {
        standing: Standing::Member,
        active: true,
        expires_at: None,
    }
}

pub fn guest_row() -> MemberRow {
    MemberRow {
        standing: Standing::Guest,
        active: true,
        expires_at: None,
    }
}

pub fn identity(who: &Actor, mailbox: &str) -> VerifiedIdentity {
    VerifiedIdentity {
        actor: *who,
        mailbox: SecretString::new(mailbox),
    }
}

/// Run `f` in one scoped transaction and commit it, whatever `f` returns.
pub fn run_tx<T>(
    client: &mut Client,
    verified: &VerifiedLogin,
    sc: DriveScope,
    f: impl FnOnce(&mut ScopedTx<'_>) -> T,
) -> T {
    let mut tx = PgDriveTx::begin(client, verified, sc, true).expect("begin scoped transaction");
    let out = f(&mut tx.scoped());
    tx.commit().expect("commit scoped transaction");
    out
}

/// Run `f` in one scoped transaction: commit on `Ok`, roll back on `Err`.
pub fn try_tx<T>(
    client: &mut Client,
    verified: &VerifiedLogin,
    sc: DriveScope,
    f: impl FnOnce(&mut ScopedTx<'_>) -> Result<T, DriveError>,
) -> Result<T, DriveError> {
    let mut tx = PgDriveTx::begin(client, verified, sc, true)?;
    let out = f(&mut tx.scoped());
    match out {
        Ok(value) => {
            tx.commit()?;
            Ok(value)
        }
        Err(err) => {
            tx.rollback()?;
            Err(err)
        }
    }
}

/// Bytes reserved for one test upload.
pub const UPLOAD_RESERVED: u64 = 4096;

/// The real upload path of the test workspace: quota reservation, blob staging under the
/// workspace key generation the key broker returns, and the version commit.
pub struct Uploader {
    pub keys: Arc<TestWorkspaceKeys>,
    pub blobs: DriveBlobService,
    pub quota: DriveQuotaService,
}

/// Everything one test needs: a workspace, its owner and the wired services.
pub struct World {
    pub sc: DriveScope,
    pub clock: Arc<ManualClock>,
    pub cache: Arc<PermissionCache>,
    pub authority: Arc<AclAuthority>,
    /// The region's object-locked revocation ledger, shared with the blob gateway.
    pub ledger: Arc<ObjectLockedLedgerSink>,
    pub keys: ShareKeys,
    pub mailer: Arc<InMemoryMailer>,
    pub tree: DriveTreeService,
    pub perms: PermissionsService,
    pub invites: InviteService,
    pub links: LinkService,
    pub gateway: ShareGateway,
    /// Opens the outbox messages the services queued.
    pub outbox: ShareOutbox,
    pub root: ItemId,
    pub owner: Actor,
    root_secret: SecretBytes,
    app: Mutex<(Client, VerifiedLogin)>,
    admin: Mutex<(Client, VerifiedLogin)>,
    locator: Mutex<(Client, VerifiedLocator)>,
    next_id: AtomicU64,
    uploader: OnceLock<Uploader>,
    // Dropped last, after every connection above is closed.
    pub db: TestDb,
}

impl World {
    pub fn new(suffix: &str) -> Option<Self> {
        Self::with_policy(suffix, ShareOrgPolicy::default())
    }

    pub fn with_policy(suffix: &str, policy: ShareOrgPolicy) -> Option<Self> {
        let db = TestDb::create(suffix)?;
        let sc = scope(0x7E57_0001, 0x0000_0101);
        let clock = Arc::new(ManualClock::new(now_unix()));
        let cache = Arc::new(PermissionCache::new());
        let ledger = Arc::new(ObjectLockedLedgerSink::new(BlobRegion::Eu));
        let authority = Arc::new(
            AclAuthority::new(clock.clone(), policy)
                .with_cache(cache.clone())
                .with_revocation_ledger(ledger.clone()),
        );
        let root_secret = SecretBytes::random(&OsRandom, 32).expect("regional root");
        let keys = ShareKeys::from_regional_root(sc.region, &root_secret).expect("share keys");
        let mailer = Arc::new(InMemoryMailer::new());
        let canon = Arc::new(BasicMailboxCanonicalizer);
        let outbox = || ShareOutbox::new(keys.clone(), Arc::new(OsRandom));
        let owner = actor(0xA11CE);
        let root = ItemId(Uuid::from_u128(0x1000));

        let lanes = Arc::new(PasscodeLanes::new(8));
        let world = Self {
            sc,
            outbox: outbox(),
            tree: Self::tree_for(&authority, &clock, sc, &root_secret),
            perms: PermissionsService::new(authority.clone(), outbox()),
            invites: InviteService::new(authority.clone(), outbox(), mailer.clone(), canon.clone()),
            links: LinkService::new(
                authority.clone(),
                outbox(),
                TEST_PROFILE,
                ORIGIN,
                lanes.clone(),
            ),
            gateway: ShareGateway::new(
                authority.clone(),
                outbox(),
                mailer.clone(),
                canon,
                Arc::new(FixedWindowLimiter::new(60, 100_000, 100_000, 100_000)),
                lanes,
            ),
            clock,
            cache,
            authority,
            ledger,
            keys,
            mailer,
            root,
            owner,
            root_secret,
            app: Mutex::new(db.connect_app()),
            admin: Mutex::new(db.connect_admin_role()),
            locator: Mutex::new(db.connect_locator()),
            next_id: AtomicU64::new(1),
            uploader: OnceLock::new(),
            db,
        };
        world.bootstrap(sc, root, owner);
        Some(world)
    }

    fn tree_for(
        authority: &Arc<AclAuthority>,
        clock: &Arc<ManualClock>,
        sc: DriveScope,
        root_secret: &SecretBytes,
    ) -> DriveTreeService {
        let keys = WorkspaceBlobKeys::derive_from_regional_root(
            sc.region,
            sc.tenant_id,
            sc.workspace_id,
            root_secret,
        )
        .expect("workspace blob keys");
        DriveTreeService::new(authority.clone(), clock.clone(), Arc::new(OsRandom), keys)
    }

    /// Create a file in another workspace `sc` of this world, as its owner.
    pub fn file_in(&self, sc: DriveScope, parent: ItemId, name: &str) -> ItemId {
        let tree = Self::tree_for(&self.authority, &self.clock, sc, &self.root_secret);
        let item_id = ItemId(self.fresh());
        let op_id = OperationId(self.fresh());
        self.app_in(sc, |tx| {
            tree.create_item(
                tx,
                CreateItem {
                    actor_id: self.owner.actor_id,
                    op_id,
                    item_id,
                    parent_id: parent,
                    kind: ItemKind::Nosos,
                    name: String::from(name),
                    vault: false,
                },
            )
        })
        .expect("create item in another workspace");
        item_id
    }

    /// Create a workspace in `sc` with `owner` as its root owner and first member.
    pub fn bootstrap(&self, sc: DriveScope, root: ItemId, owner: Actor) {
        let tree = Self::tree_for(&self.authority, &self.clock, sc, &self.root_secret);
        let mut guard = self.admin.lock().unwrap_or_else(|e| e.into_inner());
        let (client, verified) = &mut *guard;
        let mut tx = PgDriveTx::begin(client, verified, sc, false).expect("begin bootstrap");
        tree.bootstrap_workspace(
            &mut tx.scoped(),
            BootstrapWorkspace {
                root_id: root,
                owner_id: owner.actor_id,
                root_name: String::from("مساحة العمل"),
                quota_bytes: 1_000_000,
                vault: false,
            },
        )
        .expect("bootstrap workspace");
        IdentityFence::put_member(
            &mut tx.scoped(),
            &self.authority,
            owner.actor_id,
            member_row(),
        )
        .expect("owner membership");
        tx.commit().expect("commit bootstrap");
    }

    pub fn now(&self) -> UnixTime {
        self.clock.now()
    }

    pub fn fresh(&self) -> Uuid {
        Uuid::from_u128(0x5_0000 + u128::from(self.next_id.fetch_add(1, Ordering::SeqCst)))
    }

    /// A fresh `Idempotency-Key`.
    pub fn op(&self) -> OperationId {
        OperationId(self.fresh())
    }

    /// One application transaction, always committed.
    pub fn app<T>(&self, f: impl FnOnce(&mut ScopedTx<'_>) -> T) -> T {
        self.app_in(self.sc, f)
    }

    pub fn app_in<T>(&self, sc: DriveScope, f: impl FnOnce(&mut ScopedTx<'_>) -> T) -> T {
        let mut guard = self.app.lock().unwrap_or_else(|e| e.into_inner());
        let (client, verified) = &mut *guard;
        run_tx(client, verified, sc, f)
    }

    /// One application transaction: committed on `Ok`, rolled back on `Err`.
    pub fn try_app<T>(
        &self,
        f: impl FnOnce(&mut ScopedTx<'_>) -> Result<T, DriveError>,
    ) -> Result<T, DriveError> {
        let mut guard = self.app.lock().unwrap_or_else(|e| e.into_inner());
        let (client, verified) = &mut *guard;
        try_tx(client, verified, self.sc, f)
    }

    /// One sweeper transaction under `maktab_drive_purge`, on a connection of its own.
    pub fn purge<T>(
        &self,
        f: impl FnOnce(&mut ScopedTx<'_>) -> Result<T, DriveError>,
    ) -> Result<T, DriveError> {
        let (mut client, verified) = self.db.connect_purge();
        try_tx(&mut client, &verified, self.sc, f)
    }

    /// Another gateway process over the same database, with its own in-memory limiter
    /// and the given per-link daily ceiling.
    pub fn gateway_with_ceiling(&self, ceiling: u32) -> ShareGateway {
        ShareGateway::new(
            self.authority.clone(),
            ShareOutbox::new(self.keys.clone(), Arc::new(OsRandom)),
            self.mailer.clone(),
            Arc::new(BasicMailboxCanonicalizer),
            Arc::new(FixedWindowLimiter::new(60, 100_000, 100_000, 100_000)),
            Arc::new(PasscodeLanes::new(8)),
        )
        .with_link_daily_ceiling(ceiling)
    }

    /// How many messages of `topic` this workspace has queued.
    pub fn queued(&self, topic: &str) -> i64 {
        self.db
            .connect_superuser()
            .query_one(
                "SELECT count(*) FROM outbox \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND topic = $3",
                &[&self.sc.tenant_id.0, &self.sc.workspace_id.0, &topic],
            )
            .expect("outbox count")
            .get(0)
    }

    /// One identity-projection transaction under `maktab_drive_admin`.
    /// One identity-projection transaction: committed on `Ok`, rolled back on `Err`.
    pub fn try_admin<T>(
        &self,
        f: impl FnOnce(&mut ScopedTx<'_>) -> Result<T, DriveError>,
    ) -> Result<T, DriveError> {
        let mut guard = self.admin.lock().unwrap_or_else(|e| e.into_inner());
        let (client, verified) = &mut *guard;
        try_tx(client, verified, self.sc, f)
    }

    pub fn admin<T>(&self, f: impl FnOnce(&mut ScopedTx<'_>) -> Result<T, DriveError>) -> T {
        let mut guard = self.admin.lock().unwrap_or_else(|e| e.into_inner());
        let (client, verified) = &mut *guard;
        try_tx(client, verified, self.sc, f).expect("identity projection")
    }

    /// Set the organization ceiling the way the storage admin does (S04-04), which moves
    /// the workspace ACL epoch in the same statement.
    pub fn set_ceiling(&self, ceiling: maktab_protocol::acl::Permissions) {
        let mut guard = self.admin.lock().unwrap_or_else(|e| e.into_inner());
        let (client, verified) = &mut *guard;
        let mut tx =
            maktab_server::storage::pg::PgStorageTx::begin(client, verified, self.sc, None)
                .expect("admin storage transaction");
        tx.set_workspace_policy(&self.authority, ceiling, false)
            .expect("organization ceiling");
        tx.commit().expect("commit the ceiling");
    }

    pub fn locate<T>(&self, f: impl FnOnce(&mut dyn ShareLocator) -> T) -> T {
        let mut guard = self.locator.lock().unwrap_or_else(|e| e.into_inner());
        let (client, verified) = &mut *guard;
        let mut locator = PgShareLocator::new(client, verified);
        f(&mut locator)
    }

    pub fn add_member(&self, id: u128) -> Actor {
        let who = actor(id);
        self.admin(|tx| IdentityFence::put_member(tx, &self.authority, who.actor_id, member_row()));
        who
    }

    pub fn add_guest(&self, id: u128) -> Actor {
        let who = actor(id);
        self.admin(|tx| IdentityFence::put_member(tx, &self.authority, who.actor_id, guest_row()));
        who
    }

    pub fn add_group(&self, id: u128, members: &[&Actor]) -> GroupId {
        let group = GroupId(Uuid::from_u128(id));
        self.admin(|tx| IdentityFence::put_group(tx, group));
        for who in members {
            self.admin(|tx| IdentityFence::put_group_member(tx, group, who.actor_id));
        }
        group
    }

    fn create(&self, by: &Actor, parent: ItemId, kind: ItemKind, name: &str) -> ItemId {
        self.try_create(by, parent, kind, name, false)
            .expect("create item")
    }

    /// Create an item through the tree service, in the Private Vault when `vault`.
    pub fn try_create(
        &self,
        by: &Actor,
        parent: ItemId,
        kind: ItemKind,
        name: &str,
        vault: bool,
    ) -> Result<ItemId, DriveError> {
        let item_id = ItemId(self.fresh());
        let op_id = OperationId(self.fresh());
        self.try_app(|tx| {
            self.tree.create_item(
                tx,
                CreateItem {
                    actor_id: by.actor_id,
                    op_id,
                    item_id,
                    parent_id: parent,
                    kind,
                    name: String::from(name),
                    vault,
                },
            )
        })?;
        Ok(item_id)
    }

    /// The upload services of this workspace, built on first use.
    pub fn uploader(&self) -> &Uploader {
        self.uploader.get_or_init(|| {
            let sc = self.sc;
            let blob_keys = || {
                WorkspaceBlobKeys::derive_from_regional_root(
                    sc.region,
                    sc.tenant_id,
                    sc.workspace_id,
                    &self.root_secret,
                )
                .expect("workspace blob keys")
            };
            let keys = Arc::new(TestWorkspaceKeys::new(
                sc.region,
                self.db.connect_app(),
                self.db.connect_admin_role(),
                self.clock.clone(),
            ));
            let blobs = DriveBlobService::new(
                self.authority.clone(),
                Arc::new(InMemoryRetentionHolds::new()),
                keys.clone(),
                Arc::new(InMemoryObjectStorage::new()),
                self.clock.clone(),
                Arc::new(OsRandom),
                blob_keys(),
                1 << 20,
            )
            .with_chunk_size(64);
            let quota = DriveQuotaService::new(
                self.authority.clone(),
                self.clock.clone(),
                blob_keys(),
                1 << 20,
            );
            Uploader { keys, blobs, quota }
        })
    }

    /// Reserve an upload of the owner on `item` and return its lease.
    pub fn lease(&self, item: ItemId, vault: bool) -> UploadLease {
        let op_id = OperationId(self.fresh());
        let reserved = self
            .app(|tx| {
                self.uploader().quota.reserve_upload(
                    tx,
                    ReserveUpload {
                        actor_id: self.owner.actor_id,
                        op_id,
                        item_id: item,
                        max_bytes: UPLOAD_RESERVED,
                        lease_ttl_secs: Some(600),
                    },
                )
            })
            .expect("reserve upload");
        UploadLease {
            op_id,
            actor_id: self.owner.actor_id,
            item_id: item,
            reserved_bytes: UPLOAD_RESERVED,
            expires_at: reserved.expires_at,
            vault,
        }
    }

    /// Stage one part of an upload.
    pub fn stage(&self, lease: &UploadLease, purpose: BlobPurpose, bytes: Vec<u8>) -> StagedBlob {
        self.uploader()
            .blobs
            .stage_sync(lease, purpose, ByteStream::from_bytes(bytes))
            .expect("stage blob")
    }

    /// Upload one complete version of `item` as its owner, through the real upload path,
    /// and return its ID. `body` is the original; the derived parts are stand-ins.
    pub fn upload_version(&self, item: ItemId, body: &[u8]) -> VersionId {
        let (head, vault) = self.head_and_mode(item);
        let lease = self.lease(item, vault);
        let part =
            |purpose: BlobPurpose, tag: &[u8]| self.stage(&lease, purpose, [body, tag].concat());
        let original = part(BlobPurpose::Original, b"");
        if !vault {
            // A Standard original leaves quarantine before Drive may commit it.
            let mut guard = self.app.lock().unwrap_or_else(|e| e.into_inner());
            let (client, verified) = &mut *guard;
            intake::clear_staged(
                &self.uploader().blobs,
                client,
                verified,
                self.sc,
                &lease,
                body,
                &original,
            );
        }
        let version_id = VersionId(self.fresh());
        let parts = VersionParts {
            op_id: lease.op_id,
            actor_id: self.owner.actor_id,
            item_id: item,
            version_id,
            expected_head: head,
            kind: if head.is_none() {
                VersionKind::Import
            } else {
                VersionKind::Auto
            },
            restored_from: None,
            frontier: vec![1],
            original,
            snapshot: part(BlobPurpose::Snapshot, b" snapshot"),
            manifest: part(BlobPurpose::Manifest, b" manifest"),
            projection: part(BlobPurpose::Projection, b" projection"),
        };
        self.app(|tx| self.uploader().blobs.finalize_version(tx, parts))
            .expect("finalize version");
        version_id
    }

    /// Current version and mode of `item`, read as the superuser.
    fn head_and_mode(&self, item: ItemId) -> (Option<VersionId>, bool) {
        let mut superuser = self.db.connect_superuser();
        let row = superuser
            .query_one(
                "SELECT head_id, encryption_mode::text = 'vault' FROM drive_items \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND item_id = $3",
                &[&self.sc.tenant_id.0, &self.sc.workspace_id.0, &item.0],
            )
            .expect("item row");
        (row.get::<_, Option<Uuid>>(0).map(VersionId), row.get(1))
    }

    /// Give `item` one more stored version and make it the current one.
    pub fn add_version(&self, item: ItemId) -> VersionId {
        let body: [u8; 32] = maktab_crypto::random_array(&OsRandom).expect("version body");
        self.upload_version(item, &body)
    }

    pub fn vault_folder(&self, parent: ItemId, name: &str) -> ItemId {
        self.try_create(&self.owner, parent, ItemKind::Folder, name, true)
            .expect("create vault folder")
    }

    pub fn vault_file(&self, parent: ItemId, name: &str) -> ItemId {
        self.try_create(&self.owner, parent, ItemKind::Nosos, name, true)
            .expect("create vault file")
    }

    /// Every sharing audit record queued so far, oldest first.
    pub fn audit_events(&self) -> Vec<ShareAuditRecord> {
        let mut records: Vec<ShareAuditRecord> = self
            .db
            .connect_superuser()
            .query(
                "SELECT payload_cipher FROM outbox \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND topic = $3",
                &[
                    &self.sc.tenant_id.0,
                    &self.sc.workspace_id.0,
                    &TOPIC_SHARE_AUDIT,
                ],
            )
            .expect("audit outbox")
            .iter()
            .map(|row| {
                let cipher: Vec<u8> = row.get(0);
                let plain = self
                    .outbox
                    .open(self.sc, TOPIC_SHARE_AUDIT, &cipher)
                    .expect("open audit record");
                ShareAuditRecord::decode(&plain).expect("audit record shape")
            })
            .collect();
        records.sort_by_key(|record| record.at.secs());
        records
    }

    /// The mail worker's step for one challenge: read its queued message and deliver it.
    /// `false` when nothing was mailed.
    pub fn deliver_code(&self, challenge_id: ChallengeId) -> Result<bool, DriveError> {
        self.deliver_code_on(&self.gateway, challenge_id)
    }

    pub fn deliver_code_on(
        &self,
        gateway: &ShareGateway,
        challenge_id: ChallengeId,
    ) -> Result<bool, DriveError> {
        let row = self
            .db
            .connect_superuser()
            .query_opt(
                "SELECT payload_cipher FROM outbox \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND topic = $3 AND dedupe = $4",
                &[
                    &self.sc.tenant_id.0,
                    &self.sc.workspace_id.0,
                    &TOPIC_CODE_MAIL,
                    &challenge_id.0.as_bytes().as_slice(),
                ],
            )
            .expect("code mail outbox");
        let Some(row) = row else {
            return Ok(false);
        };
        let cipher: Vec<u8> = row.get(0);
        let mail = gateway.open_code_mail(self.sc, &cipher)?;
        self.try_app(|tx| gateway.deliver_code(tx, &mail))
    }

    pub fn folder(&self, parent: ItemId, name: &str) -> ItemId {
        self.create(&self.owner, parent, ItemKind::Folder, name)
    }

    pub fn file(&self, parent: ItemId, name: &str) -> ItemId {
        self.create(&self.owner, parent, ItemKind::Nosos, name)
    }

    pub fn folder_by(&self, by: &Actor, parent: ItemId, name: &str) -> ItemId {
        self.create(by, parent, ItemKind::Folder, name)
    }

    /// Owner grants `role` (and optionally `signer`) on `item` to `subject`.
    pub fn grant(&self, item: ItemId, subject: AclSubject, role: ShareRole, signer: bool) {
        self.try_app(|tx| {
            self.perms.put(
                tx,
                &self.owner,
                self.op(),
                item,
                subject,
                PutPermissionRequest { role, signer },
            )
        })
        .expect("grant");
    }

    pub fn permissions(
        &self,
        who: &Actor,
        item: ItemId,
    ) -> Result<PermissionsResponse, DriveError> {
        self.try_app(|tx| self.perms.get(tx, who, item))
    }

    pub fn role_of(&self, who: &Actor, item: ItemId) -> Option<ShareRole> {
        self.permissions(who, item).ok().map(|seen| seen.role)
    }

    pub fn link_request(&self, audience: LinkAudience, role: ShareRole) -> CreateLinkRequest {
        CreateLinkRequest {
            audience,
            role,
            expires_at: self.now().plus(24 * 3600),
            passcode: None,
            otp_required: false,
            tiles_only: false,
        }
    }

    /// Owner creates a link and the visitor's secret is taken from the one-time URL.
    pub fn link(&self, item: ItemId, request: &CreateLinkRequest) -> (LinkId, ShareToken) {
        let link_id = LinkId(self.fresh());
        let op_id = self.op();
        let created = self
            .try_app(|tx| {
                self.links
                    .create(tx, &self.owner, op_id, item, link_id, request)
            })
            .expect("create link");
        (
            link_id,
            token_of(&created.url.expect("a new link returns its URL once")),
        )
    }

    pub fn locate_link(&self, token: &ShareToken) -> Option<LinkLocation> {
        self.locate(|locator| self.gateway.locate_link(locator, token))
            .expect("locator")
    }

    pub fn gate<'a>(&self, token: &'a ShareToken, nonce: &'a [u8]) -> GateRequest<'a> {
        GateRequest {
            token,
            browser_nonce: nonce,
            network: NetworkKey([9; 32]),
            passcode: None,
            visitor: None,
        }
    }

    pub fn redeem(&self, location: LinkLocation, input: &Redemption<'_>) -> Gate<OpaqueSession> {
        self.try_app(|tx| self.gateway.redeem(tx, location, input))
            .expect("redeem")
    }

    /// Ask for a one-time code and run the mail worker for it. Returns the challenge, the
    /// mailed code and its mailbox.
    pub fn challenge(
        &self,
        location: LinkLocation,
        gate: GateRequest<'_>,
        mailbox: Option<&SecretString>,
    ) -> Result<(ChallengeId, SecretString, SecretString), GateErrorCode> {
        self.challenge_on(&self.gateway, location, gate, mailbox)
    }

    pub fn challenge_on(
        &self,
        gateway: &ShareGateway,
        location: LinkLocation,
        gate: GateRequest<'_>,
        mailbox: Option<&SecretString>,
    ) -> Result<(ChallengeId, SecretString, SecretString), GateErrorCode> {
        let challenge_id = ChallengeId(self.fresh());
        let input = ChallengeInput {
            gate,
            challenge_id,
            mailbox,
        };
        let outcome = self
            .try_app(|tx| gateway.challenge(tx, location, &input))
            .expect("challenge");
        match outcome {
            Gate::Granted(issued) => {
                assert_eq!(issued.challenge_id, challenge_id);
                // Nothing is mailed, and no code exists, until the worker delivers.
                assert_eq!(self.mailer.delivered_count(), 0);
                assert!(self
                    .deliver_code_on(gateway, challenge_id)
                    .expect("deliver code"));
                let mail = self.mailer.take().pop().expect("one-time code mail");
                assert!(mail.is_code);
                Ok((challenge_id, mail.secret, mail.mailbox))
            }
            Gate::Refused(refusal) => Err(refusal.code),
        }
    }

    /// Redeem a link that needs neither passcode nor code.
    pub fn open(&self, token: &ShareToken) -> (LinkLocation, OpaqueSession) {
        let location = self.locate_link(token).expect("link is routable");
        let nonce = browser_nonce();
        let input = Redemption {
            gate: self.gate(token, &nonce),
            otp: None,
        };
        let session = self
            .redeem(location, &input)
            .granted()
            .expect("session granted");
        (location, session)
    }
}

/// A fresh browser nonce, random as a real browser generates it.
pub fn browser_nonce() -> [u8; 16] {
    maktab_crypto::random_array(&OsRandom).expect("operating system randomness")
}

/// The secret in a one-time share URL.
pub fn token_of(url: &str) -> ShareToken {
    let (prefix, secret) = url.rsplit_once("/s/").expect("share url shape");
    assert_eq!(prefix, ORIGIN);
    ShareToken::parse(secret).expect("canonical share secret")
}
