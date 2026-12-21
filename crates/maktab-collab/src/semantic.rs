//! Canonical neutral semantic projection (`SemanticDoc`) shared across all codecs and
//! preservation verifiers (`S05-01`).
//!
//! Preserves authored Unicode bytes without NFC/NFD normalization, keeps stable entity
//! identities and native proposal metadata, and ignores clocks, presence, and private views.

use maktab_protocol::collab::{Digest, EntityId};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::collections::{BTreeMap, BTreeSet};

/// One contiguous rich-text run with exact authored UTF-8 text and canonical marks.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RichTextRun {
    pub text: String,
    pub marks: BTreeMap<String, String>,
}

/// One node in the converged hierarchical `MovableTree`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SemanticNode {
    pub id: EntityId,
    pub parent: Option<EntityId>,
    pub order: u32,
    pub node_kind: String,
    pub attrs: BTreeMap<String, String>,
}

/// One entry in a converged `MovableList`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SemanticListItem {
    pub item_id: EntityId,
    pub value: String,
}

/// Neutral semantic document projected from a `CollabEngine` at a pinned frontier.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct SemanticDoc {
    pub nodes: BTreeMap<EntityId, SemanticNode>,
    pub texts: BTreeMap<EntityId, Vec<RichTextRun>>,
    pub lists: BTreeMap<EntityId, Vec<SemanticListItem>>,
    pub metadata: BTreeMap<String, String>,
    /// Local-only private views (e.g. zoom, preview mode, filter views). Excluded from
    /// canonical native-visible semantic equality and digest computation.
    #[serde(default)]
    pub private_views: BTreeMap<String, String>,
}

impl SemanticDoc {
    /// Return the exact authored UTF-8 text of `entity` without Unicode normalization.
    pub fn plain_text(&self, entity: EntityId) -> Option<String> {
        if let Some(runs) = self.texts.get(&entity) {
            let mut out = String::new();
            for run in runs {
                out.push_str(&run.text);
            }
            return Some(out);
        }
        if self.nodes.contains_key(&entity) {
            return Some(String::new());
        }
        None
    }

    /// Replace the rich-text runs for `entity` with a single unformatted run.
    pub fn set_plain_text(&mut self, entity: EntityId, text: &str) {
        if text.is_empty() {
            self.texts.insert(entity, Vec::new());
        } else {
            self.texts.insert(
                entity,
                vec![RichTextRun {
                    text: String::from(text),
                    marks: BTreeMap::new(),
                }],
            );
        }
    }

    /// Canonical native-visible semantic equality, ignoring `private_views`, clocks, and presence.
    pub fn canonical_equals(&self, other: &Self) -> bool {
        self.nodes == other.nodes
            && self.texts == other.texts
            && self.lists == other.lists
            && self.metadata == other.metadata
    }

    /// Verify that the projected node hierarchy contains no containment cycles.
    pub fn is_tree_acyclic(&self) -> bool {
        let max_steps = self.nodes.len() + 1;
        for &id in self.nodes.keys() {
            let mut cursor = self.nodes.get(&id).and_then(|n| n.parent);
            let mut visited = BTreeSet::new();
            visited.insert(id);
            let mut steps = 0usize;
            while let Some(parent_id) = cursor {
                if !visited.insert(parent_id) || steps > max_steps {
                    return false;
                }
                cursor = self.nodes.get(&parent_id).and_then(|n| n.parent);
                steps += 1;
            }
        }
        true
    }

    /// Return all `EntityId`s whose node, rich text, or list state differs from `baseline`.
    pub fn dirty_entities(&self, baseline: &Self) -> Vec<EntityId> {
        let mut dirty = BTreeSet::new();
        for id in self.nodes.keys().chain(baseline.nodes.keys()) {
            if self.nodes.get(id) != baseline.nodes.get(id) {
                dirty.insert(*id);
            }
        }
        for id in self.texts.keys().chain(baseline.texts.keys()) {
            if normalize_runs(self.texts.get(id)) != normalize_runs(baseline.texts.get(id)) {
                dirty.insert(*id);
            }
        }
        for id in self.lists.keys().chain(baseline.lists.keys()) {
            if self.lists.get(id) != baseline.lists.get(id) {
                dirty.insert(*id);
            }
        }
        dirty.into_iter().collect()
    }

    /// Compute the deterministic SHA-256 digest over native-visible canonical semantics.
    ///
    /// Never normalizes authored Unicode and excludes `private_views`.
    pub fn canonical_digest(&self) -> Digest {
        let mut hasher = Sha256::new();
        hasher.update(b"maktab:semantic:v1");

        feed_u64(&mut hasher, self.nodes.len() as u64);
        for (id, node) in &self.nodes {
            hasher.update(id.0.as_bytes());
            match node.parent {
                Some(p) => {
                    hasher.update([1u8]);
                    hasher.update(p.0.as_bytes());
                }
                None => hasher.update([0u8]),
            }
            feed_u64(&mut hasher, u64::from(node.order));
            feed_str(&mut hasher, &node.node_kind);
            feed_u64(&mut hasher, node.attrs.len() as u64);
            for (k, v) in &node.attrs {
                feed_str(&mut hasher, k);
                feed_str(&mut hasher, v);
            }
        }

        feed_u64(&mut hasher, self.texts.len() as u64);
        for (id, runs) in &self.texts {
            let merged = coalesce_runs(runs);
            if merged.is_empty() {
                continue;
            }
            hasher.update(id.0.as_bytes());
            feed_u64(&mut hasher, merged.len() as u64);
            for run in &merged {
                feed_str(&mut hasher, &run.text);
                feed_u64(&mut hasher, run.marks.len() as u64);
                for (mk, mv) in &run.marks {
                    feed_str(&mut hasher, mk);
                    feed_str(&mut hasher, mv);
                }
            }
        }

        feed_u64(&mut hasher, self.lists.len() as u64);
        for (id, items) in &self.lists {
            hasher.update(id.0.as_bytes());
            feed_u64(&mut hasher, items.len() as u64);
            for item in items {
                hasher.update(item.item_id.0.as_bytes());
                feed_str(&mut hasher, &item.value);
            }
        }

        feed_u64(&mut hasher, self.metadata.len() as u64);
        for (k, v) in &self.metadata {
            feed_str(&mut hasher, k);
            feed_str(&mut hasher, v);
        }

        Digest(hasher.finalize().into())
    }
}

/// Coalesce adjacent rich-text runs that share identical marks while keeping exact UTF-8 bytes.
pub fn coalesce_runs(runs: &[RichTextRun]) -> Vec<RichTextRun> {
    let mut out: Vec<RichTextRun> = Vec::new();
    for run in runs {
        if run.text.is_empty() {
            continue;
        }
        if let Some(last) = out.last_mut() {
            if last.marks == run.marks {
                last.text.push_str(&run.text);
                continue;
            }
        }
        out.push(run.clone());
    }
    out
}

fn normalize_runs(runs: Option<&Vec<RichTextRun>>) -> Vec<RichTextRun> {
    match runs {
        Some(r) => coalesce_runs(r),
        None => Vec::new(),
    }
}

fn feed_u64(hasher: &mut Sha256, v: u64) {
    hasher.update(v.to_be_bytes());
}

fn feed_str(hasher: &mut Sha256, s: &str) {
    feed_u64(hasher, s.len() as u64);
    hasher.update(s.as_bytes());
}
