//! Test fixture: bring the original of a Standard upload through quarantine.
//!
//! The database admits a version of a Standard item only when its original is the final
//! reference of a published upload of that item and version. Drive tests are not about
//! parsing, so this fixture records the verdict a worker would record for clean content
//! (`complete`) through the same restricted functions the worker calls, and publishes
//! the original. The reservation and the staged quarantine envelope go through
//! [`PgIntake`]. Scanner and sandbox behaviour is covered by the upload tests.

#![allow(dead_code)]

use maktab_crypto::blob::MKS1_SCHEMA_VER;
use maktab_crypto::{OsRandom, SecureRandom};
use maktab_protocol::drive::{BlobPurpose, DriveScope, StorageMac};
use maktab_protocol::upload::{Engine, UploadId, Usage};
use maktab_protocol::HomeRegion;
use maktab_server::drive::blobs::{ByteStream, DriveBlobService, StagedBlob, UploadLease};
use maktab_server::drive::pg::VerifiedLogin;
use maktab_server::upload::pg::{NewIntake, PgIntake};
use maktab_server::worker::budgets::{
    Sandbox, SandboxExit, SandboxPolicy, SandboxReport, ScanResult, Scanner, PROFILE_VER,
};
use postgres::{Client, Transaction};
use uuid::Uuid;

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
    let mut tx = request_tx(client, scope, Some(lease.actor_id.0));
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
    let mut tx = request_tx(client, scope, Some(lease.actor_id.0));
    let epoch: i64 = tx
        .query_one(
            "SELECT acl_epoch FROM workspaces WHERE tenant_id = $1 AND workspace_id = $2",
            &[&scope.tenant_id.0, &scope.workspace_id.0],
        )
        .expect("workspace epoch")
        .get(0);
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
