//! Explicit shared-document boundary. Never construct on local open or Save.
//! The host verifies workspace signatures and supplies authenticated head/ACL DTOs.
#![deny(unsafe_code)]
use crate::{
    mirror::{Batch, Error, Mirror, Scope, SyncState},
    runtime::{CloudRuntime, StoreLane},
};
pub use maktab_collab::adapters::{jadawel, nosos, rosoom, shara2e7, wathaeq};
use maktab_protocol::{
    drive::{ItemId, VersionId},
    export::{Destination, SharePdf},
    DocumentId, HomeRegion, OperationId, WorkspaceId,
};
use sha2::{Digest, Sha256};
use std::{sync::Arc, time::Instant};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Host {
    Jadawel,
    Wathaeq,
    Nosos,
    Shara2e7,
    Rosoom,
}
impl Host {
    fn name(self) -> &'static str {
        match self {
            Self::Nosos => "nosos",
            Self::Shara2e7 => "shara2e7",
            Self::Rosoom => "rosoom",
            Self::Jadawel => "jadawel",
            Self::Wathaeq => "wathaeq",
        }
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ScopeKey([u8; 32], HomeRegion, WorkspaceId);
pub fn scope_key(scope: &Scope) -> ScopeKey {
    ScopeKey(
        Sha256::digest(serde_json::to_vec(scope).expect("serializable mirror scope")).into(),
        scope.region,
        WorkspaceId(scope.workspace),
    )
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Binding {
    pub host: Host,
    pub item: ItemId,
    pub scope: ScopeKey,
    pub region: HomeRegion,
    pub account_gen: u64,
    pub instance: u64,
    pub doc: DocumentId,
    pub epoch: i64,
    pub acl: i64,
    pub peer: u64,
}
impl Binding {
    fn check(self, db: &Mirror) -> Result<(), Error> {
        if self.region != self.scope.1
            || self.scope.0 != <[u8; 32]>::from(Sha256::digest(db.scope_bytes()))
        {
            return Err(Error::Locked);
        }
        Ok(())
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Editable,
    ReadOnly,
    Locked,
    Partial,
    TilesOnly,
    Unsupported,
}
/// Construct only after a successful native domain transaction. The delta is
/// the peer-authored CRDT update. The projection includes the native checkpoint.
pub struct CommittedEdit {
    pub op: OperationId,
    pub delta: Vec<u8>,
    pub projection: Vec<u8>,
    pub manifest: Vec<u8>,
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ReviewedHead {
    pub binding: Binding,
    pub generation: u64,
    pub version: VersionId,
    pub digest: [u8; 32],
}
impl ReviewedHead {
    pub fn new(binding: Binding, version: VersionId, generation: u64, pdf: &[u8]) -> Self {
        Self {
            binding,
            generation,
            version,
            digest: Sha256::digest(pdf).into(),
        }
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Assurance {
    Acceptance,
    DomesticNafath,
}
#[derive(Clone, Copy)]
pub struct SignPermit {
    pub head: ReviewedHead,
    pub online: bool,
    pub authorized: bool,
    pub modification_allowed: bool,
    pub assurance: Assurance,
}
pub struct Preview {
    head: ReviewedHead,
    assurance: Assurance,
    pdf: Arc<[u8]>,
    revision: i64,
    sequence: u64,
}
impl Preview {
    pub fn reviewed(&self) -> ReviewedHead {
        self.head
    }
    pub fn bytes(&self) -> &[u8] {
        &self.pdf
    }
}
pub struct Draft {
    pub version: VersionId,
    pub region: HomeRegion,
    pub assurance: Assurance,
    pub idempotency_key: [u8; 32],
    pub pdf: Arc<[u8]>,
    pub digest: [u8; 32],
    pub doc: DocumentId,
}
pub struct Session {
    binding: Binding,
    access: Access,
    revision: i64,
    sequence: u64,
    projection: Option<Vec<u8>>,
    dirty: Option<Arc<Batch>>,
    in_flight: bool,
    submitted: Option<ReviewedHead>,
}
pub struct Completion {
    binding: Binding,
    op: OperationId,
    result: Result<i64, Error>,
}
fn persist(b: Binding, db: &mut Mirror, batch: &Batch, now: i64) -> Result<i64, Error> {
    b.check(db)?;
    db.commit(batch, now).map(|r| r.version)
}
impl Session {
    pub fn attach(binding: Binding, access: Access, revision: i64) -> Self {
        let start = Instant::now();
        tracing::info!(name:"host.rollout",host=binding.host.name(),package=env!("CARGO_PKG_VERSION"),origin="shared",editable=access==Access::Editable);
        tracing::info!(name:"adapter.attach",engine=binding.host.name(),generation=binding.account_gen,capability=if access==Access::Editable{"edit"}else{"view"},outcome="ok",duration_ms=start.elapsed().as_millis() as u64);
        Self {
            binding,
            access,
            revision,
            sequence: 0,
            projection: None,
            dirty: None,
            in_flight: false,
            submitted: None,
        }
    }
    pub fn resume(
        b: Binding,
        access: Access,
        db: &Mirror,
        revision: i64,
        now: i64,
    ) -> Result<Self, Error> {
        b.check(db)?;
        if !matches!(access, Access::Editable | Access::ReadOnly) {
            return Err(Error::Locked);
        }
        if db.pilot_head(b.doc)? != Some((b.epoch, b.acl, revision)) {
            return Err(Error::Recovery);
        }
        let saved = db.load(b.doc, revision, now)?;
        if saved.epoch != b.epoch || saved.acl != b.acl {
            return Err(Error::Recovery);
        }
        let mut session = Self::attach(b, access, revision);
        session.projection = Some(saved.projection);
        Ok(session)
    }
    pub fn projection(&self) -> Option<&[u8]> {
        if !matches!(self.access, Access::Editable | Access::ReadOnly) {
            return None;
        }
        self.dirty
            .as_ref()
            .map(|b| b.projection.as_slice())
            .or(self.projection.as_deref())
    }
    /// Called before unsubscribing or disabling a host rollout. A dirty
    /// transaction remains flushable to its original account's sealed store.
    pub fn suspend(&mut self) {
        self.access = Access::Locked;
        self.projection = None;
    }
    pub fn current_preview(&self, preview: &Preview) -> bool {
        self.access == Access::Editable
            && self.binding == preview.head.binding
            && self.revision == preview.revision
            && self.sequence == preview.sequence
            && self.dirty.is_none()
            && self.submitted != Some(preview.head)
    }
    pub fn binding(&self) -> Binding {
        self.binding
    }
    pub fn access(&self) -> Access {
        self.access
    }
    pub fn can_close(&self) -> bool {
        self.dirty.is_none()
    }
    /// Gate the host transaction before it changes the native projection.
    pub fn can_edit(&self) -> bool {
        self.access == Access::Editable
            && self.binding.region == self.binding.scope.1
            && self.dirty.is_none()
    }
    pub fn capture(&mut self, edit: CommittedEdit) -> Result<(), Error> {
        let b = self.binding;
        if self.dirty.is_some() {
            return Err(Error::Busy);
        }
        if !self.can_edit()
            || edit.op.0.is_nil()
            || edit.manifest.is_empty()
            || edit.delta.is_empty()
            || edit.projection.is_empty()
        {
            tracing::info!(name:"preservation.block",engine=b.host.name(),outcome="rejected");
            return Err(Error::Locked);
        }
        self.dirty = Some(Arc::new(Batch {
            doc: b.doc,
            epoch: b.epoch,
            acl: b.acl,
            version: self.revision,
            op: edit.op,
            delta: edit.delta,
            projection: edit.projection,
            manifest: edit.manifest,
        }));
        Ok(())
    }
    /// Blocking close/retry path. Call on the store lane after draining queued work.
    pub fn flush(&mut self, db: &mut Mirror, now: i64) -> Result<(), Error> {
        if self.in_flight {
            return Err(Error::Busy);
        }
        let Some(batch) = &self.dirty else {
            return Ok(());
        };
        let result = persist(self.binding, db, batch, now);
        self.finish(Completion {
            binding: self.binding,
            op: batch.op,
            result,
        })
    }
    /// Keep the dirty batch until a matching completion reaches the UI thread.
    pub fn enqueue(
        &mut self,
        runtime: &CloudRuntime,
        lane: StoreLane,
        done: impl FnOnce(Completion) + Send + 'static,
    ) -> Result<(), Error> {
        if self.in_flight {
            return Err(Error::Busy);
        }
        let batch = self.dirty.clone().ok_or(Error::Stale)?;
        let binding = self.binding;
        let op = batch.op;
        runtime
            .try_submit(async move {
                let result = lane
                    .run(move |db| persist(binding, db, &batch, crate::runtime::now()?))
                    .await;
                done(Completion {
                    binding,
                    op,
                    result,
                });
            })
            .map_err(|_| Error::Busy)?;
        self.in_flight = true;
        Ok(())
    }
    pub fn finish(&mut self, c: Completion) -> Result<(), Error> {
        if self.binding != c.binding || self.dirty.as_ref().map(|b| b.op) != Some(c.op) {
            return Err(Error::Stale);
        }
        self.in_flight = false;
        self.revision = c.result?;
        let batch = self.dirty.take().ok_or(Error::Stale)?;
        self.projection = Some(match Arc::try_unwrap(batch) {
            Ok(b) => b.projection,
            Err(b) => b.projection.clone(),
        });
        Ok(())
    }
    /// Full snapshots only, after durable ingest. Never call the local capture hook.
    pub fn apply_remote(&mut self, b: Binding, sequence: u64, projection: Vec<u8>) -> bool {
        let start = Instant::now();
        if b != self.binding
            || sequence <= self.sequence
            || self.dirty.is_some()
            || !matches!(self.access, Access::Editable | Access::ReadOnly)
        {
            return false;
        }
        self.sequence = sequence;
        self.projection = Some(projection);
        tracing::info!(name:"projection.apply",engine=b.host.name(),generation=sequence,operation_count=1u64,outcome="ok",duration_ms=start.elapsed().as_millis() as u64);
        true
    }
    fn authorize(&self, db: &Mirror, now: i64, p: SignPermit) -> Result<(), Error> {
        let b = self.binding;
        b.check(db)?;
        if self.access != Access::Editable
            || self.dirty.is_some()
            || !p.online
            || !p.authorized
            || !p.modification_allowed
            || p.head.binding != b
            || p.head.version.0.is_nil()
            || p.head.generation == 0
            || (p.assurance == Assurance::DomesticNafath && b.region != HomeRegion::MeKsa)
            || db.state(b.doc, now)? != SyncState::Synced
            || match db.pilot_head(b.doc)? {
                Some(head) => head != (b.epoch, b.acl, self.revision),
                None => self.revision != 0,
            }
        {
            return Err(Error::Locked);
        }
        Ok(())
    }
    /// Only an explicit request from the workbook review flow may start export.
    pub fn workbook_export(
        &self,
        db: &Mirror,
        now: i64,
        p: SignPermit,
        folder: ItemId,
        op: OperationId,
    ) -> Result<crate::export::ShareRequest, Error> {
        self.authorize(db, now, p)?;
        let b = self.binding;
        if b.host != Host::Jadawel {
            return Err(Error::Locked);
        }
        crate::export::share_request(
            b.scope.2,
            b.item,
            p.head.version,
            op,
            SharePdf {
                destination: Destination::Sign,
                folder,
                reviewed_version: p.head.version,
            },
        )
        .map_err(|_| Error::Conflict)
    }
    /// Input is the immutable regional export or the untouched PDF revision.
    pub fn freeze(
        &self,
        db: &Mirror,
        now: i64,
        p: SignPermit,
        pdf: Vec<u8>,
    ) -> Result<Preview, Error> {
        let start = Instant::now();
        self.authorize(db, now, p)?;
        if !pdf.starts_with(b"%PDF-")
            || ReviewedHead::new(self.binding, p.head.version, p.head.generation, &pdf) != p.head
        {
            return Err(Error::Conflict);
        }
        tracing::info!(name:"version.freeze",engine=self.binding.host.name(),generation=p.head.generation,outcome="ok",duration_ms=start.elapsed().as_millis() as u64);
        Ok(Preview {
            head: p.head,
            assurance: p.assurance,
            pdf: pdf.into(),
            revision: self.revision,
            sequence: self.sequence,
        })
    }
    /// Re-fetch the authoritative permit at confirmation. The regional service
    /// must compare-and-create on this head and deduplicate the key across restarts.
    pub fn confirm(
        &mut self,
        db: &Mirror,
        now: i64,
        p: SignPermit,
        preview: &Preview,
    ) -> Result<Draft, Error> {
        self.authorize(db, now, p)?;
        if preview.head != p.head
            || preview.assurance != p.assurance
            || preview.revision != self.revision
            || preview.sequence != self.sequence
            || self.submitted == Some(p.head)
        {
            return Err(Error::Stale);
        }
        let b = self.binding;
        let key = Sha256::new()
            .chain_update(b"pilot-draft-v1")
            .chain_update(b.scope.0)
            .chain_update(b.doc.0.as_bytes())
            .chain_update(b.epoch.to_be_bytes())
            .chain_update(b.item.0.as_bytes())
            .chain_update(p.head.version.0.as_bytes())
            .chain_update(p.head.digest)
            .finalize()
            .into();
        self.submitted = Some(p.head);
        tracing::info!(name:"sign.handoff",engine=b.host.name(),generation=p.head.generation,outcome="ok");
        Ok(Draft {
            version: p.head.version,
            region: b.region,
            assurance: p.assurance,
            idempotency_key: key,
            pdf: preview.pdf.clone(),
            digest: p.head.digest,
            doc: b.doc,
        })
    }
}
