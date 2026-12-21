//! Bilingual Templates Gallery service (S06-03 / معرض القوالب).
//!
//! * `GET W/templates?locale=&category=&app=` and `GET W/templates/{id}/editions/{n}` return
//!   localized title, description, app, edition and gated sanitized preview ONLY for
//!   published (`retired_at IS NULL`) editions whose live, non-vault source item is readable
//!   by the caller through the S06-02 [`AclAuthority`].
//! * `POST I/templates` publishes a sanitized, pinned edition as Owner (`Idempotency-Key`
//!   bound in `share_receipts`).
//! * `DELETE W/templates/{id}/editions/{n}` retires an edition irreversibly.
//! * `POST W/templates/{id}/editions/{n}/instantiate {folder, name}` clones the sanitized
//!   content to fresh document and CRDT identities, drops source ACLs, discussions, external
//!   references, signatures and revision history, inherits only destination rights, enforces
//!   destination Editor and quota atomically, and records an idempotency receipt.
//!
//! A copy is made in two steps, because its original is a new file: it goes through the same
//! upload quarantine as a file a person uploads, and nothing here can skip that. The first
//! step creates the document and reserves its quota, the second commits its version once the
//! scanner published the original. The four curated bilingual examples
//! ([`CURATED_TEMPLATES`]) take the same two steps before they are published.

use crate::clock::Clock;
use crate::drive::acl::{
    decide, AclAuthority, Actor, Authority, Authorizer, ReceiptRow, ShareAuditEvent, Unwire, Wire,
};
use crate::drive::blobs::{ByteStream, DriveBlobService, StagedBlob, UploadLease, VersionParts};
use crate::drive::indexer::{BlockVisibility, ProjectionDocument};
use crate::drive::quota::{DriveQuotaService, ReserveUpload};
pub use crate::drive::template_sanitize::{
    is_supported_template_kind, sanitize_template_blob, sanitize_template_bytes,
};
pub use crate::drive::template_seed::{CuratedTemplateSeed, CURATED_TEMPLATES};
use crate::drive::{DriveDbRole, DriveError, NewDriveItem, ScopedTx};
use core::fmt;
use maktab_crypto::blob::WorkspaceBlobKeys;
use maktab_crypto::constant_time_eq;
use maktab_protocol::auth::UnixTime;
use maktab_protocol::drive::{
    AccessBoundary, BlobPurpose, BlobState, Deadline, DriveErrorCode, DriveScope, ItemId, ItemKind,
    Revision, UploadState, VersionId, VersionKind, MAX_TREE_DEPTH,
};
use maktab_protocol::search::{
    escape_and_isolate_snippet, InstantiateTemplateRequest, InstantiateTemplateResponse,
    ListTemplatesQuery, ListTemplatesResponse, PublishTemplateRequest, SearchElapsedBucket,
    TemplateCategory, TemplateCloneOutcome, TemplateEditionRef, TemplateEditionSummary, TemplateId,
    TemplateLocale, TemplatePreviewResponse, MAX_SNIPPET_CHARS,
};
use maktab_protocol::sharing::{ShareAction, ShareRole};
use maktab_protocol::{ActorId, OperationId};
use std::sync::Arc;
use uuid::Uuid;

/// Row representation of `templates`.
#[derive(Clone, Eq, PartialEq)]
pub struct TemplateRow {
    pub template_id: TemplateId,
    pub edition: i32,
    pub item_id: ItemId,
    pub version_id: VersionId,
    pub category: TemplateCategory,
    pub title_ar: String,
    pub title_en: String,
    pub description_ar: String,
    pub description_en: String,
    pub published_at: UnixTime,
    pub retired_at: Option<UnixTime>,
    pub publisher_id: ActorId,
}

impl fmt::Debug for TemplateRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TemplateRow")
            .field("template_id", &self.template_id)
            .field("edition", &self.edition)
            .field("item_id", &self.item_id)
            .field("version_id", &self.version_id)
            .field("category", &self.category)
            .field("retired", &self.retired_at.is_some())
            .finish_non_exhaustive()
    }
}

impl TemplateRow {
    pub fn to_summary(&self, app: ItemKind, locale: TemplateLocale) -> TemplateEditionSummary {
        let (title, description) = match locale {
            TemplateLocale::Ar => (self.title_ar.clone(), self.description_ar.clone()),
            TemplateLocale::En => (self.title_en.clone(), self.description_en.clone()),
        };
        TemplateEditionSummary {
            template_id: self.template_id,
            edition: self.edition,
            app,
            category: self.category,
            title,
            description,
            title_ar: self.title_ar.clone(),
            title_en: self.title_en.clone(),
            description_ar: self.description_ar.clone(),
            description_en: self.description_en.clone(),
            published_at: self.published_at,
        }
    }

    pub fn edition_ref(&self) -> TemplateEditionRef {
        TemplateEditionRef {
            template_id: self.template_id,
            edition: self.edition,
            item_id: self.item_id,
            version_id: self.version_id,
        }
    }
}

/// Transactional database operations backing the Templates Gallery.
pub trait TemplateTxBackend {
    /// List published (`retired_at IS NULL`) template rows joined with their source item kind.
    fn template_list_published(
        &mut self,
        scope: DriveScope,
        category: Option<TemplateCategory>,
        app: Option<ItemKind>,
    ) -> Result<Vec<(TemplateRow, ItemKind)>, DriveError>;

    /// Fetch one template edition joined with its source item kind.
    fn template_get(
        &mut self,
        scope: DriveScope,
        template_id: TemplateId,
        edition: i32,
    ) -> Result<Option<(TemplateRow, ItemKind)>, DriveError>;

    /// Compute the next monotonic edition number (`COALESCE(MAX(edition), 0) + 1`).
    fn template_next_edition(
        &mut self,
        scope: DriveScope,
        template_id: TemplateId,
    ) -> Result<i32, DriveError>;

    /// Insert a newly published immutable template edition row.
    fn template_insert(&mut self, scope: DriveScope, row: &TemplateRow) -> Result<(), DriveError>;

    /// Mark an active template edition retired (`retired_at = $now`). Returns `false` if absent
    /// or already retired.
    fn template_retire(
        &mut self,
        scope: DriveScope,
        template_id: TemplateId,
        edition: i32,
        retired_at: UnixTime,
    ) -> Result<bool, DriveError>;
}

/// Command to instantiate a template edition (`POST W/templates/{id}/editions/{n}/instantiate`).
#[derive(Clone)]
pub struct CloneEdition {
    pub actor: Actor,
    pub op_id: OperationId,
    pub template_id: TemplateId,
    pub edition: i32,
    pub request: InstantiateTemplateRequest,
}

impl fmt::Debug for CloneEdition {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CloneEdition")
            .field("actor", &self.actor.actor_id)
            .field("op_id", &self.op_id)
            .field("template_id", &self.template_id)
            .field("edition", &self.edition)
            .field("folder", &self.request.folder)
            .finish()
    }
}

/// Where a template document stands.
#[derive(Clone, Debug)]
pub enum TemplateStep<T> {
    /// Nothing is left to do.
    Done(T),
    /// The document waits for its original to pass upload quarantine.
    Intake(Box<TemplateIntake>),
}

/// The original of a template document, on its way into upload quarantine.
#[derive(Clone)]
pub struct TemplateIntake {
    pub app: ItemKind,
    /// The open Drive upload that holds the quota of the document.
    pub lease: UploadLease,
    pub original: Vec<u8>,
    pub key_digest: [u8; 32],
    pub request_digest: [u8; 32],
}

impl fmt::Debug for TemplateIntake {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TemplateIntake")
            .field("app", &self.app)
            .field("item_id", &self.lease.item_id)
            .field("bytes", &self.original.len())
            .finish_non_exhaustive()
    }
}

/// S06-03 Templates Gallery contract. Between the two steps the original of the new
/// document passes upload quarantine.
pub trait Gallery {
    fn begin(
        &self,
        tx: &mut ScopedTx<'_>,
        request: &CloneEdition,
    ) -> Result<TemplateStep<InstantiateTemplateResponse>, DriveError>;

    fn finish(
        &self,
        tx: &mut ScopedTx<'_>,
        request: &CloneEdition,
    ) -> Result<InstantiateTemplateResponse, DriveError>;
}

/// Extract a bounded, escaped, bidi-isolated preview excerpt from sanitized projection bytes.
///
/// Strictly parses as [`ProjectionDocument`]; never falls back to `from_utf8_lossy` on raw bytes.
fn build_preview_excerpt(sanitized_projection: &[u8]) -> Result<String, DriveError> {
    let doc = ProjectionDocument::from_json_bytes(sanitized_projection)
        .map_err(|_| DriveError::new(DriveErrorCode::InvalidInput))?;
    let raw_text = doc
        .blocks
        .into_iter()
        .filter(|b| b.visibility == BlockVisibility::Visible)
        .map(|b| b.text)
        .collect::<Vec<_>>()
        .join(" — ");
    let bounded: String = raw_text.chars().take(MAX_SNIPPET_CHARS).collect();
    let (escaped, _) = escape_and_isolate_snippet(&bounded, &[]);
    Ok(escaped)
}

/// Bilingual Templates Gallery service wired to S06-02 [`AclAuthority`] and S06-01
/// [`DriveBlobService`].
pub struct TemplateService {
    authority: Arc<AclAuthority>,
    blobs: Arc<DriveBlobService>,
    quota: Arc<DriveQuotaService>,
    clock: Arc<dyn Clock>,
    keys: WorkspaceBlobKeys,
}

impl TemplateService {
    pub fn new(
        authority: Arc<AclAuthority>,
        blobs: Arc<DriveBlobService>,
        quota: Arc<DriveQuotaService>,
        clock: Arc<dyn Clock>,
        keys: WorkspaceBlobKeys,
    ) -> Self {
        Self {
            authority,
            blobs,
            quota,
            clock,
            keys,
        }
    }

    /// `GET W/templates?locale=&category=&app=` — return published templates whose live,
    /// non-vault source items are currently readable by `actor` through [`AclAuthority`].
    pub fn list(
        &self,
        tx: &mut ScopedTx<'_>,
        actor: &Actor,
        query: ListTemplatesQuery,
    ) -> Result<ListTemplatesResponse, DriveError> {
        if tx.role() != DriveDbRole::App || !actor.tenant_bound {
            return Err(DriveError::new(DriveErrorCode::Forbidden));
        }
        if matches!(query.app, Some(ItemKind::Folder)) {
            return Err(DriveError::new(DriveErrorCode::InvalidInput));
        }
        let scope = tx.scope();
        let _ = self
            .authority
            .principal_in(tx.backend(), scope, actor.actor_id)?;

        let rows = tx
            .backend()
            .template_list_published(scope, query.category, query.app)?;
        let mut visible = Vec::new();
        for (row, app) in rows {
            if row.retired_at.is_some() {
                continue;
            }
            if !self.can_read_template_source(tx, actor, row.item_id)? {
                continue;
            }
            visible.push(row.to_summary(app, query.locale));
        }
        Ok(ListTemplatesResponse { templates: visible })
    }

    /// `GET W/templates/{id}/editions/{n}` — return localized metadata and gated sanitized
    /// preview for an active edition whose live, non-vault source is readable by `actor`.
    pub fn get_edition(
        &self,
        tx: &mut ScopedTx<'_>,
        actor: &Actor,
        template_id: TemplateId,
        edition: i32,
        locale: TemplateLocale,
    ) -> Result<TemplatePreviewResponse, DriveError> {
        if tx.role() != DriveDbRole::App || !actor.tenant_bound {
            return Err(DriveError::new(DriveErrorCode::Forbidden));
        }
        if edition <= 0 {
            return Err(DriveError::new(DriveErrorCode::InvalidInput));
        }
        let scope = tx.scope();
        let Some((row, app)) = tx.backend().template_get(scope, template_id, edition)? else {
            return Err(DriveError::new(DriveErrorCode::NotFound));
        };
        if row.retired_at.is_some() {
            return Err(DriveError::new(DriveErrorCode::NotFound));
        }
        if !self.can_read_template_source(tx, actor, row.item_id)? {
            return Err(DriveError::new(DriveErrorCode::NotFound));
        }
        // Read the pinned edition's projection blob (never the live head if it moved on!)
        // and sanitize before producing the gated preview excerpt.
        let projection = self.blobs.read_version_blob(
            tx,
            actor.actor_id,
            row.item_id,
            row.version_id,
            BlobPurpose::Projection,
        )?;
        let sanitized = sanitize_template_blob(
            app,
            BlobPurpose::Projection,
            projection.expose(),
            None,
            None,
        )?;
        let preview_excerpt = build_preview_excerpt(&sanitized)?;
        Ok(TemplatePreviewResponse {
            summary: row.to_summary(app, locale),
            preview_excerpt,
            pinned_version_id: row.version_id,
        })
    }

    /// `POST I/templates` — publish a sanitized, pinned edition as Owner (idempotent via `op_id`).
    pub fn publish(
        &self,
        tx: &mut ScopedTx<'_>,
        actor: &Actor,
        op_id: OperationId,
        item_id: ItemId,
        request: &PublishTemplateRequest,
        locale: TemplateLocale,
    ) -> Result<TemplateEditionSummary, DriveError> {
        if tx.role() != DriveDbRole::App || !actor.tenant_bound {
            return Err(DriveError::new(DriveErrorCode::Forbidden));
        }
        request.validate().map_err(DriveError::new)?;
        let scope = tx.scope();
        let now = self.clock.now();

        // 1. Lock workspace first, then source item.
        let _ws = tx.backend().lock_workspace(scope)?;
        let locked = tx.backend().lock_items_sorted(scope, &[item_id])?;
        let Some(item) = locked.into_iter().next() else {
            return Err(DriveError::new(DriveErrorCode::NotFound));
        };
        if !tx.backend().is_item_live(scope, item.item_id)? {
            return Err(DriveError::new(DriveErrorCode::NotFound));
        }

        // 2. Require Owner via the single S06-02 AclAuthority (hidden -> 404, visible non-owner -> 403).
        let eff = self.authority.resolve(tx, actor, item.item_id)?;
        let auth = Authority::Account {
            item_id: item.item_id,
            effective: eff,
        };
        decide(&auth, ShareAction::ManageAccess, self.authority.policy())?;
        if eff.role != ShareRole::Owner {
            return Err(DriveError::new(DriveErrorCode::Forbidden));
        }

        // 3. Private Vault, folders and formats without an allowlist sanitizer are refused.
        if item.vault {
            return Err(DriveError::new(DriveErrorCode::VaultBoundaryViolation));
        }
        if !is_supported_template_kind(item.kind) {
            return Err(DriveError::new(DriveErrorCode::InvalidInput));
        }

        // 4. Resolve and pin the immutable source version, and verify every blob can be
        //    rebuilt strictly through the per-engine allowlist sanitizer.
        let pinned_version_id = request
            .version_id
            .or(item.head_id)
            .ok_or_else(|| DriveError::new(DriveErrorCode::InvalidInput))?;
        let Some(_ver) = tx
            .backend()
            .get_version(scope, item.item_id, pinned_version_id)?
        else {
            return Err(DriveError::new(DriveErrorCode::NotFound));
        };
        for purpose in [
            BlobPurpose::Original,
            BlobPurpose::Snapshot,
            BlobPurpose::Manifest,
            BlobPurpose::Projection,
        ] {
            let raw = self.blobs.read_version_blob(
                tx,
                actor.actor_id,
                item.item_id,
                pinned_version_id,
                purpose,
            )?;
            let _ = sanitize_template_blob(item.kind, purpose, raw.expose(), None, None)?;
        }

        // 5. Idempotency check (after fresh Owner authorization).
        let req_mac = publish_request_mac(&self.keys, item.item_id, pinned_version_id, request);
        if let Some(existing) = tx.backend().receipt_get(scope, op_id)? {
            if existing.actor_id != actor.actor_id
                || existing.operation != "template.publish"
                || existing.target != item.item_id.0
                || !constant_time_eq(existing.request_mac.as_bytes(), req_mac.as_bytes())
            {
                return Err(DriveError::new(DriveErrorCode::IdempotencyConflict));
            }
            let mut wire = Unwire::new(&existing.result);
            let tid = TemplateId(wire.uuid()?);
            let edition = i32::try_from(wire.i64()?)
                .map_err(|_| DriveError::new(DriveErrorCode::Unavailable))?;
            wire.finish()?;
            let Some((row, app)) = tx.backend().template_get(scope, tid, edition)? else {
                return Err(DriveError::new(DriveErrorCode::NotFound));
            };
            return Ok(row.to_summary(app, locale));
        }

        let edition = tx
            .backend()
            .template_next_edition(scope, request.template_id)?;
        let row = TemplateRow {
            template_id: request.template_id,
            edition,
            item_id: item.item_id,
            version_id: pinned_version_id,
            category: request.category,
            title_ar: request.title_ar.trim().to_owned(),
            title_en: request.title_en.trim().to_owned(),
            description_ar: request.description_ar.trim().to_owned(),
            description_en: request.description_en.trim().to_owned(),
            published_at: now,
            retired_at: None,
            publisher_id: actor.actor_id,
        };
        tx.backend().template_insert(scope, &row)?;

        let result_bytes = Wire::new()
            .uuid(row.template_id.0)
            .i64(i64::from(row.edition))
            .done();
        tx.backend().receipt_insert(
            scope,
            &ReceiptRow {
                op_id,
                actor_id: actor.actor_id,
                operation: String::from("template.publish"),
                target: item.item_id.0,
                request_mac: req_mac,
                result: result_bytes,
            },
            now,
        )?;
        tx.backend().audit_chain_append(
            scope,
            ShareAuditEvent::TemplatePublish.as_str(),
            Some(actor.actor_id),
            Some(item.item_id),
            now,
        )?;

        Ok(row.to_summary(item.kind, locale))
    }

    /// `DELETE W/templates/{id}/editions/{n}` — irreversibly retire a template edition as Owner.
    pub fn retire(
        &self,
        tx: &mut ScopedTx<'_>,
        actor: &Actor,
        op_id: OperationId,
        template_id: TemplateId,
        edition: i32,
    ) -> Result<(), DriveError> {
        if tx.role() != DriveDbRole::App || !actor.tenant_bound {
            return Err(DriveError::new(DriveErrorCode::Forbidden));
        }
        if edition <= 0 {
            return Err(DriveError::new(DriveErrorCode::InvalidInput));
        }
        let scope = tx.scope();
        let now = self.clock.now();
        let _ws = tx.backend().lock_workspace(scope)?;

        let Some((row, _app)) = tx.backend().template_get(scope, template_id, edition)? else {
            return Err(DriveError::new(DriveErrorCode::NotFound));
        };
        let locked = tx.backend().lock_items_sorted(scope, &[row.item_id])?;
        let Some(item) = locked.into_iter().next() else {
            return Err(DriveError::new(DriveErrorCode::NotFound));
        };

        let eff = self.authority.resolve(tx, actor, item.item_id)?;
        let auth = Authority::Account {
            item_id: item.item_id,
            effective: eff,
        };
        decide(&auth, ShareAction::ManageAccess, self.authority.policy())?;

        let req_mac = self.keys.compute_request_mac(
            "drive.template.retire.v1",
            &[template_id.0.as_bytes(), &edition.to_be_bytes()],
        );
        if let Some(existing) = tx.backend().receipt_get(scope, op_id)? {
            if existing.actor_id != actor.actor_id
                || existing.operation != "template.retire"
                || existing.target != template_id.0
                || !constant_time_eq(existing.request_mac.as_bytes(), req_mac.as_bytes())
            {
                return Err(DriveError::new(DriveErrorCode::IdempotencyConflict));
            }
            return Ok(());
        }

        let retired = tx
            .backend()
            .template_retire(scope, template_id, edition, now)?;
        if !retired {
            return Err(DriveError::new(DriveErrorCode::NotFound));
        }

        tx.backend().receipt_insert(
            scope,
            &ReceiptRow {
                op_id,
                actor_id: actor.actor_id,
                operation: String::from("template.retire"),
                target: template_id.0,
                request_mac: req_mac,
                result: Vec::new(),
            },
            now,
        )?;
        tx.backend().audit_chain_append(
            scope,
            ShareAuditEvent::TemplateRetire.as_str(),
            Some(actor.actor_id),
            Some(row.item_id),
            now,
        )?;
        Ok(())
    }

    /// First step of `POST W/templates/{id}/editions/{n}/instantiate {folder, name}`.
    ///
    /// Checks every right, creates the new document without a version, and reserves its
    /// quota in the same transaction. The cleaned original it returns still has to pass
    /// upload quarantine: a template copy is new bytes, and no bytes become a Standard
    /// original without a scan. [`TemplateService::finish_clone`] then commits the version.
    ///
    /// Repeating the request with the same `Idempotency-Key` goes on where it stopped: the
    /// new document, its version and its contents follow from the key and the request.
    pub fn begin_clone(
        &self,
        tx: &mut ScopedTx<'_>,
        cmd: &CloneEdition,
    ) -> Result<TemplateStep<InstantiateTemplateResponse>, DriveError> {
        self.traced(tx, cmd, |tx| {
            let source = match self.check_clone(tx, cmd)? {
                Checked::Done(response) => {
                    return Ok((TemplateStep::Done(response), TemplateCloneOutcome::Replayed))
                }
                Checked::Copy(source) => source,
            };
            let parts = self.copied_parts(tx, cmd, &source)?;
            let intake = self.open_document(
                tx,
                &source.document,
                source.app,
                cmd.request.folder,
                cmd.request.name.trim(),
                parts,
            )?;
            Ok((
                TemplateStep::Intake(Box::new(intake)),
                TemplateCloneOutcome::Pending,
            ))
        })
    }

    /// Last step of an instantiation: the original left quarantine, so commit the first
    /// immutable [`VersionKind::Template`] version, the receipt and the audit record.
    ///
    /// Every right is checked again. The database refuses the version unless the original
    /// is the published one of this very document and version.
    pub fn finish_clone(
        &self,
        tx: &mut ScopedTx<'_>,
        cmd: &CloneEdition,
    ) -> Result<InstantiateTemplateResponse, DriveError> {
        self.traced(tx, cmd, |tx| {
            let source = match self.check_clone(tx, cmd)? {
                Checked::Done(response) => return Ok((response, TemplateCloneOutcome::Replayed)),
                Checked::Copy(source) => source,
            };
            let parts = self.copied_parts(tx, cmd, &source)?;
            let revision =
                self.commit_document(tx, &source.document, VersionKind::Template, parts)?;
            let response = InstantiateTemplateResponse {
                item_id: source.document.item_id,
                version_id: source.document.version_id,
                revision,
            };
            let scope = tx.scope();
            let now = self.clock.now();
            tx.backend().receipt_insert(
                scope,
                &ReceiptRow {
                    op_id: cmd.op_id,
                    actor_id: cmd.actor.actor_id,
                    operation: String::from("template.clone"),
                    target: cmd.template_id.0,
                    request_mac: clone_request_mac(
                        &self.keys,
                        cmd.template_id,
                        cmd.edition,
                        &cmd.request,
                    ),
                    result: Wire::new()
                        .uuid(response.item_id.0)
                        .uuid(response.version_id.0)
                        .i64(response.revision.0)
                        .done(),
                },
                now,
            )?;
            tx.backend().audit_chain_append(
                scope,
                ShareAuditEvent::TemplateClone.as_str(),
                Some(cmd.actor.actor_id),
                Some(response.item_id),
                now,
            )?;
            Ok((response, TemplateCloneOutcome::Cloned))
        })
    }

    /// Give up on an instantiation that cannot finish: move the document it created, which
    /// never got a version, to Trash. Anything else is left alone.
    pub fn abandon_clone(
        &self,
        tx: &mut ScopedTx<'_>,
        cmd: &CloneEdition,
    ) -> Result<(), DriveError> {
        self.abandon(tx, &self.cloned_document(cmd))
    }

    /// Report a copy that quarantine turned down.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub(crate) fn report_rejected(&self) {
        self.emit_clone(self.clock.now(), TemplateCloneOutcome::Rejected);
    }

    /// First step of seeding one curated template into `folder`. [`TemplateStep::Done`]
    /// holds the published edition once the document exists.
    ///
    /// Everything about the new document follows from the folder, the owner and the seed,
    /// so seeding a folder twice changes nothing, and an interrupted seeding goes on.
    pub fn begin_curated(
        &self,
        tx: &mut ScopedTx<'_>,
        owner: &Actor,
        folder: ItemId,
        seed: &CuratedTemplateSeed,
        locale: TemplateLocale,
    ) -> Result<TemplateStep<TemplateEditionSummary>, DriveError> {
        let scope = tx.scope();
        self.check_destination(tx, owner, folder)?;
        let document = self.current_curated(tx, owner, folder, seed)?;
        if let Some(item) = tx.backend().get_item(scope, document.item_id)? {
            if item.head_id.is_some() {
                let edition = self.publish_curated(tx, owner, &document, seed, locale)?;
                return Ok(TemplateStep::Done(edition));
            }
        }
        let parts = seed.parts(document.item_id, document.crdt_id)?;
        let name = seed.source_file_name;
        let intake = self.open_document(tx, &document, seed.app, folder, name, parts)?;
        Ok(TemplateStep::Intake(Box::new(intake)))
    }

    /// Last step of seeding: commit the document whose original left quarantine, and
    /// publish it through [`TemplateService::publish`] like any other template.
    pub fn finish_curated(
        &self,
        tx: &mut ScopedTx<'_>,
        owner: &Actor,
        folder: ItemId,
        seed: &CuratedTemplateSeed,
        locale: TemplateLocale,
    ) -> Result<TemplateEditionSummary, DriveError> {
        self.check_destination(tx, owner, folder)?;
        let document = self.current_curated(tx, owner, folder, seed)?;
        let parts = seed.parts(document.item_id, document.crdt_id)?;
        self.commit_document(tx, &document, VersionKind::Named, parts)?;
        self.publish_curated(tx, owner, &document, seed, locale)
    }

    fn publish_curated(
        &self,
        tx: &mut ScopedTx<'_>,
        owner: &Actor,
        document: &NewDocument,
        seed: &CuratedTemplateSeed,
        locale: TemplateLocale,
    ) -> Result<TemplateEditionSummary, DriveError> {
        self.publish(
            tx,
            owner,
            OperationId(self.derived(&document.seed, "publish")),
            document.item_id,
            &PublishTemplateRequest {
                template_id: TemplateId(self.derived(&document.seed, "template")),
                version_id: Some(document.version_id),
                category: seed.category,
                title_ar: String::from(seed.title_ar),
                title_en: String::from(seed.title_en),
                description_ar: String::from(seed.description_ar),
                description_en: String::from(seed.description_en),
            },
            locale,
        )
    }

    /// Run one step of an instantiation inside its span, and report how it went.
    fn traced<T>(
        &self,
        tx: &mut ScopedTx<'_>,
        cmd: &CloneEdition,
        step: impl FnOnce(&mut ScopedTx<'_>) -> Result<(T, TemplateCloneOutcome), CloneFailure>,
    ) -> Result<T, DriveError> {
        let started = self.clock.now();
        let scope = tx.scope();
        let _span = tracing::info_span!(
            "template.clone",
            tenant_id = scope.tenant_id.0.as_u128(),
            workspace_id = scope.workspace_id.0.as_u128(),
            doc_id = cmd.request.folder.0.as_u128(),
            region = scope.region.as_str(),
            op_id = cmd.op_id.0.as_u128(),
        )
        .entered();
        match step(tx) {
            Ok((value, outcome)) => {
                self.emit_clone(started, outcome);
                Ok(value)
            }
            Err(failure) => {
                self.emit_clone(started, failure.outcome);
                Err(failure.error)
            }
        }
    }

    /// Lock and authorize both ends of an instantiation. A finished one is answered from
    /// its receipt, but only after the destination was authorized again.
    fn check_clone(
        &self,
        tx: &mut ScopedTx<'_>,
        cmd: &CloneEdition,
    ) -> Result<Checked, CloneFailure> {
        if tx.role() != DriveDbRole::App || !cmd.actor.tenant_bound {
            return Err(DriveError::new(DriveErrorCode::Forbidden).into());
        }
        if cmd.edition <= 0 || cmd.request.validate().is_err() {
            return Err(DriveError::new(DriveErrorCode::InvalidInput).into());
        }
        let scope = tx.scope();
        let denied = || CloneFailure::from(DriveError::new(DriveErrorCode::NotFound));
        let retired = || CloneFailure {
            error: DriveError::new(DriveErrorCode::NotFound),
            outcome: TemplateCloneOutcome::Retired,
        };

        // 1. Workspace first, then the destination and the source in one sorted lock.
        let _ws = tx.backend().lock_workspace(scope)?;
        let template = tx
            .backend()
            .template_get(scope, cmd.template_id, cmd.edition)?;
        let mut to_lock = vec![cmd.request.folder];
        if let Some((row, _)) = &template {
            if row.item_id != cmd.request.folder {
                to_lock.push(row.item_id);
            }
        }
        let locked = tx.backend().lock_items_sorted(scope, &to_lock)?;

        // 2. The destination: a live Standard folder the actor may edit.
        self.check_destination(tx, &cmd.actor, cmd.request.folder)?;

        // 3. A finished instantiation.
        if let Some(existing) = tx.backend().receipt_get(scope, cmd.op_id)? {
            let req_mac = clone_request_mac(&self.keys, cmd.template_id, cmd.edition, &cmd.request);
            if existing.actor_id != cmd.actor.actor_id
                || existing.operation != "template.clone"
                || existing.target != cmd.template_id.0
                || !constant_time_eq(existing.request_mac.as_bytes(), req_mac.as_bytes())
            {
                return Err(DriveError::new(DriveErrorCode::IdempotencyConflict).into());
            }
            let mut wire = Unwire::new(&existing.result);
            let response = InstantiateTemplateResponse {
                item_id: ItemId(wire.uuid()?),
                version_id: VersionId(wire.uuid()?),
                revision: Revision(wire.i64()?),
            };
            wire.finish()?;
            return Ok(Checked::Done(response));
        }

        // 4. The edition is offered, and its source is live, Standard and readable.
        let (row, app) = template.ok_or_else(retired)?;
        if row.retired_at.is_some() {
            return Err(retired());
        }
        let source = locked
            .into_iter()
            .find(|item| item.item_id == row.item_id)
            .ok_or_else(denied)?;
        if source.vault
            || source.kind.is_folder()
            || !tx.backend().is_item_live(scope, source.item_id)?
        {
            return Err(denied());
        }
        let effective = self
            .authority
            .resolve(tx, &cmd.actor, source.item_id)
            .map_err(DriveError::from)?;
        let source_rights = Authority::Account {
            item_id: source.item_id,
            effective,
        };
        decide(&source_rights, ShareAction::View, self.authority.policy())
            .map_err(DriveError::from)?;
        Ok(Checked::Copy(Source {
            item_id: row.item_id,
            version_id: row.version_id,
            app,
            document: self.cloned_document(cmd),
        }))
    }

    /// `folder` must be a live Standard folder that `actor` may edit, with room below it.
    fn check_destination(
        &self,
        tx: &mut ScopedTx<'_>,
        actor: &Actor,
        folder: ItemId,
    ) -> Result<(), DriveError> {
        if tx.role() != DriveDbRole::App || !actor.tenant_bound {
            return Err(DriveError::new(DriveErrorCode::Forbidden));
        }
        let scope = tx.scope();
        let _ws = tx.backend().lock_workspace(scope)?;
        let Some(row) = tx.backend().get_item(scope, folder)? else {
            return Err(DriveError::new(DriveErrorCode::NotFound));
        };
        if !tx.backend().is_item_live(scope, folder)? {
            return Err(DriveError::new(DriveErrorCode::NotFound));
        }
        let effective = self.authority.resolve(tx, actor, folder)?;
        let rights = Authority::Account {
            item_id: folder,
            effective,
        };
        decide(&rights, ShareAction::Edit, self.authority.policy())?;
        if !row.kind.is_folder() {
            return Err(DriveError::new(DriveErrorCode::InvalidInput));
        }
        if row.vault {
            return Err(DriveError::new(DriveErrorCode::VaultBoundaryViolation));
        }
        if tx.backend().item_depth(scope, folder)? >= MAX_TREE_DEPTH {
            return Err(DriveError::new(DriveErrorCode::MaxDepthExceeded));
        }
        Ok(())
    }

    /// The four cleaned parts of the pinned source version, under the copy's identities.
    fn copied_parts(
        &self,
        tx: &mut ScopedTx<'_>,
        cmd: &CloneEdition,
        source: &Source,
    ) -> Result<[Vec<u8>; 4], DriveError> {
        let mut parts: [Vec<u8>; 4] = Default::default();
        for (part, purpose) in parts.iter_mut().zip(VERSION_PARTS) {
            let raw = self.blobs.read_version_blob(
                tx,
                cmd.actor.actor_id,
                source.item_id,
                source.version_id,
                purpose,
            )?;
            *part = sanitize_template_blob(
                source.app,
                purpose,
                raw.expose(),
                Some(source.document.item_id),
                Some(source.document.crdt_id),
            )?;
        }
        Ok(parts)
    }

    fn cloned_document(&self, cmd: &CloneEdition) -> NewDocument {
        let request = clone_request_mac(&self.keys, cmd.template_id, cmd.edition, &cmd.request);
        self.new_document(cmd.actor.actor_id, Some(cmd.op_id), request.as_bytes())
    }

    fn curated_document(
        &self,
        owner: &Actor,
        folder: ItemId,
        seed: &CuratedTemplateSeed,
        attempt: u32,
    ) -> NewDocument {
        let mut what = folder.0.as_bytes().to_vec();
        what.extend_from_slice(&attempt.to_be_bytes());
        what.extend_from_slice(seed.category.as_str().as_bytes());
        self.new_document(owner.actor_id, None, &what)
    }

    /// The document that seeding works on now: the first one whose upload did not run out
    /// of time. What an earlier attempt left behind goes to Trash.
    fn current_curated(
        &self,
        tx: &mut ScopedTx<'_>,
        owner: &Actor,
        folder: ItemId,
        seed: &CuratedTemplateSeed,
    ) -> Result<NewDocument, DriveError> {
        let scope = tx.scope();
        let mut attempt = 0;
        loop {
            let document = self.curated_document(owner, folder, seed, attempt);
            let upload = tx.backend().get_upload_for_update(scope, document.op_id)?;
            let ran_out = upload.is_some_and(|upload| match upload.state {
                UploadState::Committed => false,
                UploadState::Open => self.clock.now() > upload.expires_at,
                _ => true,
            });
            if !ran_out {
                return Ok(document);
            }
            self.abandon(tx, &document)?;
            attempt += 1;
        }
    }

    fn new_document(&self, actor: ActorId, op_id: Option<OperationId>, what: &[u8]) -> NewDocument {
        let op = op_id.map(|op| op.0.into_bytes()).unwrap_or_default();
        let seed = *self
            .keys
            .compute_request_mac(
                "drive.template.document.v1",
                &[actor.0.as_bytes(), &op, what],
            )
            .as_bytes();
        NewDocument {
            actor,
            op_id: op_id.unwrap_or_else(|| OperationId(self.derived(&seed, "create"))),
            item_id: ItemId(self.derived(&seed, "item")),
            version_id: VersionId(self.derived(&seed, "version")),
            crdt_id: self.derived(&seed, "crdt"),
            seed,
        }
    }

    /// One identity of a new document. Nobody without the workspace key can guess it.
    fn derived(&self, seed: &[u8; 32], what: &str) -> Uuid {
        let mac = self
            .keys
            .compute_request_mac("drive.template.identity.v1", &[seed, what.as_bytes()]);
        let mut bytes = [0; 16];
        bytes.copy_from_slice(&mac.as_bytes()[..16]);
        Uuid::from_bytes(bytes)
    }

    /// Create the document and the open upload that reserves its quota, or find both again.
    fn open_document(
        &self,
        tx: &mut ScopedTx<'_>,
        document: &NewDocument,
        app: ItemKind,
        folder: ItemId,
        name: &str,
        parts: [Vec<u8>; 4],
    ) -> Result<TemplateIntake, DriveError> {
        let scope = tx.scope();
        let total = total_bytes(&parts)?;
        match tx.backend().get_upload_for_update(scope, document.op_id)? {
            Some(upload) => {
                if upload.item_id != document.item_id || upload.actor_id != document.actor {
                    return Err(DriveError::new(DriveErrorCode::IdempotencyConflict));
                }
                if upload.state != UploadState::Open || self.clock.now() > upload.expires_at {
                    return Err(DriveError::new(DriveErrorCode::UploadExpired));
                }
            }
            None => {
                tx.backend().insert_child_item(
                    scope,
                    &NewDriveItem {
                        item_id: document.item_id,
                        parent_id: folder,
                        kind: app,
                        name: name.to_owned(),
                        owner_id: document.actor,
                        boundary: AccessBoundary::Inherit,
                        vault: false,
                    },
                )?;
            }
        }
        let upload = self.quota.reserve_upload(
            tx,
            ReserveUpload {
                actor_id: document.actor,
                op_id: document.op_id,
                item_id: document.item_id,
                max_bytes: total,
                lease_ttl_secs: None,
            },
        )?;
        let [original, ..] = parts;
        let request_digest = *self
            .keys
            .compute_request_mac(
                "drive.template.intake.v1",
                &[document.item_id.0.as_bytes(), &original],
            )
            .as_bytes();
        Ok(TemplateIntake {
            app,
            lease: UploadLease {
                op_id: document.op_id,
                actor_id: document.actor,
                item_id: document.item_id,
                reserved_bytes: total,
                expires_at: upload.expires_at,
                vault: false,
            },
            original,
            key_digest: document.seed,
            request_digest,
        })
    }

    /// Commit the first version of `document` with the original that left quarantine.
    fn commit_document(
        &self,
        tx: &mut ScopedTx<'_>,
        document: &NewDocument,
        kind: VersionKind,
        parts: [Vec<u8>; 4],
    ) -> Result<Revision, DriveError> {
        let scope = tx.scope();
        let total = total_bytes(&parts)?;
        let upload = tx
            .backend()
            .get_upload_for_update(scope, document.op_id)?
            .ok_or_else(|| DriveError::new(DriveErrorCode::NotFound))?;
        let lease = UploadLease {
            op_id: document.op_id,
            actor_id: document.actor,
            item_id: document.item_id,
            reserved_bytes: total,
            expires_at: upload.expires_at,
            vault: false,
        };
        let [original, snapshot, manifest, projection] = parts;
        // Never stored here: only intake and the scanner put an original in place.
        let blob_id = self.keys.compute_blob_id(BlobPurpose::Original, &original);
        let stored = tx
            .backend()
            .get_blob(scope, blob_id)?
            .filter(|blob| blob.state == BlobState::Ready)
            .ok_or_else(|| DriveError::new(DriveErrorCode::Conflict))?;
        let original = StagedBlob::stored(&stored)?;
        let mut stage = |purpose, bytes| {
            self.blobs
                .stage_sync_in(tx, &lease, purpose, ByteStream::from_bytes(bytes))
        };
        let snapshot = stage(BlobPurpose::Snapshot, snapshot)?;
        let manifest = stage(BlobPurpose::Manifest, manifest)?;
        let projection = stage(BlobPurpose::Projection, projection)?;
        let mut frontier = document.crdt_id.as_bytes().to_vec();
        frontier.extend_from_slice(self.derived(&document.seed, "frontier").as_bytes());
        let committed = self.blobs.finalize_version(
            tx,
            VersionParts {
                op_id: document.op_id,
                actor_id: document.actor,
                item_id: document.item_id,
                version_id: document.version_id,
                expected_head: None,
                kind,
                restored_from: None,
                frontier,
                original,
                snapshot,
                manifest,
                projection,
            },
        )?;
        Ok(committed.revision)
    }

    fn abandon(&self, tx: &mut ScopedTx<'_>, document: &NewDocument) -> Result<(), DriveError> {
        if tx.role() != DriveDbRole::App {
            return Err(DriveError::new(DriveErrorCode::Forbidden));
        }
        let scope = tx.scope();
        let _ws = tx.backend().lock_workspace(scope)?;
        // The upload ties the document to this request; without it nothing here is ours.
        let ours = tx
            .backend()
            .get_upload_for_update(scope, document.op_id)?
            .is_some_and(|u| u.item_id == document.item_id && u.actor_id == document.actor);
        let locked = tx.backend().lock_items_sorted(scope, &[document.item_id])?;
        let Some(item) = locked.into_iter().next() else {
            return Ok(());
        };
        if ours && item.head_id.is_none() && item.trashed_at.is_none() {
            let now = self.clock.now();
            let deadline = Deadline::from_trashed_at(now);
            tx.backend()
                .mark_item_trashed(scope, item.item_id, now, deadline)?;
        }
        Ok(())
    }

    fn can_read_template_source(
        &self,
        tx: &mut ScopedTx<'_>,
        actor: &Actor,
        source_item_id: ItemId,
    ) -> Result<bool, DriveError> {
        let scope = tx.scope();
        let Some(item) = tx.backend().get_item(scope, source_item_id)? else {
            return Ok(false);
        };
        if item.vault
            || item.kind.is_folder()
            || !tx.backend().is_item_live(scope, source_item_id)?
        {
            return Ok(false);
        }
        let Ok(eff) =
            self.authority
                .resolve_in(tx.backend(), scope, actor.actor_id, source_item_id, false)
        else {
            return Ok(false);
        };
        let auth = Authority::Account {
            item_id: source_item_id,
            effective: eff,
        };
        Ok(decide(&auth, ShareAction::View, self.authority.policy()).is_ok())
    }

    fn emit_clone(&self, started: UnixTime, outcome: TemplateCloneOutcome) {
        let elapsed_ms = self
            .clock
            .now()
            .secs()
            .saturating_sub(started.secs())
            .saturating_mul(1_000);
        let bucket = SearchElapsedBucket::from_millis(elapsed_ms);
        tracing::info!(
            name: "template.clone",
            elapsed_bucket = bucket.as_str(),
            clone_outcome = outcome.as_str(),
        );
    }
}

impl Gallery for TemplateService {
    fn begin(
        &self,
        tx: &mut ScopedTx<'_>,
        request: &CloneEdition,
    ) -> Result<TemplateStep<InstantiateTemplateResponse>, DriveError> {
        self.begin_clone(tx, request)
    }

    fn finish(
        &self,
        tx: &mut ScopedTx<'_>,
        request: &CloneEdition,
    ) -> Result<InstantiateTemplateResponse, DriveError> {
        self.finish_clone(tx, request)
    }
}

const VERSION_PARTS: [BlobPurpose; 4] = [
    BlobPurpose::Original,
    BlobPurpose::Snapshot,
    BlobPurpose::Manifest,
    BlobPurpose::Projection,
];

/// A document a template is about to become, and what its identities follow from.
struct NewDocument {
    actor: ActorId,
    op_id: OperationId,
    item_id: ItemId,
    version_id: VersionId,
    crdt_id: Uuid,
    seed: [u8; 32],
}

/// The authorized source of a copy.
struct Source {
    item_id: ItemId,
    version_id: VersionId,
    app: ItemKind,
    document: NewDocument,
}

enum Checked {
    Done(InstantiateTemplateResponse),
    Copy(Source),
}

/// An error and the telemetry outcome it is reported as.
struct CloneFailure {
    error: DriveError,
    outcome: TemplateCloneOutcome,
}

impl From<DriveError> for CloneFailure {
    fn from(error: DriveError) -> Self {
        let outcome = match error.code {
            DriveErrorCode::QuotaExceeded => TemplateCloneOutcome::QuotaExceeded,
            DriveErrorCode::Forbidden
            | DriveErrorCode::NotFound
            | DriveErrorCode::VaultBoundaryViolation => TemplateCloneOutcome::Denied,
            DriveErrorCode::InvalidInput
            | DriveErrorCode::PayloadTooLarge
            | DriveErrorCode::MaxDepthExceeded => TemplateCloneOutcome::Invalid,
            DriveErrorCode::UploadExpired => TemplateCloneOutcome::Expired,
            DriveErrorCode::Unavailable => TemplateCloneOutcome::Unavailable,
            _ => TemplateCloneOutcome::Conflict,
        };
        Self { error, outcome }
    }
}

fn total_bytes(parts: &[Vec<u8>; 4]) -> Result<u64, DriveError> {
    parts
        .iter()
        .try_fold(0u64, |sum, part| sum.checked_add(part.len() as u64))
        .ok_or_else(|| DriveError::new(DriveErrorCode::PayloadTooLarge))
}

fn publish_request_mac(
    keys: &WorkspaceBlobKeys,
    item_id: ItemId,
    version_id: VersionId,
    req: &PublishTemplateRequest,
) -> maktab_crypto::Mac32 {
    keys.compute_request_mac(
        "drive.template.publish.v1",
        &[
            item_id.0.as_bytes(),
            version_id.0.as_bytes(),
            req.template_id.0.as_bytes(),
            req.category.as_str().as_bytes(),
            req.title_ar.trim().as_bytes(),
            req.title_en.trim().as_bytes(),
            req.description_ar.trim().as_bytes(),
            req.description_en.trim().as_bytes(),
        ],
    )
}

fn clone_request_mac(
    keys: &WorkspaceBlobKeys,
    template_id: TemplateId,
    edition: i32,
    req: &InstantiateTemplateRequest,
) -> maktab_crypto::Mac32 {
    keys.compute_request_mac(
        "drive.template.clone.v1",
        &[
            template_id.0.as_bytes(),
            &edition.to_be_bytes(),
            req.folder.0.as_bytes(),
            req.name.trim().as_bytes(),
        ],
    )
}
