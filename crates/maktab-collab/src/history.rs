//! Earlier states of a live document and the way back to them.
//!
//! An earlier state is read from the full history a head checkpoint holds, and going back to
//! it is ordinary editing: [`restore`] writes the typed changes that turn the head into the
//! earlier state, so a room admits, records and broadcasts them like any other edit.
//!
//! [`clashes`] tells which attribute writes were made by somebody who had not seen a write to
//! the same place, which is what a person is asked to look at afterwards.

use crate::engine::{CollabEngine, EngineCapabilities, EngineConfig, Result};
use crate::open_engine;
use crate::semantic::{coalesce_runs, RichTextRun, SemanticDoc, SemanticNode};
#[cfg(feature = "loro-engine")]
use crate::verify::checkout_loro_base_checkpoint;
#[cfg(feature = "loro-engine")]
use maktab_protocol::collab::Stamp;
use maktab_protocol::collab::{
    ActionSource, Batch, Checkpoint, Codec, CollabError, EntityId, Intent, LocalOrigin, PeerId,
};
use maktab_protocol::{ActorId, DocumentRole};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// The encoded size of one batch of changes, well below the 64 KiB one offer may have.
const BATCH_BYTES: usize = 32 * 1024;
/// Single changes in one batch. Creating a node counts as one more for each attribute.
const BATCH_OPS: usize = 800;
/// Characters in one inserted piece: four bytes each still fit a batch.
const PIECE: usize = 4_000;
/// A change that cannot be split and is larger than this cannot be sent at all.
const LARGEST: usize = 56 * 1024;

fn unsafe_projection() -> CollabError {
    CollabError::UnsafeProjection { reasons: vec![] }
}

#[cfg(feature = "loro-engine")]
fn clocks(vector: &[u8]) -> Result<loro::VersionVector> {
    if vector.is_empty() {
        return Ok(loro::VersionVector::default());
    }
    loro::VersionVector::decode(vector).map_err(|_| CollabError::MissingBase)
}

/// Each writer of an update with its first clock and the one after its last.
#[cfg(feature = "loro-engine")]
fn spans(raw: &[u8]) -> Result<Vec<(u64, i32, i32)>> {
    let meta =
        loro::LoroDoc::decode_import_blob_meta(raw, true).map_err(|_| CollabError::MissingBase)?;
    Ok(meta
        .partial_end_vv
        .iter()
        .map(|(&peer, &end)| {
            let start = meta.partial_start_vv.get(&peer).copied().unwrap_or(0);
            (peer, start, end)
        })
        .collect())
}

/// The document as it was at `vector`, out of the history that `head` holds.
#[cfg(feature = "loro-engine")]
pub fn at(head: &Checkpoint, vector: &[u8]) -> Result<Checkpoint> {
    if head.at.codec != Codec::LoroV1 {
        return Err(CollabError::WrongCodec {
            expected: Codec::LoroV1,
            actual: head.at.codec,
        });
    }
    let clocks = clocks(vector)?;
    let doc = loro::LoroDoc::new();
    doc.import(&head.snapshot)
        .map_err(|_| CollabError::MissingBase)?;
    let stamp = Stamp {
        vector: clocks.encode(),
        frontier: doc.vv_to_frontiers(&clocks).encode(),
        ..head.at.clone()
    };
    checkout_loro_base_checkpoint(head, &stamp).map_err(|_| CollabError::MissingBase)
}

/// What `vector` was before the change `raw`, which was the last one to get into it.
#[cfg(feature = "loro-engine")]
pub fn without(vector: &[u8], raw: &[u8]) -> Result<Vec<u8>> {
    let mut clocks = clocks(vector)?;
    for (peer, start, end) in spans(raw)? {
        if clocks.get(&peer).copied().unwrap_or(0) != end {
            return Err(CollabError::MissingBase);
        }
        if start > 0 {
            clocks.insert(peer, start);
        } else {
            clocks.remove(&peer);
        }
    }
    Ok(clocks.encode())
}

/// Whether two vectors name the same state.
#[cfg(feature = "loro-engine")]
pub fn same_vector(a: &[u8], b: &[u8]) -> Result<bool> {
    Ok(clocks(a)? == clocks(b)?)
}

/// How many operations of a writer a vector names.
#[cfg(feature = "loro-engine")]
pub fn clock_in(vector: &[u8], peer: PeerId) -> Result<i32> {
    Ok(clocks(vector)?.get(&peer.0).copied().unwrap_or(0))
}

/// The document of `head` and where it keeps the attributes of a node, if that is there.
#[cfg(feature = "loro-engine")]
fn attributes_of(
    head: &Checkpoint,
    target: EntityId,
) -> Result<Option<(loro::LoroDoc, loro::LoroMap)>> {
    if head.at.codec != Codec::LoroV1 {
        return Err(CollabError::WrongCodec {
            expected: Codec::LoroV1,
            actual: head.at.codec,
        });
    }
    let doc = loro::LoroDoc::new();
    doc.import(&head.snapshot)
        .map_err(|_| CollabError::MissingBase)?;
    let tree = doc.get_tree("nodes");
    let Some(node) = crate::engine::loro::find_tree_id(&tree, target) else {
        return Ok(None);
    };
    let attrs = tree.get_meta(node).map_err(|_| CollabError::MissingBase)?;
    Ok(Some((doc, attrs)))
}

/// Who wrote the value that an attribute has now, or emptied it. The value alone does not tell:
/// somebody else may have written the same. `None` if the node or the attribute was never there.
#[cfg(feature = "loro-engine")]
pub fn last_writer(head: &Checkpoint, target: EntityId, key: &str) -> Result<Option<PeerId>> {
    let Some((_doc, attrs)) = attributes_of(head, target)? else {
        return Ok(None);
    };
    Ok(attrs.get_last_editor(&format!("attr:{key}")).map(PeerId))
}

/// Operations of a writer that are looked through at once.
#[cfg(feature = "loro-engine")]
const LOOK_THROUGH: i32 = 1024;

/// The very operation that an attribute has its value from: as [`last_writer`], with its number.
/// It is read from the history in `head`, which a room keeps when it cuts its log short. `None`
/// also if that history does not go back far enough.
#[cfg(feature = "loro-engine")]
pub fn last_write(head: &Checkpoint, target: EntityId, key: &str) -> Result<Option<(PeerId, i32)>> {
    use loro::ContainerTrait as _;
    let Some((doc, attrs)) = attributes_of(head, target)? else {
        return Ok(None);
    };
    let name = format!("attr:{key}");
    let Some(peer) = attrs.get_last_editor(&name) else {
        return Ok(None);
    };
    let cid = attrs.id();
    // Of the writes of one writer the last one stands.
    let mut end = doc.oplog_vv().get(&peer).copied().unwrap_or(0);
    while end > 0 {
        let start = (end - LOOK_THROUGH).max(0);
        let found = doc
            .export_json_in_id_span(loro::IdSpan::new(peer, start, end))
            .iter()
            .flat_map(|change| &change.ops)
            .filter(|op| {
                op.container == cid
                    && matches!(
                        &op.content,
                        loro::JsonOpContent::Map(
                            loro::JsonMapOp::Insert { key, .. } | loro::JsonMapOp::Delete { key }
                        ) if *key == name
                    )
            })
            .map(|op| op.counter)
            .max();
        if let Some(counter) = found {
            return Ok(Some((PeerId(peer), counter)));
        }
        end = start;
    }
    Ok(None)
}

#[cfg(not(feature = "loro-engine"))]
const DISABLED: CollabError = CollabError::CodecDisabled {
    codec: Codec::LoroV1,
};

/// Without the engine there is no history to read.
#[cfg(not(feature = "loro-engine"))]
pub fn at(_head: &Checkpoint, _vector: &[u8]) -> Result<Checkpoint> {
    Err(DISABLED)
}

/// Without the engine there is no history to read.
#[cfg(not(feature = "loro-engine"))]
pub fn without(_vector: &[u8], _raw: &[u8]) -> Result<Vec<u8>> {
    Err(DISABLED)
}

/// Without the engine there is no history to read.
#[cfg(not(feature = "loro-engine"))]
pub fn same_vector(_a: &[u8], _b: &[u8]) -> Result<bool> {
    Err(DISABLED)
}

/// Without the engine there is no history to read.
#[cfg(not(feature = "loro-engine"))]
pub fn clock_in(_vector: &[u8], _peer: PeerId) -> Result<i32> {
    Err(DISABLED)
}

/// Without the engine there is no history to read.
#[cfg(not(feature = "loro-engine"))]
pub fn last_write(
    _head: &Checkpoint,
    _target: EntityId,
    _key: &str,
) -> Result<Option<(PeerId, i32)>> {
    Err(DISABLED)
}

/// Without the engine there is no history to read.
#[cfg(not(feature = "loro-engine"))]
pub fn last_writer(_head: &Checkpoint, _target: EntityId, _key: &str) -> Result<Option<PeerId>> {
    Err(DISABLED)
}

/// Read what a checkpoint of this document says.
pub fn read(
    config: EngineConfig,
    caps: EngineCapabilities,
    checkpoint: &Checkpoint,
) -> Result<SemanticDoc> {
    let mut engine = open_engine(config, caps)?;
    engine.restore(checkpoint)?;
    engine.project()
}

/// Whether both documents show the same nodes in the same places with the same text. Text a
/// deleted node has left behind does not count.
pub fn same(a: &SemanticDoc, b: &SemanticDoc) -> bool {
    a.nodes == b.nodes && a.nodes.keys().all(|id| runs(a, *id) == runs(b, *id))
}

/// The changes that make `head` read like `then` again, in the order they have to be sent.
/// `None` when it already does.
///
/// The changes are written by `config.peer`, which must be new to the document.
pub fn restore(
    config: EngineConfig,
    caps: EngineCapabilities,
    head: &Checkpoint,
    then: &SemanticDoc,
) -> Result<Option<Vec<Batch>>> {
    let mut engine = open_engine(config, caps)?;
    engine.restore(head)?;
    let now = engine.project()?;
    if same(&now, then) {
        return Ok(None);
    }
    let origin = LocalOrigin {
        doc_id: config.doc_id,
        account_id: ActorId(Uuid::nil()),
        peer: config.peer,
        action_group: Uuid::nil(),
        source: ActionSource::UserEdit,
        role: DocumentRole::Editor,
    };
    let mut batches = Vec::new();
    let mut changes = Vec::new();
    place(&now, then, &mut changes)?;
    for (id, node) in &then.nodes {
        if let Some(old) = now.nodes.get(id) {
            attributes(old, node, &mut changes);
        }
        write(*id, &plain(&now, *id), &plain(then, *id), &mut changes);
    }
    send(engine.as_mut(), origin, changes, &mut batches)?;

    // Inserted text takes over the formatting around it, so what is left to change in the
    // formatting shows only now.
    let written = engine.project()?;
    let mut changes = Vec::new();
    for id in then.nodes.keys() {
        format(*id, &runs(&written, *id), &runs(then, *id), &mut changes);
    }
    send(engine.as_mut(), origin, changes, &mut batches)?;
    if !same(&engine.project()?, then) {
        return Err(unsafe_projection());
    }
    Ok(Some(batches))
}

fn runs(doc: &SemanticDoc, id: EntityId) -> Vec<RichTextRun> {
    doc.texts
        .get(&id)
        .map_or_else(Vec::new, |runs| coalesce_runs(runs))
}

fn plain(doc: &SemanticDoc, id: EntityId) -> Vec<char> {
    doc.texts
        .get(&id)
        .into_iter()
        .flatten()
        .flat_map(|run| run.text.chars())
        .collect()
}

/// The children of each parent in their order.
fn families(doc: &SemanticDoc) -> BTreeMap<Option<EntityId>, Vec<EntityId>> {
    let mut nodes: Vec<&SemanticNode> = doc.nodes.values().collect();
    nodes.sort_by_key(|node| (node.order, node.id));
    let mut out = BTreeMap::<_, Vec<_>>::new();
    for node in nodes {
        out.entry(node.parent).or_default().push(node.id);
    }
    out
}

/// Put every node of `then` in its place and delete the others.
fn place(now: &SemanticDoc, then: &SemanticDoc, changes: &mut Vec<Intent>) -> Result<()> {
    let wanted = families(then);
    let mut kids = families(now);
    let mut parents: BTreeMap<EntityId, Option<EntityId>> = now
        .nodes
        .values()
        .map(|node| (node.id, node.parent))
        .collect();

    // Whatever still holds a node of `then` can go only after that node has moved out.
    let mut holding = BTreeSet::new();
    for id in then.nodes.keys().filter(|id| parents.contains_key(id)) {
        let mut at = Some(*id);
        while let Some(id) = at {
            if !holding.insert(id) {
                break;
            }
            at = parents.get(&id).copied().flatten();
        }
    }
    let empty = |id: &EntityId| !holding.contains(id);
    let tops: Vec<EntityId> = parents
        .iter()
        .filter(|(id, parent)| empty(id) && !parent.as_ref().is_some_and(empty))
        .map(|(id, _)| *id)
        .collect();
    for id in tops {
        delete(id, &mut kids, &mut parents, changes);
    }

    let mut queue = std::collections::VecDeque::from([None]);
    let mut placed = 0;
    while let Some(parent) = queue.pop_front() {
        for (index, id) in wanted.get(&parent).into_iter().flatten().enumerate() {
            placed += 1;
            queue.push_back(Some(*id));
            let here = kids.entry(parent).or_default();
            if here.get(index) == Some(id) {
                continue;
            }
            let at = u32::try_from(index).map_err(|_| CollabError::BudgetExceeded)?;
            match parents.insert(*id, parent) {
                None => {
                    create(&then.nodes[id], at, changes);
                    here.insert(index, *id);
                }
                Some(old) => {
                    changes.push(Intent::MoveNode {
                        id: *id,
                        new_parent: parent,
                        index: Some(at),
                    });
                    kids.entry(old).or_default().retain(|other| other != id);
                    kids.entry(parent).or_default().insert(index, *id);
                }
            }
        }
    }
    if placed != then.nodes.len() {
        return Err(unsafe_projection());
    }
    let rest: Vec<EntityId> = parents
        .iter()
        .filter(|(id, parent)| {
            !then.nodes.contains_key(id) && parent.is_none_or(|p| then.nodes.contains_key(&p))
        })
        .map(|(id, _)| *id)
        .collect();
    for id in rest {
        delete(id, &mut kids, &mut parents, changes);
    }
    Ok(())
}

fn delete(
    id: EntityId,
    kids: &mut BTreeMap<Option<EntityId>, Vec<EntityId>>,
    parents: &mut BTreeMap<EntityId, Option<EntityId>>,
    changes: &mut Vec<Intent>,
) {
    changes.push(Intent::DeleteNode { id });
    if let Some(siblings) = parents.get(&id).and_then(|parent| kids.get_mut(parent)) {
        siblings.retain(|other| *other != id);
    }
    let mut gone = vec![id];
    while let Some(id) = gone.pop() {
        parents.remove(&id);
        gone.extend(kids.remove(&Some(id)).unwrap_or_default());
    }
}

fn create(node: &SemanticNode, index: u32, changes: &mut Vec<Intent>) {
    let mut attrs = BTreeMap::new();
    let mut later = Vec::new();
    let mut size = 0;
    for (key, value) in &node.attrs {
        size += key.len() + value.len();
        if size <= PIECE && attrs.len() < 64 {
            attrs.insert(key.clone(), value.clone());
        } else {
            later.push(Intent::SetAttr {
                id: node.id,
                key: key.clone(),
                value: Some(value.clone()),
            });
        }
    }
    changes.push(Intent::CreateNode {
        id: node.id,
        parent: node.parent,
        index: Some(index),
        node_kind: node.node_kind.clone(),
        attrs,
    });
    changes.extend(later);
}

fn attributes(old: &SemanticNode, new: &SemanticNode, changes: &mut Vec<Intent>) {
    let keys: BTreeSet<&String> = old.attrs.keys().chain(new.attrs.keys()).collect();
    for key in keys {
        let value = new.attrs.get(key);
        if old.attrs.get(key) != value {
            changes.push(Intent::SetAttr {
                id: new.id,
                key: key.clone(),
                value: value.cloned(),
            });
        }
    }
}

/// Replace only the part of the text between what both begin and end with.
fn write(target: EntityId, old: &[char], new: &[char], changes: &mut Vec<Intent>) {
    let start = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let end = old[start..]
        .iter()
        .rev()
        .zip(new[start..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let gone = old.len() - start - end;
    if gone > 0 {
        changes.push(Intent::TextDelete {
            target,
            pos: start as u32,
            len: gone as u32,
        });
    }
    let mut pos = start;
    for piece in new[start..new.len() - end].chunks(PIECE) {
        changes.push(Intent::TextInsert {
            target,
            pos: pos as u32,
            text: piece.iter().collect(),
        });
        pos += piece.len();
    }
}

/// Both have the same characters. Only their formatting may differ.
fn format(target: EntityId, old: &[RichTextRun], new: &[RichTextRun], changes: &mut Vec<Intent>) {
    let marks = |runs: &[RichTextRun]| {
        let mut out = BTreeMap::<String, Vec<(u32, u32, String)>>::new();
        let mut at = 0;
        for run in runs {
            let end = at + run.text.chars().count() as u32;
            for (key, value) in &run.marks {
                let spans = out.entry(key.clone()).or_default();
                match spans.last_mut() {
                    Some(last) if last.1 == at && last.2 == *value => last.1 = end,
                    _ => spans.push((at, end, value.clone())),
                }
            }
            at = end;
        }
        out
    };
    let (old, new) = (marks(old), marks(new));
    let keys: BTreeSet<&String> = old.keys().chain(new.keys()).collect();
    for key in keys {
        let (before, after) = (old.get(key), new.get(key));
        if before == after {
            continue;
        }
        for (start, end, _) in before.into_iter().flatten() {
            changes.push(Intent::TextUnmark {
                target,
                start: *start,
                end: *end,
                key: key.clone(),
            });
        }
        for (start, end, value) in after.into_iter().flatten() {
            changes.push(Intent::TextMark {
                target,
                start: *start,
                end: *end,
                key: key.clone(),
                value: value.clone(),
            });
        }
    }
}

fn send(
    engine: &mut dyn CollabEngine,
    origin: LocalOrigin,
    changes: Vec<Intent>,
    batches: &mut Vec<Batch>,
) -> Result<()> {
    let mut group: Vec<Intent> = Vec::new();
    let (mut bytes, mut ops) = (0, 0);
    let mut flush = |group: &mut Vec<Intent>| -> Result<()> {
        let all = std::mem::take(group);
        if !all.is_empty() {
            batches.push(engine.transact(origin, Intent::Compound(all))?);
        }
        Ok(())
    };
    for change in changes {
        let size = serde_json::to_vec(&change)
            .map_err(|_| CollabError::BudgetExceeded)?
            .len();
        if size > LARGEST {
            return Err(CollabError::BudgetExceeded);
        }
        let count = match &change {
            Intent::CreateNode { attrs, .. } => 3 + attrs.len(),
            _ => 2,
        };
        if bytes + size > BATCH_BYTES || ops + count > BATCH_OPS {
            flush(&mut group)?;
            (bytes, ops) = (0, 0);
        }
        bytes += size + 1;
        ops += count;
        group.push(change);
    }
    flush(&mut group)
}

/// One committed change of the room's log.
#[derive(Clone, Debug)]
pub struct Logged<'a> {
    pub rev: u64,
    /// The clocks of what its writer had seen.
    pub base: &'a [u8],
    pub intent: &'a Intent,
    pub raw: &'a [u8],
}

/// An attribute written without having seen another write to it.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Clash {
    /// The later of the two changes.
    pub rev: u64,
    pub target: EntityId,
    pub key: String,
    /// What the later change wanted to write.
    pub mine: Option<String>,
    /// Both have writers from before [`MIN_MINTED_PEER_ID`], or one of them corrects a cell. At the
    /// same Lamport time nothing but those numbers decides between them.
    ///
    /// [`MIN_MINTED_PEER_ID`]: crate::identity::MIN_MINTED_PEER_ID
    pub modest: bool,
}

/// The last write of each attribute in a change.
pub fn writes(intent: &Intent) -> BTreeMap<(EntityId, String), Option<String>> {
    let mut out = BTreeMap::new();
    let mut left = vec![intent];
    while let Some(intent) = left.pop() {
        match intent {
            // The first one taken from the back is the last one written.
            Intent::Compound(items) => left.extend(items),
            Intent::SetAttr { id, key, value } => {
                out.entry((*id, key.clone()))
                    .or_insert_with(|| value.clone());
            }
            _ => {}
        }
    }
    out
}

/// Writes to the same attribute where the later writer had not seen the earlier one. `log` is
/// in the order of the revisions. Only changes after `since` are reported, and only for the
/// attributes `watched` accepts.
#[cfg(feature = "loro-engine")]
pub fn clashes(
    log: &[Logged<'_>],
    since: u64,
    watched: impl Fn(&str) -> bool,
) -> Result<Vec<Clash>> {
    let mut found = Vec::new();
    // For each attribute, who wrote it and with which clock.
    let mut written = BTreeMap::<(EntityId, String), BTreeMap<u64, i32>>::new();
    for row in log {
        let seen = clocks(row.base)?;
        let ends: Vec<(u64, i32)> = spans(row.raw)?
            .into_iter()
            .map(|(peer, _, end)| (peer, end))
            .collect();
        for ((target, key), mine) in writes(row.intent) {
            if !watched(&key) {
                continue;
            }
            let writers = written.entry((target, key.clone())).or_default();
            let unseen: Vec<u64> = writers
                .iter()
                .filter(|&(peer, clock)| seen.get(peer).copied().unwrap_or(0) < *clock)
                .map(|(peer, _)| *peer)
                .collect();
            if !unseen.is_empty() && row.rev > since {
                let low = |peer: &u64| *peer < crate::identity::MIN_MINTED_PEER_ID;
                found.push(Clash {
                    rev: row.rev,
                    target,
                    key,
                    mine,
                    modest: unseen.iter().any(low) && ends.iter().all(|(peer, _)| low(peer)),
                });
            }
            writers.extend(ends.iter().copied());
        }
    }
    Ok(found)
}

/// Without the engine there is no history to read.
#[cfg(not(feature = "loro-engine"))]
pub fn clashes(
    _log: &[Logged<'_>],
    _since: u64,
    _watched: impl Fn(&str) -> bool,
) -> Result<Vec<Clash>> {
    Err(DISABLED)
}
