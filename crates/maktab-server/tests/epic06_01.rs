//! S06-01 PostgreSQL integration, RLS isolation, closure property, concurrency barrier,
//! 30-day Trash/hold, workspace-HMAC dedup and blob GC tests.
//!
//! Runs against a real PostgreSQL instance specified by `DATABASE_URL`. When
//! `MAKTAB_REQUIRE_POSTGRES=1` (set in Linux CI), missing `DATABASE_URL` fails the test.

#![cfg(not(target_arch = "wasm32"))]

#[path = "support/drive_keys.rs"]
mod drive_keys;
#[path = "support/intake.rs"]
mod intake;

use drive_keys::TestWorkspaceKeys;
use maktab_crypto::blob::WorkspaceBlobKeys;
use maktab_crypto::{OsRandom, SecretBytes, SecureRandom};
use maktab_protocol::auth::UnixTime;
use maktab_protocol::drive::{
    BlobPurpose, BlobState, DriveErrorCode, DriveScope, HoldResult, ItemId, ItemKind, Revision,
    VersionId, VersionKind, TRASH_RETENTION_SECS,
};
use maktab_protocol::{ActorId, HomeRegion, OperationId, TenantId, WorkspaceId};
use maktab_server::clock::{Clock, ManualClock};
use maktab_server::drive::blobs::{
    BlobStore, ByteStream, DriveBlobService, UploadLease, VersionParts, ORPHAN_GRACE_SKEW_SECS,
};
use maktab_server::drive::pg::{
    apply_all_migrations, apply_drive_migration, verify_runtime_login_role, PgDriveTx,
    VerifiedLogin,
};
use maktab_server::drive::quota::{DriveQuotaService, ExtendReservation, ReserveUpload};
use maktab_server::drive::trash::{DriveTrashService, RestoreItem};
use maktab_server::drive::tree::{
    BootstrapWorkspace, CreateItem, DriveTree, DriveTreeService, MoveItem, RenameItem, Trash,
};
use maktab_server::drive::{
    DriveDbRole, GrantLevel, InMemoryObjectStorage, InMemoryRetentionHolds, TestAuthorizer,
};
use postgres::{Client, NoTls};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Barrier, Mutex, OnceLock, RwLock, RwLockReadGuard};
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

fn now_unix() -> UnixTime {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock after unix epoch")
        .as_secs();
    UnixTime(secs)
}

fn role_gate() -> &'static RwLock<()> {
    static GATE: OnceLock<RwLock<()>> = OnceLock::new();
    GATE.get_or_init(|| RwLock::new(()))
}

fn base_database_url() -> Option<String> {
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

/// Replace the database name segment in a `postgres://user:pass@host:port/dbname` URL.
fn with_db_name(base_url: &str, db_name: &str) -> String {
    let (prefix, _) = base_url
        .rsplit_once('/')
        .expect("DATABASE_URL must contain /dbname");
    format!("{prefix}/{db_name}")
}

/// Build a connection URL using a non-superuser login role against `db_name`.
fn role_url(base_url: &str, role: &str, password: &str, db_name: &str) -> String {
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
    format!("postgres://{role}:{password}@{host_port}/{db_name}")
}

const TEST_APP_LOGIN: &str = "maktab_test_app_login";
const TEST_PURGE_LOGIN: &str = "maktab_test_purge_login";
const TEST_ADMIN_LOGIN: &str = "maktab_test_admin_login";

fn test_role_pass() -> &'static str {
    static PASS: OnceLock<String> = OnceLock::new();
    PASS.get_or_init(|| {
        let bytes = OsRandom.generate(24).expect("random test role password");
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    })
}

fn ensure_cluster_roles(base_url: &str) {
    static INIT: OnceLock<()> = OnceLock::new();
    INIT.get_or_init(|| {
        let pass = test_role_pass();
        let mut admin = Client::connect(base_url, NoTls).expect("connect admin postgres");
        admin
            .batch_execute(&format!(
                "DO $$ BEGIN \
                    BEGIN CREATE ROLE maktab_drive_app NOLOGIN NOSUPERUSER NOBYPASSRLS; \
                    EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; END; \
                    BEGIN CREATE ROLE maktab_drive_purge NOLOGIN NOSUPERUSER NOBYPASSRLS; \
                    EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; END; \
                    BEGIN CREATE ROLE maktab_drive_admin NOLOGIN NOSUPERUSER NOBYPASSRLS; \
                    EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; END; \
                    BEGIN CREATE ROLE {TEST_APP_LOGIN} LOGIN NOINHERIT PASSWORD '{pass}' NOSUPERUSER NOBYPASSRLS; \
                    EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; END; \
                    BEGIN CREATE ROLE {TEST_PURGE_LOGIN} LOGIN NOINHERIT PASSWORD '{pass}' NOSUPERUSER NOBYPASSRLS; \
                    EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; END; \
                    BEGIN CREATE ROLE {TEST_ADMIN_LOGIN} LOGIN NOINHERIT PASSWORD '{pass}' NOSUPERUSER NOBYPASSRLS; \
                    EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; END; \
                 END $$; \
                 ALTER ROLE {TEST_APP_LOGIN} NOINHERIT PASSWORD '{pass}' NOBYPASSRLS; \
                 ALTER ROLE {TEST_PURGE_LOGIN} NOINHERIT PASSWORD '{pass}' NOBYPASSRLS; \
                 ALTER ROLE {TEST_ADMIN_LOGIN} NOINHERIT PASSWORD '{pass}' NOBYPASSRLS; \
                 GRANT maktab_drive_app TO {TEST_APP_LOGIN} WITH INHERIT FALSE, SET TRUE; \
                 GRANT maktab_drive_purge TO {TEST_PURGE_LOGIN} WITH INHERIT FALSE, SET TRUE; \
                 GRANT maktab_drive_admin TO {TEST_ADMIN_LOGIN} WITH INHERIT FALSE, SET TRUE;"
            ))
            .expect("bootstrap cluster test roles");
    });
}

struct TestDb {
    _role_guard: RwLockReadGuard<'static, ()>,
    admin_url: String,
    db_name: String,
    db_url: String,
    app_url: String,
    purge_url: String,
    admin_role_url: String,
}

impl TestDb {
    fn create(suffix: &str) -> Option<Self> {
        // Drive runs on the unified schema: 0601_drive.sql plus 0605_storage.sql.
        Self::create_with(suffix, true)
    }

    fn create_with(suffix: &str, all_migrations: bool) -> Option<Self> {
        let role_guard = role_gate().read().unwrap_or_else(|e| e.into_inner());
        static SETUP_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        let _guard = SETUP_LOCK
            .get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let base_url = base_database_url()?;
        ensure_cluster_roles(&base_url);
        let db_name = format!("maktab_s06_01_{suffix}");
        let mut admin = Client::connect(&base_url, NoTls).expect("connect admin");
        admin
            .batch_execute(&format!("DROP DATABASE IF EXISTS {db_name} WITH (FORCE)"))
            .expect("drop old test db");
        admin
            .batch_execute(&format!("CREATE DATABASE {db_name}"))
            .expect("create test db");
        let db_url = with_db_name(&base_url, &db_name);
        let mut migrator = Client::connect(&db_url, NoTls).expect("connect test db");
        if all_migrations {
            apply_all_migrations(&mut migrator).expect("apply all ordered migrations");
        } else {
            apply_drive_migration(&mut migrator).expect("apply 0601_drive.sql");
        }
        migrator
            .batch_execute(&format!(
                "GRANT CONNECT ON DATABASE {db_name} TO {TEST_APP_LOGIN}, {TEST_PURGE_LOGIN}, {TEST_ADMIN_LOGIN};"
            ))
            .expect("grant connect to non-superuser login roles");
        let pass = test_role_pass();
        let app_url = role_url(&base_url, TEST_APP_LOGIN, pass, &db_name);
        let purge_url = role_url(&base_url, TEST_PURGE_LOGIN, pass, &db_name);
        let admin_role_url = role_url(&base_url, TEST_ADMIN_LOGIN, pass, &db_name);
        Some(Self {
            _role_guard: role_guard,
            admin_url: base_url,
            db_name,
            db_url,
            app_url,
            purge_url,
            admin_role_url,
        })
    }

    fn connect_admin(&self) -> Client {
        Client::connect(&self.db_url, NoTls).expect("connect test db admin")
    }

    fn connect_app(&self) -> (Client, VerifiedLogin) {
        let mut c =
            Client::connect(&self.app_url, NoTls).expect("connect test db as non-superuser app");
        let v = verify_runtime_login_role(&mut c, DriveDbRole::App).expect("verify app login");
        (c, v)
    }

    fn connect_purge(&self) -> (Client, VerifiedLogin) {
        let mut c = Client::connect(&self.purge_url, NoTls)
            .expect("connect test db as non-superuser purge");
        let v = verify_runtime_login_role(&mut c, DriveDbRole::Purge).expect("verify purge login");
        (c, v)
    }

    fn connect_admin_role(&self) -> (Client, VerifiedLogin) {
        let mut c = Client::connect(&self.admin_role_url, NoTls)
            .expect("connect test db as non-superuser admin role");
        let v = verify_runtime_login_role(&mut c, DriveDbRole::Admin).expect("verify admin login");
        (c, v)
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

fn scope(tenant: u128, ws: u128, region: HomeRegion) -> DriveScope {
    DriveScope {
        tenant_id: TenantId(Uuid::from_u128(tenant)),
        workspace_id: WorkspaceId(Uuid::from_u128(ws)),
        region,
    }
}

fn new_blob_service(
    db: &TestDb,
    scope: DriveScope,
    auth: Arc<TestAuthorizer>,
    holds: Arc<InMemoryRetentionHolds>,
    storage: Arc<InMemoryObjectStorage>,
    clock: Arc<ManualClock>,
    root_secret: &SecretBytes,
) -> DriveBlobService {
    let keys = WorkspaceBlobKeys::derive_from_regional_root(
        scope.region,
        scope.tenant_id,
        scope.workspace_id,
        root_secret,
    )
    .unwrap();
    // Real key rows and the real key broker: the first generation of a workspace is
    // installed through the admin role when that workspace first seals a blob.
    let workspace_keys = Arc::new(TestWorkspaceKeys::new(
        scope.region,
        db.connect_app(),
        db.connect_admin_role(),
        clock.clone(),
    ));
    DriveBlobService::new(
        auth,
        holds,
        workspace_keys,
        storage,
        clock,
        Arc::new(OsRandom),
        keys,
        64 * 1024 * 1024,
    )
    .with_chunk_size(64)
}

/// Independent closure check: walk `drive_items.parent_id` in Rust and assert exact equality
/// with every `(ancestor_id, descendant_id, depth)` row in `item_ancestors`.
fn assert_closure_matches_parent_walk(
    client: &mut Client,
    verified: &VerifiedLogin,
    sc: DriveScope,
) {
    let mut tx = PgDriveTx::begin(client, verified, sc, true).unwrap();
    let _ = tx.scoped();
    // Query directly using a fresh scoped SQL transaction to compare tables.
    drop(tx);

    let mut raw_tx = client.transaction().unwrap();
    raw_tx
        .batch_execute("SET LOCAL ROLE maktab_drive_app")
        .unwrap();
    raw_tx
        .query_one(
            "SELECT set_config('maktab.tenant_id', $1, true), \
                    set_config('maktab.workspace_id', $2, true), \
                    set_config('maktab.region', $3, true)",
            &[
                &sc.tenant_id.0.to_string(),
                &sc.workspace_id.0.to_string(),
                &sc.region.as_str(),
            ],
        )
        .unwrap();

    let item_rows = raw_tx
        .query("SELECT item_id, parent_id FROM drive_items", &[])
        .unwrap();
    let mut parent_of: BTreeMap<Uuid, Option<Uuid>> = BTreeMap::new();
    for r in &item_rows {
        parent_of.insert(r.get(0), r.get(1));
    }

    let mut expected: BTreeSet<(Uuid, Uuid, i32)> = BTreeSet::new();
    for &node in parent_of.keys() {
        let mut curr = Some(node);
        let mut depth = 0i32;
        let mut seen = BTreeSet::new();
        while let Some(anc) = curr {
            assert!(seen.insert(anc), "cycle detected in parent pointers!");
            expected.insert((anc, node, depth));
            curr = *parent_of.get(&anc).expect("parent must exist in workspace");
            depth += 1;
            assert!(depth <= 129, "depth exceeded 128");
        }
    }

    let anc_rows = raw_tx
        .query(
            "SELECT ancestor_id, descendant_id, depth FROM item_ancestors",
            &[],
        )
        .unwrap();
    let mut actual: BTreeSet<(Uuid, Uuid, i32)> = BTreeSet::new();
    for r in &anc_rows {
        actual.insert((r.get(0), r.get(1), r.get(2)));
    }
    raw_tx.rollback().unwrap();
    assert_eq!(
        actual, expected,
        "item_ancestors closure must exactly match independent parent walk"
    );
}

#[test]
fn migration_rls_roles_scope_isolation_and_fk_invariants() {
    let Some(db) = TestDb::create_with("rls_invariants", true) else {
        return;
    };
    let mut admin = db.connect_admin();

    // 1. Assert RLS is enabled AND forced on all 8 Drive relations, with policies attached.
    let tables = [
        "organizations",
        "workspaces",
        "drive_items",
        "item_ancestors",
        "blobs",
        "uploads",
        "versions",
        "outbox",
    ];
    for table in tables {
        let row = admin
            .query_one(
                "SELECT c.relrowsecurity, c.relforcerowsecurity, \
                        (SELECT COUNT(*) FROM pg_policy p WHERE p.polrelid = c.oid) \
                   FROM pg_class c \
                   JOIN pg_namespace n ON n.oid = c.relnamespace \
                  WHERE n.nspname = 'public' AND c.relname = $1",
                &[&table],
            )
            .unwrap();
        let rls: bool = row.get(0);
        let forced: bool = row.get(1);
        let policy_count: i64 = row.get(2);
        assert!(rls, "RLS must be enabled on {table}");
        assert!(forced, "RLS must be forced on {table}");
        assert!(policy_count >= 1, "RLS policy missing on {table}");
    }

    // 1b. Assert migration-only `drive_rls` helper was dropped and `drive_scope` is inlineable + LEAKPROOF.
    let drive_rls_count: i64 = admin
        .query_one(
            "SELECT COUNT(*) FROM pg_proc p JOIN pg_namespace n ON n.oid = p.pronamespace \
              WHERE n.nspname = 'public' AND p.proname = 'drive_rls'",
            &[],
        )
        .unwrap()
        .get(0);
    assert_eq!(drive_rls_count, 0, "drive_rls helper must be dropped");

    let scope_inlineable: bool = admin
        .query_one(
            "SELECT p.proconfig IS NULL \
               FROM pg_proc p JOIN pg_namespace n ON n.oid = p.pronamespace \
              WHERE n.nspname = 'public' AND p.proname = 'drive_scope'",
            &[],
        )
        .unwrap()
        .get(0);
    assert!(
        scope_inlineable,
        "drive_scope must have no SET clause so PostgreSQL can inline it"
    );

    // 2. Assert roles are NOLOGIN, NOSUPERUSER, NOBYPASSRLS, NOCREATEROLE, NOCREATEDB, NOREPLICATION.
    for role in [
        "maktab_drive_app",
        "maktab_drive_purge",
        "maktab_drive_admin",
    ] {
        let r = admin
            .query_one(
                "SELECT rolsuper, rolbypassrls, rolcanlogin, rolcreaterole, rolcreatedb, rolreplication \
                   FROM pg_roles \
                  WHERE rolname = $1",
                &[&role],
            )
            .unwrap();
        assert!(!r.get::<_, bool>(0), "{role} must be NOSUPERUSER");
        assert!(!r.get::<_, bool>(1), "{role} must be NOBYPASSRLS");
        assert!(!r.get::<_, bool>(2), "{role} must be NOLOGIN");
        assert!(!r.get::<_, bool>(3), "{role} must be NOCREATEROLE");
        assert!(!r.get::<_, bool>(4), "{role} must be NOCREATEDB");
        assert!(!r.get::<_, bool>(5), "{role} must be NOREPLICATION");
    }

    // 3. Assert PUBLIC cannot CREATE on schema public and has no table/helper grants.
    let pub_create: bool = admin
        .query_one(
            "SELECT has_schema_privilege('public', 'public', 'CREATE')",
            &[],
        )
        .unwrap()
        .get(0);
    assert!(!pub_create, "PUBLIC must not have CREATE on public schema");
    let app_ver_upd: bool = admin
        .query_one(
            "SELECT has_table_privilege('maktab_drive_app', 'versions', 'UPDATE')",
            &[],
        )
        .unwrap()
        .get(0);
    let app_ver_del: bool = admin
        .query_one(
            "SELECT has_table_privilege('maktab_drive_app', 'versions', 'DELETE')",
            &[],
        )
        .unwrap()
        .get(0);
    let purge_ver_upd: bool = admin
        .query_one(
            "SELECT has_table_privilege('maktab_drive_purge', 'versions', 'UPDATE')",
            &[],
        )
        .unwrap()
        .get(0);
    let purge_ver_del: bool = admin
        .query_one(
            "SELECT has_table_privilege('maktab_drive_purge', 'versions', 'DELETE')",
            &[],
        )
        .unwrap()
        .get(0);
    assert!(
        !app_ver_upd && !app_ver_del,
        "app role must never UPDATE/DELETE versions"
    );
    assert!(
        !purge_ver_upd && purge_ver_del,
        "purge role may DELETE versions but never UPDATE"
    );

    // 3b. Startup login-role enforcement: runtime logins must be NOINHERIT, non-owner, single role.
    let (mut app, app_v) = db.connect_app();
    let (_purge_conn, _purge_v) = db.connect_purge();
    let (mut admin_role, admin_v) = db.connect_admin_role();
    assert_eq!(
        verify_runtime_login_role(&mut admin, DriveDbRole::App)
            .unwrap_err()
            .code,
        DriveErrorCode::Forbidden,
        "superuser/owner connection must fail runtime login check"
    );
    assert_eq!(
        verify_runtime_login_role(&mut app, DriveDbRole::Purge)
            .unwrap_err()
            .code,
        DriveErrorCode::Forbidden,
        "app login must fail when verified against purge role"
    );

    // 4. Bootstrap two tenants and two sibling workspaces reusing identical item UUIDs!
    //    Workspace provisioning requires maktab_drive_admin; app role is rejected!
    let sc_t1_w1 = scope(1, 100, HomeRegion::MeKsa);
    let sc_t1_w2 = scope(1, 200, HomeRegion::MeKsa);
    let sc_t2_w1 = scope(2, 100, HomeRegion::Eu);
    let owner = ActorId(Uuid::from_u128(500));
    let shared_root_id = ItemId(Uuid::from_u128(1000));
    let shared_file_id = ItemId(Uuid::from_u128(2000));
    let shared_file_2 = ItemId(Uuid::from_u128(2001));

    let auth = Arc::new(TestAuthorizer::new());
    let clock = Arc::new(ManualClock::new(now_unix()));
    let root_secret = SecretBytes::random(&OsRandom, 32).unwrap();

    // App role cannot call bootstrap_workspace or INSERT into workspaces.
    {
        let keys = WorkspaceBlobKeys::derive_from_regional_root(
            sc_t1_w1.region,
            sc_t1_w1.tenant_id,
            sc_t1_w1.workspace_id,
            &root_secret,
        )
        .unwrap();
        let tree = DriveTreeService::new(auth.clone(), clock.clone(), Arc::new(OsRandom), keys);
        let mut tx = PgDriveTx::begin(&mut app, &app_v, sc_t1_w1, false).unwrap();
        assert_eq!(
            tree.bootstrap_workspace(
                &mut tx.scoped(),
                BootstrapWorkspace {
                    root_id: shared_root_id,
                    owner_id: owner,
                    root_name: String::from("Forbidden"),
                    quota_bytes: 999_999_999,
                    vault: false,
                },
            )
            .unwrap_err()
            .code,
            DriveErrorCode::Forbidden
        );
    }

    for sc in [sc_t1_w1, sc_t1_w2, sc_t2_w1] {
        let keys = WorkspaceBlobKeys::derive_from_regional_root(
            sc.region,
            sc.tenant_id,
            sc.workspace_id,
            &root_secret,
        )
        .unwrap();
        let tree = DriveTreeService::new(auth.clone(), clock.clone(), Arc::new(OsRandom), keys);
        let mut atx = PgDriveTx::begin(&mut admin_role, &admin_v, sc, false).unwrap();
        tree.bootstrap_workspace(
            &mut atx.scoped(),
            BootstrapWorkspace {
                root_id: shared_root_id,
                owner_id: owner,
                root_name: String::from("مساحة العمل"),
                quota_bytes: 10_000,
                vault: false,
            },
        )
        .unwrap();
        atx.commit().unwrap();

        let mut tx = PgDriveTx::begin(&mut app, &app_v, sc, true).unwrap();
        tree.create_item(
            &mut tx.scoped(),
            CreateItem {
                actor_id: owner,
                op_id: OperationId(Uuid::from_u128(10)),
                item_id: shared_file_id,
                parent_id: shared_root_id,
                kind: ItemKind::Nosos,
                name: String::from("عقد.docx"),
                vault: false,
            },
        )
        .unwrap();
        tree.create_item(
            &mut tx.scoped(),
            CreateItem {
                actor_id: owner,
                op_id: OperationId(Uuid::from_u128(11)),
                item_id: shared_file_2,
                parent_id: shared_root_id,
                kind: ItemKind::Nosos,
                name: String::from("عقد-٢.docx"),
                vault: false,
            },
        )
        .unwrap();
        tx.commit().unwrap();
    }

    // 4b. Shadow-schema search_path hijack defense (P2 #1): even if a pooled login sets
    //     search_path to a rogue schema containing a fake `drive_items`, PgDriveTx::begin
    //     locks search_path = 'pg_catalog, public' and resolves real `public.drive_items`.
    {
        admin
            .batch_execute(
                "CREATE SCHEMA shadow_hijack; \
                 CREATE TABLE shadow_hijack.drive_items (item_id uuid, parent_id uuid); \
                 GRANT USAGE ON SCHEMA shadow_hijack TO maktab_drive_app; \
                 GRANT SELECT ON shadow_hijack.drive_items TO maktab_drive_app;",
            )
            .unwrap();
        app.batch_execute("SET search_path = shadow_hijack, public;")
            .unwrap();
        let keys = WorkspaceBlobKeys::derive_from_regional_root(
            sc_t1_w1.region,
            sc_t1_w1.tenant_id,
            sc_t1_w1.workspace_id,
            &root_secret,
        )
        .unwrap();
        let tree = DriveTreeService::new(auth.clone(), clock.clone(), Arc::new(OsRandom), keys);
        let mut tx = PgDriveTx::begin(&mut app, &app_v, sc_t1_w1, true).unwrap();
        let listed = tree
            .list_children(&mut tx.scoped(), owner, shared_root_id, None, 10)
            .unwrap();
        assert_eq!(
            listed.items.len(),
            2,
            "PgDriveTx::begin must lock search_path to pg_catalog, public and ignore shadow schema"
        );
        tx.commit().unwrap();
        app.batch_execute("RESET search_path;").unwrap();
    }

    // 5. NOINHERIT runtime login holds zero privileges without SET LOCAL ROLE, and unscoped
    //    SET LOCAL ROLE on the SAME pooled connection returns 0 rows (no stale GUC scope!).
    assert!(
        app.query_one("SELECT COUNT(*) FROM drive_items", &[])
            .is_err(),
        "NOINHERIT login role must have zero direct table privileges outside SET LOCAL ROLE"
    );
    {
        let mut raw = app.transaction().unwrap();
        raw.batch_execute("SET LOCAL ROLE maktab_drive_app")
            .unwrap();
        let unscoped_count: i64 = raw
            .query_one("SELECT COUNT(*) FROM drive_items", &[])
            .unwrap()
            .get(0);
        assert_eq!(
            unscoped_count, 0,
            "pooled connection must not retain stale maktab.* scope"
        );
        raw.rollback().unwrap();
    }

    // 6. Wrong region on sc_t1_w1 (MeKsa workspace opened with Eu region) is rejected!
    let wrong_region_scope = scope(1, 100, HomeRegion::Eu);
    assert_eq!(
        PgDriveTx::begin(&mut app, &app_v, wrong_region_scope, true)
            .err()
            .map(|e| e.code),
        Some(DriveErrorCode::NotFound)
    );

    // 7. Out-of-scope write (trying to insert sibling workspace row under sc_t1_w1) is denied by RLS!
    {
        let mut raw = app.transaction().unwrap();
        raw.batch_execute("SET LOCAL ROLE maktab_drive_app")
            .unwrap();
        raw.query_one(
            "SELECT set_config('maktab.tenant_id', $1, true), \
                    set_config('maktab.workspace_id', $2, true), \
                    set_config('maktab.region', $3, true)",
            &[
                &sc_t1_w1.tenant_id.0.to_string(),
                &sc_t1_w1.workspace_id.0.to_string(),
                &sc_t1_w1.region.as_str(),
            ],
        )
        .unwrap();
        // Attempt cross-workspace insert -> RLS WITH CHECK violation.
        assert!(raw
            .execute(
                "INSERT INTO drive_items (tenant_id, workspace_id, item_id, parent_id, kind, name, owner_id, encryption_mode) \
                 VALUES ($1, $2, $3, $4, 'file', 'escape.txt', $5, 'standard')",
                &[
                    &sc_t1_w2.tenant_id.0,
                    &sc_t1_w2.workspace_id.0,
                    &Uuid::from_u128(9999),
                    &shared_root_id.0,
                    &owner.0,
                ],
            )
            .is_err());
        raw.rollback().unwrap();
    }

    // 8. Blocked home_region change (`fixed_home` trigger) & blocked vault change & root move/trash/delete!
    {
        let mut raw = app.transaction().unwrap();
        raw.batch_execute("SET LOCAL ROLE maktab_drive_app")
            .unwrap();
        raw.query_one(
            "SELECT set_config('maktab.tenant_id', $1, true), \
                    set_config('maktab.workspace_id', $2, true), \
                    set_config('maktab.region', $3, true)",
            &[
                &sc_t1_w1.tenant_id.0.to_string(),
                &sc_t1_w1.workspace_id.0.to_string(),
                &sc_t1_w1.region.as_str(),
            ],
        )
        .unwrap();
        assert!(raw
            .execute(
                "UPDATE workspaces SET home_region = 'eu' WHERE tenant_id = $1 AND workspace_id = $2",
                &[&sc_t1_w1.tenant_id.0, &sc_t1_w1.workspace_id.0],
            )
            .is_err());
        raw.rollback().unwrap();
    }

    // Blocked vault flip on drive_items.
    {
        let mut raw = app.transaction().unwrap();
        raw.batch_execute("SET LOCAL ROLE maktab_drive_app")
            .unwrap();
        raw.query_one(
            "SELECT set_config('maktab.tenant_id', $1, true), \
                    set_config('maktab.workspace_id', $2, true), \
                    set_config('maktab.region', $3, true)",
            &[
                &sc_t1_w1.tenant_id.0.to_string(),
                &sc_t1_w1.workspace_id.0.to_string(),
                &sc_t1_w1.region.as_str(),
            ],
        )
        .unwrap();
        assert!(raw
            .execute(
                "UPDATE drive_items SET vault = true WHERE item_id = $1",
                &[&shared_file_id.0],
            )
            .is_err());
        raw.rollback().unwrap();
    }

    // 8b. Column-grant & trigger negative tests under maktab_drive_app:
    //     cannot insert workspaces, raise quota_bytes, alter legal_hold, mutate outbox payload,
    //     insert already-trashed items, back-date trashed_at, or modify trashed_at while trashed.
    let app_denied_sqls: &[(&str, &str)] = &[
        (
            "app must not INSERT workspaces",
            "INSERT INTO workspaces (tenant_id, workspace_id, home_region, quota_bytes) \
             VALUES ('00000000-0000-0000-0000-000000000001', '00000000-0000-0000-0000-000000009999', 'me-ksa', 999999999)",
        ),
        (
            "app must not raise quota_bytes",
            "UPDATE workspaces SET quota_bytes = 999999999",
        ),
        (
            "app must not modify legal_hold",
            "UPDATE drive_items SET legal_hold = true",
        ),
        (
            "app must not mutate outbox payload_cipher",
            "UPDATE outbox SET payload_cipher = E'\\\\x00'",
        ),
    ];
    for (desc, sql) in app_denied_sqls {
        let mut raw = app.transaction().unwrap();
        raw.batch_execute("SET LOCAL ROLE maktab_drive_app")
            .unwrap();
        raw.query_one(
            "SELECT set_config('maktab.tenant_id', $1, true), \
                    set_config('maktab.workspace_id', $2, true), \
                    set_config('maktab.region', $3, true)",
            &[
                &sc_t1_w1.tenant_id.0.to_string(),
                &sc_t1_w1.workspace_id.0.to_string(),
                &sc_t1_w1.region.as_str(),
            ],
        )
        .unwrap();
        assert!(raw.execute(*sql, &[]).is_err(), "{desc}");
        raw.rollback().unwrap();
    }

    // 8c. P3 #4 trashed_at trigger tests (rolled back so items remain live):
    //   (a) INSERT already-trashed item -> rejected by validate_drive_item_parent trigger.
    //   (b) UPDATE live->trashed with back-dated consistent (trashed_at, purge_after) -> trigger
    //       ignores client timestamps and stamps server statement_timestamp() + 720h.
    //   (c) UPDATE trashed->trashed with consistent shifted (trashed_at, purge_after) -> rejected
    //       by freeze_drive_item trigger (not CHECK constraint).
    {
        let mut raw = app.transaction().unwrap();
        raw.batch_execute("SET LOCAL ROLE maktab_drive_app")
            .unwrap();
        raw.query_one(
            "SELECT set_config('maktab.tenant_id', $1, true), \
                    set_config('maktab.workspace_id', $2, true), \
                    set_config('maktab.region', $3, true)",
            &[
                &sc_t1_w1.tenant_id.0.to_string(),
                &sc_t1_w1.workspace_id.0.to_string(),
                &sc_t1_w1.region.as_str(),
            ],
        )
        .unwrap();
        let insert_err = raw
            .execute(
                "INSERT INTO drive_items \
                    (tenant_id, workspace_id, item_id, parent_id, kind, name, owner_id, trashed_at, purge_after, encryption_mode) \
                 VALUES ($1, $2, $3, $4, 'file', 'pre-trashed.txt', $5, now(), now() + interval '720 hours', 'standard')",
                &[
                    &sc_t1_w1.tenant_id.0,
                    &sc_t1_w1.workspace_id.0,
                    &Uuid::from_u128(9988),
                    &shared_root_id.0,
                    &owner.0,
                ],
            )
            .unwrap_err();
        assert!(
            insert_err
                .as_db_error()
                .map(|e| e.message().contains("cannot start trashed"))
                .unwrap_or(false),
            "expected trigger rejection on pre-trashed INSERT, got: {insert_err}"
        );
        raw.rollback().unwrap();

        let mut raw = app.transaction().unwrap();
        raw.batch_execute("SET LOCAL ROLE maktab_drive_app")
            .unwrap();
        raw.query_one(
            "SELECT set_config('maktab.tenant_id', $1, true), \
                    set_config('maktab.workspace_id', $2, true), \
                    set_config('maktab.region', $3, true)",
            &[
                &sc_t1_w1.tenant_id.0.to_string(),
                &sc_t1_w1.workspace_id.0.to_string(),
                &sc_t1_w1.region.as_str(),
            ],
        )
        .unwrap();
        let stamped = raw
            .query_one(
                "UPDATE drive_items \
                    SET trashed_at = now() - interval '721 hours', \
                        purge_after = now() - interval '1 hour' \
                  WHERE item_id = $1 \
                 RETURNING abs(EXTRACT(EPOCH FROM (trashed_at - statement_timestamp())))::float8, \
                           EXTRACT(EPOCH FROM (purge_after - trashed_at))::bigint",
                &[&shared_file_id.0],
            )
            .unwrap();
        let skew: f64 = stamped.get(0);
        let span_secs: i64 = stamped.get(1);
        assert!(
            skew < 5.0,
            "trigger must overwrite back-dated trashed_at with server statement_timestamp() (skew={skew})"
        );
        assert_eq!(span_secs, 720 * 3600);

        // Now modify trashed_at while already trashed (with consistent purge_after = trashed_at + 720h)
        // so CHECK passes and freeze_drive_item trigger MUST reject!
        let modify_err = raw
            .execute(
                "UPDATE drive_items \
                    SET trashed_at = trashed_at - interval '10 hours', \
                        purge_after = purge_after - interval '10 hours' \
                  WHERE item_id = $1",
                &[&shared_file_id.0],
            )
            .unwrap_err();
        assert!(
            modify_err
                .as_db_error()
                .map(|e| e.message().contains("cannot be modified while trashed"))
                .unwrap_or(false),
            "expected freeze_drive_item trigger rejection when modifying trashed_at, got: {modify_err}"
        );
        raw.rollback().unwrap();
    }

    // Blocked root move, root trash, missing parent and non-folder parent!
    let keys = WorkspaceBlobKeys::derive_from_regional_root(
        sc_t1_w1.region,
        sc_t1_w1.tenant_id,
        sc_t1_w1.workspace_id,
        &root_secret,
    )
    .unwrap();
    let tree = DriveTreeService::new(auth.clone(), clock.clone(), Arc::new(OsRandom), keys);
    {
        let mut tx = PgDriveTx::begin(&mut app, &app_v, sc_t1_w1, true).unwrap();
        let sub_folder = ItemId(Uuid::from_u128(3000));
        tree.create_item(
            &mut tx.scoped(),
            CreateItem {
                actor_id: owner,
                op_id: OperationId(Uuid::from_u128(12)),
                item_id: sub_folder,
                parent_id: shared_root_id,
                kind: ItemKind::Folder,
                name: String::from("مجلد"),
                vault: false,
            },
        )
        .unwrap();
        // Root move rejected.
        assert_eq!(
            tree.move_item(
                &mut tx.scoped(),
                MoveItem {
                    actor_id: owner,
                    op_id: OperationId(Uuid::from_u128(13)),
                    item_id: shared_root_id,
                    destination_id: sub_folder,
                    expected_revision: Revision(1),
                }
            )
            .unwrap_err()
            .code,
            DriveErrorCode::InvalidInput
        );
        // Root trash rejected.
        assert_eq!(
            tree.trash(
                &mut tx.scoped(),
                Trash {
                    actor_id: owner,
                    op_id: OperationId(Uuid::from_u128(14)),
                    item_id: shared_root_id,
                }
            )
            .unwrap_err()
            .code,
            DriveErrorCode::InvalidInput
        );
        // Create under missing folder rejected.
        assert_eq!(
            tree.create_item(
                &mut tx.scoped(),
                CreateItem {
                    actor_id: owner,
                    op_id: OperationId(Uuid::from_u128(15)),
                    item_id: ItemId(Uuid::from_u128(3001)),
                    parent_id: ItemId(Uuid::from_u128(999999)),
                    kind: ItemKind::File,
                    name: String::from("orphan.txt"),
                    vault: false,
                }
            )
            .unwrap_err()
            .code,
            DriveErrorCode::NotFound
        );
        // Create under non-folder (file) rejected.
        assert_eq!(
            tree.create_item(
                &mut tx.scoped(),
                CreateItem {
                    actor_id: owner,
                    op_id: OperationId(Uuid::from_u128(16)),
                    item_id: ItemId(Uuid::from_u128(3002)),
                    parent_id: shared_file_id,
                    kind: ItemKind::File,
                    name: String::from("child-of-file.txt"),
                    vault: false,
                }
            )
            .unwrap_err()
            .code,
            DriveErrorCode::InvalidInput
        );
        tx.commit().unwrap();
    }

    // 9. Cross-item head_id and cross-item restored_from FKs must fail!
    let storage = Arc::new(InMemoryObjectStorage::new());
    let holds = Arc::new(InMemoryRetentionHolds::new());
    let quota_svc = DriveQuotaService::new(
        auth.clone(),
        clock.clone(),
        WorkspaceBlobKeys::derive_from_regional_root(
            sc_t1_w1.region,
            sc_t1_w1.tenant_id,
            sc_t1_w1.workspace_id,
            &root_secret,
        )
        .unwrap(),
        64 * 1024 * 1024,
    );
    let blob_svc = new_blob_service(
        &db,
        sc_t1_w1,
        auth.clone(),
        holds.clone(),
        storage.clone(),
        clock.clone(),
        &root_secret,
    );

    let op1 = OperationId(Uuid::from_u128(701));
    let ver_on_file1 = VersionId(Uuid::from_u128(801));
    {
        let mut tx = PgDriveTx::begin(&mut app, &app_v, sc_t1_w1, true).unwrap();
        let res = quota_svc
            .reserve_upload(
                &mut tx.scoped(),
                ReserveUpload {
                    actor_id: owner,
                    op_id: op1,
                    item_id: shared_file_id,
                    max_bytes: 512,
                    lease_ttl_secs: Some(600),
                },
            )
            .unwrap();
        tx.commit().unwrap();

        let lease = UploadLease {
            op_id: op1,
            actor_id: owner,
            item_id: shared_file_id,
            reserved_bytes: 512,
            expires_at: res.expires_at,
            vault: false,
        };
        let parts = VersionParts {
            op_id: op1,
            actor_id: owner,
            item_id: shared_file_id,
            version_id: ver_on_file1,
            expected_head: None,
            kind: VersionKind::Import,
            restored_from: None,
            frontier: vec![1, 2],
            original: intake::clear_original(
                &blob_svc, &mut app, &app_v, sc_t1_w1, &lease, b"orig",
            ),
            snapshot: blob_svc
                .stage_sync(
                    &lease,
                    BlobPurpose::Snapshot,
                    ByteStream::from_bytes(b"snap"),
                )
                .unwrap(),
            manifest: blob_svc
                .stage_sync(
                    &lease,
                    BlobPurpose::Manifest,
                    ByteStream::from_bytes(b"mani"),
                )
                .unwrap(),
            projection: blob_svc
                .stage_sync(
                    &lease,
                    BlobPurpose::Projection,
                    ByteStream::from_bytes(b"proj"),
                )
                .unwrap(),
        };
        let mut tx = PgDriveTx::begin(&mut app, &app_v, sc_t1_w1, true).unwrap();
        blob_svc.finalize(&mut tx.scoped(), parts).unwrap();
        tx.commit().unwrap();
    }

    // Cross-item head_id on shared_file_2 referencing ver_on_file1 must fail at commit!
    {
        let mut raw = app.transaction().unwrap();
        raw.batch_execute("SET LOCAL ROLE maktab_drive_app")
            .unwrap();
        raw.query_one(
            "SELECT set_config('maktab.tenant_id', $1, true), \
                    set_config('maktab.workspace_id', $2, true), \
                    set_config('maktab.region', $3, true)",
            &[
                &sc_t1_w1.tenant_id.0.to_string(),
                &sc_t1_w1.workspace_id.0.to_string(),
                &sc_t1_w1.region.as_str(),
            ],
        )
        .unwrap();
        raw.execute(
            "UPDATE drive_items SET head_id = $1 WHERE item_id = $2",
            &[&ver_on_file1.0, &shared_file_2.0],
        )
        .unwrap();
        assert!(
            raw.commit().is_err(),
            "cross-item own_head FK must fail commit"
        );
    }

    // Cross-item restored_from on shared_file_2 referencing ver_on_file1 must fail!
    {
        let op2 = OperationId(Uuid::from_u128(702));
        let mut tx = PgDriveTx::begin(&mut app, &app_v, sc_t1_w1, true).unwrap();
        let res = quota_svc
            .reserve_upload(
                &mut tx.scoped(),
                ReserveUpload {
                    actor_id: owner,
                    op_id: op2,
                    item_id: shared_file_2,
                    max_bytes: 512,
                    lease_ttl_secs: Some(600),
                },
            )
            .unwrap();
        tx.commit().unwrap();
        let lease = UploadLease {
            op_id: op2,
            actor_id: owner,
            item_id: shared_file_2,
            reserved_bytes: 512,
            expires_at: res.expires_at,
            vault: false,
        };
        let parts = VersionParts {
            op_id: op2,
            actor_id: owner,
            item_id: shared_file_2,
            version_id: VersionId(Uuid::from_u128(802)),
            expected_head: None,
            kind: VersionKind::Restore,
            restored_from: Some(ver_on_file1), // belongs to shared_file_id, NOT shared_file_2!
            frontier: vec![3],
            original: intake::clear_original(
                &blob_svc, &mut app, &app_v, sc_t1_w1, &lease, b"orig",
            ),
            snapshot: blob_svc
                .stage_sync(
                    &lease,
                    BlobPurpose::Snapshot,
                    ByteStream::from_bytes(b"snap"),
                )
                .unwrap(),
            manifest: blob_svc
                .stage_sync(
                    &lease,
                    BlobPurpose::Manifest,
                    ByteStream::from_bytes(b"mani"),
                )
                .unwrap(),
            projection: blob_svc
                .stage_sync(
                    &lease,
                    BlobPurpose::Projection,
                    ByteStream::from_bytes(b"proj"),
                )
                .unwrap(),
        };
        let mut tx = PgDriveTx::begin(&mut app, &app_v, sc_t1_w1, true).unwrap();
        assert_eq!(
            blob_svc.finalize(&mut tx.scoped(), parts).unwrap_err().code,
            DriveErrorCode::InvalidInput
        );
    }

    assert_closure_matches_parent_walk(&mut app, &app_v, sc_t1_w1);

    // 10. Deferred constraint triggers reject BOTH depth-1 parent_id mismatch AND depth>=2
    //     closure induction violations (bogus transitive insert & deleted transitive row)!
    {
        let orphan_folder = ItemId(Uuid::from_u128(3000));
        let nested_under_orphan = ItemId(Uuid::from_u128(3099));
        {
            let mut tx = PgDriveTx::begin(&mut app, &app_v, sc_t1_w1, true).unwrap();
            tree.create_item(
                &mut tx.scoped(),
                CreateItem {
                    actor_id: owner,
                    op_id: OperationId(Uuid::from_u128(3099)),
                    item_id: nested_under_orphan,
                    parent_id: orphan_folder,
                    kind: ItemKind::File,
                    name: String::from("depth2.txt"),
                    vault: false,
                },
            )
            .unwrap();
            tx.commit().unwrap();
        }
        // (a) parent_id update without matching depth-1 closure row -> fails at commit.
        let mut raw = app.transaction().unwrap();
        raw.batch_execute("SET LOCAL ROLE maktab_drive_app")
            .unwrap();
        raw.query_one(
            "SELECT set_config('maktab.tenant_id', $1, true), \
                    set_config('maktab.workspace_id', $2, true), \
                    set_config('maktab.region', $3, true)",
            &[
                &sc_t1_w1.tenant_id.0.to_string(),
                &sc_t1_w1.workspace_id.0.to_string(),
                &sc_t1_w1.region.as_str(),
            ],
        )
        .unwrap();
        raw.execute(
            "UPDATE drive_items SET parent_id = $1 WHERE item_id = $2",
            &[&orphan_folder.0, &shared_file_id.0],
        )
        .unwrap();
        assert!(
            raw.commit().is_err(),
            "deferred constraint trigger must reject parent_id without matching depth-1 closure"
        );

        // (b) Bogus depth-2 insert where (shared_file_2, shared_root_id, 1) does not exist -> fails at commit.
        let mut raw = app.transaction().unwrap();
        raw.batch_execute("SET LOCAL ROLE maktab_drive_app")
            .unwrap();
        raw.query_one(
            "SELECT set_config('maktab.tenant_id', $1, true), \
                    set_config('maktab.workspace_id', $2, true), \
                    set_config('maktab.region', $3, true)",
            &[
                &sc_t1_w1.tenant_id.0.to_string(),
                &sc_t1_w1.workspace_id.0.to_string(),
                &sc_t1_w1.region.as_str(),
            ],
        )
        .unwrap();
        raw.execute(
            "INSERT INTO item_ancestors (tenant_id, workspace_id, ancestor_id, descendant_id, depth) \
             VALUES ($1, $2, $3, $4, 2)",
            &[
                &sc_t1_w1.tenant_id.0,
                &sc_t1_w1.workspace_id.0,
                &shared_file_2.0,
                &shared_file_id.0,
            ],
        )
        .unwrap();
        assert!(
            raw.commit().is_err(),
            "deferred closure induction trigger must reject bogus depth-2 row"
        );

        // (c) Deleting required depth-2 transitive row (shared_root_id -> nested_under_orphan) -> fails at commit.
        let mut raw = app.transaction().unwrap();
        raw.batch_execute("SET LOCAL ROLE maktab_drive_app")
            .unwrap();
        raw.query_one(
            "SELECT set_config('maktab.tenant_id', $1, true), \
                    set_config('maktab.workspace_id', $2, true), \
                    set_config('maktab.region', $3, true)",
            &[
                &sc_t1_w1.tenant_id.0.to_string(),
                &sc_t1_w1.workspace_id.0.to_string(),
                &sc_t1_w1.region.as_str(),
            ],
        )
        .unwrap();
        raw.execute(
            "DELETE FROM item_ancestors WHERE ancestor_id = $1 AND descendant_id = $2 AND depth = 2",
            &[&shared_root_id.0, &nested_under_orphan.0],
        )
        .unwrap();
        assert!(
            raw.commit().is_err(),
            "deferred closure induction trigger must reject deleting required depth-2 row"
        );

        // (d) Depth-3 item missing its root row at depth 3 -> commit MUST fail with closure completeness error.
        let depth2_folder = ItemId(Uuid::from_u128(3100));
        let depth3_leaf = ItemId(Uuid::from_u128(3101));
        {
            let mut tx = PgDriveTx::begin(&mut app, &app_v, sc_t1_w1, true).unwrap();
            tree.create_item(
                &mut tx.scoped(),
                CreateItem {
                    actor_id: owner,
                    op_id: OperationId(Uuid::from_u128(3100)),
                    item_id: depth2_folder,
                    parent_id: orphan_folder,
                    kind: ItemKind::Folder,
                    name: String::from("depth2-folder"),
                    vault: false,
                },
            )
            .unwrap();
            tx.commit().unwrap();
        }
        let mut raw = app.transaction().unwrap();
        raw.batch_execute("SET LOCAL ROLE maktab_drive_app")
            .unwrap();
        raw.query_one(
            "SELECT set_config('maktab.tenant_id', $1, true), \
                    set_config('maktab.workspace_id', $2, true), \
                    set_config('maktab.region', $3, true)",
            &[
                &sc_t1_w1.tenant_id.0.to_string(),
                &sc_t1_w1.workspace_id.0.to_string(),
                &sc_t1_w1.region.as_str(),
            ],
        )
        .unwrap();
        raw.execute(
            "INSERT INTO drive_items \
                (tenant_id, workspace_id, item_id, parent_id, kind, name, owner_id, encryption_mode) \
             VALUES ($1, $2, $3, $4, 'file', 'missing-root-depth3.txt', $5, 'standard')",
            &[
                &sc_t1_w1.tenant_id.0,
                &sc_t1_w1.workspace_id.0,
                &depth3_leaf.0,
                &depth2_folder.0,
                &owner.0,
            ],
        )
        .unwrap();
        // Insert depths 0, 1, 2 ONLY — intentionally omitting (shared_root_id, depth3_leaf, 3).
        for (anc, depth) in [
            (depth3_leaf.0, 0i32),
            (depth2_folder.0, 1i32),
            (orphan_folder.0, 2i32),
        ] {
            raw.execute(
                "INSERT INTO item_ancestors (tenant_id, workspace_id, ancestor_id, descendant_id, depth) \
                 VALUES ($1, $2, $3, $4, $5)",
                &[
                    &sc_t1_w1.tenant_id.0,
                    &sc_t1_w1.workspace_id.0,
                    &anc,
                    &depth3_leaf.0,
                    &depth,
                ],
            )
            .unwrap();
        }
        let complete_err = raw.commit().expect_err(
            "depth-3 item missing its root row must fail closure completeness at commit",
        );
        assert!(
            complete_err
                .as_db_error()
                .map(|e| e.message().contains("closure completeness violation"))
                .unwrap_or(false),
            "expected closure completeness violation, got: {complete_err}"
        );
    }

    // 11. Dedicated maktab_drive_admin role CAN update quota_bytes and legal_hold cleanly!
    {
        let trash_svc = DriveTrashService::new(
            auth.clone(),
            holds.clone(),
            clock.clone(),
            Arc::new(OsRandom),
            WorkspaceBlobKeys::derive_from_regional_root(
                sc_t1_w1.region,
                sc_t1_w1.tenant_id,
                sc_t1_w1.workspace_id,
                &root_secret,
            )
            .unwrap(),
        );
        let mut atx = PgDriveTx::begin(&mut admin_role, &admin_v, sc_t1_w1, true).unwrap();
        quota_svc
            .set_quota_bytes(&mut atx.scoped(), 20_000)
            .unwrap();
        trash_svc
            .set_legal_hold(&mut atx.scoped(), owner, shared_file_id, true)
            .unwrap();
        trash_svc
            .set_legal_hold(&mut atx.scoped(), owner, shared_file_id, false)
            .unwrap();
        atx.commit().unwrap();
    }
}

#[test]
fn migration_rejects_precreated_bypassrls_and_nested_or_inheriting_roles() {
    let Some(base_url) = base_database_url() else {
        return;
    };
    let _write_guard = role_gate().write().unwrap_or_else(|e| e.into_inner());
    ensure_cluster_roles(&base_url);

    fn drop_owned_test_db(c: &mut Client, db: &str, owner_role: &str) {
        let is_super: bool = c
            .query_one(
                "SELECT rolsuper FROM pg_catalog.pg_roles WHERE rolname = current_user",
                &[],
            )
            .map(|r| r.get(0))
            .unwrap_or(false);
        let needs_role: bool = !is_super
            && c.query_one(
                "SELECT EXISTS ( \
                     SELECT 1 FROM pg_catalog.pg_database d \
                     JOIN pg_catalog.pg_roles r ON r.oid = d.datdba \
                    WHERE d.datname = $1 AND r.rolname = $2 \
                 )",
                &[&db, &owner_role],
            )
            .map(|r| r.get(0))
            .unwrap_or(false);
        if needs_role {
            let _ = c.batch_execute(&format!(
                "DO $$ BEGIN \
                     EXECUTE format('GRANT {owner_role} TO %I WITH INHERIT FALSE, SET TRUE', current_user); \
                 END $$; \
                 SET ROLE {owner_role};"
            ));
        }
        let _ = c.batch_execute(&format!("DROP DATABASE IF EXISTS {db} WITH (FORCE)"));
        if needs_role {
            let _ = c.batch_execute(&format!(
                "RESET ROLE; \
                 DO $$ BEGIN \
                     EXECUTE format('REVOKE {owner_role} FROM %I GRANTED BY %I', current_user, current_user); \
                 END $$;"
            ));
        }
    }

    struct RestoreRoles {
        base_url: String,
    }
    impl Drop for RestoreRoles {
        fn drop(&mut self) {
            if let Ok(mut c) = Client::connect(&self.base_url, NoTls) {
                let _ =
                    c.batch_execute("DROP DATABASE IF EXISTS maktab_s06_01_role_neg WITH (FORCE)");
                drop_owned_test_db(
                    &mut c,
                    "maktab_s06_01_owner_neg",
                    "maktab_test_db_owner_login",
                );
                let _ = c.batch_execute(
                    "ALTER ROLE maktab_drive_app NOBYPASSRLS; \
                     DO $$ BEGIN REVOKE maktab_drive_admin FROM maktab_drive_app; \
                     EXCEPTION WHEN undefined_object THEN NULL; END $$; \
                     DO $$ BEGIN REVOKE maktab_drive_app FROM maktab_test_bad_inherit_login; \
                     EXCEPTION WHEN undefined_object THEN NULL; END $$; \
                     DO $$ BEGIN REVOKE maktab_drive_app FROM maktab_test_db_owner_login; \
                     EXCEPTION WHEN undefined_object THEN NULL; END $$; \
                     DROP ROLE IF EXISTS maktab_test_bad_inherit_login; \
                     DROP ROLE IF EXISTS maktab_test_db_owner_login;",
                );
            }
        }
    }

    let mut admin = Client::connect(&base_url, NoTls).expect("connect admin");
    let db_name = "maktab_s06_01_role_neg";
    admin
        .batch_execute(&format!("DROP DATABASE IF EXISTS {db_name} WITH (FORCE)"))
        .unwrap();
    admin
        .batch_execute(&format!("CREATE DATABASE {db_name}"))
        .unwrap();

    let _restore = RestoreRoles {
        base_url: base_url.clone(),
    };

    // 1. Pre-created BYPASSRLS role -> migration MUST fail.
    admin
        .batch_execute("ALTER ROLE maktab_drive_app BYPASSRLS;")
        .unwrap();
    let db_url = with_db_name(&base_url, db_name);
    let mut migrator = Client::connect(&db_url, NoTls).unwrap();
    let err = apply_drive_migration(&mut migrator)
        .expect_err("migration must fail when maktab_drive_app has BYPASSRLS");
    let msg = err.as_db_error().map(|e| e.message()).unwrap_or_default();
    assert!(
        msg.contains("NOLOGIN NOSUPERUSER NOBYPASSRLS"),
        "expected role hardening error, got: {msg}"
    );
    admin
        .batch_execute("ALTER ROLE maktab_drive_app NOBYPASSRLS;")
        .unwrap();

    // Reuse the SAME migrator connection to prove apply_drive_migration rolled back the aborted tx.
    apply_drive_migration(&mut migrator).unwrap();
    migrator
        .batch_execute(&format!(
            "GRANT CONNECT ON DATABASE {db_name} TO {TEST_APP_LOGIN};"
        ))
        .unwrap();

    // 2. PG16 per-grant `WITH INHERIT TRUE` on a NOINHERIT login -> verify_runtime_login_role fails!
    let pass = test_role_pass();
    admin
        .batch_execute(&format!(
            "DO $$ BEGIN \
                 REVOKE ALL ON DATABASE {db_name} FROM maktab_test_bad_inherit_login; \
                 REVOKE maktab_drive_app FROM maktab_test_bad_inherit_login; \
             EXCEPTION WHEN undefined_object THEN NULL; END $$; \
             DROP ROLE IF EXISTS maktab_test_bad_inherit_login; \
             CREATE ROLE maktab_test_bad_inherit_login LOGIN NOINHERIT PASSWORD '{pass}' NOSUPERUSER NOBYPASSRLS; \
             GRANT maktab_drive_app TO maktab_test_bad_inherit_login WITH INHERIT TRUE, SET TRUE; \
             GRANT CONNECT ON DATABASE {db_name} TO maktab_test_bad_inherit_login;"
        ))
        .unwrap();
    let bad_url = role_url(&base_url, "maktab_test_bad_inherit_login", pass, db_name);
    let mut bad_client = Client::connect(&bad_url, NoTls).unwrap();
    assert_eq!(
        verify_runtime_login_role(&mut bad_client, DriveDbRole::App)
            .unwrap_err()
            .code,
        DriveErrorCode::Forbidden,
        "PG16 per-grant WITH INHERIT TRUE must be rejected by verify_runtime_login_role"
    );
    drop(bad_client);
    admin
        .batch_execute(&format!(
            "REVOKE ALL ON DATABASE {db_name} FROM maktab_test_bad_inherit_login; \
             REVOKE maktab_drive_app FROM maktab_test_bad_inherit_login; \
             DROP ROLE maktab_test_bad_inherit_login;"
        ))
        .unwrap();

    // 3. Service role nested into another role (`maktab_drive_app` granted `maktab_drive_admin`) ->
    //    verify_runtime_login_role AND PgDriveTx::begin AND migration MUST all reject!
    let app_url = role_url(&base_url, TEST_APP_LOGIN, pass, db_name);
    let mut app_client = Client::connect(&app_url, NoTls).unwrap();
    let pre_verified = verify_runtime_login_role(&mut app_client, DriveDbRole::App).unwrap();
    admin
        .batch_execute("GRANT maktab_drive_admin TO maktab_drive_app;")
        .unwrap();
    assert_eq!(
        verify_runtime_login_role(&mut app_client, DriveDbRole::App)
            .unwrap_err()
            .code,
        DriveErrorCode::Forbidden,
        "verify_runtime_login_role must reject maktab_drive_app nested into maktab_drive_admin"
    );
    assert_eq!(
        PgDriveTx::begin(
            &mut app_client,
            &pre_verified,
            scope(99, 99, HomeRegion::MeKsa),
            false
        )
        .err()
        .map(|e| e.code),
        Some(DriveErrorCode::Forbidden),
        "PgDriveTx::begin must reject even a previously verified login if service role gains membership"
    );
    admin
        .batch_execute("REVOKE maktab_drive_admin FROM maktab_drive_app;")
        .unwrap();

    // 4. Service role gains BYPASSRLS AFTER startup verification -> PgDriveTx::begin MUST reject!
    admin
        .batch_execute("ALTER ROLE maktab_drive_app BYPASSRLS;")
        .unwrap();
    assert_eq!(
        PgDriveTx::begin(
            &mut app_client,
            &pre_verified,
            scope(99, 99, HomeRegion::MeKsa),
            false
        )
        .err()
        .map(|e| e.code),
        Some(DriveErrorCode::Forbidden),
        "PgDriveTx::begin must re-run full predicate and reject if service role gains BYPASSRLS"
    );
    admin
        .batch_execute("ALTER ROLE maktab_drive_app NOBYPASSRLS;")
        .unwrap();

    // 5. Login role owns the database (pg_database.datdba / pg_shdepend) -> verify_runtime_login_role fails!
    let owner_db = "maktab_s06_01_owner_neg";
    drop_owned_test_db(&mut admin, owner_db, "maktab_test_db_owner_login");
    admin
        .batch_execute(&format!(
            "DO $$ BEGIN REVOKE maktab_drive_app FROM maktab_test_db_owner_login; \
             EXCEPTION WHEN undefined_object THEN NULL; END $$; \
             DROP ROLE IF EXISTS maktab_test_db_owner_login; \
             CREATE ROLE maktab_test_db_owner_login LOGIN NOINHERIT PASSWORD '{pass}' NOSUPERUSER NOBYPASSRLS; \
             GRANT maktab_drive_app TO maktab_test_db_owner_login WITH INHERIT FALSE, SET TRUE;"
        ))
        .unwrap();
    admin
        .batch_execute(&format!("CREATE DATABASE {owner_db}"))
        .unwrap();
    let owner_db_url = with_db_name(&base_url, owner_db);
    let mut owner_migrator = Client::connect(&owner_db_url, NoTls).unwrap();
    apply_drive_migration(&mut owner_migrator).unwrap();
    drop(owner_migrator);
    admin
        .batch_execute(&format!(
            "DO $$ BEGIN \
                 IF NOT (SELECT rolsuper FROM pg_catalog.pg_roles WHERE rolname = current_user) THEN \
                     EXECUTE format('GRANT maktab_test_db_owner_login TO %I WITH INHERIT FALSE, SET TRUE', current_user); \
                 END IF; \
             END $$; \
             ALTER DATABASE {owner_db} OWNER TO maktab_test_db_owner_login; \
             DO $$ BEGIN \
                 IF NOT (SELECT rolsuper FROM pg_catalog.pg_roles WHERE rolname = current_user) THEN \
                     EXECUTE format('REVOKE maktab_test_db_owner_login FROM %I GRANTED BY %I', current_user, current_user); \
                 END IF; \
             END $$;"
        ))
        .unwrap();
    let owner_login_url = role_url(&base_url, "maktab_test_db_owner_login", pass, owner_db);
    let mut owner_client = Client::connect(&owner_login_url, NoTls).unwrap();
    assert_eq!(
        verify_runtime_login_role(&mut owner_client, DriveDbRole::App)
            .unwrap_err()
            .code,
        DriveErrorCode::Forbidden,
        "verify_runtime_login_role must reject a login role that owns the database"
    );
    drop(owner_client);
    drop_owned_test_db(&mut admin, owner_db, "maktab_test_db_owner_login");
    admin
        .batch_execute(
            "REVOKE maktab_drive_app FROM maktab_test_db_owner_login; \
             DROP ROLE maktab_test_db_owner_login;",
        )
        .unwrap();

    drop(app_client);
    drop(migrator);
    drop(_restore);
    let _ = admin.batch_execute(&format!("DROP DATABASE IF EXISTS {db_name} WITH (FORCE)"));
}

#[test]
fn property_tree_create_move_depth129_vault_boundary_and_purge_sequences() {
    let Some(db) = TestDb::create("tree_property") else {
        return;
    };
    let sc = scope(10, 101, HomeRegion::MeKsa);
    let owner = ActorId(Uuid::from_u128(1));
    let root_id = ItemId(Uuid::from_u128(10));
    let auth = Arc::new(TestAuthorizer::new());
    let holds = Arc::new(InMemoryRetentionHolds::new());
    let t_now = now_unix();
    let tree_clock = Arc::new(ManualClock::new(t_now));
    let purge_clock = Arc::new(ManualClock::new(t_now.plus(TRASH_RETENTION_SECS + 10)));
    let secret = SecretBytes::random(&OsRandom, 32).unwrap();
    let keys = WorkspaceBlobKeys::derive_from_regional_root(
        sc.region,
        sc.tenant_id,
        sc.workspace_id,
        &secret,
    )
    .unwrap();
    let tree = DriveTreeService::new(
        auth.clone(),
        tree_clock.clone(),
        Arc::new(OsRandom),
        keys.clone(),
    );
    let trash = DriveTrashService::new(
        auth.clone(),
        holds,
        purge_clock.clone(),
        Arc::new(OsRandom),
        keys,
    );

    let (mut app, app_v) = db.connect_app();
    let (mut purge_conn, purge_v) = db.connect_purge();
    let (mut admin_role, admin_v) = db.connect_admin_role();

    {
        let mut atx = PgDriveTx::begin(&mut admin_role, &admin_v, sc, false).unwrap();
        tree.bootstrap_workspace(
            &mut atx.scoped(),
            BootstrapWorkspace {
                root_id,
                owner_id: owner,
                root_name: String::from("Workspace"),
                quota_bytes: 1_000_000,
                vault: false,
            },
        )
        .unwrap();
        atx.commit().unwrap();
    }

    // 1. Build chain of exact depth 128 -> succeeds; depth 129 -> MaxDepthExceeded!
    let mut parent = root_id;
    let mut chain_ids = vec![root_id];
    for depth in 1..=128u128 {
        let next_id = ItemId(Uuid::from_u128(1000 + depth));
        let mut tx = PgDriveTx::begin(&mut app, &app_v, sc, true).unwrap();
        tree.create_item(
            &mut tx.scoped(),
            CreateItem {
                actor_id: owner,
                op_id: OperationId(Uuid::from_u128(2000 + depth)),
                item_id: next_id,
                parent_id: parent,
                kind: ItemKind::Folder,
                name: format!("d{depth}"),
                vault: false,
            },
        )
        .unwrap();
        tx.commit().unwrap();
        chain_ids.push(next_id);
        parent = next_id;
    }
    // Depth 129 creation must fail!
    {
        let mut tx = PgDriveTx::begin(&mut app, &app_v, sc, true).unwrap();
        assert_eq!(
            tree.create_item(
                &mut tx.scoped(),
                CreateItem {
                    actor_id: owner,
                    op_id: OperationId(Uuid::from_u128(9999)),
                    item_id: ItemId(Uuid::from_u128(9999)),
                    parent_id: parent,
                    kind: ItemKind::Folder,
                    name: String::from("too-deep"),
                    vault: false,
                }
            )
            .unwrap_err()
            .code,
            DriveErrorCode::MaxDepthExceeded
        );
    }
    // Moving a 2-node subtree under depth 127 (would push leaf to 129) must also fail!
    let two_node_root = ItemId(Uuid::from_u128(5000));
    let two_node_leaf = ItemId(Uuid::from_u128(5001));
    {
        let mut tx = PgDriveTx::begin(&mut app, &app_v, sc, true).unwrap();
        tree.create_item(
            &mut tx.scoped(),
            CreateItem {
                actor_id: owner,
                op_id: OperationId(Uuid::from_u128(5000)),
                item_id: two_node_root,
                parent_id: root_id,
                kind: ItemKind::Folder,
                name: String::from("sub"),
                vault: false,
            },
        )
        .unwrap();
        tree.create_item(
            &mut tx.scoped(),
            CreateItem {
                actor_id: owner,
                op_id: OperationId(Uuid::from_u128(5001)),
                item_id: two_node_leaf,
                parent_id: two_node_root,
                kind: ItemKind::File,
                name: String::from("leaf.txt"),
                vault: false,
            },
        )
        .unwrap();
        assert_eq!(
            tree.move_item(
                &mut tx.scoped(),
                MoveItem {
                    actor_id: owner,
                    op_id: OperationId(Uuid::from_u128(5002)),
                    item_id: two_node_root,
                    destination_id: chain_ids[127],
                    expected_revision: Revision(1),
                }
            )
            .unwrap_err()
            .code,
            DriveErrorCode::MaxDepthExceeded
        );
        tx.commit().unwrap();
    }

    // Vault boundary test: Vault folder inside root, cannot move Standard into Vault or Vault into Standard.
    let vault_root = ItemId(Uuid::from_u128(6000));
    let vault_file = ItemId(Uuid::from_u128(6001));
    {
        let mut tx = PgDriveTx::begin(&mut app, &app_v, sc, true).unwrap();
        tree.create_item(
            &mut tx.scoped(),
            CreateItem {
                actor_id: owner,
                op_id: OperationId(Uuid::from_u128(6000)),
                item_id: vault_root,
                parent_id: root_id,
                kind: ItemKind::Folder,
                name: String::from("خزنة خاصة"),
                vault: true,
            },
        )
        .unwrap();
        tree.create_item(
            &mut tx.scoped(),
            CreateItem {
                actor_id: owner,
                op_id: OperationId(Uuid::from_u128(6001)),
                item_id: vault_file,
                parent_id: vault_root,
                kind: ItemKind::File,
                name: String::from("opaque-cipher-name"),
                vault: true,
            },
        )
        .unwrap();
        // Standard item into Vault folder -> rejected!
        assert_eq!(
            tree.move_item(
                &mut tx.scoped(),
                MoveItem {
                    actor_id: owner,
                    op_id: OperationId(Uuid::from_u128(6002)),
                    item_id: two_node_root,
                    destination_id: vault_root,
                    expected_revision: Revision(1),
                }
            )
            .unwrap_err()
            .code,
            DriveErrorCode::VaultBoundaryViolation
        );
        // Vault item into Standard folder -> rejected!
        assert_eq!(
            tree.move_item(
                &mut tx.scoped(),
                MoveItem {
                    actor_id: owner,
                    op_id: OperationId(Uuid::from_u128(6003)),
                    item_id: vault_file,
                    destination_id: two_node_root,
                    expected_revision: Revision(1),
                }
            )
            .unwrap_err()
            .code,
            DriveErrorCode::VaultBoundaryViolation
        );
        tx.commit().unwrap();
    }

    assert_closure_matches_parent_walk(&mut app, &app_v, sc);

    // 2. Deterministic pseudo-random sequence of creates, moves, renames and purges!
    let mut state: u64 = 0xDEAD_BEEF_CAFE_0601;
    let mut next_rand = || {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (state >> 32) as usize
    };
    let mut live_folders: Vec<ItemId> = vec![root_id, two_node_root];
    let mut revisions: BTreeMap<ItemId, Revision> = BTreeMap::new();
    revisions.insert(two_node_root, Revision(1));
    revisions.insert(two_node_leaf, Revision(1));

    for step in 0..40u128 {
        let op_choice = next_rand() % 4;
        let op_id = OperationId(Uuid::from_u128(50_000 + step));
        match op_choice {
            0 | 1 => {
                // Create folder under a random live folder.
                let parent = live_folders[next_rand() % live_folders.len()];
                let new_id = ItemId(Uuid::from_u128(60_000 + step));
                let mut tx = PgDriveTx::begin(&mut app, &app_v, sc, true).unwrap();
                if let Ok(item) = tree.create_item(
                    &mut tx.scoped(),
                    CreateItem {
                        actor_id: owner,
                        op_id,
                        item_id: new_id,
                        parent_id: parent,
                        kind: ItemKind::Folder,
                        name: format!("ف-{step}"),
                        vault: false,
                    },
                ) {
                    tx.commit().unwrap();
                    live_folders.push(new_id);
                    revisions.insert(new_id, item.revision);
                }
            }
            2 if live_folders.len() > 2 => {
                // Attempt move between two random non-root folders (may reject cycle, never corrupts closure).
                let src_idx = 1 + (next_rand() % (live_folders.len() - 1));
                let dst_idx = next_rand() % live_folders.len();
                let src = live_folders[src_idx];
                let dst = live_folders[dst_idx];
                let rev = revisions.get(&src).copied().unwrap_or(Revision(1));
                let mut tx = PgDriveTx::begin(&mut app, &app_v, sc, true).unwrap();
                if let Ok(new_rev) = tree.move_item(
                    &mut tx.scoped(),
                    MoveItem {
                        actor_id: owner,
                        op_id,
                        item_id: src,
                        destination_id: dst,
                        expected_revision: rev,
                    },
                ) {
                    tx.commit().unwrap();
                    revisions.insert(src, new_rev);
                }
            }
            3 if live_folders.len() > 3 => {
                // Rename or trash+purge a random non-root folder.
                let idx = 1 + (next_rand() % (live_folders.len() - 1));
                let target = live_folders[idx];
                if step % 2 == 0 {
                    let rev = revisions.get(&target).copied().unwrap_or(Revision(1));
                    let mut tx = PgDriveTx::begin(&mut app, &app_v, sc, true).unwrap();
                    if let Ok(new_rev) = tree.rename_item(
                        &mut tx.scoped(),
                        RenameItem {
                            actor_id: owner,
                            op_id,
                            item_id: target,
                            new_name: format!("renamed-{step}"),
                            expected_revision: rev,
                        },
                    ) {
                        tx.commit().unwrap();
                        revisions.insert(target, new_rev);
                    }
                } else {
                    let mut tx = PgDriveTx::begin(&mut app, &app_v, sc, true).unwrap();
                    if let Ok(dl) = tree.trash(
                        &mut tx.scoped(),
                        Trash {
                            actor_id: owner,
                            op_id,
                            item_id: target,
                        },
                    ) {
                        tx.commit().unwrap();
                        purge_clock.set(dl.unix_time());
                        let mut ptx =
                            PgDriveTx::begin(&mut purge_conn, &purge_v, sc, true).unwrap();
                        trash
                            .purge_due(
                                &mut ptx.scoped(),
                                OperationId(Uuid::from_u128(70_000 + step)),
                            )
                            .unwrap();
                        ptx.commit().unwrap();
                        // Refresh live_folders list after purge.
                        live_folders.retain(|id| {
                            let mut check = PgDriveTx::begin(&mut app, &app_v, sc, true).unwrap();
                            tree.list_children(&mut check.scoped(), owner, *id, None, 1)
                                .is_ok()
                        });
                    }
                }
            }
            _ => {}
        }
        assert_closure_matches_parent_walk(&mut app, &app_v, sc);
    }
}

#[test]
fn concurrent_move_cycle_race_and_quota_reservation_race() {
    let Some(db) = TestDb::create("concurrency_races") else {
        return;
    };
    let sc = scope(20, 201, HomeRegion::MeKsa);
    let owner = ActorId(Uuid::from_u128(1));
    let root_id = ItemId(Uuid::from_u128(10));
    let folder_a = ItemId(Uuid::from_u128(11));
    let folder_b = ItemId(Uuid::from_u128(12));
    let file_q = ItemId(Uuid::from_u128(13));

    let auth = Arc::new(TestAuthorizer::new());
    let clock = Arc::new(ManualClock::new(now_unix()));
    let secret = SecretBytes::random(&OsRandom, 32).unwrap();
    let keys = WorkspaceBlobKeys::derive_from_regional_root(
        sc.region,
        sc.tenant_id,
        sc.workspace_id,
        &secret,
    )
    .unwrap();
    let tree = Arc::new(DriveTreeService::new(
        auth.clone(),
        clock.clone(),
        Arc::new(OsRandom),
        keys.clone(),
    ));
    let quota = Arc::new(DriveQuotaService::new(
        auth.clone(),
        clock.clone(),
        keys,
        64 * 1024 * 1024,
    ));

    let (mut setup, setup_v) = db.connect_app();
    let (mut admin_role, admin_v) = db.connect_admin_role();
    {
        let mut atx = PgDriveTx::begin(&mut admin_role, &admin_v, sc, false).unwrap();
        tree.bootstrap_workspace(
            &mut atx.scoped(),
            BootstrapWorkspace {
                root_id,
                owner_id: owner,
                root_name: String::from("Race Root"),
                quota_bytes: 100, // Exact 100-byte quota for 60 vs 60 race!
                vault: false,
            },
        )
        .unwrap();
        atx.commit().unwrap();

        let mut tx = PgDriveTx::begin(&mut setup, &setup_v, sc, true).unwrap();
        for (id, kind, name) in [
            (folder_a, ItemKind::Folder, "A"),
            (folder_b, ItemKind::Folder, "B"),
            (file_q, ItemKind::Nosos, "Doc"),
        ] {
            tree.create_item(
                &mut tx.scoped(),
                CreateItem {
                    actor_id: owner,
                    op_id: OperationId(id.0),
                    item_id: id,
                    parent_id: root_id,
                    kind,
                    name: String::from(name),
                    vault: false,
                },
            )
            .unwrap();
        }
        tx.commit().unwrap();
    }

    // 1. Race A -> B against B -> A across two real Postgres connections with a Barrier!
    let barrier = Arc::new(Barrier::new(2));
    let (res_ab, res_ba) = std::thread::scope(|s| {
        let b1 = barrier.clone();
        let t1 = tree.clone();
        let url1 = db.app_url.clone();
        let h1 = s.spawn(move || {
            let mut c = Client::connect(&url1, NoTls).unwrap();
            let cv = verify_runtime_login_role(&mut c, DriveDbRole::App).unwrap();
            b1.wait();
            let mut tx = PgDriveTx::begin(&mut c, &cv, sc, true).unwrap();
            let r = t1.move_item(
                &mut tx.scoped(),
                MoveItem {
                    actor_id: owner,
                    op_id: OperationId(Uuid::from_u128(301)),
                    item_id: folder_a,
                    destination_id: folder_b,
                    expected_revision: Revision(1),
                },
            );
            if r.is_ok() {
                tx.commit().unwrap();
            }
            r
        });

        let b2 = barrier.clone();
        let t2 = tree.clone();
        let url2 = db.app_url.clone();
        let h2 = s.spawn(move || {
            let mut c = Client::connect(&url2, NoTls).unwrap();
            let cv = verify_runtime_login_role(&mut c, DriveDbRole::App).unwrap();
            b2.wait();
            let mut tx = PgDriveTx::begin(&mut c, &cv, sc, true).unwrap();
            let r = t2.move_item(
                &mut tx.scoped(),
                MoveItem {
                    actor_id: owner,
                    op_id: OperationId(Uuid::from_u128(302)),
                    item_id: folder_b,
                    destination_id: folder_a,
                    expected_revision: Revision(1),
                },
            );
            if r.is_ok() {
                tx.commit().unwrap();
            }
            r
        });

        (h1.join().unwrap(), h2.join().unwrap())
    });

    assert_eq!(
        usize::from(res_ab.is_ok()) + usize::from(res_ba.is_ok()),
        1,
        "exactly one of A->B and B->A must succeed"
    );
    let err = res_ab.err().or_else(|| res_ba.err()).unwrap();
    assert_eq!(err.code, DriveErrorCode::CycleDetected);
    assert_closure_matches_parent_walk(&mut setup, &setup_v, sc);

    // 2. Race two 60-byte quota reservations against 100 free bytes!
    let q_barrier = Arc::new(Barrier::new(2));
    let (q1, q2) = std::thread::scope(|s| {
        let b1 = q_barrier.clone();
        let qs1 = quota.clone();
        let url1 = db.app_url.clone();
        let h1 = s.spawn(move || {
            let mut c = Client::connect(&url1, NoTls).unwrap();
            let cv = verify_runtime_login_role(&mut c, DriveDbRole::App).unwrap();
            b1.wait();
            let mut tx = PgDriveTx::begin(&mut c, &cv, sc, true).unwrap();
            let r = qs1.reserve_upload(
                &mut tx.scoped(),
                ReserveUpload {
                    actor_id: owner,
                    op_id: OperationId(Uuid::from_u128(401)),
                    item_id: file_q,
                    max_bytes: 60,
                    lease_ttl_secs: Some(300),
                },
            );
            if r.is_ok() {
                tx.commit().unwrap();
            }
            r
        });

        let b2 = q_barrier.clone();
        let qs2 = quota.clone();
        let url2 = db.app_url.clone();
        let h2 = s.spawn(move || {
            let mut c = Client::connect(&url2, NoTls).unwrap();
            let cv = verify_runtime_login_role(&mut c, DriveDbRole::App).unwrap();
            b2.wait();
            let mut tx = PgDriveTx::begin(&mut c, &cv, sc, true).unwrap();
            let r = qs2.reserve_upload(
                &mut tx.scoped(),
                ReserveUpload {
                    actor_id: owner,
                    op_id: OperationId(Uuid::from_u128(402)),
                    item_id: file_q,
                    max_bytes: 60,
                    lease_ttl_secs: Some(300),
                },
            );
            if r.is_ok() {
                tx.commit().unwrap();
            }
            r
        });

        (h1.join().unwrap(), h2.join().unwrap())
    });

    assert_eq!(
        usize::from(q1.is_ok()) + usize::from(q2.is_ok()),
        1,
        "only one 60-byte reservation may succeed against 100 free bytes"
    );
    let q_err = q1.err().or_else(|| q2.err()).unwrap();
    assert_eq!(q_err.code, DriveErrorCode::QuotaExceeded);
    assert_eq!(q_err.http_status(), 409);

    // Replay winning op_id with same input succeeds without double-reserving; different input -> 409!
    let winner_op = if q1.is_ok() {
        OperationId(Uuid::from_u128(401))
    } else {
        OperationId(Uuid::from_u128(402))
    };
    {
        let mut tx = PgDriveTx::begin(&mut setup, &setup_v, sc, true).unwrap();
        quota
            .reserve_upload(
                &mut tx.scoped(),
                ReserveUpload {
                    actor_id: owner,
                    op_id: winner_op,
                    item_id: file_q,
                    max_bytes: 60,
                    lease_ttl_secs: Some(300),
                },
            )
            .unwrap();
        assert_eq!(
            quota
                .reserve_upload(
                    &mut tx.scoped(),
                    ReserveUpload {
                        actor_id: owner,
                        op_id: winner_op,
                        item_id: file_q,
                        max_bytes: 61,
                        lease_ttl_secs: Some(300),
                    },
                )
                .unwrap_err()
                .code,
            DriveErrorCode::IdempotencyConflict
        );
        // Extend reservation by 40 bytes -> reaches exact 100! Further +1 byte -> QuotaExceeded.
        assert_eq!(
            quota
                .extend_reservation(
                    &mut tx.scoped(),
                    ExtendReservation {
                        actor_id: owner,
                        op_id: winner_op,
                        additional_bytes: 40,
                    },
                )
                .unwrap(),
            100
        );
        assert_eq!(
            quota
                .extend_reservation(
                    &mut tx.scoped(),
                    ExtendReservation {
                        actor_id: owner,
                        op_id: winner_op,
                        additional_bytes: 1,
                    },
                )
                .unwrap_err()
                .code,
            DriveErrorCode::QuotaExceeded
        );
        tx.commit().unwrap();
    }

    // Expire reservation and verify exact counter reconciliation (reap is idempotent!).
    clock.advance(301);
    {
        let mut tx = PgDriveTx::begin(&mut setup, &setup_v, sc, true).unwrap();
        assert_eq!(quota.reap_expired(&mut tx.scoped()).unwrap(), (1, 100));
        assert_eq!(quota.reap_expired(&mut tx.scoped()).unwrap(), (0, 0));
        let recon = quota.reconcile_counters(&mut tx.scoped(), false).unwrap();
        assert!(recon.is_consistent());
        assert_eq!(recon.recorded_reserved, 0);
        tx.commit().unwrap();
    }
}

#[test]
fn trash_719_720_holds_nested_tombstones_and_restore_purge_race() {
    let Some(db) = TestDb::create("trash_holds_race") else {
        return;
    };
    let sc = scope(30, 301, HomeRegion::MeKsa);
    let owner = ActorId(Uuid::from_u128(1));
    let other_user = ActorId(Uuid::from_u128(2));
    let root_id = ItemId(Uuid::from_u128(10));
    let parent_dir = ItemId(Uuid::from_u128(11));
    let child_nested = ItemId(Uuid::from_u128(12));
    let held_dir = ItemId(Uuid::from_u128(13));
    let held_file = ItemId(Uuid::from_u128(14));
    let race_dir = ItemId(Uuid::from_u128(15));

    let auth = Arc::new(TestAuthorizer::new());
    auth.grant_workspace(sc, other_user, GrantLevel::Editor); // Editor but NOT Owner!
    let holds = Arc::new(InMemoryRetentionHolds::new());
    let storage = Arc::new(InMemoryObjectStorage::new());
    let t0 = now_unix();
    let clock = Arc::new(ManualClock::new(t0));
    let secret = SecretBytes::random(&OsRandom, 32).unwrap();
    let keys = WorkspaceBlobKeys::derive_from_regional_root(
        sc.region,
        sc.tenant_id,
        sc.workspace_id,
        &secret,
    )
    .unwrap();
    let tree = DriveTreeService::new(
        auth.clone(),
        clock.clone(),
        Arc::new(OsRandom),
        keys.clone(),
    );
    let trash = DriveTrashService::new(
        auth.clone(),
        holds.clone(),
        clock.clone(),
        Arc::new(OsRandom),
        keys.clone(),
    );
    let quota = DriveQuotaService::new(auth.clone(), clock.clone(), keys, 64 * 1024 * 1024);
    let blobs = new_blob_service(
        &db,
        sc,
        auth.clone(),
        holds.clone(),
        storage.clone(),
        clock.clone(),
        &secret,
    );

    let (mut app, app_v) = db.connect_app();
    let (mut purge_conn, purge_v) = db.connect_purge();
    let (mut admin_role, admin_v) = db.connect_admin_role();

    {
        let mut atx = PgDriveTx::begin(&mut admin_role, &admin_v, sc, false).unwrap();
        tree.bootstrap_workspace(
            &mut atx.scoped(),
            BootstrapWorkspace {
                root_id,
                owner_id: owner,
                root_name: String::from("Root"),
                quota_bytes: 100_000,
                vault: false,
            },
        )
        .unwrap();
        atx.commit().unwrap();

        let mut tx = PgDriveTx::begin(&mut app, &app_v, sc, true).unwrap();
        for (id, parent, kind, name) in [
            (parent_dir, root_id, ItemKind::Folder, "Parent"),
            (child_nested, parent_dir, ItemKind::File, "NestedTombstone"),
            (held_dir, root_id, ItemKind::Folder, "HeldDir"),
            (held_file, held_dir, ItemKind::Nosos, "HeldContract"),
            (race_dir, root_id, ItemKind::Folder, "RaceDir"),
        ] {
            tree.create_item(
                &mut tx.scoped(),
                CreateItem {
                    actor_id: owner,
                    op_id: OperationId(id.0),
                    item_id: id,
                    parent_id: parent,
                    kind,
                    name: String::from(name),
                    vault: false,
                },
            )
            .unwrap();
        }
        tx.commit().unwrap();
    }

    // Upload content to held_file so we can assert held content remains charged!
    let held_op = OperationId(Uuid::from_u128(501));
    {
        let mut tx = PgDriveTx::begin(&mut app, &app_v, sc, true).unwrap();
        let res = quota
            .reserve_upload(
                &mut tx.scoped(),
                ReserveUpload {
                    actor_id: owner,
                    op_id: held_op,
                    item_id: held_file,
                    max_bytes: 1000,
                    lease_ttl_secs: Some(600),
                },
            )
            .unwrap();
        tx.commit().unwrap();
        let lease = UploadLease {
            op_id: held_op,
            actor_id: owner,
            item_id: held_file,
            reserved_bytes: 1000,
            expires_at: res.expires_at,
            vault: false,
        };
        let parts = VersionParts {
            op_id: held_op,
            actor_id: owner,
            item_id: held_file,
            version_id: VersionId(Uuid::from_u128(601)),
            expected_head: None,
            kind: VersionKind::Import,
            restored_from: None,
            frontier: vec![1],
            original: intake::clear_original(&blobs, &mut app, &app_v, sc, &lease, &[b'A'; 100]),
            snapshot: blobs
                .stage_sync(
                    &lease,
                    BlobPurpose::Snapshot,
                    ByteStream::from_bytes([b'B'; 50]),
                )
                .unwrap(),
            manifest: blobs
                .stage_sync(
                    &lease,
                    BlobPurpose::Manifest,
                    ByteStream::from_bytes([b'C'; 25]),
                )
                .unwrap(),
            projection: blobs
                .stage_sync(
                    &lease,
                    BlobPurpose::Projection,
                    ByteStream::from_bytes([b'D'; 25]),
                )
                .unwrap(),
        };
        let mut tx = PgDriveTx::begin(&mut app, &app_v, sc, true).unwrap();
        blobs.finalize(&mut tx.scoped(), parts).unwrap();
        tx.commit().unwrap();
    }

    // 1. Trash child_nested, held_dir (with legal_hold on held_file), and parent_dir!
    let (child_deadline, held_deadline) = {
        let mut tx = PgDriveTx::begin(&mut app, &app_v, sc, true).unwrap();
        // Non-owner Editor cannot trash.
        assert_eq!(
            tree.trash(
                &mut tx.scoped(),
                Trash {
                    actor_id: other_user,
                    op_id: OperationId(Uuid::from_u128(9001)),
                    item_id: child_nested,
                }
            )
            .unwrap_err()
            .code,
            DriveErrorCode::Forbidden
        );
        let dl_child = tree
            .trash(
                &mut tx.scoped(),
                Trash {
                    actor_id: owner,
                    op_id: OperationId(Uuid::from_u128(9002)),
                    item_id: child_nested,
                },
            )
            .unwrap();
        // App role cannot toggle legal_hold (requires maktab_drive_admin).
        assert_eq!(
            trash
                .set_legal_hold(&mut tx.scoped(), owner, held_file, true)
                .unwrap_err()
                .code,
            DriveErrorCode::Forbidden
        );
        let dl_held = tree
            .trash(
                &mut tx.scoped(),
                Trash {
                    actor_id: owner,
                    op_id: OperationId(Uuid::from_u128(9003)),
                    item_id: held_dir,
                },
            )
            .unwrap();
        tx.commit().unwrap();
        (dl_child, dl_held)
    };
    {
        let mut atx = PgDriveTx::begin(&mut admin_role, &admin_v, sc, true).unwrap();
        trash
            .set_legal_hold(&mut atx.scoped(), owner, held_file, true)
            .unwrap();
        atx.commit().unwrap();
    }

    {
        let mut tx = PgDriveTx::begin(&mut app, &app_v, sc, true).unwrap();
        tree.trash(
            &mut tx.scoped(),
            Trash {
                actor_id: owner,
                op_id: OperationId(Uuid::from_u128(9004)),
                item_id: parent_dir,
            },
        )
        .unwrap();
        // Trash never frees quota!
        let q = quota.get_quota(&mut tx.scoped(), 0).unwrap();
        assert_eq!(q.used_bytes, 200);
        // Non-owner sees 0 candidates in Trash; Owner sees all 3 tombstones.
        assert!(trash
            .list_trash(&mut tx.scoped(), other_user)
            .unwrap()
            .is_empty());
        assert_eq!(trash.list_trash(&mut tx.scoped(), owner).unwrap().len(), 3);
        tx.commit().unwrap();
    }

    // 2. Restore parent_dir -> child_nested MUST remain hidden & trashed!
    {
        let mut tx = PgDriveTx::begin(&mut app, &app_v, sc, true).unwrap();
        trash
            .restore(
                &mut tx.scoped(),
                RestoreItem {
                    actor_id: owner,
                    op_id: OperationId(Uuid::from_u128(9005)),
                    item_id: parent_dir,
                    target_parent_id: None,
                },
            )
            .unwrap();
        let live_children = tree
            .list_children(&mut tx.scoped(), owner, parent_dir, None, 10)
            .unwrap();
        assert!(
            live_children.items.is_empty(),
            "independently trashed descendant must remain hidden after ancestor restore"
        );
        tx.commit().unwrap();
    }

    // 3. Advance clock to 719 hours (1 hour before server-stamped deadline) -> purge_due skips everything!
    clock.set(child_deadline.unix_time().minus(3600));
    {
        let mut ptx = PgDriveTx::begin(&mut purge_conn, &purge_v, sc, true).unwrap();
        let rep = trash
            .purge_due(&mut ptx.scoped(), OperationId(Uuid::from_u128(9010)))
            .unwrap();
        assert_eq!(rep.purged_roots, 0);
        assert_eq!(rep.skipped_held_roots, 0);
        ptx.commit().unwrap();
    }

    // 4. Advance clock to exact 720-hour deadline -> child_nested purges, held_dir is SKIPPED and stays charged!
    let at_720h = child_deadline.unix_time().max(held_deadline.unix_time());
    clock.set(at_720h);
    {
        let mut ptx = PgDriveTx::begin(&mut purge_conn, &purge_v, sc, true).unwrap();
        let rep = trash
            .purge_due(&mut ptx.scoped(), OperationId(Uuid::from_u128(9011)))
            .unwrap();
        assert_eq!(rep.purged_roots, 1, "child_nested must purge at 720h");
        assert_eq!(
            rep.skipped_held_roots, 1,
            "held_dir must be skipped due to child legal_hold"
        );
        ptx.commit().unwrap();

        let mut tx = PgDriveTx::begin(&mut app, &app_v, sc, true).unwrap();
        assert_eq!(
            quota.get_quota(&mut tx.scoped(), 0).unwrap().used_bytes,
            200
        );
        tx.commit().unwrap();
    }

    // Also verify external signing retention hold blocks purge even after legal_hold clears!
    {
        let mut atx = PgDriveTx::begin(&mut admin_role, &admin_v, sc, true).unwrap();
        trash
            .set_legal_hold(&mut atx.scoped(), owner, held_file, false)
            .unwrap();
        atx.commit().unwrap();
    }
    holds.set_item_hold(sc, held_file, HoldResult::SigningRetention);
    {
        let mut ptx = PgDriveTx::begin(&mut purge_conn, &purge_v, sc, true).unwrap();
        let rep = trash
            .purge_due(&mut ptx.scoped(), OperationId(Uuid::from_u128(9012)))
            .unwrap();
        assert_eq!(rep.purged_roots, 0);
        assert_eq!(rep.skipped_held_roots, 1);
        ptx.commit().unwrap();
    }

    // Clear signing retention -> held_dir and held_file purge cleanly and mark blobs deleting!
    holds.set_item_hold(sc, held_file, HoldResult::None);
    {
        let mut ptx = PgDriveTx::begin(&mut purge_conn, &purge_v, sc, true).unwrap();
        let rep = trash
            .purge_due(&mut ptx.scoped(), OperationId(Uuid::from_u128(9013)))
            .unwrap();
        assert_eq!(rep.purged_roots, 1);
        assert_eq!(rep.purged_items, 2);
        assert_eq!(rep.purged_versions, 1);
        assert_eq!(rep.blobs_marked_deleting.len(), 4);
        ptx.commit().unwrap();
    }

    // 4b. P1 ANCESTOR HOLD TEST: live held parent folder blocks purging a trashed child past expiry!
    let live_held_parent = ItemId(Uuid::from_u128(8050));
    let trashed_child_under_held = ItemId(Uuid::from_u128(8051));
    let anc_child_deadline = {
        let mut tx = PgDriveTx::begin(&mut app, &app_v, sc, true).unwrap();
        tree.create_item(
            &mut tx.scoped(),
            CreateItem {
                actor_id: owner,
                op_id: OperationId(live_held_parent.0),
                item_id: live_held_parent,
                parent_id: root_id,
                kind: ItemKind::Folder,
                name: String::from("LiveHeldParent"),
                vault: false,
            },
        )
        .unwrap();
        tree.create_item(
            &mut tx.scoped(),
            CreateItem {
                actor_id: owner,
                op_id: OperationId(trashed_child_under_held.0),
                item_id: trashed_child_under_held,
                parent_id: live_held_parent,
                kind: ItemKind::File,
                name: String::from("TrashedUnderHeldParent.pdf"),
                vault: false,
            },
        )
        .unwrap();
        let dl = tree
            .trash(
                &mut tx.scoped(),
                Trash {
                    actor_id: owner,
                    op_id: OperationId(Uuid::from_u128(8052)),
                    item_id: trashed_child_under_held,
                },
            )
            .unwrap();
        tx.commit().unwrap();

        let mut atx = PgDriveTx::begin(&mut admin_role, &admin_v, sc, true).unwrap();
        trash
            .set_legal_hold(&mut atx.scoped(), owner, live_held_parent, true)
            .unwrap();
        atx.commit().unwrap();
        dl
    };
    clock.set(anc_child_deadline.unix_time());
    {
        let mut ptx = PgDriveTx::begin(&mut purge_conn, &purge_v, sc, true).unwrap();
        let rep = trash
            .purge_due(&mut ptx.scoped(), OperationId(Uuid::from_u128(8053)))
            .unwrap();
        assert_eq!(
            rep.purged_roots, 0,
            "trashed child under a live held ancestor MUST NOT be purged"
        );
        assert_eq!(rep.skipped_held_roots, 1);
        ptx.commit().unwrap();
    }
    // Also check external retention hold on the live ancestor after legal_hold clears!
    {
        let mut atx = PgDriveTx::begin(&mut admin_role, &admin_v, sc, true).unwrap();
        trash
            .set_legal_hold(&mut atx.scoped(), owner, live_held_parent, false)
            .unwrap();
        atx.commit().unwrap();
    }
    holds.set_item_hold(sc, live_held_parent, HoldResult::SigningRetention);
    {
        let mut ptx = PgDriveTx::begin(&mut purge_conn, &purge_v, sc, true).unwrap();
        let rep = trash
            .purge_due(&mut ptx.scoped(), OperationId(Uuid::from_u128(8054)))
            .unwrap();
        assert_eq!(
            rep.purged_roots, 0,
            "external hold on live ancestor must also block child purge"
        );
        assert_eq!(rep.skipped_held_roots, 1);
        ptx.commit().unwrap();
    }
    // Clearing ancestor hold lets the expired child purge cleanly.
    holds.set_item_hold(sc, live_held_parent, HoldResult::None);
    {
        let mut ptx = PgDriveTx::begin(&mut purge_conn, &purge_v, sc, true).unwrap();
        let rep = trash
            .purge_due(&mut ptx.scoped(), OperationId(Uuid::from_u128(8055)))
            .unwrap();
        assert_eq!(rep.purged_roots, 1);
        assert_eq!(rep.purged_items, 1);
        ptx.commit().unwrap();
    }

    // 5. Nested tombstone with a LATER deadline preserved when expired ancestor purges!
    let anc_dir = ItemId(Uuid::from_u128(8100));
    let nested_later = ItemId(Uuid::from_u128(8101));
    let anc_deadline = {
        let mut tx = PgDriveTx::begin(&mut app, &app_v, sc, true).unwrap();
        tree.create_item(
            &mut tx.scoped(),
            CreateItem {
                actor_id: owner,
                op_id: OperationId(anc_dir.0),
                item_id: anc_dir,
                parent_id: root_id,
                kind: ItemKind::Folder,
                name: String::from("Anc"),
                vault: false,
            },
        )
        .unwrap();
        tree.create_item(
            &mut tx.scoped(),
            CreateItem {
                actor_id: owner,
                op_id: OperationId(nested_later.0),
                item_id: nested_later,
                parent_id: anc_dir,
                kind: ItemKind::File,
                name: String::from("NestedLater"),
                vault: false,
            },
        )
        .unwrap();
        tree.trash(
            &mut tx.scoped(),
            Trash {
                actor_id: owner,
                op_id: OperationId(Uuid::from_u128(8102)),
                item_id: nested_later,
            },
        )
        .unwrap();
        let dl_anc = tree
            .trash(
                &mut tx.scoped(),
                Trash {
                    actor_id: owner,
                    op_id: OperationId(Uuid::from_u128(8103)),
                    item_id: anc_dir,
                },
            )
            .unwrap();
        tx.commit().unwrap();
        // Test fixture (superuser): shift nested_later's tombstone +60s past anc_dir so nested_later
        // expires strictly AFTER anc_dir while keeping the 720h CHECK invariant intact.
        let mut su = db.connect_admin();
        let mut stx = su.transaction().unwrap();
        stx.batch_execute("ALTER TABLE drive_items DISABLE TRIGGER fixed_drive_item;")
            .unwrap();
        stx.execute(
            "UPDATE drive_items \
                SET trashed_at = trashed_at + interval '60 seconds', \
                    purge_after = purge_after + interval '60 seconds' \
              WHERE tenant_id = $1 AND workspace_id = $2 AND item_id = $3",
            &[&sc.tenant_id.0, &sc.workspace_id.0, &nested_later.0],
        )
        .unwrap();
        stx.batch_execute("ALTER TABLE drive_items ENABLE TRIGGER fixed_drive_item;")
            .unwrap();
        stx.commit().unwrap();
        dl_anc
    };
    clock.set(anc_deadline.unix_time());
    {
        let mut ptx = PgDriveTx::begin(&mut purge_conn, &purge_v, sc, true).unwrap();
        let rep = trash
            .purge_due(&mut ptx.scoped(), OperationId(Uuid::from_u128(8104)))
            .unwrap();
        assert_eq!(rep.purged_roots, 1, "anc_dir must purge at its deadline");
        assert_eq!(
            rep.preserved_nested_tombstones, 1,
            "nested_later must be preserved until its own deadline"
        );
        ptx.commit().unwrap();
    }
    assert_closure_matches_parent_walk(&mut app, &app_v, sc);
    // At anc_deadline + 60s, nested_later purges cleanly!
    clock.set(anc_deadline.unix_time().plus(60));
    {
        let mut ptx = PgDriveTx::begin(&mut purge_conn, &purge_v, sc, true).unwrap();
        let rep = trash
            .purge_due(&mut ptx.scoped(), OperationId(Uuid::from_u128(8105)))
            .unwrap();
        assert_eq!(rep.purged_roots, 1);
        ptx.commit().unwrap();
    }

    // 6. Race restore vs purge on `race_dir` using a Barrier across two real Postgres connections!
    let race_deadline = {
        let mut tx = PgDriveTx::begin(&mut app, &app_v, sc, true).unwrap();
        let dl = tree
            .trash(
                &mut tx.scoped(),
                Trash {
                    actor_id: owner,
                    op_id: OperationId(Uuid::from_u128(9500)),
                    item_id: race_dir,
                },
            )
            .unwrap();
        tx.commit().unwrap();
        dl
    };
    // Restore thread sees deadline - 1s; purge thread sees exact deadline (boundary race!).
    let restore_clock = Arc::new(ManualClock::new(race_deadline.unix_time().minus(1)));
    let purge_clock = Arc::new(ManualClock::new(race_deadline.unix_time()));
    let restore_keys = WorkspaceBlobKeys::derive_from_regional_root(
        sc.region,
        sc.tenant_id,
        sc.workspace_id,
        &secret,
    )
    .unwrap();
    let restore_svc = Arc::new(DriveTrashService::new(
        auth.clone(),
        holds.clone(),
        restore_clock,
        Arc::new(OsRandom),
        restore_keys.clone(),
    ));
    let purge_svc = Arc::new(DriveTrashService::new(
        auth,
        holds,
        purge_clock,
        Arc::new(OsRandom),
        restore_keys,
    ));

    let race_barrier = Arc::new(Barrier::new(2));
    let (restore_res, purge_res) = std::thread::scope(|s| {
        let b1 = race_barrier.clone();
        let rs = restore_svc.clone();
        let url1 = db.app_url.clone();
        let h1 = s.spawn(move || {
            let mut c = Client::connect(&url1, NoTls).unwrap();
            let cv = verify_runtime_login_role(&mut c, DriveDbRole::App).unwrap();
            b1.wait();
            let mut tx = PgDriveTx::begin(&mut c, &cv, sc, true).unwrap();
            let r = rs.restore(
                &mut tx.scoped(),
                RestoreItem {
                    actor_id: owner,
                    op_id: OperationId(Uuid::from_u128(9501)),
                    item_id: race_dir,
                    target_parent_id: None,
                },
            );
            if r.is_ok() {
                tx.commit().unwrap();
            }
            r
        });

        let b2 = race_barrier.clone();
        let ps = purge_svc.clone();
        let url2 = db.purge_url.clone();
        let h2 = s.spawn(move || {
            let mut c = Client::connect(&url2, NoTls).unwrap();
            let cv = verify_runtime_login_role(&mut c, DriveDbRole::Purge).unwrap();
            b2.wait();
            let mut tx = PgDriveTx::begin(&mut c, &cv, sc, true).unwrap();
            let r = ps.purge_due(&mut tx.scoped(), OperationId(Uuid::from_u128(9502)));
            if r.is_ok() {
                tx.commit().unwrap();
            }
            r
        });

        (h1.join().unwrap(), h2.join().unwrap())
    });

    let purge_rep = purge_res.unwrap();
    let restore_won = restore_res.is_ok();
    let purge_won = purge_rep.purged_roots == 1;
    assert_eq!(
        usize::from(restore_won) + usize::from(purge_won),
        1,
        "restore racing purge must have strictly one winner"
    );
    assert_closure_matches_parent_walk(&mut app, &app_v, sc);
}

#[test]
fn blobs_concurrent_dedup_cross_workspace_macs_corruption_replay_and_gc() {
    let Some(db) = TestDb::create("blobs_dedup_gc") else {
        return;
    };
    let sc1 = scope(40, 401, HomeRegion::MeKsa);
    let sc2 = scope(40, 402, HomeRegion::MeKsa);
    let sc3 = scope(41, 403, HomeRegion::Eu);
    let owner = ActorId(Uuid::from_u128(1));
    let reader = ActorId(Uuid::from_u128(2));
    let root_id = ItemId(Uuid::from_u128(10));
    let file_a = ItemId(Uuid::from_u128(20));
    let file_b = ItemId(Uuid::from_u128(21));
    let vault_dir = ItemId(Uuid::from_u128(22));
    let vault_file = ItemId(Uuid::from_u128(23));

    let auth = Arc::new(TestAuthorizer::new());
    auth.grant_item(sc1, reader, file_a, GrantLevel::Viewer);
    let holds = Arc::new(InMemoryRetentionHolds::new());
    let storage = Arc::new(InMemoryObjectStorage::new());
    let t_start = now_unix();
    let clock = Arc::new(ManualClock::new(t_start));
    let purge_clock = Arc::new(ManualClock::new(t_start.plus(TRASH_RETENTION_SECS + 10)));
    let secret = SecretBytes::random(&OsRandom, 32).unwrap();

    let (mut app, app_v) = db.connect_app();
    let (mut purge_conn, purge_v) = db.connect_purge();
    let (mut admin_role, admin_v) = db.connect_admin_role();

    for sc in [sc1, sc2, sc3] {
        let keys = WorkspaceBlobKeys::derive_from_regional_root(
            sc.region,
            sc.tenant_id,
            sc.workspace_id,
            &secret,
        )
        .unwrap();
        let tree = DriveTreeService::new(auth.clone(), clock.clone(), Arc::new(OsRandom), keys);
        let mut atx = PgDriveTx::begin(&mut admin_role, &admin_v, sc, false).unwrap();
        tree.bootstrap_workspace(
            &mut atx.scoped(),
            BootstrapWorkspace {
                root_id,
                owner_id: owner,
                root_name: String::from("Root"),
                quota_bytes: 100_000,
                vault: false,
            },
        )
        .unwrap();
        atx.commit().unwrap();

        let mut tx = PgDriveTx::begin(&mut app, &app_v, sc, true).unwrap();
        tree.create_item(
            &mut tx.scoped(),
            CreateItem {
                actor_id: owner,
                op_id: OperationId(Uuid::from_u128(1)),
                item_id: file_a,
                parent_id: root_id,
                kind: ItemKind::Nosos,
                name: String::from("a.docx"),
                vault: false,
            },
        )
        .unwrap();
        tree.create_item(
            &mut tx.scoped(),
            CreateItem {
                actor_id: owner,
                op_id: OperationId(Uuid::from_u128(2)),
                item_id: file_b,
                parent_id: root_id,
                kind: ItemKind::Nosos,
                name: String::from("b.docx"),
                vault: false,
            },
        )
        .unwrap();
        if sc == sc1 {
            tree.create_item(
                &mut tx.scoped(),
                CreateItem {
                    actor_id: owner,
                    op_id: OperationId(Uuid::from_u128(3)),
                    item_id: vault_dir,
                    parent_id: root_id,
                    kind: ItemKind::Folder,
                    name: String::from("Vault"),
                    vault: true,
                },
            )
            .unwrap();
            tree.create_item(
                &mut tx.scoped(),
                CreateItem {
                    actor_id: owner,
                    op_id: OperationId(Uuid::from_u128(4)),
                    item_id: vault_file,
                    parent_id: vault_dir,
                    kind: ItemKind::File,
                    name: String::from("vault-opaque"),
                    vault: true,
                },
            )
            .unwrap();
        }
        tx.commit().unwrap();
    }

    let svc1 = Arc::new(new_blob_service(
        &db,
        sc1,
        auth.clone(),
        holds.clone(),
        storage.clone(),
        clock.clone(),
        &secret,
    ));
    let svc2 = new_blob_service(
        &db,
        sc2,
        auth.clone(),
        holds.clone(),
        storage.clone(),
        clock.clone(),
        &secret,
    );
    let svc3 = new_blob_service(
        &db,
        sc3,
        auth.clone(),
        holds.clone(),
        storage.clone(),
        clock.clone(),
        &secret,
    );
    let q1 = DriveQuotaService::new(
        auth.clone(),
        clock.clone(),
        svc1.keys().clone(),
        64 * 1024 * 1024,
    );

    // 1. Concurrent upload of IDENTICAL bytes twice in sc1 -> strictly ONE local charge!
    let orig_bytes = vec![0x5Au8; 150];
    let snap_bytes = vec![0x6Bu8; 80];
    let mani_bytes = vec![0x7Cu8; 40];
    let proj_bytes = vec![0x8Du8; 30];
    let total_unique = 150 + 80 + 40 + 30; // 300 bytes

    let op_a = OperationId(Uuid::from_u128(1001));
    let op_b = OperationId(Uuid::from_u128(1002));
    let ver_a = VersionId(Uuid::from_u128(2001));
    let ver_b = VersionId(Uuid::from_u128(2002));

    let (lease_a, lease_b) = {
        let mut tx = PgDriveTx::begin(&mut app, &app_v, sc1, true).unwrap();
        let ra = q1
            .reserve_upload(
                &mut tx.scoped(),
                ReserveUpload {
                    actor_id: owner,
                    op_id: op_a,
                    item_id: file_a,
                    max_bytes: 500,
                    lease_ttl_secs: Some(600),
                },
            )
            .unwrap();
        let rb = q1
            .reserve_upload(
                &mut tx.scoped(),
                ReserveUpload {
                    actor_id: owner,
                    op_id: op_b,
                    item_id: file_b,
                    max_bytes: 500,
                    lease_ttl_secs: Some(600),
                },
            )
            .unwrap();
        tx.commit().unwrap();
        (
            UploadLease {
                op_id: op_a,
                actor_id: owner,
                item_id: file_a,
                reserved_bytes: 500,
                expires_at: ra.expires_at,
                vault: false,
            },
            UploadLease {
                op_id: op_b,
                actor_id: owner,
                item_id: file_b,
                reserved_bytes: 500,
                expires_at: rb.expires_at,
                vault: false,
            },
        )
    };

    let stage_all = |svc: &DriveBlobService, lease: &UploadLease| {
        (
            svc.stage_sync(
                lease,
                BlobPurpose::Original,
                ByteStream::from_bytes(orig_bytes.clone()),
            )
            .unwrap(),
            svc.stage_sync(
                lease,
                BlobPurpose::Snapshot,
                ByteStream::from_bytes(snap_bytes.clone()),
            )
            .unwrap(),
            svc.stage_sync(
                lease,
                BlobPurpose::Manifest,
                ByteStream::from_bytes(mani_bytes.clone()),
            )
            .unwrap(),
            svc.stage_sync(
                lease,
                BlobPurpose::Projection,
                ByteStream::from_bytes(proj_bytes.clone()),
            )
            .unwrap(),
        )
    };

    let (oa, sa, ma, pa) = stage_all(&svc1, &lease_a);
    let (ob, sb, mb, pb) = stage_all(&svc1, &lease_b);
    // Both originals leave quarantine before Drive may commit them. The first publication
    // stores the bytes; the second finds them already stored.
    intake::clear_staged(&svc1, &mut app, &app_v, sc1, &lease_a, &orig_bytes, &oa);
    intake::clear_staged(&svc1, &mut app, &app_v, sc1, &lease_b, &orig_bytes, &ob);
    // Same workspace+purpose+bytes => identical blob_id, DISTINCT randomized storage_mac!
    assert_eq!(oa.blob_id, ob.blob_id);
    assert_ne!(oa.storage_mac, ob.storage_mac);

    let parts_a = VersionParts {
        op_id: op_a,
        actor_id: owner,
        item_id: file_a,
        version_id: ver_a,
        expected_head: None,
        kind: VersionKind::Import,
        restored_from: None,
        frontier: vec![1],
        original: oa.clone(),
        snapshot: sa.clone(),
        manifest: ma.clone(),
        projection: pa.clone(),
    };
    let parts_b = VersionParts {
        op_id: op_b,
        actor_id: owner,
        item_id: file_b,
        version_id: ver_b,
        expected_head: None,
        kind: VersionKind::Import,
        restored_from: None,
        frontier: vec![1],
        original: ob,
        snapshot: sb,
        manifest: mb,
        projection: pb,
    };

    svc1.verify_staged_objects(&parts_a).unwrap();
    svc1.verify_staged_objects(&parts_b).unwrap();

    let barrier = Arc::new(Barrier::new(2));
    std::thread::scope(|s| {
        let b1 = barrier.clone();
        let s1 = svc1.clone();
        let url1 = db.app_url.clone();
        let p_a = parts_a.clone();
        s.spawn(move || {
            let mut c = Client::connect(&url1, NoTls).unwrap();
            let cv = verify_runtime_login_role(&mut c, DriveDbRole::App).unwrap();
            b1.wait();
            let mut tx = PgDriveTx::begin(&mut c, &cv, sc1, true).unwrap();
            s1.finalize(&mut tx.scoped(), p_a).unwrap();
            tx.commit().unwrap();
        });
        let b2 = barrier.clone();
        let s2 = svc1.clone();
        let url2 = db.app_url.clone();
        s.spawn(move || {
            let mut c = Client::connect(&url2, NoTls).unwrap();
            let cv = verify_runtime_login_role(&mut c, DriveDbRole::App).unwrap();
            b2.wait();
            let mut tx = PgDriveTx::begin(&mut c, &cv, sc1, true).unwrap();
            s2.finalize(&mut tx.scoped(), parts_b).unwrap();
            tx.commit().unwrap();
        });
    });

    {
        let mut tx = PgDriveTx::begin(&mut app, &app_v, sc1, true).unwrap();
        let q = q1
            .get_quota(&mut tx.scoped(), svc1.encryption_overhead_bytes())
            .unwrap();
        assert_eq!(
            q.used_bytes, total_unique,
            "concurrent identical uploads must charge once"
        );
        assert_eq!(q.reserved_bytes, 0, "entire reservations must be released");
        assert!(
            q.encryption_overhead_bytes > 0,
            "encryption overhead tracked separately"
        );

        // Replay finalization of op_a returns original ver_a with ZERO extra charge!
        let replayed = svc1.finalize(&mut tx.scoped(), parts_a.clone()).unwrap();
        assert_eq!(replayed, ver_a);
        assert_eq!(
            q1.get_quota(&mut tx.scoped(), 0).unwrap().used_bytes,
            total_unique
        );

        // Replay finalization with altered input -> IdempotencyConflict!
        let mut altered = parts_a.clone();
        altered.kind = VersionKind::Named;
        assert_eq!(
            svc1.finalize(&mut tx.scoped(), altered).unwrap_err().code,
            DriveErrorCode::IdempotencyConflict
        );

        // Authorized reader reads decrypted bytes; revoking reader denies immediately!
        let read_ok = svc1
            .read_version_blob(
                &mut tx.scoped(),
                reader,
                file_a,
                ver_a,
                BlobPurpose::Original,
            )
            .unwrap();
        assert_eq!(read_ok.expose(), orig_bytes.as_slice());
        auth.revoke_item(sc1, reader, file_a);
        assert_eq!(
            svc1.read_version_blob(
                &mut tx.scoped(),
                reader,
                file_a,
                ver_a,
                BlobPurpose::Original
            )
            .unwrap_err()
            .code,
            DriveErrorCode::NotFound
        );
        tx.commit().unwrap();
    }

    // 2. Upload identical bytes in two OTHER workspaces -> distinct blob_ids & storage_macs!
    let lease2 = UploadLease {
        op_id: OperationId(Uuid::from_u128(3001)),
        actor_id: owner,
        item_id: file_a,
        reserved_bytes: 500,
        expires_at: clock.now().plus(600),
        vault: false,
    };
    let s2_orig = svc2
        .stage_sync(
            &lease2,
            BlobPurpose::Original,
            ByteStream::from_bytes(orig_bytes.clone()),
        )
        .unwrap();
    let s3_orig = svc3
        .stage_sync(
            &lease2,
            BlobPurpose::Original,
            ByteStream::from_bytes(orig_bytes.clone()),
        )
        .unwrap();
    assert_ne!(oa.blob_id, s2_orig.blob_id);
    assert_ne!(oa.blob_id, s3_orig.blob_id);
    assert_ne!(s2_orig.blob_id, s3_orig.blob_id);
    assert_ne!(oa.storage_mac, s2_orig.storage_mac);
    assert_ne!(s2_orig.storage_mac, s3_orig.storage_mac);

    // 3. Vault upload preserves client ciphertext byte-for-byte & queues vault topic (never server index!).
    let vault_op = OperationId(Uuid::from_u128(4001));
    let vault_ver = VersionId(Uuid::from_u128(4002));
    let vault_cipher = b"CLIENT_VAULT_OPAQUE_CIPHERTEXT_BYTES_0123456789";
    {
        let mut tx = PgDriveTx::begin(&mut app, &app_v, sc1, true).unwrap();
        let res = q1
            .reserve_upload(
                &mut tx.scoped(),
                ReserveUpload {
                    actor_id: owner,
                    op_id: vault_op,
                    item_id: vault_file,
                    max_bytes: 1000,
                    lease_ttl_secs: Some(600),
                },
            )
            .unwrap();
        tx.commit().unwrap();
        let v_lease = UploadLease {
            op_id: vault_op,
            actor_id: owner,
            item_id: vault_file,
            reserved_bytes: 1000,
            expires_at: res.expires_at,
            vault: true,
        };
        let v_parts = VersionParts {
            op_id: vault_op,
            actor_id: owner,
            item_id: vault_file,
            version_id: vault_ver,
            expected_head: None,
            kind: VersionKind::Import,
            restored_from: None,
            frontier: vec![9],
            original: svc1
                .stage_sync(
                    &v_lease,
                    BlobPurpose::Original,
                    ByteStream::from_bytes(vault_cipher.as_slice()),
                )
                .unwrap(),
            snapshot: svc1
                .stage_sync(
                    &v_lease,
                    BlobPurpose::Snapshot,
                    ByteStream::from_bytes(vault_cipher.as_slice()),
                )
                .unwrap(),
            manifest: svc1
                .stage_sync(
                    &v_lease,
                    BlobPurpose::Manifest,
                    ByteStream::from_bytes(vault_cipher.as_slice()),
                )
                .unwrap(),
            projection: svc1
                .stage_sync(
                    &v_lease,
                    BlobPurpose::Projection,
                    ByteStream::from_bytes(vault_cipher.as_slice()),
                )
                .unwrap(),
        };
        let mut tx = PgDriveTx::begin(&mut app, &app_v, sc1, true).unwrap();
        svc1.finalize(&mut tx.scoped(), v_parts).unwrap();
        let read_vault = svc1
            .read_version_blob(
                &mut tx.scoped(),
                owner,
                vault_file,
                vault_ver,
                BlobPurpose::Original,
            )
            .unwrap();
        assert_eq!(read_vault.expose(), vault_cipher);
        tx.commit().unwrap();
    }

    // 4. Corrupt ciphertext in storage -> read_version_blob MUST fail!
    {
        let mut tx = PgDriveTx::begin(&mut app, &app_v, sc1, true).unwrap();
        // Find the actual committed storage_mac for oa.blob_id (one of the two concurrent racers won).
        let stored_blob_mac = {
            let (mut raw, _) = db.connect_app();
            let mut rtx = raw.transaction().unwrap();
            rtx.batch_execute("SET LOCAL ROLE maktab_drive_app")
                .unwrap();
            rtx.query_one(
                "SELECT set_config('maktab.tenant_id', $1, true), \
                        set_config('maktab.workspace_id', $2, true), \
                        set_config('maktab.region', $3, true)",
                &[
                    &sc1.tenant_id.0.to_string(),
                    &sc1.workspace_id.0.to_string(),
                    &sc1.region.as_str(),
                ],
            )
            .unwrap();
            let b: Vec<u8> = rtx
                .query_one(
                    "SELECT storage_mac FROM blobs WHERE blob_id = $1",
                    &[&oa.blob_id.as_bytes().as_slice()],
                )
                .unwrap()
                .get(0);
            maktab_protocol::drive::StorageMac::from_bytes(
                <[u8; 32]>::try_from(b.as_slice()).unwrap(),
            )
        };
        let key = svc1.keys().storage_object_key(&stored_blob_mac);
        assert!(storage.corrupt_object_byte(&key, 10));
        assert_eq!(
            svc1.read_version_blob(
                &mut tx.scoped(),
                owner,
                file_a,
                ver_a,
                BlobPurpose::Original
            )
            .unwrap_err()
            .code,
            DriveErrorCode::Conflict
        );
        // Restore byte for rest of test.
        assert!(storage.corrupt_object_byte(&key, 10));
        assert_eq!(
            svc1.read_version_blob(
                &mut tx.scoped(),
                owner,
                file_a,
                ver_a,
                BlobPurpose::Original
            )
            .unwrap()
            .expose(),
            orig_bytes.as_slice()
        );
        tx.commit().unwrap();
    }

    // 5. Purge file_a and file_b -> last reference removed -> blobs marked `deleting`,
    //    reuse rejected with generic retryable `Unavailable` (503), lost delete ack retried
    //    idempotently, used_bytes freed ONCE!
    let tree1 = DriveTreeService::new(
        auth.clone(),
        clock.clone(),
        Arc::new(OsRandom),
        svc1.keys().clone(),
    );
    let trash1 = DriveTrashService::new(
        auth.clone(),
        holds.clone(),
        purge_clock.clone(),
        Arc::new(OsRandom),
        svc1.keys().clone(),
    );
    let dl_a = {
        let mut tx = PgDriveTx::begin(&mut app, &app_v, sc1, true).unwrap();
        let dl = tree1
            .trash(
                &mut tx.scoped(),
                Trash {
                    actor_id: owner,
                    op_id: OperationId(Uuid::from_u128(5001)),
                    item_id: file_a,
                },
            )
            .unwrap();
        tx.commit().unwrap();
        dl
    };
    purge_clock.set(dl_a.unix_time());
    // Purge file_a ONLY: file_b STILL references the same 4 blobs => 0 blobs marked deleting!
    {
        let mut ptx = PgDriveTx::begin(&mut purge_conn, &purge_v, sc1, true).unwrap();
        let rep = trash1
            .purge_due(&mut ptx.scoped(), OperationId(Uuid::from_u128(5002)))
            .unwrap();
        assert_eq!(rep.purged_items, 1);
        assert!(
            rep.blobs_marked_deleting.is_empty(),
            "shared blobs still referenced by file_b must not be marked deleting"
        );
        ptx.commit().unwrap();
    }
    // Now trash and purge file_b -> last reference gone -> all 4 blobs marked deleting!
    let dl_b = {
        let mut tx = PgDriveTx::begin(&mut app, &app_v, sc1, true).unwrap();
        let dl = tree1
            .trash(
                &mut tx.scoped(),
                Trash {
                    actor_id: owner,
                    op_id: OperationId(Uuid::from_u128(5003)),
                    item_id: file_b,
                },
            )
            .unwrap();
        tx.commit().unwrap();
        dl
    };
    purge_clock.set(dl_b.unix_time());
    let deleting_blobs = {
        let mut ptx = PgDriveTx::begin(&mut purge_conn, &purge_v, sc1, true).unwrap();
        let rep = trash1
            .purge_due(&mut ptx.scoped(), OperationId(Uuid::from_u128(5004)))
            .unwrap();
        assert_eq!(rep.purged_items, 1);
        assert_eq!(rep.blobs_marked_deleting.len(), 4);
        ptx.commit().unwrap();
        rep.blobs_marked_deleting
    };

    // Attempting to reuse a `deleting` blob before GC finishes MUST return generic retryable 503
    // (`Unavailable`) externally (keeping `blob_deleting` in telemetry only).
    let file_c = ItemId(Uuid::from_u128(29));
    let op_c = OperationId(Uuid::from_u128(5005));
    {
        let mut tx = PgDriveTx::begin(&mut app, &app_v, sc1, true).unwrap();
        tree1
            .create_item(
                &mut tx.scoped(),
                CreateItem {
                    actor_id: owner,
                    op_id: op_c,
                    item_id: file_c,
                    parent_id: root_id,
                    kind: ItemKind::Nosos,
                    name: String::from("c.docx"),
                    vault: false,
                },
            )
            .unwrap();
        let res = q1
            .reserve_upload(
                &mut tx.scoped(),
                ReserveUpload {
                    actor_id: owner,
                    op_id: op_c,
                    item_id: file_c,
                    max_bytes: 500,
                    lease_ttl_secs: Some(600),
                },
            )
            .unwrap();
        tx.commit().unwrap();

        let lease_c = UploadLease {
            op_id: op_c,
            actor_id: owner,
            item_id: file_c,
            reserved_bytes: 500,
            expires_at: res.expires_at,
            vault: false,
        };
        let (oc, sc_b, mc, pc) = stage_all(&svc1, &lease_c);
        let parts_c = VersionParts {
            op_id: op_c,
            actor_id: owner,
            item_id: file_c,
            version_id: VersionId(Uuid::from_u128(5006)),
            expected_head: None,
            kind: VersionKind::Import,
            restored_from: None,
            frontier: vec![1],
            original: oc,
            snapshot: sc_b,
            manifest: mc,
            projection: pc,
        };
        let mut tx = PgDriveTx::begin(&mut app, &app_v, sc1, true).unwrap();
        let err = svc1.finalize(&mut tx.scoped(), parts_c).unwrap_err();
        assert_eq!(err.code, DriveErrorCode::Unavailable);
        assert_eq!(err.http_status(), 503);
    }

    // Expire op_c so its reservation is released before counter reconciliation.
    clock.advance(601);
    {
        let mut tx = PgDriveTx::begin(&mut app, &app_v, sc1, true).unwrap();
        let _ = q1.reap_expired(&mut tx.scoped()).unwrap();
        tx.commit().unwrap();
    }

    // Simulate lost deletion acknowledgement on first deleting blob, retry, confirm freed strictly once!
    let mut freed_total = 0i64;
    for (idx, blob_id) in deleting_blobs.iter().enumerate() {
        let storage_mac = {
            let mut rtx = purge_conn.transaction().unwrap();
            rtx.batch_execute("SET LOCAL ROLE maktab_drive_purge")
                .unwrap();
            rtx.query_one(
                "SELECT set_config('maktab.tenant_id', $1, true), \
                        set_config('maktab.workspace_id', $2, true), \
                        set_config('maktab.region', $3, true)",
                &[
                    &sc1.tenant_id.0.to_string(),
                    &sc1.workspace_id.0.to_string(),
                    &sc1.region.as_str(),
                ],
            )
            .unwrap();
            let row = rtx
                .query_one(
                    "SELECT storage_mac, state FROM blobs WHERE blob_id = $1",
                    &[&blob_id.as_bytes().as_slice()],
                )
                .unwrap();
            let st: String = row.get(1);
            assert_eq!(BlobState::from_code(&st), Some(BlobState::Deleting));
            let bytes: Vec<u8> = row.get(0);
            maktab_protocol::drive::StorageMac::from_bytes(
                <[u8; 32]>::try_from(bytes.as_slice()).unwrap(),
            )
        };
        if idx == 0 {
            storage.fail_next_delete_ack();
            // First attempt loses ack (returns Unavailable even though object was removed).
            assert_eq!(
                svc1.delete_storage_object(&storage_mac).unwrap_err().code,
                DriveErrorCode::Unavailable
            );
            // Retry succeeds idempotently!
            assert!(!svc1.delete_storage_object(&storage_mac).unwrap());
        } else {
            let _ = svc1.delete_storage_object(&storage_mac).unwrap();
        }
        let mut ptx = PgDriveTx::begin(&mut purge_conn, &purge_v, sc1, true).unwrap();
        let freed = svc1
            .confirm_blob_deleted(&mut ptx.scoped(), *blob_id)
            .unwrap()
            .expect("first confirm must free used_bytes");
        freed_total += freed;
        // Replaying confirm_blob_deleted frees 0 (strictly once!).
        assert_eq!(
            svc1.confirm_blob_deleted(&mut ptx.scoped(), *blob_id)
                .unwrap(),
            None
        );
        ptx.commit().unwrap();
    }
    assert_eq!(freed_total, total_unique as i64);

    // Advance past max_upload_lease + skew so abandoned staged objects from parts_b/op_c are aged,
    // THEN open a fresh upload `op_open` (remains state='open') to prove:
    //   (a) grace_period_secs < max_upload_lease + ORPHAN_GRACE_SKEW_SECS is rejected (InvalidInput)
    //   (b) valid grace period sweeps aged orphans even while `op_open` is open, without touching
    //       `op_open`'s staged key!
    let min_grace = maktab_protocol::drive::DEFAULT_UPLOAD_LEASE_SECS + ORPHAN_GRACE_SKEW_SECS;
    clock.advance(min_grace + 100);
    let op_open = OperationId(Uuid::from_u128(5099));
    let open_staged_key = {
        let mut tx = PgDriveTx::begin(&mut app, &app_v, sc1, true).unwrap();
        let res = q1
            .reserve_upload(
                &mut tx.scoped(),
                ReserveUpload {
                    actor_id: owner,
                    op_id: op_open,
                    item_id: file_c,
                    max_bytes: 500,
                    lease_ttl_secs: Some(3600),
                },
            )
            .unwrap();
        tx.commit().unwrap();
        let open_lease = UploadLease {
            op_id: op_open,
            actor_id: owner,
            item_id: file_c,
            reserved_bytes: 500,
            expires_at: res.expires_at,
            vault: false,
        };
        let staged = svc1
            .stage_sync(
                &open_lease,
                BlobPurpose::Original,
                ByteStream::from_bytes(b"in-flight-open-upload-payload".as_slice()),
            )
            .unwrap();
        svc1.keys().storage_object_key(&staged.storage_mac)
    };
    let mut excluded_open = BTreeSet::new();
    excluded_open.insert(open_staged_key.clone());

    {
        let mut ptx = PgDriveTx::begin(&mut purge_conn, &purge_v, sc1, true).unwrap();
        let recon = q1.reconcile_counters(&mut ptx.scoped(), false).unwrap();
        assert!(recon.is_consistent());
        assert_eq!(
            recon.recorded_used,
            (vault_cipher.len() * 4) as i64,
            "only vault_file's 4 blobs remain charged"
        );
        assert_eq!(recon.recorded_reserved, 500, "op_open is still open");
        assert_eq!(
            svc1.find_orphan_storage_keys(&mut ptx.scoped(), min_grace - 1, &excluded_open)
                .unwrap_err()
                .code,
            DriveErrorCode::InvalidInput,
            "orphan sweep must reject grace_period_secs < max_upload_lease + skew"
        );
        let orphans = svc1
            .find_orphan_storage_keys(&mut ptx.scoped(), min_grace, &excluded_open)
            .unwrap();
        assert!(
            !orphans.is_empty(),
            "orphan sweep must not early-return while an unrelated upload is open"
        );
        assert!(
            !orphans.contains(&open_staged_key),
            "in-flight open upload key in excluded_open_keys must be preserved"
        );
        ptx.commit().unwrap();
        let deleted = svc1.delete_orphan_keys(&orphans).unwrap();
        assert_eq!(deleted, orphans.len());
    }
}
