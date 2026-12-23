//! Shared PostgreSQL harness for S06-03 search, indexing and Templates Gallery tests.
//!
//! Each [`SearchWorld`] owns a fresh database with every regional migration applied via
//! [`apply_all_migrations`] (explicit `MIGRATIONS` order), one bootstrapped workspace,
//! non-owner `NOINHERIT` logins with single service-role membership (`WITH INHERIT FALSE,
//! SET TRUE`), and the real Drive, ACL, Blob, Indexer, Search and Template services wired
//! together.

#![allow(dead_code)]

#[path = "drive_keys.rs"]
mod drive_keys;
#[path = "template_files.rs"]
pub mod files;
#[path = "intake.rs"]
pub mod intake;

use drive_keys::TestWorkspaceKeys;
use maktab_crypto::blob::WorkspaceBlobKeys;
use maktab_crypto::share::ShareKeys;
use maktab_crypto::{OsRandom, SecretBytes, SecureRandom};
use maktab_protocol::auth::UnixTime;
use maktab_protocol::drive::{
    BlobPurpose, DriveScope, ItemId, ItemKind, Revision, VersionId, VersionKind,
};
use maktab_protocol::search::{
    InstantiateTemplateResponse, SearchLocator, TemplateEditionSummary, TemplateLocale,
};
use maktab_protocol::sharing::{GroupId, PutPermissionRequest, ShareRole};
use maktab_protocol::upload::UploadId;
use maktab_protocol::{ActorId, HomeRegion, OperationId, TenantId, WorkspaceId};
use maktab_server::clock::ManualClock;
use maktab_server::drive::acl::{
    AclAuthority, AclSubject, Actor, IdentityFence, MemberRow, PermissionCache, PermissionsService,
    ShareOrgPolicy, ShareOutbox, Standing,
};
use maktab_server::drive::blobs::{ByteStream, DriveBlobService, UploadLease, VersionParts};
use maktab_server::drive::indexer::{
    BlockVisibility, ExtractableBlock, FrozenVersion, IndexWorker, IndexerService,
    ProjectionDocument,
};
use maktab_server::drive::pg::{
    apply_all_migrations, verify_locator_login, verify_runtime_login_role, PgDriveTx, PgTemplates,
    TemplateProgress, VerifiedLocator, VerifiedLogin,
};
use maktab_server::drive::quota::{DriveQuotaService, ReserveUpload};
use maktab_server::drive::search::SearchService;
use maktab_server::drive::templates::{CloneEdition, TemplateService};
use maktab_server::drive::trash::DriveTrashService;
use maktab_server::drive::tree::{BootstrapWorkspace, CreateItem, DriveTreeService};
use maktab_server::drive::{
    DriveDbRole, DriveError, InMemoryObjectStorage, InMemoryRetentionHolds, ScopedTx,
};
use maktab_server::upload::pg::{JobResult, PgIntake};
use maktab_server::worker::budgets::{ScanResult, Scanner};
use postgres::{Client, NoTls};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

pub const APP_LOGIN: &str = "maktab_test_s0603_app_login";
pub const ADMIN_LOGIN: &str = "maktab_test_s0603_admin_login";
pub const LOCATOR_LOGIN: &str = "maktab_test_s0603_locator_login";
pub const PURGE_LOGIN: &str = "maktab_test_s0603_purge_login";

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
        ] {
            sql.push_str(&format!(
                "BEGIN CREATE ROLE {service} NOLOGIN NOSUPERUSER NOBYPASSRLS; \
                 EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; END; "
            ));
        }
        for login in [APP_LOGIN, ADMIN_LOGIN, LOCATOR_LOGIN, PURGE_LOGIN] {
            sql.push_str(&format!(
                "BEGIN CREATE ROLE {login} LOGIN NOINHERIT NOSUPERUSER NOBYPASSRLS; \
                 EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; END; "
            ));
        }
        sql.push_str("END $$; ");
        for login in [APP_LOGIN, ADMIN_LOGIN, LOCATOR_LOGIN, PURGE_LOGIN] {
            sql.push_str(&format!(
                "ALTER ROLE {login} LOGIN NOINHERIT NOBYPASSRLS PASSWORD '{credential}'; "
            ));
        }
        sql.push_str(&format!(
            "GRANT maktab_drive_app TO {APP_LOGIN} WITH INHERIT FALSE, SET TRUE; \
             GRANT maktab_drive_admin TO {ADMIN_LOGIN} WITH INHERIT FALSE, SET TRUE; \
             GRANT maktab_drive_locator TO {LOCATOR_LOGIN} WITH INHERIT FALSE, SET TRUE; \
             GRANT maktab_drive_purge TO {PURGE_LOGIN} WITH INHERIT FALSE, SET TRUE;"
        ));
        admin
            .batch_execute(&sql)
            .expect("bootstrap cluster test roles");
    });
}

pub struct TestDb {
    admin_url: String,
    db_name: String,
    db_url: String,
    app_url: String,
    admin_role_url: String,
    locator_url: String,
    purge_url: String,
}

impl TestDb {
    pub fn create(suffix: &str) -> Option<Self> {
        Self::create_with_schema(suffix, false)
    }

    pub fn before_sharing(suffix: &str) -> Option<Self> {
        Self::create_with_schema(suffix, true)
    }

    fn create_with_schema(suffix: &str, prior: bool) -> Option<Self> {
        static SETUP_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        let _guard = SETUP_LOCK
            .get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let base_url = base_database_url()?;
        ensure_cluster_roles(&base_url);
        let db_name = format!("maktab_s06_03_{suffix}");
        let mut admin = Client::connect(&base_url, NoTls).expect("connect admin");
        admin
            .batch_execute(&format!("DROP DATABASE IF EXISTS {db_name} WITH (FORCE)"))
            .expect("drop old test db");
        admin
            .batch_execute(&format!("CREATE DATABASE {db_name}"))
            .expect("create test db");
        let db_url = with_db_name(&base_url, &db_name);
        let mut migrator = Client::connect(&db_url, NoTls).expect("connect test db");
        if prior {
            for migration in maktab_server::MIGRATIONS
                .iter()
                .take_while(|m| m.id != "0804_sharing_limits")
            {
                migrator.batch_execute(migration.sql).unwrap();
            }
        } else {
            apply_all_migrations(&mut migrator).expect("apply all migrations");
        }
        migrator
            .batch_execute(&format!(
                "GRANT CONNECT ON DATABASE {db_name} \
                 TO {APP_LOGIN}, {ADMIN_LOGIN}, {LOCATOR_LOGIN}, {PURGE_LOGIN};"
            ))
            .expect("grant connect to login roles");
        let credential = test_role_credential();
        Some(Self {
            app_url: role_url(&base_url, APP_LOGIN, credential, &db_name),
            admin_role_url: role_url(&base_url, ADMIN_LOGIN, credential, &db_name),
            locator_url: role_url(&base_url, LOCATOR_LOGIN, credential, &db_name),
            purge_url: role_url(&base_url, PURGE_LOGIN, credential, &db_name),
            admin_url: base_url,
            db_name,
            db_url,
        })
    }

    pub fn connect_superuser(&self) -> Client {
        Client::connect(&self.db_url, NoTls).expect("connect superuser")
    }

    pub fn connect_app(&self) -> (Client, VerifiedLogin) {
        let mut client = Client::connect(&self.app_url, NoTls).expect("connect app");
        let verified =
            verify_runtime_login_role(&mut client, DriveDbRole::App).expect("verify app");
        (client, verified)
    }

    pub fn connect_admin(&self) -> (Client, VerifiedLogin) {
        let mut client = Client::connect(&self.admin_role_url, NoTls).expect("connect admin");
        let verified =
            verify_runtime_login_role(&mut client, DriveDbRole::Admin).expect("verify admin");
        (client, verified)
    }

    pub fn connect_purge(&self) -> (Client, VerifiedLogin) {
        let mut client = Client::connect(&self.purge_url, NoTls).expect("connect purge");
        let verified =
            verify_runtime_login_role(&mut client, DriveDbRole::Purge).expect("verify purge");
        (client, verified)
    }

    pub fn connect_locator(&self) -> (Client, VerifiedLocator) {
        let mut client = Client::connect(&self.locator_url, NoTls).expect("connect locator");
        let verified = verify_locator_login(&mut client).expect("verify locator");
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

pub fn scope(tenant: u128, workspace: u128, region: HomeRegion) -> DriveScope {
    DriveScope {
        tenant_id: TenantId(Uuid::from_u128(tenant)),
        workspace_id: WorkspaceId(Uuid::from_u128(workspace)),
        region,
    }
}

pub fn actor(id: u128) -> Actor {
    Actor::bound(ActorId(Uuid::from_u128(id)))
}

/// A scanner of one region with a fixed answer.
struct Verdict(HomeRegion, ScanResult);

impl Scanner for Verdict {
    fn region(&self) -> HomeRegion {
        self.0
    }

    fn scan(&self, _bytes: &[u8]) -> ScanResult {
        self.1
    }
}

pub struct SearchWorld {
    pub sc: DriveScope,
    pub clock: Arc<ManualClock>,
    pub cache: Arc<PermissionCache>,
    pub authority: Arc<AclAuthority>,
    pub blob_keys: WorkspaceBlobKeys,
    pub share_keys: ShareKeys,
    pub storage: Arc<InMemoryObjectStorage>,
    pub blobs: Arc<DriveBlobService>,
    pub quota: Arc<DriveQuotaService>,
    pub tree: DriveTreeService,
    pub trash: DriveTrashService,
    pub perms: PermissionsService,
    pub indexer: Arc<IndexerService>,
    pub worker: IndexWorker,
    pub search: SearchService,
    pub templates: TemplateService,
    pub root: ItemId,
    pub owner: Actor,
    app: Mutex<(Client, VerifiedLogin)>,
    admin: Mutex<(Client, VerifiedLogin)>,
    purge: Mutex<(Client, VerifiedLogin)>,
    next_id: AtomicU64,
    pub db: TestDb,
}

impl SearchWorld {
    pub fn new(suffix: &str) -> Option<Self> {
        Self::with_options(
            suffix,
            HomeRegion::MeKsa,
            ShareOrgPolicy::default(),
            16 * 1024 * 1024,
        )
    }

    pub fn with_policy(suffix: &str, policy: ShareOrgPolicy) -> Option<Self> {
        Self::with_options(suffix, HomeRegion::MeKsa, policy, 16 * 1024 * 1024)
    }

    pub fn with_quota(suffix: &str, quota_bytes: u64) -> Option<Self> {
        Self::with_options(
            suffix,
            HomeRegion::MeKsa,
            ShareOrgPolicy::default(),
            quota_bytes,
        )
    }

    pub fn with_options(
        suffix: &str,
        region: HomeRegion,
        policy: ShareOrgPolicy,
        quota_bytes: u64,
    ) -> Option<Self> {
        Self::with_upload_policy(suffix, region, policy, quota_bytes, 8 * 1024 * 1024)
    }

    pub fn with_upload_policy(
        suffix: &str,
        region: HomeRegion,
        policy: ShareOrgPolicy,
        quota_bytes: u64,
        max_upload_bytes: u64,
    ) -> Option<Self> {
        let db = TestDb::create(suffix)?;
        let sc = scope(0x6300_0001, 0x0000_0301, region);
        let clock = Arc::new(ManualClock::new(now_unix()));
        let cache = Arc::new(PermissionCache::new());
        let authority =
            Arc::new(AclAuthority::new(clock.clone(), policy).with_cache(cache.clone()));
        let root_secret = SecretBytes::random(&OsRandom, 32).expect("regional root");
        let share_keys =
            ShareKeys::from_regional_root(sc.region, &root_secret).expect("share keys");
        let blob_keys = WorkspaceBlobKeys::derive_from_regional_root(
            sc.region,
            sc.tenant_id,
            sc.workspace_id,
            &root_secret,
        )
        .expect("blob keys");
        let workspace_keys = Arc::new(TestWorkspaceKeys::new(
            sc.region,
            db.connect_app(),
            db.connect_admin(),
            clock.clone(),
        ));
        let storage = Arc::new(InMemoryObjectStorage::new());
        let blobs = Arc::new(DriveBlobService::new(
            authority.clone(),
            Arc::new(InMemoryRetentionHolds::new()),
            workspace_keys.clone(),
            storage.clone(),
            clock.clone(),
            Arc::new(OsRandom),
            blob_keys.clone(),
            max_upload_bytes,
        ));
        let quota = Arc::new(DriveQuotaService::new(
            authority.clone(),
            clock.clone(),
            blob_keys.clone(),
            max_upload_bytes,
        ));
        let tree = DriveTreeService::new(
            authority.clone(),
            clock.clone(),
            Arc::new(OsRandom),
            blob_keys.clone(),
        );
        let trash = DriveTrashService::new(
            authority.clone(),
            Arc::new(InMemoryRetentionHolds::new()),
            clock.clone(),
            Arc::new(OsRandom),
            blob_keys.clone(),
        );
        let outbox = ShareOutbox::new(share_keys.clone(), Arc::new(OsRandom));
        let perms = PermissionsService::new(authority.clone(), outbox);
        let indexer = Arc::new(IndexerService::new(
            clock.clone(),
            Arc::new(OsRandom),
            blob_keys.clone(),
        ));
        let worker = IndexWorker::new(
            indexer.clone(),
            blobs.clone(),
            clock.clone(),
            Arc::new(OsRandom),
            blob_keys.clone(),
        );
        let search = SearchService::new(authority.clone(), clock.clone(), blob_keys.clone());
        let templates = TemplateService::new(
            authority.clone(),
            blobs.clone(),
            quota.clone(),
            clock.clone(),
            blob_keys.clone(),
        );

        let owner = actor(0xA11CE);
        let root = ItemId(Uuid::from_u128(0x1000));

        let world = Self {
            sc,
            clock,
            cache,
            authority,
            blob_keys,
            share_keys,
            storage,
            blobs,
            quota,
            tree,
            trash,
            perms,
            indexer,
            worker,
            search,
            templates,
            root,
            owner,
            app: Mutex::new(db.connect_app()),
            admin: Mutex::new(db.connect_admin()),
            purge: Mutex::new(db.connect_purge()),
            next_id: AtomicU64::new(1),
            db,
        };

        // Bootstrap workspace + root + owner membership.
        {
            let mut guard = world.admin.lock().unwrap();
            let (client, verified) = &mut *guard;
            let mut tx = PgDriveTx::begin(client, verified, sc, false).expect("begin admin tx");
            world
                .tree
                .bootstrap_workspace(
                    &mut tx.scoped(),
                    BootstrapWorkspace {
                        root_id: root,
                        owner_id: owner.actor_id,
                        root_name: String::from("المساحة الرئيسية"),
                        quota_bytes,
                        vault: false,
                    },
                )
                .expect("bootstrap workspace");
            IdentityFence::put_member(
                &mut tx.scoped(),
                &world.authority,
                owner.actor_id,
                MemberRow {
                    standing: Standing::Member,
                    active: true,
                    expires_at: None,
                },
            )
            .expect("register owner");
            tx.commit().expect("commit bootstrap");
            drive_keys::install_generation(client, verified, workspace_keys.kms(), sc, 1);
        }

        Some(world)
    }

    pub fn fresh(&self) -> Uuid {
        let n = self.next_id.fetch_add(1, Ordering::Relaxed);
        Uuid::from_u128(0x6300_0000_0000_0000 + u128::from(n))
    }

    pub fn op(&self) -> OperationId {
        OperationId(self.fresh())
    }

    pub fn content_revision(&self, item_id: ItemId) -> Revision {
        self.app(|tx| self.indexer.content_revision(tx, item_id))
            .expect("get content_revision")
    }

    pub fn app<T>(
        &self,
        f: impl FnOnce(&mut ScopedTx<'_>) -> Result<T, DriveError>,
    ) -> Result<T, DriveError> {
        let mut guard = self.app.lock().unwrap();
        let (client, verified) = &mut *guard;
        let mut tx = PgDriveTx::begin(client, verified, self.sc, true)?;
        let res = f(&mut tx.scoped());
        match res {
            Ok(v) => {
                tx.commit()?;
                Ok(v)
            }
            Err(e) => {
                tx.rollback()?;
                Err(e)
            }
        }
    }

    pub fn admin<T>(
        &self,
        f: impl FnOnce(&mut ScopedTx<'_>) -> Result<T, DriveError>,
    ) -> Result<T, DriveError> {
        let mut guard = self.admin.lock().unwrap();
        let (client, verified) = &mut *guard;
        let mut tx = PgDriveTx::begin(client, verified, self.sc, true)?;
        let res = f(&mut tx.scoped());
        match res {
            Ok(v) => {
                tx.commit()?;
                Ok(v)
            }
            Err(e) => {
                tx.rollback()?;
                Err(e)
            }
        }
    }

    pub fn purge<T>(
        &self,
        f: impl FnOnce(&mut ScopedTx<'_>) -> Result<T, DriveError>,
    ) -> Result<T, DriveError> {
        let mut guard = self.purge.lock().unwrap();
        let (client, verified) = &mut *guard;
        let mut tx = PgDriveTx::begin(client, verified, self.sc, true)?;
        let res = f(&mut tx.scoped());
        match res {
            Ok(v) => {
                tx.commit()?;
                Ok(v)
            }
            Err(e) => {
                tx.rollback()?;
                Err(e)
            }
        }
    }

    pub fn add_member(&self, id: u128) -> Actor {
        let who = actor(id);
        self.admin(|tx| {
            IdentityFence::put_member(
                tx,
                &self.authority,
                who.actor_id,
                MemberRow {
                    standing: Standing::Member,
                    active: true,
                    expires_at: None,
                },
            )
            .map(|_| ())
        })
        .expect("add member");
        who
    }

    pub fn add_group(&self, id: u128, members: &[&Actor]) -> GroupId {
        let group = GroupId(Uuid::from_u128(id));
        self.admin(|tx| {
            IdentityFence::put_group(tx, group)?;
            for m in members {
                IdentityFence::put_group_member(tx, group, m.actor_id)?;
            }
            Ok(())
        })
        .expect("add group");
        group
    }

    pub fn grant(&self, item: ItemId, subject: AclSubject, role: ShareRole, signer: bool) {
        self.app(|tx| {
            self.perms
                .put(
                    tx,
                    &self.owner,
                    self.op(),
                    item,
                    subject,
                    PutPermissionRequest { role, signer },
                )
                .map(|_| ())
        })
        .expect("grant acl");
    }

    pub fn folder(&self, parent: ItemId, name: &str) -> ItemId {
        self.folder_with_vault(parent, name, false)
    }

    pub fn folder_with_vault(&self, parent: ItemId, name: &str, vault: bool) -> ItemId {
        let id = ItemId(self.fresh());
        self.app(|tx| {
            self.tree
                .create_item(
                    tx,
                    CreateItem {
                        actor_id: self.owner.actor_id,
                        op_id: self.op(),
                        item_id: id,
                        parent_id: parent,
                        kind: ItemKind::Folder,
                        name: String::from(name),
                        vault,
                    },
                )
                .map(|_| ())
        })
        .expect("create folder");
        id
    }

    /// Create a file, commit one version with the supplied projection & metadata payloads,
    /// and optionally index it immediately.
    #[allow(clippy::too_many_arguments)]
    pub fn create_doc(
        &self,
        parent: ItemId,
        kind: ItemKind,
        title: &str,
        body_blocks: Vec<ExtractableBlock>,
        extra_meta: Option<serde_json::Value>,
        vault: bool,
        publish_index: bool,
    ) -> (ItemId, VersionId, Revision) {
        let item_id = ItemId(self.fresh());
        self.app(|tx| {
            self.tree
                .create_item(
                    tx,
                    CreateItem {
                        actor_id: self.owner.actor_id,
                        op_id: self.op(),
                        item_id,
                        parent_id: parent,
                        kind,
                        name: String::from(title),
                        vault,
                    },
                )
                .map(|_| ())
        })
        .expect("create doc item");
        let (ver, rev) = self.commit_version(
            item_id,
            kind,
            title,
            None,
            body_blocks,
            extra_meta,
            vault,
            publish_index,
        );
        (item_id, ver, rev)
    }

    /// A live Standard file whose original is `original`, as a person would upload it.
    pub fn create_file(
        &self,
        parent: ItemId,
        kind: ItemKind,
        title: &str,
        body_blocks: Vec<ExtractableBlock>,
        extra_meta: Option<serde_json::Value>,
        original: Vec<u8>,
    ) -> (ItemId, VersionId, Revision) {
        let item_id = ItemId(self.fresh());
        self.app(|tx| {
            self.tree.create_item(
                tx,
                CreateItem {
                    actor_id: self.owner.actor_id,
                    op_id: self.op(),
                    item_id,
                    parent_id: parent,
                    kind,
                    name: String::from(title),
                    vault: false,
                },
            )
        })
        .expect("create file");
        let (version, revision) = self.commit_original(
            item_id,
            kind,
            title,
            None,
            body_blocks,
            extra_meta,
            false,
            false,
            Some(original),
        );
        (item_id, version, revision)
    }

    /// One call of `instantiate`, as a request handler would make it.
    pub fn clone_step(
        &self,
        cmd: &CloneEdition,
    ) -> Result<TemplateProgress<InstantiateTemplateResponse>, DriveError> {
        self.gallery(|gallery, client, verified| {
            gallery.instantiate(client, verified, self.sc, cmd)
        })
    }

    /// Instantiate to the end, with a scanner that finds nothing.
    pub fn clone_template(
        &self,
        cmd: &CloneEdition,
    ) -> Result<InstantiateTemplateResponse, DriveError> {
        match self.clone_step(cmd)? {
            TemplateProgress::Ready(response) => Ok(response),
            TemplateProgress::Pending { upload, .. } => {
                let scanned = self.scan(upload, ScanResult::Clean);
                assert!(
                    matches!(scanned, JobResult::Published { .. }),
                    "{scanned:?}"
                );
                match self.clone_step(cmd)? {
                    TemplateProgress::Ready(response) => Ok(response),
                    pending => panic!("scanned, and still {pending:?}"),
                }
            }
        }
    }

    /// One call of `seed_curated`.
    pub fn seed_step(
        &self,
        folder: ItemId,
        locale: TemplateLocale,
    ) -> Result<Vec<TemplateProgress<TemplateEditionSummary>>, DriveError> {
        self.gallery(|gallery, client, verified| {
            gallery.seed_curated(client, verified, self.sc, &self.owner, folder, locale)
        })
    }

    fn gallery<T>(&self, f: impl FnOnce(&PgTemplates<'_>, &mut Client, &VerifiedLogin) -> T) -> T {
        let scanner = Verdict(self.sc.region, ScanResult::Clean);
        let sandbox = intake::CleanSandbox(self.sc.region);
        let intake = PgIntake {
            blobs: &self.blobs,
            scanner: &scanner,
            sandbox: &sandbox,
            rng: &OsRandom,
        };
        let gallery = PgTemplates {
            templates: &self.templates,
            intake: &intake,
        };
        let mut guard = self.app.lock().unwrap();
        let (client, verified) = &mut *guard;
        f(&gallery, client, verified)
    }

    /// Run the scanner worker's job for `upload`, on the scanner's own login.
    pub fn scan(&self, upload: UploadId, finds: ScanResult) -> JobResult {
        let scanner = Verdict(self.sc.region, finds);
        let sandbox = intake::CleanSandbox(self.sc.region);
        let intake = PgIntake {
            blobs: &self.blobs,
            scanner: &scanner,
            sandbox: &sandbox,
            rng: &OsRandom,
        };
        let mut guard = self.app.lock().unwrap();
        let (client, verified) = &mut *guard;
        let (mut worker, login) = intake::connect_scanner(client);
        intake
            .run_one(client, verified, &mut worker, &login, self.sc, upload)
            .expect("scanner job")
    }

    #[allow(clippy::too_many_arguments)]
    pub fn commit_version(
        &self,
        item_id: ItemId,
        kind: ItemKind,
        title: &str,
        expected_head: Option<VersionId>,
        body_blocks: Vec<ExtractableBlock>,
        extra_meta: Option<serde_json::Value>,
        vault: bool,
        publish_index: bool,
    ) -> (VersionId, Revision) {
        self.commit_original(
            item_id,
            kind,
            title,
            expected_head,
            body_blocks,
            extra_meta,
            vault,
            publish_index,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn commit_original(
        &self,
        item_id: ItemId,
        kind: ItemKind,
        title: &str,
        expected_head: Option<VersionId>,
        body_blocks: Vec<ExtractableBlock>,
        extra_meta: Option<serde_json::Value>,
        vault: bool,
        publish_index: bool,
        original_bytes: Option<Vec<u8>>,
    ) -> (VersionId, Revision) {
        let op_id = self.op();
        let version_id = VersionId(self.fresh());
        let projection = ProjectionDocument::new(kind, body_blocks);
        let proj_bytes = projection.to_json_bytes();
        let meta_bytes = extra_meta
            .unwrap_or_else(|| serde_json::json!({ "doc_id": item_id.0.to_string() }))
            .to_string()
            .into_bytes();
        let original_bytes = original_bytes.unwrap_or_else(|| proj_bytes.clone());
        let total = (original_bytes.len() + proj_bytes.len() + meta_bytes.len() * 2) as u64;

        let lease_resp = self
            .app(|tx| {
                self.quota.reserve_upload(
                    tx,
                    ReserveUpload {
                        actor_id: self.owner.actor_id,
                        op_id,
                        item_id,
                        max_bytes: total.max(16),
                        lease_ttl_secs: None,
                    },
                )
            })
            .expect("reserve upload");
        let lease = UploadLease {
            op_id,
            actor_id: self.owner.actor_id,
            item_id,
            reserved_bytes: total.max(16),
            expires_at: lease_resp.expires_at,
            vault,
        };
        let original = self
            .blobs
            .stage_sync(
                &lease,
                BlobPurpose::Original,
                ByteStream::from_bytes(original_bytes.clone()),
            )
            .expect("stage original");
        if !vault {
            // A Standard original leaves quarantine before Drive may commit it.
            let mut guard = self.app.lock().unwrap();
            let (client, verified) = &mut *guard;
            intake::clear_staged(
                &self.blobs,
                client,
                verified,
                self.sc,
                &lease,
                &original_bytes,
                &original,
            );
        }
        let snapshot = self
            .blobs
            .stage_sync(
                &lease,
                BlobPurpose::Snapshot,
                ByteStream::from_bytes(meta_bytes.clone()),
            )
            .expect("stage snapshot");
        let manifest = self
            .blobs
            .stage_sync(
                &lease,
                BlobPurpose::Manifest,
                ByteStream::from_bytes(meta_bytes),
            )
            .expect("stage manifest");
        let proj_staged = self
            .blobs
            .stage_sync(
                &lease,
                BlobPurpose::Projection,
                ByteStream::from_bytes(proj_bytes),
            )
            .expect("stage projection");

        let commit = self
            .app(|tx| {
                self.blobs.finalize_version(
                    tx,
                    VersionParts {
                        op_id,
                        actor_id: self.owner.actor_id,
                        item_id,
                        version_id,
                        expected_head,
                        kind: VersionKind::Named,
                        restored_from: None,
                        frontier: vec![1, 2, 3, 4],
                        original,
                        snapshot,
                        manifest,
                        projection: proj_staged,
                    },
                )
            })
            .expect("finalize version");

        if publish_index && !vault {
            let content_rev = self.content_revision(item_id);
            let frozen = FrozenVersion {
                item_id,
                version_id,
                source_revision: content_rev,
                kind,
                title: String::from(title),
                projection,
            };
            self.app(|tx| self.indexer.publish(tx, self.op(), &frozen))
                .expect("publish index");
        }
        (commit.version_id, commit.revision)
    }

    pub fn simple_block(kind: ItemKind, text: &str) -> ExtractableBlock {
        let locator = match kind {
            ItemKind::Nosos => SearchLocator::Nosos {
                block_id: String::from("b1"),
            },
            ItemKind::Jadawel => SearchLocator::Jadawel {
                sheet_id: String::from("s1"),
                cell: String::from("A1"),
            },
            ItemKind::Shara2e7 => SearchLocator::Shara2e7 {
                slide_id: String::from("slide-1"),
                shape_id: String::from("body-1"),
            },
            ItemKind::Rosoom => SearchLocator::Rosoom {
                node_id: String::from("n1"),
            },
            ItemKind::Wathaeq => SearchLocator::Wathaeq { page: 0 },
            ItemKind::File | ItemKind::Folder => SearchLocator::File { section: 0 },
        };
        ExtractableBlock {
            locator,
            text: String::from(text),
            visibility: BlockVisibility::Visible,
        }
    }
}
