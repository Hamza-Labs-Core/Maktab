//! S04-04 storage on real PostgreSQL: [`PgStorageTx`] and the Drive blob path on the
//! unified schema (`0601_drive.sql`, `0602_acl.sql` and `0605_storage.sql`).
//!
//! Runs only when `DATABASE_URL` names a throwaway PostgreSQL (CI provides one). Every
//! statement goes through non-owner `NOINHERIT` logins that hold exactly one Drive
//! service role. All rows are synthetic and key references are names only.

#![cfg(not(target_arch = "wasm32"))]

use maktab_crypto::{OsRandom, SecureRandom};
use maktab_protocol::acl::Permissions;
use maktab_protocol::auth::UnixTime;
use maktab_protocol::drive::{
    BlobId, BlobPurpose, BlobState, DekId, DriveErrorCode, DriveScope, ItemId, ItemKind, ObjectId,
    StorageMac,
};
use maktab_protocol::drive_gateway::BlobRegion;
use maktab_protocol::objects::KeyStatus;
use maktab_protocol::{ActorId, HomeRegion, TenantId, WorkspaceId};
use maktab_server::clock::ManualClock;
use maktab_server::drive::acl::{AclAuthority, ShareOrgPolicy};
use maktab_server::drive::gateway::ObjectLockedLedgerSink;
use maktab_server::drive::pg::{
    apply_all_migrations, verify_runtime_login_role, PgDriveTx, VerifiedLogin,
};
use maktab_server::drive::{BlobRow, DriveDbRole, DriveTxBackend};
use maktab_server::storage::pg::{NewEnvelope, NewKey, NewReservation, PgStorageTx};
use postgres::{Client, NoTls};
use std::sync::{Arc, OnceLock};
use uuid::Uuid;

const APP_LOGIN: &str = "maktab_test_storage_app_login";
const ADMIN_LOGIN: &str = "maktab_test_storage_admin_login";
const DB_NAME: &str = "maktab_s04_04_storage_pg";

fn test_role_pass() -> &'static str {
    static PASS: OnceLock<String> = OnceLock::new();
    PASS.get_or_init(|| {
        let bytes = OsRandom.generate(24).expect("random test role password");
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    })
}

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

fn id(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

const TENANT: u128 = 0x51;
const WS_A: u128 = 0x61;
const WS_B: u128 = 0x62;
const OWNER: u128 = 0x71;
const ROOT: u128 = 0x81;

/// The ACL authority a ceiling change records its revocation through.
fn policy_authority() -> AclAuthority {
    AclAuthority::new(
        Arc::new(ManualClock::new(UnixTime(1))),
        ShareOrgPolicy::default(),
    )
    .with_revocation_ledger(Arc::new(ObjectLockedLedgerSink::new(BlobRegion::Eu)))
}

fn scope(workspace: u128, region: HomeRegion) -> DriveScope {
    DriveScope {
        tenant_id: TenantId(id(TENANT)),
        workspace_id: WorkspaceId(id(workspace)),
        region,
    }
}

struct Db {
    /// Owner connection, for assertions about stored rows only.
    raw: Client,
    app: Client,
    app_v: VerifiedLogin,
    admin: Client,
    admin_v: VerifiedLogin,
}

impl Db {
    fn app(&mut self, sc: DriveScope, actor: Option<ActorId>) -> PgStorageTx<'_> {
        PgStorageTx::begin(&mut self.app, &self.app_v, sc, actor).expect("begin app storage tx")
    }

    fn admin(&mut self, sc: DriveScope) -> PgStorageTx<'_> {
        PgStorageTx::begin(&mut self.admin, &self.admin_v, sc, None)
            .expect("begin admin storage tx")
    }
}

fn setup(base_url: &str) -> Db {
    let pass = test_role_pass();
    let mut superuser = Client::connect(base_url, NoTls).expect("connect postgres");
    superuser
        .batch_execute(&format!(
            "DO $$ BEGIN \
                BEGIN CREATE ROLE maktab_drive_app NOLOGIN NOSUPERUSER NOBYPASSRLS; \
                EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; END; \
                BEGIN CREATE ROLE maktab_drive_purge NOLOGIN NOSUPERUSER NOBYPASSRLS; \
                EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; END; \
                BEGIN CREATE ROLE maktab_drive_admin NOLOGIN NOSUPERUSER NOBYPASSRLS; \
                EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; END; \
                BEGIN CREATE ROLE {APP_LOGIN} LOGIN NOINHERIT PASSWORD '{pass}' NOSUPERUSER NOBYPASSRLS; \
                EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; END; \
                BEGIN CREATE ROLE {ADMIN_LOGIN} LOGIN NOINHERIT PASSWORD '{pass}' NOSUPERUSER NOBYPASSRLS; \
                EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; END; \
             END $$; \
             ALTER ROLE {APP_LOGIN} NOINHERIT PASSWORD '{pass}' NOBYPASSRLS; \
             ALTER ROLE {ADMIN_LOGIN} NOINHERIT PASSWORD '{pass}' NOBYPASSRLS; \
             GRANT maktab_drive_app TO {APP_LOGIN} WITH INHERIT FALSE, SET TRUE; \
             GRANT maktab_drive_admin TO {ADMIN_LOGIN} WITH INHERIT FALSE, SET TRUE;"
        ))
        .expect("bootstrap cluster test roles");
    superuser
        .batch_execute(&format!("DROP DATABASE IF EXISTS {DB_NAME} WITH (FORCE)"))
        .expect("drop old test db");
    superuser
        .batch_execute(&format!("CREATE DATABASE {DB_NAME}"))
        .expect("create test db");

    let (prefix, _) = base_url
        .rsplit_once('/')
        .expect("DATABASE_URL with /dbname");
    let mut migrator =
        Client::connect(&format!("{prefix}/{DB_NAME}"), NoTls).expect("connect test db");
    apply_all_migrations(&mut migrator).expect("apply every migration in order");
    migrator
        .batch_execute(&format!(
            "GRANT CONNECT ON DATABASE {DB_NAME} TO {APP_LOGIN}, {ADMIN_LOGIN};"
        ))
        .expect("grant connect");

    // Synthetic tenant, owner, two workspaces in me-ksa and the root folder of the first.
    let (tenant, owner, root) = (id(TENANT), id(OWNER), id(ROOT));
    let (ws_a, ws_b) = (id(WS_A), id(WS_B));
    migrator
        .batch_execute(&format!(
            "INSERT INTO org_identity_bindings \
                (tenant_id, org_handle, region, environment, identity_mode, enabled) \
             VALUES ('{tenant}', 'tenant-storage-pg', 'me-ksa', 'qa', 'default_hamza_sso', true); \
             INSERT INTO identities (id, iss, sub) \
             VALUES ('{owner}', 'https://auth.example.test', 'synthetic-storage-owner'); \
             INSERT INTO org_members (tenant_id, actor_id, role, status) \
             VALUES ('{tenant}', '{owner}', 'owner', 'active'); \
             INSERT INTO organizations (tenant_id) VALUES ('{tenant}'); \
             INSERT INTO workspaces (tenant_id, workspace_id, home_region, quota_bytes) \
             VALUES ('{tenant}', '{ws_a}', 'me-ksa', 1000000), \
                    ('{tenant}', '{ws_b}', 'me-ksa', 1000000); \
             BEGIN; \
             INSERT INTO drive_items \
                (tenant_id, workspace_id, item_id, parent_id, kind, name, owner_id, boundary, \
                 encryption_mode) \
             VALUES ('{tenant}', '{ws_a}', '{root}', NULL, 'folder', 'root', '{owner}', \
                     'restricted', 'standard'); \
             INSERT INTO item_ancestors \
                (tenant_id, workspace_id, ancestor_id, descendant_id, depth) \
             VALUES ('{tenant}', '{ws_a}', '{root}', '{root}', 0); \
             COMMIT;"
        ))
        .expect("insert synthetic fixtures");

    let mut app = Client::connect(&role_url(base_url, APP_LOGIN, pass, DB_NAME), NoTls)
        .expect("connect as the app login");
    let mut admin = Client::connect(&role_url(base_url, ADMIN_LOGIN, pass, DB_NAME), NoTls)
        .expect("connect as the admin login");
    let app_v = verify_runtime_login_role(&mut app, DriveDbRole::App).expect("verify app login");
    let admin_v =
        verify_runtime_login_role(&mut admin, DriveDbRole::Admin).expect("verify admin login");
    Db {
        raw: migrator,
        app,
        app_v,
        admin,
        admin_v,
    }
}

fn wrapped() -> Vec<u8> {
    vec![0xab; 60]
}

#[test]
fn storage_runs_on_the_unified_schema_under_the_drive_roles() {
    let Some(base_url) = std::env::var("DATABASE_URL")
        .ok()
        .filter(|url| !url.trim().is_empty())
    else {
        if std::env::var("MAKTAB_REQUIRE_POSTGRES").ok().as_deref() == Some("1") {
            panic!("MAKTAB_REQUIRE_POSTGRES=1 requires DATABASE_URL to be set");
        }
        return;
    };
    let mut db = setup(&base_url);

    let sc = scope(WS_A, HomeRegion::MeKsa);
    let sc_b = scope(WS_B, HomeRegion::MeKsa);
    let owner = ActorId(id(OWNER));
    let root = ItemId(id(ROOT));
    let file = ItemId(id(0x101));
    let vault_folder = ItemId(id(0x102));
    let vault_file = ItemId(id(0x103));
    let dek1 = DekId(id(0x201));
    let dek2 = DekId(id(0x202));
    let later = UnixTime(4_000_000_000);
    let ksa_key = "kms://me-ksa/cranl-ksa/storage-pg";

    // 1. Keys belong to the admin role, and the key name must be approved for the
    //    workspace home region. There is no local provider in PostgreSQL.
    for refused in [
        "kms://eu/cranl-eu/storage-pg",
        "kms://me-ksa/local/storage-pg",
    ] {
        let mut tx = db.admin(sc);
        let err = tx
            .rotate_active_key(
                &NewKey {
                    dek_id: dek1,
                    generation: 1,
                    kek_ref: refused,
                    kek_version: 1,
                    wrapped_dek: &wrapped(),
                },
                later,
            )
            .unwrap_err();
        assert_eq!(err.code, DriveErrorCode::Conflict, "{refused}");
    }
    {
        let mut tx = db.app(sc, Some(owner));
        let err = tx
            .rotate_active_key(
                &NewKey {
                    dek_id: dek1,
                    generation: 1,
                    kek_ref: ksa_key,
                    kek_version: 1,
                    wrapped_dek: &wrapped(),
                },
                later,
            )
            .unwrap_err();
        assert_eq!(err.code, DriveErrorCode::Forbidden);
    }
    {
        let mut tx = db.admin(sc);
        assert!(tx.active_key().unwrap().is_none());
        tx.rotate_active_key(
            &NewKey {
                dek_id: dek1,
                generation: 1,
                kek_ref: ksa_key,
                kek_version: 1,
                wrapped_dek: &wrapped(),
            },
            later,
        )
        .unwrap();
        tx.commit().unwrap();
    }
    {
        let mut tx = db.app(sc, Some(owner));
        let key = tx
            .active_key()
            .unwrap()
            .expect("the request role reads the key");
        assert_eq!(key.dek_id, dek1);
        assert_eq!(key.generation, 1);
        assert_eq!(key.status, KeyStatus::Active);
        assert_eq!(key.kek_ref, ksa_key);
        assert_eq!(key.wrapped_dek, wrapped());
        assert_eq!(key.retain_until, None);
    }

    // 2. Items: the mode is explicit and fixed, creation is idempotent, and a Standard
    //    item cannot live below a Vault folder.
    {
        let mut tx = db.app(sc, Some(owner));
        assert!(tx
            .create_object(file, false, root, ItemKind::Nosos, "a", "key-1", &[1; 32])
            .unwrap());
        assert!(!tx
            .create_object(file, false, root, ItemKind::Nosos, "a", "key-1", &[1; 32])
            .unwrap());
        assert!(tx
            .create_object(
                vault_folder,
                true,
                root,
                ItemKind::Folder,
                "v",
                "key-2",
                &[1; 32]
            )
            .unwrap());
        assert!(tx
            .create_object(
                vault_file,
                true,
                vault_folder,
                ItemKind::Nosos,
                "s",
                "key-3",
                &[1; 32]
            )
            .unwrap());
        tx.commit().unwrap();
    }
    {
        let mut tx = db.app(sc, Some(owner));
        let err = tx
            .create_object(file, false, root, ItemKind::Nosos, "a", "key-1", &[2; 32])
            .unwrap_err();
        assert_eq!(err.code, DriveErrorCode::Conflict, "same key, other body");
    }
    {
        let mut tx = db.app(sc, Some(owner));
        let err = tx
            .create_object(
                ItemId(id(0x104)),
                false,
                vault_folder,
                ItemKind::Nosos,
                "leak",
                "key-4",
                &[1; 32],
            )
            .unwrap_err();
        assert_eq!(err.code, DriveErrorCode::VaultBoundaryViolation);
    }
    {
        // An item ID keeps its mode: the same ID cannot come back as Vault.
        let mut tx = db.app(sc, Some(owner));
        let err = tx
            .create_object(
                file,
                true,
                vault_folder,
                ItemKind::Nosos,
                "a",
                "key-5",
                &[1; 32],
            )
            .unwrap_err();
        assert_eq!(err.code, DriveErrorCode::Conflict);
    }
    {
        // No actor bound: creation is refused.
        let mut tx = db.app(sc, None);
        let err = tx
            .create_object(
                ItemId(id(0x105)),
                false,
                root,
                ItemKind::Nosos,
                "n",
                "key-6",
                &[1; 32],
            )
            .unwrap_err();
        assert_eq!(err.code, DriveErrorCode::Forbidden);
    }
    {
        let mut tx = db.app(sc, Some(owner));
        assert!(!tx.item_mode(file).unwrap().unwrap().vault);
        assert!(tx.item_mode(vault_file).unwrap().unwrap().vault);
        assert_eq!(tx.item_mode(ItemId(id(0x999))).unwrap(), None);
    }

    // 3. Sharing has one model, `0602_acl.sql`. The creator's grant is ownership of the
    //    item, no Owner row is stored, and this schema adds no second grant table.
    {
        let owner_of: Uuid = db
            .raw
            .query_one(
                "SELECT owner_id FROM drive_items WHERE tenant_id = $1 AND item_id = $2",
                &[&id(TENANT), &file.0],
            )
            .unwrap()
            .get(0);
        assert_eq!(owner_of, id(OWNER));
        let stored: i64 = db
            .raw
            .query_one(
                "SELECT count(*) FROM acl_entries WHERE tenant_id = $1 AND item_id = $2",
                &[&id(TENANT), &file.0],
            )
            .unwrap()
            .get(0);
        assert_eq!(stored, 0, "ownership is the creator grant");
        let duplicates: i64 = db
            .raw
            .query_one(
                "SELECT count(*) FROM pg_class c \
                  WHERE c.relnamespace = 'public'::regnamespace AND c.relname = 'doc_acl'",
                &[],
            )
            .unwrap()
            .get(0);
        assert_eq!(duplicates, 0);
    }
    {
        // Workspace policy belongs to the admin role.
        let authority = policy_authority();
        let mut tx = db.app(sc, Some(owner));
        let err = tx
            .set_workspace_policy(&authority, Permissions::READ, true)
            .unwrap_err();
        assert_eq!(err.code, DriveErrorCode::Forbidden);
    }
    {
        let mut tx = db.admin(sc);
        tx.set_workspace_policy(&policy_authority(), Permissions::READ, true)
            .unwrap();
        let policy = tx.workspace_policy().unwrap();
        assert_eq!(policy.ceiling, Permissions::READ);
        assert!(policy.legal_hold);
        // Rolled back.
    }

    // 4. Reservations: one use per (dek_id, salt), never for a Vault item.
    let object = ObjectId(id(0x301));
    let reservation = |salt: u8, dek: DekId, item: ItemId| NewReservation {
        item_id: item,
        object_id: object,
        object_version: 1,
        purpose: BlobPurpose::Original,
        dek_id: dek,
        salt: [salt; 32],
        chunk_count: 1,
        total_len: 10,
    };
    {
        let mut tx = db.app(sc, Some(owner));
        tx.reserve_write(&reservation(1, dek1, file)).unwrap();
        tx.commit().unwrap();
    }
    {
        let mut tx = db.app(sc, Some(owner));
        let err = tx.reserve_write(&reservation(1, dek1, file)).unwrap_err();
        assert_eq!(err.code, DriveErrorCode::Conflict, "salt reuse");
    }
    {
        let mut tx = db.app(sc, Some(owner));
        let err = tx
            .reserve_write(&reservation(2, dek1, vault_file))
            .unwrap_err();
        assert_eq!(err.code, DriveErrorCode::InvalidInput, "vault reservation");
    }

    // 5. Blobs through the Drive backend: a Standard blob needs the salt that was reserved
    //    for exactly its envelope and takes the mode of its item; the other mode is
    //    refused by the database.
    let blob_id = BlobId::from_bytes([0x41; 32]);
    let standard_blob = |vault: bool, item: ItemId| BlobRow {
        blob_id,
        object_id: ObjectId(id(0x302)),
        item_id: item,
        vault,
        dek_id: (!vault).then_some(dek1),
        key_version: (!vault).then_some(1),
        salt: (!vault).then_some([3; 32]),
        purpose: BlobPurpose::Original,
        object_version: 1,
        storage_mac: StorageMac::from_bytes([0x42; 32]),
        size_bytes: 10,
        state: BlobState::Ready,
        schema_ver: 1,
        sealed_digest: [0x43; 32],
    };
    {
        // A Vault-shaped blob for a Standard item.
        let mut tx = PgDriveTx::begin(&mut db.app, &db.app_v, sc, true).unwrap();
        let err = tx
            .insert_blob_ready(sc, &standard_blob(true, file))
            .unwrap_err();
        assert_eq!(err.code, DriveErrorCode::InvalidInput);
    }
    {
        // A Standard blob for a Vault item: it can have no reservation.
        let mut tx = PgDriveTx::begin(&mut db.app, &db.app_v, sc, true).unwrap();
        let err = tx
            .insert_blob_ready(sc, &standard_blob(false, vault_file))
            .unwrap_err();
        assert_eq!(err.code, DriveErrorCode::InvalidInput);
    }
    {
        // A Standard blob whose salt was never reserved is refused.
        let mut tx = PgDriveTx::begin(&mut db.app, &db.app_v, sc, true).unwrap();
        let err = tx
            .insert_blob_ready(sc, &standard_blob(false, file))
            .unwrap_err();
        assert_eq!(err.code, DriveErrorCode::InvalidInput, "unreserved salt");
    }
    {
        // The reservation is made, and committed, before anything is sealed.
        let mut tx = db.app(sc, Some(owner));
        tx.reserve_write(&NewReservation {
            object_id: ObjectId(id(0x302)),
            salt: [3; 32],
            ..reservation(3, dek1, file)
        })
        .unwrap();
        tx.commit().unwrap();
    }
    {
        let mut tx = PgDriveTx::begin(&mut db.app, &db.app_v, sc, true).unwrap();
        assert!(tx
            .insert_blob_ready(sc, &standard_blob(false, file))
            .unwrap());
        let stored = tx.get_blob(sc, blob_id).unwrap().unwrap();
        assert_eq!(stored, standard_blob(false, file));
        tx.commit().unwrap();
    }

    // 6. Rotation and envelope swaps belong to the admin role. A swap needs its own
    //    reservation and an active or retiring target generation.
    let swap_to = |dek: DekId, salt: u8, digest: u8| NewEnvelope {
        dek_id: dek,
        key_version: 1,
        salt: [salt; 32],
        storage_mac: StorageMac::from_bytes([digest; 32]),
        sealed_digest: [digest; 32],
    };
    let blob_reservation = |salt: u8, dek: DekId| NewReservation {
        item_id: file,
        object_id: ObjectId(id(0x302)),
        object_version: 1,
        purpose: BlobPurpose::Original,
        dek_id: dek,
        salt: [salt; 32],
        chunk_count: 1,
        total_len: 10,
    };
    {
        let mut tx = db.app(sc, Some(owner));
        let err = tx
            .swap_envelope(blob_id, &[0x43; 32], &swap_to(dek1, 4, 0x51))
            .unwrap_err();
        assert_eq!(err.code, DriveErrorCode::Forbidden);
    }
    {
        let mut tx = db.admin(sc);
        let wrong_generation = tx
            .rotate_active_key(
                &NewKey {
                    dek_id: dek2,
                    generation: 3,
                    kek_ref: ksa_key,
                    kek_version: 1,
                    wrapped_dek: &wrapped(),
                },
                later,
            )
            .unwrap_err();
        assert_eq!(wrong_generation.code, DriveErrorCode::Conflict);
    }
    {
        let mut tx = db.admin(sc);
        tx.rotate_active_key(
            &NewKey {
                dek_id: dek2,
                generation: 2,
                kek_ref: ksa_key,
                kek_version: 1,
                wrapped_dek: &wrapped(),
            },
            later,
        )
        .unwrap();
        let old = tx.key(dek1).unwrap().unwrap();
        assert_eq!(old.status, KeyStatus::Retiring);
        assert_eq!(old.retain_until, Some(later));
        assert_eq!(tx.active_key().unwrap().unwrap().dek_id, dek2);
        assert_eq!(tx.blobs_for_key(dek1, 10).unwrap(), vec![blob_id]);

        // The key re-wrapped under a newer KMS key version, applied once.
        assert!(tx.swap_wrapped_key(dek2, 1, 2, &[0xcd; 60]).unwrap());
        assert!(!tx.swap_wrapped_key(dek2, 1, 2, &[0xcd; 60]).unwrap());
        assert_eq!(tx.key(dek2).unwrap().unwrap().kek_version, 2);
        tx.commit().unwrap();
    }
    {
        // No reservation for the new (dek_id, salt): refused.
        let mut tx = db.admin(sc);
        let err = tx
            .swap_envelope(blob_id, &[0x43; 32], &swap_to(dek2, 5, 0x52))
            .unwrap_err();
        assert_eq!(err.code, DriveErrorCode::InvalidInput);
    }
    {
        let mut tx = db.admin(sc);
        tx.reserve_write(&blob_reservation(5, dek2)).unwrap();
        assert!(!tx
            .swap_envelope(blob_id, &[0x99; 32], &swap_to(dek2, 5, 0x52))
            .unwrap());
        assert!(tx
            .swap_envelope(blob_id, &[0x43; 32], &swap_to(dek2, 5, 0x52))
            .unwrap());
        assert!(!tx
            .swap_envelope(blob_id, &[0x43; 32], &swap_to(dek2, 5, 0x52))
            .unwrap());
        assert!(tx.blobs_for_key(dek1, 10).unwrap().is_empty());
        assert_eq!(tx.blobs_for_key(dek2, 10).unwrap(), vec![blob_id]);
        // The drained generation is disabled; nothing moves back to it.
        assert!(tx
            .set_key_status(dek1, KeyStatus::Retiring, KeyStatus::Disabled)
            .unwrap());
        assert!(!tx
            .set_key_status(dek1, KeyStatus::Retiring, KeyStatus::Disabled)
            .unwrap());
        tx.reserve_write(&blob_reservation(6, dek1)).unwrap();
        tx.commit().unwrap();
    }
    {
        let mut tx = db.admin(sc);
        let err = tx
            .swap_envelope(blob_id, &[0x52; 32], &swap_to(dek1, 6, 0x53))
            .unwrap_err();
        assert_eq!(err.code, DriveErrorCode::Conflict);
    }
    {
        let mut tx = db.admin(sc);
        let err = tx
            .set_key_status(dek1, KeyStatus::Disabled, KeyStatus::Active)
            .unwrap_err();
        assert_eq!(err.code, DriveErrorCode::Conflict);
    }
    {
        // A new envelope needs the active generation, not a disabled one.
        let mut tx = PgDriveTx::begin(&mut db.app, &db.app_v, sc, true).unwrap();
        let mut row = standard_blob(false, file);
        row.blob_id = BlobId::from_bytes([0x44; 32]);
        row.object_id = ObjectId(id(0x303));
        row.storage_mac = StorageMac::from_bytes([0x45; 32]);
        row.salt = Some([7; 32]);
        let err = tx.insert_blob_ready(sc, &row).unwrap_err();
        assert_eq!(err.code, DriveErrorCode::Conflict);
    }

    // 7. Another workspace and another region see nothing.
    {
        let mut tx = db.app(sc_b, Some(owner));
        assert!(tx.active_key().unwrap().is_none());
        assert!(tx.key(dek2).unwrap().is_none());
        assert_eq!(tx.item_mode(file).unwrap(), None);
    }
    {
        let mut tx = db.app(scope(WS_A, HomeRegion::Eu), Some(owner));
        assert_eq!(
            tx.workspace_policy().unwrap_err().code,
            DriveErrorCode::NotFound
        );
        assert!(tx.active_key().unwrap().is_none());
        let err = tx
            .create_object(
                ItemId(id(0x106)),
                false,
                root,
                ItemKind::Nosos,
                "x",
                "key-eu",
                &[1; 32],
            )
            .unwrap_err();
        assert_eq!(err.code, DriveErrorCode::NotFound);
    }

    drop(db);
    if let Ok(mut superuser) = Client::connect(&base_url, NoTls) {
        let _ = superuser.batch_execute(&format!("DROP DATABASE IF EXISTS {DB_NAME} WITH (FORCE)"));
    }
}
