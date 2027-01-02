//! Sign-outs, device removals, membership endings and binding changes survive a database
//! restore (S04-01, S04-02, S06-02 follow-up).
//!
//! A session stolen and signed out after the backup must not work again after a restore.
//! Every way a session, a native sign-in, a device, a membership or an organization binding
//! is ended writes an entry to the region's identity ledger, outside the database. After a
//! restore nothing serves until the reconcile has made every entry the database lacks
//! again and signed out every session issued before the restore point.
//!
//! [`IDENTITY_OPS`] covers application revocations. Regional replay has its own restore test.
//! [`IDENTITY_SQL_WRITES`], [`APP_PRIVILEGES`] and [`MEMORY_WRITES`] keep the list complete:
//! a new function, grant or store method that ends one of these without a ledger entry fails
//! the guards here until it has a row or a reason.
//!
//! The PostgreSQL tests run against `DATABASE_URL`. With `MAKTAB_REQUIRE_POSTGRES=1` (Linux
//! CI) a missing `DATABASE_URL` fails them instead of skipping them.

#![cfg(not(target_arch = "wasm32"))]

#[cfg(unix)]
#[path = "identity_restore/authority.rs"]
mod authority;
#[cfg(unix)]
#[path = "identity_restore/inventory.rs"]
mod inventory;
#[cfg(unix)]
#[path = "identity_restore/restart.rs"]
mod restart;
#[path = "support/share_db.rs"]
mod share_db;
mod support;
#[path = "support/write_guard.rs"]
mod write_guard;
#[cfg(unix)]
#[path = "identity_restore/writer.rs"]
mod writer;
#[cfg(unix)]
#[path = "identity_restore/writer_exit.rs"]
mod writer_exit;

#[cfg(unix)]
use inventory::FixtureInventories;
use maktab_crypto::{Mac32, OsRandom, SecureRandom};
use maktab_protocol::auth::{
    AuthEnvironment, ClientId, Issuer, ReturnRoute, Subject, UnixTime, UpstreamSid,
};
use maktab_protocol::native::NativeError;
use maktab_protocol::{ActorId, DeviceId, HomeRegion, TenantId};
#[cfg(unix)]
use maktab_server::auth::inventory::InventoryFile;
use maktab_server::auth::ledger::{
    reconcile_region, Durability, IdentityLedgerEntry, IdentityLedgerSink, IdentityRestore,
    IdentityRevocation, ObjectLockedIdentityLedger, RegionalBindingRemoval, IDENTITY_KINDS,
};
use maktab_server::auth::ledger::{IdentityRecorder, Startup, CHECKPOINT_MARGIN_SECS};
use maktab_server::auth::ledger_files::FileIdentityLedger;
use maktab_server::auth::native::revocation::DEVICES_PATH_PREFIX;
use maktab_server::auth::pg_restore::{PgIdentityRestore, PgIdentityRevocations, RefreshRotation};
use maktab_server::auth::session::SessionError;
use maktab_server::auth::store::{AuthStore, StoreError};
use maktab_server::auth::MemberStatus;
use maktab_server::db::BEGIN_APP_TRANSACTION_SQL;
#[cfg(unix)]
use maktab_server::drive::pg::membership::{MembershipLedger, Restriction};
use maktab_server::http::{Method, RequestHead};
use postgres::{Client, NoTls, Transaction};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::SystemTime;
use support::native::{Installation, Native};
use support::Harness;
use uuid::Uuid;
#[cfg(unix)]
use writer::DisposableStore;

const LOGOUT_PATH: &str = "/auth/logout";

// ---------------------------------------------------------------------------------------
// The serving path, end to end (in-memory stores behind the real session and native code).
// ---------------------------------------------------------------------------------------

fn csrf(h: &Harness, cookie: &str) -> String {
    h.bootstrap(cookie).csrf_token
}

#[test]
fn a_stolen_session_signed_out_after_the_backup_stays_signed_out() {
    let h = Harness::new();
    // The victim signs in; a thief copies the cookie.
    let victim = h.login(ReturnRoute::Home).unwrap();
    let stolen = victim.session_cookie.clone();
    let token = csrf(&h, &victim.session_cookie);
    let backup = h.store.snapshot();

    // After the backup the victim notices and signs out. The stolen cookie stops working.
    h.rp.sessions()
        .logout(&h.mutation(LOGOUT_PATH, &victim.session_cookie, &token))
        .unwrap();
    assert_eq!(
        h.authenticate(&stolen).err(),
        Some(SessionError::Unauthenticated)
    );
    assert_eq!(h.identity_ledger.read_all().unwrap().len(), 1);

    // The database goes back to the backup: the session row is live again.
    h.store.restore(&backup);
    assert!(h.store.sessions().iter().all(|s| s.revoked_at.is_none()));
    // Until the reconcile has run, nothing is served and no one can sign in.
    assert_eq!(
        h.authenticate(&stolen).err(),
        Some(SessionError::Unavailable)
    );
    assert!(h.login(ReturnRoute::Home).is_err());

    let done = reconcile_region(&[&*h.store], &*h.identity_ledger, h.now()).unwrap();
    assert_eq!(done.redone, 1);
    assert!(done.lifted);
    assert!(!h.store.restore_pending());

    // The thief's copy stays signed out; the victim signs in again and is served.
    assert_eq!(
        h.authenticate(&stolen).err(),
        Some(SessionError::Unauthenticated)
    );
    let fresh = h.login(ReturnRoute::Home).unwrap();
    assert!(h.authenticate(&fresh.session_cookie).is_ok());
    // A second run changes nothing.
    let again = reconcile_region(&[&*h.store], &*h.identity_ledger, h.now()).unwrap();
    assert_eq!(
        (again.redone, again.signed_out, again.lifted),
        (0, 0, false)
    );
    assert!(h.authenticate(&fresh.session_cookie).is_ok());
}

#[test]
fn a_session_the_ledger_never_saw_is_signed_out_by_the_restore() {
    let h = Harness::new();
    let before = h.login(ReturnRoute::Home).unwrap();
    let backup = h.store.snapshot();
    h.clock.advance(60);
    // Nothing was revoked: the ledger is empty, yet every session the backup holds may
    // have been stolen, rotated or ended in a way that left no entry. All sign in again.
    h.store.restore(&backup);
    let done = reconcile_region(&[&*h.store], &*h.identity_ledger, h.now()).unwrap();
    assert_eq!(done.redone, 0);
    assert_eq!(done.signed_out, 1);
    assert_eq!(
        h.authenticate(&before.session_cookie).err(),
        Some(SessionError::Unauthenticated)
    );
}

#[test]
fn an_upstream_sign_out_after_the_backup_stays() {
    // A password change or an account closed at the identity provider reaches the region as
    // a back-channel sign-out of the upstream session.
    let h = Harness::new();
    let session = h.login(ReturnRoute::Home).unwrap();
    let backup = h.store.snapshot();
    let sid = UpstreamSid::new(&h.idp.sid()).unwrap();
    assert_eq!(h.rp.sessions().revoke_upstream_sid(&sid).unwrap(), 1);
    h.store.restore(&backup);
    assert_eq!(
        h.authenticate(&session.session_cookie).err(),
        Some(SessionError::Unavailable)
    );
    let entries = h.identity_ledger.read_all().unwrap();
    assert_eq!(entries[0].revocation.kind(), "sessions_for_sid");
    assert!(h.store.fenced().unwrap());
    let done = reconcile_region(&[&*h.store], &*h.identity_ledger, h.now()).unwrap();
    assert_eq!(done.redone, 1);
    assert!(!h.store.fenced().unwrap());
    assert_eq!(
        h.authenticate(&session.session_cookie).err(),
        Some(SessionError::Unauthenticated)
    );
}

#[test]
fn a_suspended_or_removed_member_stays_out_after_a_restore() {
    for status in [MemberStatus::Suspended, MemberStatus::Removed] {
        let h = Harness::new();
        let session = h.login(ReturnRoute::Home).unwrap();
        let backup = h.store.snapshot();
        h.store
            .end_membership(h.tenant, h.actor, status, h.now())
            .unwrap();
        assert!(h.authenticate(&session.session_cookie).is_err());
        assert!(h.login(ReturnRoute::Home).is_err());

        h.store.restore(&backup);
        reconcile_region(&[&*h.store], &*h.identity_ledger, h.now()).unwrap();
        assert!(
            h.authenticate(&session.session_cookie).is_err(),
            "{status:?}"
        );
        assert!(h.login(ReturnRoute::Home).is_err(), "{status:?}");
    }
}

#[test]
fn a_binding_change_stays_after_a_restore() {
    for enabled in [true, false] {
        let h = Harness::new();
        let session = h.login(ReturnRoute::Home).unwrap();
        let ver = h
            .store
            .binding_for_tenant(h.tenant)
            .unwrap()
            .unwrap()
            .binding_ver;
        let backup = h.store.snapshot();
        h.store
            .change_binding(h.tenant, ver + 1, enabled, h.now())
            .unwrap();
        assert!(h.authenticate(&session.session_cookie).is_err());

        h.store.restore(&backup);
        reconcile_region(&[&*h.store], &*h.identity_ledger, h.now()).unwrap();
        let binding = h.store.binding_for_tenant(h.tenant).unwrap().unwrap();
        assert_eq!(binding.binding_ver, ver + 1);
        assert_eq!(binding.enabled, enabled);
        assert!(h.authenticate(&session.session_cookie).is_err());
        if enabled {
            assert!(h.login(ReturnRoute::Home).is_ok());
        } else {
            assert!(h.rp.preflight(&h.get("/auth/login"), &h.org).is_err());
        }
    }
}

fn browser_session(native: &Native) -> (String, String) {
    let logged_in = native.h.login(ReturnRoute::Home).unwrap();
    let csrf = csrf(&native.h, &logged_in.session_cookie);
    (logged_in.session_cookie, csrf)
}

fn delete_head(native: &Native, device: DeviceId, cookie: &str, csrf: &str) -> RequestHead {
    let path = format!("{DEVICES_PATH_PREFIX}{}", device.0);
    native
        .h
        .with_session(
            RequestHead::new(Method::Delete, path)
                .with_header("host", native.h.site().host())
                .with_header("origin", native.h.site().origin())
                .with_header("sec-fetch-site", "same-origin"),
            cookie,
        )
        .with_header(maktab_server::auth::csrf::CSRF_HEADER, csrf)
}

fn native_stores(native: &Native) -> [&dyn IdentityRestore; 2] {
    [&*native.h.store, &*native.store]
}

#[test]
fn a_device_removed_after_the_backup_stays_removed() {
    let native = Native::new();
    native.h.idp.set_amr(&["pwd", "mfa"]);
    let installation = Installation::new();
    let tokens = native.login(&installation).unwrap();
    let (cookie, csrf) = browser_session(&native);
    let sessions_backup = native.h.store.snapshot();
    let native_backup = native.store.snapshot();

    let response = native
        .authority
        .remove_device(
            &delete_head(&native, tokens.device_id, &cookie, &csrf),
            native.h.rp.sessions(),
        )
        .unwrap();
    assert_eq!(response.status, 204);

    native.h.store.restore(&sessions_backup);
    native.store.restore(&native_backup);
    assert!(native.store.devices()[0].is_active());
    // Fenced: the stolen tokens of the removed device are refused even before the reconcile.
    assert!(native
        .authority
        .authorize(&native.resource(&installation, &tokens.access_token, "/api/me"))
        .is_err());
    assert!(native
        .refresh_with(&native.authority, &installation, &tokens.refresh_token)
        .is_err());
    assert!(native.login(&Installation::new()).is_err());

    let done = reconcile_region(
        &native_stores(&native),
        &*native.h.identity_ledger,
        native.h.now(),
    )
    .unwrap();
    assert_eq!(done.redone, 1);
    assert!(!native.store.devices()[0].is_active());
    assert_eq!(
        native.refresh_with(&native.authority, &installation, &tokens.refresh_token),
        Err(NativeError::InvalidGrant)
    );
    assert_eq!(
        native.authority.authorize(&native.resource(
            &installation,
            &tokens.access_token,
            "/api/me"
        )),
        Err(NativeError::InvalidToken)
    );
    // Another installation signs in as usual.
    assert!(native.login(&Installation::new()).is_ok());
}

#[test]
fn a_reused_refresh_secret_after_the_backup_stays_revoked() {
    let native = Native::new();
    let installation = Installation::new();
    let first = native.login(&installation).unwrap();
    let second = native
        .refresh_with(&native.authority, &installation, &first.refresh_token)
        .unwrap();
    let sessions_backup = native.h.store.snapshot();
    let native_backup = native.store.snapshot();
    assert_eq!(
        native.refresh_with(&native.authority, &installation, &first.refresh_token),
        Err(NativeError::InvalidGrant)
    );
    assert!(native.store.families()[0].revoked_at.is_some());

    native.h.store.restore(&sessions_backup);
    native.store.restore(&native_backup);
    assert!(native.store.families()[0].revoked_at.is_none());
    let done = reconcile_region(
        &native_stores(&native),
        &*native.h.identity_ledger,
        native.h.now(),
    )
    .unwrap();
    assert_eq!(done.redone, 1);
    assert!(native.store.families()[0].revoked_at.is_some());
    assert_eq!(
        native.refresh_with(&native.authority, &installation, &second.refresh_token),
        Err(NativeError::InvalidGrant)
    );
}

#[test]
fn a_native_upstream_sign_out_after_the_backup_stays() {
    let native = Native::new();
    native.h.rp.sessions().add_sid_revocation(Arc::new(
        maktab_server::auth::native::NativeSidRevocation::new(native.store.clone(), HomeRegion::Eu),
    ));
    let installation = Installation::new();
    let tokens = native.login(&installation).unwrap();
    let sessions_backup = native.h.store.snapshot();
    let native_backup = native.store.snapshot();
    let sid = UpstreamSid::new(&native.idp.sid).unwrap();
    native.h.rp.sessions().revoke_upstream_sid(&sid).unwrap();
    let kinds: BTreeSet<&str> = native
        .h
        .identity_ledger
        .read_all()
        .unwrap()
        .iter()
        .map(|entry| entry.revocation.kind())
        .collect();
    assert!(kinds.contains("families_for_sid"), "{kinds:?}");

    native.h.store.restore(&sessions_backup);
    native.store.restore(&native_backup);
    reconcile_region(
        &native_stores(&native),
        &*native.h.identity_ledger,
        native.h.now(),
    )
    .unwrap();
    assert!(native.store.families()[0].revoked_at.is_some());
    assert_eq!(
        native.refresh_with(&native.authority, &installation, &tokens.refresh_token),
        Err(NativeError::InvalidGrant)
    );
}

#[test]
fn without_the_ledger_a_sign_out_still_works_and_lasting_changes_are_refused() {
    let native = Native::new();
    native.h.idp.set_amr(&["pwd", "mfa"]);
    let installation = Installation::new();
    let tokens = native.login(&installation).unwrap();
    let (cookie, csrf) = browser_session(&native);
    let h = &native.h;
    h.identity_ledger.set_failing(true);

    // Removing a device, ending a membership or changing a binding would outlive the
    // restore's sign-out, so each is refused until the ledger takes it.
    assert!(native
        .authority
        .remove_device(
            &delete_head(&native, tokens.device_id, &cookie, &csrf),
            h.rp.sessions(),
        )
        .is_err());
    assert!(native.store.devices()[0].is_active());
    assert!(h
        .store
        .end_membership(h.tenant, h.actor, MemberStatus::Suspended, h.now())
        .is_err());
    assert!(h
        .store
        .change_binding(h.tenant, 99, false, h.now())
        .is_err());
    assert!(h.authenticate(&cookie).is_ok());

    // A sign-out goes ahead: refusing it would leave a stolen session working now.
    h.rp.sessions()
        .logout(&h.mutation(LOGOUT_PATH, &cookie, &csrf))
        .unwrap();
    assert_eq!(
        h.authenticate(&cookie).err(),
        Some(SessionError::Unauthenticated)
    );

    h.identity_ledger.set_failing(false);
    assert!(h
        .store
        .end_membership(h.tenant, h.actor, MemberStatus::Suspended, h.now())
        .is_ok());
}

// ---------------------------------------------------------------------------------------
// PostgreSQL: every kind of revocation across a restore.
// ---------------------------------------------------------------------------------------

const ISS: &str = "https://auth.qa.hamzalabs.dev";
const T: Uuid = Uuid::from_u128(0x1D_0001);
const A: Uuid = Uuid::from_u128(0x1D_00A1);
const D: Uuid = Uuid::from_u128(0x1D_00D1);
const F: Uuid = Uuid::from_u128(0x1D_00F1);
const HANDLE: [u8; 32] = [0x11; 32];
const SID: [u8; 32] = [0x22; 32];
const JKT: [u8; 32] = [0x33; 32];
const SPENT: [u8; 32] = [0x44; 32];
const LIVE: [u8; 32] = [0x45; 32];

/// The identity tables a restore takes back, and the restore state with them.
const RESTORED: [&str; 16] = [
    "org_identity_bindings",
    "organization_logins",
    "identities",
    "regional_auth_bindings",
    "org_members",
    "login_tx",
    "web_sessions",
    "socket_tickets",
    "devices",
    "native_tx",
    "grant_families",
    "refreshes",
    "dpop_replay",
    "auth_ledger_applied",
    "auth_signout_applied",
    "auth_restore_state",
];

/// A database with every migration, a runtime login for `maktab_app` and one for
/// `maktab_identity_restore`.
struct IdentityDb {
    db: share_db::TestDb,
    app_url: String,
    restore_url: String,
}

impl IdentityDb {
    fn create(suffix: &str) -> Option<Self> {
        Self::with_fixture(suffix, Self::seed_provider_and_native)
    }

    fn with_fixture(suffix: &str, extra: fn(&mut Client)) -> Option<Self> {
        let db = share_db::TestDb::create(suffix)?;
        let login = "maktab_test_identity_restore_login";
        let restorer = "maktab_test_identity_reconcile_login";
        // One password for the shared role, whichever test sets it first or last.
        static CREDENTIAL: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        let credential = CREDENTIAL.get_or_init(|| {
            OsRandom
                .generate(24)
                .unwrap()
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect()
        });
        let mut superuser = db.connect_superuser();
        let name: String = superuser
            .query_one("SELECT current_database()", &[])
            .unwrap()
            .get(0);
        superuser
            .batch_execute(&format!(
                "DO $$ BEGIN \
                     CREATE ROLE {login} LOGIN NOINHERIT NOSUPERUSER NOBYPASSRLS; \
                 EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; END $$; \
                 ALTER ROLE {login} LOGIN NOINHERIT NOBYPASSRLS \
                     PASSWORD '{credential}'; \
                 GRANT maktab_app TO {login} WITH INHERIT FALSE, SET TRUE; \
                 GRANT CONNECT ON DATABASE {name} TO {login}; \
                 DO $$ BEGIN \
                     CREATE ROLE {restorer} LOGIN NOINHERIT NOSUPERUSER NOBYPASSRLS; \
                 EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; END $$; \
                 ALTER ROLE {restorer} LOGIN NOINHERIT NOBYPASSRLS \
                     PASSWORD '{credential}'; \
                 GRANT maktab_identity_restore TO {restorer} WITH INHERIT FALSE, SET TRUE; \
                 GRANT CONNECT ON DATABASE {name} TO {restorer};"
            ))
            .unwrap();
        let (_, host_and_db) = db.app_url().split_once('@').unwrap();
        let app_url = format!("postgres://{login}:{credential}@{host_and_db}");
        let restore_url = format!("postgres://{restorer}:{credential}@{host_and_db}");
        let this = Self {
            db,
            app_url,
            restore_url,
        };
        this.seed(extra);
        Some(this)
    }

    fn superuser(&self) -> Client {
        self.db.connect_superuser()
    }

    fn app(&self) -> Client {
        Client::connect(&self.app_url, NoTls).expect("connect identity login")
    }

    /// Open the restore path, which runs startup against `ledger`.
    fn restore(&self, ledger: &Arc<ObjectLockedIdentityLedger>) -> (PgIdentityRestore, Startup) {
        let client = Client::connect(&self.restore_url, NoTls).expect("connect restore login");
        PgIdentityRestore::open(HomeRegion::Eu, client, ledger.clone(), now())
            .expect("open the restore path")
    }

    /// The writer of identity revocations, as the app role.
    fn revocations(&self, ledger: &Arc<ObjectLockedIdentityLedger>) -> PgIdentityRevocations {
        PgIdentityRevocations::new(
            self.app(),
            IdentityRecorder::new(ledger.clone(), Arc::new(OsRandom)),
        )
        .expect("app login")
    }

    /// One organization, one bound member and a browser session. Take the
    /// backup after adding any other identity surfaces for this test.
    fn seed(&self, extra: fn(&mut Client)) {
        let mut su = self.superuser();
        su.execute(
            "INSERT INTO org_identity_bindings \
                 (tenant_id, org_handle, region, environment, identity_mode, binding_ver, enabled) \
             VALUES ($1, 'restore-test', 'eu', 'qa', 'default_hamza_sso', 1, true)",
            &[&T],
        )
        .unwrap();
        su.execute(
            "INSERT INTO identities (id, iss, sub) VALUES ($1, $2, 'restore-subject')",
            &[&A, &ISS],
        )
        .unwrap();
        su.execute(
            "INSERT INTO regional_auth_bindings \
                 (issuer, client_id, auth_user_id, actor_id, oidc_sub) \
             VALUES ($1, $3, 'restore-user', $2, 'restore-subject')",
            &[&ISS, &A, &regional_client().as_str()],
        )
        .unwrap();
        su.execute(
            "INSERT INTO org_members (tenant_id, actor_id, role, status) \
             VALUES ($1, $2, 'member', 'active')",
            &[&T, &A],
        )
        .unwrap();
        insert_session(&mut su, &HANDLE, "1 hour").unwrap();
        extra(&mut su);
        let mut copies = String::new();
        for table in RESTORED {
            copies += &format!("CREATE TABLE seed_{table} AS SELECT * FROM {table}; ");
        }
        su.batch_execute(&copies).unwrap();
    }

    /// The region-wide fixture also has a custom provider, a device and a native
    /// sign-in whose first refresh secret is spent.
    fn seed_provider_and_native(su: &mut Client) {
        su.execute(
            "INSERT INTO organization_logins (tenant_id, issuer, client_id, enabled, binding_ver) \
             VALUES ($1, 'https://old.example', 'app', true, 1)",
            &[&T],
        )
        .unwrap();
        su.execute(
            "INSERT INTO devices (tenant_id, actor_id, device_id, jkt, client, status, created_at) \
             VALUES ($1, $2, $3, $4, 1, 'active', now() - interval '1 hour')",
            &[&T, &A, &D, &JKT.as_slice()],
        )
        .unwrap();
        su.execute(
            "INSERT INTO grant_families (id, tenant_id, device_id, sid_mac, jkt, policy_ver, \
                 assurance, auth_time, created_at, absolute_until) \
             VALUES ($1, $2, $3, $4, $5, 1, 2, now() - interval '1 hour', \
                 now() - interval '1 hour', now() + interval '30 days')",
            &[&F, &T, &D, &SID.as_slice(), &JKT.as_slice()],
        )
        .unwrap();
        su.execute(
            "INSERT INTO refreshes (handle_mac, family_id, generation, created_at, spent_at, \
                 idle_until) \
             VALUES ($1, $3, 0, now() - interval '1 hour', now() - interval '30 minutes', \
                 now() + interval '1 day'), \
                    ($2, $3, 1, now() - interval '30 minutes', NULL, now() + interval '1 day')",
            &[&SPENT.as_slice(), &LIVE.as_slice(), &F],
        )
        .unwrap();
    }

    /// Take every identity table back to the seed, as a restore of the backup does.
    fn restore_backup(&self) {
        self.restore_from(false);
    }

    /// [`Self::restore_backup`] of a backup taken in another cluster, or before a new WAL
    /// timeline: the state row says where the backup ran, which is not here.
    fn restore_elsewhere(&self) {
        self.restore_from(true);
    }

    fn restore_from(&self, elsewhere: bool) {
        let mut sql = String::from("BEGIN; ");
        for table in RESTORED {
            sql += &format!("ALTER TABLE {table} DISABLE TRIGGER USER; ");
        }
        for table in RESTORED.iter().rev() {
            sql += &format!("DELETE FROM {table}; ");
        }
        for table in RESTORED {
            sql += &format!("INSERT INTO {table} SELECT * FROM seed_{table}; ");
        }
        if elsewhere {
            sql += "UPDATE auth_restore_state SET system_identifier = system_identifier + 1; ";
        }
        for table in RESTORED {
            sql += &format!("ALTER TABLE {table} ENABLE TRIGGER USER; ");
        }
        sql += "COMMIT;";
        self.superuser().batch_execute(&sql).unwrap();
    }
}

/// A browser session of the seeded member, issued `age` ago.
fn insert_session(
    client: &mut impl postgres::GenericClient,
    handle: &[u8],
    age: &str,
) -> Result<u64, postgres::Error> {
    let csrf = [0x55u8; 32];
    client.execute(
        &format!(
            "INSERT INTO web_sessions (handle_mac, session_id, tenant_id, actor_id, issuer, \
                 sid_mac, csrf_mac, assurance, auth_time, binding_ver, created_at, idle_until, \
                 absolute_until) \
             VALUES ($1, gen_random_uuid(), $2, $3, $4, $5, $6, 2, now() - interval '{age}', 1, \
                 now() - interval '{age}', now() + interval '1 hour', now() + interval '2 hours')"
        ),
        &[&handle, &T, &A, &ISS, &SID.as_slice(), &csrf.as_slice()],
    )
}

fn app_tx(client: &mut Client) -> Transaction<'_> {
    let mut tx = client.transaction().unwrap();
    tx.batch_execute(BEGIN_APP_TRANSACTION_SQL).unwrap();
    tx.query_one(
        "SELECT pg_catalog.set_config('maktab.tenant_id', $1, true)",
        &[&T.to_string()],
    )
    .unwrap();
    tx
}

/// A new ledger entry id. Ids only need to be unique, not secret: a counter will do.
fn fresh() -> Uuid {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    Uuid::from_u128((0xE17E_u128 << 112) | u128::from(n))
}

fn now() -> UnixTime {
    UnixTime(
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_secs(),
    )
}

fn flag(client: &mut Client, sql: &str) -> bool {
    client.query_one(sql, &[]).unwrap().get(0)
}

/// One revocation of the identity tables, through its restricted function as the app role.
struct IdentityOp {
    name: &'static str,
    /// Run it under ledger entry `entry`; the revocation the caller appends to the ledger.
    run: fn(&mut Transaction<'_>, Uuid) -> IdentityRevocation,
    /// Whether what it took away is gone (checked on the database as superuser).
    holds: fn(&mut Client) -> bool,
}

fn session_revoked(client: &mut Client) -> bool {
    flag(
        client,
        "SELECT revoked_at IS NOT NULL FROM web_sessions WHERE handle_mac = '\\x1111111111111111111111111111111111111111111111111111111111111111'",
    )
}

fn family_revoked(client: &mut Client) -> bool {
    flag(
        client,
        "SELECT revoked_at IS NOT NULL FROM grant_families \
         WHERE id = '00000000-0000-0000-0000-0000001d00f1'",
    )
}

/// Set the provider of the seeded organization, from the one it has in the backup.
fn set_provider(
    tx: &mut Transaction<'_>,
    issuer: &str,
    enabled: bool,
    entry: Uuid,
) -> IdentityRevocation {
    // The record of it in the audit log is of this region.
    tx.batch_execute("SET LOCAL maktab.region = 'eu'").unwrap();
    let version: Option<i64> = tx
        .query_one(
            "SELECT organization_login_set($1, 'app', '[]', $2, \
                 '[\"https://old.example\", \"app\", [], true]', $3, $4)",
            &[&issuer, &enabled, &entry, &A],
        )
        .unwrap()
        .get(0);
    assert_eq!(version, Some(2));
    IdentityRevocation::Binding {
        tenant: TenantId(T),
        binding_ver: 2,
        enabled: true,
    }
}

/// The session of the backup is one of an older binding than there is now, and so is the
/// provider unless it was saved with this one. Nothing takes either of them any more.
fn provider_moved(client: &mut Client, saved: &str) -> bool {
    flag(
        client,
        &format!(
            "SELECT b.binding_ver = 2 AND b.enabled \
                AND NOT EXISTS (SELECT 1 FROM web_sessions s \
                    WHERE (s.tenant_id, s.binding_ver) = (b.tenant_id, b.binding_ver)) \
                AND (o.binding_ver < b.binding_ver OR {saved}) \
             FROM org_identity_bindings b JOIN organization_logins o USING (tenant_id)"
        ),
    )
}

const IDENTITY_OPS: &[IdentityOp] = &[
    IdentityOp {
        name: "sign-out",
        run: |tx, entry| {
            let n: i64 = tx
                .query_one(
                    "SELECT count(*) FROM auth_revoke_session($1, $2)",
                    &[&HANDLE.as_slice(), &entry],
                )
                .unwrap()
                .get(0);
            assert_eq!(n, 1);
            IdentityRevocation::Session {
                tenant: TenantId(T),
                handle_mac: Mac32::from_bytes(HANDLE),
            }
        },
        holds: session_revoked,
    },
    IdentityOp {
        name: "upstream sign-out (password change, account closed)",
        run: |tx, entry| {
            let n: i64 = tx
                .query_one(
                    "SELECT count(*) FROM auth_revoke_sessions_for_sid($1, $2, $3)",
                    &[&ISS, &SID.as_slice(), &entry],
                )
                .unwrap()
                .get(0);
            assert_eq!(n, 1);
            IdentityRevocation::SessionsForSid {
                issuer: Issuer::parse(ISS).unwrap(),
                sid_mac: Mac32::from_bytes(SID),
            }
        },
        holds: session_revoked,
    },
    IdentityOp {
        name: "member suspended",
        run: |tx, entry| {
            let done: bool = tx
                .query_one(
                    "SELECT auth_end_membership($1, $2, 'suspended', $3)",
                    &[&T, &A, &entry],
                )
                .unwrap()
                .get(0);
            assert!(done);
            IdentityRevocation::Member {
                tenant: TenantId(T),
                actor: ActorId(A),
                status: MemberStatus::Suspended,
            }
        },
        holds: |client| {
            flag(
                client,
                "SELECT status = 'suspended' FROM org_members \
                 WHERE actor_id = '00000000-0000-0000-0000-0000001d00a1'",
            )
        },
    },
    IdentityOp {
        name: "member removed (account deleted)",
        run: |tx, entry| {
            let done: bool = tx
                .query_one(
                    "SELECT auth_end_membership($1, $2, 'removed', $3)",
                    &[&T, &A, &entry],
                )
                .unwrap()
                .get(0);
            assert!(done);
            IdentityRevocation::Member {
                tenant: TenantId(T),
                actor: ActorId(A),
                status: MemberStatus::Removed,
            }
        },
        holds: |client| {
            flag(
                client,
                "SELECT status = 'removed' FROM org_members \
                 WHERE actor_id = '00000000-0000-0000-0000-0000001d00a1'",
            )
        },
    },
    IdentityOp {
        name: "binding moved",
        run: |tx, entry| {
            let done: bool = tx
                .query_one("SELECT auth_lower_binding($1, 2, true, $2)", &[&T, &entry])
                .unwrap()
                .get(0);
            assert!(done);
            IdentityRevocation::Binding {
                tenant: TenantId(T),
                binding_ver: 2,
                enabled: true,
            }
        },
        holds: |client| flag(client, "SELECT binding_ver = 2 FROM org_identity_bindings"),
    },
    IdentityOp {
        name: "binding turned off",
        run: |tx, entry| {
            let done: bool = tx
                .query_one("SELECT auth_lower_binding($1, 1, false, $2)", &[&T, &entry])
                .unwrap()
                .get(0);
            assert!(done);
            IdentityRevocation::Binding {
                tenant: TenantId(T),
                binding_ver: 1,
                enabled: false,
            }
        },
        holds: |client| flag(client, "SELECT NOT enabled FROM org_identity_bindings"),
    },
    IdentityOp {
        name: "organization provider changed",
        run: |tx, entry| set_provider(tx, "https://new.example", true, entry),
        holds: |client| provider_moved(client, "o.issuer = 'https://new.example'"),
    },
    IdentityOp {
        name: "organization provider turned off",
        run: |tx, entry| set_provider(tx, "https://old.example", false, entry),
        holds: |client| provider_moved(client, "NOT o.enabled"),
    },
    IdentityOp {
        name: "native sign-out",
        run: |tx, entry| {
            let done: bool = tx
                .query_one("SELECT auth_revoke_family($1, $2, $3)", &[&T, &F, &entry])
                .unwrap()
                .get(0);
            assert!(done);
            IdentityRevocation::Family {
                tenant: TenantId(T),
                family: F,
            }
        },
        holds: family_revoked,
    },
    IdentityOp {
        name: "refresh secret reused",
        run: |tx, entry| {
            let outcome: String = tx
                .query_one(
                    "SELECT auth_rotate_refresh($1, $2, $3, $4)",
                    &[
                        &SPENT.as_slice(),
                        &JKT.as_slice(),
                        &[0x46u8; 32].as_slice(),
                        &entry,
                    ],
                )
                .unwrap()
                .get(0);
            assert_eq!(outcome, "reused");
            IdentityRevocation::Family {
                tenant: TenantId(T),
                family: F,
            }
        },
        holds: family_revoked,
    },
    IdentityOp {
        name: "native upstream sign-out",
        run: |tx, entry| {
            let n: i64 = tx
                .query_one(
                    "SELECT count(*) FROM auth_revoke_families_for_sid($1, $2)",
                    &[&SID.as_slice(), &entry],
                )
                .unwrap()
                .get(0);
            assert_eq!(n, 1);
            IdentityRevocation::FamiliesForSid {
                sid_mac: Mac32::from_bytes(SID),
            }
        },
        holds: family_revoked,
    },
    IdentityOp {
        name: "device removed",
        run: |tx, entry| {
            let n: i64 = tx
                .query_one(
                    "SELECT count(*) FROM auth_revoke_device($1, $2, $3)",
                    &[&T, &D, &entry],
                )
                .unwrap()
                .get(0);
            assert_eq!(n, 1);
            IdentityRevocation::Device {
                tenant: TenantId(T),
                device: DeviceId(D),
            }
        },
        holds: |client| {
            flag(
                client,
                "SELECT status = 'revoked' FROM devices \
                 WHERE device_id = '00000000-0000-0000-0000-0000001d00d1'",
            )
        },
    },
];

/// Run `op` as the app role and append its entry to `ledger`, as the stores do.
fn run_op(db: &IdentityDb, ledger: &ObjectLockedIdentityLedger, op: &IdentityOp) -> Uuid {
    let entry = fresh();
    let mut app = db.app();
    let mut tx = app_tx(&mut app);
    let revocation = (op.run)(&mut tx, entry);
    ledger
        .append_locked(&IdentityLedgerEntry {
            entry_id: entry,
            region: HomeRegion::Eu,
            revoked_at: now(),
            revocation,
        })
        .unwrap();
    tx.commit().unwrap();
    entry
}

/// The entry has exactly one receipt: of its own kind for a sign-out, and where lost
/// history is looked for otherwise.
fn assert_receipt(client: &mut Client, entry: &IdentityLedgerEntry, name: &str) {
    let row = client
        .query_one(
            "SELECT (SELECT count(*) FROM auth_ledger_applied WHERE entry_id = $1), \
                    (SELECT array_agg(entry_kind) FROM auth_signout_applied WHERE entry_id = $1)",
            &[&entry.entry_id],
        )
        .unwrap();
    let found: (i64, Option<Vec<String>>) = (row.get(0), row.get(1));
    let expected = match entry.revocation.durability() {
        Durability::SignOut => (0, Some(vec![entry.revocation.kind().to_owned()])),
        Durability::Required => (1, None),
    };
    assert_eq!(found, expected, "{name}");
}

#[test]
fn every_identity_revocation_survives_a_restore() {
    let Some(db) = IdentityDb::create("identity_ops") else {
        return;
    };
    let names: BTreeSet<&str> = IDENTITY_OPS.iter().map(|op| op.name).collect();
    assert_eq!(names.len(), IDENTITY_OPS.len(), "row names are unique");
    let mut kinds = BTreeSet::new();
    for op in IDENTITY_OPS {
        let ledger = Arc::new(ObjectLockedIdentityLedger::new(HomeRegion::Eu));
        db.restore_backup();
        let mut su = db.superuser();
        assert!(
            !(op.holds)(&mut su),
            "{}: already holds in the backup",
            op.name
        );
        let entry = run_op(&db, &ledger, op);
        assert!((op.holds)(&mut su), "{}: did not take effect", op.name);
        let entries = ledger.read_all().unwrap();
        kinds.insert(entries[0].revocation.kind());
        assert_receipt(&mut su, &entries[0], op.name);

        // The restore: the change is gone from the database, not from the ledger. The
        // database finds itself restored; startup leaves it fenced.
        db.restore_elsewhere();
        assert!(!(op.holds)(&mut su), "{}: the restore kept it", op.name);
        let (restore, started) = db.restore(&ledger);
        assert_eq!(started, Startup::Fenced, "{}", op.name);
        assert!(!(op.holds)(&mut su), "{}: startup lifted nothing", op.name);
        restore.mark_restored().unwrap();
        let done = restore.reconcile(now()).unwrap();
        assert_eq!(done.redone, 1, "{}", op.name);
        assert!(done.lifted);
        assert!((op.holds)(&mut su), "{}: not made again", op.name);
        assert_eq!(entries[0].entry_id, entry);
        assert_receipt(&mut su, &entries[0], op.name);
        assert!(!flag(
            &mut su,
            "SELECT reconcile_pending FROM auth_restore_state"
        ));
        assert!(!restore.fenced().unwrap());
    }
    // Private removal and replay are covered separately.
    let mut app_kinds: BTreeSet<&str> = IDENTITY_KINDS.into_iter().collect();
    assert!(app_kinds.remove(regional_removal(fresh()).kind()));
    assert!(app_kinds.remove("regional_member"));
    assert_eq!(kinds, app_kinds, "every application revocation has a row");
}

fn regional_client() -> ClientId {
    ClientId::registered(AuthEnvironment::Qa, HomeRegion::Eu).unwrap()
}

fn regional_removal(enrollment_id: Uuid) -> IdentityRevocation {
    IdentityRevocation::RegionalBinding(RegionalBindingRemoval {
        enrollment_id,
        issuer: Issuer::parse(ISS).unwrap(),
        client_id: regional_client(),
        auth_user_id: "restore-user".into(),
        actor: ActorId(A),
        oidc_sub: Subject::new("restore-subject").unwrap(),
    })
}

#[test]
fn regional_operations_have_no_serving_caller() {
    for body in write_guard::rust_functions() {
        assert!(
            !write_guard::references(&body.code, "remove_regional_binding")
                && !write_guard::references(&body.code, "check_regional_membership")
                && !write_guard::references(&body.code, "revoke_org_membership"),
            "unexpected regional caller in {}",
            body.at
        );
    }
}

fn removal_evidence(
    region: HomeRegion,
    account: &str,
    subject: &str,
) -> maktab_server::auth::regional_identity::VerifiedRegionalIdentity {
    use maktab_crypto::{base64url_encode, sha256, SecretString};
    use maktab_server::auth::discovery::DiscoveryCache;
    use maktab_server::auth::regional_identity::RegionalIdentityVerifier;
    use maktab_server::clock::ManualClock;
    use serde_json::json;
    use support::{public_jwk, sign_compact, signing_key, FakeIdp, START_TIME};

    let qa = AuthEnvironment::Qa;
    let at = UnixTime(START_TIME);
    let clock = Arc::new(ManualClock::new(at));
    let idp = Arc::new(FakeIdp::new(qa, region, clock.clone(), "unused"));
    let key = signing_key();
    idp.publish_raw(public_jwk(&key, "removal"));
    let discovery = Arc::new(DiscoveryCache::new(idp, clock));
    let verifier = RegionalIdentityVerifier::registered(qa, region, discovery).unwrap();
    let head = RequestHead::new(Method::Get, "/v1/live/callback")
        .with_header("host", qa.regional_host(region).unwrap());
    let client = qa.maktab_web_client_id(region).unwrap();
    let header = json!({"alg":"ES256", "kid":"removal", "typ":"JWT"});
    let sign = |claims| SecretString::new(sign_compact(&key, &header, &claims));
    let access = sign(json!({
        "iss": ISS, "aud": client, "client_id": client, "exp": START_TIME + 60,
        "sub": subject, "mode": "access", "type": "user", "properties": {"id": account}
    }));
    let id = sign(json!({
        "iss": ISS, "aud": client, "azp": client, "sub": subject,
        "iat": START_TIME, "exp": START_TIME + 300, "auth_time": START_TIME,
        "amr": ["pwd"], "sid": "session", "nonce": "nonce",
        "at_hash": base64url_encode(&sha256(access.expose().as_bytes())[..16])
    }));
    verifier
        .verify(&head, sha256(b"nonce"), &id, &access, at)
        .unwrap()
}

#[test]
fn regional_removal_requires_a_supported_ledger() {
    let enrollment = fresh();
    let removal = regional_removal(enrollment);
    assert_eq!(removal.durability(), Durability::Required);
    let debug = format!("{removal:?}");
    for value in [
        ISS,
        regional_client().as_str(),
        "restore-user",
        "restore-subject",
        &A.to_string(),
        &enrollment.to_string(),
    ] {
        assert!(!debug.contains(value));
    }

    let dir = tempfile::tempdir().unwrap();
    let files = Arc::new(FileIdentityLedger::new(
        HomeRegion::Eu,
        TenantId(T),
        dir.path().into(),
    ));
    let recorder = IdentityRecorder::new(files.clone(), Arc::new(OsRandom));
    assert!(recorder.append(fresh(), removal.clone(), now()).is_err());
    assert!(files
        .append_locked(&IdentityLedgerEntry {
            entry_id: fresh(),
            region: HomeRegion::Eu,
            revoked_at: now(),
            revocation: removal.clone(),
        })
        .is_err());
    assert!(files.read_all().unwrap().is_empty());

    let native = Native::new();
    let ledger = &native.h.identity_ledger;
    let recorder = IdentityRecorder::new(ledger.clone(), Arc::new(OsRandom));
    ledger.set_failing(true);
    assert!(recorder.append(fresh(), removal.clone(), now()).is_err());
    ledger.set_failing(false);
    assert!(ledger.read_all().unwrap().is_empty());
    recorder.append(fresh(), removal, now()).unwrap();
    let entries = ledger.read_all().unwrap();
    for store in native_stores(&native) {
        assert!(store.apply_missing(&entries, now()).is_err());
        store.mark_restored().unwrap();
        assert!(store.reconcile_identity(&entries, now()).is_err());
        assert!(store.fenced().unwrap());
        assert_eq!(store.checkpoint().unwrap(), None);
    }
}

#[test]
fn an_organization_ledger_cannot_clear_a_regional_restore() {
    let Some(db) = IdentityDb::create("regional_unsupported") else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let ledger = Arc::new(FileIdentityLedger::new(
        HomeRegion::Eu,
        TenantId(T),
        dir.path().into(),
    ));
    let open = || {
        let client = Client::connect(&db.restore_url, NoTls).unwrap();
        PgIdentityRestore::open(HomeRegion::Eu, client, ledger.clone(), now())
    };
    // Readable but unable to account for this enrollment, including on startup.
    assert!(open().is_err());
    db.restore_elsewhere();
    let (restore, started) = open().unwrap();
    assert_eq!(started, Startup::Fenced);
    assert!(restore.reconcile(now()).is_err());
    assert!(restore.fenced().unwrap());
    assert_eq!(restore.checkpoint().unwrap(), None);

    let evidence = removal_evidence(HomeRegion::Eu, "restore-user", "restore-subject");
    assert!(restore
        .remove_regional_binding(
            TenantId(T),
            ActorId(A),
            fresh(),
            &evidence,
            UnixTime(support::START_TIME)
        )
        .is_err());
    assert!(ledger.read_all().unwrap().is_empty());

    // The existing deployment has no enrollments. Its normal recovery still works.
    db.superuser()
        .batch_execute("DELETE FROM regional_auth_bindings")
        .unwrap();
    assert!(restore.reconcile(now()).unwrap().lifted);
    assert_eq!(open().unwrap().1, Startup::Ready { redone: 0 });
}

// The private scope lock is required even for an empty composite. Grant it
// only on disposable databases. Mutation needs a separate opt-in.
#[cfg(unix)]
fn enable_history_lock(owner: &mut Client) {
    owner
        .batch_execute(
            "BEGIN;
         GRANT maktab_preauth TO CURRENT_USER WITH INHERIT FALSE, SET TRUE;
         SET LOCAL ROLE maktab_preauth;
         GRANT EXECUTE ON FUNCTION public.auth_lock_org_history(
            uuid,text,text,text,text,uuid[],uuid[],uuid[],uuid[],uuid[],bigint,bigint) TO maktab_identity_restore;
         RESET ROLE;
         REVOKE maktab_preauth FROM CURRENT_USER GRANTED BY CURRENT_USER;
         COMMIT;",
        )
        .unwrap();
}

#[cfg(unix)]
#[test]
fn single_tenant_history_cannot_replay_or_lift_outside_its_scope() {
    use maktab_server::auth::ledger_files::SingleTenantBindingLedger;

    let Some(db) = IdentityDb::with_fixture("regional_scope", |_| {}) else {
        return;
    };
    let mut su = db.superuser();
    let enrollment = su
        .query_one("SELECT enrollment_id FROM regional_auth_bindings", &[])
        .unwrap()
        .get(0);
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    for name in ["identity-revocations", "regional-binding-removals"] {
        std::fs::create_dir(root.join(name)).unwrap();
    }
    let ledger = Arc::new(
        SingleTenantBindingLedger::provision(
            &root,
            HomeRegion::Eu,
            AuthEnvironment::Qa,
            TenantId(T),
            fresh(),
        )
        .unwrap(),
    );
    let open = || {
        let client = Client::connect(&db.restore_url, NoTls).unwrap();
        PgIdentityRestore::open(HomeRegion::Eu, client, ledger.clone(), now())
    };
    assert!(open().is_err());
    enable_history_lock(&mut su);
    let (restore, started) = open().unwrap();
    assert_eq!(started, Startup::Ready { redone: 0 });
    su.batch_execute("UPDATE seed_auth_restore_state SET ledger_checkpoint = to_timestamp(100)")
        .unwrap();

    // Keep a valid handle open while replacing the snapshot underneath it.
    // Neither startup nor recovery can rely on a check done at construction.
    let refused = |su: &mut Client, change: &str| {
        db.restore_backup();
        su.batch_execute(change).unwrap();
        let snapshot = |su: &mut Client| -> String {
            su.query_one(
                "SELECT jsonb_build_array(
                    (SELECT jsonb_agg(a ORDER BY entry_id) FROM auth_ledger_applied a),
                    (SELECT jsonb_agg(b ORDER BY tenant_id) FROM org_identity_bindings b),
                    (SELECT jsonb_agg(r) FROM regional_auth_bindings r),
                    (SELECT jsonb_agg(s) FROM web_sessions s))::text",
                &[],
            )
            .unwrap()
            .get(0)
        };
        let before = snapshot(su);
        let unchanged = |su: &mut Client| {
            assert_eq!(restore.checkpoint().unwrap(), Some(UnixTime(100)));
            assert!(snapshot(su) == before, "partial replay after {change}");
        };
        assert!(matches!(open(), Err(StoreError::Unavailable)), "{change}");
        assert!(!restore.fenced().unwrap());
        unchanged(su);
        restore.mark_restored().unwrap();
        assert_eq!(open().unwrap().1, Startup::Fenced);
        assert_eq!(
            restore.reconcile(now()),
            Err(StoreError::Unavailable),
            "{change}"
        );
        assert!(restore.fenced().unwrap());
        unchanged(su);
    };

    // Even an empty history and a disabled second tenant must fail closed.
    let pooled = "INSERT INTO org_identity_bindings
        (tenant_id, org_handle, region, environment, identity_mode)
        VALUES (gen_random_uuid(), 'other', 'eu', 'qa', 'default_hamza_sso')";
    refused(&mut su, pooled);
    refused(
        &mut su,
        "INSERT INTO auth_ledger_applied VALUES (gen_random_uuid(), now())",
    );
    let recorder = IdentityRecorder::new(ledger.clone(), Arc::new(OsRandom));
    recorder
        .append(
            fresh(),
            IdentityRevocation::Binding {
                tenant: TenantId(T),
                binding_ver: 2,
                enabled: false,
            },
            UnixTime(101),
        )
        .unwrap();
    recorder
        .append(fresh(), regional_removal(enrollment), UnixTime(102))
        .unwrap();
    for change in [
        pooled,
        "DELETE FROM org_members; DELETE FROM org_identity_bindings",
        "DELETE FROM org_members; UPDATE org_identity_bindings SET tenant_id = gen_random_uuid()",
        "UPDATE org_identity_bindings SET region = 'us'",
        "UPDATE org_identity_bindings SET environment = 'stage'",
        "UPDATE org_identity_bindings SET identity_mode = 'ksa_local_only'",
        "UPDATE regional_auth_bindings SET client_id = 'other'",
        "INSERT INTO identities (id, iss, sub) VALUES (gen_random_uuid(), 'https://other.example', 'other')",
        "UPDATE web_sessions SET issuer = 'https://other.example'",
        "INSERT INTO devices (tenant_id, actor_id, device_id, jkt, client, status)
         SELECT tenant_id, actor_id, gen_random_uuid(), decode(repeat('ab', 32), 'hex'), 1, 'active'
         FROM org_members",
        "INSERT INTO dpop_replay VALUES (decode(repeat('aa', 32), 'hex'),
             decode(repeat('bb', 32), 'hex'), now())",
    ] {
        refused(&mut su, change);
    }
    db.restore_elsewhere();
    let done = restore.reconcile(now()).unwrap();
    assert!(done.lifted && done.redone == 2 && done.signed_out == 1);
    assert_eq!(restore.checkpoint().unwrap(), Some(UnixTime(100)));
}

#[cfg(unix)]
fn workspace_ledger(
    scope: maktab_protocol::drive::DriveScope,
) -> (tempfile::TempDir, MembershipLedger) {
    let dir = tempfile::tempdir().unwrap();
    let ledger =
        MembershipLedger::provision(&dir.path().canonicalize().unwrap(), scope, fresh()).unwrap();
    (dir, ledger)
}

// Only the disposable database opts in. Give the login no table access.
#[cfg(unix)]
fn enable_drive_observation(owner: &mut Client) {
    owner.batch_execute(
        "BEGIN;
         GRANT maktab_storage_definer, maktab_collab_definer TO CURRENT_USER WITH INHERIT FALSE, SET TRUE;
         SET LOCAL ROLE maktab_storage_definer;
         GRANT EXECUTE ON FUNCTION public.auth_lock_drive_workspace(uuid,uuid,text),
             public.auth_drive_receipts(uuid,uuid,text) TO maktab_identity_restore;
         RESET ROLE;
         SET LOCAL ROLE maktab_collab_definer;
         GRANT EXECUTE ON FUNCTION public.auth_drive_members(uuid,uuid,text) TO maktab_identity_restore;
         RESET ROLE;
         REVOKE maktab_storage_definer, maktab_collab_definer FROM CURRENT_USER GRANTED BY CURRENT_USER;
         COMMIT;"
    ).unwrap();
}

#[cfg(unix)]
fn regional_workspace(
    owner: &mut Client,
    region: HomeRegion,
) -> maktab_protocol::drive::DriveScope {
    use maktab_protocol::{drive::DriveScope, WorkspaceId};
    let scope = DriveScope {
        tenant_id: TenantId(T),
        workspace_id: WorkspaceId(fresh()),
        region,
    };
    let qa = AuthEnvironment::Qa;
    owner
        .execute(
            "UPDATE org_identity_bindings SET region=$1",
            &[&region.as_str()],
        )
        .unwrap();
    owner
        .execute(
            "UPDATE regional_auth_bindings SET client_id=$1",
            &[&qa.maktab_web_client_id(region).unwrap()],
        )
        .unwrap();
    owner
        .execute("INSERT INTO organizations(tenant_id) VALUES ($1)", &[&T])
        .unwrap();
    owner
        .execute(
            "INSERT INTO workspaces(tenant_id,workspace_id,home_region,quota_bytes)
                       VALUES ($1,$2,$3,1000)",
            &[&T, &scope.workspace_id.0, &region.as_str()],
        )
        .unwrap();
    owner
        .execute(
            "INSERT INTO workspace_members(tenant_id,workspace_id,principal_id,kind)
                       VALUES ($1,$2,$3,'member')",
            &[&T, &scope.workspace_id.0, &A],
        )
        .unwrap();

    scope
}

#[cfg(unix)]
#[test]
fn private_membership_checks_one_current_workspace_for_the_registered_account() {
    use maktab_protocol::{drive::DriveScope, WorkspaceId};
    use maktab_server::clock::{Clock, ManualClock};

    struct Expiring(ManualClock);
    impl Clock for Expiring {
        fn now(&self) -> UnixTime {
            let time = self.0.now();
            self.0.advance(30);
            time
        }
    }

    for (region, suffix) in [
        (HomeRegion::Us, "member_us"),
        (HomeRegion::MeKsa, "member_ksa"),
        (HomeRegion::Eu, "member_eu"),
    ] {
        let Some(db) = IdentityDb::with_fixture(suffix, |_| {}) else {
            return;
        };
        let mut owner = db.superuser();
        let scope = regional_workspace(&mut owner, region);
        let inventories = DisposableStore::new(scope);
        let (_drive_dir, drive) = inventories.workspace();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        for name in ["identity-revocations", "regional-binding-removals"] {
            std::fs::create_dir(root.join(name)).unwrap();
        }
        let ledger = inventories.identity(&root);
        let at = UnixTime(support::START_TIME);
        let clock = ManualClock::new(at);
        let evidence = removal_evidence(region, "restore-user", "restore-subject");
        enable_history_lock(&mut owner);
        let connection = Client::connect(&db.restore_url, NoTls).unwrap();
        let (restore, started) =
            PgIdentityRestore::open(region, connection, ledger.clone(), at).unwrap();
        assert_eq!(started, Startup::Ready { redone: 0 });
        let check =
            || restore.check_regional_membership(scope, &drive, &inventories, 1, &evidence, &clock);
        let denied = Err(StoreError::Unavailable);
        assert_eq!(check(), denied);
        // Synthetic opt-in on this database only. No table grants.
        owner
            .batch_execute(
                "BEGIN;
                 GRANT maktab_preauth TO CURRENT_USER WITH INHERIT FALSE, SET TRUE;
                 SET LOCAL ROLE maktab_preauth;
                 GRANT EXECUTE ON FUNCTION public.auth_matches_regional_member(
                    uuid,uuid,text,text,text,text,text,text,bigint,bigint,uuid[])
                    TO maktab_identity_restore;
                 RESET ROLE;
                 REVOKE maktab_preauth FROM CURRENT_USER GRANTED BY CURRENT_USER;
                 COMMIT;",
            )
            .unwrap();
        assert_eq!(check(), denied, "identity opt-in alone is insufficient");
        enable_drive_observation(&mut owner);
        assert_eq!(check(), Ok(()));
        for other in [HomeRegion::Eu, HomeRegion::Us, HomeRegion::MeKsa] {
            if other != region {
                // Even an identical account and subject cannot cross web clients.
                let foreign = removal_evidence(other, "restore-user", "restore-subject");
                assert_eq!(
                    restore.check_regional_membership(
                        scope,
                        &drive,
                        &inventories,
                        1,
                        &foreign,
                        &clock
                    ),
                    denied
                );
            }
        }
        owner
            .batch_execute("UPDATE org_identity_bindings SET identity_mode='ksa_local_only'")
            .unwrap();
        assert_eq!(check(), denied);
        if region != HomeRegion::Eu {
            continue;
        }
        db.restore_backup();
        assert_eq!(check(), Ok(()));
        let unscoped = db
            .restore(&Arc::new(ObjectLockedIdentityLedger::new(region)))
            .0;
        assert_eq!(
            unscoped.check_regional_membership(scope, &drive, &inventories, 1, &evidence, &clock),
            denied
        );
        for wrong in [
            DriveScope {
                tenant_id: TenantId(fresh()),
                ..scope
            },
            DriveScope {
                workspace_id: WorkspaceId(fresh()),
                ..scope
            },
            DriveScope {
                region: HomeRegion::Us,
                ..scope
            },
        ] {
            assert_eq!(
                restore.check_regional_membership(
                    wrong,
                    &drive,
                    &inventories,
                    1,
                    &evidence,
                    &clock
                ),
                denied
            );
        }
        for other in [
            removal_evidence(region, "other-user", "restore-subject"),
            removal_evidence(region, "restore-user", "changed-subject"),
        ] {
            assert_eq!(
                restore.check_regional_membership(scope, &drive, &inventories, 1, &other, &clock),
                denied
            );
        }
        clock.set(at.plus(60));
        assert_eq!(check(), denied);
        clock.set(at);
        assert_eq!(
            restore.check_regional_membership(
                scope,
                &drive,
                &inventories,
                1,
                &evidence,
                &Expiring(ManualClock::new(at))
            ),
            denied
        );
        for change in [
            "UPDATE org_identity_bindings SET enabled=false",
            "UPDATE org_identity_bindings SET binding_ver=2",
            "UPDATE org_identity_bindings SET environment='stage'",
            "UPDATE org_identity_bindings SET region='us'",
            "UPDATE regional_auth_bindings SET client_id='other'",
            "INSERT INTO identities (id,iss,sub) VALUES (gen_random_uuid(), 'https://other.example', 'other')",
            "INSERT INTO organization_logins (tenant_id,issuer,client_id,enabled,binding_ver)
             SELECT tenant_id,issuer,client_id,true,1 FROM org_members CROSS JOIN regional_auth_bindings",
            "UPDATE org_members SET status='removed'",
            "UPDATE org_members SET status='suspended'",
            "UPDATE org_members SET role='guest'",
            "UPDATE org_members SET status='suspended';
             WITH other AS (INSERT INTO identities (id,iss,sub)
                SELECT gen_random_uuid(),iss,'other' FROM identities RETURNING id)
             INSERT INTO org_members (tenant_id,actor_id,role,status)
                SELECT tenant_id,id,'owner','active' FROM org_identity_bindings CROSS JOIN other",
            "DELETE FROM org_members",
            "DELETE FROM regional_auth_bindings",
        ] {
            owner.batch_execute(change).unwrap();
            assert_eq!(check(), denied, "{change}");
            db.restore_backup();
        }
        for change in [
            "UPDATE workspace_members SET kind='guest'",
            "UPDATE workspace_members SET active=false",
            "UPDATE workspace_members SET expires_at=now()",
            "UPDATE workspace_members SET principal_id=gen_random_uuid()",
            "UPDATE workspaces SET reconcile_pending=true",
            "DELETE FROM workspace_members",
        ] {
            owner.batch_execute(change).unwrap();
            assert_eq!(check(), denied, "{change}");
            owner
                .batch_execute(
                    "UPDATE workspaces SET reconcile_pending=false;
                 DELETE FROM workspace_members;
                 INSERT INTO workspace_members(tenant_id,workspace_id,principal_id,kind,expires_at)
                 SELECT tenant_id,workspace_id,id,'member',now()+interval '1 hour'
                   FROM workspaces CROSS JOIN identities",
                )
                .unwrap();
            assert_eq!(check(), Ok(()));
        }
        // The requested workspace exists and has the right member, in another home.
        let wrong_home = DriveScope {
            workspace_id: WorkspaceId(fresh()),
            ..scope
        };
        owner
            .execute(
                "WITH w AS (
                INSERT INTO workspaces(tenant_id,workspace_id,home_region,quota_bytes)
                VALUES ($1,$2,'us',1000) RETURNING tenant_id,workspace_id)
             INSERT INTO workspace_members(tenant_id,workspace_id,principal_id,kind)
             SELECT tenant_id,workspace_id,$3,'member' FROM w",
                &[&T, &wrong_home.workspace_id.0, &A],
            )
            .unwrap();
        let (other_dir, other_drive) = workspace_ledger(wrong_home);
        let other_inventories =
            FixtureInventories::provisioned(wrong_home, &root, other_dir.path());
        assert_eq!(
            restore.check_regional_membership(
                wrong_home,
                &other_drive,
                &other_inventories,
                1,
                &evidence,
                &clock
            ),
            denied
        );
        assert!(ledger.read_all().unwrap().is_empty());
        assert_eq!(restore.checkpoint().unwrap(), None);
        restore.mark_restored().unwrap();
        assert_eq!(check(), denied);
        assert!(restore.fenced().unwrap());
        db.restore_elsewhere();
        assert_eq!(check(), denied);
        db.restore_backup();
        assert_eq!(check(), Ok(()));
        let enrollment = owner
            .query_one("SELECT enrollment_id FROM regional_auth_bindings", &[])
            .unwrap()
            .get(0);
        let recorder = IdentityRecorder::new(ledger.clone(), Arc::new(OsRandom));
        let removal = fresh();
        recorder
            .append(removal, regional_removal(enrollment), at)
            .unwrap();
        inventories.assert_file(
            InventoryFile::Regional(removal),
            &root
                .join("regional-binding-removals")
                .join(removal.to_string()),
        );
        assert_eq!(check(), denied);
        assert!(flag(
            &mut owner,
            "SELECT EXISTS (SELECT FROM regional_auth_bindings)
             AND NOT EXISTS (SELECT FROM auth_ledger_applied)"
        ));
        assert_eq!(
            restore
                .apply_missing(&ledger.read_all().unwrap(), at)
                .unwrap(),
            Some(1)
        );
        assert_eq!(check(), denied);
        // Even with its receipt applied, a resurrected enrollment is not current.
        owner
            .batch_execute(
                "INSERT INTO regional_auth_bindings SELECT * FROM seed_regional_auth_bindings",
            )
            .unwrap();
        assert_eq!(check(), denied);
        owner
            .batch_execute("UPDATE regional_auth_bindings SET enrollment_id=gen_random_uuid()")
            .unwrap();
        assert_eq!(check(), Ok(()));
        // A restore can replay a newer binding version without its settings.
        let binding = fresh();
        recorder
            .append(
                binding,
                IdentityRevocation::Binding {
                    tenant: scope.tenant_id,
                    binding_ver: 2,
                    enabled: true,
                },
                at,
            )
            .unwrap();
        inventories.assert_file(
            InventoryFile::Binding(binding),
            &root.join("identity-revocations").join(binding.to_string()),
        );
        assert_eq!(check(), denied);
        assert_eq!(
            restore
                .apply_missing(&ledger.read_all().unwrap(), at)
                .unwrap(),
            Some(1)
        );
        assert_eq!(
            restore.check_regional_membership(scope, &drive, &inventories, 2, &evidence, &clock),
            denied
        );
        owner.batch_execute(
            "INSERT INTO organization_logins (tenant_id,issuer,client_id,enabled,binding_ver)
             SELECT tenant_id,issuer,client_id,false,2 FROM org_members CROSS JOIN regional_auth_bindings",
        ).unwrap();
        inventories.snapshot().require_every_file(|source| {
            restore.check_regional_membership(scope, &drive, source, 2, &evidence, &clock)
        });
        assert_eq!(check(), denied);
    }
}

#[cfg(unix)]
fn enable_org_operations(owner: &mut Client) {
    owner.batch_execute(
        "BEGIN;
         GRANT maktab_preauth TO CURRENT_USER WITH INHERIT FALSE, SET TRUE;
         SET LOCAL ROLE maktab_preauth;
         GRANT EXECUTE ON FUNCTION public.auth_org_transition(uuid,uuid,uuid,text,boolean),
            public.auth_matches_regional_member(uuid,uuid,text,text,text,text,text,text,bigint,bigint,uuid[])
            TO maktab_identity_restore;
         RESET ROLE;
         REVOKE maktab_preauth FROM CURRENT_USER GRANTED BY CURRENT_USER;
         COMMIT;"
    ).unwrap();
}

#[cfg(unix)]
fn open_offline_org(
    db: &IdentityDb,
    region: HomeRegion,
    owner: &mut Client,
    root: &std::path::Path,
) -> (PgIdentityRestore, Arc<dyn IdentityLedgerSink>) {
    use maktab_server::auth::ledger_files::SingleTenantBindingLedger;

    let root = root.canonicalize().unwrap();
    for name in ["identity-revocations", "regional-binding-removals"] {
        std::fs::create_dir(root.join(name)).unwrap();
    }
    let ledger = Arc::new(
        SingleTenantBindingLedger::provision(
            &root,
            region,
            AuthEnvironment::Qa,
            TenantId(T),
            fresh(),
        )
        .unwrap(),
    );
    enable_history_lock(owner);
    enable_org_operations(owner);
    let client = Client::connect(&db.restore_url, NoTls).unwrap();
    let (restore, started) =
        PgIdentityRestore::open(region, client, ledger.clone(), now()).unwrap();
    assert_eq!(started, Startup::Ready { redone: 0 });
    (restore, ledger)
}

#[cfg(unix)]
fn drive_tenure(owner: &mut Client, actor: Uuid) -> Uuid {
    owner
        .query_one(
            "SELECT tenure FROM workspace_members WHERE principal_id=$1",
            &[&actor],
        )
        .unwrap()
        .get(0)
}

#[cfg(unix)]
#[test]
fn observation_requires_current_drive_history_even_with_a_clear_workspace_fence() {
    use maktab_protocol::{drive::DriveScope, WorkspaceId};
    use maktab_server::clock::{Clock, ManualClock};

    // Simulate storage losing the pinned tail after the first successful
    // scan. Cooperative writers cannot do this while the handle is locked.
    struct LoseTail(std::path::PathBuf, std::sync::atomic::AtomicUsize);
    impl Clock for LoseTail {
        fn now(&self) -> UnixTime {
            if self.1.fetch_add(1, std::sync::atomic::Ordering::Relaxed) == 2 {
                std::fs::remove_file(&self.0).unwrap();
            }
            UnixTime(support::START_TIME)
        }
    }

    for (region, suffix) in [
        (HomeRegion::MeKsa, "observe_drive_ksa"),
        (HomeRegion::Eu, "observe_drive_eu"),
        (HomeRegion::Us, "observe_drive_us"),
    ] {
        let Some(db) = IdentityDb::with_fixture(suffix, |_| {}) else {
            return;
        };
        let mut owner = db.superuser();
        let scope = regional_workspace(&mut owner, region);
        let identity = tempfile::tempdir().unwrap();
        let (restore, _) = open_offline_org(&db, region, &mut owner, identity.path());
        enable_drive_observation(&mut owner);
        let clock = ManualClock::new(UnixTime(support::START_TIME));
        let evidence = removal_evidence(region, "restore-user", "restore-subject");
        let denied = Err(StoreError::Unavailable);
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let id = fresh();
        let mut drive = MembershipLedger::provision(&root, scope, id).unwrap();
        let inventories = FixtureInventories::provisioned(scope, identity.path(), &root);
        let check = |ledger: &MembershipLedger| {
            restore.check_regional_membership(scope, ledger, &inventories, 1, &evidence, &clock)
        };
        let stale = MembershipLedger::open(&root, scope, id, drive.head()).unwrap();
        let (_other_dir, other) = workspace_ledger(DriveScope {
            workspace_id: WorkspaceId(fresh()),
            ..scope
        });
        assert_eq!(check(&other), denied);
        assert_eq!(check(&drive), Ok(()));
        let mut busy = owner.transaction().unwrap();
        busy.query_one("SELECT acl_epoch FROM workspaces FOR UPDATE", &[])
            .unwrap();
        assert_eq!(check(&drive), denied);
        busy.rollback().unwrap();

        let mut admin = db.db.connect_admin_role().0;
        let mut app = db.db.connect_app().0;
        let original = drive_tenure(&mut owner, A);
        owner
            .batch_execute(
                "CREATE TEMP TABLE original AS TABLE workspace_members;
             CREATE TEMP TABLE backup AS TABLE workspaces;",
            )
            .unwrap();
        drive
            .revoke_membership(&mut admin, ActorId(A), original, Restriction::Remove)
            .unwrap();
        inventories.record(&root, InventoryFile::DriveMembership(1));
        assert_eq!(check(&drive), denied);

        // Restore a consistent backup from before the restriction. Neither
        // the identity inputs nor the clear workspace fence reveal the loss.
        owner
            .batch_execute(
                "CREATE TEMP TABLE removal AS TABLE drive_ledger_applied;
                 DELETE FROM drive_ledger_applied;
                 DELETE FROM workspaces;
                 INSERT INTO workspaces TABLE backup;
                 INSERT INTO workspace_members TABLE original;",
            )
            .unwrap();
        assert!(flag(
            &mut owner,
            "SELECT NOT reconcile_pending FROM workspaces"
        ));
        assert_eq!(
            check(&stale),
            denied,
            "an old handle must rescan the directory"
        );
        assert_eq!(check(&drive), denied, "unapplied removal");
        assert_eq!(drive_tenure(&mut owner, A), original);
        // Even a different tenure and the correct applied receipt cannot
        // make an older workspace epoch current.
        owner
            .batch_execute(
                "INSERT INTO drive_ledger_applied TABLE removal;
             UPDATE workspace_members SET tenure=gen_random_uuid()",
            )
            .unwrap();
        assert_eq!(check(&drive), denied, "stale ACL epoch");
        owner
            .batch_execute(
                "DELETE FROM drive_ledger_applied;
             DELETE FROM workspace_members;
             INSERT INTO workspace_members TABLE original",
            )
            .unwrap();
        drive
            .reconcile_membership(&mut app, &mut admin, ActorId(A), now())
            .unwrap();
        assert_eq!(check(&drive), denied);

        // An old tenure alongside valid applied receipts is still revoked.
        owner
            .batch_execute("INSERT INTO workspace_members TABLE original")
            .unwrap();
        assert_eq!(check(&drive), denied);
        owner
            .batch_execute(
                "DELETE FROM workspace_members;
             INSERT INTO workspace_members(tenant_id,workspace_id,principal_id,kind)
             SELECT tenant_id,workspace_id,principal_id,kind FROM original",
            )
            .unwrap();
        let new = drive_tenure(&mut owner, A);
        assert_ne!(new, original);
        assert_eq!(check(&drive), Ok(()));
        let (empty_dir, empty) = workspace_ledger(scope);
        let empty_inventory =
            FixtureInventories::provisioned(scope, identity.path(), empty_dir.path());
        assert_eq!(
            restore.check_regional_membership(
                scope,
                &empty,
                &empty_inventory,
                1,
                &evidence,
                &clock
            ),
            denied,
            "cannot omit applied history"
        );
        let file = root.join("00000000000000000001");
        let bytes = std::fs::read(&file).unwrap();
        let loss = LoseTail(file.clone(), Default::default());
        assert_eq!(
            restore.check_regional_membership(scope, &drive, &inventories, 1, &evidence, &loss),
            denied,
            "the initial successful scan cannot authorize the observation"
        );
        assert!(!file.exists());
        assert_eq!(check(&drive), denied);
        std::fs::write(&file, bytes).unwrap();

        drive
            .revoke_membership(
                &mut admin,
                ActorId(A),
                new,
                Restriction::Ends(UnixTime(4_102_444_800)),
            )
            .unwrap();
        inventories.record(&root, InventoryFile::DriveMembership(2));
        inventories.require_every_file(|source| {
            restore.check_regional_membership(scope, &drive, source, 1, &evidence, &clock)
        });
        owner
            .batch_execute("CREATE TEMP TABLE intact AS TABLE drive_ledger_applied")
            .unwrap();
        for change in [
            "UPDATE drive_ledger_applied SET audit_pending=true",
            "UPDATE drive_ledger_applied SET membership_after=gen_random_uuid() WHERE membership_limit IS NOT NULL",
            "UPDATE drive_ledger_applied SET membership_limit=membership_limit+1 WHERE membership_limit IS NOT NULL",
            "UPDATE drive_ledger_applied SET membership_checksum=NULL WHERE membership_limit IS NOT NULL",
            "DELETE FROM drive_ledger_applied WHERE membership_limit IS NOT NULL",
            "INSERT INTO drive_ledger_applied(tenant_id,workspace_id) SELECT tenant_id,workspace_id FROM workspaces",
        ] {
            owner.batch_execute(change).unwrap();
            assert_eq!(check(&drive), denied, "{change}");
            owner.batch_execute("DELETE FROM drive_ledger_applied; INSERT INTO drive_ledger_applied TABLE intact").unwrap();
        }
        assert_eq!(check(&drive), Ok(()));
        owner
            .batch_execute(
                "ALTER TABLE workspace_members DISABLE TRIGGER workspace_member_tenure;
             UPDATE workspace_members SET expires_at=to_timestamp(4102444800.25);
             ALTER TABLE workspace_members ENABLE TRIGGER workspace_member_tenure",
            )
            .unwrap();
        assert_eq!(check(&drive), denied, "expiry widened on the same tenure");
    }
}

#[cfg(unix)]
#[test]
fn failed_drive_commit_and_replayed_predecessor_affect_the_whole_observation() {
    use maktab_server::clock::ManualClock;

    let Some(db) = IdentityDb::with_fixture("observe_drive_chain", |_| {}) else {
        return;
    };
    let mut owner = db.superuser();
    let scope = regional_workspace(&mut owner, HomeRegion::MeKsa);
    let identity = tempfile::tempdir().unwrap();
    let inventories = DisposableStore::new(scope);
    let (restore, _) = inventories.restore(&db, &mut owner, identity.path());
    enable_drive_observation(&mut owner);
    let (dir, mut drive) = inventories.workspace();
    let clock = ManualClock::new(UnixTime(support::START_TIME));
    let evidence = removal_evidence(scope.region, "restore-user", "restore-subject");
    let check = |ledger: &MembershipLedger| {
        restore.check_regional_membership(scope, ledger, &inventories, 1, &evidence, &clock)
    };
    let denied = Err(StoreError::Unavailable);
    let other = ActorId(fresh());
    owner
        .execute(
            "INSERT INTO workspace_members(tenant_id,workspace_id,principal_id,kind)
        SELECT tenant_id,workspace_id,$1,'member' FROM workspaces",
            &[&other.0],
        )
        .unwrap();
    let original = drive_tenure(&mut owner, other.0);
    let mut admin = db.db.connect_admin_role().0;
    let mut app = db.db.connect_app().0;
    owner
        .batch_execute(
            "CREATE TEMP TABLE original AS TABLE workspace_members;
         CREATE TEMP TABLE backup AS TABLE workspaces;
         CREATE FUNCTION stop_write() RETURNS trigger LANGUAGE plpgsql
         AS $$ BEGIN RAISE EXCEPTION 'reject commit after append'; END $$;
         CREATE CONSTRAINT TRIGGER stop_write AFTER INSERT ON drive_ledger_applied
         DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION stop_write()",
        )
        .unwrap();
    let head = drive.head();
    assert!(drive
        .revoke_membership(
            &mut admin,
            other,
            original,
            Restriction::ToGuest {
                shorten_to: Some(UnixTime(4_102_444_800))
            }
        )
        .is_err());
    assert_ne!(drive.head(), head);
    let root = dir.path().canonicalize().unwrap();
    let first = root.join("00000000000000000001");
    inventories.assert_file(InventoryFile::DriveMembership(1), &first);
    let updated = drive.head();
    drop(drive);
    let reopen = |pin| {
        MembershipLedger::open_with_inventory(
            &root,
            scope,
            inventories.drive_id,
            pin,
            inventories.writer(),
        )
    };
    // The failed transaction left no SQL marker. Losing both the file and
    // the local head still cannot make the old state current.
    let bytes = std::fs::read(&first).unwrap();
    std::fs::remove_file(&first).unwrap();
    assert!(reopen(head).is_err());
    std::fs::write(&first, bytes).unwrap();
    let mut drive = reopen(updated).unwrap();
    owner
        .batch_execute("DROP TRIGGER stop_write ON drive_ledger_applied")
        .unwrap();
    assert!(flag(&mut owner, "SELECT NOT reconcile_pending AND NOT EXISTS (SELECT FROM drive_ledger_applied) FROM workspaces"));
    assert_eq!(check(&drive), denied);
    drive
        .reconcile_membership(&mut app, &mut admin, ActorId(A), now())
        .unwrap();
    assert_eq!(check(&drive), Ok(()), "a different member became a guest");
    let guest = drive_tenure(&mut owner, other.0);
    drive
        .revoke_membership(&mut admin, other, guest, Restriction::Remove)
        .unwrap();
    inventories.assert_file(
        InventoryFile::DriveMembership(2),
        &dir.path().join("00000000000000000002"),
    );
    assert_eq!(check(&drive), Ok(()));

    // A second replay rotates the intermediate UUID. Only the receipt link
    // identifies it as the input to the later removal on this timeline.
    owner
        .batch_execute(
            "DELETE FROM drive_ledger_applied;
         DELETE FROM workspace_members;
         DELETE FROM workspaces;
         INSERT INTO workspaces TABLE backup;
         INSERT INTO workspace_members TABLE original;",
        )
        .unwrap();
    assert_eq!(check(&drive), denied);
    drive
        .reconcile_membership(&mut app, &mut admin, ActorId(A), now())
        .unwrap();
    assert_eq!(check(&drive), Ok(()));
    let replayed: Uuid = owner
        .query_one(
            "SELECT membership_after FROM drive_ledger_applied
        WHERE membership_limit IS NOT NULL",
            &[],
        )
        .unwrap()
        .get(0);
    assert_ne!(replayed, guest);
    owner.execute(
        "INSERT INTO workspace_members(tenant_id,workspace_id,principal_id,kind,expires_at,tenure)
         SELECT tenant_id,workspace_id,$1,'guest',to_timestamp(4102444800),$2 FROM workspaces",
        &[&other.0, &replayed]
    ).unwrap();
    assert_eq!(check(&drive), denied, "resurrected replay outcome");
    owner
        .execute(
            "DELETE FROM workspace_members WHERE principal_id=$1",
            &[&other.0],
        )
        .unwrap();
    owner
        .execute("UPDATE workspace_members SET tenure=$1", &[&original])
        .unwrap();
    assert_eq!(
        check(&drive),
        denied,
        "another actor cannot inherit a revoked tenure"
    );
}

#[cfg(unix)]
#[test]
fn interleaved_org_receipts_follow_one_sequence_and_keep_tenures_separate() {
    use maktab_server::auth::MemberStatus::{Removed, Suspended};

    const B: Uuid = Uuid::from_u128(0x1D_00B1);
    fn member(owner: &mut Client, actor: Uuid) -> (String, Uuid) {
        let row = owner
            .query_one(
                "SELECT status, tenure FROM org_members WHERE tenant_id=$1 AND actor_id=$2",
                &[&T, &actor],
            )
            .unwrap();
        (row.get(0), row.get(1))
    }

    let Some(db) = IdentityDb::with_fixture("org_interleaved", |owner| {
        owner
            .execute(
                "INSERT INTO identities(id,iss,sub) VALUES ($1,$2,'second-subject')",
                &[&B, &ISS],
            )
            .unwrap();
        owner
            .execute(
                "INSERT INTO org_members(tenant_id,actor_id,role,status)
                       VALUES ($1,$2,'member','active')",
                &[&T, &B],
            )
            .unwrap();
    }) else {
        return;
    };
    let mut owner = db.superuser();
    let dir = tempfile::tempdir().unwrap();
    let (restore, ledger) = open_offline_org(&db, HomeRegion::Eu, &mut owner, dir.path());
    let revoke = |actor, tenure, status, time| {
        restore.revoke_org_membership(TenantId(T), ActorId(actor), tenure, status, UnixTime(time))
    };
    let a = member(&mut owner, A).1;
    let b = member(&mut owner, B).1;
    assert_eq!(revoke(B, a, Removed, 40), Err(StoreError::Unavailable));
    assert!(ledger.read_all().unwrap().is_empty());

    // The wall clock runs backwards across the two actors.
    revoke(A, a, Suspended, 30).unwrap();
    let suspended_a = member(&mut owner, A).1;
    assert_ne!(suspended_a, a);
    assert_eq!(member(&mut owner, B), ("active".to_owned(), b));
    revoke(B, b, Suspended, 20).unwrap();
    assert_eq!(member(&mut owner, A), ("suspended".to_owned(), suspended_a));

    // Save a snapshot with two applied IDs and a genuine new tenure for B.
    owner
        .execute(
            "UPDATE org_members SET status='active' WHERE actor_id=$1",
            &[&B],
        )
        .unwrap();
    let later_b = member(&mut owner, B).1;
    assert_ne!(later_b, b);
    owner
        .batch_execute(
            "CREATE TABLE prefix_members AS TABLE org_members;
             CREATE TABLE prefix_applied AS TABLE auth_ledger_applied;",
        )
        .unwrap();
    revoke(A, suspended_a, Removed, 10).unwrap();
    assert_eq!(member(&mut owner, B), ("active".to_owned(), later_b));
    let history = ledger.read_all().unwrap();
    let receipts: Vec<_> = history
        .iter()
        .map(|entry| {
            let IdentityRevocation::RegionalMember {
                actor,
                tenure,
                status,
                sequence,
                ..
            } = entry.revocation
            else {
                panic!("unexpected receipt kind")
            };
            (sequence, actor.0, tenure, status)
        })
        .collect();
    assert_eq!(
        receipts,
        [
            (3, A, suspended_a, Removed),
            (2, B, b, Suspended),
            (1, A, a, Suspended)
        ]
    );

    // A foreign tenure on just one actor blocks the entire recovery.
    db.restore_elsewhere();
    owner
        .execute(
            "UPDATE org_members SET tenure=$1 WHERE actor_id=$2",
            &[&a, &B],
        )
        .unwrap();
    assert_eq!(restore.reconcile(now()), Err(StoreError::Unavailable));
    assert!(restore.fenced().unwrap());
    assert!(flag(
        &mut owner,
        "SELECT NOT EXISTS (SELECT FROM auth_ledger_applied)"
    ));
    assert_eq!(member(&mut owner, A), ("active".to_owned(), a));

    // Observe replay order at each update. Final statuses alone cannot
    // distinguish a direct removal from suspension followed by removal.
    db.restore_elsewhere();
    owner.batch_execute(&format!(
        "CREATE FUNCTION require_org_order() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN
           IF (SELECT count(*) FROM public.auth_ledger_applied) <>
              (CASE WHEN OLD.actor_id = '{A}' AND OLD.status='active' AND NEW.status='suspended' THEN 1
                    WHEN OLD.actor_id = '{B}' AND OLD.status='active' AND NEW.status='suspended' THEN 2
                    WHEN OLD.actor_id = '{A}' AND OLD.status='suspended' AND NEW.status='removed' THEN 3
                    ELSE -1 END) THEN
             RAISE EXCEPTION 'unexpected organization replay order';
           END IF;
           RETURN NEW;
         END $$;
         CREATE TRIGGER require_org_order BEFORE UPDATE ON org_members
            FOR EACH ROW EXECUTE FUNCTION require_org_order();"
    )).unwrap();
    let full = restore.reconcile(now()).unwrap();
    assert!(full.lifted && full.redone == 3);
    assert_eq!(member(&mut owner, A).0, "removed");
    let (status, replayed_b) = member(&mut owner, B);
    assert_eq!(status, "suspended");
    assert_ne!(replayed_b, b);
    assert_eq!(restore.reconcile(now()).unwrap().redone, 0);

    owner
        .batch_execute(
            "DELETE FROM seed_org_members;
             INSERT INTO seed_org_members TABLE prefix_members;
             INSERT INTO seed_auth_ledger_applied TABLE prefix_applied;",
        )
        .unwrap();
    db.restore_elsewhere();
    let partial = restore.reconcile(now()).unwrap();
    assert!(partial.lifted && partial.redone == 1);
    assert_eq!(member(&mut owner, A).0, "removed");
    assert_eq!(member(&mut owner, B), ("active".to_owned(), later_b));
    assert_eq!(ledger.read_all().unwrap(), history);
}

/// Every sign-out an organization without devices can make, by kind.
#[cfg(unix)]
fn composite_sign_outs() -> [IdentityRevocation; 4] {
    let sid_mac = Mac32::from_bytes(SID);
    [
        IdentityRevocation::Session {
            tenant: TenantId(T),
            handle_mac: Mac32::from_bytes(HANDLE),
        },
        IdentityRevocation::SessionsForSid {
            issuer: Issuer::parse(ISS).unwrap(),
            sid_mac,
        },
        IdentityRevocation::Family {
            tenant: TenantId(T),
            family: F,
        },
        IdentityRevocation::FamiliesForSid { sid_mac },
    ]
}

/// The live server's sign-out: an id of its own, without asking any ledger.
#[cfg(unix)]
fn sign_out_as(app: &mut Client, entry: Uuid) {
    let mut tx = app_tx(app);
    tx.query(
        "SELECT session_id FROM auth_revoke_session($1, $2)",
        &[&HANDLE.as_slice(), &entry],
    )
    .unwrap();
    tx.commit().unwrap();
}

#[cfg(unix)]
#[test]
fn sign_outs_do_not_block_the_offline_composite() {
    let Some(db) = IdentityDb::with_fixture("signout_composite", |_| {}) else {
        return;
    };
    let mut owner = db.superuser();
    let dir = tempfile::tempdir().unwrap();
    let (restore, ledger) = open_offline_org(&db, HomeRegion::Eu, &mut owner, dir.path());
    let open = || {
        let client = Client::connect(&db.restore_url, NoTls).unwrap();
        PgIdentityRestore::open(HomeRegion::Eu, client, ledger.clone(), now())
    };
    // The composite refuses each of these receipts, as storage that is down would.
    let writer = PgIdentityRevocations::new(
        db.app(),
        IdentityRecorder::new(ledger.clone(), Arc::new(OsRandom)),
    )
    .unwrap();
    for revocation in composite_sign_outs() {
        writer.revoke(revocation, now()).unwrap();
    }
    let direct = fresh();
    sign_out_as(&mut db.app(), direct);
    assert!(session_revoked(&mut owner));
    assert!(ledger.read_all().unwrap().is_empty());
    let receipts = "SELECT NOT EXISTS (SELECT FROM auth_ledger_applied) \
        AND (SELECT array_agg(entry_kind ORDER BY entry_kind COLLATE \"C\") = \
                ARRAY['families_for_sid', 'family', 'session', 'session', 'sessions_for_sid'] \
               FROM auth_signout_applied)";
    assert!(flag(&mut owner, receipts));

    // Startup, the fenced reconcile and the offline writer all go on.
    assert_eq!(open().unwrap().1, Startup::Ready { redone: 0 });
    restore.mark_restored().unwrap();
    assert!(restore.reconcile(now()).unwrap().lifted);
    let tenure: Uuid = owner
        .query_one("SELECT tenure FROM org_members", &[])
        .unwrap()
        .get(0);
    restore
        .revoke_org_membership(
            TenantId(T),
            ActorId(A),
            tenure,
            MemberStatus::Suspended,
            now(),
        )
        .unwrap();

    // The backup is from before the sign-outs, and no file names them. Lifting the fence
    // ends the session it brings back.
    db.restore_elsewhere();
    assert!(!session_revoked(&mut owner));
    assert!(flag(
        &mut owner,
        "SELECT NOT EXISTS (SELECT FROM auth_signout_applied)"
    ));
    assert_eq!(open().unwrap().1, Startup::Fenced);
    let done = restore.reconcile(now()).unwrap();
    assert_eq!(
        (done.redone, done.signed_out, done.lifted),
        (1, 1, true),
        "the membership is ended again and the session signed out"
    );
    assert!(session_revoked(&mut owner));
    let again = restore.reconcile(now()).unwrap();
    assert_eq!(
        (again.redone, again.signed_out, again.lifted),
        (0, 0, false)
    );

    // A backup that holds receipts of sign-outs restores the same way, twice.
    sign_out_as(&mut db.app(), direct);
    owner
        .batch_execute("INSERT INTO seed_auth_signout_applied SELECT * FROM auth_signout_applied")
        .unwrap();
    for _ in 0..2 {
        db.restore_elsewhere();
        let done = restore.reconcile(now()).unwrap();
        assert!(done.lifted && done.redone == 1 && done.signed_out == 1);
        assert!(flag(
            &mut owner,
            "SELECT count(*) = 1 FROM auth_signout_applied"
        ));
        assert_eq!(open().unwrap().1, Startup::Ready { redone: 0 });
    }

    // An id without a file is still lost history, also when a sign-out has the same one.
    // That is what the receipt of a sign-out from before 0913 looks like.
    for unknown in [fresh(), direct] {
        db.restore_backup();
        assert_eq!(open().unwrap().1, Startup::Ready { redone: 1 });
        owner
            .execute(
                "INSERT INTO auth_ledger_applied (entry_id) VALUES ($1)",
                &[&unknown],
            )
            .unwrap();
        assert!(matches!(open(), Err(StoreError::Unavailable)));
        restore.mark_restored().unwrap();
        assert_eq!(restore.reconcile(now()), Err(StoreError::Unavailable));
        assert!(restore.fenced().unwrap());
        assert!(flag(
            &mut owner,
            "SELECT count(*) = 2 FROM auth_ledger_applied"
        ));
    }
}

#[cfg(unix)]
#[test]
fn a_sign_out_cannot_claim_a_pending_regional_receipt() {
    let Some(db) = IdentityDb::with_fixture("signout_claims", |_| {}) else {
        return;
    };
    let mut owner = db.superuser();
    let dir = tempfile::tempdir().unwrap();
    let (restore, ledger) = open_offline_org(&db, HomeRegion::Eu, &mut owner, dir.path());
    let row = owner
        .query_one(
            "SELECT (SELECT enrollment_id FROM regional_auth_bindings), \
                    (SELECT tenure FROM org_members)",
            &[],
        )
        .unwrap();
    let recorder = IdentityRecorder::new(ledger.clone(), Arc::new(OsRandom));
    let pending = [
        IdentityRevocation::Binding {
            tenant: TenantId(T),
            binding_ver: 2,
            enabled: true,
        },
        regional_removal(row.get(0)),
        IdentityRevocation::RegionalMember {
            tenant: TenantId(T),
            actor: ActorId(A),
            tenure: row.get(1),
            status: MemberStatus::Suspended,
            sequence: 1,
        },
    ];
    let mut app = db.app();
    let mut claim = || {
        for entry in ledger.read_all().unwrap() {
            sign_out_as(&mut app, entry.entry_id);
        }
    };
    for revocation in pending {
        recorder.append(fresh(), revocation, now()).unwrap();
    }
    let replayed = "SELECT NOT EXISTS (SELECT FROM regional_auth_bindings) \
        AND (SELECT binding_ver = 2 FROM org_identity_bindings) \
        AND (SELECT status = 'suspended' FROM org_members) \
        AND (SELECT count(*) = 3 FROM auth_ledger_applied) \
        AND (SELECT count(*) = 3 FROM auth_signout_applied)";

    // The application names each pending entry as its own sign-out first.
    claim();
    assert!(flag(
        &mut owner,
        "SELECT NOT EXISTS (SELECT FROM auth_ledger_applied)"
    ));
    let client = Client::connect(&db.restore_url, NoTls).unwrap();
    let started = PgIdentityRestore::open(HomeRegion::Eu, client, ledger.clone(), now())
        .unwrap()
        .1;
    assert_eq!(started, Startup::Ready { redone: 3 });
    assert!(flag(&mut owner, replayed));

    db.restore_elsewhere();
    claim();
    let done = restore.reconcile(now()).unwrap();
    assert!(done.lifted && done.redone == 3);
    assert!(flag(&mut owner, replayed));
    assert_eq!(restore.reconcile(now()).unwrap().redone, 0);
}

#[test]
fn receipts_of_different_kinds_never_stand_in_for_each_other() {
    let Some(db) = IdentityDb::create("signout_kinds") else {
        return;
    };
    db.restore_backup();
    let mut su = db.superuser();
    let ledger = Arc::new(ObjectLockedIdentityLedger::new(HomeRegion::Eu));
    let entry_id = fresh();
    // The sign-outs come first, so that they would hide the device if only ids counted.
    for revocation in [
        IdentityRevocation::Session {
            tenant: TenantId(T),
            handle_mac: Mac32::from_bytes(HANDLE),
        },
        IdentityRevocation::Family {
            tenant: TenantId(T),
            family: F,
        },
        IdentityRevocation::Device {
            tenant: TenantId(T),
            device: DeviceId(D),
        },
    ] {
        ledger
            .append_locked(&IdentityLedgerEntry {
                entry_id,
                region: HomeRegion::Eu,
                revoked_at: now(),
                revocation,
            })
            .unwrap();
    }
    let mut app = db.app();
    let mut tx = app_tx(&mut app);
    tx.query(
        "SELECT * FROM auth_revoke_families_for_sid($1, $2)",
        &[&[0x23u8; 32].as_slice(), &entry_id],
    )
    .unwrap();
    tx.commit().unwrap();
    let holds = |su: &mut Client, signouts: i64| {
        assert!(session_revoked(su) && family_revoked(su));
        assert!(flag(su, "SELECT status = 'revoked' FROM devices"));
        assert!(flag(
            su,
            &format!(
                "SELECT (SELECT count(*) = 1 FROM auth_ledger_applied) \
                    AND (SELECT count(*) = {signouts} FROM auth_signout_applied)"
            )
        ));
    };
    assert!(!session_revoked(&mut su) && !family_revoked(&mut su));
    assert_eq!(db.restore(&ledger).1, Startup::Ready { redone: 3 });
    holds(&mut su, 3);
    assert_eq!(db.restore(&ledger).1, Startup::Ready { redone: 0 });

    db.restore_elsewhere();
    let (restore, started) = db.restore(&ledger);
    assert_eq!(started, Startup::Fenced);
    let done = restore.reconcile(now()).unwrap();
    assert!(done.lifted && done.redone == 3);
    holds(&mut su, 2);
    assert_eq!(restore.reconcile(now()).unwrap().redone, 0);
}

const AGAIN_HANDLE: [u8; 32] = [0x61; 32];
const AGAIN_SESSION: &str = "handle_mac = decode(repeat('61', 32), 'hex')";
const AGAIN_FAMILY: &str = "id = '00000000-0000-0000-0000-0000001d00f2'";

/// A new browser session and a new native sign-in of the seeded member, both of the
/// upstream session the seeded ones have.
fn sign_in_again(client: &mut Client) {
    insert_session(client, &AGAIN_HANDLE, "0 seconds").unwrap();
    client
        .execute(
            "INSERT INTO grant_families (id, tenant_id, device_id, sid_mac, jkt, policy_ver, \
                 assurance, auth_time, absolute_until) \
             VALUES ('00000000-0000-0000-0000-0000001d00f2', $1, $2, $3, $4, 1, 2, now(), \
                 now() + interval '30 days')",
            &[&T, &D, &SID.as_slice(), &JKT.as_slice()],
        )
        .unwrap();
    assert!(flag(
        client,
        "SELECT (SELECT count(DISTINCT sid_mac) = 1 AND count(*) = 2 FROM web_sessions) \
            AND (SELECT count(DISTINCT sid_mac) = 1 AND count(*) = 2 FROM grant_families)"
    ));
}

/// How many of the sessions and native sign-ins of [`sign_in_again`] still work.
fn again_live(client: &mut Client) -> (i64, i64) {
    let row = client
        .query_one(
            &format!(
                "SELECT (SELECT count(*) FROM web_sessions \
                          WHERE {AGAIN_SESSION} AND revoked_at IS NULL), \
                        (SELECT count(*) FROM grant_families \
                          WHERE {AGAIN_FAMILY} AND revoked_at IS NULL)"
            ),
            &[],
        )
        .unwrap();
    (row.get(0), row.get(1))
}

/// Before 0913 a sign-out left its id with the lasting changes, without its kind. Such a
/// row proves nothing, so the sign-out is made once more and then has its own receipt.
#[test]
fn sign_outs_recorded_before_their_own_receipts_are_made_again_once() {
    let Some(db) = IdentityDb::create("signout_upgrade") else {
        return;
    };
    let mut su = db.superuser();
    let mut covered = 0;
    for op in IDENTITY_OPS {
        db.restore_backup();
        let ledger = Arc::new(ObjectLockedIdentityLedger::new(HomeRegion::Eu));
        let entry = run_op(&db, &ledger, op);
        if ledger.read_all().unwrap()[0].revocation.durability() == Durability::Required {
            continue;
        }
        covered += 1;
        su.batch_execute(
            "INSERT INTO auth_ledger_applied SELECT entry_id, applied_at FROM auth_signout_applied; \
             DELETE FROM auth_signout_applied; \
             DELETE FROM seed_auth_ledger_applied; \
             INSERT INTO seed_auth_ledger_applied SELECT * FROM auth_ledger_applied;",
        )
        .unwrap();
        let both = |su: &mut Client| {
            flag(
                su,
                &format!(
                    "SELECT (SELECT array_agg(entry_id) = ARRAY['{entry}'::uuid] \
                               FROM auth_ledger_applied) \
                        AND (SELECT array_agg(entry_id) = ARRAY['{entry}'::uuid] \
                               FROM auth_signout_applied)"
                ),
            )
        };
        for redone in [1, 0] {
            let (_, started) = db.restore(&ledger);
            assert_eq!(started, Startup::Ready { redone }, "{}", op.name);
            assert!(both(&mut su), "{}", op.name);
        }

        // The person signs in again, in the browser and natively, under the same upstream
        // session. The sign-out was made again once, so later startups leave both alone.
        sign_in_again(&mut su);
        for _ in 0..2 {
            let (restore, started) = db.restore(&ledger);
            assert_eq!(started, Startup::Ready { redone: 0 }, "{}", op.name);
            assert!(!restore.fenced().unwrap(), "{}", op.name);
            assert_eq!(again_live(&mut su), (1, 1), "{}", op.name);
            assert!((op.holds)(&mut su) && both(&mut su), "{}", op.name);
        }

        // A backup with both new sign-ins and every receipt: nothing is left to replay,
        // and the fence alone signs them out, with the two older ones of the backup.
        su.batch_execute(&format!(
            "INSERT INTO seed_web_sessions SELECT * FROM web_sessions WHERE {AGAIN_SESSION}; \
             INSERT INTO seed_grant_families SELECT * FROM grant_families WHERE {AGAIN_FAMILY}; \
             INSERT INTO seed_auth_signout_applied SELECT * FROM auth_signout_applied;"
        ))
        .unwrap();
        db.restore_elsewhere();
        let (restore, started) = db.restore(&ledger);
        assert_eq!(started, Startup::Fenced, "{}", op.name);
        assert_eq!(again_live(&mut su), (1, 1), "{}", op.name);
        let done = restore.reconcile(now()).unwrap();
        assert_eq!(
            (done.redone, done.signed_out, done.lifted),
            (0, 4, true),
            "{}",
            op.name
        );
        assert_eq!(again_live(&mut su), (0, 0), "{}", op.name);
        drop(restore);
        su.batch_execute(&format!(
            "DELETE FROM seed_web_sessions WHERE {AGAIN_SESSION}; \
             DELETE FROM seed_grant_families WHERE {AGAIN_FAMILY}; \
             DELETE FROM seed_auth_signout_applied;"
        ))
        .unwrap();

        // The backup has only the older receipt.
        db.restore_elsewhere();
        let (restore, started) = db.restore(&ledger);
        assert_eq!(started, Startup::Fenced, "{}", op.name);
        let done = restore.reconcile(now()).unwrap();
        assert!(done.lifted && done.redone == 1, "{}", op.name);
        assert!((op.holds)(&mut su) && both(&mut su), "{}", op.name);
        assert_eq!(restore.reconcile(now()).unwrap().redone, 0, "{}", op.name);
        su.batch_execute("DELETE FROM seed_auth_ledger_applied")
            .unwrap();
    }
    assert_eq!(covered, 5);
}

#[cfg(unix)]
#[test]
fn disabled_org_binding_requires_a_new_version_and_matching_settings() {
    use maktab_server::clock::ManualClock;

    let Some(db) = IdentityDb::with_fixture("org_reactivation", |_| {}) else {
        return;
    };
    let mut owner = db.superuser();
    let scope = regional_workspace(&mut owner, HomeRegion::Eu);
    let (drive_dir, drive) = workspace_ledger(scope);
    enable_drive_observation(&mut owner);
    let dir = tempfile::tempdir().unwrap();
    let (restore, ledger) = open_offline_org(&db, HomeRegion::Eu, &mut owner, dir.path());
    let recorder = IdentityRecorder::new(ledger.clone(), Arc::new(OsRandom));
    let at = UnixTime(support::START_TIME);
    let clock = ManualClock::new(at);
    let evidence = removal_evidence(scope.region, "restore-user", "restore-subject");
    let inventories = FixtureInventories::provisioned(scope, dir.path(), drive_dir.path());
    let check = |version| {
        restore.check_regional_membership(scope, &drive, &inventories, version, &evidence, &clock)
    };
    let apply_binding = |binding_ver, enabled| {
        let id = fresh();
        recorder
            .append(
                id,
                IdentityRevocation::Binding {
                    tenant: scope.tenant_id,
                    binding_ver,
                    enabled,
                },
                UnixTime(binding_ver),
            )
            .unwrap();
        inventories.record(dir.path(), InventoryFile::Binding(id));
        assert_eq!(
            restore
                .apply_missing(&ledger.read_all().unwrap(), at)
                .unwrap(),
            Some(1)
        );
    };
    let denied = Err(StoreError::Unavailable);
    assert_eq!(check(1), Ok(()));
    apply_binding(2, false);
    assert!(flag(
        &mut owner,
        "SELECT binding_ver=2 AND NOT enabled FROM org_identity_bindings"
    ));

    // Everything else matches. The applied disable must block both
    // observation and fence lift even if someone flips the flag back.
    owner.batch_execute(
        "INSERT INTO organization_logins (tenant_id,issuer,client_id,enabled,binding_ver)
         SELECT tenant_id,issuer,client_id,false,2 FROM org_members CROSS JOIN regional_auth_bindings;
         UPDATE org_identity_bindings SET enabled=true;"
    ).unwrap();
    assert_eq!(check(2), denied);
    assert_eq!(
        restore.apply_missing(&ledger.read_all().unwrap(), at),
        Err(StoreError::Unavailable)
    );
    restore.mark_restored().unwrap();
    assert_eq!(restore.reconcile(at), Err(StoreError::Unavailable));
    assert!(restore.fenced().unwrap());
    owner
        .batch_execute("UPDATE org_identity_bindings SET enabled=false")
        .unwrap();
    assert!(restore.reconcile(at).unwrap().lifted);

    // A later receipt advances the version but replay never grants access.
    apply_binding(3, true);
    assert!(flag(
        &mut owner,
        "SELECT binding_ver=3 AND NOT enabled FROM org_identity_bindings"
    ));
    owner
        .batch_execute("UPDATE org_identity_bindings SET enabled=true")
        .unwrap();
    assert_eq!(check(3), denied);
    owner
        .batch_execute("UPDATE organization_logins SET binding_ver=3")
        .unwrap();
    assert_eq!(check(2), denied);
    assert_eq!(check(3), Ok(()));
    restore.mark_restored().unwrap();
    let current = restore.reconcile(at).unwrap();
    assert!(current.lifted && current.redone == 0);
    assert_eq!(check(3), Ok(()));

    db.restore_elsewhere();
    let older = restore.reconcile(at).unwrap();
    assert!(older.lifted && older.redone == 2);
    assert!(flag(
        &mut owner,
        "SELECT binding_ver=3 AND NOT enabled FROM org_identity_bindings"
    ));
    assert_eq!(check(3), denied);
}

#[cfg(unix)]
#[test]
fn org_revocation_replays_only_missing_receipts_and_never_regrants_a_tenure() {
    use maktab_server::auth::ledger_files::SingleTenantBindingLedger;
    use maktab_server::auth::MemberStatus::{Active, Removed, Suspended};
    use maktab_server::clock::ManualClock;
    use std::fs;

    fn tenure(owner: &mut Client) -> Uuid {
        owner
            .query_one("SELECT tenure FROM org_members", &[])
            .unwrap()
            .get(0)
    }

    for (region, suffix) in [
        (HomeRegion::MeKsa, "org_ksa"),
        (HomeRegion::Eu, "org_eu"),
        (HomeRegion::Us, "org_us"),
    ] {
        let Some(db) = IdentityDb::with_fixture(suffix, |_| {}) else {
            return;
        };
        let mut owner = db.superuser();
        let scope = regional_workspace(&mut owner, region);
        let inventories = DisposableStore::new(scope);
        let (_drive_dir, drive) = inventories.workspace();
        // Take a pre-revocation backup in this home, including the original tenure.
        owner.batch_execute(
            "UPDATE seed_org_identity_bindings SET region=(SELECT region FROM org_identity_bindings);
             UPDATE seed_regional_auth_bindings SET client_id=(SELECT client_id FROM regional_auth_bindings);"
        ).unwrap();
        let initial = tenure(&mut owner);
        let tenant = scope.tenant_id;
        let actor = ActorId(A);
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let receipts = root.join("regional-binding-removals");
        fs::create_dir(&receipts).unwrap();
        fs::create_dir(root.join("identity-revocations")).unwrap();
        let pin = inventories.identity_id;
        let ledger = inventories.identity(&root);
        let at = UnixTime(support::START_TIME);
        let clock = ManualClock::new(at);
        let evidence = removal_evidence(region, "restore-user", "restore-subject");
        let open = |sink: Arc<SingleTenantBindingLedger>| {
            let connection = Client::connect(&db.restore_url, NoTls).unwrap();
            PgIdentityRestore::open(region, connection, sink, at)
        };
        enable_history_lock(&mut owner);
        let (restore, _) = open(ledger.clone()).unwrap();
        let check =
            || restore.check_regional_membership(scope, &drive, &inventories, 1, &evidence, &clock);
        let revoke = |id, status| restore.revoke_org_membership(tenant, actor, id, status, at);
        let denied = Err(StoreError::Unavailable);
        assert_eq!(revoke(initial, Suspended), denied);
        enable_org_operations(&mut owner);
        enable_drive_observation(&mut owner);
        assert_eq!(check(), Ok(()));
        assert_eq!(revoke(initial, Active), denied);
        assert_eq!(revoke(fresh(), Removed), denied);
        assert_eq!(
            restore.revoke_org_membership(TenantId(fresh()), actor, initial, Removed, at),
            denied
        );
        assert_eq!(
            restore.revoke_org_membership(tenant, ActorId(fresh()), initial, Removed, at),
            denied
        );
        for other in [HomeRegion::MeKsa, HomeRegion::Eu, HomeRegion::Us] {
            if other == region {
                continue;
            }
            owner
                .execute(
                    "UPDATE org_identity_bindings SET region=$1",
                    &[&other.as_str()],
                )
                .unwrap();
            assert_eq!(revoke(initial, Suspended), denied);
            assert!(SingleTenantBindingLedger::open_with_inventory(
                &root,
                other,
                tenant,
                pin,
                inventories.writer()
            )
            .is_err());
        }
        db.restore_backup();
        owner
            .batch_execute("UPDATE org_identity_bindings SET identity_mode='ksa_local_only'")
            .unwrap();
        assert_eq!(revoke(initial, Suspended), denied);
        db.restore_elsewhere();
        assert_eq!(revoke(initial, Suspended), denied);
        db.restore_backup();
        let mut competing = db.superuser();
        let mut lock = competing.transaction().unwrap();
        lock.query_one("SELECT tenant_id FROM org_members FOR UPDATE", &[])
            .unwrap();
        assert_eq!(revoke(initial, Suspended), denied);
        lock.rollback().unwrap();
        assert!(ledger.read_all().unwrap().is_empty());

        // PostgreSQL aborts after the fsynced append. No duplicate on retry,
        // no observation or second mutation before startup repairs the gap.
        owner
            .batch_execute(
                "CREATE FUNCTION fail_org() RETURNS trigger LANGUAGE plpgsql AS $$
               BEGIN RAISE EXCEPTION 'synthetic failure'; END $$;
             CREATE TRIGGER fail_org BEFORE UPDATE ON org_members
               FOR EACH ROW EXECUTE FUNCTION fail_org();",
            )
            .unwrap();
        assert_eq!(revoke(initial, Suspended), denied);
        owner
            .batch_execute("DROP TRIGGER fail_org ON org_members")
            .unwrap();
        assert_eq!(tenure(&mut owner), initial);
        assert!(flag(
            &mut owner,
            "SELECT NOT EXISTS (SELECT FROM auth_ledger_applied)"
        ));
        let first = ledger.read_all().unwrap();
        assert_eq!(first.len(), 1);
        inventories.assert_file(
            InventoryFile::Regional(first[0].entry_id),
            &receipts.join(first[0].entry_id.to_string()),
        );
        assert_eq!(check(), denied);
        assert_eq!(revoke(initial, Suspended), denied);
        let app = PgIdentityRevocations::new(
            db.app(),
            IdentityRecorder::new(ledger.clone(), Arc::new(OsRandom)),
        )
        .unwrap();
        let forged = IdentityRevocation::RegionalMember {
            tenant,
            actor,
            tenure: fresh(),
            status: Removed,
            sequence: 2,
        };
        assert_eq!(forged.durability(), Durability::Required);
        assert_eq!(app.revoke(forged, at), denied);
        assert_eq!(ledger.read_all().unwrap(), first);
        let cold = || {
            SingleTenantBindingLedger::open_with_inventory(
                &root,
                region,
                tenant,
                pin,
                inventories.writer(),
            )
            .map(Arc::new)
        };
        assert_eq!(
            open(cold().unwrap()).unwrap().1,
            Startup::Ready { redone: 1 }
        );
        assert_eq!(
            open(ledger.clone()).unwrap().1,
            Startup::Ready { redone: 0 }
        );
        assert!(flag(
            &mut owner,
            "SELECT status='suspended' FROM org_members"
        ));
        let suspended = tenure(&mut owner);
        assert_ne!(suspended, initial);
        revoke(initial, Suspended).unwrap();
        assert_eq!(revoke(initial, Removed), denied);
        assert_eq!(revoke(suspended, Suspended), denied);
        assert_eq!(check(), denied);
        // Deliberately reverse wall-clock order. The trigger generates a
        // different intermediate tenure on every restore.
        restore
            .revoke_org_membership(tenant, actor, suspended, Removed, UnixTime(1))
            .unwrap();
        revoke(suspended, Removed).unwrap();
        assert_eq!(revoke(tenure(&mut owner), Suspended), denied);
        let history = ledger.read_all().unwrap();
        assert_eq!(history.len(), 2);
        assert!(flag(&mut owner, "SELECT status='removed' FROM org_members"));
        let second = history
            .iter()
            .find(|e| e.entry_id != first[0].entry_id)
            .unwrap();
        let path = receipts.join(second.entry_id.to_string());
        inventories.assert_file(InventoryFile::Regional(second.entry_id), &path);
        let saved = fs::read(&path).unwrap();
        fs::remove_file(&path).unwrap();
        // Independent publication catches the loss even before reading SQL.
        assert!(cold().is_err());
        fs::write(&path, &saved).unwrap();

        // Applied markers cannot skip an earlier membership receipt.
        owner
            .execute(
                "DELETE FROM auth_ledger_applied WHERE entry_id=$1",
                &[&first[0].entry_id],
            )
            .unwrap();
        restore.mark_restored().unwrap();
        assert!(restore.reconcile(at).is_err());
        assert!(restore.fenced().unwrap());
        db.restore_elsewhere();
        assert!(restore.reconcile_identity(&first, at).is_err());
        fs::write(&path, b"{").unwrap();
        assert!(restore.reconcile(at).is_err());
        assert!(restore.fenced().unwrap());
        assert_eq!(tenure(&mut owner), initial);
        fs::write(&path, &saved).unwrap();
        owner
            .batch_execute("UPDATE org_members SET tenure=gen_random_uuid()")
            .unwrap();
        assert!(restore.reconcile(at).is_err());
        assert!(restore.fenced().unwrap());
        db.restore_elsewhere();
        let done = restore.reconcile(at).unwrap();
        assert!(done.lifted && done.redone == 2);
        assert!(flag(&mut owner, "SELECT status='removed' FROM org_members"));
        assert_eq!(check(), denied);
        assert_eq!(restore.reconcile(at).unwrap().redone, 0);

        // A backup after removal keeps both receipts. A later re-enrollment
        // must survive its own backup, including a second restore.
        let snapshot = |owner: &mut Client| {
            owner.batch_execute(
            "DELETE FROM seed_org_members; INSERT INTO seed_org_members SELECT * FROM org_members;
             DELETE FROM seed_auth_ledger_applied;
             INSERT INTO seed_auth_ledger_applied SELECT * FROM auth_ledger_applied;"
        ).unwrap()
        };
        snapshot(&mut owner);
        owner
            .batch_execute("UPDATE org_members SET status='active'")
            .unwrap();
        db.restore_elsewhere();
        assert_eq!(restore.reconcile(at).unwrap().redone, 0);
        assert!(flag(&mut owner, "SELECT status='removed' FROM org_members"));
        owner
            .batch_execute("UPDATE org_members SET status='active'")
            .unwrap();
        let later = tenure(&mut owner);
        assert_ne!(later, initial);
        snapshot(&mut owner);
        db.restore_elsewhere();
        assert_eq!(restore.reconcile(at).unwrap().redone, 0);
        assert_eq!(tenure(&mut owner), later);
        inventories.snapshot().require_every_file(|source| {
            restore.check_regional_membership(scope, &drive, source, 1, &evidence, &clock)
        });
        assert_eq!(revoke(initial, Suspended), denied);
        assert_eq!(ledger.read_all().unwrap(), history);

        // A restored old tenure remains forbidden even with both IDs applied.
        owner
            .execute("UPDATE org_members SET tenure=$1", &[&initial])
            .unwrap();
        assert_eq!(check(), denied);
        assert!(open(ledger.clone()).is_err());
        restore.mark_restored().unwrap();
        assert!(restore.reconcile(at).is_err());
        assert!(restore.fenced().unwrap());
        db.restore_backup();
        assert_eq!(check(), Ok(()));
        revoke(later, Removed).unwrap();
        let last = ledger
            .read_all()
            .unwrap()
            .into_iter()
            .find(|entry| !history.contains(entry))
            .unwrap();
        inventories.assert_file(
            InventoryFile::Regional(last.entry_id),
            &receipts.join(last.entry_id.to_string()),
        );
        db.restore_elsewhere();
        assert_eq!(restore.reconcile(at).unwrap().redone, 1);
        assert!(flag(&mut owner, "SELECT status='removed' FROM org_members"));
        assert_eq!(check(), denied);
        assert_eq!(restore.checkpoint().unwrap(), None);
    }
}

#[cfg(unix)]
#[test]
fn private_removal_checks_evidence_before_recording_and_survives_rollback() {
    use maktab_server::auth::ledger_files::SingleTenantBindingLedger;
    use std::fs;

    let Some(db) = IdentityDb::with_fixture("regional_exact", |_| {}) else {
        return;
    };
    let mut owner = db.superuser();
    let enrollment: Uuid = owner
        .query_one("SELECT enrollment_id FROM regional_auth_bindings", &[])
        .unwrap()
        .get(0);
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let regional = root.join("regional-binding-removals");
    fs::create_dir(root.join("identity-revocations")).unwrap();
    fs::create_dir(&regional).unwrap();
    let tenant = TenantId(T);
    let actor = ActorId(A);
    let eu = HomeRegion::Eu;
    let at = UnixTime(support::START_TIME);
    let ledger = Arc::new(
        SingleTenantBindingLedger::provision(&root, eu, AuthEnvironment::Qa, tenant, fresh())
            .unwrap(),
    );
    let open = || {
        let client = Client::connect(&db.restore_url, NoTls).unwrap();
        PgIdentityRestore::open(eu, client, ledger.clone(), at).unwrap()
    };
    enable_history_lock(&mut owner);
    let (restore, started) = open();
    assert_eq!(started, Startup::Ready { redone: 0 });
    let evidence = removal_evidence(eu, "restore-user", "restore-subject");
    let remove = |id| restore.remove_regional_binding(tenant, actor, id, &evidence, at);

    // Even a valid exchange and the composite are inert on the installed schema.
    assert!(remove(enrollment).is_err());
    assert!(ledger.read_all().unwrap().is_empty());
    // Only this throwaway database opts into the private preflight.
    owner
        .batch_execute(
            "BEGIN;
         GRANT maktab_preauth TO CURRENT_USER WITH INHERIT FALSE, SET TRUE;
         SET LOCAL ROLE maktab_preauth;
         GRANT EXECUTE ON FUNCTION public.auth_lock_regional_removal(
            uuid,text,text,uuid,text,text,text,uuid,text) TO maktab_identity_restore;
         RESET ROLE;
         REVOKE maktab_preauth FROM CURRENT_USER GRANTED BY CURRENT_USER;
         COMMIT;",
        )
        .unwrap();

    // A simulator with region-wide replay has no single-tenant client scope.
    let simulator = Arc::new(ObjectLockedIdentityLedger::new(eu));
    assert!(db
        .restore(&simulator)
        .0
        .remove_regional_binding(tenant, actor, enrollment, &evidence, at)
        .is_err());
    assert!(simulator.read_all().unwrap().is_empty());

    // A successful scan is insufficient if the required append fails.
    struct MissingReceipt {
        acknowledge: bool,
    }
    impl IdentityLedgerSink for MissingReceipt {
        fn region(&self) -> HomeRegion {
            HomeRegion::Eu
        }

        fn regional_binding_scope(&self) -> maktab_server::auth::ledger::RegionalBindingScope {
            maktab_server::auth::ledger::RegionalBindingScope::SingleTenant {
                tenant: TenantId(T),
                client: maktab_protocol::auth::registered_client(
                    AuthEnvironment::Qa,
                    self.region(),
                )
                .unwrap(),
            }
        }

        fn read_all(&self) -> Result<Vec<IdentityLedgerEntry>, StoreError> {
            Ok(Vec::new())
        }

        fn append_locked(&self, _: &IdentityLedgerEntry) -> Result<(), StoreError> {
            if self.acknowledge {
                Ok(())
            } else {
                Err(StoreError::Unavailable)
            }
        }
    }
    for acknowledge in [false, true] {
        let client = Client::connect(&db.restore_url, NoTls).unwrap();
        let sink = Arc::new(MissingReceipt { acknowledge });
        let (broken, _) = PgIdentityRestore::open(eu, client, sink, at).unwrap();
        assert!(broken
            .remove_regional_binding(tenant, actor, enrollment, &evidence, at)
            .is_err());
    }
    assert!(flag(
        &mut owner,
        "SELECT EXISTS (SELECT FROM regional_auth_bindings)
        AND NOT EXISTS (SELECT FROM auth_ledger_applied)"
    ));

    assert!(remove(fresh()).is_err());
    assert!(restore
        .remove_regional_binding(TenantId(fresh()), actor, enrollment, &evidence, at)
        .is_err());
    assert!(restore
        .remove_regional_binding(tenant, ActorId(fresh()), enrollment, &evidence, at)
        .is_err());
    assert!(restore
        .remove_regional_binding(tenant, actor, enrollment, &evidence, at.plus(60))
        .is_err());
    // A new authorization may change sub even for the same Auth user.
    for other in [
        removal_evidence(eu, "Restore-user", "restore-subject"),
        removal_evidence(eu, "restore-user", "new-subject"),
        removal_evidence(HomeRegion::Us, "restore-user", "restore-subject"),
        removal_evidence(HomeRegion::MeKsa, "restore-user", "restore-subject"),
    ] {
        assert!(restore
            .remove_regional_binding(tenant, actor, enrollment, &other, at)
            .is_err());
    }
    owner
        .batch_execute("UPDATE org_identity_bindings SET region = 'us'")
        .unwrap();
    assert!(remove(enrollment).is_err());
    db.restore_elsewhere();
    assert!(remove(enrollment).is_err());
    assert!(restore.fenced().unwrap());
    db.restore_backup();
    fs::rename(&regional, root.join("missing")).unwrap();
    assert!(remove(enrollment).is_err());
    fs::rename(root.join("missing"), &regional).unwrap();
    assert!(ledger.read_all().unwrap().is_empty());
    assert!(flag(
        &mut owner,
        "SELECT EXISTS (SELECT FROM regional_auth_bindings)
        AND NOT EXISTS (SELECT FROM auth_ledger_applied)"
    ));

    remove(enrollment).unwrap();
    remove(enrollment).unwrap();
    let entries = ledger.read_all().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].revocation, regional_removal(enrollment));
    assert!(flag(&mut owner, "SELECT NOT EXISTS (SELECT FROM regional_auth_bindings)
        AND (SELECT count(*) = 1 FROM auth_ledger_applied)
        AND (SELECT jsonb_agg(i) FROM identities i) = (SELECT jsonb_agg(i) FROM seed_identities i)
        AND (SELECT jsonb_agg(m) FROM org_members m) = (SELECT jsonb_agg(m) FROM seed_org_members m)"));
    assert!(!session_revoked(&mut owner));
    assert_eq!(restore.checkpoint().unwrap(), None);
    db.restore_elsewhere();
    assert!(remove(enrollment).is_err());
    let done = restore.reconcile(at).unwrap();
    assert!(done.lifted && done.redone == 1);

    // A fresh enrollment of the identical pair survives the previous retry.
    let replacement: Uuid = owner
        .query_one(
            "INSERT INTO regional_auth_bindings (issuer,client_id,auth_user_id,actor_id,oidc_sub)
         SELECT issuer,client_id,auth_user_id,actor_id,oidc_sub FROM seed_regional_auth_bindings
         RETURNING enrollment_id",
            &[],
        )
        .unwrap()
        .get(0);
    assert_ne!(replacement, enrollment);
    remove(enrollment).unwrap();
    assert_eq!(ledger.read_all().unwrap(), entries);

    // Force rollback after append. Only startup may finish the missing receipt.
    owner
        .batch_execute(
            "CREATE FUNCTION fail_removal() RETURNS trigger LANGUAGE plpgsql AS $$
           BEGIN RAISE EXCEPTION 'synthetic failure'; END $$;
         CREATE TRIGGER fail_removal BEFORE DELETE ON regional_auth_bindings
           FOR EACH ROW EXECUTE FUNCTION fail_removal();",
        )
        .unwrap();
    assert!(remove(replacement).is_err());
    assert!(flag(
        &mut owner,
        "SELECT EXISTS (SELECT FROM regional_auth_bindings)
        AND (SELECT count(*) = 1 FROM auth_ledger_applied)"
    ));
    owner
        .batch_execute("DROP TRIGGER fail_removal ON regional_auth_bindings")
        .unwrap();
    assert!(remove(replacement).is_err());
    assert_eq!(ledger.read_all().unwrap().len(), 2);
    assert_eq!(open().1, Startup::Ready { redone: 1 });
    remove(replacement).unwrap();
    assert_eq!(ledger.read_all().unwrap().len(), 2);
    assert!(flag(
        &mut owner,
        "SELECT NOT EXISTS (SELECT FROM regional_auth_bindings)
        AND (SELECT count(*) = 2 FROM auth_ledger_applied)"
    ));
}

#[cfg(unix)]
#[test]
fn mixed_file_history_survives_restore_and_refuses_incomplete_snapshots() {
    use maktab_server::auth::ledger_files::SingleTenantBindingLedger;
    use std::fs;

    let Some(db) = IdentityDb::with_fixture("regional_files", |_| {}) else {
        return;
    };
    let mut su = db.superuser();
    let enrollment = su
        .query_one("SELECT enrollment_id FROM regional_auth_bindings", &[])
        .unwrap()
        .get(0);
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let org = root.join("identity-revocations");
    let regional = root.join("regional-binding-removals");
    fs::create_dir(&org).unwrap();
    fs::create_dir(&regional).unwrap();
    let tenant = FileIdentityLedger::new(HomeRegion::Eu, TenantId(T), org.clone());
    let moved = |binding_ver| IdentityLedgerEntry {
        entry_id: fresh(),
        region: HomeRegion::Eu,
        revoked_at: UnixTime(10),
        revocation: IdentityRevocation::Binding {
            tenant: TenantId(T),
            binding_ver,
            enabled: false,
        },
    };
    // Retain the preexisting format and history. Warm both handles before
    // appending through a different one.
    let first = moved(2);
    enable_history_lock(&mut su);
    let ledger = Arc::new(
        SingleTenantBindingLedger::provision(
            &root,
            HomeRegion::Eu,
            AuthEnvironment::Qa,
            TenantId(T),
            fresh(),
        )
        .unwrap(),
    );
    let open = || {
        let client = Client::connect(&db.restore_url, NoTls).unwrap();
        PgIdentityRestore::open(HomeRegion::Eu, client, ledger.clone(), now())
    };
    tenant.append_locked(&first).unwrap();
    let recorder = IdentityRecorder::new(ledger.clone(), Arc::new(OsRandom));
    let revocations = PgIdentityRevocations::new(db.app(), recorder.clone()).unwrap();
    let removal = regional_removal(enrollment);
    assert!(revocations.revoke(removal.clone(), now()).is_err());
    let stale = ledger.read_all().unwrap();
    assert_eq!(stale.as_slice(), std::slice::from_ref(&first));
    let id = fresh();
    recorder.append(id, removal.clone(), UnixTime(20)).unwrap();
    tenant.append_locked(&moved(3)).unwrap();
    su.batch_execute(
        "UPDATE auth_restore_state SET ledger_checkpoint = to_timestamp(100);
         UPDATE seed_auth_restore_state SET ledger_checkpoint = to_timestamp(100)",
    )
    .unwrap();
    let (restore, started) = open().unwrap();
    assert_eq!(started, Startup::Ready { redone: 3 });
    assert_eq!(
        restore.apply_missing(&stale, now()),
        Err(StoreError::Unavailable)
    );
    assert_eq!(open().unwrap().1, Startup::Ready { redone: 0 });
    let replayed = |su: &mut Client| {
        flag(
            su,
            "SELECT NOT EXISTS (SELECT FROM regional_auth_bindings)
            AND (SELECT binding_ver = 3 AND NOT enabled FROM org_identity_bindings)
            AND (SELECT count(*) = 3 FROM auth_ledger_applied)",
        )
    };
    assert!(replayed(&mut su));

    db.restore_elsewhere();
    assert!(restore.reconcile_identity(&stale, now()).is_err());
    for (store, file) in [(&org, first.entry_id), (&regional, id)] {
        let missing = root.join("missing");
        fs::rename(store, &missing).unwrap();
        assert!(restore.reconcile(now()).is_err());
        fs::rename(&missing, store).unwrap();
        let path = store.join(file.to_string());
        let bytes = fs::read(&path).unwrap();
        fs::write(&path, b"{").unwrap();
        assert!(restore.reconcile(now()).is_err());
        fs::write(&path, bytes).unwrap();
        assert!(restore.fenced().unwrap());
        assert_eq!(restore.checkpoint().unwrap(), Some(UnixTime(100)));
        assert!(flag(
            &mut su,
            "SELECT EXISTS (SELECT FROM regional_auth_bindings)
            AND (SELECT binding_ver = 1 AND enabled FROM org_identity_bindings)
            AND NOT EXISTS (SELECT FROM auth_ledger_applied)"
        ));
    }
    let done = restore.reconcile(now()).unwrap();
    assert!(done.lifted && done.redone == 3 && replayed(&mut su));
    assert_eq!(restore.reconcile(now()).unwrap().redone, 0);

    // A second receipt for the old enrollment cannot end the new one or
    // advance the organization's clock past a late tenant write.
    su.batch_execute(
        "INSERT INTO regional_auth_bindings (issuer, client_id, auth_user_id, actor_id, oidc_sub)
         SELECT issuer, client_id, auth_user_id, actor_id, oidc_sub FROM seed_regional_auth_bindings",
    )
    .unwrap();
    recorder
        .append(fresh(), removal, UnixTime(100_000))
        .unwrap();
    assert_eq!(open().unwrap().1, Startup::Ready { redone: 1 });
    assert_eq!(restore.checkpoint().unwrap(), Some(UnixTime(100)));
    ledger.append_locked(&moved(4)).unwrap();
    assert_eq!(open().unwrap().1, Startup::Ready { redone: 1 });
    assert!(flag(
        &mut su,
        "SELECT EXISTS (SELECT FROM regional_auth_bindings)
        AND (SELECT binding_ver = 4 FROM org_identity_bindings)"
    ));
    assert_eq!(tenant.read_all().unwrap().len(), 3);
}

#[test]
fn a_conflicting_enrollment_rolls_back_replay_until_the_correct_snapshot_is_restored() {
    let Some(db) = IdentityDb::create("regional_conflict") else {
        return;
    };
    let mut su = db.superuser();
    let enrollment: Uuid = su
        .query_one("SELECT enrollment_id FROM regional_auth_bindings", &[])
        .unwrap()
        .get(0);
    let ledger = Arc::new(ObjectLockedIdentityLedger::new(HomeRegion::Eu));
    let recorder = IdentityRecorder::new(ledger.clone(), Arc::new(OsRandom));
    // Replay something else first so a partial commit is observable.
    recorder
        .append(
            fresh(),
            IdentityRevocation::Session {
                tenant: TenantId(T),
                handle_mac: Mac32::from_bytes(HANDLE),
            },
            UnixTime(10_000),
        )
        .unwrap();
    let entry = fresh();
    recorder
        .append(entry, regional_removal(enrollment), UnixTime(10_001))
        .unwrap();

    // Only the copy is inconsistent. The immutable ledger and backup stay intact.
    su.batch_execute(
        "UPDATE auth_restore_state SET ledger_checkpoint = to_timestamp(100); \
         UPDATE regional_auth_bindings SET auth_user_id = 'Restore-user';",
    )
    .unwrap();
    let client = Client::connect(&db.restore_url, NoTls).unwrap();
    assert!(matches!(
        PgIdentityRestore::open(HomeRegion::Eu, client, ledger.clone(), now()),
        Err(StoreError::Unavailable)
    ));
    let unchanged = |su: &mut Client| {
        assert!(!session_revoked(su));
        assert!(flag(
            su,
            "SELECT NOT EXISTS (SELECT FROM auth_ledger_applied) \
                AND (SELECT ledger_checkpoint = to_timestamp(100) FROM auth_restore_state) \
                AND (SELECT auth_user_id = 'Restore-user' FROM regional_auth_bindings)"
        ));
    };
    unchanged(&mut su);

    su.batch_execute("UPDATE auth_restore_state SET reconcile_pending = true")
        .unwrap();
    let (restore, startup) = db.restore(&ledger);
    assert_eq!(startup, Startup::Fenced);
    assert_eq!(restore.reconcile(now()), Err(StoreError::Unavailable));
    assert!(restore.fenced().unwrap());
    unchanged(&mut su);

    db.restore_elsewhere();
    let done = restore.reconcile(now()).unwrap();
    assert!(done.lifted && done.redone == 2);
    assert!(!restore.fenced().unwrap());
    assert_eq!(
        restore.checkpoint().unwrap(),
        Some(UnixTime(10_001 - CHECKPOINT_MARGIN_SECS))
    );
    assert!(flag(
        &mut su,
        "SELECT NOT EXISTS (SELECT FROM regional_auth_bindings) \
            AND (SELECT count(*) = 1 FROM auth_ledger_applied) \
            AND (SELECT count(*) = 1 FROM auth_signout_applied)"
    ));
    assert_eq!(restore.reconcile(now()).unwrap().redone, 0);
}

#[test]
fn regional_removal_replays_only_the_original_enrollment() {
    let Some(db) = IdentityDb::create("regional_removal") else {
        return;
    };
    let mut su = db.superuser();
    // Include a second independent membership in both the database and the backup.
    su.batch_execute(
        "INSERT INTO org_identity_bindings \
             (tenant_id, org_handle, region, environment, identity_mode, enabled) \
         VALUES ('00000000-0000-0000-0000-0000000907a2', 'second', 'eu', 'qa', 'default_hamza_sso', true); \
         INSERT INTO org_members (tenant_id, actor_id, role, status) \
         SELECT '00000000-0000-0000-0000-0000000907a2', id, 'guest', 'suspended' FROM identities; \
         INSERT INTO seed_org_identity_bindings SELECT * FROM org_identity_bindings WHERE org_handle = 'second'; \
         INSERT INTO seed_org_members SELECT * FROM org_members WHERE role = 'guest';",
    ).unwrap();
    let unchanged = |su: &mut Client| {
        flag(
            su,
            "SELECT (SELECT jsonb_agg(i) FROM identities i) = \
                    (SELECT jsonb_agg(i) FROM seed_identities i) \
                AND (SELECT jsonb_agg(m ORDER BY tenant_id) FROM org_members m) = \
                    (SELECT jsonb_agg(m ORDER BY tenant_id) FROM seed_org_members m)",
        )
    };
    let present =
        |su: &mut Client| flag(su, "SELECT EXISTS (SELECT 1 FROM regional_auth_bindings)");
    let enrollment: Uuid = su
        .query_one("SELECT enrollment_id FROM regional_auth_bindings", &[])
        .unwrap()
        .get(0);
    let removal = regional_removal(enrollment);
    let ledger = Arc::new(ObjectLockedIdentityLedger::new(HomeRegion::Eu));
    let recorder = IdentityRecorder::new(ledger.clone(), Arc::new(OsRandom));
    assert!(db
        .revocations(&ledger)
        .revoke(removal.clone(), now())
        .is_err());
    assert!(ledger.read_all().unwrap().is_empty());
    let (restore, started) = db.restore(&ledger);
    assert_eq!(started, Startup::Ready { redone: 0 });
    let elsewhere = IdentityLedgerEntry {
        entry_id: fresh(),
        region: HomeRegion::Us,
        revoked_at: now(),
        revocation: removal.clone(),
    };
    assert_eq!(restore.apply_missing(&[elsewhere], now()).unwrap(), Some(0));
    assert!(present(&mut su));
    drop(restore);

    // A durable append followed by a crash before commit. Startup replays it once.
    let entry = fresh();
    recorder.append(entry, removal.clone(), now()).unwrap();
    assert_eq!(db.restore(&ledger).1, Startup::Ready { redone: 1 });
    assert!(!present(&mut su) && unchanged(&mut su));
    assert!(!session_revoked(&mut su));
    assert_eq!(db.restore(&ledger).1, Startup::Ready { redone: 0 });

    db.restore_elsewhere();
    let (restore, started) = db.restore(&ledger);
    assert_eq!(started, Startup::Fenced);
    ledger.set_failing(true);
    assert!(restore.reconcile(now()).is_err());
    assert!(restore.fenced().unwrap() && present(&mut su));
    ledger.set_failing(false);

    // Fail the lift after the delete. The applied marker and delete must roll back together.
    su.batch_execute("DELETE FROM auth_restore_state").unwrap();
    assert!(restore.reconcile(now()).is_err());
    assert!(restore.fenced().unwrap() && present(&mut su));
    assert!(!flag(
        &mut su,
        "SELECT EXISTS (SELECT 1 FROM auth_ledger_applied)"
    ));
    db.restore_elsewhere();
    let done = restore.reconcile(now()).unwrap();
    assert!(done.lifted && done.redone == 1);
    assert!(!present(&mut su) && unchanged(&mut su));
    assert_eq!(restore.reconcile(now()).unwrap().redone, 0);

    // A newer backup has the original marker and a new enrollment of the same
    // pair. A second ledger entry for the old enrollment must spare the new one.
    su.batch_execute(
        "INSERT INTO regional_auth_bindings (issuer, client_id, auth_user_id, actor_id, oidc_sub) \
         SELECT issuer, client_id, auth_user_id, actor_id, oidc_sub FROM seed_regional_auth_bindings; \
         DELETE FROM seed_regional_auth_bindings; \
         INSERT INTO seed_regional_auth_bindings SELECT * FROM regional_auth_bindings; \
         INSERT INTO seed_auth_ledger_applied SELECT * FROM auth_ledger_applied;",
    ).unwrap();
    recorder.append(fresh(), removal, now()).unwrap();
    db.restore_elsewhere();
    let done = restore.reconcile(now()).unwrap();
    assert!(done.lifted && done.redone == 1);
    assert!(present(&mut su) && unchanged(&mut su));
    assert!(flag(
        &mut su,
        "SELECT count(*) = 2 FROM auth_ledger_applied"
    ));
}

#[test]
fn a_stolen_session_stays_signed_out_across_a_postgres_restore() {
    let Some(db) = IdentityDb::create("identity_stolen") else {
        return;
    };
    let ledger = Arc::new(ObjectLockedIdentityLedger::new(HomeRegion::Eu));
    db.restore_backup();
    let mut app = db.app();
    let find = |app: &mut Client, handle: &[u8]| -> Vec<bool> {
        let mut tx = app_tx(app);
        let rows = tx
            .query(
                "SELECT revoked_at IS NULL FROM auth_find_session($1)",
                &[&handle],
            )
            .unwrap();
        tx.commit().unwrap();
        rows.iter().map(|row| row.get(0)).collect()
    };
    assert_eq!(find(&mut app, &HANDLE), [true]);
    run_op(&db, &ledger, &IDENTITY_OPS[0]);
    assert_eq!(find(&mut app, &HANDLE), [false]);

    // The restore path never marks the store: the database finds itself restored and is
    // fenced before any of the server's code has run.
    db.restore_elsewhere();
    assert!(!session_revoked(&mut db.superuser()));
    assert!(find(&mut app, &HANDLE).is_empty());
    let (restore, started) = db.restore(&ledger);
    assert_eq!(started, Startup::Fenced);
    // The row is live again in the table, but nothing serves it while fenced.
    assert!(find(&mut app, &HANDLE).is_empty());
    {
        let mut tx = app_tx(&mut app);
        let err = insert_session(&mut tx, &[0x12; 32], "1 minute").unwrap_err();
        assert_eq!(err.code().map(|code| code.code()), Some("MK503"), "{err}");
    }
    {
        let mut tx = app_tx(&mut app);
        let outcome: String = tx
            .query_one(
                "SELECT auth_rotate_refresh($1, $2, $3, $4)",
                &[
                    &LIVE.as_slice(),
                    &JKT.as_slice(),
                    &[0x47u8; 32].as_slice(),
                    &fresh(),
                ],
            )
            .unwrap()
            .get(0);
        assert_eq!(outcome, "invalid");
    }

    let done = restore.reconcile(now()).unwrap();
    assert_eq!(done.redone, 1);
    // The session is ended by its entry; the native sign-in of the backup, which no entry
    // names, is signed out by the safe default.
    assert_eq!(done.signed_out, 1);
    assert_eq!(find(&mut app, &HANDLE), [false]);
    assert!(family_revoked(&mut db.superuser()));
    // New sign-ins work, and the device stays enrolled.
    {
        let mut tx = app_tx(&mut app);
        insert_session(&mut tx, &[0x13; 32], "0 seconds").unwrap();
        tx.commit().unwrap();
    }
    assert_eq!(find(&mut app, &[0x13; 32]), [true]);
    assert!(flag(
        &mut db.superuser(),
        "SELECT bool_and(status = 'active') FROM devices"
    ));
    let again = restore.reconcile(now()).unwrap();
    assert_eq!(
        (again.redone, again.signed_out, again.lifted),
        (0, 0, false)
    );
    assert_eq!(find(&mut app, &[0x13; 32]), [true]);
}

#[test]
fn a_revocation_without_its_ledger_entry_is_refused() {
    let Some(db) = IdentityDb::create("identity_refused") else {
        return;
    };
    db.restore_backup();
    let mut app = db.app();
    let refused = |app: &mut Client, sql: &str| {
        let mut tx = app_tx(app);
        assert!(tx.batch_execute(sql).is_err(), "{sql}");
    };
    let handle = "'\\x1111111111111111111111111111111111111111111111111111111111111111'::bytea";
    // No entry, no change.
    refused(
        &mut app,
        &format!("SELECT * FROM auth_revoke_session({handle}, NULL)"),
    );
    for sql in [
        format!("SELECT * FROM auth_revoke_sessions_for_sid('{ISS}', {handle}, NULL)"),
        format!("SELECT auth_revoke_family('{T}', '{F}', NULL)"),
        format!("SELECT * FROM auth_revoke_families_for_sid({handle}, NULL)"),
    ] {
        refused(&mut app, &sql);
    }
    refused(
        &mut app,
        "SELECT auth_end_membership('00000000-0000-0000-0000-0000001d0001', \
             '00000000-0000-0000-0000-0000001d00a1', 'suspended', NULL)",
    );
    // Another provider, and none: both end the sessions of the one before.
    for (issuer, enabled) in [
        ("https://new.example", true),
        ("https://old.example", false),
    ] {
        refused(
            &mut app,
            &format!(
                "SET LOCAL maktab.region = 'eu'; \
                 SELECT organization_login_set('{issuer}', 'app', '[]', {enabled}, \
                     '[\"https://old.example\", \"app\", [], true]', NULL, '{A}')"
            ),
        );
    }
    // The functions of 0401/0402 without an entry are gone.
    refused(
        &mut app,
        "SELECT * FROM auth_revoke_device('00000000-0000-0000-0000-0000001d0001', \
             '00000000-0000-0000-0000-0000001d00d1')",
    );
    refused(
        &mut app,
        &format!("SELECT * FROM auth_revoke_sessions_for_sid('{ISS}', {handle})"),
    );
    // The app role cannot end anything by writing the tables itself.
    refused(&mut app, "UPDATE web_sessions SET revoked_at = now()");
    refused(&mut app, "DELETE FROM web_sessions");
    refused(&mut app, "UPDATE grant_families SET revoked_at = now()");
    refused(
        &mut app,
        "UPDATE devices SET status = 'revoked', revoked_at = now()",
    );
    refused(&mut app, "UPDATE org_members SET status = 'removed'");
    refused(&mut app, "UPDATE org_identity_bindings SET enabled = false");
    refused(&mut app, "UPDATE organization_logins SET enabled = false");
    refused(
        &mut app,
        "UPDATE auth_restore_state SET reconcile_pending = false",
    );
    refused(&mut app, "DELETE FROM auth_ledger_applied");
    // Nor can it read, forge or remove a receipt of a sign-out.
    for sql in [
        "SELECT * FROM auth_signout_applied",
        "INSERT INTO auth_signout_applied VALUES (gen_random_uuid(), 'session', now())",
        "DELETE FROM auth_signout_applied",
        "SELECT auth_record_signout(gen_random_uuid(), 'session')",
        "SELECT * FROM auth_signout_applied_ids('{}', '{}')",
    ] {
        refused(&mut app, sql);
    }
    // Only the restore role fences, reads what is applied, and lifts.
    refused(&mut app, "SELECT auth_restore_fence()");
    refused(&mut app, "SELECT * FROM auth_ledger_applied_ids('{}')");
    refused(&mut app, "SELECT auth_restore_lift(now(), '{}', now())");
    refused(&mut app, "SELECT auth_restore_advance(now())");
    // Extending a session is still the app's own write.
    let mut tx = app_tx(&mut app);
    tx.batch_execute("UPDATE web_sessions SET idle_until = idle_until")
        .unwrap();
    tx.commit().unwrap();
    assert!(!session_revoked(&mut db.superuser()));
    assert!(!flag(
        &mut db.superuser(),
        "SELECT EXISTS (SELECT 1 FROM auth_ledger_applied) \
             OR EXISTS (SELECT 1 FROM auth_signout_applied)"
    ));
}

#[test]
fn a_sign_out_without_the_ledger_still_ends_the_session_on_postgres() {
    let Some(db) = IdentityDb::create("identity_ledger_down") else {
        return;
    };
    db.restore_backup();
    let ledger = Arc::new(ObjectLockedIdentityLedger::new(HomeRegion::Eu));
    let writer = db.revocations(&ledger);
    ledger.set_failing(true);
    let mut su = db.superuser();

    // A browser sign-out: the database needs an entry id, and gets one no entry names.
    writer
        .revoke(
            IdentityRevocation::Session {
                tenant: TenantId(T),
                handle_mac: Mac32::from_bytes(HANDLE),
            },
            now(),
        )
        .expect("a sign-out goes ahead without the ledger");
    assert!(session_revoked(&mut su));
    // A reused refresh secret ends its native sign-in.
    assert_eq!(
        writer
            .rotate_refresh(
                &Mac32::from_bytes(SPENT),
                &JKT,
                &Mac32::from_bytes([0x48; 32]),
                now(),
            )
            .unwrap(),
        RefreshRotation::Reused
    );
    assert!(family_revoked(&mut su));
    // Neither looks like a lasting change whose ledger entry was lost.
    assert!(flag(
        &mut su,
        "SELECT NOT EXISTS (SELECT FROM auth_ledger_applied) \
            AND (SELECT array_agg(entry_kind ORDER BY entry_kind) = ARRAY['family', 'session'] \
                   FROM auth_signout_applied)"
    ));
    // A device removal outlasts the restore's sign-out: refused until the ledger is back.
    let device = IdentityRevocation::Device {
        tenant: TenantId(T),
        device: DeviceId(D),
    };
    assert!(writer.revoke(device.clone(), now()).is_err());
    let device_active = |su: &mut Client| flag(su, "SELECT status = 'active' FROM devices");
    assert!(device_active(&mut su));
    assert!(ledger.read_all().is_err());
    ledger.set_failing(false);
    assert!(
        ledger.read_all().unwrap().is_empty(),
        "nothing reached the ledger"
    );
    writer.revoke(device, now()).unwrap();
    assert!(!device_active(&mut su));
    assert_eq!(ledger.read_all().unwrap().len(), 1);
}

#[test]
fn a_change_that_failed_to_commit_ends_only_what_it_names() {
    let Some(db) = IdentityDb::create("identity_phantom") else {
        return;
    };
    db.restore_backup();
    let ledger = Arc::new(ObjectLockedIdentityLedger::new(HomeRegion::Eu));
    let (restore, started) = db.restore(&ledger);
    assert_eq!(started, Startup::Ready { redone: 0 });
    // A device removal is appended, then its transaction fails to commit.
    {
        let mut app = db.app();
        let mut tx = app_tx(&mut app);
        let entry = fresh();
        let device = IDENTITY_OPS
            .iter()
            .find(|op| op.name == "device removed")
            .unwrap();
        let revocation = (device.run)(&mut tx, entry);
        ledger
            .append_locked(&IdentityLedgerEntry {
                entry_id: entry,
                region: HomeRegion::Eu,
                revoked_at: now(),
                revocation,
            })
            .unwrap();
        tx.rollback().unwrap();
    }
    let mut su = db.superuser();
    assert!(flag(&mut su, "SELECT status = 'active' FROM devices"));
    drop(restore);

    // The next startup ends that device, and nothing else: no one is signed out and the
    // store is not fenced.
    let (restore, started) = db.restore(&ledger);
    assert_eq!(started, Startup::Ready { redone: 1 });
    assert!(flag(&mut su, "SELECT status = 'revoked' FROM devices"));
    assert!(!session_revoked(&mut su));
    assert!(!restore.fenced().unwrap());
    let mut app = db.app();
    let mut tx = app_tx(&mut app);
    let live: i64 = tx
        .query_one(
            "SELECT count(*) FROM auth_find_session($1) WHERE revoked_at IS NULL",
            &[&HANDLE.as_slice()],
        )
        .unwrap()
        .get(0);
    assert_eq!(live, 1, "the session is served as before");
}

#[test]
fn the_reconcile_reads_the_ledger_from_its_checkpoint() {
    let Some(db) = IdentityDb::create("identity_checkpoint") else {
        return;
    };
    db.restore_backup();
    let ledger = Arc::new(ObjectLockedIdentityLedger::new(HomeRegion::Eu));
    let (restore, _) = db.restore(&ledger);
    assert_eq!(
        restore.checkpoint().unwrap(),
        None,
        "a new database reads everything"
    );
    let op = IDENTITY_OPS
        .iter()
        .find(|op| op.name == "member suspended")
        .unwrap();
    run_op(&db, &ledger, op);
    restore.mark_restored().unwrap();
    let done = restore.reconcile(now()).unwrap();
    assert!(done.lifted);
    let newest = ledger.read_all().unwrap()[0].revoked_at;
    let checkpoint = restore.checkpoint().unwrap().expect("a checkpoint");
    assert_eq!(checkpoint.secs(), newest.secs() - CHECKPOINT_MARGIN_SECS);

    // An entry older than the checkpoint is not read again: startup leaves it alone.
    ledger
        .append_locked(&IdentityLedgerEntry {
            entry_id: fresh(),
            region: HomeRegion::Eu,
            revoked_at: UnixTime(checkpoint.secs() - 60),
            revocation: IdentityRevocation::Device {
                tenant: TenantId(T),
                device: DeviceId(D),
            },
        })
        .unwrap();
    assert_eq!(
        ledger.read_since(Some(checkpoint)).unwrap().len(),
        1,
        "only the member's entry is at or after the checkpoint"
    );
    drop(restore);
    let (_, started) = db.restore(&ledger);
    assert_eq!(started, Startup::Ready { redone: 0 });
    assert!(flag(
        &mut db.superuser(),
        "SELECT status = 'active' FROM devices"
    ));

    // A restore takes the checkpoint back with the database: the restored one reads the
    // whole ledger, and so makes the member's entry again.
    db.restore_elsewhere();
    let (restore, started) = db.restore(&ledger);
    assert_eq!(started, Startup::Fenced);
    assert_eq!(restore.checkpoint().unwrap(), None);
    let done = restore.reconcile(now()).unwrap();
    assert_eq!(done.redone, 2);
    assert!((op.holds)(&mut db.superuser()));
}

/// The ledger of a deployment that keeps it in files of its own, without a database.
#[test]
fn binding_changes_are_kept_in_files_that_are_written_once() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("identity-revocations");
    let open = || FileIdentityLedger::new(HomeRegion::Eu, TenantId(T), root.clone());
    let moved = |version: u64, tenant: Uuid| IdentityLedgerEntry {
        entry_id: fresh(),
        region: HomeRegion::Eu,
        revoked_at: UnixTime(40 + version),
        revocation: IdentityRevocation::Binding {
            tenant: TenantId(tenant),
            binding_ver: version,
            enabled: true,
        },
    };
    // A mount that is missing is not an empty ledger, and may still come.
    let late = open();
    assert!(late.newest().is_err() && late.read_all().is_err());
    assert!(late.append_locked(&moved(2, T)).is_err());
    std::fs::create_dir(&root).unwrap();
    assert_eq!(late.newest(), Ok(0));

    let entries = [moved(2, T), moved(3, T)];
    for entry in &entries {
        late.append_locked(entry).unwrap();
        assert!(late.append_locked(entry).is_err(), "an entry is final");
        assert!(open().append_locked(entry).is_err(), "an entry is final");
    }
    for ledger in [&late, &open()] {
        assert_eq!(ledger.newest(), Ok(3));
        assert_eq!(ledger.read_all().unwrap(), entries);
        let lacks = ledger.moves_after(2).unwrap();
        assert_eq!(lacks.len(), 1);
        assert_eq!((lacks[0].entry, lacks[0].version), (entries[1].entry_id, 3));
        assert!(ledger.moves_after(3).unwrap().is_empty());
    }
    // Neither another organization's nor another kind of entry has a place here.
    assert!(late.append_locked(&moved(4, A)).is_err());
    let session = IdentityLedgerEntry {
        revocation: IdentityRevocation::Session {
            tenant: TenantId(T),
            handle_mac: Mac32::from_bytes(HANDLE),
        },
        ..moved(4, T)
    };
    assert!(late.append_locked(&session).is_err());
    assert_eq!(open().read_all().unwrap(), entries);
    let other = FileIdentityLedger::new(HomeRegion::Eu, TenantId(A), root.clone());
    assert!(other.newest().is_err());
    // A record that cannot be read may be the one that matters.
    std::fs::write(root.join(fresh().to_string()), b"{").unwrap();
    assert!(open().newest().is_err());
}

#[test]
fn in_memory_startup_makes_only_the_missing_entries() {
    let h = Harness::new();
    let session = h.login(ReturnRoute::Home).unwrap();
    // A membership change appended to the ledger whose change never reached the store.
    h.identity_ledger
        .append_locked(&IdentityLedgerEntry {
            entry_id: fresh(),
            region: h.region,
            revoked_at: h.now(),
            revocation: IdentityRevocation::Binding {
                tenant: h.tenant,
                binding_ver: 1,
                enabled: true,
            },
        })
        .unwrap();
    let started =
        maktab_server::auth::ledger::startup(&*h.store, &*h.identity_ledger, h.now()).unwrap();
    assert_eq!(started, Startup::Ready { redone: 1 });
    assert!(!h.store.fenced().unwrap());
    assert!(
        h.authenticate(&session.session_cookie).is_ok(),
        "nobody is signed out"
    );
    // A store whose ledger cannot be read comes up fenced.
    h.identity_ledger.set_failing(true);
    let fenced = maktab_server::auth::store::InMemoryAuthStore::new().with_identity_ledger(
        IdentityRecorder::new(h.identity_ledger.clone(), Arc::new(OsRandom)),
        h.now(),
    );
    assert!(fenced.fenced().unwrap());
}

// ---------------------------------------------------------------------------------------
// Guards: a new way to end something without a ledger entry fails here.
// ---------------------------------------------------------------------------------------

/// The tables sign-in and its revocations are decided from.
const IDENTITY_TABLES: [&str; 12] = [
    "org_identity_bindings",
    "identities",
    "regional_auth_bindings",
    "org_members",
    "login_tx",
    "web_sessions",
    "socket_tickets",
    "devices",
    "native_tx",
    "grant_families",
    "refreshes",
    "dpop_replay",
];

/// What the app role may write itself, with why it takes nothing away that a restore could
/// bring back. Everything else goes through a function of [`IDENTITY_SQL_WRITES`].
const APP_PRIVILEGES: &[(&str, &str, &str)] = &[
    ("devices", "INSERT", "enrolls a device"),
    ("login_tx", "INSERT", "starts a sign-in"),
    (
        "login_tx",
        "UPDATE",
        "spends a sign-in transaction; the reconcile ends every open one",
    ),
    ("native_tx", "INSERT", "starts a native sign-in"),
    (
        "native_tx",
        "UPDATE",
        "spends a native sign-in transaction; the reconcile ends every open one",
    ),
    (
        "socket_tickets",
        "DELETE",
        "spends a ticket; the reconcile ends every one",
    ),
    ("socket_tickets", "INSERT", "issues a ticket"),
    ("web_sessions", "INSERT", "signs in"),
    (
        "web_sessions",
        "UPDATE(idle_until)",
        "extends a session; the reconcile signs out every restored one",
    ),
];

#[test]
fn the_app_role_writes_identity_tables_only_as_listed() {
    let Some(db) = IdentityDb::create("identity_grants") else {
        return;
    };
    let mut su = db.superuser();
    let mut tables: Vec<String> = IDENTITY_TABLES.iter().map(|t| (*t).to_owned()).collect();
    tables.extend(
        [
            "auth_ledger_applied",
            "auth_signout_applied",
            "auth_restore_state",
        ]
        .map(String::from),
    );
    let mut found = BTreeSet::new();
    for row in su
        .query(
            "SELECT c.relname::text, p.privilege \
               FROM pg_catalog.pg_class c \
              CROSS JOIN pg_catalog.unnest(ARRAY['INSERT', 'DELETE', 'TRUNCATE']) AS p(privilege) \
              WHERE c.relnamespace = 'public'::regnamespace AND c.relname = ANY ($1) \
                AND pg_catalog.has_table_privilege('maktab_app', c.oid, p.privilege)",
            &[&tables],
        )
        .unwrap()
    {
        found.insert(format!(
            "{} {}",
            row.get::<_, String>(0),
            row.get::<_, String>(1)
        ));
    }
    for row in su
        .query(
            "SELECT c.relname::text, \
                    pg_catalog.string_agg(a.attname::text, ',' ORDER BY a.attname) \
                        FILTER (WHERE pg_catalog.has_column_privilege( \
                            'maktab_app', c.oid, a.attnum, 'UPDATE')), \
                    pg_catalog.bool_and(pg_catalog.has_column_privilege( \
                            'maktab_app', c.oid, a.attnum, 'UPDATE')) \
               FROM pg_catalog.pg_class c \
               JOIN pg_catalog.pg_attribute a \
                 ON a.attrelid = c.oid AND a.attnum > 0 AND NOT a.attisdropped \
              WHERE c.relnamespace = 'public'::regnamespace AND c.relname = ANY ($1) \
              GROUP BY c.relname",
            &[&tables],
        )
        .unwrap()
    {
        let table: String = row.get(0);
        let columns: Option<String> = row.get(1);
        let every: bool = row.get(2);
        match (columns, every) {
            (Some(_), true) => found.insert(format!("{table} UPDATE")),
            (Some(columns), false) => found.insert(format!("{table} UPDATE({columns})")),
            (None, _) => false,
        };
    }
    let listed: BTreeSet<String> = APP_PRIVILEGES
        .iter()
        .map(|(table, privilege, why)| {
            assert!(!why.is_empty());
            format!("{table} {privilege}")
        })
        .collect();
    assert_eq!(
        found, listed,
        "the app role's writes to identity tables changed; a write that can end a session, \
         device, membership or binding goes through a function that takes a ledger entry"
    );
}

/// How a write is accounted for.
enum Why {
    /// It ends something, under a ledger entry: the [`IDENTITY_OPS`] rows (or, for the
    /// in-memory stores, the [`IDENTITY_KINDS`]) that cover it.
    Rows(&'static [&'static str]),
    /// It signs out, under a receipt of this kind and never one of a lasting change: the
    /// [`IDENTITY_OPS`] rows that cover it.
    SignOut(&'static str, &'static [&'static str]),
    /// The restore-only function atomically claims its own entry before deleting.
    RegionalReplay,
    /// It takes nothing away a restore could bring back, and why.
    No(&'static str),
}
use Why::{No, Rows};

/// Every migration function and one-off statement that writes an identity table.
const IDENTITY_SQL_WRITES: &[(&str, Why)] = &[
    (
        "0401_identity.sql::auth_consume_login_tx",
        No("replaced in 0609; spends a sign-in transaction"),
    ),
    (
        "0401_identity.sql::auth_revoke_sessions_for_sid",
        No("dropped in 0609 for the version that takes a ledger entry"),
    ),
    (
        "0401_identity.sql::auth_consume_socket_ticket",
        No("replaced in 0609; spends a ticket"),
    ),
    (
        "0401_identity.sql::auth_purge_expired",
        No("deletes only what has already expired"),
    ),
    (
        "0402_devices.sql::auth_consume_native_tx",
        No("replaced in 0609; spends a native sign-in transaction"),
    ),
    (
        "0402_devices.sql::auth_reserve_dpop_jti",
        No("records a proof as seen; a restore only forgets proofs of signed-out sign-ins"),
    ),
    (
        "0402_devices.sql::auth_rotate_refresh",
        No("dropped in 0609 for the version that takes a ledger entry"),
    ),
    (
        "0402_devices.sql::auth_revoke_device",
        No("dropped in 0609 for the version that takes a ledger entry"),
    ),
    (
        "0402_devices.sql::auth_revoke_families_for_sid",
        No("dropped in 0609 for the version that takes a ledger entry"),
    ),
    (
        "0402_devices.sql::auth_claim_device_poll",
        No("paces device-code polling"),
    ),
    (
        "0402_devices.sql::auth_set_device_poll",
        No("paces device-code polling"),
    ),
    (
        "0402_devices.sql::auth_purge_native_expired",
        No("deletes only what has already expired"),
    ),
    (
        "0609_identity_restore.sql::auth_consume_login_tx",
        No("spends a sign-in transaction"),
    ),
    (
        "0609_identity_restore.sql::auth_consume_socket_ticket",
        No("spends a ticket"),
    ),
    (
        "0609_identity_restore.sql::auth_consume_native_tx",
        No("spends a native sign-in transaction"),
    ),
    (
        "0609_identity_restore.sql::auth_rotate_refresh",
        No("replaced in 0913 with a receipt of its own"),
    ),
    (
        "0609_identity_restore.sql::auth_revoke_session",
        No("replaced in 0913 with a receipt of its own"),
    ),
    (
        "0609_identity_restore.sql::auth_revoke_sessions_for_sid",
        No("replaced in 0913 with a receipt of its own"),
    ),
    (
        "0609_identity_restore.sql::auth_revoke_family",
        No("replaced in 0913 with a receipt of its own"),
    ),
    (
        "0609_identity_restore.sql::auth_revoke_families_for_sid",
        No("replaced in 0913 with a receipt of its own"),
    ),
    (
        "0609_identity_restore.sql::auth_revoke_device",
        Rows(&["device removed"]),
    ),
    (
        "0609_identity_restore.sql::auth_end_membership",
        Rows(&["member suspended", "member removed (account deleted)"]),
    ),
    (
        "0609_identity_restore.sql::auth_lower_binding",
        Rows(&["binding moved", "binding turned off"]),
    ),
    (
        "0609_identity_restore.sql::auth_restore_lift",
        No("dropped in 0610 for the version only the restore role runs"),
    ),
    (
        "0610_identity_restore_fence.sql::auth_restore_lift",
        No("the restore reconcile's own sign-out, after every entry is applied"),
    ),
    (
        "0803_collab_log.sql::collab_touch_web_session",
        No("renews web_sessions.idle_until on active collab socket input without ending a session, capped at absolute_until and gated by auth_restore_pending()"),
    ),
    (
        "0907_regional_binding_restore.sql::auth_replay_regional_binding",
        Why::RegionalReplay,
    ),
    (
        "0904_live_history.sql::organization_login_set",
        Rows(&[
            "organization provider changed",
            "organization provider turned off",
        ]),
    ),
    (
        "0913_signout_receipts.sql::auth_rotate_refresh",
        Why::SignOut("family", &["refresh secret reused"]),
    ),
    (
        "0913_signout_receipts.sql::auth_revoke_session",
        Why::SignOut("session", &["sign-out"]),
    ),
    (
        "0913_signout_receipts.sql::auth_revoke_sessions_for_sid",
        Why::SignOut(
            "sessions_for_sid",
            &["upstream sign-out (password change, account closed)"],
        ),
    ),
    (
        "0913_signout_receipts.sql::auth_revoke_family",
        Why::SignOut("family", &["native sign-out"]),
    ),
    (
        "0913_signout_receipts.sql::auth_revoke_families_for_sid",
        Why::SignOut("families_for_sid", &["native upstream sign-out"]),
    ),
];

#[test]
fn every_migration_that_writes_an_identity_table_is_accounted_for() {
    let mut found = BTreeMap::new();
    for body in write_guard::sql_functions() {
        let writes = write_guard::writes(&body.sql, &IDENTITY_TABLES);
        assert!(
            !writes.dynamic,
            "{} writes a table named at run time; write the table out",
            body.at
        );
        if !writes.tables.is_empty() {
            found.insert(body.at.clone(), body.sql.clone());
        }
    }
    let listed: BTreeSet<&str> = IDENTITY_SQL_WRITES.iter().map(|(at, _)| *at).collect();
    let found_names: BTreeSet<&str> = found.keys().map(String::as_str).collect();
    assert_eq!(
        found_names, listed,
        "the migrations' writes to identity tables changed; if a new one ends a session, \
         sign-in, device, membership or binding, give it a ledger entry (`p_entry`, \
         `auth_record_applied`) and a row in IDENTITY_OPS"
    );
    let rows: BTreeSet<&str> = IDENTITY_OPS.iter().map(|op| op.name).collect();
    let mut used = BTreeSet::new();
    for (at, why) in IDENTITY_SQL_WRITES {
        match why {
            Rows(names) => {
                assert!(
                    found[*at].contains("auth_record_applied p_entry"),
                    "{at} ends something without recording its ledger entry"
                );
                for name in *names {
                    assert!(rows.contains(name), "{at}: no row named {name}");
                    used.insert(*name);
                }
            }
            Why::SignOut(kind, names) => {
                let sql = &found[*at];
                assert!(
                    sql.contains(&format!("auth_record_signout p_entry {kind} ")),
                    "{at} signs out without a receipt of its kind"
                );
                assert!(
                    !sql.contains("auth_record_applied") && !sql.contains("auth_ledger_applied"),
                    "{at} signs out under the receipt of a lasting change"
                );
                for name in *names {
                    assert!(rows.contains(name), "{at}: no row named {name}");
                    used.insert(*name);
                }
            }
            Why::RegionalReplay => {
                let sql = &found[*at];
                assert!(sql.contains(
                    "insert into public.auth_ledger_applied entry_id values p_entry \
                     on conflict entry_id do nothing if not found then return"
                ));
                assert!(sql.contains("delete from public.regional_auth_bindings"));
            }
            No(reason) => assert!(!reason.is_empty(), "{at}"),
        }
    }
    assert_eq!(used, rows, "every row belongs to a write");
}

/// Changes in the in-memory stores (and any other code in `src/auth`) that end a session,
/// sign-in, device, membership or binding.
const MEMORY_PATTERNS: [&str; 9] = [
    "revoked_at = Some",
    ".status = ",
    "binding_ver = ",
    "enabled = false",
    "sessions.remove",
    "families.remove",
    "devices.remove",
    "memberships.remove",
    "orgs.remove",
];

/// Every function of `src/auth` that makes one of those changes. `Rows` names the
/// [`IDENTITY_KINDS`] it makes; it, or every caller of it, records a ledger entry.
const MEMORY_WRITES: &[(&str, Why)] = &[
    ("auth/store.rs::rotate_session", Rows(&["session"])),
    ("auth/store.rs::revoke_session_locked", Rows(&["session"])),
    (
        "auth/store.rs::revoke_sid_locked",
        Rows(&["sessions_for_sid"]),
    ),
    ("auth/store.rs::end_member_locked", Rows(&["member"])),
    ("auth/store.rs::lower_binding_locked", Rows(&["binding"])),
    (
        "auth/store.rs::set_binding_ver",
        No("a fixture for tests, like put_org: serving code never calls it"),
    ),
    (
        "auth/store.rs::reconcile_identity",
        No("the restore reconcile: makes entries again and signs out restored sessions"),
    ),
    (
        "auth/native/store.rs::revoke_family_locked",
        Rows(&["family"]),
    ),
    (
        "auth/native/store.rs::revoke_device_locked",
        Rows(&["device"]),
    ),
    (
        "auth/native/store.rs::revoke_sid_locked",
        Rows(&["families_for_sid"]),
    ),
    (
        "auth/native/store.rs::reconcile_identity",
        No("the restore reconcile: makes entries again and signs out restored sign-ins"),
    ),
];

#[test]
fn every_identity_revocation_in_the_stores_is_recorded() {
    let bodies: Vec<_> = write_guard::rust_functions()
        .into_iter()
        .filter(|body| body.at.starts_with("auth/"))
        .collect();
    let found: BTreeSet<&str> = bodies
        .iter()
        .filter(|body| MEMORY_PATTERNS.iter().any(|p| body.code.contains(p)))
        .map(|body| body.at.as_str())
        .collect();
    let listed: BTreeSet<&str> = MEMORY_WRITES.iter().map(|(at, _)| *at).collect();
    assert_eq!(
        found, listed,
        "the identity stores' revocations changed; record a new one in the identity ledger \
         and list it in MEMORY_WRITES"
    );
    let mut kinds: BTreeSet<&str> = IDENTITY_KINDS.into_iter().collect();
    // Neither memory store can apply this PostgreSQL-only kind.
    assert!(kinds.remove(regional_removal(fresh()).kind()));
    assert!(kinds.remove("regional_member"));
    let mut used = BTreeSet::new();
    for (at, why) in MEMORY_WRITES {
        let Rows(names) = why else {
            // A fixture is never called from serving code.
            let (_, name) = at.split_once("::").unwrap();
            if !name.starts_with("reconcile_identity") {
                let callers: Vec<&str> = write_guard::rust_functions()
                    .iter()
                    .filter(|b| b.at != *at && write_guard::references(&b.code, name))
                    .map(|b| b.at.clone())
                    .collect::<Vec<_>>()
                    .leak()
                    .iter()
                    .map(String::as_str)
                    .collect();
                assert!(callers.is_empty(), "{at} is called by {callers:?}");
            }
            continue;
        };
        for name in *names {
            assert!(kinds.contains(name), "{at}: no kind named {name}");
            used.insert(*name);
        }
        let (_, name) = at.split_once("::").unwrap();
        // A trait method has its declaration as a body of the same name too.
        if bodies
            .iter()
            .any(|body| body.at == *at && body.code.contains("record("))
        {
            continue;
        }
        // Recorded by every caller, or the restore reconcile making an entry again.
        let callers: Vec<&str> = bodies
            .iter()
            .filter(|b| b.at != *at && write_guard::references(&b.code, name))
            .map(|b| b.at.as_str())
            .collect();
        assert!(!callers.is_empty(), "{at} has no caller");
        for caller in callers {
            let recorded = bodies
                .iter()
                .any(|b| b.at == caller && b.code.contains("record("));
            assert!(
                recorded
                    || caller.ends_with("::reconcile_identity")
                    || caller.ends_with("::redo_locked"),
                "{caller} ends something through {at} without a ledger entry"
            );
        }
    }
    assert_eq!(used, kinds, "every in-memory kind has a store write");
}
