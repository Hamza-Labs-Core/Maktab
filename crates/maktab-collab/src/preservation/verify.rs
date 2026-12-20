//! Independent reopen and integrity verification gate for native exports (`S05-01`).
//!
//! For patched exports this gate:
//! 1. Reopens the archive in the bounded offline sandbox and verifies every untouched part
//!    retains its exact original SHA-256 digest.
//! 2. Runs a bounded XML well-formedness check on every patched XML part and every `.rels` /
//!    `[Content_Types].xml` part.
//! 3. Verifies every internal `.rels` `Target` resolves to an existing part and every archive
//!    part is covered by `[Content_Types].xml` (`<Override>` or `<Default>`).
//! 4. Re-inventories the exported bytes from scratch using the original genesis ID seed and
//!    asserts canonical semantic digest equality against `req.current_doc`.
//!
//! If any check fails or is uncertain, fails closed (`UnsafeProjection`).
//!
//! Emits allowlisted `preservation.verify` structured tracing events carrying ONLY opaque
//! codec, schema, epoch, pending_count, changed_parts, export_route, outcome, and reason.

use crate::preservation::inventory::{inventory_source_with_id_seed, sha256_bytes, SandboxBudgets};
use crate::preservation::projection::ProjectionRequest;
use crate::preservation::zip_sandbox::read_zip_archive;
use maktab_protocol::collab::{
    BlockReasonCode, CollabError, ExportPlan, ExportRoute, NativeRef, Reason,
};
use std::collections::{BTreeMap, BTreeSet};

const MAX_XML_DEPTH: usize = 128;
const MAX_XML_ELEMENTS: usize = 65_536;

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
            let budgets = SandboxBudgets::default();
            let reopened = read_zip_archive(exported_bytes, budgets)?;
            let changed_set: BTreeSet<&str> = changed_parts.iter().map(NativeRef::as_str).collect();
            let fail = |reason: Reason| {
                emit_verify(
                    req,
                    ExportRoute::Patch,
                    changed_parts.len() as u64,
                    "blocked",
                    "unsafe_projection",
                );
                Err(CollabError::UnsafeProjection {
                    reasons: vec![reason],
                })
            };

            // 1. Verify part presence, untouched digests, and bounded XML well-formedness on
            //    every patched XML part.
            for part in &req.manifest.parts {
                let Some(actual_bytes) = reopened.get(part.key.as_str()) else {
                    return fail(Reason::new(
                        BlockReasonCode::VerificationFailed,
                        "Reopened archive is missing an expected native part",
                        "الأرشيف المعاد فتحه يفتقد جزءًا أصليًا متوقعًا",
                        Some(part.key.clone()),
                    ));
                };

                if changed_set.contains(part.key.as_str()) {
                    if part.key.as_str().ends_with(".xml") || part.key.as_str().ends_with(".rels") {
                        if let Err(err_reason) = validate_xml_well_formed(actual_bytes, &part.key) {
                            return fail(err_reason);
                        }
                    }
                } else if sha256_bytes(actual_bytes) != part.digest {
                    return fail(Reason::new(
                        BlockReasonCode::OpaqueDependencyChanged,
                        "Untouched native part digest changed during export",
                        "تغيّرت بصمة جزء أصلي غير معدَّل أثناء التصدير",
                        Some(part.key.clone()),
                    ));
                }
            }

            // 2. Reject unexpected injected or missing parts.
            if reopened.len() != req.manifest.parts.len() {
                return fail(Reason::new(
                    BlockReasonCode::VerificationFailed,
                    "Reopened archive part count diverged from preservation manifest",
                    "اختلف عدد أجزاء الأرشيف المعاد فتحه عن بيان الحفظ",
                    None,
                ));
            }

            // 3. Verify all `.rels` internal targets resolve in the reopened archive.
            if let Err(err_reason) = verify_rels_resolve(&reopened) {
                return fail(err_reason);
            }

            // 4. Verify `[Content_Types].xml` (when present) is well-formed and covers every part.
            if let Err(err_reason) = verify_content_types_resolve(&reopened) {
                return fail(err_reason);
            }

            // 5. Independently re-inventory the exported bytes from scratch using the genesis ID
            //    seed and compare canonical semantic digests against `req.current_doc`.
            let reopened_inv = inventory_source_with_id_seed(
                req.doc_id,
                req.manifest.source.blob,
                req.manifest.source.kind,
                exported_bytes,
                req.manifest.source.sha256,
                budgets,
            )
            .map_err(|_| {
                emit_verify(
                    req,
                    ExportRoute::Patch,
                    changed_parts.len() as u64,
                    "blocked",
                    "unsafe_projection",
                );
                CollabError::UnsafeProjection {
                    reasons: vec![Reason::new(
                        BlockReasonCode::VerificationFailed,
                        "Independent reopen inventory failed on exported archive",
                        "فشل جرد الأرشيف المصدَّر عند إعادة فتحه بشكل مستقل",
                        None,
                    )],
                }
            })?;

            if reopened_inv.baseline_doc.canonical_digest() != req.current_doc.canonical_digest() {
                return fail(Reason::new(
                    BlockReasonCode::VerificationFailed,
                    "Re-inventoried semantic digest did not match intended document state",
                    "لم تطابق البصمة الدلالية المعاد جردها حالة المستند المقصودة",
                    None,
                ));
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

/// Bounded pure-Rust XML well-formedness verifier for patched native parts.
///
/// Checks valid UTF-8, single root element, matching start/end tags, valid attribute quoting,
/// comments, processing instructions, CDATA sections, and bounded nesting/element counts.
pub fn validate_xml_well_formed(bytes: &[u8], part_ref: &NativeRef) -> Result<(), Reason> {
    let fail = || {
        Reason::new(
            BlockReasonCode::VerificationFailed,
            "Patched XML part failed bounded well-formedness verification",
            "فشل فحص سلامة بنية XML للجزء المعدَّل",
            Some(part_ref.clone()),
        )
    };
    let text = core::str::from_utf8(bytes).map_err(|_| fail())?;
    let mut rest = text.trim();
    if rest.is_empty() {
        return Err(fail());
    }

    let mut stack: Vec<String> = Vec::new();
    let mut elements = 0usize;
    let mut root_closed = false;

    while !rest.is_empty() {
        if let Some(lt) = rest.find('<') {
            let text_chunk = &rest[..lt];
            // Outside the root element, only whitespace is legal.
            if stack.is_empty() && !text_chunk.trim().is_empty() {
                return Err(fail());
            }
            // XML 1.0 permits literal `>` in character data, forbids `]]>`, and requires
            // every `&` to start a valid predefined or numeric character reference.
            if text_chunk.contains("]]>") || !validate_xml_entities(text_chunk) {
                return Err(fail());
            }
            rest = &rest[lt..];

            if rest.starts_with("<!--") {
                let end = rest[4..].find("-->").ok_or_else(fail)?;
                if rest[4..4 + end].contains("--") {
                    return Err(fail());
                }
                rest = &rest[4 + end + 3..];
            } else if rest.starts_with("<?") {
                let end = rest[2..].find("?>").ok_or_else(fail)?;
                rest = &rest[2 + end + 2..];
            } else if rest.starts_with("<![CDATA[") {
                if stack.is_empty() {
                    return Err(fail());
                }
                let end = rest[9..].find("]]>").ok_or_else(fail)?;
                rest = &rest[9 + end + 3..];
            } else if rest.starts_with("</") {
                let gt = rest.find('>').ok_or_else(fail)?;
                let close_name = rest[2..gt].trim();
                if !is_xml_name(close_name) {
                    return Err(fail());
                }
                let expected = stack.pop().ok_or_else(fail)?;
                if expected != close_name {
                    return Err(fail());
                }
                if stack.is_empty() {
                    root_closed = true;
                }
                rest = &rest[gt + 1..];
            } else {
                if root_closed {
                    // Reject multiple root elements.
                    return Err(fail());
                }
                let (tag_name, self_closing, consumed) = parse_open_tag(rest).ok_or_else(fail)?;
                elements = elements.saturating_add(1);
                if elements > MAX_XML_ELEMENTS {
                    return Err(fail());
                }
                if !self_closing {
                    if stack.len() >= MAX_XML_DEPTH {
                        return Err(fail());
                    }
                    stack.push(tag_name);
                } else if stack.is_empty() {
                    root_closed = true;
                }
                rest = &rest[consumed..];
            }
        } else {
            if !rest.trim().is_empty() {
                return Err(fail());
            }
            break;
        }
    }

    if !stack.is_empty() || !root_closed {
        return Err(fail());
    }
    Ok(())
}

fn parse_open_tag(input: &str) -> Option<(String, bool, usize)> {
    let bytes = input.as_bytes();
    if bytes.first() != Some(&b'<') {
        return None;
    }
    let mut i = 1usize;
    let name_start = i;
    while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' && bytes[i] != b'/'
    {
        i += 1;
    }
    let name = &input[name_start..i];
    if !is_xml_name(name) {
        return None;
    }

    // Parse attributes with strict quote matching until `>` or `/>`.
    let mut seen_attrs = BTreeSet::new();
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            return None;
        }
        if bytes[i] == b'>' {
            return Some((name.to_owned(), false, i + 1));
        }
        if bytes[i] == b'/' {
            if bytes.get(i + 1) == Some(&b'>') {
                return Some((name.to_owned(), true, i + 2));
            }
            return None;
        }
        // Attribute name.
        let attr_start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'='
            && bytes[i] != b'>'
            && bytes[i] != b'/'
        {
            i += 1;
        }
        let attr_name = &input[attr_start..i];
        if !is_xml_name(attr_name) || !seen_attrs.insert(attr_name) {
            return None;
        }
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if bytes.get(i) != Some(&b'=') {
            return None;
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let quote = *bytes.get(i)?;
        if quote != b'"' && quote != b'\'' {
            return None;
        }
        i += 1;
        let val_start = i;
        while i < bytes.len() && bytes[i] != quote {
            if bytes[i] == b'<' {
                return None;
            }
            i += 1;
        }
        if bytes.get(i) != Some(&quote) {
            return None;
        }
        if !validate_xml_entities(&input[val_start..i]) {
            return None;
        }
        i += 1;
    }
    None
}

fn is_valid_xml_char(cp: u32) -> bool {
    matches!(
        cp,
        0x09 | 0x0A | 0x0D | 0x20..=0xD7FF | 0xE000..=0xFFFD | 0x10000..=0x10FFFF
    )
}

/// Validate that every `&` in `s` introduces either one of the 5 XML 1.0 predefined entities
/// (`&amp;`, `&lt;`, `&gt;`, `&quot;`, `&apos;`) or a valid decimal/hex character reference.
fn validate_xml_entities(s: &str) -> bool {
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        let after = &rest[amp + 1..];
        let Some(semi) = after.find(';') else {
            return false;
        };
        let entity = &after[..semi];
        if entity.is_empty() || entity.contains('<') || entity.contains('&') {
            return false;
        }
        let valid = match entity {
            "amp" | "lt" | "gt" | "quot" | "apos" => true,
            other => {
                if let Some(num) = other.strip_prefix('#') {
                    if let Some(hex) = num.strip_prefix('x') {
                        !hex.is_empty()
                            && hex.len() <= 6
                            && hex.bytes().all(|b| b.is_ascii_hexdigit())
                            && u32::from_str_radix(hex, 16)
                                .ok()
                                .is_some_and(is_valid_xml_char)
                    } else {
                        !num.is_empty()
                            && num.len() <= 7
                            && num.bytes().all(|b| b.is_ascii_digit())
                            && num.parse::<u32>().ok().is_some_and(is_valid_xml_char)
                    }
                } else {
                    false
                }
            }
        };
        if !valid {
            return false;
        }
        rest = &after[semi + 1..];
    }
    true
}

fn is_xml_name(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_' || first == ':') {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | ':'))
}

fn percent_decode_opc(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hi = *bytes.get(i + 1)?;
            let lo = *bytes.get(i + 2)?;
            let hex = [hi, lo];
            let hex_str = core::str::from_utf8(&hex).ok()?;
            let decoded = u8::from_str_radix(hex_str, 16).ok()?;
            if decoded < 0x20 {
                return None;
            }
            out.push(decoded);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Normalize an OPC part name per ECMA-376 Part 2: percent-decode `%XX`, strip leading `/`,
/// reject traversal/empty segments, and fold ASCII case.
fn normalize_opc_part_name(raw: &str) -> Option<String> {
    let decoded = percent_decode_opc(raw)?;
    let trimmed = decoded.trim_start_matches('/');
    let mut stack: Vec<&str> = Vec::new();
    for seg in trimmed.split('/') {
        match seg {
            "" | "." | ".." => return None,
            other => stack.push(other),
        }
    }
    if stack.is_empty() {
        None
    } else {
        Some(stack.join("/").to_ascii_lowercase())
    }
}

fn normalized_part_set(reopened: &BTreeMap<String, Vec<u8>>) -> Result<BTreeSet<String>, Reason> {
    let mut out = BTreeSet::new();
    for key in reopened.keys() {
        let norm = normalize_opc_part_name(key).ok_or_else(|| {
            Reason::new(
                BlockReasonCode::VerificationFailed,
                "Archive contains an invalid OPC part name",
                "يحتوي الأرشيف على اسم جزء OPC غير صالح",
                Some(NativeRef::new(key.clone())),
            )
        })?;
        out.insert(norm);
    }
    Ok(out)
}

fn find_tag_end(input: &str) -> Option<usize> {
    let bytes = input.as_bytes();
    let mut i = 0usize;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        match quote {
            Some(q) if b == q => quote = None,
            Some(_) => {}
            None if b == b'"' || b == b'\'' => quote = Some(b),
            None if b == b'>' => return Some(i),
            None => {}
        }
        i += 1;
    }
    None
}

fn verify_rels_resolve(reopened: &BTreeMap<String, Vec<u8>>) -> Result<(), Reason> {
    let normalized_parts = normalized_part_set(reopened)?;
    for (name, bytes) in reopened {
        if !name.to_ascii_lowercase().ends_with(".rels") {
            continue;
        }
        let rels_ref = NativeRef::new(name.clone());
        validate_xml_well_formed(bytes, &rels_ref)?;
        let xml = core::str::from_utf8(bytes).map_err(|_| {
            Reason::new(
                BlockReasonCode::VerificationFailed,
                "Relationship part is not valid UTF-8",
                "ملف العلاقات ليس ترميز UTF-8 صالحًا",
                Some(rels_ref.clone()),
            )
        })?;
        let lower_name = name.to_ascii_lowercase();
        let base_dir = if lower_name == "_rels/.rels" {
            String::new()
        } else if let Some((dir_prefix, _)) = lower_name.rsplit_once("/_rels/") {
            format!("{dir_prefix}/")
        } else {
            String::new()
        };

        let mut rest = xml;
        while let Some(tag_start) = rest.find("<Relationship") {
            let after_start = &rest[tag_start..];
            // Ensure tag name is `<Relationship` followed by whitespace, `/` or `>`.
            if after_start
                .as_bytes()
                .get("<Relationship".len())
                .is_some_and(|&b| !b.is_ascii_whitespace() && b != b'/' && b != b'>')
            {
                rest = &after_start["<Relationship".len()..];
                continue;
            }
            let Some(tag_end) = find_tag_end(after_start) else {
                break;
            };
            let tag = &after_start[..=tag_end];
            rest = &after_start[tag_end + 1..];

            if extract_attr(tag, "TargetMode")
                .is_some_and(|mode| mode.eq_ignore_ascii_case("External"))
            {
                continue;
            }
            if let Some(target) = extract_attr(tag, "Target") {
                let target_path = target.split('#').next().unwrap_or(target);
                let resolved = resolve_rel_path(&base_dir, target_path).ok_or_else(|| {
                    Reason::new(
                        BlockReasonCode::UnknownDependency,
                        "Relationship target escapes package root or has invalid percent-encoding",
                        "هدف العلاقة يتجاوز جذر الحزمة أو يحتوي على ترميز غير صالح",
                        Some(rels_ref.clone()),
                    )
                })?;
                if !normalized_parts.contains(&resolved) {
                    return Err(Reason::new(
                        BlockReasonCode::UnknownDependency,
                        "Relationship target missing from exported package",
                        "هدف العلاقة مفقود من الحزمة المصدَّرة",
                        Some(NativeRef::new(resolved)),
                    ));
                }
            }
        }
    }
    Ok(())
}

fn verify_content_types_resolve(reopened: &BTreeMap<String, Vec<u8>>) -> Result<(), Reason> {
    let ct_entry = reopened
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("[Content_Types].xml"));
    let Some((ct_name, ct_bytes)) = ct_entry else {
        return Ok(());
    };
    let ct_ref = NativeRef::new(ct_name.clone());
    validate_xml_well_formed(ct_bytes, &ct_ref)?;
    let xml = core::str::from_utf8(ct_bytes).map_err(|_| {
        Reason::new(
            BlockReasonCode::VerificationFailed,
            "Content types part is not valid UTF-8",
            "ملف أنواع المحتوى ليس ترميز UTF-8 صالحًا",
            Some(ct_ref.clone()),
        )
    })?;

    let normalized_parts = normalized_part_set(reopened)?;
    let mut default_exts: BTreeSet<String> = BTreeSet::new();
    let mut override_parts: BTreeSet<String> = BTreeSet::new();

    let mut rest = xml;
    while let Some(lt) = rest.find('<') {
        let after = &rest[lt..];
        let Some(gt) = find_tag_end(after) else {
            break;
        };
        let tag = &after[..=gt];
        rest = &after[gt + 1..];

        if tag.starts_with("<Default")
            && tag
                .as_bytes()
                .get("<Default".len())
                .is_some_and(u8::is_ascii_whitespace)
        {
            if let Some(ext) = extract_attr(tag, "Extension") {
                default_exts.insert(ext.to_ascii_lowercase());
            }
        } else if tag.starts_with("<Override")
            && tag
                .as_bytes()
                .get("<Override".len())
                .is_some_and(u8::is_ascii_whitespace)
        {
            if let Some(part_name) = extract_attr(tag, "PartName") {
                let normalized = normalize_opc_part_name(part_name).ok_or_else(|| {
                    Reason::new(
                        BlockReasonCode::UnknownDependency,
                        "Content_Types Override contains an invalid OPC PartName",
                        "يحتوي تعريف Content_Types على اسم جزء OPC غير صالح",
                        Some(ct_ref.clone()),
                    )
                })?;
                if !normalized_parts.contains(&normalized) {
                    return Err(Reason::new(
                        BlockReasonCode::UnknownDependency,
                        "Content_Types Override references missing part",
                        "يشير تعريف Content_Types إلى جزء مفقود من الحزمة",
                        Some(NativeRef::new(normalized)),
                    ));
                }
                override_parts.insert(normalized);
            }
        }
    }

    for part_name in reopened.keys() {
        if part_name.eq_ignore_ascii_case("[Content_Types].xml") {
            continue;
        }
        let norm = normalize_opc_part_name(part_name).ok_or_else(|| {
            Reason::new(
                BlockReasonCode::VerificationFailed,
                "Archive contains an invalid OPC part name",
                "يحتوي الأرشيف على اسم جزء OPC غير صالح",
                Some(NativeRef::new(part_name.clone())),
            )
        })?;
        if override_parts.contains(&norm) {
            continue;
        }
        let ext = norm.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
        if !default_exts.contains(ext) {
            return Err(Reason::new(
                BlockReasonCode::UnknownDependency,
                "Exported part is not declared in [Content_Types].xml",
                "الجزء المصدَّر غير معرَّف في [Content_Types].xml",
                Some(NativeRef::new(part_name.clone())),
            ));
        }
    }

    Ok(())
}

/// Extract an XML attribute value from a start/empty tag, handling both `"` and `'` quotes,
/// optional whitespace around `=`, and exact attribute-name boundaries.
fn extract_attr<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let bytes = tag.as_bytes();
    if bytes.first() != Some(&b'<') {
        return None;
    }
    let mut i = 1usize;
    // Skip element name.
    while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' && bytes[i] != b'/'
    {
        i += 1;
    }
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] == b'>' || bytes[i] == b'/' {
            return None;
        }
        let attr_start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'='
            && bytes[i] != b'>'
            && bytes[i] != b'/'
        {
            i += 1;
        }
        let attr_name = &tag[attr_start..i];
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if bytes.get(i) != Some(&b'=') {
            return None;
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let quote = *bytes.get(i)?;
        if quote != b'"' && quote != b'\'' {
            return None;
        }
        i += 1;
        let val_start = i;
        while i < bytes.len() && bytes[i] != quote {
            i += 1;
        }
        if bytes.get(i) != Some(&quote) {
            return None;
        }
        let val = &tag[val_start..i];
        i += 1;
        if attr_name == name {
            return Some(val);
        }
    }
    None
}

fn resolve_rel_path(base_dir: &str, target: &str) -> Option<String> {
    let decoded_target = percent_decode_opc(target)?;
    let decoded_base = percent_decode_opc(base_dir)?;
    let combined = if let Some(stripped) = decoded_target.strip_prefix('/') {
        stripped.to_owned()
    } else {
        format!("{decoded_base}{decoded_target}")
    };
    let mut stack: Vec<&str> = Vec::new();
    for seg in combined.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                stack.pop()?;
            }
            other => stack.push(other),
        }
    }
    if stack.is_empty() {
        None
    } else {
        Some(stack.join("/").to_ascii_lowercase())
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
