//! Test fixture: bring the original of a Standard upload through quarantine.
//!
//! The database admits a version of a Standard item only when its original is the final
//! reference of a published upload of that item and version. Drive tests are not about
//! parsing, so this fixture records the verdict a worker would record for clean content
//! (`complete`) through the same restricted functions the worker calls, and publishes
//! the original. The reservation and the staged quarantine envelope go through
//! [`PgIntake`]. Scanner and sandbox behaviour is covered by the upload tests.
//!
//! Leasing, judging and publishing are the scanner worker's steps: they run on the
//! scanner's own login ([`SCANNER_LOGIN`], a `NOINHERIT` member of `maktab_scanner` only,
//! `WITH INHERIT FALSE, SET TRUE`), which [`connect_scanner`] opens on the database of a
//! given application connection.

#![allow(dead_code)]

use maktab_crypto::blob::MKS1_SCHEMA_VER;
use maktab_crypto::OsRandom;
use maktab_protocol::drive::{BlobPurpose, DriveScope, StorageMac};
use maktab_protocol::upload::{Engine, UploadId, Usage};
use maktab_protocol::HomeRegion;
use maktab_server::drive::blobs::{ByteStream, DriveBlobService, StagedBlob, UploadLease};
use maktab_server::drive::pg::{verify_runtime_login_role, VerifiedLogin};
use maktab_server::drive::DriveDbRole;
use maktab_server::upload::pg::{NewIntake, PgIntake};
use maktab_server::worker::budgets::{
    Sandbox, SandboxExit, SandboxPolicy, SandboxReport, ScanResult, Scanner, PROFILE_VER,
};
use postgres::{Client, NoTls, Transaction};
use std::sync::OnceLock;
use uuid::Uuid;

/// The scanner worker's test login.
pub const SCANNER_LOGIN: &str = "maktab_test_s0405_scanner_login";

fn scanner_credential() -> &'static str {
    static VALUE: OnceLock<String> = OnceLock::new();
    VALUE.get_or_init(|| hex32(&fresh_digest()))
}

fn hex32(bytes: &[u8; 32]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The superuser URL of the test cluster, with the database name replaced.
fn cluster_url(db_name: Option<&str>, login: Option<(&str, &str)>) -> String {
    let base = std::env::var("DATABASE_URL").expect("DATABASE_URL for the scanner login");
    let after_scheme = base
        .strip_prefix("postgres://")
        .or_else(|| base.strip_prefix("postgresql://"))
        .expect("DATABASE_URL must start with postgres://");
    let (credentials, host_and_db) = after_scheme
        .split_once('@')
        .expect("DATABASE_URL must include credentials");
    let (host_port, base_db) = host_and_db
        .rsplit_once('/')
        .expect("DATABASE_URL must include /dbname");
    let credentials = match login {
        Some((role, secret)) => format!("{role}:{secret}"),
        None => credentials.to_owned(),
    };
    format!(
        "postgres://{credentials}@{host_port}/{}",
        db_name.unwrap_or(base_db)
    )
}

/// The scanner login, once per test process: `NOINHERIT`, no other membership, and
/// `maktab_scanner` held `WITH INHERIT FALSE, SET TRUE`.
fn ensure_scanner_login() {
    static INIT: OnceLock<()> = OnceLock::new();
    INIT.get_or_init(|| {
        let mut admin =
            Client::connect(&cluster_url(None, None), NoTls).expect("connect admin postgres");
        let credential = scanner_credential();
        admin
            .batch_execute(&format!(
                "DO $$ BEGIN \
                   BEGIN CREATE ROLE maktab_scanner NOLOGIN NOSUPERUSER NOBYPASSRLS; \
                   EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; END; \
                   BEGIN CREATE ROLE {SCANNER_LOGIN} LOGIN NOINHERIT NOSUPERUSER NOBYPASSRLS; \
                   EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; END; \
                 END $$; \
                 ALTER ROLE {SCANNER_LOGIN} LOGIN NOINHERIT NOSUPERUSER NOBYPASSRLS \
                     PASSWORD '{credential}'; \
                 GRANT maktab_scanner TO {SCANNER_LOGIN} WITH INHERIT FALSE, SET TRUE;"
            ))
            .expect("bootstrap the scanner login");
    });
}

/// A connection as the scanner login to the database `app` is connected to.
pub fn connect_scanner_raw(app: &mut Client) -> Client {
    ensure_scanner_login();
    let db_name: String = app
        .query_one("SELECT pg_catalog.current_database()::text", &[])
        .expect("current database")
        .get(0);
    let mut admin = Client::connect(&cluster_url(Some(&db_name), None), NoTls)
        .expect("connect the test database");
    admin
        .batch_execute(&format!(
            "GRANT CONNECT ON DATABASE {db_name} TO {SCANNER_LOGIN}"
        ))
        .expect("grant connect to the scanner login");
    Client::connect(
        &cluster_url(Some(&db_name), Some((SCANNER_LOGIN, scanner_credential()))),
        NoTls,
    )
    .expect("connect as the scanner login")
}

/// The scanner login, verified as the runtime services verify theirs.
pub fn connect_scanner(app: &mut Client) -> (Client, VerifiedLogin) {
    let mut scanner = connect_scanner_raw(app);
    let verified = verify_runtime_login_role(&mut scanner, DriveDbRole::Scanner)
        .expect("verify the scanner login");
    (scanner, verified)
}

/// A scanner of one region that finds nothing.
pub struct CleanScanner(pub HomeRegion);

impl Scanner for CleanScanner {
    fn region(&self) -> HomeRegion {
        self.0
    }

    fn scan(&self, _bytes: &[u8]) -> ScanResult {
        ScanResult::Clean
    }
}

/// A sandbox of one region whose validation completes inside every budget.
pub struct CleanSandbox(pub HomeRegion);

impl Sandbox for CleanSandbox {
    fn region(&self) -> HomeRegion {
        self.0
    }

    fn validate(&self, _policy: &SandboxPolicy, _bytes: &[u8]) -> SandboxReport {
        SandboxReport {
            exit: SandboxExit::Completed,
            usage: Usage::default(),
        }
    }
}

pub fn fresh_uuid() -> Uuid {
    let bytes: [u8; 16] = maktab_crypto::random_array(&OsRandom).expect("random");
    Uuid::from_bytes(bytes)
}

pub fn fresh_digest() -> [u8; 32] {
    maktab_crypto::random_array(&OsRandom).expect("random")
}

/// One transaction as the Drive request role with the Drive preamble.
pub fn request_tx<'a>(
    client: &'a mut Client,
    scope: DriveScope,
    actor: Option<Uuid>,
) -> Transaction<'a> {
    let mut tx = client.transaction().expect("begin");
    tx.batch_execute("SET LOCAL ROLE maktab_drive_app")
        .expect("set role");
    tx.query_one(
        "SELECT pg_catalog.set_config('search_path', 'pg_catalog, public, pg_temp', true), \
                pg_catalog.set_config('maktab.tenant_id', $1, true), \
                pg_catalog.set_config('maktab.workspace_id', $2, true), \
                pg_catalog.set_config('maktab.region', $3, true), \
                pg_catalog.set_config('maktab.actor_id', $4, true)",
        &[
            &scope.tenant_id.0.to_string(),
            &scope.workspace_id.0.to_string(),
            &scope.region.as_str(),
            &actor.map(|a| a.to_string()).unwrap_or_default(),
        ],
    )
    .expect("bind scope");
    tx
}

/// One transaction as the scanner worker with the Drive preamble.
pub fn scanner_tx<'a>(
    client: &'a mut Client,
    scope: DriveScope,
    actor: Option<Uuid>,
) -> Transaction<'a> {
    let mut tx = client.transaction().expect("begin");
    tx.batch_execute("SET LOCAL ROLE maktab_scanner")
        .expect("set role");
    tx.query_one(
        "SELECT pg_catalog.set_config('search_path', 'pg_catalog, public, pg_temp', true), \
                pg_catalog.set_config('maktab.tenant_id', $1, true), \
                pg_catalog.set_config('maktab.workspace_id', $2, true), \
                pg_catalog.set_config('maktab.region', $3, true), \
                pg_catalog.set_config('maktab.actor_id', $4, true)",
        &[
            &scope.tenant_id.0.to_string(),
            &scope.workspace_id.0.to_string(),
            &scope.region.as_str(),
            &actor.map(|a| a.to_string()).unwrap_or_default(),
        ],
    )
    .expect("bind scope");
    tx
}

/// Reserve the intake of the open Drive upload of `lease` and stage `bytes` in quarantine.
pub fn quarantine(
    blobs: &DriveBlobService,
    client: &mut Client,
    verified: &VerifiedLogin,
    scope: DriveScope,
    lease: &UploadLease,
    bytes: &[u8],
) -> UploadId {
    let scanner = CleanScanner(scope.region);
    let sandbox = CleanSandbox(scope.region);
    let intake = PgIntake {
        blobs,
        scanner: &scanner,
        sandbox: &sandbox,
        rng: &OsRandom,
    };
    let upload = intake
        .reserve(
            client,
            verified,
            scope,
            &NewIntake {
                actor: lease.actor_id,
                op_id: lease.op_id,
                item_id: lease.item_id,
                engine: Engine::Nosos,
                declared_bytes: bytes.len() as u64,
                key_digest: fresh_digest(),
                request_digest: fresh_digest(),
                request_id: fresh_uuid(),
            },
        )
        .expect("reserve intake");
    intake
        .receive(
            client,
            verified,
            scope,
            upload,
            lease,
            ByteStream::from_bytes(bytes.to_vec()),
        )
        .expect("receive into quarantine");
    upload
}

/// Lease `upload` and record a clean verdict, as a worker does after a clean scan and a
/// completed validation. Returns the job that still holds the lease for the publication.
pub fn mark_clean(
    client: &mut Client,
    scope: DriveScope,
    lease: &UploadLease,
    upload: UploadId,
) -> Uuid {
    let job = fresh_uuid();
    let mut scanner = connect_scanner_raw(client);
    let mut tx = scanner_tx(&mut scanner, scope, Some(lease.actor_id.0));
    let attempt: i32 = tx
        .query_one(
            "SELECT public.quarantine_lease($1, $2, $3)",
            &[&upload.0, &(PROFILE_VER as i32), &job],
        )
        .expect("lease the upload")
        .get(0);
    assert_eq!(attempt, 1, "first attempt");
    let state: String = tx
        .query_one(
            "SELECT public.quarantine_complete($1, $2, 'complete', 'none')",
            &[&upload.0, &job],
        )
        .expect("record the verdict")
        .get(0);
    assert_eq!(state, "clean");
    tx.commit().expect("commit verdict");
    job
}

/// Publish the sealed `original` for the clean `upload`. Returns the version it was
/// published for, or the database error.
pub fn publish(
    client: &mut Client,
    scope: DriveScope,
    lease: &UploadLease,
    upload: UploadId,
    job: Uuid,
    original: &StagedBlob,
) -> Result<i64, postgres::Error> {
    let epoch: i64 = {
        let mut tx = request_tx(client, scope, Some(lease.actor_id.0));
        let epoch: i64 = tx
            .query_one(
                "SELECT acl_epoch FROM workspaces WHERE tenant_id = $1 AND workspace_id = $2",
                &[&scope.tenant_id.0, &scope.workspace_id.0],
            )
            .expect("workspace epoch")
            .get(0);
        tx.commit().expect("commit");
        epoch
    };
    let mut scanner = connect_scanner_raw(client);
    let mut tx = scanner_tx(&mut scanner, scope, Some(lease.actor_id.0));
    let blob_id: &[u8] = original.blob_id.as_bytes();
    let salt = original.salt.expect("a Standard envelope");
    let salt: &[u8] = &salt;
    let storage_mac: &[u8] = original.storage_mac.as_bytes();
    let digest: &[u8] = &original.sealed_digest;
    let version: i64 = tx
        .query_one(
            "SELECT public.quarantine_publish($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
            &[
                &upload.0,
                &job,
                &(MKS1_SCHEMA_VER as i16),
                &blob_id,
                &original.object_id.0,
                &original.dek_id.expect("a Standard envelope").0,
                &original.key_version.expect("a Standard envelope"),
                &salt,
                &storage_mac,
                &digest,
                &epoch,
            ],
        )?
        .get(0);
    tx.commit()?;
    Ok(version)
}

/// Bring an already sealed Standard `original` through quarantine: stage the same
/// bytes privately, record the clean verdict, publish, and drop the staging envelope.
pub fn clear_staged(
    blobs: &DriveBlobService,
    client: &mut Client,
    verified: &VerifiedLogin,
    scope: DriveScope,
    lease: &UploadLease,
    bytes: &[u8],
    original: &StagedBlob,
) {
    let upload = quarantine(blobs, client, verified, scope, lease, bytes);
    let job = mark_clean(client, scope, lease, upload);
    publish(client, scope, lease, upload, job, original).expect("publish the original");
    let staging_ref: Vec<u8> = {
        let mut tx = request_tx(client, scope, Some(lease.actor_id.0));
        let row = tx
            .query_one(
                "SELECT staging_ref FROM quarantine_uploads \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND upload_id = $3",
                &[&scope.tenant_id.0, &scope.workspace_id.0, &upload.0],
            )
            .expect("published upload");
        tx.commit().expect("commit");
        row.get(0)
    };
    let staging_ref = StorageMac::from_bytes(<[u8; 32]>::try_from(staging_ref.as_slice()).unwrap());
    blobs
        .delete_storage_object(&staging_ref)
        .expect("drop the staging envelope");
}

/// The original of a version, staged the way the product stages it: a Vault original is
/// client ciphertext and is stored as it is; a Standard original passes quarantine and is
/// published before Drive may commit a version with it.
pub fn clear_original(
    blobs: &DriveBlobService,
    client: &mut Client,
    verified: &VerifiedLogin,
    scope: DriveScope,
    lease: &UploadLease,
    bytes: &[u8],
) -> StagedBlob {
    let original = blobs
        .stage_sync(
            lease,
            BlobPurpose::Original,
            ByteStream::from_bytes(bytes.to_vec()),
        )
        .expect("stage original");
    if !lease.vault {
        clear_staged(blobs, client, verified, scope, lease, bytes, &original);
    }
    original
}

/// Stored bytes of a tile made by [`register_tile`].
pub const TILE_BYTES: i64 = 512;

/// A watermarked tile rendered from the original `upload` published, stored as the
/// scanner/render worker stores one: the envelope is reserved, the derive task leased and
/// the tile registered through `quarantine_register_tile`. `raw` is a superuser session.
/// Returns the tile's blob id.
pub fn register_tile(raw: &mut Client, scope: DriveScope, upload: UploadId) -> [u8; 32] {
    let (tile, salt) = (fresh_digest(), fresh_digest());
    let object = fresh_uuid();
    let envelope = raw
        .query_one(
            "SELECT u.item_id, b.dek_id, b.key_version, b.schema_ver \
               FROM quarantine_uploads u \
               JOIN blobs b \
                 ON b.tenant_id = u.tenant_id AND b.workspace_id = u.workspace_id \
                AND b.blob_id = u.final_ref \
              WHERE u.tenant_id = $1 AND u.workspace_id = $2 AND u.upload_id = $3",
            &[&scope.tenant_id.0, &scope.workspace_id.0, &upload.0],
        )
        .expect("the published original");
    let item: Uuid = envelope.get(0);
    let dek: Uuid = envelope.get(1);
    let key_version: i32 = envelope.get(2);
    let schema_ver: i16 = envelope.get(3);
    raw.execute(
        "INSERT INTO write_reservations (tenant_id, workspace_id, item_id, object_id, version, \
                                         purpose, dek_id, salt, chunk_count, total_len) \
         VALUES ($1, $2, $3, $4, 1, 7, $5, $6, 1, $7)",
        &[
            &scope.tenant_id.0,
            &scope.workspace_id.0,
            &item,
            &object,
            &dek,
            &salt.as_slice(),
            &TILE_BYTES,
        ],
    )
    .expect("tile envelope reserved");
    let mut scanner = connect_scanner_raw(raw);
    let mut tx = scanner_tx(&mut scanner, scope, None);
    tx.query_one("SELECT quarantine_lease_derive($1, $1)", &[&upload.0])
        .expect("derive task leased");
    tx.execute(
        "SELECT quarantine_register_tile($1, $1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
        &[
            &upload.0,
            &schema_ver,
            &tile.as_slice(),
            &object,
            &dek,
            &key_version,
            &salt.as_slice(),
            &fresh_digest().as_slice(),
            &TILE_BYTES,
            &fresh_digest().as_slice(),
        ],
    )
    .expect("tile registered");
    tx.commit().expect("tile committed");
    tile
}
