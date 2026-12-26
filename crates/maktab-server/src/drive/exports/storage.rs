//! Use the existing Drive upload and scanner protocol. Only the scanner
//! can release an original. Repeated calls resume the same quarantine row.
use super::*;
use crate::drive::{
    blobs::{ByteStream, DriveBlobService, StagedBlob, UploadLease, VersionParts},
    pg::VerifiedLogin,
    quota::{DriveQuotaService, ReserveUpload},
    NewDriveItem,
};
use crate::upload::pg::{NewIntake, PgIntake};
use maktab_protocol::{
    drive::{AccessBoundary, BlobPurpose, BlobState, VersionKind},
    upload::{Engine, Intake, UploadId},
};
use postgres::Client;

pub enum Publication {
    Pending(UploadId),
    Ready(Output),
}
pub struct PdfStorage<'a> {
    pub blobs: &'a DriveBlobService,
    pub quota: &'a DriveQuotaService,
    pub intake: &'a PgIntake<'a>,
}

struct Cleared<'a> {
    blobs: &'a DriveBlobService,
    lease: UploadLease,
    output: Output,
    digest: [u8; 32],
    manifest: Vec<u8>,
}
impl StagedPdf for Cleared<'_> {
    fn digest(&self) -> Result<[u8; 32]> {
        Ok(self.digest)
    }
    fn publish(
        &mut self,
        tx: &mut PgDriveTx<'_>,
        request: Request,
        _: Uuid,
        pdf: &VerifiedPdf,
    ) -> Result<Output> {
        let scope = tx.scoped().scope();
        let item = tx
            .get_item(scope, self.output.item)?
            .ok_or(Code::NotFound)?;
        if item.vault
            || item.owner_id != request.actor
            || item.parent_id != Some(request.body.folder)
            || item.boundary != AccessBoundary::Restricted
            || item.kind != ItemKind::Wathaeq
            || item.head_id.is_some()
        {
            return Err(Code::Conflict.into());
        }
        // Recompute the workspace HMAC of the verified bytes. A different scanner
        // result cannot be substituted, even for the same upload.
        let blob = self
            .blobs
            .keys()
            .compute_blob_id(BlobPurpose::Original, pdf.bytes());
        let row = tx
            .get_blob(scope, blob)?
            .filter(|b| {
                b.state == BlobState::Ready && !b.vault && b.purpose == BlobPurpose::Original
            })
            .ok_or(Code::Conflict)?;
        let original = StagedBlob::stored(&row)?;
        let mut scoped = tx.scoped();
        let mut stage = |purpose, bytes| {
            self.blobs.stage_sync_in(
                &mut scoped,
                &self.lease,
                purpose,
                ByteStream::from_bytes(bytes),
            )
        };
        let snapshot = stage(BlobPurpose::Snapshot, pdf.bytes().to_vec())?;
        let manifest = stage(BlobPurpose::Manifest, self.manifest.clone())?;
        let projection = stage(BlobPurpose::Projection, b"{}".to_vec())?;
        self.blobs.finalize_version(
            &mut scoped,
            VersionParts {
                op_id: self.lease.op_id,
                actor_id: request.actor,
                item_id: self.output.item,
                version_id: self.output.version,
                expected_head: None,
                kind: VersionKind::Export,
                restored_from: None,
                frontier: pdf.sha256().to_vec(),
                original,
                snapshot,
                manifest,
                projection,
            },
        )?;
        Ok(self.output)
    }
}
impl PdfStorage<'_> {
    /// Pending means the bounded regional scanner is still processing the upload.
    /// Re-enter on its next wakeup, using the same frozen bytes and job.
    pub fn advance(
        &self,
        service: &Exports<'_>,
        client: &mut Client,
        login: &VerifiedLogin,
        rendered: &Rendered,
    ) -> Result<Publication> {
        let s = rendered.scope;
        let id = rendered.id;
        let r = rendered.request;
        let pdf = &rendered.pdf;
        let mut tx = PgDriveTx::begin_as(client, login, s, r.actor)?;
        service.scope(&mut tx)?;
        let job = service.job(&mut tx, s, r.actor, id)?;
        if let Some(output) = job.progress.output {
            return Ok(Publication::Ready(output));
        }
        if !matches!(job.progress.state.as_str(), "rendering" | "validating")
            || job.request.op != r.op
            || job.request.version != pdf.source()
        {
            return Err(Code::Conflict.into());
        }
        let derive = |label: &[u8]| {
            let mac = service
                .keys
                .compute_request_mac("pdf.output", &[id.as_bytes(), label]);
            let mut bytes = [0; 16];
            bytes.copy_from_slice(&mac.as_bytes()[..16]);
            Uuid::from_bytes(bytes)
        };
        let output = Output {
            item: ItemId(derive(b"item")),
            version: VersionId(derive(b"version")),
        };
        let op_id = OperationId(derive(b"upload"));
        let manifest=serde_json::to_vec(&serde_json::json!({"source":r.source,"version":r.version,"renderer":RENDERER,"font_pack":FONT_PACK,"sha256":pdf.sha256(),"pages":pdf.pages()})).map_err(unavailable)?;
        let total = (pdf.bytes().len() * 2 + manifest.len() + 2) as u64;
        if tx.get_upload_for_update(s, op_id)?.is_none() {
            tx.insert_child_item(
                s,
                &NewDriveItem {
                    item_id: output.item,
                    parent_id: r.body.folder,
                    kind: ItemKind::Wathaeq,
                    name: format!("Export-{id}.pdf"),
                    owner_id: r.actor,
                    boundary: AccessBoundary::Restricted,
                    vault: false,
                },
            )?;
        }
        let reservation = self.quota.reserve_upload(
            &mut tx.scoped(),
            ReserveUpload {
                actor_id: r.actor,
                op_id,
                item_id: output.item,
                max_bytes: total,
                lease_ttl_secs: None,
            },
        )?;
        let lease = UploadLease {
            op_id,
            actor_id: r.actor,
            item_id: output.item,
            reserved_bytes: total,
            expires_at: reservation.expires_at,
            vault: false,
        };
        tx.raw().execute("UPDATE pdf_exports SET state='validating' WHERE tenant_id=$1 AND workspace_id=$2 AND export_id=$3",&[&s.tenant_id.0,&s.workspace_id.0,&id]).map_err(map_pg_err)?;
        tx.commit()?;
        let upload = self.intake.reserve(
            client,
            login,
            s,
            &NewIntake {
                actor: r.actor,
                op_id,
                item_id: output.item,
                engine: Engine::Wathaeq,
                declared_bytes: pdf.bytes().len() as u64,
                key_digest: *service
                    .keys
                    .compute_request_mac("pdf.intake", &[id.as_bytes()])
                    .as_bytes(),
                request_digest: pdf.sha256(),
                request_id: id,
            },
        )?;
        match self.intake.status(client, login, s, r.actor, upload)?.state {
            Intake::Reserved => {
                self.intake.receive(
                    client,
                    login,
                    s,
                    upload,
                    &lease,
                    ByteStream::from_bytes(pdf.bytes().to_vec()),
                )?;
                Ok(Publication::Pending(upload))
            }
            Intake::Published => {
                let mut cleared = Cleared {
                    blobs: self.blobs,
                    lease,
                    output,
                    digest: pdf.sha256(),
                    manifest,
                };
                service
                    .publish(
                        PgDriveTx::begin_as(client, login, s, r.actor)?,
                        rendered,
                        &mut cleared,
                    )
                    .map(Publication::Ready)
            }
            Intake::Rejected => Err(Code::InvalidInput.into()),
            Intake::Expired => Err(Code::UploadExpired.into()),
            _ => Ok(Publication::Pending(upload)),
        }
    }
}
