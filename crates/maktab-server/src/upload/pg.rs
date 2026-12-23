//! Upload quarantine on PostgreSQL, in front of Drive.
//!
//! A Standard original reaches a Drive version only through this module. The states, the
//! verdict, the job leases, the per-tenant limits and the publication live in the
//! restricted functions of `migrations/0606_quarantine_audit.sql`; no runtime role can
//! write the upload tables. The database also refuses a version of a Standard item whose
//! original is not the final reference of a published upload of the same item and
//! version, so nothing here is a rule that another code path could skip.
//!
//! One upload:
//!
//! 1. [`PgIntake::reserve`] ties the intake to the open Drive upload that holds the
//!    quota reservation (`uploads`, one to one).
//! 2. [`PgIntake::receive`] seals the bytes, which nothing has validated yet, as a private
//!    `Quarantine` envelope and queues the scan on the Drive outbox.
//! 3. [`PgIntake::run_one`] takes the single job lease, authenticates the staged bytes,
//!    runs the offline regional scanner and the sandboxed engine validation, and records
//!    the verdict. A clean upload is sealed as the `Original` blob and published in one
//!    transaction: the blob row, the quota move, the published state, the derivative
//!    outbox entry and the audit record commit together.
//!
//! Every transaction runs as a verified service role with the Drive preamble
//! ([`PgDriveTx`]): `SET LOCAL ROLE`, a pinned `search_path` and parameterized
//! `maktab.*` settings. The request steps run as the Drive request role. The lease, the
//! verdict, a job's rejection and the publication run as the scanner worker's own role
//! (`maktab_scanner`, [`PgDriveTx::begin_scanner`]), which the request role cannot take.
//! Time is the database clock.

use crate::drive::blobs::{ByteStream, DriveBlobService, StagedBlob, UploadLease};
use crate::drive::pg::{map_pg_err, PgDriveTx, VerifiedLogin};
use crate::drive::DriveError;
use crate::worker::budgets::{
    accepts_signature, judge, Sandbox, SandboxPolicy, ScanResult, Scanner, PROFILE_VER,
};
use maktab_crypto::blob::{MKS1_SALT_LEN, MKS1_SCHEMA_VER};
use maktab_crypto::SecureRandom;
use maktab_protocol::auth::UnixTime;
use maktab_protocol::drive::{
    BlobId, BlobPurpose, DekId, DriveErrorCode, DriveScope, ItemId, ObjectId, StorageMac,
};
use maktab_protocol::upload::{Engine, Intake, UploadId, UploadReason, Verdict};
use maktab_protocol::{ActorId, OperationId};
use postgres::Client;
use uuid::Uuid;

/// What an uploader asks for. `op_id` is the open Drive upload that reserved the quota.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NewIntake {
    pub actor: ActorId,
    pub op_id: OperationId,
    pub item_id: ItemId,
    pub engine: Engine,
    pub declared_bytes: u64,
    /// SHA-256 of the idempotency key and of the request it was first used with.
    pub key_digest: [u8; 32],
    pub request_digest: [u8; 32],
    pub request_id: Uuid,
}

/// Stored state of one upload, as the uploader's workspace may read it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct IntakeStatus {
    pub state: Intake,
    pub verdict: Option<Verdict>,
    pub reason: UploadReason,
    /// The Drive version sequence number the upload was reserved for.
    pub version: i64,
    /// A publication Drive never committed was taken back. Reported as `Expired`.
    pub withdrawn: bool,
}

/// Result of one job.
#[derive(Clone, Debug)]
pub enum JobResult {
    /// The original left quarantine. Drive may now commit `version` with it.
    Published {
        original: Box<StagedBlob>,
        version: i64,
    },
    /// An infrastructure failure: the upload stays private and will be tried again.
    Waiting,
    /// Terminal. Nothing was published.
    Rejected(UploadReason),
}

/// The intake of one workspace. It borrows the Drive blob service of that workspace,
/// which seals and opens envelopes through the workspace key broker.
pub struct PgIntake<'a> {
    pub blobs: &'a DriveBlobService,
    pub scanner: &'a dyn Scanner,
    pub sandbox: &'a dyn Sandbox,
    pub rng: &'a dyn SecureRandom,
}

struct Leased {
    state: Intake,
    actor: ActorId,
    item_id: ItemId,
    op_id: OperationId,
    engine: Engine,
    actual_bytes: u64,
    dek_id: DekId,
    salt: [u8; MKS1_SALT_LEN],
    staging_ref: StorageMac,
    reserved: u64,
    expires_at: UnixTime,
}

fn unavailable() -> DriveError {
    DriveError::new(DriveErrorCode::Unavailable)
}

fn array32(bytes: Vec<u8>) -> Result<[u8; 32], DriveError> {
    <[u8; 32]>::try_from(bytes.as_slice()).map_err(|_| DriveError::new(DriveErrorCode::Conflict))
}

fn intake_state(code: &str) -> Result<(Intake, bool), DriveError> {
    // The protocol has no separate public state for a withdrawn publication: to the
    // uploader it is an upload that ran out of time.
    if code == "withdrawn" {
        return Ok((Intake::Expired, true));
    }
    Intake::from_code(code)
        .map(|state| (state, false))
        .ok_or_else(|| DriveError::new(DriveErrorCode::Conflict))
}

// The original has its own limit. A Drive lease also covers auxiliary blobs.
fn sharing_limit(tx: &mut PgDriveTx<'_>) -> Result<Option<u64>, DriveError> {
    let row = tx
        .raw()
        .query_one("SELECT enabled, file_bytes FROM sharing_settings", &[])
        .map_err(map_pg_err)?;
    Ok(row.get::<_, bool>(0).then(|| row.get::<_, i64>(1) as u64))
}
impl PgIntake<'_> {
    fn fresh_uuid(&self) -> Result<Uuid, DriveError> {
        let bytes: [u8; 16] = maktab_crypto::random_array(self.rng).map_err(|_| unavailable())?;
        Ok(Uuid::from_bytes(bytes))
    }

    /// Reserve the intake of the open Drive upload `request.op_id`. The version is the
    /// next one after the item's head, and the authorization is the workspace epoch,
    /// both read in the same transaction. A repeated idempotency key with the same
    /// request returns the first upload.
    pub fn reserve(
        &self,
        client: &mut Client,
        verified: &VerifiedLogin,
        scope: DriveScope,
        request: &NewIntake,
    ) -> Result<UploadId, DriveError> {
        let mut tx = PgDriveTx::begin_as(client, verified, scope, request.actor)?;
        if let Some(limit) = sharing_limit(&mut tx)? {
            if request.declared_bytes > limit {
                return Err(DriveError::file_limit(limit));
            }
        }
        let declared = i64::try_from(request.declared_bytes)
            .map_err(|_| DriveError::new(DriveErrorCode::PayloadTooLarge))?;
        let upload = self.fresh_uuid()?;
        if !self
            .blobs
            .may_publish(&mut tx.scoped(), request.actor, request.item_id)?
        {
            return Err(DriveError::new(DriveErrorCode::NotFound));
        }
        let row = tx
            .raw()
            .query_one(
                "SELECT public.quarantine_head($1, $2, $3), \
                        (SELECT w.acl_epoch FROM workspaces w \
                          WHERE w.tenant_id = $1 AND w.workspace_id = $2)",
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &request.item_id.0,
                ],
            )
            .map_err(map_pg_err)?;
        let head: Option<i64> = row.get(0);
        let epoch: Option<i64> = row.get(1);
        let (Some(head), Some(epoch)) = (head, epoch) else {
            return Err(DriveError::new(DriveErrorCode::NotFound));
        };
        let key_digest: &[u8] = &request.key_digest;
        let request_digest: &[u8] = &request.request_digest;
        let id: Uuid = tx
            .raw()
            .query_one(
                "SELECT public.quarantine_reserve($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
                &[
                    &request.item_id.0,
                    &upload,
                    &request.engine.as_str(),
                    &declared,
                    &(head + 1),
                    &key_digest,
                    &request_digest,
                    &epoch,
                    &request.request_id,
                    &request.op_id.0,
                ],
            )
            .map_err(map_pg_err)?
            .get(0);
        tx.commit()?;
        Ok(UploadId(id))
    }

    /// Take the single content request of an upload: seal the bytes as its private
    /// quarantine envelope and queue the scan. A length other than the declared one
    /// rejects the upload.
    pub fn receive(
        &self,
        client: &mut Client,
        verified: &VerifiedLogin,
        scope: DriveScope,
        upload: UploadId,
        lease: &UploadLease,
        bytes: ByteStream,
    ) -> Result<(), DriveError> {
        {
            let mut tx = PgDriveTx::begin_as(client, verified, scope, lease.actor_id)?;
            if let Some(limit) = sharing_limit(&mut tx)? {
                bytes.check_sharing_size(limit)?;
            }
            tx.raw()
                .execute("SELECT public.quarantine_receive($1)", &[&upload.0])
                .map_err(map_pg_err)?;
            tx.commit()?;
        }
        let staged = match self.blobs.stage_quarantine(lease, upload.0, bytes) {
            Ok(staged) => staged,
            Err(error) => {
                self.reject_receiving(client, verified, scope, upload, lease, UploadReason::Store)?;
                return Err(error);
            }
        };
        let (Some(dek_id), Some(salt)) = (staged.dek_id, staged.salt) else {
            return Err(DriveError::new(DriveErrorCode::Conflict));
        };
        let actual = i64::try_from(staged.content_bytes)
            .map_err(|_| DriveError::new(DriveErrorCode::PayloadTooLarge))?;
        let salt_ref: &[u8] = &salt;
        let staging_ref: &[u8] = staged.storage_mac.as_bytes();
        let digest: &[u8] = &staged.sealed_digest;
        let result = {
            let mut tx = PgDriveTx::begin_as(client, verified, scope, lease.actor_id)?;
            let result = tx
                .raw()
                .execute(
                    "SELECT public.quarantine_stage($1, $2, $3, $4, $5, $6)",
                    &[
                        &upload.0,
                        &actual,
                        &dek_id.0,
                        &salt_ref,
                        &staging_ref,
                        &digest,
                    ],
                )
                .map_err(map_pg_err);
            match result {
                Ok(_) => tx.commit(),
                Err(error) => {
                    tx.rollback()?;
                    Err(error)
                }
            }
        };
        if let Err(error) = result {
            // The envelope is not referenced by any row: remove it.
            self.blobs.delete_storage_object(&staged.storage_mac)?;
            if error.code == DriveErrorCode::InvalidInput {
                self.reject_receiving(
                    client,
                    verified,
                    scope,
                    upload,
                    lease,
                    UploadReason::Length,
                )?;
            }
            return Err(error);
        }
        Ok(())
    }

    fn reject_receiving(
        &self,
        client: &mut Client,
        verified: &VerifiedLogin,
        scope: DriveScope,
        upload: UploadId,
        lease: &UploadLease,
        reason: UploadReason,
    ) -> Result<(), DriveError> {
        let mut tx = PgDriveTx::begin_as(client, verified, scope, lease.actor_id)?;
        tx.raw()
            .execute(
                "SELECT public.quarantine_reject($1, NULL, $2, NULL)",
                &[&upload.0, &reason.as_str()],
            )
            .map_err(map_pg_err)?;
        tx.commit()
    }

    /// Stored state of an upload of the bound workspace.
    pub fn status(
        &self,
        client: &mut Client,
        verified: &VerifiedLogin,
        scope: DriveScope,
        actor: ActorId,
        upload: UploadId,
    ) -> Result<IntakeStatus, DriveError> {
        let mut tx = PgDriveTx::begin_as(client, verified, scope, actor)?;
        let row = tx
            .raw()
            .query_opt(
                "SELECT state, verdict, reason, version FROM quarantine_uploads \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND upload_id = $3",
                &[&scope.tenant_id.0, &scope.workspace_id.0, &upload.0],
            )
            .map_err(map_pg_err)?
            .ok_or_else(|| DriveError::new(DriveErrorCode::NotFound))?;
        tx.commit()?;
        let state: String = row.get(0);
        let verdict: Option<String> = row.get(1);
        let reason: String = row.get(2);
        let (state, withdrawn) = intake_state(&state)?;
        Ok(IntakeStatus {
            state,
            verdict: verdict.as_deref().and_then(Verdict::from_code),
            reason: UploadReason::from_code(&reason).unwrap_or(UploadReason::None),
            version: row.get(3),
            withdrawn,
        })
    }

    /// Run one validation job for `upload`: lease, authenticate, scan, validate, record
    /// the verdict and, when clean, publish. A job whose lease was lost changes nothing.
    ///
    /// The lease, the verdict, a rejection and the publication run on `scanner`, the
    /// scanner worker's own login (`maktab_scanner`): the application role cannot take
    /// any of those steps. What the job reads (the leased row, whether the uploader may
    /// still write the item, the workspace epoch) is read on `client`, the application
    /// login. The publication re-checks that epoch, so nothing read there can go stale.
    #[allow(clippy::too_many_arguments)]
    pub fn run_one(
        &self,
        client: &mut Client,
        verified: &VerifiedLogin,
        scanner: &mut Client,
        scanner_login: &VerifiedLogin,
        scope: DriveScope,
        upload: UploadId,
    ) -> Result<JobResult, DriveError> {
        let job = self.fresh_uuid()?;
        let Some(leased) =
            self.lease(client, verified, scanner, scanner_login, scope, upload, job)?
        else {
            return Ok(JobResult::Rejected(UploadReason::Retries));
        };
        let actor = leased.actor;

        // The staged bytes, authenticated outside the validation child.
        let plaintext = match self.blobs.open_quarantined(
            actor,
            upload.0,
            leased.dek_id,
            leased.salt,
            &leased.staging_ref,
            leased.actual_bytes,
        ) {
            Ok(plaintext) => plaintext,
            Err(error) if error.code == DriveErrorCode::Conflict => {
                self.reject(
                    scanner,
                    scanner_login,
                    scope,
                    upload,
                    job,
                    actor,
                    UploadReason::Digest,
                    Verdict::Unsafe,
                )?;
                self.blobs.delete_storage_object(&leased.staging_ref)?;
                return Ok(JobResult::Rejected(UploadReason::Digest));
            }
            // Storage or the key broker is unreachable: the lease simply runs out.
            Err(error) => return Err(error),
        };

        // A clean upload whose first job died before publishing needs no second verdict.
        if leased.state != Intake::Clean {
            let (verdict, reason) = self.validate(scope, leased.engine, plaintext.expose());
            let next = {
                let mut tx = PgDriveTx::begin_scanner(scanner, scanner_login, scope, Some(actor))?;
                let next: String = tx
                    .raw()
                    .query_one(
                        "SELECT public.quarantine_complete($1, $2, $3, $4)",
                        &[&upload.0, &job, &verdict.as_str(), &reason.as_str()],
                    )
                    .map_err(map_pg_err)?
                    .get(0);
                tx.commit()?;
                next
            };
            match next.as_str() {
                "clean" => {}
                "quarantined" => return Ok(JobResult::Waiting),
                _ => {
                    self.blobs.delete_storage_object(&leased.staging_ref)?;
                    let reason = if verdict.is_retryable() {
                        UploadReason::Retries
                    } else {
                        reason
                    };
                    return Ok(JobResult::Rejected(reason));
                }
            }
        }

        // Seal the unchanged bytes as the original of the item, against what is left of
        // the Drive reservation.
        let lease = UploadLease {
            op_id: leased.op_id,
            actor_id: actor,
            item_id: leased.item_id,
            reserved_bytes: leased.reserved.max(leased.actual_bytes),
            expires_at: leased.expires_at,
            vault: false,
        };
        let original = self.blobs.stage_sync(
            &lease,
            BlobPurpose::Original,
            ByteStream::from_bytes(plaintext.expose().to_vec()),
        )?;
        let (Some(dek_id), Some(key_version), Some(salt)) =
            (original.dek_id, original.key_version, original.salt)
        else {
            return Err(DriveError::new(DriveErrorCode::Conflict));
        };

        let mut tx = PgDriveTx::begin_as(client, verified, scope, actor)?;
        // The uploader must still be allowed to write the item, resolved now.
        if !self
            .blobs
            .may_publish(&mut tx.scoped(), actor, leased.item_id)?
        {
            tx.rollback()?;
            self.reject(
                scanner,
                scanner_login,
                scope,
                upload,
                job,
                actor,
                UploadReason::StaleGrant,
                Verdict::Unavailable,
            )?;
            self.blobs.delete_storage_object(&leased.staging_ref)?;
            return Ok(JobResult::Rejected(UploadReason::StaleGrant));
        }
        let epoch: i64 = tx
            .raw()
            .query_one(
                "SELECT acl_epoch FROM workspaces WHERE tenant_id = $1 AND workspace_id = $2",
                &[&scope.tenant_id.0, &scope.workspace_id.0],
            )
            .map_err(map_pg_err)?
            .get(0);
        tx.commit()?;
        let mut tx = PgDriveTx::begin_scanner(scanner, scanner_login, scope, Some(actor))?;
        let blob_id: &[u8] = original.blob_id.as_bytes();
        let salt_ref: &[u8] = &salt;
        let storage_mac: &[u8] = original.storage_mac.as_bytes();
        let digest: &[u8] = &original.sealed_digest;
        let published = tx
            .raw()
            .query_one(
                "SELECT public.quarantine_publish($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
                &[
                    &upload.0,
                    &job,
                    &(MKS1_SCHEMA_VER as i16),
                    &blob_id,
                    &original.object_id.0,
                    &dek_id.0,
                    &key_version,
                    &salt_ref,
                    &storage_mac,
                    &digest,
                    &epoch,
                ],
            )
            .map_err(map_pg_err);
        let version: i64 = match published {
            Ok(row) => row.get(0),
            Err(error) => {
                tx.rollback()?;
                if error.code == DriveErrorCode::RevisionConflict {
                    // Another upload took the version, or the epoch moved under us.
                    self.reject(
                        scanner,
                        scanner_login,
                        scope,
                        upload,
                        job,
                        actor,
                        UploadReason::StaleHead,
                        Verdict::Unavailable,
                    )?;
                    self.blobs.delete_storage_object(&leased.staging_ref)?;
                    return Ok(JobResult::Rejected(UploadReason::StaleHead));
                }
                return Err(error);
            }
        };
        tx.commit()?;
        // Published: the staging envelope is no longer needed.
        self.blobs.delete_storage_object(&leased.staging_ref)?;
        // The blob row may be an older one holding the same bytes: report that one.
        let original = self.published_blob(client, verified, scope, actor, original)?;
        Ok(JobResult::Published {
            original: Box::new(original),
            version,
        })
    }

    /// When the same bytes were already stored in the workspace, the upload was
    /// published as that blob; the freshly sealed copy is then an unreferenced object.
    fn published_blob(
        &self,
        client: &mut Client,
        verified: &VerifiedLogin,
        scope: DriveScope,
        actor: ActorId,
        mut sealed: StagedBlob,
    ) -> Result<StagedBlob, DriveError> {
        let mut tx = PgDriveTx::begin_as(client, verified, scope, actor)?;
        let blob_id: &[u8] = sealed.blob_id.as_bytes();
        let row = tx
            .raw()
            .query_one(
                "SELECT storage_mac, object_id, dek_id, key_version, salt, sealed_digest \
                   FROM blobs \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND blob_id = $3",
                &[&scope.tenant_id.0, &scope.workspace_id.0, &blob_id],
            )
            .map_err(map_pg_err)?;
        tx.commit()?;
        let stored = StorageMac::from_bytes(array32(row.get(0))?);
        if stored != sealed.storage_mac {
            self.blobs.delete_storage_object(&sealed.storage_mac)?;
            let dek_id: Option<Uuid> = row.get(2);
            let salt: Option<Vec<u8>> = row.get(4);
            let digest: Option<Vec<u8>> = row.get(5);
            sealed.storage_mac = stored;
            sealed.object_id = ObjectId(row.get(1));
            sealed.dek_id = dek_id.map(DekId);
            sealed.key_version = row.get(3);
            sealed.salt = salt.map(array32).transpose()?;
            if let Some(digest) = digest {
                sealed.sealed_digest = array32(digest)?;
            }
        }
        Ok(sealed)
    }

    fn validate(&self, scope: DriveScope, engine: Engine, bytes: &[u8]) -> (Verdict, UploadReason) {
        // Scanning and validation never leave the region of the workspace.
        if self.scanner.region() != scope.region || self.sandbox.region() != scope.region {
            return (Verdict::Unavailable, UploadReason::Scanner);
        }
        if !accepts_signature(engine, bytes) {
            return (Verdict::Unsafe, UploadReason::Type);
        }
        let scan = self.scanner.scan(bytes);
        let report = (scan == ScanResult::Clean).then(|| {
            self.sandbox
                .validate(&SandboxPolicy::for_engine(engine), bytes)
        });
        judge(engine, bytes.len() as u64, scan, report.as_ref())
    }

    #[allow(clippy::too_many_arguments)]
    fn lease(
        &self,
        client: &mut Client,
        verified: &VerifiedLogin,
        scanner: &mut Client,
        scanner_login: &VerifiedLogin,
        scope: DriveScope,
        upload: UploadId,
        job: Uuid,
    ) -> Result<Option<Leased>, DriveError> {
        // The lease functions do not read the actor; the uploader is read from the row.
        let mut tx = PgDriveTx::begin_scanner(scanner, scanner_login, scope, None)?;
        let attempts: i32 = tx
            .raw()
            .query_one(
                "SELECT public.quarantine_lease($1, $2, $3)",
                &[&upload.0, &(PROFILE_VER as i32), &job],
            )
            .map_err(map_pg_err)?
            .get(0);
        tx.commit()?;
        if attempts == 0 {
            // No attempt was left: the upload was rejected in that transaction.
            return Ok(None);
        }
        // The job holds the lease now; the row is read as the application.
        let mut tx = PgDriveTx::begin(client, verified, scope, true)?;
        let row = tx
            .raw()
            .query_one(
                "SELECT u.state, u.actor_id, u.item_id, u.op_id, u.engine, u.actual_bytes, \
                        u.dek_id, u.staging_salt, u.staging_ref, up.reserved, \
                        EXTRACT(EPOCH FROM up.expires_at)::bigint \
                   FROM quarantine_uploads u \
                   JOIN uploads up \
                     ON up.tenant_id = u.tenant_id AND up.workspace_id = u.workspace_id \
                    AND up.op_id = u.op_id \
                  WHERE u.tenant_id = $1 AND u.workspace_id = $2 AND u.upload_id = $3",
                &[&scope.tenant_id.0, &scope.workspace_id.0, &upload.0],
            )
            .map_err(map_pg_err)?;
        tx.commit()?;
        let state: String = row.get(0);
        let engine: String = row.get(4);
        let actual: Option<i64> = row.get(5);
        let dek_id: Option<Uuid> = row.get(6);
        let salt: Option<Vec<u8>> = row.get(7);
        let staging_ref: Option<Vec<u8>> = row.get(8);
        let reserved: i64 = row.get(9);
        let expires: i64 = row.get(10);
        let (Some(actual), Some(dek_id), Some(salt), Some(staging_ref)) =
            (actual, dek_id, salt, staging_ref)
        else {
            return Err(DriveError::new(DriveErrorCode::Conflict));
        };
        Ok(Some(Leased {
            state: intake_state(&state)?.0,
            actor: ActorId(row.get(1)),
            item_id: ItemId(row.get(2)),
            op_id: OperationId(row.get(3)),
            engine: Engine::from_code(&engine)
                .ok_or_else(|| DriveError::new(DriveErrorCode::Conflict))?,
            actual_bytes: u64::try_from(actual).unwrap_or(0),
            dek_id: DekId(dek_id),
            salt: array32(salt)?,
            staging_ref: StorageMac::from_bytes(array32(staging_ref)?),
            reserved: u64::try_from(reserved).unwrap_or(0),
            expires_at: UnixTime(u64::try_from(expires).unwrap_or(0)),
        }))
    }

    #[allow(clippy::too_many_arguments)]
    fn reject(
        &self,
        scanner: &mut Client,
        scanner_login: &VerifiedLogin,
        scope: DriveScope,
        upload: UploadId,
        job: Uuid,
        actor: ActorId,
        reason: UploadReason,
        verdict: Verdict,
    ) -> Result<(), DriveError> {
        // A rejection by a job is the scanner's step; the uploader's own reject while
        // receiving is `reject_receiving`.
        let mut tx = PgDriveTx::begin_scanner(scanner, scanner_login, scope, Some(actor))?;
        tx.raw()
            .execute(
                "SELECT public.quarantine_reject($1, $2, $3, $4)",
                &[&upload.0, &job, &reason.as_str(), &verdict.as_str()],
            )
            .map_err(map_pg_err)?;
        tx.commit()
    }

    /// Expire an unfinished upload whose staging lifetime passed, and remove its staged
    /// envelope. Refused while a job holds the upload or the workspace is on legal hold.
    pub fn expire(
        &self,
        client: &mut Client,
        verified: &VerifiedLogin,
        scope: DriveScope,
        upload: UploadId,
    ) -> Result<(), DriveError> {
        let mut tx = PgDriveTx::begin(client, verified, scope, true)?;
        let staging_ref: Option<Vec<u8>> = tx
            .raw()
            .query_opt(
                "SELECT staging_ref FROM quarantine_uploads \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND upload_id = $3",
                &[&scope.tenant_id.0, &scope.workspace_id.0, &upload.0],
            )
            .map_err(map_pg_err)?
            .and_then(|row| row.get(0));
        tx.raw()
            .execute("SELECT public.quarantine_expire($1)", &[&upload.0])
            .map_err(map_pg_err)?;
        tx.commit()?;
        if let Some(staging_ref) = staging_ref {
            self.blobs
                .delete_storage_object(&StorageMac::from_bytes(array32(staging_ref)?))?;
        }
        Ok(())
    }

    /// Take back publications whose Drive upload was reaped before a version committed.
    /// Returns the blobs marked for deletion; Drive's blob collection removes their
    /// objects and gives the bytes back.
    pub fn withdraw_orphans(
        &self,
        client: &mut Client,
        verified: &VerifiedLogin,
        scope: DriveScope,
        limit: u32,
    ) -> Result<Vec<BlobId>, DriveError> {
        let limit = i32::try_from(limit).unwrap_or(i32::MAX);
        let mut tx = PgDriveTx::begin(client, verified, scope, true)?;
        let rows = tx
            .raw()
            .query("SELECT public.quarantine_withdraw_orphans($1)", &[&limit])
            .map_err(map_pg_err)?;
        tx.commit()?;
        rows.into_iter()
            .map(|row| Ok(BlobId::from_bytes(array32(row.get(0))?)))
            .collect()
    }
}
