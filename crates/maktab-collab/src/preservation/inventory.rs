//! Bounded offline sandbox inventory for OOXML (DOCX/XLSX/PPTX), Diagram XML, and PDF.
//!
//! Parses every native part, relationship, unknown extension, raster fallback, tracked
//! revision guard, and PDF cryptographic signature revision into a deterministic `Manifest`
//! and baseline `SemanticDoc`.

use crate::identity::mint_entity_id;
use crate::preservation::manifest::validate_manifest;
use crate::preservation::zip_sandbox::{read_zip_entries, ZipEntry};
use crate::semantic::{SemanticDoc, SemanticNode};
use maktab_protocol::collab::{
    Artifact, BlobId, CollabError, CorruptInputCode, Digest, IdMap, Manifest, NativeKind,
    NativeRef, PackId, Part, PartPolicy, SerializerVersion, SourceSpan, MANIFEST_VERSION,
};
use maktab_protocol::DocumentId;
use sha2::{Digest as _, Sha256};
use std::collections::{BTreeMap, BTreeSet};

/// Hard resource limits enforced during offline sandbox parsing.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SandboxBudgets {
    pub max_archive_bytes: usize,
    pub max_entries: usize,
    pub max_entry_uncompressed_bytes: usize,
    pub max_uncompressed_bytes: usize,
    pub max_expansion_ratio: usize,
    pub max_pdf_revisions: usize,
}

impl Default for SandboxBudgets {
    fn default() -> Self {
        Self {
            max_archive_bytes: 64 * 1024 * 1024,
            max_entries: 4096,
            max_entry_uncompressed_bytes: 16 * 1024 * 1024,
            max_uncompressed_bytes: 128 * 1024 * 1024,
            max_expansion_ratio: 100,
            max_pdf_revisions: 512,
        }
    }
}

/// Output of offline sandbox inventory: validated `Manifest` + canonical baseline `SemanticDoc`.
#[derive(Clone, Debug)]
pub struct InventoryResult {
    pub manifest: Manifest,
    pub baseline_doc: SemanticDoc,
}

/// Compute SHA-256 digest of arbitrary bytes.
pub fn sha256_bytes(bytes: &[u8]) -> Digest {
    let mut h = Sha256::new();
    h.update(bytes);
    Digest(h.finalize().into())
}

/// Parse immutable source bytes in a bounded offline sandbox and build its canonical `Manifest`
/// and baseline `SemanticDoc`.
pub fn inventory_source(
    doc_id: DocumentId,
    blob_id: BlobId,
    kind: NativeKind,
    source_bytes: &[u8],
    budgets: SandboxBudgets,
) -> Result<InventoryResult, CollabError> {
    if source_bytes.is_empty() {
        return Err(CollabError::MissingSource);
    }
    let source_sha = sha256_bytes(source_bytes);
    inventory_source_with_id_seed(doc_id, blob_id, kind, source_bytes, source_sha, budgets)
}

/// Same as [`inventory_source`], but derives logical `EntityId`s using `id_seed` (typically the
/// original genesis source SHA-256) so independent reopen verification of a patched export maps
/// onto the exact same logical identities.
pub fn inventory_source_with_id_seed(
    doc_id: DocumentId,
    blob_id: BlobId,
    kind: NativeKind,
    source_bytes: &[u8],
    id_seed: Digest,
    budgets: SandboxBudgets,
) -> Result<InventoryResult, CollabError> {
    if source_bytes.is_empty() {
        return Err(CollabError::MissingSource);
    }
    if source_bytes.len() > budgets.max_archive_bytes {
        return Err(CollabError::BudgetExceeded);
    }
    let source_sha = sha256_bytes(source_bytes);
    let artifact = Artifact {
        blob: blob_id,
        sha256: source_sha,
        bytes: source_bytes.len() as u64,
        kind,
    };

    let (parts, native_ids, baseline_doc) = match kind {
        NativeKind::Pdf => inventory_pdf(doc_id, id_seed, source_bytes, budgets)?,
        NativeKind::Docx | NativeKind::Xlsx | NativeKind::Pptx | NativeKind::DiagramXml => {
            inventory_zip_package(doc_id, id_seed, kind, source_bytes, budgets)?
        }
    };

    let baseline = baseline_doc.canonical_digest();
    let manifest = Manifest {
        version: MANIFEST_VERSION,
        source: artifact,
        baseline,
        native_ids,
        parts,
        serializer: SerializerVersion {
            name: format!("maktab-{}-serializer", kind.as_str()),
            version: String::from("0.1.1"),
        },
        fonts: PackId(String::from("maktab-fonts-v1")),
    };

    validate_manifest(&manifest, source_bytes.len() as u64)?;
    Ok(InventoryResult {
        manifest,
        baseline_doc,
    })
}

fn inventory_zip_package(
    doc_id: DocumentId,
    source_sha: Digest,
    kind: NativeKind,
    source_bytes: &[u8],
    budgets: SandboxBudgets,
) -> Result<(Vec<Part>, IdMap, SemanticDoc), CollabError> {
    let entries = read_zip_entries(source_bytes, budgets)?;
    if entries.is_empty() {
        return Err(CollabError::CorruptInput {
            code: CorruptInputCode::InvalidArchive,
        });
    }

    let entry_names: BTreeSet<&str> = entries.iter().map(|e| e.name.as_str()).collect();
    let rel_deps = extract_relationship_deps(&entries, &entry_names);

    let mut native_ids = IdMap::default();
    let mut parts = Vec::with_capacity(entries.len());
    let mut doc = SemanticDoc::default();

    for (order, entry) in entries.iter().enumerate() {
        let key = NativeRef::new(entry.name.clone());
        let entity_id = mint_entity_id(doc_id, source_sha, &entry.name);
        native_ids.insert(key.clone(), entity_id);

        let policy = classify_zip_part(kind, &entry.name, &entry.bytes);
        let deps = rel_deps
            .get(&entry.name)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .map(NativeRef::new)
            .collect();

        let mut attrs = BTreeMap::new();
        attrs.insert(String::from("native_kind"), String::from(kind.as_str()));
        attrs.insert(String::from("policy"), policy_label(policy).to_owned());

        doc.nodes.insert(
            entity_id,
            SemanticNode {
                id: entity_id,
                parent: None,
                order: order as u32,
                node_kind: String::from("native_part"),
                attrs,
            },
        );
        if matches!(
            policy,
            PartPolicy::Editable | PartPolicy::Protected | PartPolicy::Block
        ) {
            if let Ok(text) = core::str::from_utf8(&entry.bytes) {
                doc.set_plain_text(entity_id, text);
            }
        }

        parts.push(Part {
            key,
            digest: sha256_bytes(&entry.bytes),
            deps,
            owners: vec![entity_id],
            spans: vec![entry.span],
            policy,
        });
    }

    Ok((parts, native_ids, doc))
}

fn classify_zip_part(kind: NativeKind, path: &str, bytes: &[u8]) -> PartPolicy {
    let text = core::str::from_utf8(bytes).unwrap_or("");
    if path.ends_with(".rels") || path == "[Content_Types].xml" {
        return PartPolicy::CopyVerbatim;
    }
    if path.contains("customXml/")
        || path.contains("extensions/")
        || path.contains("media/")
        || path.contains("embeddings/")
        || path.contains("vbaProject")
        || path.ends_with(".bin")
        || path.ends_with(".png")
        || path.ends_with(".jpg")
    {
        return PartPolicy::Protected;
    }

    match kind {
        NativeKind::Docx => {
            if path == "word/document.xml" {
                // Keep editable when safe; unsupported structural revisions stay guarded.
                if text.contains("<w:moveFrom") || text.contains("<w:moveTo") {
                    PartPolicy::Block
                } else {
                    PartPolicy::Editable
                }
            } else {
                PartPolicy::CopyVerbatim
            }
        }
        NativeKind::Xlsx => {
            if path.starts_with("xl/worksheets/sheet") && path.ends_with(".xml") {
                PartPolicy::Editable
            } else if path == "xl/metadata.xml" || text.contains("<extLst") {
                PartPolicy::Protected
            } else {
                PartPolicy::CopyVerbatim
            }
        }
        NativeKind::Pptx => {
            if path.starts_with("ppt/slides/slide") && path.ends_with(".xml") {
                if text.contains("rasterFallback=\"true\"") {
                    PartPolicy::Protected
                } else {
                    PartPolicy::Editable
                }
            } else {
                PartPolicy::CopyVerbatim
            }
        }
        NativeKind::DiagramXml => {
            if path == "diagram/pages.xml" {
                PartPolicy::Editable
            } else {
                PartPolicy::Protected
            }
        }
        NativeKind::Pdf => PartPolicy::Protected,
    }
}

/// Parse OOXML `.rels` files to map source parts to their target dependencies.
fn extract_relationship_deps(
    entries: &[ZipEntry],
    known: &BTreeSet<&str>,
) -> BTreeMap<String, Vec<String>> {
    let mut deps: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for entry in entries {
        if !entry.name.ends_with(".rels") {
            continue;
        }
        let Ok(xml) = core::str::from_utf8(&entry.bytes) else {
            continue;
        };
        // Determine owning part and base directory from `.rels` path.
        let (owner, base_dir) = if entry.name == "_rels/.rels" {
            (entry.name.clone(), String::new())
        } else if let Some((dir_prefix, file_part)) = entry.name.rsplit_once("/_rels/") {
            let owner_file = file_part.strip_suffix(".rels").unwrap_or(file_part);
            (
                format!("{dir_prefix}/{owner_file}"),
                format!("{dir_prefix}/"),
            )
        } else {
            continue;
        };

        let mut rest = xml;
        while let Some(idx) = rest.find("Target=\"") {
            let after = &rest[idx + 8..];
            let Some(end) = after.find('"') else {
                break;
            };
            let target = &after[..end];
            rest = &after[end + 1..];
            let resolved = if target.starts_with('/') {
                target.trim_start_matches('/').to_owned()
            } else {
                format!("{base_dir}{target}")
            };
            if known.contains(resolved.as_str()) && resolved != owner {
                let list = deps.entry(owner.clone()).or_default();
                if !list.contains(&resolved) {
                    list.push(resolved);
                }
            }
        }
    }
    deps
}

fn inventory_pdf(
    doc_id: DocumentId,
    source_sha: Digest,
    source_bytes: &[u8],
    budgets: SandboxBudgets,
) -> Result<(Vec<Part>, IdMap, SemanticDoc), CollabError> {
    if !source_bytes.starts_with(b"%PDF-") {
        return Err(CollabError::CorruptInput {
            code: CorruptInputCode::InvalidArchive,
        });
    }

    // Split incremental PDF revisions at each `%%EOF` marker, capped by `max_pdf_revisions`.
    let mut rev_ends: Vec<usize> = Vec::new();
    let marker = b"%%EOF";
    let mut search_from = 0usize;
    while let Some(rel) = find_subslice(&source_bytes[search_from..], marker) {
        if rev_ends.len() >= budgets.max_pdf_revisions {
            return Err(CollabError::BudgetExceeded);
        }
        let mut end = search_from + rel + marker.len();
        while end < source_bytes.len() && (source_bytes[end] == b'\r' || source_bytes[end] == b'\n')
        {
            end += 1;
        }
        rev_ends.push(end);
        search_from = end;
    }
    if rev_ends.is_empty() {
        return Err(CollabError::CorruptInput {
            code: CorruptInputCode::InvalidArchive,
        });
    }

    let has_signature = find_subslice(source_bytes, b"/Type /Sig").is_some()
        || find_subslice(source_bytes, b"/ByteRange").is_some();

    let mut native_ids = IdMap::default();
    let mut parts = Vec::with_capacity(rev_ends.len());
    let mut doc = SemanticDoc::default();
    let mut prev_end = 0usize;

    for (idx, end) in rev_ends.into_iter().enumerate() {
        let slice = &source_bytes[prev_end..end];
        let ref_name = format!("pdf/revision-{idx}");
        let key = NativeRef::new(ref_name.clone());
        let entity_id = mint_entity_id(doc_id, source_sha, &ref_name);
        native_ids.insert(key.clone(), entity_id);

        let rev_has_sig = find_subslice(slice, b"/Type /Sig").is_some()
            || find_subslice(slice, b"/ByteRange").is_some()
            || find_subslice(slice, b"/DocMDP").is_some();
        let policy = if has_signature || rev_has_sig {
            PartPolicy::Protected
        } else {
            PartPolicy::Editable
        };

        let mut attrs = BTreeMap::new();
        attrs.insert(String::from("native_kind"), String::from("pdf"));
        attrs.insert(
            String::from("signed"),
            if has_signature {
                String::from("true")
            } else {
                String::from("false")
            },
        );
        doc.nodes.insert(
            entity_id,
            SemanticNode {
                id: entity_id,
                parent: None,
                order: idx as u32,
                node_kind: String::from("pdf_revision"),
                attrs,
            },
        );
        doc.set_plain_text(entity_id, &sha256_bytes(slice).to_hex());

        let deps = if idx > 0 {
            vec![NativeRef::new(format!("pdf/revision-{}", idx - 1))]
        } else {
            Vec::new()
        };

        parts.push(Part {
            key,
            digest: sha256_bytes(slice),
            deps,
            owners: vec![entity_id],
            spans: vec![SourceSpan {
                offset: prev_end as u64,
                len: (end - prev_end) as u64,
            }],
            policy,
        });
        prev_end = end;
    }

    Ok((parts, native_ids, doc))
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn policy_label(policy: PartPolicy) -> &'static str {
    match policy {
        PartPolicy::Editable => "editable",
        PartPolicy::CopyVerbatim => "copy_verbatim",
        PartPolicy::Protected => "protected",
        PartPolicy::Block => "block",
    }
}
