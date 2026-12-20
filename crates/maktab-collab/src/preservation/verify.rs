//! Independent reopen and integrity verification gate for native exports (`S05-01`).
//!
//! Emits allowlisted `preservation.verify` structured tracing events carrying ONLY opaque
//! codec, schema, epoch, pending_count, changed_parts, export_route, outcome, and reason.
//! Never logs native file paths, user text, content hashes, or raw update bytes.

use crate::preservation::inventory::{sha256_bytes, SandboxBudgets};
use crate::preservation::projection::ProjectionRequest;
use crate::preservation::zip_sandbox::read_zip_archive;
use maktab_protocol::collab::{
    BlockReasonCode, CollabError, ExportPlan, ExportRoute, NativeRef, Reason,
};
use std::collections::BTreeSet;

/// Verified export result returned only after independent reopen checks succeed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VerifiedExport {
    Original { bytes: u64 },
    Patched { changed_parts: usize },
}

/// Independently reopen and verify `exported_bytes` against `req` and `plan`.
pub fn verify_export(
    req: &ProjectionRequest<'_>,
    plan: &ExportPlan,
    exported_bytes: &[u8],
) -> Result<VerifiedExport, CollabError> {
    match plan {
        ExportPlan::Blocked(reasons) => {
            emit_verify(req, ExportRoute::Blocked, 0, "blocked", "unsafe_projection");
            Err(CollabError::UnsafeProjection {
                reasons: reasons.clone(),
            })
        }
        ExportPlan::Original(_) => {
            let exact_len = exported_bytes.len() as u64 == req.manifest.source.bytes;
            let exact_sha = sha256_bytes(exported_bytes) == req.manifest.source.sha256;
            if !exact_len || !exact_sha {
                emit_verify(
                    req,
                    ExportRoute::Original,
                    0,
                    "rejected",
                    "unsafe_projection",
                );
                return Err(CollabError::UnsafeProjection {
                    reasons: vec![Reason::new(
                        BlockReasonCode::VerificationFailed,
                        "Clean export did not match original source length and SHA-256",
                        "لم يطابق التصدير النظيف حجم الملف الأصلي وبصمته",
                        None,
                    )],
                });
            }
            emit_verify(req, ExportRoute::Original, 0, "verified_original", "none");
            Ok(VerifiedExport::Original {
                bytes: exported_bytes.len() as u64,
            })
        }
        ExportPlan::Patch(changed_parts) => {
            let reopened = read_zip_archive(exported_bytes, SandboxBudgets::default())?;
            let changed_set: BTreeSet<&str> = changed_parts.iter().map(NativeRef::as_str).collect();

            // 1. Every manifest part must still exist; untouched parts MUST have identical SHA-256!
            for part in &req.manifest.parts {
                let Some(actual_bytes) = reopened.get(part.key.as_str()) else {
                    emit_verify(
                        req,
                        ExportRoute::Patch,
                        changed_parts.len() as u64,
                        "rejected",
                        "unsafe_projection",
                    );
                    return Err(CollabError::UnsafeProjection {
                        reasons: vec![Reason::new(
                            BlockReasonCode::VerificationFailed,
                            "Reopened archive is missing an expected native part",
                            "الأرشيف المعاد فتحه يفتقد جزءًا أصليًا متوقعًا",
                            Some(part.key.clone()),
                        )],
                    });
                };

                if changed_set.contains(part.key.as_str()) {
                    // Verify patched part matches the intended projected text exactly.
                    let entity = req.manifest.native_ids.get_entity(&part.key);
                    let expected = entity.and_then(|id| req.current_doc.plain_text(id));
                    if expected.as_deref().map(str::as_bytes) != Some(actual_bytes.as_slice()) {
                        emit_verify(
                            req,
                            ExportRoute::Patch,
                            changed_parts.len() as u64,
                            "rejected",
                            "unsafe_projection",
                        );
                        return Err(CollabError::UnsafeProjection {
                            reasons: vec![Reason::new(
                                BlockReasonCode::VerificationFailed,
                                "Reopened patched part did not match intended semantic content",
                                "الجزء المعدَّل بعد إعادة الفتح لم يطابق المحتوى الدلالي المقصود",
                                Some(part.key.clone()),
                            )],
                        });
                    }
                } else if sha256_bytes(actual_bytes) != part.digest {
                    emit_verify(
                        req,
                        ExportRoute::Patch,
                        changed_parts.len() as u64,
                        "rejected",
                        "unsafe_projection",
                    );
                    return Err(CollabError::UnsafeProjection {
                        reasons: vec![Reason::new(
                            BlockReasonCode::OpaqueDependencyChanged,
                            "Untouched native part digest changed during export",
                            "تغيّرت بصمة جزء أصلي غير معدَّل أثناء التصدير",
                            Some(part.key.clone()),
                        )],
                    });
                }
            }

            // 2. Verify no unexpected extra parts were silently injected.
            if reopened.len() != req.manifest.parts.len() {
                emit_verify(
                    req,
                    ExportRoute::Patch,
                    changed_parts.len() as u64,
                    "rejected",
                    "unsafe_projection",
                );
                return Err(CollabError::UnsafeProjection {
                    reasons: vec![Reason::new(
                        BlockReasonCode::VerificationFailed,
                        "Reopened archive part count diverged from preservation manifest",
                        "اختلف عدد أجزاء الأرشيف المعاد فتحه عن بيان الحفظ",
                        None,
                    )],
                });
            }

            emit_verify(
                req,
                ExportRoute::Patch,
                changed_parts.len() as u64,
                "verified_patch",
                "none",
            );
            Ok(VerifiedExport::Patched {
                changed_parts: changed_parts.len(),
            })
        }
    }
}

fn emit_verify(
    req: &ProjectionRequest<'_>,
    route: ExportRoute,
    changed_parts: u64,
    outcome: &'static str,
    reason: &'static str,
) {
    tracing::info!(
        name: "preservation.verify",
        codec = req.codec.as_str(),
        schema = u64::from(req.schema),
        epoch = u64::from(req.epoch),
        pending_count = 0u64,
        changed_parts = changed_parts,
        export_route = route.as_str(),
        outcome = outcome,
        reason = reason,
    );
}
