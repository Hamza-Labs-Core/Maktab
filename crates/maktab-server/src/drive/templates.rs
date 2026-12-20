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
//! * [`TemplateService::seed_curated_templates`] seeds the four curated bilingual EN/AR
//!   examples (contract, budget, pitch deck, flowchart) through the exact same publish
//!   pipeline.

use crate::clock::Clock;
use crate::drive::acl::{
    decide, AclAuthority, Actor, Authority, Authorizer, ReceiptRow, ShareAuditEvent, Unwire, Wire,
};
use crate::drive::blobs::{ByteStream, DriveBlobService, StagedBlob, UploadLease};
use crate::drive::indexer::{
    enqueue_index_event_in, BlockVisibility, ExtractableBlock, ProjectionDocument,
};
use crate::drive::{BlobRow, DriveDbRole, DriveError, NewDriveItem, NewVersionRow, ScopedTx};
use core::fmt;
use maktab_crypto::blob::WorkspaceBlobKeys;
use maktab_crypto::{constant_time_eq, SecureRandom};
use maktab_protocol::auth::UnixTime;
use maktab_protocol::drive::{
    AccessBoundary, BlobPurpose, BlobState, DriveErrorCode, DriveScope, ItemId, ItemKind, Revision,
    VersionId, VersionKind, MAX_TREE_DEPTH,
};
use maktab_protocol::search::{
    escape_and_isolate_snippet, InstantiateTemplateRequest, InstantiateTemplateResponse,
    ListTemplatesQuery, ListTemplatesResponse, PublishTemplateRequest, SearchElapsedBucket,
    SearchLocator, TemplateCategory, TemplateCloneOutcome, TemplateEditionRef,
    TemplateEditionSummary, TemplateId, TemplateLocale, TemplatePreviewResponse, MAX_SNIPPET_CHARS,
};
use maktab_protocol::sharing::{ShareAction, ShareRole};
use maktab_protocol::{ActorId, OperationId};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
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

/// S06-03 Templates Gallery contract.
pub trait Gallery {
    fn instantiate(
        &self,
        tx: &mut ScopedTx<'_>,
        request: CloneEdition,
    ) -> Result<ItemId, DriveError>;
}

/// Keys stripped from JSON payloads during template sanitization so source ACLs, discussions,
/// external references, signatures, secrets and revision history never enter a template or clone.
const FORBIDDEN_TEMPLATE_KEYS: &[&str] = &[
    "acls",
    "acl_entries",
    "grants",
    "discussions",
    "comments",
    "comment_threads",
    "mentions",
    "external_refs",
    "external_references",
    "signatures",
    "sign_envelopes",
    "history",
    "revision_history",
    "parent_version",
    "restored_from",
    "secrets",
    "hidden_blocks",
];

/// Sanitize a version payload for template publishing or instantiation.
///
/// For JSON objects, recursively removes source ACLs, discussions/comments, external
/// references, signatures, secrets and revision history, strips non-visible projection
/// blocks, and stamps fresh `doc_id` and `crdt_id` identities when provided.
pub fn sanitize_template_bytes(
    raw: &[u8],
    fresh_doc_id: Option<ItemId>,
    fresh_crdt_id: Option<Uuid>,
) -> Vec<u8> {
    let Ok(mut value) = serde_json::from_slice::<Value>(raw) else {
        return raw.to_vec();
    };
    sanitize_json_value(&mut value);
    if let Value::Object(ref mut obj) = value {
        if let Some(doc_id) = fresh_doc_id {
            obj.insert(String::from("doc_id"), Value::String(doc_id.0.to_string()));
        }
        if let Some(crdt_id) = fresh_crdt_id {
            obj.insert(String::from("crdt_id"), Value::String(crdt_id.to_string()));
        }
    }
    serde_json::to_vec(&value).unwrap_or_else(|_| raw.to_vec())
}

fn sanitize_json_value(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for key in FORBIDDEN_TEMPLATE_KEYS {
                map.remove(*key);
            }
            // Strip non-visible projection blocks if this object carries a `blocks` array.
            if let Some(Value::Array(blocks)) = map.get_mut("blocks") {
                blocks.retain(|entry| {
                    entry
                        .get("visibility")
                        .and_then(Value::as_str)
                        .is_none_or(|v| v == "visible")
                });
            }
            for child in map.values_mut() {
                sanitize_json_value(child);
            }
        }
        Value::Array(items) => {
            for item in items {
                sanitize_json_value(item);
            }
        }
        _ => {}
    }
}

/// Extract a bounded, escaped, bidi-isolated preview excerpt from sanitized projection bytes.
fn build_preview_excerpt(sanitized_projection: &[u8]) -> String {
    let raw_text = if let Ok(doc) = ProjectionDocument::from_json_bytes(sanitized_projection) {
        doc.blocks
            .into_iter()
            .filter(|b| b.visibility == BlockVisibility::Visible)
            .map(|b| b.text)
            .collect::<Vec<_>>()
            .join(" — ")
    } else {
        String::from_utf8_lossy(sanitized_projection).into_owned()
    };
    let bounded: String = raw_text.chars().take(MAX_SNIPPET_CHARS).collect();
    let (escaped, _) = escape_and_isolate_snippet(&bounded, &[]);
    escaped
}

/// Curated bilingual template definition seeded through the normal publish pipeline.
#[derive(Clone, Debug)]
pub struct CuratedTemplateSeed {
    pub category: TemplateCategory,
    pub app: ItemKind,
    pub source_file_name: &'static str,
    pub title_ar: &'static str,
    pub title_en: &'static str,
    pub description_ar: &'static str,
    pub description_en: &'static str,
    pub body_ar: &'static str,
    pub body_en: &'static str,
}

/// The four curated bilingual EN/AR examples required by S06-03: contract, budget, pitch
/// deck and flowchart.
pub const CURATED_TEMPLATES: &[CuratedTemplateSeed] = &[
    CuratedTemplateSeed {
        category: TemplateCategory::Contract,
        app: ItemKind::Nosos,
        source_file_name: "قالب عقد خدمات مهنية — Professional Services Contract.nosos",
        title_ar: "عقد خدمات مهنية",
        title_en: "Professional Services Contract",
        description_ar: "اتفاقية خدمات ثنائية اللغة تشمل نطاق العمل والمدفوعات والسرية.",
        description_en:
            "Bilingual services agreement covering scope, payment terms and confidentiality.",
        body_ar: "البند الأول: نطاق الخدمات المهنية والالتزامات التعاقدية بين الطرفين.",
        body_en: "Clause 1: Scope of professional services and mutual contractual obligations.",
    },
    CuratedTemplateSeed {
        category: TemplateCategory::Budget,
        app: ItemKind::Jadawel,
        source_file_name: "قالب ميزانية المشروع — Annual Project Budget.jadawel",
        title_ar: "ميزانية مشروع سنوية",
        title_en: "Annual Project Budget",
        description_ar: "جدول مالي منظم للإيرادات والمصروفات التشغيلية والتدفق النقدي.",
        description_en:
            "Structured financial workbook for revenue, operating expenses and cash flow.",
        body_ar: "البند المالي: إجمالي الميزانية المعتمدة للعام ٢٠٢٦ هو ٢٥٠٬٠٠٠ ريال.",
        body_en: "Budget line: Total approved fiscal 2026 operating budget is 250,000 SAR.",
    },
    CuratedTemplateSeed {
        category: TemplateCategory::PitchDeck,
        app: ItemKind::Shara2e7,
        source_file_name: "قالب العرض التقديمي — Project Pitch Deck.shara2e7",
        title_ar: "عرض تقديمي للمشروع",
        title_en: "Project Pitch Deck",
        description_ar: "شرائح عرض تنفيذية للمشكلة والحل وحجم السوق وخارطة الطريق.",
        description_en: "Executive slide deck for problem, solution, market sizing and roadmap.",
        body_ar: "الشريحة الأولى: الرؤية الاستراتيجية والفرصة السوقية في المنطقة.",
        body_en: "Slide 1: Strategic vision and regional market opportunity overview.",
    },
    CuratedTemplateSeed {
        category: TemplateCategory::Flowchart,
        app: ItemKind::Rosoom,
        source_file_name: "قالب مخطط التدفق — Process Workflow Flowchart.rosoom",
        title_ar: "مخطط تدفق إجراءات العمل",
        title_en: "Process Workflow Flowchart",
        description_ar: "مخطط مرئي لمراحل المراجعة والاعتماد والتنفيذ داخل الفريق.",
        description_en:
            "Visual diagram mapping review, approval and execution stages across teams.",
        body_ar: "العقدة الأولى: استلام الطلب، المراجعة الفنية، ثم الاعتماد النهائي.",
        body_en: "Node 1: Intake request, technical review and final sign-off.",
    },
];

/// Bilingual Templates Gallery service wired to S06-02 [`AclAuthority`] and S06-01
/// [`DriveBlobService`].
pub struct TemplateService {
    authority: Arc<AclAuthority>,
    blobs: Arc<DriveBlobService>,
    clock: Arc<dyn Clock>,
    rng: Arc<dyn SecureRandom>,
    keys: WorkspaceBlobKeys,
}

impl TemplateService {
    pub fn new(
        authority: Arc<AclAuthority>,
        blobs: Arc<DriveBlobService>,
        clock: Arc<dyn Clock>,
        rng: Arc<dyn SecureRandom>,
        keys: WorkspaceBlobKeys,
    ) -> Self {
        Self {
            authority,
            blobs,
            clock,
            rng,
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
        let sanitized = sanitize_template_bytes(projection.expose(), None, None);
        let preview_excerpt = build_preview_excerpt(&sanitized);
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

        // 3. Private Vault and folders are strictly excluded from templates.
        if item.vault {
            return Err(DriveError::new(DriveErrorCode::VaultBoundaryViolation));
        }
        if item.kind.is_folder() {
            return Err(DriveError::new(DriveErrorCode::InvalidInput));
        }

        // 4. Resolve and pin the immutable source version.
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

    /// `POST W/templates/{id}/editions/{n}/instantiate {folder, name}` -> 201 new item and
    /// first immutable `VersionKind::Template` version.
    pub fn instantiate_detailed(
        &self,
        tx: &mut ScopedTx<'_>,
        cmd: CloneEdition,
    ) -> Result<InstantiateTemplateResponse, DriveError> {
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

        if tx.role() != DriveDbRole::App || !cmd.actor.tenant_bound {
            self.emit_clone(started, TemplateCloneOutcome::Denied);
            return Err(DriveError::new(DriveErrorCode::Forbidden));
        }
        if cmd.edition <= 0 || cmd.request.validate().is_err() {
            self.emit_clone(started, TemplateCloneOutcome::Invalid);
            return Err(DriveError::new(DriveErrorCode::InvalidInput));
        }
        let now = self.clock.now();

        // 1. Lock workspace first.
        let _ws = tx.backend().lock_workspace(scope)?;

        // 2. Look up template edition and lock destination folder (+ source item if found) in
        //    sorted UUID order.
        let template_opt = tx
            .backend()
            .template_get(scope, cmd.template_id, cmd.edition)?;
        let mut to_lock = vec![cmd.request.folder];
        if let Some((ref tpl, _)) = template_opt {
            if tpl.item_id != cmd.request.folder {
                to_lock.push(tpl.item_id);
            }
        }
        let locked = tx.backend().lock_items_sorted(scope, &to_lock)?;
        let Some(dest_folder) = locked
            .iter()
            .find(|row| row.item_id == cmd.request.folder)
            .cloned()
        else {
            self.emit_clone(started, TemplateCloneOutcome::Denied);
            return Err(DriveError::new(DriveErrorCode::NotFound));
        };

        // 3. Fresh authorization on destination folder (Editor required).
        if !tx.backend().is_item_live(scope, dest_folder.item_id)? {
            self.emit_clone(started, TemplateCloneOutcome::Denied);
            return Err(DriveError::new(DriveErrorCode::NotFound));
        }
        let dest_eff = self
            .authority
            .resolve(tx, &cmd.actor, dest_folder.item_id)
            .map_err(|d| {
                self.emit_clone(started, TemplateCloneOutcome::Denied);
                DriveError::from(d)
            })?;
        let dest_auth = Authority::Account {
            item_id: dest_folder.item_id,
            effective: dest_eff,
        };
        decide(&dest_auth, ShareAction::Edit, self.authority.policy()).map_err(|d| {
            self.emit_clone(started, TemplateCloneOutcome::Denied);
            DriveError::from(d)
        })?;
        if !dest_folder.kind.is_folder() {
            self.emit_clone(started, TemplateCloneOutcome::Invalid);
            return Err(DriveError::new(DriveErrorCode::InvalidInput));
        }
        if dest_folder.vault {
            self.emit_clone(started, TemplateCloneOutcome::Denied);
            return Err(DriveError::new(DriveErrorCode::VaultBoundaryViolation));
        }

        // 4. Idempotent replay check (ONLY after fresh destination authorization).
        let req_mac = clone_request_mac(&self.keys, cmd.template_id, cmd.edition, &cmd.request);
        if let Some(existing) = tx.backend().receipt_get(scope, cmd.op_id)? {
            if existing.actor_id != cmd.actor.actor_id
                || existing.operation != "template.clone"
                || existing.target != cmd.template_id.0
                || !constant_time_eq(existing.request_mac.as_bytes(), req_mac.as_bytes())
            {
                self.emit_clone(started, TemplateCloneOutcome::Conflict);
                return Err(DriveError::new(DriveErrorCode::IdempotencyConflict));
            }
            let mut wire = Unwire::new(&existing.result);
            let item_id = ItemId(wire.uuid()?);
            let version_id = VersionId(wire.uuid()?);
            let revision = Revision(wire.i64()?);
            wire.finish()?;
            self.emit_clone(started, TemplateCloneOutcome::Replayed);
            return Ok(InstantiateTemplateResponse {
                item_id,
                version_id,
                revision,
            });
        }

        // 5. Verify template edition is active and source item is live, non-vault and readable.
        let Some((template_row, source_kind)) = template_opt else {
            self.emit_clone(started, TemplateCloneOutcome::Retired);
            return Err(DriveError::new(DriveErrorCode::NotFound));
        };
        if template_row.retired_at.is_some() {
            self.emit_clone(started, TemplateCloneOutcome::Retired);
            return Err(DriveError::new(DriveErrorCode::NotFound));
        }
        let Some(source_item) = locked
            .iter()
            .find(|row| row.item_id == template_row.item_id)
            .cloned()
        else {
            self.emit_clone(started, TemplateCloneOutcome::Denied);
            return Err(DriveError::new(DriveErrorCode::NotFound));
        };
        if source_item.vault
            || source_item.kind.is_folder()
            || !tx.backend().is_item_live(scope, source_item.item_id)?
        {
            self.emit_clone(started, TemplateCloneOutcome::Denied);
            return Err(DriveError::new(DriveErrorCode::NotFound));
        }
        let src_eff = self
            .authority
            .resolve(tx, &cmd.actor, source_item.item_id)
            .map_err(|d| {
                self.emit_clone(started, TemplateCloneOutcome::Denied);
                DriveError::from(d)
            })?;
        let src_auth = Authority::Account {
            item_id: source_item.item_id,
            effective: src_eff,
        };
        decide(&src_auth, ShareAction::View, self.authority.policy()).map_err(|d| {
            self.emit_clone(started, TemplateCloneOutcome::Denied);
            DriveError::from(d)
        })?;

        let parent_depth = tx.backend().item_depth(scope, dest_folder.item_id)?;
        if parent_depth >= MAX_TREE_DEPTH {
            self.emit_clone(started, TemplateCloneOutcome::Invalid);
            return Err(DriveError::new(DriveErrorCode::MaxDepthExceeded));
        }

        // 6. Mint fresh document, version and CRDT identities; read and sanitize all four parts.
        let new_item_id = ItemId(Uuid::from_bytes(
            maktab_crypto::random_array::<16>(self.rng.as_ref())
                .map_err(|_| DriveErrorCode::Unavailable)?,
        ));
        let new_version_id = VersionId(Uuid::from_bytes(
            maktab_crypto::random_array::<16>(self.rng.as_ref())
                .map_err(|_| DriveErrorCode::Unavailable)?,
        ));
        let fresh_crdt_id = Uuid::from_bytes(
            maktab_crypto::random_array::<16>(self.rng.as_ref())
                .map_err(|_| DriveErrorCode::Unavailable)?,
        );
        let mut fresh_frontier = Vec::with_capacity(32);
        fresh_frontier.extend_from_slice(fresh_crdt_id.as_bytes());
        fresh_frontier.extend_from_slice(
            &maktab_crypto::random_array::<16>(self.rng.as_ref())
                .map_err(|_| DriveErrorCode::Unavailable)?,
        );

        let sanitized_parts = [
            BlobPurpose::Original,
            BlobPurpose::Snapshot,
            BlobPurpose::Manifest,
            BlobPurpose::Projection,
        ]
        .into_iter()
        .map(|purpose| {
            let raw = self.blobs.read_version_blob(
                tx,
                cmd.actor.actor_id,
                template_row.item_id,
                template_row.version_id,
                purpose,
            )?;
            let clean =
                sanitize_template_bytes(raw.expose(), Some(new_item_id), Some(fresh_crdt_id));
            Ok((purpose, clean))
        })
        .collect::<Result<Vec<(BlobPurpose, Vec<u8>)>, DriveError>>()?;

        let total_content_bytes: u64 = sanitized_parts
            .iter()
            .try_fold(0u64, |acc, (_, b)| acc.checked_add(b.len() as u64))
            .ok_or_else(|| DriveError::new(DriveErrorCode::PayloadTooLarge))?;
        let total_i64 = i64::try_from(total_content_bytes)
            .map_err(|_| DriveError::new(DriveErrorCode::PayloadTooLarge))?;

        // 7. Enforce destination workspace quota atomically before creating objects/rows.
        if tx.backend().try_reserve_quota(scope, total_i64)?.is_none() {
            self.emit_clone(started, TemplateCloneOutcome::QuotaExceeded);
            return Err(DriveError::new(DriveErrorCode::QuotaExceeded));
        }

        let lease = UploadLease {
            op_id: cmd.op_id,
            actor_id: cmd.actor.actor_id,
            item_id: new_item_id,
            reserved_bytes: total_content_bytes.max(1),
            expires_at: now.plus(300),
            vault: false,
        };
        let mut staged: Vec<StagedBlob> = Vec::with_capacity(4);
        for (purpose, bytes) in sanitized_parts {
            staged.push(
                self.blobs
                    .stage_sync(&lease, purpose, ByteStream::from_bytes(bytes))?,
            );
        }

        // Insert newly staged ready blobs and charge only newly stored content bytes while
        // releasing the reservation atomically.
        let mut unique_staged: BTreeMap<maktab_protocol::drive::BlobId, &StagedBlob> =
            BTreeMap::new();
        for s in &staged {
            unique_staged.entry(s.blob_id).or_insert(s);
        }
        let mut newly_charged: i64 = 0;
        for (blob_id, s) in unique_staged {
            if let Some(existing) = tx.backend().get_blob(scope, blob_id)? {
                if existing.state == BlobState::Deleting {
                    return Err(DriveError::new(DriveErrorCode::Unavailable));
                }
            } else {
                let size_i64 = i64::try_from(s.content_bytes)
                    .map_err(|_| DriveError::new(DriveErrorCode::PayloadTooLarge))?;
                let row = BlobRow {
                    blob_id: s.blob_id,
                    object_id: s.object_id,
                    dek_id: s.dek_id,
                    key_version: s.key_version,
                    salt: s.salt,
                    purpose: s.purpose,
                    object_version: s.object_version,
                    storage_mac: s.storage_mac,
                    size_bytes: size_i64,
                    state: BlobState::Ready,
                };
                if tx.backend().insert_blob_ready(scope, &row)? {
                    newly_charged = newly_charged
                        .checked_add(size_i64)
                        .ok_or_else(|| DriveError::new(DriveErrorCode::QuotaExceeded))?;
                }
            }
        }
        tx.backend()
            .adjust_workspace_counters(scope, newly_charged, -total_i64)?;

        // 8. Create the independent item (inherits destination rights only, drops source ACLs)
        //    and its first immutable VersionKind::Template version.
        let _new_row = tx.backend().insert_child_item(
            scope,
            &NewDriveItem {
                item_id: new_item_id,
                parent_id: dest_folder.item_id,
                kind: source_kind,
                name: cmd.request.name.trim().to_owned(),
                owner_id: cmd.actor.actor_id,
                boundary: AccessBoundary::Inherit,
                vault: false,
            },
        )?;
        let (_seq, revision) = tx.backend().insert_version_and_advance_head(
            scope,
            &NewVersionRow {
                item_id: new_item_id,
                version_id: new_version_id,
                parent_version: None,
                restored_from: None,
                author_id: cmd.actor.actor_id,
                op_id: cmd.op_id,
                frontier: fresh_frontier,
                kind: VersionKind::Template,
                original: staged[0].blob_id,
                snapshot: staged[1].blob_id,
                manifest: staged[2].blob_id,
                projection: staged[3].blob_id,
            },
        )?;

        // 9. Queue search indexing, persist idempotency receipt and append hash-chained audit.
        enqueue_index_event_in(
            tx.backend(),
            scope,
            &self.keys,
            self.rng.as_ref(),
            now,
            new_item_id,
            new_version_id,
            revision,
        )?;
        let result_bytes = Wire::new()
            .uuid(new_item_id.0)
            .uuid(new_version_id.0)
            .i64(revision.0)
            .done();
        tx.backend().receipt_insert(
            scope,
            &ReceiptRow {
                op_id: cmd.op_id,
                actor_id: cmd.actor.actor_id,
                operation: String::from("template.clone"),
                target: cmd.template_id.0,
                request_mac: req_mac,
                result: result_bytes,
            },
            now,
        )?;
        tx.backend().audit_chain_append(
            scope,
            ShareAuditEvent::TemplateClone.as_str(),
            Some(cmd.actor.actor_id),
            Some(new_item_id),
            now,
        )?;

        self.emit_clone(started, TemplateCloneOutcome::Cloned);
        Ok(InstantiateTemplateResponse {
            item_id: new_item_id,
            version_id: new_version_id,
            revision,
        })
    }

    /// Seed the four curated bilingual EN/AR examples (contract, budget, pitch deck,
    /// flowchart) into `templates_folder` through the exact same publish pipeline.
    pub fn seed_curated_templates(
        &self,
        tx: &mut ScopedTx<'_>,
        owner: &Actor,
        templates_folder: ItemId,
        locale: TemplateLocale,
    ) -> Result<Vec<TemplateEditionSummary>, DriveError> {
        if tx.role() != DriveDbRole::App || !owner.tenant_bound {
            return Err(DriveError::new(DriveErrorCode::Forbidden));
        }
        let scope = tx.scope();
        let now = self.clock.now();
        let mut summaries = Vec::with_capacity(CURATED_TEMPLATES.len());

        for seed in CURATED_TEMPLATES {
            let item_id = ItemId(Uuid::from_bytes(
                maktab_crypto::random_array::<16>(self.rng.as_ref())
                    .map_err(|_| DriveErrorCode::Unavailable)?,
            ));
            let version_id = VersionId(Uuid::from_bytes(
                maktab_crypto::random_array::<16>(self.rng.as_ref())
                    .map_err(|_| DriveErrorCode::Unavailable)?,
            ));
            let template_id = TemplateId(Uuid::from_bytes(
                maktab_crypto::random_array::<16>(self.rng.as_ref())
                    .map_err(|_| DriveErrorCode::Unavailable)?,
            ));
            let create_op = OperationId(Uuid::from_bytes(
                maktab_crypto::random_array::<16>(self.rng.as_ref())
                    .map_err(|_| DriveErrorCode::Unavailable)?,
            ));
            let publish_op = OperationId(Uuid::from_bytes(
                maktab_crypto::random_array::<16>(self.rng.as_ref())
                    .map_err(|_| DriveErrorCode::Unavailable)?,
            ));

            let projection = ProjectionDocument::new(
                seed.app,
                vec![
                    ExtractableBlock {
                        locator: curated_locator(seed.app, 1),
                        text: String::from(seed.body_ar),
                        visibility: BlockVisibility::Visible,
                    },
                    ExtractableBlock {
                        locator: curated_locator(seed.app, 2),
                        text: String::from(seed.body_en),
                        visibility: BlockVisibility::Visible,
                    },
                ],
            );
            let proj_bytes = projection.to_json_bytes();
            let mut meta_obj = Map::new();
            meta_obj.insert(
                String::from("category"),
                Value::String(String::from(seed.category.as_str())),
            );
            meta_obj.insert(
                String::from("title_ar"),
                Value::String(String::from(seed.title_ar)),
            );
            meta_obj.insert(
                String::from("title_en"),
                Value::String(String::from(seed.title_en)),
            );
            let meta_bytes = Value::Object(meta_obj).to_string().into_bytes();

            let total_bytes = (proj_bytes.len() * 2 + meta_bytes.len() * 2) as i64;
            let _ws = tx.backend().lock_workspace(scope)?;
            if tx
                .backend()
                .try_reserve_quota(scope, total_bytes)?
                .is_none()
            {
                return Err(DriveError::new(DriveErrorCode::QuotaExceeded));
            }
            let lease = UploadLease {
                op_id: create_op,
                actor_id: owner.actor_id,
                item_id,
                reserved_bytes: u64::try_from(total_bytes).unwrap_or(1).max(1),
                expires_at: now.plus(300),
                vault: false,
            };
            let staged = [
                self.blobs.stage_sync(
                    &lease,
                    BlobPurpose::Original,
                    ByteStream::from_bytes(proj_bytes.clone()),
                )?,
                self.blobs.stage_sync(
                    &lease,
                    BlobPurpose::Snapshot,
                    ByteStream::from_bytes(meta_bytes.clone()),
                )?,
                self.blobs.stage_sync(
                    &lease,
                    BlobPurpose::Manifest,
                    ByteStream::from_bytes(meta_bytes),
                )?,
                self.blobs.stage_sync(
                    &lease,
                    BlobPurpose::Projection,
                    ByteStream::from_bytes(proj_bytes),
                )?,
            ];
            let mut newly_charged: i64 = 0;
            for s in &staged {
                if tx.backend().get_blob(scope, s.blob_id)?.is_none() {
                    let size_i64 = i64::try_from(s.content_bytes)
                        .map_err(|_| DriveError::new(DriveErrorCode::PayloadTooLarge))?;
                    let row = BlobRow {
                        blob_id: s.blob_id,
                        object_id: s.object_id,
                        dek_id: s.dek_id,
                        key_version: s.key_version,
                        salt: s.salt,
                        purpose: s.purpose,
                        object_version: s.object_version,
                        storage_mac: s.storage_mac,
                        size_bytes: size_i64,
                        state: BlobState::Ready,
                    };
                    if tx.backend().insert_blob_ready(scope, &row)? {
                        newly_charged += size_i64;
                    }
                }
            }
            tx.backend()
                .adjust_workspace_counters(scope, newly_charged, -total_bytes)?;

            tx.backend().insert_child_item(
                scope,
                &NewDriveItem {
                    item_id,
                    parent_id: templates_folder,
                    kind: seed.app,
                    name: String::from(seed.source_file_name),
                    owner_id: owner.actor_id,
                    boundary: AccessBoundary::Inherit,
                    vault: false,
                },
            )?;
            let frontier = maktab_crypto::random_array::<16>(self.rng.as_ref())
                .map_err(|_| DriveErrorCode::Unavailable)?
                .to_vec();
            tx.backend().insert_version_and_advance_head(
                scope,
                &NewVersionRow {
                    item_id,
                    version_id,
                    parent_version: None,
                    restored_from: None,
                    author_id: owner.actor_id,
                    op_id: create_op,
                    frontier,
                    kind: VersionKind::Named,
                    original: staged[0].blob_id,
                    snapshot: staged[1].blob_id,
                    manifest: staged[2].blob_id,
                    projection: staged[3].blob_id,
                },
            )?;

            let publish_req = PublishTemplateRequest {
                template_id,
                version_id: Some(version_id),
                category: seed.category,
                title_ar: String::from(seed.title_ar),
                title_en: String::from(seed.title_en),
                description_ar: String::from(seed.description_ar),
                description_en: String::from(seed.description_en),
            };
            let summary = self.publish(tx, owner, publish_op, item_id, &publish_req, locale)?;
            summaries.push(summary);
        }

        Ok(summaries)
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
    fn instantiate(
        &self,
        tx: &mut ScopedTx<'_>,
        request: CloneEdition,
    ) -> Result<ItemId, DriveError> {
        Ok(self.instantiate_detailed(tx, request)?.item_id)
    }
}

fn curated_locator(app: ItemKind, idx: u32) -> SearchLocator {
    match app {
        ItemKind::Nosos => SearchLocator::Nosos {
            block_id: format!("p-{idx}"),
        },
        ItemKind::Jadawel => SearchLocator::Jadawel {
            sheet_id: String::from("sheet-1"),
            cell: format!("A{idx}"),
        },
        ItemKind::Shara2e7 => SearchLocator::Shara2e7 {
            slide_id: format!("slide-{idx}"),
            shape_id: String::from("title-1"),
        },
        ItemKind::Rosoom => SearchLocator::Rosoom {
            node_id: format!("node-{idx}"),
        },
        ItemKind::Wathaeq => SearchLocator::Wathaeq { page: idx - 1 },
        ItemKind::File | ItemKind::Folder => SearchLocator::File { section: idx },
    }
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
