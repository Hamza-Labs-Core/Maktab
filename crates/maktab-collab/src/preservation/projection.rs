//! Native export planning, surgical patching, and explicit derivative generation (`S05-01`).

use crate::preservation::inventory::{sha256_bytes, SandboxBudgets};
use crate::preservation::manifest::{expand_dependencies, validate_manifest};
use crate::preservation::zip_sandbox::{build_zip_archive, read_zip_entries};
use crate::semantic::SemanticDoc;
use maktab_protocol::collab::{
    BlobId, BlockReasonCode, Codec, CollabError, ExportPlan, Manifest, NativeKind, NativeRef, Part,
    PartPolicy, Reason,
};
use maktab_protocol::native::Locale;
use maktab_protocol::DocumentId;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// Inputs required to plan, construct, or verify a native export at a pinned frontier.
pub struct ProjectionRequest<'a> {
    pub doc_id: DocumentId,
    pub source_bytes: &'a [u8],
    pub manifest: &'a Manifest,
    pub baseline_doc: &'a SemanticDoc,
    pub current_doc: &'a SemanticDoc,
    pub codec: Codec,
    pub schema: u16,
    pub epoch: u32,
}

/// Separately approved derivative output with a bilingual loss report.
///
/// Never replaces the immutable source artifact.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DerivativeExport {
    pub derivative_blob_id: BlobId,
    pub bytes: Vec<u8>,
    pub loss_report_en: String,
    pub loss_report_ar: String,
    pub reasons: Vec<Reason>,
}

/// Decide whether the requested export streams the original bytes, surgically patches
/// editable parts, or blocks in-place replacement with bilingual reasons.
pub fn plan_export(req: &ProjectionRequest<'_>) -> Result<ExportPlan, CollabError> {
    if req.source_bytes.is_empty() {
        return Err(CollabError::MissingSource);
    }
    validate_manifest(req.manifest, req.source_bytes.len() as u64)?;
    let actual_sha = sha256_bytes(req.source_bytes);
    if actual_sha != req.manifest.source.sha256 {
        return Err(CollabError::UnsafeProjection {
            reasons: vec![Reason::new(
                BlockReasonCode::CorruptSource,
                "Original source digest verification failed",
                "فشل التحقق من بصمة الملف الأصلي",
                None,
            )],
        });
    }

    // Same-format unchanged export (including edit-then-undo back to baseline) streams Original.
    if req.baseline_doc.canonical_equals(req.current_doc) {
        return Ok(ExportPlan::Original(req.manifest.source.blob));
    }

    let dirty_entities = req.current_doc.dirty_entities(req.baseline_doc);
    let mut part_by_key: BTreeMap<&str, &Part> = BTreeMap::new();
    for part in &req.manifest.parts {
        part_by_key.insert(part.key.as_str(), part);
    }

    let mut directly_dirty: BTreeSet<NativeRef> = BTreeSet::new();
    let mut reasons: Vec<Reason> = Vec::new();

    for entity in &dirty_entities {
        let mut matched = false;
        for part in &req.manifest.parts {
            if part.owners.contains(entity) {
                directly_dirty.insert(part.key.clone());
                matched = true;
            }
        }
        if !matched {
            if let Some(native_ref) = req.manifest.native_ids.get_native(*entity) {
                directly_dirty.insert(native_ref.clone());
                matched = true;
            }
        }
        if !matched {
            reasons.push(Reason::new(
                BlockReasonCode::UnknownDependency,
                "Modified entity has no mapped native ownership",
                "العنصر المعدَّل لا يملك ارتباط ملكية أصلي معروف",
                None,
            ));
        }
    }

    // Metadata-only changes without part ownership are blocked rather than silently dropped.
    if dirty_entities.is_empty() && req.baseline_doc.metadata != req.current_doc.metadata {
        reasons.push(Reason::new(
            BlockReasonCode::OpaqueDependencyChanged,
            "Document metadata change cannot be safely mapped to native parts",
            "لا يمكن عكس تعديل البيانات الوصفية بأمان على أجزاء الملف الأصلي",
            None,
        ));
    }

    let mut patch_parts: Vec<NativeRef> = Vec::new();
    for key in &directly_dirty {
        let Some(part) = part_by_key.get(key.as_str()) else {
            reasons.push(Reason::new(
                BlockReasonCode::UnknownDependency,
                "Dirty reference missing from preservation manifest",
                "مرجع الجزء المعدَّل غير موجود في بيان الحفظ",
                Some(key.clone()),
            ));
            continue;
        };
        match part.policy {
            PartPolicy::Editable => patch_parts.push(key.clone()),
            PartPolicy::Protected => {
                reasons.push(protected_reason(req.manifest.source.kind, key));
            }
            PartPolicy::Block => {
                let code = if req.manifest.source.kind == NativeKind::Docx {
                    BlockReasonCode::TrackedRevisionGuard
                } else {
                    BlockReasonCode::BlockedPartModified
                };
                reasons.push(Reason::new(
                    code,
                    code.message(Locale::En),
                    code.message(Locale::Ar),
                    Some(key.clone()),
                ));
            }
            PartPolicy::CopyVerbatim => {
                reasons.push(Reason::new(
                    BlockReasonCode::OpaqueDependencyChanged,
                    BlockReasonCode::OpaqueDependencyChanged.message(Locale::En),
                    BlockReasonCode::OpaqueDependencyChanged.message(Locale::Ar),
                    Some(key.clone()),
                ));
            }
        }
    }

    // Expand dirty parts through dependency graph and reject any blocked transitive dependency.
    let expanded = expand_dependencies(req.manifest, &patch_parts);
    for dep_key in expanded {
        if let Some(part) = part_by_key.get(dep_key.as_str()) {
            if part.policy == PartPolicy::Block {
                reasons.push(Reason::new(
                    BlockReasonCode::BlockedPartModified,
                    BlockReasonCode::BlockedPartModified.message(Locale::En),
                    BlockReasonCode::BlockedPartModified.message(Locale::Ar),
                    Some(dep_key),
                ));
            }
        }
    }

    if !reasons.is_empty() {
        return Ok(ExportPlan::Blocked(reasons));
    }
    patch_parts.sort();
    Ok(ExportPlan::Patch(patch_parts))
}

/// Engine boundary for callers that have a native session. Implementations open
/// the immutable package and apply typed changes at the supplied frontier.
pub trait EngineProjection {
    fn project(
        &self,
        req: &ProjectionRequest<'_>,
        dirty: &[NativeRef],
    ) -> Result<Vec<u8>, CollabError>;
}

/// Plan from the verified genesis and independently reopen the engine's result.
pub fn project_with_engine(
    req: &ProjectionRequest<'_>,
    engine: &dyn EngineProjection,
) -> Result<Vec<u8>, CollabError> {
    let plan = plan_export(req)?;
    let bytes = match &plan {
        ExportPlan::Patch(dirty) => engine.project(req, dirty)?,
        ExportPlan::Original(_) | ExportPlan::Blocked(_) => build_export(req, &plan)?,
    };
    super::verify::verify_export(req, &plan, &bytes)?;
    Ok(bytes)
}

/// Legacy archive adapter for callers whose semantic entries already contain
/// serialized XML. Plain-text substitution is deprecated for native edits.
/// Use [`project_with_engine`] for engine-backed projection and verification.
///
/// - `ExportPlan::Original`: streams the verified immutable source bytes directly.
/// - `ExportPlan::Patch`: patches only supported editable parts and copies every untouched
///   part, relationship, extension, and media entry byte-for-byte intact.
/// - `ExportPlan::Blocked`: fails closed with `CollabError::UnsafeProjection`.
pub fn build_export(
    req: &ProjectionRequest<'_>,
    plan: &ExportPlan,
) -> Result<Vec<u8>, CollabError> {
    match plan {
        ExportPlan::Blocked(reasons) => Err(CollabError::UnsafeProjection {
            reasons: reasons.clone(),
        }),
        ExportPlan::Original(blob) => {
            if *blob != req.manifest.source.blob {
                return Err(CollabError::UnsafeProjection {
                    reasons: vec![Reason::new(
                        BlockReasonCode::CorruptSource,
                        "Original blob handle mismatch",
                        "عدم تطابق معرّف الملف الأصلي",
                        None,
                    )],
                });
            }
            if req.source_bytes.len() as u64 != req.manifest.source.bytes
                || sha256_bytes(req.source_bytes) != req.manifest.source.sha256
            {
                return Err(CollabError::UnsafeProjection {
                    reasons: vec![Reason::new(
                        BlockReasonCode::CorruptSource,
                        "Original source integrity check failed",
                        "فشل فحص سلامة الملف الأصلي",
                        None,
                    )],
                });
            }
            Ok(req.source_bytes.to_vec())
        }
        ExportPlan::Patch(dirty_parts) => {
            if req.manifest.source.kind == NativeKind::Pdf {
                return Err(CollabError::UnsafeProjection {
                    reasons: vec![Reason::new(
                        BlockReasonCode::SignedPdfModificationBlocked,
                        BlockReasonCode::SignedPdfModificationBlocked.message(Locale::En),
                        BlockReasonCode::SignedPdfModificationBlocked.message(Locale::Ar),
                        None,
                    )],
                });
            }
            let dirty_set: BTreeSet<&str> = dirty_parts.iter().map(NativeRef::as_str).collect();
            let entries = read_zip_entries(req.source_bytes, SandboxBudgets::default())?;
            let mut rebuilt: Vec<(String, Vec<u8>)> = Vec::with_capacity(entries.len());

            for entry in entries {
                if dirty_set.contains(entry.name.as_str()) {
                    let key = NativeRef::new(entry.name.clone());
                    let entity = req.manifest.native_ids.get_entity(&key).ok_or_else(|| {
                        CollabError::UnsafeProjection {
                            reasons: vec![Reason::new(
                                BlockReasonCode::UnknownDependency,
                                "Editable part missing logical ID",
                                "الجزء القابل للتحرير يفتقد المعرّف المنطقي",
                                Some(key.clone()),
                            )],
                        }
                    })?;
                    let updated_text = req.current_doc.plain_text(entity).ok_or_else(|| {
                        CollabError::UnsafeProjection {
                            reasons: vec![Reason::new(
                                BlockReasonCode::VerificationFailed,
                                "Projected text missing for dirty editable part",
                                "النص المشتق مفقود للجزء المعدَّل",
                                Some(key),
                            )],
                        }
                    })?;
                    rebuilt.push((entry.name, updated_text.into_bytes()));
                } else {
                    // Untouched parts, opaque extensions, media, and relationships copied intact.
                    rebuilt.push((entry.name, entry.bytes));
                }
            }

            let slices: Vec<(&str, &[u8])> = rebuilt
                .iter()
                .map(|(name, bytes)| (name.as_str(), bytes.as_slice()))
                .collect();
            build_zip_archive(&slices)
        }
    }
}

/// Produce a separately named derivative with a bilingual EN/AR loss report when an in-place
/// native replacement is blocked. Never overwrites the immutable source artifact.
pub fn export_derivative(
    req: &ProjectionRequest<'_>,
    reasons: &[Reason],
) -> Result<DerivativeExport, CollabError> {
    if reasons.is_empty() {
        return Err(CollabError::UnsafeProjection {
            reasons: vec![Reason::new(
                BlockReasonCode::VerificationFailed,
                "Derivative export requires at least one block reason",
                "يتطلب التصدير المشتق سبب حظر واحدًا على الأقل",
                None,
            )],
        });
    }
    let payload =
        serde_json::to_vec(&req.current_doc).map_err(|_| CollabError::UnsafeProjection {
            reasons: reasons.to_vec(),
        })?;
    let digest = sha256_bytes(&payload);
    let derivative_blob_id = BlobId(Uuid::new_v5(&req.manifest.source.blob.0, &digest.0));

    let loss_report_en = reasons
        .iter()
        .map(|r| r.code.message(Locale::En))
        .collect::<Vec<_>>()
        .join(" ");
    let loss_report_ar = reasons
        .iter()
        .map(|r| r.code.message(Locale::Ar))
        .collect::<Vec<_>>()
        .join(" ");

    tracing::info!(
        name: "preservation.verify",
        codec = req.codec.as_str(),
        schema = u64::from(req.schema),
        epoch = u64::from(req.epoch),
        pending_count = 0u64,
        changed_parts = reasons.len() as u64,
        export_route = "derivative",
        outcome = "derivative_created",
        reason = "none",
    );

    Ok(DerivativeExport {
        derivative_blob_id,
        bytes: payload,
        loss_report_en,
        loss_report_ar,
        reasons: reasons.to_vec(),
    })
}

fn protected_reason(kind: NativeKind, key: &NativeRef) -> Reason {
    let code = match kind {
        NativeKind::Pdf => BlockReasonCode::SignedPdfModificationBlocked,
        NativeKind::Pptx if key.as_str().starts_with("ppt/slides/") => {
            BlockReasonCode::RasterFallbackProtected
        }
        _ => BlockReasonCode::OpaqueDependencyChanged,
    };
    Reason::new(
        code,
        code.message(Locale::En),
        code.message(Locale::Ar),
        Some(key.clone()),
    )
}
