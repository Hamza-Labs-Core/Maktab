//! Wathaeq PDF engine session for the browser-local WASM worker.
//!
//! Delegates all PDF parsing, decryption, security inspection, preflight, text extraction,
//! Arabic search, bounded region rendering and incremental writing to upstream
//! `wathaeq-core` and `wathaeq-render`, while maintaining deterministic `PageSlotId`
//! identities and strict browser resource budgets.

mod form;
pub mod slots;
pub mod tiles;

use crate::dispatch::EngineSession;
use crate::fonts::{sha256, FontStore};
use crate::limits::{duration_bucket, Limits};
use crate::pixels::{checked_len, Surface};
use maktab_protocol::web::frame::{Command, Meta, Op, PdfEdit, Point, Viewport, Window};
use maktab_protocol::web::patch::{
    Affinity, Node, Patch, PatchStatus, Role, Selection, TextPoint, MAX_PATCH_NODES,
};
use maktab_protocol::web::pdf::{
    sanitize_safe_external_link, CropKey, LinkKind, PageSlotId, PageSummary, PartialReason,
    PdfCacheOutcome, PdfDocumentSummary, PdfLink, PdfOpKind, PdfReadOnlyReason, PdfSaveMode,
    PdfSearchMatch, PdfSearchQuery, PdfSearchResults, PdfTileRequest, RegionPx, SecurityReport,
    SlotRect, UnlockInput, MAX_MATCH_RECTS, MAX_MATCH_SNIPPET_BYTES, MAX_PAGE_LABEL_BYTES,
    MAX_PARTIAL_REASONS, MAX_PDF_SUMMARY_LINKS, MAX_PDF_SUMMARY_PAGES, MAX_SEARCH_MATCHES,
    TILE_SIZE_PX,
};
use maktab_protocol::web::studio::{StudioAsk, StudioView};
use maktab_protocol::web::{LocalFormat, WebEngine, WebErrorCode};
use slots::SlotTable;
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use tiles::{
    map_preflight_violation, map_wathaeq_error, rendered_rect_to_slot_rect, RenderOptions,
    WathaeqRegionRenderer,
};
use wathaeq_core::{
    extract_embedded_images, find_matches_bounded, page_boxes, sanitize_external_url, Document,
    EditSession, Error as WathaeqError, Limits as WathaeqLimits, LinkTarget, PdfBuilder, PdfVal,
    PreflightReport, SaveMode,
};
use wathaeq_render::{region_page_dimensions, region_preflight, RenderCache};

/// Document-wide memory and parsing ceilings enforced inside the browser WASM worker.
pub fn web_wathaeq_limits() -> WathaeqLimits {
    WathaeqLimits {
        max_input_bytes: 64 * 1024 * 1024,
        max_stream_bytes: 16 * 1024 * 1024,
        max_total_decompressed_bytes: 64 * 1024 * 1024,
        max_image_pixels: 16_000_000,
        // Copies of pages, drawn in place of those with a picture that is too large.
        max_stand_in_bytes: 64 * 1024 * 1024,
        ..WathaeqLimits::attachment()
    }
    .clamped()
}

/// Real monotonic / wall millisecond clock used whenever no test clock is injected.
#[cfg(target_arch = "wasm32")]
fn default_clock_ms() -> u64 {
    js_sys::Date::now() as u64
}

/// Real monotonic millisecond clock on native targets.
#[cfg(not(target_arch = "wasm32"))]
fn default_clock_ms() -> u64 {
    static EPOCH: OnceLock<std::time::Instant> = OnceLock::new();
    EPOCH
        .get_or_init(std::time::Instant::now)
        .elapsed()
        .as_millis()
        .min(u64::MAX as u128) as u64
}

struct CachedPagePreflight {
    report: Option<PreflightReport>,
    reasons: Vec<PartialReason>,
}

/// Stateful Wathaeq engine session inside the dedicated `wathaeq` WASM worker.
pub struct WathaeqSession {
    digest: [u8; 32],
    // Only a locked PDF needs a separate buffer for another unlock attempt.
    locked_bytes: Option<Vec<u8>>,
    document: Option<Arc<Document>>,
    labels: Vec<wathaeq_core::PageLabelRange>,
    edit_session: Option<EditSession>,
    slots: Option<SlotTable>,
    /// Changes that wrote the file anew.
    rewrites: form::Rewrites,
    doc_partial_reasons: Vec<PartialReason>,
    page_preflight: Vec<OnceLock<CachedPagePreflight>>,
    page_image_only: Vec<OnceLock<bool>>,
    rev: u32,
    clock: fn() -> u64,
    cancel: Arc<AtomicBool>,
}

impl Default for WathaeqSession {
    fn default() -> Self {
        Self::new()
    }
}

impl WathaeqSession {
    pub fn new() -> Self {
        Self {
            digest: [0u8; 32],
            locked_bytes: None,
            document: None,
            labels: Vec::new(),
            edit_session: None,
            slots: None,
            rewrites: form::Rewrites::default(),
            doc_partial_reasons: Vec::new(),
            page_preflight: Vec::new(),
            page_image_only: Vec::new(),
            rev: 0,
            clock: default_clock_ms,
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Cooperative cancellation flag shared with `region_preflight`, `render_region_with_preflight`,
    /// `paint`, and `find_matches_bounded`.
    pub fn cancel_token(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.cancel)
    }

    pub fn fingerprint(&self) -> Option<[u8; 32]> {
        let slots = self.slots.as_ref()?;
        if self.locked_bytes.is_none() && self.document.is_none() {
            return None;
        }
        let mut buf = Vec::new();
        buf.extend_from_slice(b"wathaeq-state-v3");
        buf.extend_from_slice(&self.digest);
        buf.push(u8::from(self.locked_bytes.is_some()));
        slots.write_fingerprint(&mut buf);
        self.rewrites.write_fingerprint(&mut buf);
        Some(sha256(&buf))
    }

    fn elapsed_bucket_since(&self, started: u64) -> &'static str {
        duration_bucket((self.clock)().saturating_sub(started))
    }

    fn base_document(&self) -> Option<&Arc<Document>> {
        self.document.as_ref()
    }

    /// The parsed document owns the input. Wathaeq's editor needs another full
    /// copy for incremental saves. Keep that allocation off the viewing path.
    #[tracing::instrument(level = "debug", skip_all, fields(engine = "wathaeq"))]
    fn new_edit_session(doc: &Arc<Document>) -> EditSession {
        EditSession::from_document(Arc::clone(doc), doc.raw_pdf().data().as_ref().to_vec())
    }

    fn editor(&mut self) -> Result<(&mut SlotTable, &mut EditSession), WebErrorCode> {
        let doc = self.document.as_ref().ok_or(WebErrorCode::Conflict)?;
        let slots = self.slots.as_mut().ok_or(WebErrorCode::Conflict)?;
        let session = self
            .edit_session
            .get_or_insert_with(|| Self::new_edit_session(doc));
        Ok((slots, session))
    }

    fn page_label(&self, index: usize) -> String {
        let labels = self
            .edit_session
            .as_ref()
            .map_or(self.labels.as_slice(), EditSession::page_labels);
        let label = wathaeq_core::format_page_label(labels, index);
        if label.is_empty() {
            (index + 1).to_string()
        } else {
            truncate_utf8(&label, MAX_PAGE_LABEL_BYTES)
        }
    }

    /// Compute the security and permission report strictly from Wathaeq's inspection
    /// (covering xref streams, object streams, real `/P` bits and signatures).
    fn security_report(&self) -> SecurityReport {
        if self.locked_bytes.is_some() {
            return SecurityReport {
                encrypted: true,
                password_required: true,
                has_signatures: false,
                signature_count: 0,
                signature_verified: false,
                allow_modify: false,
                allow_copy: false,
                allow_print: false,
                restricted: false,
                can_save_incremental: false,
                read_only_reason: PdfReadOnlyReason::Encrypted,
            };
        }
        let Some(doc) = self.base_document() else {
            return SecurityReport::default();
        };
        let rep = doc.security_report();
        let encrypted = rep.encryption.encrypted
            || self
                .edit_session
                .as_ref()
                .is_some_and(EditSession::requires_decrypt_consent);
        let has_signatures = !rep.signatures.is_empty();
        let signature_count = rep.signatures.len().min(u32::MAX as usize) as u32;
        // Always false pending revision-aware cryptographic verification and DocMDP policy.
        let signature_verified = false;
        let (allow_print, allow_modify, allow_copy) = if encrypted {
            match rep.encryption.permissions {
                Some(p) => (
                    (p & (1 << 2)) != 0,
                    (p & (1 << 3)) != 0,
                    (p & (1 << 4)) != 0,
                ),
                // Fail closed when an encrypted PDF omits `/P`.
                None => (false, false, false),
            }
        } else {
            (true, true, true)
        };
        let restricted = encrypted && (!allow_copy || !allow_modify);
        let truncated_pages = doc.has_unexposed_pages();
        let can_save_incremental =
            !encrypted && !has_signatures && !restricted && allow_modify && !truncated_pages;
        let read_only_reason = if has_signatures {
            PdfReadOnlyReason::Signed
        } else if restricted {
            PdfReadOnlyReason::Restricted
        } else if encrypted {
            PdfReadOnlyReason::Encrypted
        } else if truncated_pages {
            PdfReadOnlyReason::Unsupported
        } else {
            PdfReadOnlyReason::None
        };
        SecurityReport {
            encrypted,
            password_required: false,
            has_signatures,
            signature_count,
            signature_verified,
            allow_modify,
            allow_copy,
            allow_print,
            restricted,
            can_save_incremental,
            read_only_reason,
        }
    }

    fn init_unlocked(&mut self, doc: Document) {
        let page_count = doc.page_count();
        let mut doc_reasons = Vec::new();
        if doc.has_unexposed_pages() {
            push_reason(&mut doc_reasons, PartialReason::PageLimit);
        }
        if doc.security_report().oversized_images > 0 {
            push_reason(&mut doc_reasons, PartialReason::ImageLimit);
        }
        if doc.truncated() && !doc_reasons.contains(&PartialReason::PageLimit) {
            push_reason(&mut doc_reasons, PartialReason::ResourceLimit);
        }

        let slots = SlotTable::from_page_count(&self.digest, page_count as u32);
        self.locked_bytes = None;
        self.labels = wathaeq_core::read_page_labels(&doc);
        self.document = Some(Arc::new(doc));
        self.edit_session = None;
        self.slots = Some(slots);
        self.rewrites = form::Rewrites::default();
        self.doc_partial_reasons = doc_reasons;
        self.page_preflight = (0..page_count).map(|_| OnceLock::new()).collect();
        self.page_image_only = (0..page_count).map(|_| OnceLock::new()).collect();
        self.rev = 0;
    }

    /// Lazily run `wathaeq_render::region_preflight` once for `source_page` and cache both
    /// the upstream `PreflightReport` (reused across every tile of that page) and its mapped
    /// allowlisted partial reasons. A cancelled preflight returns `Err(WebErrorCode::Cancelled)`
    /// without poisoning the per-page cache.
    fn cached_preflight(&self, source_page: usize) -> Result<&CachedPagePreflight, WebErrorCode> {
        let cell = self
            .page_preflight
            .get(source_page)
            .ok_or(WebErrorCode::Conflict)?;
        if let Some(entry) = cell.get() {
            return Ok(entry);
        }
        if self.cancel.load(Ordering::Relaxed) {
            return Err(WebErrorCode::Cancelled);
        }
        let doc = self.base_document().ok_or(WebErrorCode::Conflict)?;
        let mut reasons = Vec::new();
        let entry = match region_preflight(doc, source_page, self.cancel.as_ref()) {
            Ok(report) => {
                for &v in &report.violations {
                    push_reason(&mut reasons, map_preflight_violation(v));
                }
                CachedPagePreflight {
                    report: Some(report),
                    reasons,
                }
            }
            Err(WathaeqError::Cancelled) => return Err(WebErrorCode::Cancelled),
            Err(_) => {
                push_reason(&mut reasons, PartialReason::ResourceLimit);
                CachedPagePreflight {
                    report: None,
                    reasons,
                }
            }
        };
        let _ = cell.set(entry);
        cell.get().ok_or(WebErrorCode::Limit)
    }

    fn preflight_page_lazy(&self, source_page: usize) -> Result<&[PartialReason], WebErrorCode> {
        self.cached_preflight(source_page)
            .map(|entry| entry.reasons.as_slice())
    }

    /// Lazily detect whether `source_page` has no extractable text and contains embedded images.
    /// Propagates `Err(WebErrorCode::Cancelled)` without poisoning the per-page cache.
    fn page_is_image_only_lazy(&self, source_page: usize) -> Result<bool, WebErrorCode> {
        let Some(cell) = self.page_image_only.get(source_page) else {
            return Ok(false);
        };
        if let Some(&cached) = cell.get() {
            return Ok(cached);
        }
        let Some(doc) = self.base_document() else {
            return Ok(false);
        };
        let Ok(pt) = doc.page_text(source_page) else {
            return Ok(false);
        };
        let image_only = if !pt.text.trim().is_empty() {
            false
        } else if self
            .preflight_page_lazy(source_page)?
            .contains(&PartialReason::ImageLimit)
        {
            true
        } else {
            extract_embedded_images(doc, Some(&[source_page]))
                .map(|imgs| !imgs.is_empty())
                .unwrap_or(false)
        };
        let _ = cell.set(image_only);
        Ok(image_only)
    }

    fn effective_crop_key(doc: &Document, source_page: usize) -> CropKey {
        if let Ok(boxes) = page_boxes(doc, source_page) {
            // Intersect `/CropBox` with `/MediaBox` identically to `hayro_syntax::Page`.
            let x0 = boxes.crop.x0.max(boxes.media.x0);
            let y0 = boxes.crop.y0.max(boxes.media.y0);
            let x1 = boxes.crop.x1.min(boxes.media.x1);
            let y1 = boxes.crop.y1.min(boxes.media.y1);
            if let Some(key) = CropKey::from_points(x0, y0, x1, y1) {
                return key;
            }
            if let Some(key) = CropKey::from_points(
                boxes.media.x0,
                boxes.media.y0,
                boxes.media.x1,
                boxes.media.y1,
            ) {
                return key;
            }
        }
        CropKey {
            x0_q: 0,
            y0_q: 0,
            x1_q: 61_200,
            y1_q: 79_200,
        }
    }

    fn meta(&self) -> Result<Meta, WebErrorCode> {
        let slots = self.slots.as_ref().ok_or(WebErrorCode::Conflict)?;
        let security = self.security_report();
        let rtl = self
            .base_document()
            .and_then(|doc| {
                slots
                    .live()
                    .first()
                    .and_then(|s| doc.page_text(s.source_page as usize).ok())
            })
            .is_some_and(|pt| text_is_rtl(&pt.text));
        Ok(Meta {
            format: LocalFormat::Pdf,
            blocks: slots.live().len().min(u32::MAX as usize) as u32,
            editable: self.locked_bytes.is_none() && security.can_save_incremental,
            rtl,
            across: [0; 4],
            fingerprint: self.fingerprint().unwrap_or([0; 32]),
        })
    }

    fn build_summary(&self) -> Result<PdfDocumentSummary, WebErrorCode> {
        let slots = self.slots.as_ref().ok_or(WebErrorCode::Conflict)?;
        let security = self.security_report();
        let mut pages = Vec::new();
        let mut links = Vec::new();
        let mut next_link_id = 1u32;

        if let Some(doc) = self.base_document() {
            // Eagerly classify image-only on small/medium docs; for large docs keep it lazy
            // so opening a 500-page PDF stays O(1) on page 0.
            let eager_page_details = slots.live().len() <= 64;

            for (live_idx, slot) in slots.live().iter().take(MAX_PDF_SUMMARY_PAGES).enumerate() {
                let src = slot.source_page as usize;
                let Ok(info) = doc.page_info(src) else {
                    continue;
                };
                let crop = Self::effective_crop_key(doc, src);
                let mut page_link_count = 0u16;
                if let Ok(page_links) = doc.page_links(src) {
                    for pl in page_links {
                        if links.len() >= MAX_PDF_SUMMARY_LINKS {
                            break;
                        }
                        let (kind, target) = match &pl.target {
                            LinkTarget::InternalPage(base_idx) => {
                                if let Some(target_live) = slots
                                    .live()
                                    .iter()
                                    .position(|s| s.source_page as usize == *base_idx)
                                {
                                    (LinkKind::InternalPage(target_live as u32), String::new())
                                } else {
                                    (LinkKind::BlockedAction, String::new())
                                }
                            }
                            LinkTarget::ExternalUri(uri) => {
                                match sanitize_external_url(uri)
                                    .and_then(|u| sanitize_safe_external_link(&u))
                                {
                                    Some(clean) => (LinkKind::SafeExternal, clean),
                                    None => (LinkKind::BlockedAction, String::new()),
                                }
                            }
                            LinkTarget::Blocked(_) => (LinkKind::BlockedAction, String::new()),
                        };
                        links.push(PdfLink {
                            id: next_link_id,
                            slot: slot.id,
                            rect: rendered_rect_to_slot_rect(
                                info.width,
                                info.height,
                                info.rotation,
                                pl.rect,
                            ),
                            kind,
                            target,
                        });
                        next_link_id = next_link_id.saturating_add(1);
                        page_link_count = page_link_count.saturating_add(1);
                    }
                }

                let partial_reasons = if live_idx == 0 {
                    self.preflight_page_lazy(src)?.to_vec()
                } else {
                    self.page_preflight
                        .get(src)
                        .and_then(OnceLock::get)
                        .map(|entry| entry.reasons.clone())
                        .unwrap_or_default()
                };
                let image_only = if eager_page_details || live_idx == 0 {
                    self.page_is_image_only_lazy(src)?
                } else {
                    self.page_image_only
                        .get(src)
                        .and_then(OnceLock::get)
                        .copied()
                        .unwrap_or(false)
                };
                let label = self.page_label(live_idx);
                pages.push(PageSummary {
                    slot: slot.id,
                    source_page: slot.source_page,
                    label,
                    crop,
                    width_pt_bits: info.width.to_bits(),
                    height_pt_bits: info.height.to_bits(),
                    initial_rotation: info.rotation,
                    organizer_rotation: slot.rotation,
                    image_only,
                    partial_reasons,
                    link_count: page_link_count,
                });
            }
        }

        Ok(PdfDocumentSummary {
            rev: self.rev,
            page_count: if self.locked_bytes.is_some() {
                0
            } else {
                slots.live().len() as u32
            },
            security,
            pages,
            links,
            can_undo: self.locked_bytes.is_none() && (slots.can_undo() || self.rewrites.can_undo()),
            can_redo: self.locked_bytes.is_none() && (slots.can_redo() || self.rewrites.can_redo()),
            dirty: self.locked_bytes.is_none()
                && (slots.is_dirty()
                    || self.rewrites.can_undo()
                    || self
                        .edit_session
                        .as_ref()
                        .is_some_and(EditSession::is_dirty)),
            has_deleted_pages: self.locked_bytes.is_none() && slots.has_deleted_pages(),
            partial_reasons: self.doc_partial_reasons.clone(),
        })
    }

    fn first_partial_reason(&self) -> PartialReason {
        self.doc_partial_reasons
            .first()
            .copied()
            .or_else(|| {
                self.page_preflight
                    .first()
                    .and_then(OnceLock::get)
                    .and_then(|entry| entry.reasons.first().copied())
            })
            .unwrap_or(PartialReason::None)
    }

    fn build_page_patch(&self, window: Window) -> Result<Patch, WebErrorCode> {
        let slots = self.slots.as_ref().ok_or(WebErrorCode::Conflict)?;
        let security = self.security_report();
        let fp = self.fingerprint().unwrap_or([0; 32]);
        if self.locked_bytes.is_some() {
            return Ok(Patch {
                rev: self.rev,
                view: 0,
                fingerprint: fp,
                upserts: Vec::new(),
                removed: Vec::new(),
                focus: None,
                status: PatchStatus::ReadOnly,
            });
        }
        let doc = self.base_document().ok_or(WebErrorCode::Conflict)?;
        let start = window.start as usize;
        let len = (window.len as usize).min(MAX_PATCH_NODES);
        let mut upserts = Vec::new();
        let mut any_partial = !self.doc_partial_reasons.is_empty();
        for slot in slots.live().iter().skip(start).take(len) {
            let src = slot.source_page as usize;
            let reasons = self.preflight_page_lazy(src)?;
            if !reasons.is_empty() {
                any_partial = true;
            }
            let text = doc
                .page_text(src)
                .map(|pt| {
                    if pt.truncated {
                        any_partial = true;
                    }
                    pt.text.clone()
                })
                .unwrap_or_default();
            upserts.push(Node {
                id: slot.id.semantic_id(),
                role: Role::Page,
                rtl: text_is_rtl(&text),
                text,
            });
        }
        let status = if start.saturating_add(len) < slots.live().len() || any_partial {
            PatchStatus::Partial
        } else if !security.can_save_incremental {
            PatchStatus::ReadOnly
        } else {
            PatchStatus::Complete
        };
        Ok(Patch {
            rev: self.rev,
            view: 0,
            fingerprint: fp,
            upserts,
            removed: Vec::new(),
            focus: slots.live().first().map(|s| s.id.semantic_id()),
            status,
        })
    }

    /// Map a slot-based organizer edit onto both `EditSession` and `SlotTable` atomically.
    fn apply_organizer_edit(&mut self, edit: &PdfEdit) -> Result<Vec<u64>, WebErrorCode> {
        // Steps in the page table came after the file was last written anew.
        let slots = self.slots.as_ref().ok_or(WebErrorCode::Conflict)?;
        let turns_file = match edit {
            PdfEdit::Undo if !slots.can_undo() => self.rewrites.can_undo().then_some(true),
            PdfEdit::Redo if !slots.can_redo() => self.rewrites.can_redo().then_some(false),
            _ => None,
        };
        if let Some(back) = turns_file {
            self.turn_file(back)?;
            return Ok(Vec::new());
        }
        let (slots, session) = self.editor()?;
        let before_ids: Vec<u64> = slots.live().iter().map(|s| s.id.semantic_id()).collect();

        match edit {
            PdfEdit::ImportXfdf(data) => {
                let count = wathaeq_core::marks::exchange::import(session, data.as_bytes())
                    .map_err(|_| WebErrorCode::UnsafeExport)?;
                if count > 0 {
                    slots.apply(edit)?;
                }
            }
            PdfEdit::Reorder(order) => {
                if order.len() != slots.live().len() || order.is_empty() {
                    return Err(WebErrorCode::Conflict);
                }
                let mut seen = BTreeSet::new();
                let mut perm = Vec::with_capacity(order.len());
                for &id in order {
                    if !seen.insert(id) {
                        return Err(WebErrorCode::Conflict);
                    }
                    let pos = slots.position_of(id).ok_or(WebErrorCode::Conflict)?;
                    perm.push(pos);
                }
                session
                    .reorder_pages(&perm)
                    .map_err(|e| map_wathaeq_error(&e))?;
                if let Err(code) = slots.apply(edit) {
                    let _ = session.undo();
                    return Err(code);
                }
            }
            PdfEdit::Move { slot, to } => {
                let from = slots.position_of(*slot).ok_or(WebErrorCode::Conflict)?;
                let target = *to as usize;
                let count = slots.live().len();
                if target >= count || from == target {
                    return Err(WebErrorCode::Conflict);
                }
                let mut perm: Vec<usize> = (0..count).collect();
                let moved = perm.remove(from);
                perm.insert(target, moved);
                session
                    .reorder_pages(&perm)
                    .map_err(|e| map_wathaeq_error(&e))?;
                if let Err(code) = slots.apply(edit) {
                    let _ = session.undo();
                    return Err(code);
                }
            }
            PdfEdit::Rotate(targets, delta) => {
                if targets.is_empty() || !maktab_protocol::web::pdf::valid_rotation_delta(*delta) {
                    return Err(WebErrorCode::BadFrame);
                }
                let mut seen = BTreeSet::new();
                let mut indices = Vec::with_capacity(targets.len());
                for &id in targets {
                    if !seen.insert(id) {
                        return Err(WebErrorCode::Conflict);
                    }
                    let pos = slots.position_of(id).ok_or(WebErrorCode::Conflict)?;
                    indices.push(pos);
                }
                if *delta != 0 {
                    session
                        .rotate_pages(&indices, i32::from(*delta))
                        .map_err(|e| map_wathaeq_error(&e))?;
                    if let Err(code) = slots.apply(edit) {
                        let _ = session.undo();
                        return Err(code);
                    }
                }
            }
            PdfEdit::Delete(targets) => {
                if targets.is_empty() {
                    return Err(WebErrorCode::BadFrame);
                }
                let mut seen = BTreeSet::new();
                let mut indices = Vec::with_capacity(targets.len());
                for &id in targets {
                    if !seen.insert(id) {
                        return Err(WebErrorCode::Conflict);
                    }
                    let pos = slots.position_of(id).ok_or(WebErrorCode::Conflict)?;
                    indices.push(pos);
                }
                if seen.len() >= slots.live().len() {
                    return Err(WebErrorCode::Conflict);
                }
                session
                    .delete_pages(&indices)
                    .map_err(|e| map_wathaeq_error(&e))?;
                if let Err(code) = slots.apply(edit) {
                    let _ = session.undo();
                    return Err(code);
                }
            }
            PdfEdit::Undo => {
                if !slots.can_undo() || !session.can_undo() {
                    return Err(WebErrorCode::Conflict);
                }
                slots.apply(&PdfEdit::Undo)?;
                let _ = session.undo();
            }
            PdfEdit::Redo => {
                if !slots.can_redo() || !session.can_redo() {
                    return Err(WebErrorCode::Conflict);
                }
                slots.apply(&PdfEdit::Redo)?;
                let _ = session.redo();
            }
        }

        let after_ids: Vec<u64> = slots.live().iter().map(|s| s.id.semantic_id()).collect();
        let removed = before_ids
            .into_iter()
            .filter(|id| !after_ids.contains(id))
            .collect();
        Ok(removed)
    }
}

impl EngineSession for WathaeqSession {
    fn set_clock(&mut self, clock: fn() -> u64) {
        self.clock = clock;
    }

    fn cancel_work(&mut self) {
        self.cancel.store(true, Ordering::SeqCst);
    }

    fn reset_cancel(&mut self) {
        self.cancel.store(false, Ordering::SeqCst);
    }

    fn open(&mut self, format: LocalFormat, bytes: &[u8]) -> Result<Meta, WebErrorCode> {
        self.cancel.store(false, Ordering::SeqCst);
        let started = (self.clock)();
        if format == LocalFormat::Xfdf {
            if bytes.len() > web_wathaeq_limits().max_input_bytes {
                return Err(WebErrorCode::Limit);
            }
            let mut meta = self.create(false)?;
            let (_, session) = self.editor()?;
            wathaeq_core::marks::exchange::import(session, bytes)
                .map_err(|_| WebErrorCode::BadFrame)?;
            meta.format = format;
            return Ok(meta);
        }
        if format != LocalFormat::Pdf {
            return Err(WebErrorCode::Unsupported);
        }
        let limits = web_wathaeq_limits();
        if bytes.is_empty() {
            tracing::warn!(
                name: "pdf.open",
                engine = WebEngine::Wathaeq.as_str(),
                op_kind = PdfOpKind::Open.as_str(),
                outcome = "failed",
                code = WebErrorCode::BadFrame.as_str(),
                elapsed_bucket = self.elapsed_bucket_since(started),
                "pdf open rejected"
            );
            return Err(WebErrorCode::BadFrame);
        }
        if bytes.len() > limits.max_input_bytes {
            tracing::warn!(
                name: "pdf.open",
                engine = WebEngine::Wathaeq.as_str(),
                op_kind = PdfOpKind::Open.as_str(),
                outcome = "failed",
                code = WebErrorCode::Limit.as_str(),
                elapsed_bucket = self.elapsed_bucket_since(started),
                "pdf open rejected"
            );
            return Err(WebErrorCode::Limit);
        }

        self.digest = sha256(bytes);
        match Document::open(bytes.to_vec(), limits) {
            Ok(doc) => {
                self.init_unlocked(doc);
                let open_bucket = self.elapsed_bucket_since(started);
                let preflight_started = (self.clock)();
                // Lazy preflight: check page 0 on open; remaining pages preflight on demand.
                let _ = self.preflight_page_lazy(0);
                let preflight_bucket = self.elapsed_bucket_since(preflight_started);
                let security = self.security_report();
                let page_count = self.slots.as_ref().map_or(0, |s| s.live().len() as u64);
                let partial_reason = self.first_partial_reason();

                tracing::info!(
                    name: "pdf.open",
                    engine = WebEngine::Wathaeq.as_str(),
                    op_kind = PdfOpKind::Open.as_str(),
                    page_count,
                    read_only_reason = security.read_only_reason.as_str(),
                    outcome = "ok",
                    elapsed_bucket = open_bucket,
                    "pdf opened"
                );
                tracing::info!(
                    name: "pdf.preflight",
                    engine = WebEngine::Wathaeq.as_str(),
                    op_kind = PdfOpKind::Preflight.as_str(),
                    page_count,
                    partial_reason = partial_reason.as_str(),
                    read_only_reason = security.read_only_reason.as_str(),
                    outcome = "ok",
                    elapsed_bucket = preflight_bucket,
                    "pdf preflight completed"
                );
                self.meta()
            }
            Err(WathaeqError::PasswordRequired) => {
                self.locked_bytes = Some(bytes.to_vec());
                self.document = None;
                self.labels.clear();
                self.edit_session = None;
                self.slots = Some(SlotTable::from_page_count(&self.digest, 0));
                self.rewrites = form::Rewrites::default();
                self.doc_partial_reasons.clear();
                self.page_preflight.clear();
                self.page_image_only.clear();
                self.rev = 0;
                let bucket = self.elapsed_bucket_since(started);
                tracing::info!(
                    name: "pdf.open",
                    engine = WebEngine::Wathaeq.as_str(),
                    op_kind = PdfOpKind::Open.as_str(),
                    page_count = 0u64,
                    read_only_reason = PdfReadOnlyReason::Encrypted.as_str(),
                    outcome = "ok",
                    elapsed_bucket = bucket,
                    "pdf opened locked"
                );
                tracing::info!(
                    name: "pdf.preflight",
                    engine = WebEngine::Wathaeq.as_str(),
                    op_kind = PdfOpKind::Preflight.as_str(),
                    page_count = 0u64,
                    partial_reason = PartialReason::None.as_str(),
                    read_only_reason = PdfReadOnlyReason::Encrypted.as_str(),
                    outcome = "ok",
                    elapsed_bucket = bucket,
                    "pdf preflight deferred while locked"
                );
                self.meta()
            }
            Err(err) => {
                let code = map_wathaeq_error(&err);
                self.close();
                tracing::warn!(
                    name: "pdf.open",
                    engine = WebEngine::Wathaeq.as_str(),
                    op_kind = PdfOpKind::Open.as_str(),
                    outcome = "failed",
                    code = code.as_str(),
                    elapsed_bucket = self.elapsed_bucket_since(started),
                    "pdf open rejected"
                );
                Err(code)
            }
        }
    }

    fn create_as(&mut self, format: LocalFormat, rtl: bool) -> Result<Meta, WebErrorCode> {
        if !matches!(format, LocalFormat::Pdf | LocalFormat::Xfdf) {
            return Err(WebErrorCode::Unsupported);
        }
        let mut meta = self.create(rtl)?;

        meta.format = format;
        Ok(meta)
    }

    fn create(&mut self, _rtl: bool) -> Result<Meta, WebErrorCode> {
        let bytes = build_blank_pdf()?;
        self.open(LocalFormat::Pdf, &bytes)
    }

    fn apply(&mut self, op: &Op, _fonts: &FontStore) -> Result<Patch, WebErrorCode> {
        let started = (self.clock)();
        let op_kind = match &op.command {
            Command::Pdf(edit) => edit.op_kind(),
            Command::Studio(edit) => edit.pdf_kind(),
            _ => return Err(WebErrorCode::Unsupported),
        };
        let Some(slots) = self.slots.as_ref() else {
            return Err(WebErrorCode::Conflict);
        };
        let before: Vec<PageSlotId> = slots.live().iter().map(|slot| slot.id).collect();
        let security = self.security_report();
        if self.locked_bytes.is_some()
            || !security.can_save_incremental
            || !security.allow_modify
            || security.encrypted
            || security.has_signatures
            || security.restricted
        {
            tracing::warn!(
                name: "pdf.organize",
                engine = WebEngine::Wathaeq.as_str(),
                op_kind = op_kind.as_str(),
                read_only_reason = security.read_only_reason.as_str(),
                outcome = "denied",
                code = WebErrorCode::Permission.as_str(),
                elapsed_bucket = self.elapsed_bucket_since(started),
                "pdf organize refused on read-only document"
            );
            return Err(WebErrorCode::Permission);
        }
        let done = match &op.command {
            Command::Pdf(edit) => self.apply_organizer_edit(edit).inspect(|_| {
                if !matches!(edit, PdfEdit::Undo | PdfEdit::Redo) {
                    self.rewrites.forget_redo();
                }
            }),
            Command::Studio(edit) => self.apply_studio(op, edit),
            _ => Err(WebErrorCode::Unsupported),
        };
        let mut removed = match done {
            Ok(removed) => removed,
            Err(code) => {
                tracing::warn!(
                    name: "pdf.organize",
                    engine = WebEngine::Wathaeq.as_str(),
                    op_kind = op_kind.as_str(),
                    outcome = "failed",
                    code = code.as_str(),
                    elapsed_bucket = self.elapsed_bucket_since(started),
                    "pdf organize rejected"
                );
                return Err(code);
            }
        };
        self.rev = self.rev.saturating_add(1);
        if let Some(slots) = self.slots.as_ref().filter(|_| removed.is_empty()) {
            // Another file can have other pages.
            let gone = before.iter().filter(|id| slots.position_of(**id).is_none());
            removed.extend(gone.map(|id| id.semantic_id()));
        }
        let page_count = self.slots.as_ref().map_or(0, |s| s.live().len() as u64);

        tracing::info!(
            name: "pdf.organize",
            engine = WebEngine::Wathaeq.as_str(),
            op_kind = op_kind.as_str(),
            page_count,
            outcome = "ok",
            elapsed_bucket = self.elapsed_bucket_since(started),
            "pdf organize committed"
        );

        let mut patch = self.build_page_patch(Window {
            start: 0,
            len: MAX_PATCH_NODES as u32,
        })?;
        patch.removed = removed;
        Ok(patch)
    }

    fn paint(
        &mut self,
        view: Viewport,
        limits: &Limits,
        _fonts: &FontStore,
    ) -> Result<Surface, WebErrorCode> {
        let slots = self.slots.as_ref().ok_or(WebErrorCode::Conflict)?;
        let len = checked_len(view.w, view.h, limits.max_surface_px)?;
        if self.locked_bytes.is_some() || slots.live().is_empty() {
            let mut data = Vec::new();
            data.try_reserve_exact(len)
                .map_err(|_| WebErrorCode::Limit)?;
            data.resize(len, 240);
            return Ok(Surface {
                w: view.w,
                h: view.h,
                stride: view.w * 4,
                premultiplied: false,
                partial: self.locked_bytes.is_some(),
                data,
            });
        }

        let slot = slots.live()[0];
        let src = slot.source_page as usize;
        if self.cancel.load(Ordering::Relaxed) {
            return Err(WebErrorCode::Cancelled);
        }
        let preflight = self
            .cached_preflight(src)?
            .report
            .as_ref()
            .ok_or(WebErrorCode::Limit)?;
        let doc = self.base_document().ok_or(WebErrorCode::Conflict)?;
        let scale = (f64::from(view.scale) / f64::from(Viewport::UNIT_SCALE)) as f32;
        let (full_w, full_h, _) = region_page_dimensions(doc, src, scale, slot.rotation)
            .map_err(|e| map_wathaeq_error(&e))?;

        let mut out = Vec::new();
        out.try_reserve_exact(len)
            .map_err(|_| WebErrorCode::Limit)?;
        out.resize(len, 245);

        let renderer = WathaeqRegionRenderer;
        // Share one RenderCache across all tiles of this page and zoom level.
        let cache = RenderCache::new();
        let mut any_partial = false;
        let mut ty = 0u32;
        while ty < view.h {
            if self.cancel.load(Ordering::Relaxed) {
                return Err(WebErrorCode::Cancelled);
            }
            let tile_h = TILE_SIZE_PX.min(view.h - ty);
            let mut tx = 0u32;
            while tx < view.w {
                let tile_w = TILE_SIZE_PX.min(view.w - tx);
                let page_x = i64::from(view.x) + i64::from(tx);
                let page_y = i64::from(view.y) + i64::from(ty);
                if page_x >= 0
                    && page_y >= 0
                    && (page_x as u64) < u64::from(full_w)
                    && (page_y as u64) < u64::from(full_h)
                {
                    let region = RegionPx {
                        left: page_x as u32,
                        top: page_y as u32,
                        width: tile_w,
                        height: tile_h,
                        bleed: 1,
                    };
                    let rendered = renderer.render_region_with_preflight(
                        doc,
                        src,
                        scale,
                        RenderOptions {
                            organizer_rotation: slot.rotation,
                            view_rotation: 0,
                            ..RenderOptions::default()
                        },
                        region,
                        preflight,
                        self.cancel.as_ref(),
                        &cache,
                    )?;
                    any_partial |= rendered.partial;
                    let dst_stride = view.w as usize * 4;
                    let src_stride = rendered.stride as usize;
                    for row in 0..rendered.height as usize {
                        let dst_off = (ty as usize + row) * dst_stride + tx as usize * 4;
                        let src_off = row * src_stride;
                        out[dst_off..dst_off + src_stride]
                            .copy_from_slice(&rendered.rgba[src_off..src_off + src_stride]);
                    }
                }
                tx += tile_w;
            }
            ty += tile_h;
        }
        Ok(Surface {
            w: view.w,
            h: view.h,
            stride: view.w * 4,
            premultiplied: false,
            partial: any_partial,
            data: out,
        })
    }

    fn describe(&self, window: Window, _fonts: &FontStore) -> Result<Patch, WebErrorCode> {
        self.build_page_patch(window)
    }

    fn hit(&self, _point: Point, _fonts: &FontStore) -> Result<Selection, WebErrorCode> {
        let zero = TextPoint {
            block: 0,
            byte: 0,
            affinity: Affinity::Downstream,
        };
        Ok(Selection {
            anchor: zero,
            focus: zero,
        })
    }

    fn export(&self, format: LocalFormat) -> Result<Vec<u8>, WebErrorCode> {
        let started = (self.clock)();
        if !matches!(format, LocalFormat::Pdf | LocalFormat::Xfdf) {
            return Err(WebErrorCode::UnsafeExport);
        }
        let slots = self.slots.as_ref().ok_or(WebErrorCode::Conflict)?;
        let security = self.security_report();
        let Some(doc) = self.base_document() else {
            tracing::warn!(
                name: "pdf.save",
                engine = WebEngine::Wathaeq.as_str(),
                op_kind = PdfOpKind::SaveRefused.as_str(),
                save_mode = PdfSaveMode::Refused.as_str(),
                read_only_reason = security.read_only_reason.as_str(),
                outcome = "denied",
                code = WebErrorCode::UnsafeExport.as_str(),
                elapsed_bucket = self.elapsed_bucket_since(started),
                "pdf export refused while locked"
            );
            return Err(WebErrorCode::UnsafeExport);
        };

        // Refuse to export encrypted, restricted, or signed PDFs using Wathaeq's full
        // detection (covering xref streams, object streams and active sources).
        if self.locked_bytes.is_some()
            || security.encrypted
            || security.has_signatures
            || security.restricted
            || !security.allow_copy
        {
            tracing::warn!(
                name: "pdf.save",
                engine = WebEngine::Wathaeq.as_str(),
                op_kind = PdfOpKind::SaveRefused.as_str(),
                save_mode = PdfSaveMode::Refused.as_str(),
                read_only_reason = security.read_only_reason.as_str(),
                outcome = "denied",
                code = WebErrorCode::UnsafeExport.as_str(),
                elapsed_bucket = self.elapsed_bucket_since(started),
                "pdf export refused"
            );
            return Err(WebErrorCode::UnsafeExport);
        }

        if format == LocalFormat::Xfdf {
            let (marks, partial) = self
                .edit_session
                .as_ref()
                .map_or_else(|| Self::new_edit_session(doc).marks(), EditSession::marks);
            if partial {
                return Err(WebErrorCode::UnsafeExport);
            }
            return wathaeq_core::marks::exchange::export(&marks, false)
                .map_err(|_| WebErrorCode::UnsafeExport);
        }
        if !slots.is_dirty()
            && !self
                .edit_session
                .as_ref()
                .is_some_and(EditSession::is_dirty)
        {
            let bytes = doc.raw_pdf().data().as_ref().to_vec();
            tracing::info!(
                name: "pdf.save",
                engine = WebEngine::Wathaeq.as_str(),
                op_kind = PdfOpKind::SaveIdentical.as_str(),
                save_mode = PdfSaveMode::Unchanged.as_str(),
                page_count = slots.live().len() as u64,
                byte_len = bytes.len() as u64,
                outcome = "ok",
                elapsed_bucket = self.elapsed_bucket_since(started),
                "pdf exported unchanged"
            );
            return Ok(bytes);
        }

        let session = self
            .edit_session
            .as_ref()
            .ok_or(WebErrorCode::UnsafeExport)?;
        match session.save_bytes(SaveMode::Incremental) {
            Ok(bytes) => {
                tracing::info!(
                    name: "pdf.save",
                    engine = WebEngine::Wathaeq.as_str(),
                    op_kind = PdfOpKind::SaveIncremental.as_str(),
                    save_mode = PdfSaveMode::Incremental.as_str(),
                    page_count = slots.live().len() as u64,
                    byte_len = bytes.len() as u64,
                    outcome = "ok",
                    elapsed_bucket = self.elapsed_bucket_since(started),
                    "pdf exported incremental"
                );
                Ok(bytes)
            }
            Err(_) => {
                tracing::warn!(
                    name: "pdf.save",
                    engine = WebEngine::Wathaeq.as_str(),
                    op_kind = PdfOpKind::SaveRefused.as_str(),
                    save_mode = PdfSaveMode::Refused.as_str(),
                    read_only_reason = security.read_only_reason.as_str(),
                    outcome = "denied",
                    code = WebErrorCode::UnsafeExport.as_str(),
                    elapsed_bucket = self.elapsed_bucket_since(started),
                    "pdf incremental export refused"
                );
                Err(WebErrorCode::UnsafeExport)
            }
        }
    }

    fn close(&mut self) {
        self.cancel.store(true, Ordering::SeqCst);
        self.locked_bytes = None;
        self.document = None;
        self.labels.clear();
        self.digest = [0; 32];
        self.edit_session = None;
        self.slots = None;
        self.rewrites = form::Rewrites::default();
        self.doc_partial_reasons.clear();
        self.page_preflight.clear();
        self.page_image_only.clear();
        self.rev = 0;
    }

    fn studio_ask(&mut self, ask: &StudioAsk, _bytes: &[u8]) -> Result<StudioView, WebErrorCode> {
        self.form_ask(ask)
    }

    fn pdf_inspect(&self) -> Result<PdfDocumentSummary, WebErrorCode> {
        self.build_summary()
    }

    fn pdf_page_meta(&self, index: u32) -> Result<PageSummary, WebErrorCode> {
        let slots = self.slots.as_ref().ok_or(WebErrorCode::Conflict)?;
        if self.locked_bytes.is_some() {
            return Err(WebErrorCode::Permission);
        }
        let live_idx = index as usize;
        let slot = slots.live().get(live_idx).ok_or(WebErrorCode::Conflict)?;
        let src = slot.source_page as usize;
        let doc = self.base_document().ok_or(WebErrorCode::Conflict)?;
        let info = doc.page_info(src).map_err(|e| map_wathaeq_error(&e))?;
        let crop = Self::effective_crop_key(doc, src);
        let link_count = doc
            .page_links(src)
            .map(|links| links.len().min(u16::MAX as usize) as u16)
            .unwrap_or(0);
        let partial_reasons = self.preflight_page_lazy(src)?.to_vec();
        let image_only = self.page_is_image_only_lazy(src)?;
        let label = self.page_label(live_idx);
        Ok(PageSummary {
            slot: slot.id,
            source_page: slot.source_page,
            label,
            crop,
            width_pt_bits: info.width.to_bits(),
            height_pt_bits: info.height.to_bits(),
            initial_rotation: info.rotation,
            organizer_rotation: slot.rotation,
            image_only,
            partial_reasons,
            link_count,
        })
    }

    fn pdf_page_meta_by_slot(&self, slot: PageSlotId) -> Result<(u32, PageSummary), WebErrorCode> {
        let slots = self.slots.as_ref().ok_or(WebErrorCode::Conflict)?;
        if self.locked_bytes.is_some() {
            return Err(WebErrorCode::Permission);
        }
        let live_idx = slots.position_of(slot).ok_or(WebErrorCode::Conflict)?;
        let index = u32::try_from(live_idx).map_err(|_| WebErrorCode::Limit)?;
        let page = self.pdf_page_meta(index)?;
        Ok((index, page))
    }

    fn pdf_unlock(&mut self, input: &UnlockInput) -> Result<PdfDocumentSummary, WebErrorCode> {
        let started = (self.clock)();
        let Some(bytes) = self.locked_bytes.as_ref() else {
            return self.build_summary();
        };
        let limits = web_wathaeq_limits();
        match Document::open_with_password(bytes.clone(), input.as_str(), limits) {
            Ok(doc) => {
                self.init_unlocked(doc);
                let _ = self.preflight_page_lazy(0);
                let security = self.security_report();
                let page_count = self.slots.as_ref().map_or(0, |s| s.live().len() as u64);
                tracing::info!(
                    name: "pdf.open",
                    engine = WebEngine::Wathaeq.as_str(),
                    op_kind = PdfOpKind::Unlock.as_str(),
                    page_count,
                    read_only_reason = security.read_only_reason.as_str(),
                    outcome = "ok",
                    elapsed_bucket = self.elapsed_bucket_since(started),
                    "pdf unlocked"
                );
                self.build_summary()
            }
            Err(err) => {
                let code = map_wathaeq_error(&err);
                tracing::warn!(
                    name: "pdf.open",
                    engine = WebEngine::Wathaeq.as_str(),
                    op_kind = PdfOpKind::Unlock.as_str(),
                    outcome = "denied",
                    code = code.as_str(),
                    elapsed_bucket = self.elapsed_bucket_since(started),
                    "pdf unlock rejected"
                );
                Err(code)
            }
        }
    }

    fn pdf_search(&self, query: &PdfSearchQuery) -> Result<PdfSearchResults, WebErrorCode> {
        let slots = self.slots.as_ref().ok_or(WebErrorCode::Conflict)?;
        if self.locked_bytes.is_some() {
            return Err(WebErrorCode::Permission);
        }
        let doc = self.base_document().ok_or(WebErrorCode::Conflict)?;
        let trimmed = query.query.trim();
        let max_matches = usize::from(query.max_matches.clamp(1, MAX_SEARCH_MATCHES));
        if trimmed.is_empty() {
            return Ok(PdfSearchResults {
                rev: self.rev,
                total_matches: 0,
                capped: false,
                matches: Vec::new(),
            });
        }

        if self.cancel.load(Ordering::Relaxed) {
            return Err(WebErrorCode::Cancelled);
        }
        let mut out = Vec::new();
        let mut capped = false;
        let strict_needle = (!query.ignore_diacritics).then(|| trimmed.to_lowercase());

        for (live_idx, slot) in slots.live().iter().enumerate() {
            if self.cancel.load(Ordering::Relaxed) {
                return Err(WebErrorCode::Cancelled);
            }
            let src = slot.source_page as usize;
            let Ok(pt) = doc.page_text(src) else {
                continue;
            };
            let Ok(info) = doc.page_info(src) else {
                continue;
            };
            let remaining = max_matches.saturating_sub(out.len());
            let page_cap = if strict_needle.is_some() {
                usize::from(MAX_SEARCH_MATCHES)
            } else {
                remaining
            };
            let (page_matches, page_capped) = match find_matches_bounded(
                live_idx,
                &pt.text,
                trimmed,
                page_cap,
                Some(self.cancel.as_ref()),
            ) {
                Ok(res) => res,
                Err(WathaeqError::Cancelled) => return Err(WebErrorCode::Cancelled),
                Err(_) => continue,
            };

            for m in page_matches {
                if let Some(strict) = strict_needle.as_deref() {
                    let slice = pt.slice(m.start..m.end);
                    if slice.to_lowercase() != strict {
                        continue;
                    }
                }
                if out.len() >= max_matches {
                    capped = true;
                    break;
                }
                let rects: Vec<SlotRect> = pt
                    .selection_rects(m.start..m.end)
                    .into_iter()
                    .take(MAX_MATCH_RECTS)
                    .map(|r| rendered_rect_to_slot_rect(info.width, info.height, info.rotation, r))
                    .collect();
                let snippet = extract_snippet(&pt.text, m.start, m.end, MAX_MATCH_SNIPPET_BYTES);
                out.push(PdfSearchMatch {
                    slot: slot.id,
                    page_index: live_idx as u32,
                    byte_start: m.start.min(u32::MAX as usize) as u32,
                    byte_end: m.end.min(u32::MAX as usize) as u32,
                    rects,
                    snippet,
                });
            }
            if page_capped || capped {
                capped = true;
                break;
            }
        }

        Ok(PdfSearchResults {
            rev: self.rev,
            total_matches: out.len() as u32,
            capped,
            matches: out,
        })
    }

    fn pdf_render_tile(
        &mut self,
        req: &PdfTileRequest,
        limits: &Limits,
        _fonts: &FontStore,
    ) -> Result<Surface, WebErrorCode> {
        let started = (self.clock)();
        let slots = self.slots.as_ref().ok_or(WebErrorCode::Conflict)?;
        if self.locked_bytes.is_some() {
            return Err(WebErrorCode::Permission);
        }
        let slot = slots
            .slot_by_id(req.key.slot)
            .ok_or(WebErrorCode::Conflict)?;
        let src = slot.source_page as usize;
        if self.cancel.load(Ordering::Relaxed) {
            return Err(WebErrorCode::Cancelled);
        }
        let preflight = self
            .cached_preflight(src)?
            .report
            .as_ref()
            .ok_or(WebErrorCode::Limit)?;
        let doc = self.base_document().ok_or(WebErrorCode::Conflict)?;
        let info = doc.page_info(src).map_err(|e| map_wathaeq_error(&e))?;
        let expected_rot =
            ((u32::from(info.rotation) + u32::from(slot.rotation) + u32::from(req.view_rotation))
                % 360) as u16;
        if req.key.rotation != expected_rot {
            return Err(WebErrorCode::Conflict);
        }
        let scale = (f64::from(req.key.scale_q) / f64::from(Viewport::UNIT_SCALE)) as f32;
        let renderer = WathaeqRegionRenderer;
        let cache = RenderCache::new();
        let rendered = renderer.render_region_with_preflight(
            doc,
            src,
            scale,
            RenderOptions::from_option_bits(
                slot.rotation,
                req.view_rotation,
                req.key.options,
                req.thumbnail,
            ),
            req.region,
            preflight,
            self.cancel.as_ref(),
            &cache,
        )?;
        checked_len(rendered.width, rendered.height, limits.max_surface_px)?;
        let partial_reason = rendered
            .partial_reasons
            .first()
            .copied()
            .unwrap_or(PartialReason::None);
        let op_kind = if req.thumbnail {
            PdfOpKind::Thumbnail
        } else {
            PdfOpKind::Tile
        };
        tracing::info!(
            name: "pdf.tile",
            engine = WebEngine::Wathaeq.as_str(),
            op_kind = op_kind.as_str(),
            cache_outcome = PdfCacheOutcome::Miss.as_str(),
            partial_reason = partial_reason.as_str(),
            tile_w = u64::from(rendered.width),
            tile_h = u64::from(rendered.height),
            byte_len = rendered.rgba.len() as u64,
            outcome = "ok",
            elapsed_bucket = self.elapsed_bucket_since(started),
            "pdf tile rendered"
        );
        Ok(Surface {
            w: rendered.width,
            h: rendered.height,
            stride: rendered.stride,
            premultiplied: false,
            partial: rendered.partial,
            data: rendered.rgba,
        })
    }
}

fn push_reason(out: &mut Vec<PartialReason>, reason: PartialReason) {
    if reason != PartialReason::None && out.len() < MAX_PARTIAL_REASONS && !out.contains(&reason) {
        out.push(reason);
    }
}

fn truncate_utf8(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

fn text_is_rtl(text: &str) -> bool {
    let mut rtl = 0usize;
    let mut ltr = 0usize;
    for ch in text.chars() {
        let code = ch as u32;
        if (0x0590..=0x08FF).contains(&code)
            || (0xFB50..=0xFDFF).contains(&code)
            || (0xFE70..=0xFEFF).contains(&code)
        {
            rtl += 1;
        } else if ch.is_ascii_alphabetic() {
            ltr += 1;
        }
    }
    rtl > 0 && rtl >= ltr
}

fn extract_snippet(text: &str, start: usize, end: usize, max_bytes: usize) -> String {
    let mut lo = start.saturating_sub(24);
    while lo > 0 && !text.is_char_boundary(lo) {
        lo -= 1;
    }
    let mut hi = end.saturating_add(36).min(text.len());
    while hi < text.len() && !text.is_char_boundary(hi) {
        hi += 1;
    }
    let mut snippet = text[lo..hi].trim().to_owned();
    if snippet.len() > max_bytes {
        let mut cut = max_bytes;
        while cut > 0 && !snippet.is_char_boundary(cut) {
            cut -= 1;
        }
        snippet.truncate(cut);
    }
    snippet
}

/// Build a valid blank single-page PDF via `wathaeq_core::PdfBuilder`.
fn build_blank_pdf() -> Result<Vec<u8>, WebErrorCode> {
    let mut builder = PdfBuilder::new();
    let catalog = builder.alloc_id();
    let pages = builder.alloc_id();
    let page = builder.alloc_id();
    builder.set_object(
        catalog,
        PdfVal::Dict(vec![
            (b"Type".to_vec(), PdfVal::name(b"Catalog")),
            (b"Pages".to_vec(), PdfVal::obj_ref(pages)),
        ]),
    );
    builder.set_object(
        pages,
        PdfVal::Dict(vec![
            (b"Type".to_vec(), PdfVal::name(b"Pages")),
            (b"Kids".to_vec(), PdfVal::Array(vec![PdfVal::obj_ref(page)])),
            (b"Count".to_vec(), PdfVal::Int(1)),
        ]),
    );
    builder.set_object(
        page,
        PdfVal::Dict(vec![
            (b"Type".to_vec(), PdfVal::name(b"Page")),
            (b"Parent".to_vec(), PdfVal::obj_ref(pages)),
            (b"MediaBox".to_vec(), PdfVal::rect(0.0, 0.0, 612.0, 792.0)),
        ]),
    );
    builder.set_catalog_id(catalog);
    builder
        .finish_compact(web_wathaeq_limits())
        .map_err(|e| map_wathaeq_error(&e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn viewing_and_unchanged_export_defer_the_incremental_save_copy() {
        let bytes = build_blank_pdf().unwrap();
        let mut pdf = WathaeqSession::new();
        pdf.open(LocalFormat::Pdf, &bytes).unwrap();
        let slot = pdf.pdf_inspect().unwrap().pages[0].slot;
        assert_eq!(pdf.pdf_page_meta(0).unwrap().slot, slot);
        assert_eq!(pdf.export(LocalFormat::Pdf).unwrap(), bytes);
        assert!(pdf.edit_session.is_none());

        pdf.apply(
            &Op {
                id: [1; 16],
                command: Command::Pdf(PdfEdit::Rotate(vec![slot], 90)),
            },
            &FontStore::new(),
        )
        .unwrap();
        assert!(pdf.edit_session.is_some());
        let edited = pdf.export(LocalFormat::Pdf).unwrap();
        assert!(edited.starts_with(&bytes));
        assert!(edited.len() > bytes.len());
        pdf.open(LocalFormat::Pdf, &edited).unwrap();
        assert_eq!(pdf.pdf_page_meta(0).unwrap().effective_rotation(), 90);
        assert!(pdf.edit_session.is_none());
    }
}
