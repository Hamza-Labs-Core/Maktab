//! Shared exports only. Each method consumes its regional transaction, so
//! unsuccessful paths roll back. Layout runs outside the primary transaction.
pub mod storage;
use super::{
    acl::{AclAuthority, AclTxBackend, Authority, Authorizer, ReceiptRow},
    pg::{map_pg_err, PgDriveTx},
    DriveError, DriveTxBackend, OutboxInsert, VersionRow,
};
use maktab_crypto::{blob::WorkspaceBlobKeys, SecureRandom};
use maktab_protocol::export::print::{
    FrozenVersion, PdfWorker, Projection, FONT_PACK, MAX_BYTES, RENDERER,
};
use maktab_protocol::{
    acl::Permissions,
    drive::{DriveErrorCode as Code, DriveScope, EventId, ItemId, ItemKind, VersionId},
    export::{Destination, ExportError, SharePdf},
    sharing::{ShareAction, ShareRole},
    ActorId, OperationId,
};
use std::sync::atomic::AtomicBool;
use uuid::Uuid;

type Result<T> = std::result::Result<T, DriveError>;
fn unavailable<T>(_: T) -> DriveError {
    Code::Unavailable.into()
}

pub struct Exports<'a> {
    pub acl: &'a AclAuthority,
    pub keys: &'a WorkspaceBlobKeys,
    pub rng: &'a dyn SecureRandom,
    pub policy: &'a dyn ExportPolicy,
}
#[derive(Clone, Copy)]
pub struct Request {
    pub actor: ActorId,
    pub source: ItemId,
    pub version: VersionId,
    pub op: OperationId,
    pub body: SharePdf,
}
/// Additional organization policy. Must check audience, immutable review
/// receipt, history access, and independent draft permission/MFA for Sign.
pub trait ExportPolicy {
    fn check(&self, tx: &mut PgDriveTx<'_>, request: Request, historical: bool) -> Result<()>;
}
#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct Output {
    pub item: ItemId,
    pub version: VersionId,
}
#[derive(serde::Serialize)]
pub struct Progress {
    #[serde(rename = "export_id")]
    pub id: Uuid,
    pub state: String,
    pub output: Option<Output>,
    pub pages: Option<i32>,
    pub draft: Option<Uuid>,
}
struct Job {
    request: Request,
    progress: Progress,
    digest: Option<Vec<u8>>,
    kind: ItemKind,
    version: VersionRow,
}
/// Trusted worker adapter. The projection must be opened from the supplied
/// immutable manifest/frontier, with no live head substitution.
pub trait ProjectionReader {
    fn read(&self, scope: DriveScope, version: &VersionRow) -> Result<Projection>;
}
/// Only the scanner-backed storage adapter supplies staged bytes.
trait StagedPdf {
    fn digest(&self) -> Result<[u8; 32]>;
    /// Create a restricted immutable output, convert the reservation into
    /// actual usage and append provenance/audit in this same transaction.
    fn publish(
        &mut self,
        tx: &mut PgDriveTx<'_>,
        request: Request,
        job: Uuid,
        pdf: &VerifiedPdf,
    ) -> Result<Output>;
}
pub struct Work {
    scope: DriveScope,
    id: Uuid,
    request: Request,
    frozen: FrozenVersion,
}
impl Work {
    /// Invoke a trusted regional sandbox adapter outside the transaction.
    /// Recheck its response before it can reach quota reservation or staging.
    pub fn render(
        self,
        worker: &dyn PdfWorker,
        cancel: &AtomicBool,
    ) -> std::result::Result<Rendered, ExportError> {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(ExportError::Cancelled);
        }
        let output = worker.compose(&self.frozen, cancel)?;
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(ExportError::Cancelled);
        }
        let pdf = VerifiedPdf::from_worker(self.frozen.version, output)?;
        Ok(Rendered {
            scope: self.scope,
            id: self.id,
            request: self.request,
            pdf,
        })
    }
}
pub struct VerifiedPdf {
    bytes: Vec<u8>,
    digest: [u8; 32],
    pages: usize,
    source: VersionId,
}
impl VerifiedPdf {
    fn from_worker(
        version: VersionId,
        output: maktab_protocol::export::print::WorkerPdf,
    ) -> std::result::Result<Self, ExportError> {
        if output.bytes.len() > MAX_BYTES || !(1..=1000).contains(&output.pages) {
            return Err(ExportError::Limit);
        }
        if output.source != version
            || !output.bytes.starts_with(b"%PDF-")
            || maktab_crypto::sha256(&output.bytes) != output.digest
        {
            return Err(ExportError::Validation);
        }
        Ok(Self {
            source: output.source,
            pages: output.pages,
            bytes: output.bytes,
            digest: output.digest,
        })
    }
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
    pub fn sha256(&self) -> [u8; 32] {
        self.digest
    }
    pub fn pages(&self) -> usize {
        self.pages
    }
    pub fn source(&self) -> VersionId {
        self.source
    }
}

pub struct Rendered {
    scope: DriveScope,
    id: Uuid,
    request: Request,
    pdf: VerifiedPdf,
}
impl Rendered {
    pub fn pdf(&self) -> &VerifiedPdf {
        &self.pdf
    }
}
/// Regional Sign must verify the immutable output against this digest,
/// deduplicate on (scope, job) and return a draft only.
pub struct DraftInput {
    pub scope: DriveScope,
    pub job: Uuid,
    pub request: Request,
    pub output: Output,
    pub sha256: [u8; 32],
    pub pages: i32,
}
pub trait DraftIntake {
    fn create_or_recover(&self, input: DraftInput) -> Result<Uuid>;
}

fn destination(d: Destination) -> &'static str {
    match d {
        Destination::Drive => "drive",
        Destination::Wathaeq => "wathaeq",
        Destination::Sign => "sign",
    }
}
fn validate(r: Request) -> Result<()> {
    if r.version != r.body.reviewed_version || r.op.0.is_nil() {
        return Err(Code::Conflict.into());
    }
    if r.source == r.body.folder {
        return Err(Code::InvalidInput.into());
    }
    Ok(())
}

impl Exports<'_> {
    fn scope(&self, tx: &mut PgDriveTx<'_>) -> Result<DriveScope> {
        let s = tx.scoped().scope();
        if (s.region, s.tenant_id, s.workspace_id)
            != (
                self.keys.region(),
                self.keys.tenant_id(),
                self.keys.workspace_id(),
            )
        {
            return Err(Code::WrongRegion.into());
        }
        tx.lock_workspace(s)?;
        Ok(s)
    }
    fn authorize(
        &self,
        tx: &mut PgDriveTx<'_>,
        s: DriveScope,
        r: Request,
        output: Option<Output>,
    ) -> Result<(ItemKind, VersionRow, i64)> {
        validate(r)?;
        let mut ids = vec![r.source, r.body.folder];
        if let Some(o) = output {
            ids.push(o.item)
        }
        ids.sort_unstable();
        let items = tx.lock_items_sorted(s, &ids)?;
        let ceiling = tx.get_workspace(s)?.ceiling;
        let mut epoch = 0;
        for id in ids {
            if !tx.is_item_live(s, id)? {
                return Err(Code::NotFound.into());
            }
            let rights = self.acl.resolve_in(tx, s, r.actor, id, false)?;
            if rights.role < ShareRole::Viewer {
                return Err(Code::NotFound.into());
            }
            let item = items
                .iter()
                .find(|i| i.item_id == id)
                .ok_or(Code::NotFound)?;
            if item.vault {
                return Err(Code::Forbidden.into());
            }
            if id == r.source {
                epoch = rights.epoch.0;
                if !ceiling.contains(Permissions::EXPORT) {
                    return Err(Code::Forbidden.into());
                }
                let account = Authority::Account {
                    item_id: id,
                    effective: rights,
                };
                self.acl
                    .require(&mut tx.scoped(), &account, ShareAction::View)?;
                self.acl
                    .require(&mut tx.scoped(), &account, ShareAction::Export)?;
                if item.head_id != Some(r.version) {
                    self.acl
                        .require(&mut tx.scoped(), &account, ShareAction::History)?;
                }
                if !matches!(
                    item.kind,
                    ItemKind::Nosos | ItemKind::Jadawel | ItemKind::Shara2e7 | ItemKind::Rosoom
                ) {
                    return Err(Code::InvalidInput.into());
                }
            } else if id == r.body.folder
                && (!item.kind.is_folder() || rights.role < ShareRole::Editor)
            {
                return Err(Code::Forbidden.into());
            }
        }
        let source = items
            .iter()
            .find(|i| i.item_id == r.source)
            .ok_or(Code::NotFound)?;
        self.policy
            .check(tx, r, source.head_id != Some(r.version))?;
        let version = tx
            .get_version(s, r.source, r.version)?
            .ok_or(Code::NotFound)?;
        Ok((source.kind, version, epoch))
    }
    pub fn open_event(&self, topic: &str, event: EventId, bytes: &[u8]) -> Result<(ActorId, Uuid)> {
        if !matches!(topic, "pdf.render" | "pdf.draft") || bytes.len() > 128 {
            return Err(Code::InvalidInput.into());
        }
        let value = self
            .keys
            .open_outbox_payload(topic, event, bytes)
            .map_err(unavailable)?;
        let data = value.expose();
        if data.len() != 32 {
            return Err(Code::InvalidInput.into());
        }
        Ok((
            ActorId(Uuid::from_slice(&data[..16]).map_err(unavailable)?),
            Uuid::from_slice(&data[16..]).map_err(unavailable)?,
        ))
    }
    fn event(
        &self,
        tx: &mut PgDriveTx<'_>,
        s: DriveScope,
        actor: ActorId,
        id: Uuid,
        topic: &str,
    ) -> Result<()> {
        let event_id = EventId(Uuid::from_bytes(
            maktab_crypto::random_array(self.rng).map_err(unavailable)?,
        ));
        tx.enqueue_outbox(
            s,
            &OutboxInsert {
                event_id,
                topic: topic.into(),
                dedupe: id.as_bytes().to_vec(),
                payload_cipher: self
                    .keys
                    .seal_outbox_payload(
                        self.rng,
                        topic,
                        event_id,
                        &[&actor.0.as_bytes()[..], &id.as_bytes()[..]].concat(),
                    )
                    .map_err(unavailable)?,
                due_at: self.acl.now(),
            },
        )
    }
    pub fn enqueue(&self, mut tx: PgDriveTx<'_>, r: Request) -> Result<Progress> {
        let s = self.scope(&mut tx)?;
        let (_, _, epoch) = self.authorize(&mut tx, s, r, None)?;
        let body = serde_json::to_vec(&r.body).map_err(unavailable)?;
        let mac = self.keys.compute_request_mac(
            "pdf.export",
            &[
                r.actor.0.as_bytes(),
                r.source.0.as_bytes(),
                r.version.0.as_bytes(),
                &body,
            ],
        );
        if let Some(saved) = tx.receipt_get(s, r.op)? {
            if saved.actor_id != r.actor
                || saved.operation != "pdf.export"
                || saved.target != r.source.0
                || saved.request_mac != mac
            {
                return Err(Code::IdempotencyConflict.into());
            }
            return self.status(
                tx,
                r.actor,
                Uuid::from_slice(&saved.result).map_err(unavailable)?,
            );
        }
        let id = Uuid::from_bytes(maktab_crypto::random_array(self.rng).map_err(unavailable)?);
        let cipher = self
            .keys
            .seal_outbox_payload(self.rng, "pdf.options", EventId(id), &body)
            .map_err(unavailable)?;
        tx.raw().execute("INSERT INTO pdf_exports(tenant_id,workspace_id,export_id,actor_id,source_item,source_version,folder_id,destination,request_mac,renderer_rev,font_pack_rev,options_cipher,acl_epoch,op_id,state) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,'queued')",
&[&s.tenant_id.0,&s.workspace_id.0,&id,&r.actor.0,&r.source.0,&r.version.0,&r.body.folder.0,&destination(r.body.destination),&&mac.as_bytes()[..],&RENDERER,&FONT_PACK,&cipher,&epoch,&r.op.0]).map_err(map_pg_err)?;
        tx.receipt_insert(
            s,
            &ReceiptRow {
                op_id: r.op,
                actor_id: r.actor,
                operation: "pdf.export".into(),
                target: r.source.0,
                request_mac: mac,
                result: id.as_bytes().to_vec(),
            },
            self.acl.now(),
        )?;
        self.event(&mut tx, s, r.actor, id, "pdf.render")?;
        tx.commit()?;
        Ok(Progress {
            id,
            state: "queued".into(),
            output: None,
            pages: None,
            draft: None,
        })
    }
    fn job(&self, tx: &mut PgDriveTx<'_>, s: DriveScope, actor: ActorId, id: Uuid) -> Result<Job> {
        let row=tx.raw().query_opt("SELECT source_item,source_version,folder_id,destination,op_id,state,output_item,output_version,page_count,envelope_id,output_sha256,renderer_rev,font_pack_rev FROM pdf_exports WHERE tenant_id=$1 AND workspace_id=$2 AND actor_id=$3 AND export_id=$4 FOR UPDATE",&[&s.tenant_id.0,&s.workspace_id.0,&actor.0,&id]).map_err(map_pg_err)?.ok_or(Code::NotFound)?;
        let version = VersionId(row.get(1));
        let destination = match row.get::<_, &str>(3) {
            "drive" => Destination::Drive,
            "wathaeq" => Destination::Wathaeq,
            "sign" => Destination::Sign,
            _ => return Err(Code::Conflict.into()),
        };
        let request = Request {
            actor,
            source: ItemId(row.get(0)),
            version,
            op: OperationId(row.get(4)),
            body: SharePdf {
                folder: ItemId(row.get(2)),
                destination,
                reviewed_version: version,
            },
        };
        let output = row.get::<_, Option<Uuid>>(6).map(|i| Output {
            item: ItemId(i),
            version: VersionId(row.get(7)),
        });
        let (kind, version, _) = self.authorize(tx, s, request, output)?;
        if output.is_none()
            && (row.get::<_, &str>(11) != RENDERER || row.get::<_, &str>(12) != FONT_PACK)
        {
            return Err(Code::Conflict.into());
        }
        Ok(Job {
            request,
            kind,
            version,
            progress: Progress {
                id,
                state: row.get(5),
                output,
                pages: row.get(8),
                draft: row.get(9),
            },
            digest: row.get(10),
        })
    }
    pub fn status(&self, mut tx: PgDriveTx<'_>, actor: ActorId, id: Uuid) -> Result<Progress> {
        let s = self.scope(&mut tx)?;
        let job = self.job(&mut tx, s, actor, id)?;
        tx.commit()?;
        Ok(job.progress)
    }
    pub fn cancel(
        &self,
        mut tx: PgDriveTx<'_>,
        actor: ActorId,
        id: Uuid,
        op: OperationId,
    ) -> Result<()> {
        let s = self.scope(&mut tx)?;
        let j = self.job(&mut tx, s, actor, id)?;
        if j.progress.output.is_some() {
            return Err(Code::Conflict.into());
        }
        let mac = self
            .keys
            .compute_request_mac("pdf.cancel", &[actor.0.as_bytes(), id.as_bytes()]);
        if let Some(saved) = tx.receipt_get(s, op)? {
            if saved.actor_id != actor
                || saved.operation != "pdf.cancel"
                || saved.target != id
                || saved.request_mac != mac
            {
                return Err(Code::IdempotencyConflict.into());
            }
            return tx.commit();
        }
        tx.receipt_insert(
            s,
            &ReceiptRow {
                op_id: op,
                actor_id: actor,
                operation: "pdf.cancel".into(),
                target: id,
                request_mac: mac,
                result: id.as_bytes().to_vec(),
            },
            self.acl.now(),
        )?;
        tx.raw().execute("UPDATE pdf_exports SET state='cancelled' WHERE tenant_id=$1 AND workspace_id=$2 AND export_id=$3",&[&s.tenant_id.0,&s.workspace_id.0,&id]).map_err(map_pg_err)?;
        tx.commit()
    }
    pub fn freeze(
        &self,
        mut tx: PgDriveTx<'_>,
        actor: ActorId,
        id: Uuid,
        reader: &dyn ProjectionReader,
    ) -> Result<Work> {
        let started = std::time::Instant::now();
        let _span = tracing::info_span!("export.freeze", engine_revision = RENDERER).entered();
        let s = self.scope(&mut tx)?;
        let j = self.job(&mut tx, s, actor, id)?;
        if !matches!(
            j.progress.state.as_str(),
            "queued" | "rendering" | "validating"
        ) {
            return Err(Code::Conflict.into());
        }
        tx.raw().execute("UPDATE pdf_exports SET state='rendering' WHERE state='queued' AND tenant_id=$1 AND workspace_id=$2 AND export_id=$3",&[&s.tenant_id.0,&s.workspace_id.0,&id]).map_err(map_pg_err)?;
        tx.commit()?;
        let projection = reader.read(s, &j.version)?;
        if projection.kind() != j.kind {
            return Err(Code::InvalidInput.into());
        }
        tracing::info!(name:"export.freeze",engine_revision=RENDERER,outcome="ok",duration_ms=started.elapsed().as_millis() as u64,tenant_id=s.tenant_id.0.as_u128(),workspace_id=s.workspace_id.0.as_u128(),region=s.region.as_str(),doc_id=j.request.source.0.as_u128(),op_id=j.request.op.0.as_u128());
        Ok(Work {
            scope: s,
            id,
            request: j.request,
            frozen: FrozenVersion {
                version: j.request.version,
                projection,
            },
        })
    }
    fn publish(
        &self,
        mut tx: PgDriveTx<'_>,
        rendered: &Rendered,
        staged: &mut dyn StagedPdf,
    ) -> Result<Output> {
        let started = std::time::Instant::now();
        let _span = tracing::info_span!(
            "export.publish",
            page_count = rendered.pdf.pages(),
            destination = destination(rendered.request.body.destination)
        )
        .entered();
        let s = self.scope(&mut tx)?;
        if rendered.scope != s {
            return Err(Code::NotFound.into());
        }
        let id = rendered.id;
        let j = self.job(&mut tx, s, rendered.request.actor, id)?;
        if let Some(output) = j.progress.output {
            return Ok(output);
        }
        let pdf = &rendered.pdf;
        if j.progress.state != "validating"
            || j.request.version != pdf.source()
            || j.request.source != rendered.request.source
            || j.request.body != rendered.request.body
            || j.request.op != rendered.request.op
            || staged.digest()? != pdf.sha256()
        {
            return Err(Code::Conflict.into());
        }
        let output = staged.publish(&mut tx, j.request, id, pdf)?;
        let sign = j.request.body.destination == Destination::Sign;
        let state = if sign { "handoff" } else { "done" };
        tx.raw().execute("UPDATE pdf_exports SET state=$4,output_item=$5,output_version=$6,output_sha256=$7,page_count=$8 WHERE tenant_id=$1 AND workspace_id=$2 AND export_id=$3",&[&s.tenant_id.0,&s.workspace_id.0,&id,&state,&output.item.0,&output.version.0,&&pdf.sha256()[..],&(pdf.pages() as i32)]).map_err(map_pg_err)?;
        if sign {
            self.event(&mut tx, s, j.request.actor, id, "pdf.draft")?
        }
        tx.commit()?;
        tracing::info!(name:"export.publish",destination=destination(j.request.body.destination),page_count=pdf.pages() as u64,outcome="ok",duration_ms=started.elapsed().as_millis() as u64,tenant_id=s.tenant_id.0.as_u128(),workspace_id=s.workspace_id.0.as_u128(),region=s.region.as_str(),doc_id=j.request.source.0.as_u128(),op_id=j.request.op.0.as_u128());
        Ok(output)
    }
    pub fn draft(
        &self,
        client: &mut postgres::Client,
        login: &super::pg::VerifiedLogin,
        actor: ActorId,
        id: Uuid,
        intake: &dyn DraftIntake,
    ) -> Result<Uuid> {
        let started = std::time::Instant::now();
        let _span = tracing::info_span!("sign.draft", destination = "sign").entered();
        let scope = DriveScope {
            tenant_id: self.keys.tenant_id(),
            workspace_id: self.keys.workspace_id(),
            region: self.keys.region(),
        };
        let mut tx = PgDriveTx::begin_as(client, login, scope, actor)?;
        let s = self.scope(&mut tx)?;
        let j = self.job(&mut tx, s, actor, id)?;
        if let Some(draft) = j.progress.draft {
            return Ok(draft);
        }
        if j.request.body.destination != Destination::Sign || j.progress.state != "handoff" {
            return Err(Code::Conflict.into());
        }
        // Do not hold regional locks while waiting for Sign. Its draft
        // endpoint must independently authorize the actor and pin the hash.
        tx.commit()?;
        let draft = intake.create_or_recover(DraftInput {
            scope: s,
            job: id,
            request: j.request,
            output: j.progress.output.ok_or(Code::Conflict)?,
            sha256: j
                .digest
                .ok_or(Code::Conflict)?
                .try_into()
                .map_err(unavailable)?,
            pages: j.progress.pages.ok_or(Code::Conflict)?,
        })?;
        let mut tx = PgDriveTx::begin_as(client, login, s, actor)?;
        self.scope(&mut tx)?;
        let current = self.job(&mut tx, s, actor, id)?;
        if let Some(saved) = current.progress.draft {
            return Ok(saved);
        }
        if current.progress.output != j.progress.output
            || current.progress.state != "handoff"
            || draft.is_nil()
        {
            return Err(Code::Conflict.into());
        }
        tx.raw().execute("UPDATE pdf_exports SET state='done',envelope_id=$4 WHERE tenant_id=$1 AND workspace_id=$2 AND export_id=$3",&[&s.tenant_id.0,&s.workspace_id.0,&id,&draft]).map_err(map_pg_err)?;
        tx.commit()?;
        tracing::info!(name:"sign.draft",destination="sign",outcome="ok",duration_ms=started.elapsed().as_millis() as u64,tenant_id=s.tenant_id.0.as_u128(),workspace_id=s.workspace_id.0.as_u128(),region=s.region.as_str(),doc_id=j.request.source.0.as_u128(),op_id=j.request.op.0.as_u128());
        Ok(draft)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use maktab_protocol::export::print::WorkerPdf;
    #[test]
    fn worker_response_is_bound_to_reviewed_version_digest_and_page_limit() {
        let version = VersionId(Uuid::from_u128(1));
        let response = || WorkerPdf {
            source: version,
            pages: 1,
            bytes: b"%PDF-1.7".to_vec(),
            digest: maktab_crypto::sha256(b"%PDF-1.7"),
        };
        assert!(matches!(
            VerifiedPdf::from_worker(VersionId(Uuid::from_u128(2)), response()),
            Err(ExportError::Validation)
        ));
        assert!(matches!(
            VerifiedPdf::from_worker(
                version,
                WorkerPdf {
                    digest: [0; 32],
                    ..response()
                }
            ),
            Err(ExportError::Validation)
        ));
        for pages in [0, 1001] {
            assert!(matches!(
                VerifiedPdf::from_worker(
                    version,
                    WorkerPdf {
                        pages,
                        ..response()
                    }
                ),
                Err(ExportError::Limit)
            ));
        }
    }
}
