//! S04-02 migration tests against a real PostgreSQL 16 (`DATABASE_URL`).
//!
//! Applies `0401_identity.sql` and `0402_devices.sql` to a fresh database, then exercises
//! the restricted functions through a non-owner, non-superuser login role that is only a
//! member of `maktab_app`: refresh rotation and reuse, device removal (including with an
//! expired transaction present), tenant binding of removal, replay reservation, poll
//! claims, upstream-sid revocation and retention, sequentially and concurrently.
//!
//! When `MAKTAB_REQUIRE_POSTGRES=1` (Linux CI) a missing `DATABASE_URL` fails the tests;
//! elsewhere they are skipped.

#![cfg(not(target_arch = "wasm32"))]

use maktab_crypto::{OsRandom, SecureRandom};
use maktab_server::NATIVE_MIGRATION_SQL;
use postgres::{Client, NoTls};
use std::sync::{Arc, Barrier, Mutex, OnceLock};
use uuid::Uuid;

const IDENTITY_SQL: &str = include_str!("../migrations/0401_identity.sql");
const LOGIN_ROLE: &str = "maktab_test_native_login";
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
    let rest = base_url
        .strip_prefix("postgres://")
        .or_else(|| base_url.strip_prefix("postgresql://"))
        .expect("postgres:// URL");
    let (_, host_and_db) = rest.split_once('@').expect("URL has credentials");
    let (host_port, _) = host_and_db.rsplit_once('/').expect("URL has /dbname");
    format!(
        "postgres://{LOGIN_ROLE}:{}@{host_port}/{db_name}",
        login_pass()
    )
}

struct TestDb {
    admin_url: String,
    db_name: String,
    db_url: String,
    app_url: String,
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
                         CREATE ROLE {LOGIN_ROLE} LOGIN NOSUPERUSER NOBYPASSRLS; \
                     END IF; \
                 END $$; \
                 ALTER ROLE {LOGIN_ROLE} PASSWORD '{password}'; \
                 GRANT maktab_app TO {LOGIN_ROLE}; \
                 GRANT CONNECT ON DATABASE {db_name} TO {LOGIN_ROLE}; \
                 GRANT USAGE ON SCHEMA public TO {LOGIN_ROLE};",
                password = login_pass()
            ))
            .expect("non-owner login role");
        Some(Self {
            app_url: login_url(&base_url, &db_name),
            admin_url: base_url,
            db_name,
            db_url,
        })
    }

    fn admin(&self) -> Client {
        Client::connect(&self.db_url, NoTls).expect("connect admin")
    }

    fn app(&self) -> Client {
        Client::connect(&self.app_url, NoTls).expect("connect as non-owner app login")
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

    // Tenant rows are written by the non-owner application role under RLS.
    let mut app = db.app();
    let mut tx = app.transaction().unwrap();
    bind(&mut tx, tenant);
    tx.execute(
        "INSERT INTO devices (tenant_id, actor_id, device_id, jkt, client, status) \
         VALUES ($1, $2, $3, $4, 1, 'active')",
        &[&tenant, &actor, &device, &jkt],
    )
    .unwrap();
    tx.execute(
        "INSERT INTO grant_families (id, tenant_id, device_id, sid_mac, jkt, policy_ver, \
             assurance, auth_time, absolute_until) \
         VALUES ($1, $2, $3, $4, $5, 1, 4, now(), now() + interval '30 days')",
        &[&family, &tenant, &device, &sid_mac, &jkt],
    )
    .unwrap();
    tx.execute(
        "INSERT INTO refreshes (handle_mac, family_id, generation, idle_until) \
         VALUES ($1, $2, 0, now() + interval '1 day')",
        &[&refresh, &family],
    )
    .unwrap();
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

fn bind(tx: &mut postgres::Transaction<'_>, tenant: Uuid) {
    tx.batch_execute(&format!("SET LOCAL maktab.tenant_id = '{tenant}'"))
        .unwrap();
}

/// Insert a native transaction for `jkt` with the given age and lifetime (seconds).
fn insert_tx(db: &TestDb, seed: &Seed, id: Uuid, age_secs: i32, lifetime_secs: i32) {
    let mut app = db.app();
    let mut tx = app.transaction().unwrap();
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
    client
        .query_one(
            "SELECT auth_rotate_refresh($1, $2, $3)",
            &[&presented, &jkt, &successor],
        )
        .unwrap()
        .get(0)
}

fn revoke(client: &mut Client, bound_tenant: Uuid, tenant: Uuid, device: Uuid) -> Vec<Uuid> {
    let mut tx = client.transaction().unwrap();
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
    let unscoped: i64 = app
        .query_one("SELECT count(*) FROM grant_families", &[])
        .unwrap()
        .get(0);
    assert_eq!(unscoped, 0);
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
                let mut client = Client::connect(&url, NoTls).unwrap();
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
                let mut client = Client::connect(&url, NoTls).unwrap();
                barrier.wait();
                rotate(&mut client, &seed.refresh, &seed.jkt, &bytes32(200))
            })
        };
        let remover = {
            let url = db.app_url.clone();
            let barrier = barrier.clone();
            let seed = seed.clone();
            std::thread::spawn(move || {
                let mut client = Client::connect(&url, NoTls).unwrap();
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
                let mut client = Client::connect(&url, NoTls).unwrap();
                barrier.wait();
                client
                    .query_one(
                        "SELECT auth_reserve_dpop_jti($1, $2)",
                        &[&seed.jkt, &bytes32(77)],
                    )
                    .unwrap()
                    .get::<_, bool>(0)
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
        let mut tx = app.transaction().unwrap();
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
                let mut client = Client::connect(&url, NoTls).unwrap();
                barrier.wait();
                client
                    .query_one("SELECT auth_claim_device_poll($1, $2)", &[&tx_id, &jkt])
                    .unwrap()
                    .get::<_, bool>(0)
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
    let other_key: bool = app
        .query_one(
            "SELECT auth_claim_device_poll($1, $2)",
            &[&tx_id, &bytes32(99)],
        )
        .unwrap()
        .get(0);
    assert!(!other_key);
}

#[test]
fn upstream_sid_logout_and_retention() {
    let Some(db) = TestDb::create("purge") else {
        return;
    };
    let seed = seed(&db, 0x6000);
    let mut app = db.app();
    let revoked: Vec<Uuid> = app
        .query(
            "SELECT * FROM auth_revoke_families_for_sid($1)",
            &[&seed.sid_mac],
        )
        .unwrap()
        .iter()
        .map(|row| row.get(0))
        .collect();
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
    assert!(app
        .execute("SELECT auth_purge_native_expired()", &[])
        .is_err());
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
