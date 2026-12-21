//! Preservation manifest digesting and structural integrity validation (`S05-01`).

use maktab_protocol::collab::{
    BlockReasonCode, CollabError, Digest, Manifest, NativeRef, Reason, MANIFEST_VERSION,
};
use sha2::{Digest as _, Sha256};
use std::collections::{BTreeMap, BTreeSet};

/// Maximum number of native parts accepted in a single preservation manifest.
pub const MAX_MANIFEST_PARTS: usize = 4096;

/// Compute the canonical SHA-256 digest of a `Manifest` for binding into `Checkpoint::manifest`.
pub fn manifest_digest(manifest: &Manifest) -> Digest {
    let mut h = Sha256::new();
    h.update(b"maktab:manifest:v1");
    h.update(manifest.version.to_be_bytes());
    h.update(manifest.source.blob.0.as_bytes());
    h.update(manifest.source.sha256.0);
    h.update(manifest.source.bytes.to_be_bytes());
    h.update(manifest.source.kind.as_str().as_bytes());
    h.update(manifest.baseline.0);
    h.update((manifest.native_ids.len() as u64).to_be_bytes());
    for (native_ref, entity_id) in &manifest.native_ids.entries {
        h.update((native_ref.as_str().len() as u64).to_be_bytes());
        h.update(native_ref.as_str().as_bytes());
        h.update(entity_id.0.as_bytes());
    }
    h.update((manifest.parts.len() as u64).to_be_bytes());
    for part in &manifest.parts {
        h.update((part.key.as_str().len() as u64).to_be_bytes());
        h.update(part.key.as_str().as_bytes());
        h.update(part.digest.0);
        h.update((part.deps.len() as u64).to_be_bytes());
        for dep in &part.deps {
            h.update((dep.as_str().len() as u64).to_be_bytes());
            h.update(dep.as_str().as_bytes());
        }
        h.update((part.owners.len() as u64).to_be_bytes());
        for owner in &part.owners {
            h.update(owner.0.as_bytes());
        }
        h.update((part.spans.len() as u64).to_be_bytes());
        for span in &part.spans {
            h.update(span.offset.to_be_bytes());
            h.update(span.len.to_be_bytes());
        }
        h.update([part.policy as u8]);
    }
    h.update((manifest.serializer.name.len() as u64).to_be_bytes());
    h.update(manifest.serializer.name.as_bytes());
    h.update((manifest.serializer.version.len() as u64).to_be_bytes());
    h.update(manifest.serializer.version.as_bytes());
    h.update((manifest.fonts.0.len() as u64).to_be_bytes());
    h.update(manifest.fonts.0.as_bytes());
    Digest(h.finalize().into())
}

/// Strictly validate a `Manifest`:
/// - Schema version matches `MANIFEST_VERSION`.
/// - Source length matches `source_len` and is non-empty.
/// - All part keys are unique and non-empty.
/// - All `SourceSpan`s are within `source_len` and pairwise non-overlapping per part.
/// - Every `deps` reference targets a known part key and the dependency graph is acyclic.
pub fn validate_manifest(manifest: &Manifest, source_len: u64) -> Result<(), CollabError> {
    if manifest.version != MANIFEST_VERSION {
        return Err(CollabError::SchemaDrift {
            expected: MANIFEST_VERSION,
            actual: manifest.version,
        });
    }
    if source_len == 0 || manifest.source.bytes != source_len {
        return Err(CollabError::UnsafeProjection {
            reasons: vec![Reason::new(
                BlockReasonCode::CorruptSource,
                "Source length mismatch",
                "عدم تطابق حجم الملف الأصلي",
                None,
            )],
        });
    }
    if manifest.parts.is_empty() {
        return Err(CollabError::UnsafeProjection {
            reasons: vec![Reason::new(
                BlockReasonCode::CorruptSource,
                "Empty preservation manifest",
                "بيان الحفظ فارغ",
                None,
            )],
        });
    }
    if manifest.parts.len() > MAX_MANIFEST_PARTS {
        return Err(CollabError::BudgetExceeded);
    }

    let mut part_index: BTreeMap<&str, usize> = BTreeMap::new();
    for (idx, part) in manifest.parts.iter().enumerate() {
        if part.key.as_str().is_empty() || part_index.insert(part.key.as_str(), idx).is_some() {
            return Err(CollabError::UnsafeProjection {
                reasons: vec![Reason::new(
                    BlockReasonCode::AmbiguousSourceSpan,
                    "Duplicate or empty part key",
                    "مفتاح جزء مكرر أو فارغ",
                    Some(part.key.clone()),
                )],
            });
        }

        // Validate every span is in-bounds and non-overlapping.
        let mut sorted_spans = part.spans.clone();
        sorted_spans.sort_by_key(|s| (s.offset, s.len));
        for (i, span) in sorted_spans.iter().enumerate() {
            let Some(end) = span.end() else {
                return Err(CollabError::UnsafeProjection {
                    reasons: vec![Reason::new(
                        BlockReasonCode::AmbiguousSourceSpan,
                        "Overflowing source span",
                        "نطاق مصدر يتجاوز الحد الأقصى",
                        Some(part.key.clone()),
                    )],
                });
            };
            if end > source_len {
                return Err(CollabError::UnsafeProjection {
                    reasons: vec![Reason::new(
                        BlockReasonCode::AmbiguousSourceSpan,
                        "Source span exceeds source bytes",
                        "نطاق المصدر يتجاوز حجم الملف الأصلي",
                        Some(part.key.clone()),
                    )],
                });
            }
            if i > 0 && sorted_spans[i - 1].overlaps(*span) {
                return Err(CollabError::UnsafeProjection {
                    reasons: vec![Reason::new(
                        BlockReasonCode::AmbiguousSourceSpan,
                        "Overlapping ownership spans",
                        "نطاقات ملكية متداخلة",
                        Some(part.key.clone()),
                    )],
                });
            }
        }
    }

    // Check every dependency exists and detect cycles via 3-color DFS.
    let mut adj: Vec<Vec<usize>> = Vec::with_capacity(manifest.parts.len());
    for part in &manifest.parts {
        let mut edges = Vec::with_capacity(part.deps.len());
        for dep in &part.deps {
            let Some(&dep_idx) = part_index.get(dep.as_str()) else {
                return Err(CollabError::UnsafeProjection {
                    reasons: vec![Reason::new(
                        BlockReasonCode::UnknownDependency,
                        "Unknown native part dependency",
                        "تبعية جزء أصلي غير معروفة",
                        Some(dep.clone()),
                    )],
                });
            };
            edges.push(dep_idx);
        }
        adj.push(edges);
    }

    // 0 = unvisited, 1 = visiting, 2 = done.
    let mut state = vec![0u8; manifest.parts.len()];
    for start in 0..manifest.parts.len() {
        if state[start] != 0 {
            continue;
        }
        let mut stack: Vec<(usize, usize)> = vec![(start, 0)];
        state[start] = 1;
        while let Some((node, next_edge)) = stack.last_mut() {
            let cur = *node;
            if *next_edge < adj[cur].len() {
                let target = adj[cur][*next_edge];
                *next_edge += 1;
                match state[target] {
                    0 => {
                        state[target] = 1;
                        stack.push((target, 0));
                    }
                    1 => {
                        return Err(CollabError::UnsafeProjection {
                            reasons: vec![Reason::new(
                                BlockReasonCode::CyclicDependency,
                                "Cyclic native relationship graph",
                                "دورة مغلقة في مخطط علاقات الأجزاء",
                                Some(manifest.parts[target].key.clone()),
                            )],
                        });
                    }
                    _ => {}
                }
            } else {
                state[cur] = 2;
                stack.pop();
            }
        }
    }

    Ok(())
}

/// Expand a set of dirty part keys transitively through the manifest's dependency graph.
pub fn expand_dependencies(manifest: &Manifest, seeds: &[NativeRef]) -> Vec<NativeRef> {
    let mut map: BTreeMap<&str, &maktab_protocol::collab::Part> = BTreeMap::new();
    for part in &manifest.parts {
        map.insert(part.key.as_str(), part);
    }
    let mut visited: BTreeSet<NativeRef> = BTreeSet::new();
    let mut queue: Vec<NativeRef> = seeds.to_vec();
    while let Some(key) = queue.pop() {
        if !visited.insert(key.clone()) {
            continue;
        }
        if let Some(part) = map.get(key.as_str()) {
            for dep in &part.deps {
                if !visited.contains(dep) {
                    queue.push(dep.clone());
                }
            }
        }
    }
    visited.into_iter().collect()
}
