//! S04-02 migration tests against a real PostgreSQL 16 (`DATABASE_URL`).
//!
//! Applies `0401_identity.sql` and `0402_devices.sql` to a fresh database, then exercises
//! the restricted functions through a runtime login provisioned as the platform requires:
//! `LOGIN NOINHERIT NOSUPERUSER NOBYPASSRLS`, owning nothing, granted only `maktab_app`
//! `WITH INHERIT FALSE, SET TRUE`. Every connection passes the role posture check before
//! use and every application transaction starts with `SET LOCAL ROLE maktab_app` and a
//! pinned `search_path` ([`maktab_server::db`]). Covered: refresh rotation and reuse,
//! sign-in racing removal, device removal (including with an expired transaction present),
//! tenant binding, replay reservation, poll claims, upstream-sid revocation and retention,
//! sequentially and concurrently.
//!
//! When `MAKTAB_REQUIRE_POSTGRES=1` (Linux CI) a missing `DATABASE_URL` fails the tests;
//! elsewhere they are skipped.

#![cfg(not(target_arch = "wasm32"))]

use maktab_crypto::{OsRandom, SecureRandom};
use maktab_server::db::{
    RolePosture, RolePostureError, APP_SERVICE_ROLE, BEGIN_APP_TRANSACTION_SQL,
    RUNTIME_ROLE_POSTURE_SQL,
};
use maktab_server::NATIVE_MIGRATION_SQL;
use postgres::{Client, NoTls, Transaction};
use std::sync::{Arc, Barrier, Mutex, OnceLock};
use uuid::Uuid;

const IDENTITY_SQL: &str = include_str!("../migrations/0401_identity.sql");
const LOGIN_ROLE: &str = "maktab_test_native_login";
/// A misprovisioned login (inheriting membership) that the posture check must refuse.
const INHERITING_LOGIN: &str = "maktab_test_native_inheriting";
const ISSUER: &str = "https://auth.qa.hamzalabs.dev";

/// Login password generated at runtime for this test process.
fn login_pass() -> &'static str {
    static PASS: OnceLock<String> = OnceLock::new();
    PASS.get_or_init(|| {
        let bytes = OsRandom.generate(24).expect("random password");
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    })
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

fn with_db_name(base_url: &str, db_name: &str) -> String {
    let (prefix, _) = base_url.rsplit_once('/').expect("DATABASE_URL has /dbname");
    format!("{prefix}/{db_name}")
}

fn login_url(base_url: &str, db_name: &str) -> String {
    role_url(base_url, db_name, LOGIN_ROLE)
}

fn role_url(base_url: &str, db_name: &str, role: &str) -> String {
    let rest = base_url
        .strip_prefix("postgres://")
        .or_else(|| base_url.strip_prefix("postgresql://"))
        .expect("postgres:// URL");
    let (_, host_and_db) = rest.split_once('@').expect("URL has credentials");
    let (host_port, _) = host_and_db.rsplit_once('/').expect("URL has /dbname");
    format!("postgres://{role}:{}@{host_port}/{db_name}", login_pass())
}

struct TestDb {
    admin_url: String,
    db_name: String,
    db_url: String,
    app_url: String,
    inheriting_url: String,
}

impl TestDb {
    fn create(suffix: &str) -> Option<Self> {
        static SETUP: OnceLock<Mutex<()>> = OnceLock::new();
        let _guard = SETUP
            .get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let base_url = base_database_url()?;
        let db_name = format!("maktab_s04_02_{suffix}");
        let mut admin = Client::connect(&base_url, NoTls).expect("connect admin");
        admin
            .batch_execute(&format!("DROP DATABASE IF EXISTS {db_name} WITH (FORCE)"))
            .unwrap();
        admin
            .batch_execute(&format!("CREATE DATABASE {db_name}"))
            .unwrap();
        let db_url = with_db_name(&base_url, &db_name);
        let mut migrator = Client::connect(&db_url, NoTls).expect("connect test db");
        migrator
            .batch_execute(IDENTITY_SQL)
            .expect("apply 0401_identity.sql");
        migrator
            .batch_execute(NATIVE_MIGRATION_SQL)
            .expect("apply 0402_devices.sql");
        migrator
            .batch_execute(&format!(
                "DO $$ BEGIN \
                     IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = '{LOGIN_ROLE}') THEN \
                         CREATE ROLE {LOGIN_ROLE} LOGIN NOINHERIT NOSUPERUSER NOBYPASSRLS; \
                     END IF; \
                     IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = '{INHERITING_LOGIN}') THEN \
                         CREATE ROLE {INHERITING_LOGIN} LOGIN NOSUPERUSER NOBYPASSRLS; \
                     END IF; \
                 END $$; \
                 ALTER ROLE {LOGIN_ROLE} NOINHERIT NOBYPASSRLS PASSWORD '{password}'; \
                 GRANT maktab_app TO {LOGIN_ROLE} WITH INHERIT FALSE, SET TRUE; \
                 GRANT CONNECT ON DATABASE {db_name} TO {LOGIN_ROLE}; \
                 ALTER ROLE {INHERITING_LOGIN} PASSWORD '{password}'; \
                 GRANT maktab_app TO {INHERITING_LOGIN} WITH INHERIT TRUE, SET TRUE; \
                 GRANT CONNECT ON DATABASE {db_name} TO {INHERITING_LOGIN};",
                password = login_pass()
            ))
            .expect("runtime login roles");
        Some(Self {
            app_url: login_url(&base_url, &db_name),
            inheriting_url: role_url(&base_url, &db_name, INHERITING_LOGIN),
            admin_url: base_url,
            db_name,
            db_url,
        })
    }

    fn admin(&self) -> Client {
        Client::connect(&self.db_url, NoTls).expect("connect admin")
    }

    /// A pooled runtime connection: refused unless the login passes the posture check.
    fn app(&self) -> Client {
        connect_runtime(&self.app_url)
    }
}

fn posture_for(client: &mut Client, service_role: &str) -> RolePosture {
    let row = client
        .query_one(RUNTIME_ROLE_POSTURE_SQL, &[&service_role])
        .unwrap();
    RolePosture {
        login_privileged: row.get(0),
        login_inherits: row.get(1),
        member_of: row.get(2),
        disallowed_grants: row.get(3),
        direct_grants: row.get(4),
        login_owns: row.get(5),
        service_privileged: row.get(6),
        service_memberships: row.get(7),
        service_owns: row.get(8),
    }
}

fn posture(client: &mut Client) -> RolePosture {
    posture_for(client, APP_SERVICE_ROLE)
}

/// What the pool does before handing out a connection.
fn connect_runtime(url: &str) -> Client {
    let mut client = Client::connect(url, NoTls).expect("connect as runtime login");
    posture(&mut client)
        .verify(APP_SERVICE_ROLE)
        .expect("runtime login role posture");
    client
}

/// One application transaction: `SET LOCAL ROLE maktab_app`, then the pinned search path.
fn app_tx(client: &mut Client) -> Transaction<'_> {
    let mut tx = client.transaction().unwrap();
    tx.batch_execute(BEGIN_APP_TRANSACTION_SQL).unwrap();
    tx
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

fn bytes32(seed: u8) -> Vec<u8> {
    let mut value = vec![seed; 32];
    value[0] = 0xA5;
    value
}

/// One tenant, member, active device, live family and first refresh digest.
struct Seed {
    tenant: Uuid,
    device: Uuid,
    family: Uuid,
    jkt: Vec<u8>,
    sid_mac: Vec<u8>,
    refresh: Vec<u8>,
}

fn seed(db: &TestDb, tenant_seed: u128) -> Seed {
    let tenant = Uuid::from_u128(tenant_seed);
    let actor = Uuid::from_u128(tenant_seed + 1);
    let device = Uuid::from_u128(tenant_seed + 2);
    let family = Uuid::from_u128(tenant_seed + 3);
    let tag = (tenant_seed % 200) as u8;
    let jkt = bytes32(tag);
    let sid_mac = bytes32(tag.wrapping_add(1));
    let refresh = bytes32(tag.wrapping_add(2));
    let mut admin = db.admin();
    admin
        .execute(
            "INSERT INTO org_identity_bindings \
                 (tenant_id, org_handle, region, environment, identity_mode, binding_ver, enabled) \
             VALUES ($1, $2, 'eu', 'qa', 'default_hamza_sso', 1, true)",
            &[&tenant, &format!("org-{tenant_seed}")],
        )
        .unwrap();
    admin
        .execute(
            "INSERT INTO identities (id, iss, sub) VALUES ($1, $2, $3)",
            &[&actor, &ISSUER, &format!("subject-{tenant_seed}")],
        )
        .unwrap();
    admin
        .execute(
            "INSERT INTO org_members (tenant_id, actor_id, role, status) \
             VALUES ($1, $2, 'member', 'active')",
            &[&tenant, &actor],
        )
        .unwrap();

    // Tenant rows are written by the non-owner application role under RLS; families only
    // through auth_insert_family.
    let mut app = db.app();
    let mut tx = app_tx(&mut app);
    bind(&mut tx, tenant);
    tx.execute(
        "INSERT INTO devices (tenant_id, actor_id, device_id, jkt, client, status) \
         VALUES ($1, $2, $3, $4, 1, 'active')",
        &[&tenant, &actor, &device, &jkt],
    )
    .unwrap();
    assert!(insert_family(
        &mut tx, tenant, family, device, &sid_mac, &jkt, &refresh
    ));
    tx.commit().unwrap();
    Seed {
        tenant,
        device,
        family,
        jkt,
        sid_mac,
        refresh,
    }
}

fn bind(tx: &mut Transaction<'_>, tenant: Uuid) {
    tx.query_one(
        "SELECT pg_catalog.set_config('maktab.tenant_id', $1, true)",
        &[&tenant.to_string()],
    )
    .unwrap();
}

/// `auth_insert_family` for a new family and its first refresh digest.
fn insert_family(
    tx: &mut Transaction<'_>,
    tenant: Uuid,
    family: Uuid,
    device: Uuid,
    sid_mac: &[u8],
    jkt: &[u8],
    refresh: &[u8],
) -> bool {
    tx.query_one(
        "SELECT auth_insert_family($1, $2, $3, $4, $5, 1, 4::smallint, now(), \
             now() + interval '30 days', NULL, $6, now() + interval '1 day')",
        &[&tenant, &family, &device, &sid_mac, &jkt, &refresh],
    )
    .unwrap()
    .get(0)
}

/// Insert a native transaction for `jkt` with the given age and lifetime (seconds).
fn insert_tx(db: &TestDb, seed: &Seed, id: Uuid, age_secs: i32, lifetime_secs: i32) {
    let mut app = db.app();
    let mut tx = app_tx(&mut app);
    bind(&mut tx, seed.tenant);
    tx.execute(
        "INSERT INTO native_tx (id, tenant_id, region, client, client_id, issuer, \
             redirect_kind, redirect_port, challenge, nonce_hash, state_mac, jkt, \
             binding_ver, created_at, expires_at) \
         VALUES ($1, $2, 'eu', 1, 'maktab-desktop-test', $3, 1, 49152, \
             repeat('A', 43), $4, $5, $6, 1, \
             now() - make_interval(secs => $7), \
             now() - make_interval(secs => $7) + make_interval(secs => $8))",
        &[
            &id,
            &seed.tenant,
            &ISSUER,
            &bytes32(7),
            &bytes32(8),
            &seed.jkt,
            &f64::from(age_secs),
            &f64::from(lifetime_secs),
        ],
    )
    .unwrap();
    tx.commit().unwrap();
}

fn rotate(client: &mut Client, presented: &[u8], jkt: &[u8], successor: &[u8]) -> String {
    let mut tx = app_tx(client);
    let outcome = tx
        .query_one(
            "SELECT auth_rotate_refresh($1, $2, $3)",
            &[&presented, &jkt, &successor],
        )
        .unwrap()
        .get(0);
    tx.commit().unwrap();
    outcome
}

fn revoke(client: &mut Client, bound_tenant: Uuid, tenant: Uuid, device: Uuid) -> Vec<Uuid> {
    let mut tx = app_tx(client);
    bind(&mut tx, bound_tenant);
    let rows = tx
        .query(
            "SELECT * FROM auth_revoke_device($1, $2)",
            &[&tenant, &device],
        )
        .unwrap();
    tx.commit().unwrap();
    rows.iter().map(|row| row.get(0)).collect()
}

fn family_revoked(db: &TestDb, family: Uuid) -> bool {
    db.admin()
        .query_one(
            "SELECT revoked_at IS NOT NULL FROM grant_families WHERE id = $1",
            &[&family],
        )
        .unwrap()
        .get(0)
}

#[test]
fn rotation_spends_once_and_reuse_revokes_the_family() {
    let Some(db) = TestDb::create("rotate") else {
        return;
    };
    let seed = seed(&db, 0x1000);
    let mut app = db.app();
    // A foreign key changes nothing.
    assert_eq!(
        rotate(&mut app, &seed.refresh, &bytes32(99), &bytes32(98)),
        "invalid"
    );
    assert!(!family_revoked(&db, seed.family));
    assert_eq!(
        rotate(&mut app, &seed.refresh, &seed.jkt, &bytes32(50)),
        "rotated"
    );
    assert_eq!(
        rotate(&mut app, &bytes32(50), &seed.jkt, &bytes32(51)),
        "rotated"
    );
    assert_eq!(
        rotate(&mut app, &seed.refresh, &seed.jkt, &bytes32(52)),
        "reused"
    );
    assert!(family_revoked(&db, seed.family));
    assert_eq!(
        rotate(&mut app, &bytes32(51), &seed.jkt, &bytes32(53)),
        "invalid"
    );
    // The application role cannot read another tenant's rows or raw tables unscoped.
    let mut tx = app_tx(&mut app);
    let unscoped: i64 = tx
        .query_one("SELECT count(*) FROM grant_families", &[])
        .unwrap()
        .get(0);
    assert_eq!(unscoped, 0);
    tx.commit().unwrap();
}

#[test]
fn concurrent_rotation_yields_exactly_one_successor() {
    let Some(db) = TestDb::create("race") else {
        return;
    };
    let seed = Arc::new(seed(&db, 0x2000));
    let workers = 8;
    let barrier = Arc::new(Barrier::new(workers));
    let handles: Vec<_> = (0..workers)
        .map(|index| {
            let url = db.app_url.clone();
            let barrier = barrier.clone();
            let seed = seed.clone();
            std::thread::spawn(move || {
                let mut client = connect_runtime(&url);
                barrier.wait();
                rotate(
                    &mut client,
                    &seed.refresh,
                    &seed.jkt,
                    &bytes32(100 + index as u8),
                )
            })
        })
        .collect();
    let outcomes: Vec<String> = handles
        .into_iter()
        .map(|handle| handle.join().unwrap())
        .collect();
    assert_eq!(outcomes.iter().filter(|o| *o == "rotated").count(), 1);
    assert!(outcomes.iter().any(|o| o == "reused"));
    assert!(outcomes
        .iter()
        .all(|o| o == "rotated" || o == "reused" || o == "invalid"));
    assert!(family_revoked(&db, seed.family));
    let successors: i64 = db
        .admin()
        .query_one(
            "SELECT count(*) FROM refreshes WHERE family_id = $1 AND generation = 1",
            &[&seed.family],
        )
        .unwrap()
        .get(0);
    assert_eq!(successors, 1);
}

#[test]
fn removal_succeeds_with_an_expired_transaction_and_is_tenant_bound() {
    let Some(db) = TestDb::create("revoke") else {
        return;
    };
    let seed = seed(&db, 0x3000);
    let other = seed_other_tenant(&db);
    let expired = Uuid::from_u128(0x3100);
    let live = Uuid::from_u128(0x3101);
    insert_tx(&db, &seed, expired, 600, 300);
    insert_tx(&db, &seed, live, 0, 300);
    let mut app = db.app();

    // Bound to another tenant: nothing happens.
    assert!(revoke(&mut app, other, seed.tenant, seed.device).is_empty());
    let status: String = db
        .admin()
        .query_one(
            "SELECT status FROM devices WHERE device_id = $1",
            &[&seed.device],
        )
        .unwrap()
        .get(0);
    assert_eq!(status, "active");

    assert_eq!(
        revoke(&mut app, seed.tenant, seed.tenant, seed.device),
        vec![seed.family]
    );
    let mut admin = db.admin();
    let used = |admin: &mut Client, id: Uuid| -> bool {
        admin
            .query_one(
                "SELECT used_at IS NOT NULL FROM native_tx WHERE id = $1",
                &[&id],
            )
            .unwrap()
            .get(0)
    };
    assert!(!used(&mut admin, expired));
    assert!(used(&mut admin, live));
    assert!(family_revoked(&db, seed.family));
    assert_eq!(
        rotate(&mut app, &seed.refresh, &seed.jkt, &bytes32(60)),
        "invalid"
    );
    // Idempotent.
    assert_eq!(
        revoke(&mut app, seed.tenant, seed.tenant, seed.device),
        vec![seed.family]
    );
}

fn seed_other_tenant(db: &TestDb) -> Uuid {
    let tenant = Uuid::from_u128(0x9000);
    db.admin()
        .execute(
            "INSERT INTO org_identity_bindings \
                 (tenant_id, org_handle, region, environment, identity_mode, binding_ver, enabled) \
             VALUES ($1, 'other-org', 'eu', 'qa', 'default_hamza_sso', 1, true)",
            &[&tenant],
        )
        .unwrap();
    tenant
}

#[test]
fn rotation_and_removal_race_without_deadlock() {
    let Some(db) = TestDb::create("lockorder") else {
        return;
    };
    for round in 0..10u128 {
        let seed = Arc::new(seed(&db, 0x4000 + round * 16));
        let barrier = Arc::new(Barrier::new(2));
        let rotator = {
            let url = db.app_url.clone();
            let barrier = barrier.clone();
            let seed = seed.clone();
            std::thread::spawn(move || {
                let mut client = connect_runtime(&url);
                barrier.wait();
                rotate(&mut client, &seed.refresh, &seed.jkt, &bytes32(200))
            })
        };
        let remover = {
            let url = db.app_url.clone();
            let barrier = barrier.clone();
            let seed = seed.clone();
            std::thread::spawn(move || {
                let mut client = connect_runtime(&url);
                barrier.wait();
                revoke(&mut client, seed.tenant, seed.tenant, seed.device)
            })
        };
        let rotated = rotator.join().expect("rotation finished without deadlock");
        let revoked = remover.join().expect("removal finished without deadlock");
        assert!(rotated == "rotated" || rotated == "invalid");
        assert_eq!(revoked, vec![seed.family]);
        assert!(family_revoked(&db, seed.family));
        db.admin()
            .execute(
                "DELETE FROM refreshes WHERE handle_mac = $1",
                &[&bytes32(200)],
            )
            .unwrap();
    }
}

#[test]
fn replay_reservation_is_atomic_and_poll_claims_are_exclusive() {
    let Some(db) = TestDb::create("replay") else {
        return;
    };
    let seed = Arc::new(seed(&db, 0x5000));
    let workers = 8;
    let barrier = Arc::new(Barrier::new(workers));
    let handles: Vec<_> = (0..workers)
        .map(|_| {
            let url = db.app_url.clone();
            let barrier = barrier.clone();
            let seed = seed.clone();
            std::thread::spawn(move || {
                let mut client = connect_runtime(&url);
                barrier.wait();
                let mut tx = app_tx(&mut client);
                let fresh = tx
                    .query_one(
                        "SELECT auth_reserve_dpop_jti($1, $2)",
                        &[&seed.jkt, &bytes32(77)],
                    )
                    .unwrap()
                    .get::<_, bool>(0);
                tx.commit().unwrap();
                fresh
            })
        })
        .collect();
    let fresh = handles
        .into_iter()
        .map(|handle| handle.join().unwrap())
        .filter(|fresh| *fresh)
        .count();
    assert_eq!(fresh, 1);

    // Device-code transaction due now: exactly one poll claims the slot.
    let tx_id = Uuid::from_u128(0x5100);
    {
        let mut app = db.app();
        let mut tx = app_tx(&mut app);
        bind(&mut tx, seed.tenant);
        tx.execute(
            "INSERT INTO native_tx (id, tenant_id, region, client, client_id, issuer, jkt, \
                 binding_ver, device_code_box, poll_interval, next_poll, expires_at) \
             VALUES ($1, $2, 'eu', 1, 'maktab-desktop-test', $3, $4, 1, $5, 5, \
                 now() - interval '1 second', now() + interval '10 minutes')",
            &[&tx_id, &seed.tenant, &ISSUER, &seed.jkt, &vec![1u8; 64]],
        )
        .unwrap();
        tx.commit().unwrap();
    }
    let barrier = Arc::new(Barrier::new(workers));
    let handles: Vec<_> = (0..workers)
        .map(|_| {
            let url = db.app_url.clone();
            let barrier = barrier.clone();
            let jkt = seed.jkt.clone();
            std::thread::spawn(move || {
                let mut client = connect_runtime(&url);
                barrier.wait();
                let mut tx = app_tx(&mut client);
                let claimed = tx
                    .query_one("SELECT auth_claim_device_poll($1, $2)", &[&tx_id, &jkt])
                    .unwrap()
                    .get::<_, bool>(0);
                tx.commit().unwrap();
                claimed
            })
        })
        .collect();
    let claimed = handles
        .into_iter()
        .map(|handle| handle.join().unwrap())
        .filter(|claimed| *claimed)
        .count();
    assert_eq!(claimed, 1);
    let mut app = db.app();
    let mut tx = app_tx(&mut app);
    let other_key: bool = tx
        .query_one(
            "SELECT auth_claim_device_poll($1, $2)",
            &[&tx_id, &bytes32(99)],
        )
        .unwrap()
        .get(0);
    assert!(!other_key);
    tx.commit().unwrap();
}

#[test]
fn upstream_sid_logout_and_retention() {
    let Some(db) = TestDb::create("purge") else {
        return;
    };
    let seed = seed(&db, 0x6000);
    let mut app = db.app();
    let mut tx = app_tx(&mut app);
    let revoked: Vec<Uuid> = tx
        .query(
            "SELECT * FROM auth_revoke_families_for_sid($1)",
            &[&seed.sid_mac],
        )
        .unwrap()
        .iter()
        .map(|row| row.get(0))
        .collect();
    tx.commit().unwrap();
    assert_eq!(revoked, vec![seed.family]);
    assert!(family_revoked(&db, seed.family));

    let mut admin = db.admin();
    // Revoked more than 90 days ago, expired transactions and replay rows go.
    admin
        .execute(
            "UPDATE grant_families SET revoked_at = now() - interval '91 days' WHERE id = $1",
            &[&seed.family],
        )
        .unwrap();
    insert_tx(&db, &seed, Uuid::from_u128(0x6100), 3 * 3600, 300);
    insert_tx(&db, &seed, Uuid::from_u128(0x6101), 0, 300);
    admin
        .execute(
            "INSERT INTO dpop_replay (jkt, jti_hash, expires_at) \
             VALUES ($1, $2, now() - interval '1 minute')",
            &[&seed.jkt, &bytes32(5)],
        )
        .unwrap();
    // Executed as the non-owner app login: maktab_app cannot call it directly.
    {
        let mut tx = app_tx(&mut app);
        assert!(tx
            .execute("SELECT auth_purge_native_expired()", &[])
            .is_err());
    }
    admin
        .execute("SELECT auth_purge_native_expired()", &[])
        .unwrap();
    let count =
        |admin: &mut Client, sql: &str| -> i64 { admin.query_one(sql, &[]).unwrap().get(0) };
    assert_eq!(count(&mut admin, "SELECT count(*) FROM grant_families"), 0);
    assert_eq!(count(&mut admin, "SELECT count(*) FROM refreshes"), 0);
    assert_eq!(count(&mut admin, "SELECT count(*) FROM native_tx"), 1);
    assert_eq!(count(&mut admin, "SELECT count(*) FROM dpop_replay"), 0);
}

#[test]
fn runtime_login_holds_nothing_outside_an_app_transaction() {
    let Some(db) = TestDb::create("posture") else {
        return;
    };
    let seed = seed(&db, 0x7000);
    let mut app = db.app();
    // NOINHERIT and granted WITH INHERIT FALSE: the bare login has no table or function
    // privileges of maktab_app.
    assert!(app
        .query_one("SELECT count(*) FROM grant_families", &[])
        .is_err());
    assert!(app
        .query_one(
            "SELECT auth_rotate_refresh($1, $2, $3)",
            &[&seed.refresh, &seed.jkt, &bytes32(40)],
        )
        .is_err());
    // SET LOCAL ROLE ends with the transaction, and so does the pinned search path.
    {
        let mut tx = app_tx(&mut app);
        let (role, path): (String, String) = {
            let row = tx
                .query_one(
                    "SELECT current_user::text, current_setting('search_path')",
                    &[],
                )
                .unwrap();
            (row.get(0), row.get(1))
        };
        assert_eq!(role, "maktab_app");
        assert_eq!(path, "pg_catalog, public, pg_temp");
        tx.commit().unwrap();
    }
    let role: String = app
        .query_one("SELECT current_user::text", &[])
        .unwrap()
        .get(0);
    assert_eq!(role, LOGIN_ROLE);
    // Direct writes of families or refresh digests are not granted; only the function.
    let mut tx = app_tx(&mut app);
    bind(&mut tx, seed.tenant);
    assert!(tx
        .execute(
            "INSERT INTO refreshes (handle_mac, family_id, generation, idle_until) \
             VALUES ($1, $2, 1, now() + interval '1 day')",
            &[&bytes32(41), &seed.family],
        )
        .is_err());
    drop(tx);

    // The pool refuses a login whose membership inherits.
    let mut inheriting = Client::connect(&db.inheriting_url, NoTls).unwrap();
    assert_eq!(
        posture(&mut inheriting).verify(APP_SERVICE_ROLE),
        Err(RolePostureError::Inherits)
    );
}

/// Provision a throwaway NOINHERIT login, adjust it with `setup` (run as the migrator,
/// `{login}` replaced by its name) and return a connection as that login.
fn case_login(db: &TestDb, login: &str, setup: &str) -> Client {
    let base_url = base_database_url().expect("DATABASE_URL");
    db.admin()
        .batch_execute(&format!(
            "DO $$ BEGIN \
                 IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = '{login}') THEN \
                     CREATE ROLE {login} LOGIN NOINHERIT NOSUPERUSER NOBYPASSRLS; \
                 END IF; \
             END $$; \
             ALTER ROLE {login} PASSWORD '{password}'; \
             GRANT CONNECT ON DATABASE {db_name} TO {login}; \
             {setup}",
            password = login_pass(),
            db_name = db.db_name,
            setup = setup.replace("{login}", login),
        ))
        .expect("case login");
    Client::connect(&role_url(&base_url, &db.db_name, login), NoTls).expect("connect case login")
}

#[test]
fn posture_check_refuses_misprovisioned_roles() {
    let Some(db) = TestDb::create("roles") else {
        return;
    };
    let proper = "GRANT maktab_app TO {login} WITH INHERIT FALSE, SET TRUE;";
    let refused = |client: &mut Client| posture(client).verify(APP_SERVICE_ROLE);

    // Membership only through an intermediate role.
    let mut client = case_login(
        &db,
        "maktab_test_case_via_mid",
        "DO $$ BEGIN \
             IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'maktab_test_case_mid') THEN \
                 CREATE ROLE maktab_test_case_mid NOLOGIN NOINHERIT; \
             END IF; \
         END $$; \
         GRANT maktab_app TO maktab_test_case_mid WITH INHERIT FALSE, SET TRUE; \
         GRANT maktab_test_case_mid TO {login} WITH INHERIT FALSE, SET TRUE;",
    );
    assert_eq!(refused(&mut client), Err(RolePostureError::Membership));

    // A second role next to maktab_app.
    let mut client = case_login(
        &db,
        "maktab_test_case_read_all",
        "DO $$ BEGIN \
             IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'maktab_test_case_extra') THEN \
                 CREATE ROLE maktab_test_case_extra NOLOGIN NOINHERIT; \
             END IF; \
         END $$; \
         GRANT maktab_app TO {login} WITH INHERIT FALSE, SET TRUE; \
         GRANT maktab_test_case_extra TO {login} WITH INHERIT FALSE, SET TRUE;",
    );
    assert_eq!(refused(&mut client), Err(RolePostureError::Membership));

    // Owning a table outside public still counts.
    let mut client = case_login(
        &db,
        "maktab_test_case_owner",
        &format!(
            "{proper} CREATE SCHEMA IF NOT EXISTS case_other; \
             CREATE TABLE IF NOT EXISTS case_other.owned (id integer); \
             DO $$ BEGIN \
                 IF NOT (SELECT rolsuper FROM pg_catalog.pg_roles WHERE rolname = current_user) THEN \
                     EXECUTE format('GRANT {{login}} TO %I WITH INHERIT FALSE, SET TRUE', current_user); \
                     GRANT CREATE ON SCHEMA case_other TO {{login}}; \
                 END IF; \
             END $$; \
             ALTER TABLE case_other.owned OWNER TO {{login}}; \
             DO $$ BEGIN \
                 IF NOT (SELECT rolsuper FROM pg_catalog.pg_roles WHERE rolname = current_user) THEN \
                     REVOKE CREATE ON SCHEMA case_other FROM {{login}}; \
                     EXECUTE format('REVOKE {{login}} FROM %I GRANTED BY %I', current_user, current_user); \
                 END IF; \
             END $$;"
        ),
    );
    assert_eq!(refused(&mut client), Err(RolePostureError::Owner));

    // CREATEDB is a privileged login.
    let mut client = case_login(
        &db,
        "maktab_test_case_createdb",
        &format!("{proper} ALTER ROLE {{login}} CREATEDB;"),
    );
    assert_eq!(refused(&mut client), Err(RolePostureError::Privileged));

    // So is REPLICATION. Only a superuser can grant it here, so a job that runs as the
    // non-superuser owner leaves this case to the job that runs as a superuser.
    let superuser: bool = db
        .admin()
        .query_one(
            "SELECT rolsuper FROM pg_catalog.pg_roles WHERE rolname = current_user",
            &[],
        )
        .expect("migrator role")
        .get(0);
    if superuser {
        let mut client = case_login(
            &db,
            "maktab_test_case_replication",
            &format!("{proper} ALTER ROLE {{login}} REPLICATION;"),
        );
        assert_eq!(refused(&mut client), Err(RolePostureError::Privileged));
    }

    // A privilege granted to the login directly.
    let mut client = case_login(
        &db,
        "maktab_test_case_direct",
        &format!("{proper} GRANT SELECT ON devices TO {{login}};"),
    );
    assert_eq!(refused(&mut client), Err(RolePostureError::DirectGrant));

    // ADMIN on the service membership.
    let mut client = case_login(
        &db,
        "maktab_test_case_admin",
        "GRANT maktab_app TO {login} WITH INHERIT FALSE, SET TRUE, ADMIN TRUE;",
    );
    assert_eq!(refused(&mut client), Err(RolePostureError::Inherits));

    // A service role with BYPASSRLS (a stand-in, so the shared maktab_app is untouched).
    let service = "maktab_test_case_bypass_service";
    let mut client = case_login(
        &db,
        "maktab_test_case_bypass_login",
        &format!(
            "DO $$ BEGIN \
                 IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = '{service}') THEN \
                     CREATE ROLE {service} NOLOGIN NOINHERIT BYPASSRLS; \
                 END IF; \
             END $$; \
             GRANT {service} TO {{login}} WITH INHERIT FALSE, SET TRUE;"
        ),
    );
    assert_eq!(
        posture_for(&mut client, service).verify(service),
        Err(RolePostureError::ServiceRolePrivileged)
    );

    // The real login and maktab_app pass.
    let mut app = db.app();
    assert_eq!(posture(&mut app).verify(APP_SERVICE_ROLE), Ok(()));
}

/// Wait (bounded) until some backend in this database is blocked on a lock.
fn wait_for_lock_waiter(db: &TestDb) {
    let mut admin = db.admin();
    for _ in 0..1000 {
        // Row locks wait on `transactionid` / `tuple` where `pg_locks.database` is NULL,
        // so match the waiting backend's PID against locks held in `current_database()`.
        let waiting: i64 = admin
            .query_one(
                "SELECT count(*) FROM pg_locks l \
                  WHERE NOT l.granted \
                    AND l.pid IN ( \
                        SELECT l2.pid FROM pg_locks l2 \
                          JOIN pg_database d ON d.oid = l2.database \
                         WHERE d.datname = current_database() \
                    )",
                &[],
            )
            .unwrap()
            .get(0);
        if waiting > 0 {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("no backend ever waited on the device row");
}

fn live_families_on_revoked_devices(db: &TestDb) -> i64 {
    db.admin()
        .query_one(
            "SELECT count(*) FROM grant_families f \
               JOIN devices d ON d.tenant_id = f.tenant_id AND d.device_id = f.device_id \
              WHERE d.status = 'revoked' AND f.revoked_at IS NULL",
            &[],
        )
        .unwrap()
        .get(0)
}

#[test]
fn sign_in_and_removal_serialize_on_the_device() {
    let Some(db) = TestDb::create("signin") else {
        return;
    };
    let seed = Arc::new(seed(&db, 0x8000));
    let mut app = db.app();

    // Tenant-bound and key-bound.
    let other = seed_other_tenant(&db);
    {
        let mut tx = app_tx(&mut app);
        bind(&mut tx, other);
        assert!(!insert_family(
            &mut tx,
            seed.tenant,
            Uuid::from_u128(0x8100),
            seed.device,
            &seed.sid_mac,
            &seed.jkt,
            &bytes32(30),
        ));
        tx.commit().unwrap();
        let mut tx = app_tx(&mut app);
        bind(&mut tx, seed.tenant);
        assert!(!insert_family(
            &mut tx,
            seed.tenant,
            Uuid::from_u128(0x8101),
            seed.device,
            &seed.sid_mac,
            &bytes32(99),
            &bytes32(31),
        ));
        tx.commit().unwrap();
    }

    // Sign-in first: it holds the device row, so removal waits and then ends the new
    // family as well.
    let signed_in = Uuid::from_u128(0x8102);
    let mut tx = app_tx(&mut app);
    bind(&mut tx, seed.tenant);
    assert!(insert_family(
        &mut tx,
        seed.tenant,
        signed_in,
        seed.device,
        &seed.sid_mac,
        &seed.jkt,
        &bytes32(32),
    ));
    let remover = {
        let url = db.app_url.clone();
        let seed = seed.clone();
        std::thread::spawn(move || {
            let mut client = connect_runtime(&url);
            revoke(&mut client, seed.tenant, seed.tenant, seed.device)
        })
    };
    wait_for_lock_waiter(&db);
    tx.commit().unwrap();
    let mut revoked = remover.join().unwrap();
    revoked.sort();
    let mut expected = vec![seed.family, signed_in];
    expected.sort();
    assert_eq!(revoked, expected);
    assert!(family_revoked(&db, signed_in));

    // Removal first: sign-in waits on the device row and then fails without writing.
    let second = Arc::new(seed_device(&db, &seed, 0x8200, 33));
    let mut tx = app_tx(&mut app);
    bind(&mut tx, seed.tenant);
    let removed: Vec<Uuid> = tx
        .query(
            "SELECT * FROM auth_revoke_device($1, $2)",
            &[&seed.tenant, &second.0],
        )
        .unwrap()
        .iter()
        .map(|row| row.get(0))
        .collect();
    assert!(removed.is_empty());
    let late = Uuid::from_u128(0x8201);
    let signer = {
        let url = db.app_url.clone();
        let seed = seed.clone();
        let second = second.clone();
        std::thread::spawn(move || {
            let mut client = connect_runtime(&url);
            let mut tx = app_tx(&mut client);
            bind(&mut tx, seed.tenant);
            let inserted = insert_family(
                &mut tx,
                seed.tenant,
                late,
                second.0,
                &seed.sid_mac,
                &second.1,
                &bytes32(34),
            );
            tx.commit().unwrap();
            inserted
        })
    };
    wait_for_lock_waiter(&db);
    tx.commit().unwrap();
    assert!(!signer.join().unwrap());
    let rows: i64 = db
        .admin()
        .query_one(
            "SELECT count(*) FROM grant_families WHERE id = $1",
            &[&late],
        )
        .unwrap()
        .get(0);
    assert_eq!(rows, 0);

    // Unordered races never leave a live family on a removed device.
    for round in 0..10u8 {
        let device = Arc::new(seed_device(
            &db,
            &seed,
            0x8300 + u128::from(round),
            40 + round,
        ));
        let barrier = Arc::new(Barrier::new(2));
        let signer = {
            let url = db.app_url.clone();
            let barrier = barrier.clone();
            let seed = seed.clone();
            let device = device.clone();
            std::thread::spawn(move || {
                let mut client = connect_runtime(&url);
                barrier.wait();
                let mut tx = app_tx(&mut client);
                bind(&mut tx, seed.tenant);
                let inserted = insert_family(
                    &mut tx,
                    seed.tenant,
                    Uuid::from_u128(0x8400 + u128::from(round)),
                    device.0,
                    &seed.sid_mac,
                    &device.1,
                    &bytes32(60 + round),
                );
                tx.commit().unwrap();
                inserted
            })
        };
        let remover = {
            let url = db.app_url.clone();
            let barrier = barrier.clone();
            let seed = seed.clone();
            let device = device.clone();
            std::thread::spawn(move || {
                let mut client = connect_runtime(&url);
                barrier.wait();
                revoke(&mut client, seed.tenant, seed.tenant, device.0)
            })
        };
        let inserted = signer.join().expect("sign-in finished without deadlock");
        let revoked = remover.join().expect("removal finished without deadlock");
        let family = Uuid::from_u128(0x8400 + u128::from(round));
        assert_eq!(inserted, revoked.contains(&family));
        assert_eq!(live_families_on_revoked_devices(&db), 0);
    }
}

/// Another active device of the seed's member; returns its id and key.
fn seed_device(db: &TestDb, seed: &Seed, id: u128, tag: u8) -> (Uuid, Vec<u8>) {
    let device = Uuid::from_u128(id);
    let jkt = bytes32(tag);
    let actor: Uuid = db
        .admin()
        .query_one(
            "SELECT actor_id FROM devices WHERE tenant_id = $1 AND device_id = $2",
            &[&seed.tenant, &seed.device],
        )
        .unwrap()
        .get(0);
    let mut app = db.app();
    let mut tx = app_tx(&mut app);
    bind(&mut tx, seed.tenant);
    tx.execute(
        "INSERT INTO devices (tenant_id, actor_id, device_id, jkt, client, status) \
         VALUES ($1, $2, $3, $4, 1, 'active')",
        &[&seed.tenant, &actor, &device, &jkt],
    )
    .unwrap();
    tx.commit().unwrap();
    (device, jkt)
}
