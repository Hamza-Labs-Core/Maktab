//! Deterministic review of permission-filtered native projections. Never evaluate formulas.
use maktab_protocol::{history::*, ActorId};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

pub const ALGORITHM: i32 = 1;
/// For sheets, derive the entity UUID from stable sheet/row/column IDs, never A1.
/// Values are canonical typed strings (including scale), formulas include binding flags.
/// Blocks contain exact logical text. Marks include run extents and suggestions.
pub struct Entry {
    pub locator: Locator,
    pub parent: Option<Uuid>,
    pub value: Option<String>,
    pub formula: Option<String>,
    pub format: Option<String>,
    pub structure: Option<String>,
    pub unavailable: bool,
    pub author: Option<ActorId>,
}
pub struct Projection {
    pub entries: Vec<Entry>,
    pub incomplete: bool,
}
fn index(p: &Projection) -> BTreeMap<Uuid, usize> {
    p.entries
        .iter()
        .enumerate()
        .map(|(n, e)| (e.locator.entity, n))
        .collect()
}
/// Longest increasing subsequence of surviving identities. Insertions alone never move a block.
fn stationary(old: &BTreeMap<Uuid, usize>, new: &Projection) -> BTreeSet<Uuid> {
    let mut tails: Vec<(usize, usize)> = Vec::new();
    let mut prev = vec![None; new.entries.len()];
    for (i, e) in new.entries.iter().enumerate() {
        let Some(&pos) = old.get(&e.locator.entity) else {
            continue;
        };
        let at = tails.partition_point(|&(v, _)| v < pos);
        if at > 0 {
            prev[i] = Some(tails[at - 1].1);
        }
        if at == tails.len() {
            tails.push((pos, i))
        } else {
            tails[at] = (pos, i)
        }
    }
    let mut keep = BTreeSet::new();
    let mut current = tails.last().map(|&(_, i)| i);
    while let Some(i) = current {
        keep.insert(new.entries[i].locator.entity);
        current = prev[i];
    }
    keep
}

pub fn compare(pair: Pair, left: &Projection, right: &Projection, limit: usize) -> Report {
    if pair.base == pair.target {
        return Report::default();
    }
    let mut out = Report {
        incomplete: left.incomplete || right.incomplete,
        ..Default::default()
    };
    if left.entries.len().saturating_add(right.entries.len()) > 1_000_000 {
        return Report {
            incomplete: true,
            ..Default::default()
        };
    }
    let old = index(left);
    let new = index(right);
    if old.len() != left.entries.len() || new.len() != right.entries.len() {
        return Report {
            incomplete: true,
            ..Default::default()
        };
    }
    let keep = stationary(&old, right);
    let ns = Uuid::new_v5(&pair.base.0, pair.target.0.as_bytes());
    let mut bytes = 0usize;
    let ids = left.entries.iter().map(|e| e.locator.entity).chain(
        right
            .entries
            .iter()
            .map(|e| e.locator.entity)
            .filter(|id| !old.contains_key(id)),
    );
    for id in ids {
        let a = old.get(&id).map(|&i| &left.entries[i]);
        let b = new.get(&id).map(|&i| &right.entries[i]);
        let mut emit = |kind: Kind, before: Option<&str>, after: Option<&str>| {
            bytes = bytes
                .saturating_add(before.map_or(0, str::len))
                .saturating_add(after.map_or(0, str::len));
            if out.hunks.len() >= limit.min(10_000) || bytes > 4 * 1024 * 1024 {
                out.incomplete = true;
                return;
            }
            if kind == Kind::Unavailable {
                out.incomplete = true
            }
            out.hunks.push(Hunk {
                id: Uuid::new_v5(&ns, format!("{ALGORITHM}/{id}/{kind:?}").as_bytes()),
                kind,
                left: a.map(|e| e.locator.clone()),
                right: b.map(|e| e.locator.clone()),
                before: before.map(str::to_owned),
                after: after.map(str::to_owned),
                author: b.or(a).and_then(|e| e.author),
            });
        };
        match (a, b) {
            (Some(x), Some(y)) => {
                if !keep.contains(&id) || x.parent != y.parent || x.locator != y.locator {
                    emit(
                        Kind::Move,
                        x.locator.address.as_deref(),
                        y.locator.address.as_deref(),
                    )
                }
                for (kind, l, r) in [
                    (Kind::Structure, &x.structure, &y.structure),
                    (Kind::Formula, &x.formula, &y.formula),
                    (
                        if x.locator.address.is_some() {
                            Kind::Value
                        } else {
                            Kind::Replace
                        },
                        &x.value,
                        &y.value,
                    ),
                    (Kind::Format, &x.format, &y.format),
                ] {
                    if l != r {
                        emit(kind, l.as_deref(), r.as_deref())
                    }
                }
            }
            (Some(x), None) => emit(Kind::Delete, x.value.as_deref(), None),
            (None, Some(y)) => emit(Kind::Insert, None, y.value.as_deref()),
            _ => unreachable!(),
        }
        if a.is_some_and(|e| e.unavailable) || b.is_some_and(|e| e.unavailable) {
            emit(Kind::Unavailable, None, None)
        }
        if bytes > 4 * 1024 * 1024 || out.hunks.len() >= limit.min(10_000) && out.incomplete {
            break;
        }
    }
    out
}

/// Convert a pinned, already masked collaboration snapshot. Ignore private views.
/// Order siblings by their authored order, then by identity. List and metadata
/// values retain their canonical representation even when no text is present.
pub fn from_semantic(doc: &crate::semantic::SemanticDoc) -> serde_json::Result<Projection> {
    let mut entries = Vec::new();
    let mut ids: BTreeSet<_> = doc.nodes.keys().copied().collect();
    ids.extend(doc.texts.keys().copied());
    ids.extend(doc.lists.keys().copied());
    let mut ordered: Vec<_> = ids.into_iter().collect();
    ordered.sort_by_key(|id| doc.nodes.get(id).map(|n| (n.parent, n.order, *id)));
    for id in ordered {
        let node = doc.nodes.get(&id);
        let mut styles = Vec::new();
        if let Some(runs) = doc.texts.get(&id) {
            let mut offset = 0;
            for run in runs {
                if !run.marks.is_empty() {
                    styles.push((offset, run.text.len(), &run.marks));
                }
                offset += run.text.len();
            }
        }
        entries.push(Entry {
            locator: Locator {
                entity: id.0,
                address: None,
            },
            parent: node.and_then(|n| n.parent).map(|p| p.0),
            value: doc.plain_text(id),
            formula: None,
            format: Some(serde_json::to_string(&(node.map(|n| &n.attrs), styles))?),
            structure: Some(serde_json::to_string(&(
                node.map(|n| &n.node_kind),
                doc.lists.get(&id),
            ))?),
            unavailable: false,
            author: None,
        });
    }
    if !doc.metadata.is_empty() {
        entries.push(Entry {
            locator: Locator {
                entity: Uuid::nil(),
                address: None,
            },
            parent: None,
            value: None,
            formula: None,
            format: None,
            structure: Some(serde_json::to_string(&doc.metadata)?),
            unavailable: false,
            author: None,
        });
    }
    Ok(Projection {
        entries,
        incomplete: false,
    })
}
