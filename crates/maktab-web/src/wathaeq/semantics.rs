//! Accessible semantic DOM projection for Wathaeq PDFs: navigable page sections,
//! image-only page disclosures, localized partial reasons and polite live announcements.
//!
//! All text is rendered strictly as DOM text nodes; worker text is never parsed as markup.

use crate::locale::{format_localized_count, Locale};
use maktab_protocol::web::patch::Patch;
use maktab_protocol::web::pdf::{PartialReason, PdfDocumentSummary};
use std::collections::BTreeMap;

/// Projected accessible reading section for one live PDF page slot.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PageSection {
    pub slot_hex: String,
    pub semantic_id: u64,
    pub page_number: u32,
    pub label: String,
    pub rtl: bool,
    pub text: String,
    pub image_only: bool,
    pub partial: bool,
}

/// Accumulate bounded semantic text nodes from worker `Patch` replies.
#[derive(Clone, Debug, Default)]
pub struct PdfSemanticsStore {
    nodes: BTreeMap<u64, (bool, String)>,
}

impl PdfSemanticsStore {
    pub fn clear(&mut self) {
        self.nodes.clear();
    }

    pub fn apply_patch(&mut self, patch: &Patch) {
        for id in &patch.removed {
            self.nodes.remove(id);
        }
        for node in &patch.upserts {
            self.nodes.insert(node.id, (node.rtl, node.text.clone()));
        }
    }

    /// Build navigable page sections in current document slot order.
    pub fn sections(&self, summary: &PdfDocumentSummary) -> Vec<PageSection> {
        summary
            .pages
            .iter()
            .enumerate()
            .map(|(idx, page)| {
                let semantic_id = page.slot.semantic_id();
                let (rtl, text) = self
                    .nodes
                    .get(&semantic_id)
                    .cloned()
                    .unwrap_or((false, String::new()));
                PageSection {
                    slot_hex: page.slot.to_hex(),
                    semantic_id,
                    page_number: (idx + 1) as u32,
                    label: page.label.clone(),
                    rtl,
                    text,
                    image_only: page.image_only,
                    partial: !page.partial_reasons.is_empty(),
                }
            })
            .collect()
    }
}

/// Format a concise polite live-region announcement for page navigation.
pub fn format_page_position(
    locale: Locale,
    current_one_based: u32,
    total: u32,
    label: &str,
) -> String {
    let cur = format_localized_count(locale, current_one_based as usize);
    let tot = format_localized_count(locale, total as usize);
    let ascii = current_one_based.to_string();
    let show_label = !label.is_empty() && label != ascii && label != cur;
    match (locale, show_label) {
        (Locale::Ar, true) => format!("الصفحة {cur} من {tot} ({label})"),
        (Locale::Ar, false) => format!("الصفحة {cur} من {tot}"),
        (Locale::En, true) => format!("Page {cur} of {tot} ({label})"),
        (Locale::En, false) => format!("Page {cur} of {tot}"),
    }
}

/// Localized description of one allowlisted partial-render reason.
pub fn format_partial_reason(locale: Locale, reason: PartialReason) -> &'static str {
    match (locale, reason) {
        (Locale::En, PartialReason::None) => "",
        (Locale::Ar, PartialReason::None) => "",
        (Locale::En, PartialReason::PageLimit) => "page count limit reached",
        (Locale::Ar, PartialReason::PageLimit) => "تم بلوغ الحد الأقصى لعدد الصفحات",
        (Locale::En, PartialReason::ResourceLimit) => "resource limit reached",
        (Locale::Ar, PartialReason::ResourceLimit) => "تم بلوغ حد الموارد",
        (Locale::En, PartialReason::ImageLimit) => {
            "pictures that are too large are grey, or their page stays empty"
        }
        (Locale::Ar, PartialReason::ImageLimit) => {
            "الصور الأكبر من الحد تظهر رمادية، أو تبقى صفحتها فارغة"
        }
        (Locale::En, PartialReason::RecursionLimit) => "recursive form halted",
        (Locale::Ar, PartialReason::RecursionLimit) => "تم إيقاف نموذج متكرر",
        (Locale::En, PartialReason::StreamLimit) => "content stream limit reached",
        (Locale::Ar, PartialReason::StreamLimit) => "تم بلوغ حد تدفق المحتوى",
        (Locale::En, PartialReason::OperationLimit) => "drawing operation limit reached",
        (Locale::Ar, PartialReason::OperationLimit) => "تم بلوغ حد عمليات الرسم",
        (Locale::En, PartialReason::ResolutionClamp) => "resolution clamped to safe tile limit",
        (Locale::Ar, PartialReason::ResolutionClamp) => "تم تقييد الدقة ضمن حد البلاطات الآمن",
        (Locale::En, PartialReason::ImageOnly) => "image-only page",
        (Locale::Ar, PartialReason::ImageOnly) => "صفحة مصوّرة فقط",
        (Locale::En, PartialReason::MissingFont) => "substitute font used",
        (Locale::Ar, PartialReason::MissingFont) => "تم استخدام خط بديل",
        (Locale::En, PartialReason::UnsupportedFeature) => "unsupported PDF feature skipped",
        (Locale::Ar, PartialReason::UnsupportedFeature) => "تم تخطي ميزة PDF غير مدعومة",
    }
}
