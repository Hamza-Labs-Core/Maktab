//! Works out what another program changed, and brings only that into the live document.
//!
//! Three versions are compared: the one the other program started from, the one it wrote and
//! the live one. What only one side changed is taken from that side. Text that both sides
//! wrote stays, and for anything else that both changed the live document wins.
use super::OutsideNotice;
use maktab_collab::{
    semantic::{coalesce_runs, RichTextRun, SemanticDoc, SemanticListItem, SemanticNode},
    undo::derive_typed_intent_from_semantic_diff,
};
use maktab_protocol::collab::{ActionSource, EntityId, Intent};
use sha2::{Digest as _, Sha256};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
    ops::Range,
};

pub(super) type Hash = [u8; 32];
type Keys = BTreeMap<String, String>;
type NewId<'a> = &'a mut dyn FnMut() -> EntityId;

/// Beyond this many differences, everything between the common start and end counts as new.
const MAX_EDITS: usize = 2_000;
/// The largest comparison of two texts that the live document is asked to do.
const MAX_TEXT_CELLS: usize = 16_000_000;
/// How many pairs of blocks are compared by how alike they are.
const MAX_GUESSES: usize = 10_000;
/// Blocks this much alike, out of 1,000, are the same block with changes.
const ALIKE: usize = 500;
/// Two longer texts below this have nothing to do with each other.
const UNLIKE: usize = 250;
/// A second candidate this close makes a match unsure.
const CLOSE: usize = 100;
const LONG_TEXT: usize = 20;
/// See [`distance`].
const MISSING: usize = 3;
/// How much of a block is looked at to compare it.
const MAX_SAMPLE: usize = 2_000;

/// What to change in the live document.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MergePlan {
    pub intent: Intent,
    /// The live document after the change.
    pub merged: SemanticDoc,
    /// Places that both sides changed, where the live document stayed as it was.
    pub kept: usize,
}

impl MergePlan {
    /// How the change is recorded. People can't undo it by accident with their own work.
    pub const SOURCE: ActionSource = ActionSource::Import;
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MergeDecision {
    /// The live document already has everything.
    Unchanged,
    Merge(Box<MergePlan>),
    /// Keep the outside file as a copy, leave the live document alone and ask.
    KeepBothAndAsk(OutsideNotice),
}

pub(super) struct Compared {
    /// The outside version with the ids of the live document.
    pub version: Option<SemanticDoc>,
    pub decision: MergeDecision,
}

/// Compare `outside` with the version it was made from, and bring its changes into `live`.
///
/// `bases` are the versions the other program may have started from, newest first. A program
/// that didn't read the file again builds on an older one, and what came later is then not
/// something it removed. The version closest to `outside` counts.
pub fn merge(
    bases: &[&SemanticDoc],
    outside: &SemanticDoc,
    live: &SemanticDoc,
    new_id: &mut dyn FnMut() -> EntityId,
) -> MergeDecision {
    compare(bases, outside, live, new_id).decision
}

pub(super) fn compare(
    bases: &[&SemanticDoc],
    outside: &SemanticDoc,
    live: &SemanticDoc,
    new_id: NewId<'_>,
) -> Compared {
    let ask = |version, notice| Compared {
        version,
        decision: MergeDecision::KeepBothAndAsk(notice),
    };
    let outside = Tree::new(outside);
    if !outside.is_sound() {
        return ask(None, OutsideNotice::Unsure);
    }
    let mut best: Option<(usize, bool, &SemanticDoc, SemanticDoc)> = None;
    for &base in bases {
        let tree = Tree::new(base);
        let mut names = Names::new(&tree, &outside, live);
        names.find();
        let named = names.named(new_id);
        let cost = distance(base, &named);
        if best.as_ref().is_none_or(|best| cost < best.0) {
            best = Some((cost, names.unsure, base, named));
        }
        if cost == 0 {
            break;
        }
    }
    let Some((_, is_unsure, base, named)) = best else {
        return ask(None, OutsideNotice::Unsure);
    };
    if removes_most(base, &named) {
        return ask(Some(named), OutsideNotice::MostlyRemoved);
    }
    let three = if is_unsure {
        None
    } else {
        three_way(&Tree::new(base), &Tree::new(&named), &Tree::new(live))
    };
    let Some((merged, kept)) = three.filter(|(merged, _)| !is_too_long(live, merged)) else {
        return ask(Some(named), OutsideNotice::Unsure);
    };
    if removes_most(live, &merged) {
        return ask(Some(named), OutsideNotice::MostlyRemoved);
    }
    let decision = match intent(live, &merged) {
        Some(intent) => MergeDecision::Merge(Box::new(MergePlan {
            intent,
            merged,
            kept,
        })),
        None if kept == 0 => MergeDecision::Unchanged,
        // Everything the other program changed was changed or deleted by people too.
        None => return ask(Some(named), OutsideNotice::Unsure),
    };
    Compared {
        version: Some(named),
        decision,
    }
}

/// A document with the children of every node in order.
struct Tree<'a> {
    doc: &'a SemanticDoc,
    rows: BTreeMap<Option<EntityId>, Vec<EntityId>>,
    /// Parents before their children.
    order: Vec<EntityId>,
}

impl<'a> Tree<'a> {
    fn new(doc: &'a SemanticDoc) -> Self {
        let mut rows: BTreeMap<Option<EntityId>, Vec<EntityId>> = BTreeMap::new();
        for (id, node) in &doc.nodes {
            rows.entry(node.parent).or_default().push(*id);
        }
        for row in rows.values_mut() {
            row.sort_by_key(|id| (doc.nodes[id].order, *id));
        }
        let mut order = rows.get(&None).cloned().unwrap_or_default();
        let mut next = 0;
        while let Some(id) = order.get(next).copied() {
            order.extend(rows.get(&Some(id)).into_iter().flatten().copied());
            next += 1;
        }
        Self { doc, rows, order }
    }

    /// Whether every node hangs on the root, without circles.
    fn is_sound(&self) -> bool {
        self.order.len() == self.doc.nodes.len()
    }

    fn row(&self, parent: Option<EntityId>) -> &[EntityId] {
        self.rows.get(&parent).map(Vec::as_slice).unwrap_or(&[])
    }

    /// What each node and everything in it holds, without any id.
    fn signatures(&self) -> BTreeMap<EntityId, Hash> {
        let mut out: BTreeMap<EntityId, Hash> = BTreeMap::new();
        for id in self.order.iter().rev() {
            let node = &self.doc.nodes[id];
            let mut hash = Sha256::new();
            feed(&mut hash, &node.node_kind);
            feed_keys(&mut hash, &node.attrs);
            let runs = runs_of(self.doc, *id);
            feed_len(&mut hash, runs.len());
            for run in &runs {
                feed(&mut hash, &run.text);
                feed_keys(&mut hash, &run.marks);
            }
            feed_items(&mut hash, items_of(self.doc, *id));
            let row = self.row(Some(*id));
            feed_len(&mut hash, row.len());
            for child in row {
                hash.update(out[child]);
            }
            out.insert(*id, hash.finalize().into());
        }
        out
    }

    /// The text in a node and everything in it, or its attributes when there is none.
    fn sample(&self, id: EntityId) -> Vec<char> {
        let mut inside = vec![id];
        let mut next = 0;
        let mut text = Vec::new();
        let mut attrs = Vec::new();
        while let Some(id) = inside.get(next).copied() {
            if text.len() >= MAX_SAMPLE || next >= MAX_SAMPLE {
                break;
            }
            text.extend(letters_of(self.doc, id));
            for (key, value) in &self.doc.nodes[&id].attrs {
                attrs.extend(key.chars().chain(value.chars()));
            }
            inside.extend_from_slice(self.row(Some(id)));
            next += 1;
        }
        let mut sample = if text.is_empty() { attrs } else { text };
        sample.truncate(MAX_SAMPLE);
        sample
    }
}

fn feed_len(hash: &mut Sha256, len: usize) {
    hash.update((len as u64).to_be_bytes());
}

fn feed(hash: &mut Sha256, text: &str) {
    feed_len(hash, text.len());
    hash.update(text.as_bytes());
}

fn feed_keys(hash: &mut Sha256, keys: &Keys) {
    feed_len(hash, keys.len());
    for (key, value) in keys {
        feed(hash, key);
        feed(hash, value);
    }
}

fn feed_items(hash: &mut Sha256, items: &[SemanticListItem]) {
    feed_len(hash, items.len());
    for item in items {
        feed(hash, &item.value);
    }
}

/// What a document holds, without its ids and without facts about the file, such as when it
/// was written.
pub(super) fn content_digest(doc: &SemanticDoc) -> Hash {
    let tree = Tree::new(doc);
    let signatures = tree.signatures();
    let mut hash = Sha256::new();
    feed_len(&mut hash, doc.nodes.len());
    for id in tree.row(None) {
        hash.update(signatures[id]);
    }
    for (id, items) in &doc.lists {
        if !doc.nodes.contains_key(id) && !items.is_empty() {
            feed_items(&mut hash, items);
        }
    }
    hash.finalize().into()
}

fn runs_of(doc: &SemanticDoc, id: EntityId) -> Vec<RichTextRun> {
    if !doc.nodes.contains_key(&id) {
        return Vec::new();
    }
    doc.texts
        .get(&id)
        .map(|runs| coalesce_runs(runs))
        .unwrap_or_default()
}

fn letters_of(doc: &SemanticDoc, id: EntityId) -> Vec<char> {
    if !doc.nodes.contains_key(&id) {
        return Vec::new();
    }
    let runs = doc.texts.get(&id).into_iter().flatten();
    runs.flat_map(|run| run.text.chars()).collect()
}

fn items_of(doc: &SemanticDoc, id: EntityId) -> &[SemanticListItem] {
    doc.lists.get(&id).map(Vec::as_slice).unwrap_or(&[])
}

/// Whether a node holds the same in both versions, wherever it stands.
fn is_same(one: &SemanticDoc, other: &SemanticDoc, id: EntityId) -> bool {
    let (Some(a), Some(b)) = (one.nodes.get(&id), other.nodes.get(&id)) else {
        return false;
    };
    a.node_kind == b.node_kind
        && a.attrs == b.attrs
        && runs_of(one, id) == runs_of(other, id)
        && items_of(one, id) == items_of(other, id)
}

fn changed_keys<'a>(before: &'a Keys, after: &'a Keys) -> Vec<&'a String> {
    let added = after.keys().filter(|key| !before.contains_key(*key));
    before
        .keys()
        .chain(added)
        .filter(|key| before.get(*key) != after.get(*key))
        .collect()
}

/// How many letters are the same at the start and at the end.
fn common_ends<T: PartialEq>(a: &[T], b: &[T]) -> (usize, usize) {
    let start = a.iter().zip(b).take_while(|(a, b)| a == b).count();
    let (a, b) = (&a[start..], &b[start..]);
    let end = a.iter().rev().zip(b.iter().rev());
    (start, end.take_while(|(a, b)| a == b).count())
}

/// The places where both sides hold the same, in order (Myers' algorithm).
fn matches<T: PartialEq>(a: &[T], b: &[T]) -> Vec<(usize, usize)> {
    let (start, end) = common_ends(a, b);
    let middle = between(&a[start..a.len() - end], &b[start..b.len() - end]);
    let mut out: Vec<(usize, usize)> = (0..start).map(|at| (at, at)).collect();
    out.extend(middle.into_iter().map(|(x, y)| (start + x, start + y)));
    out.extend((1..=end).rev().map(|at| (a.len() - at, b.len() - at)));
    out
}

fn between<T: PartialEq>(a: &[T], b: &[T]) -> Vec<(usize, usize)> {
    if a.is_empty() || b.is_empty() {
        return Vec::new();
    }
    let max = (a.len() + b.len()).min(MAX_EDITS);
    // How far each diagonal came. The diagonal `x - y` is at `x - y + max + 1`.
    let mut furthest = vec![0_usize; 2 * max + 3];
    let mut steps: Vec<Vec<usize>> = Vec::new();
    for edits in 0..=max {
        let first = max + 1 - edits;
        steps.push(furthest[first..=first + 2 * edits].to_vec());
        for step in (0..=2 * edits).step_by(2) {
            let at = first + step;
            let goes_down = step == 0 || (step != 2 * edits && furthest[at - 1] < furthest[at + 1]);
            let mut x = if goes_down {
                furthest[at + 1]
            } else {
                furthest[at - 1] + 1
            };
            let mut y = x + edits - step;
            while x < a.len() && y < b.len() && a[x] == b[y] {
                x += 1;
                y += 1;
            }
            furthest[at] = x;
            if x >= a.len() && y >= b.len() {
                return way_back(&steps, a.len(), b.len());
            }
        }
    }
    Vec::new()
}

/// The matches on the way that [`between`] found. `steps[n]` is how far each diagonal from
/// `-n` to `n` came before the edit `n`.
fn way_back(steps: &[Vec<usize>], mut x: usize, mut y: usize) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    for (edits, before) in steps.iter().enumerate().skip(1).rev() {
        let step = x + edits - y;
        let goes_down = step == 0 || (step != 2 * edits && before[step - 1] < before[step + 1]);
        let (from_x, from_y) = if goes_down {
            let from = before[step + 1];
            (from, from + edits - step - 1)
        } else {
            let from = before[step - 1];
            (from, from + edits + 1 - step)
        };
        while x > from_x && y > from_y {
            x -= 1;
            y -= 1;
            out.push((x, y));
        }
        (x, y) = (from_x, from_y);
    }
    while x > 0 && y > 0 {
        x -= 1;
        y -= 1;
        out.push((x, y));
    }
    out.reverse();
    out
}

/// Which places belong to the longest rising sequence.
fn rising(places: &[usize]) -> Vec<bool> {
    // For each length, where the sequence with the smallest end stops.
    let mut ends: Vec<usize> = Vec::new();
    let mut before: Vec<Option<usize>> = Vec::new();
    for (at, place) in places.iter().enumerate() {
        let length = ends.partition_point(|end| places[*end] < *place);
        before.push(length.checked_sub(1).map(|last| ends[last]));
        if length == ends.len() {
            ends.push(at);
        } else {
            ends[length] = at;
        }
    }
    let mut out = vec![false; places.len()];
    let mut next = ends.last().copied();
    while let Some(at) = next {
        out[at] = true;
        next = before[at];
    }
    out
}

/// The stretches between those pairs that stand in the same order on both sides. `pairs` is in
/// the order of the second side, and `end` is behind the last place of both.
fn gaps(pairs: &[(usize, usize)], end: (usize, usize)) -> Vec<(Range<usize>, Range<usize>)> {
    let still = rising(&pairs.iter().map(|(old, _)| *old).collect::<Vec<_>>());
    let still = pairs.iter().zip(still).filter(|(_, still)| *still);
    let mut out = Vec::new();
    let (mut old_from, mut new_from) = (0, 0);
    for (old, new) in still.map(|(pair, _)| *pair).chain([end]) {
        out.push((old_from..old, new_from..new));
        (old_from, new_from) = (old + 1, new + 1);
    }
    out
}

/// Pairs of neighbouring letters, sorted.
fn grams(text: &[char]) -> Vec<(char, char)> {
    let mut last = '\0';
    let mut out = Vec::with_capacity(text.len() + 1);
    for letter in text.iter().copied().chain(['\0']) {
        out.push((last, letter));
        last = letter;
    }
    out.sort_unstable();
    out
}

/// How much two texts have in common, out of 1,000.
fn likeness(a: &[(char, char)], b: &[(char, char)]) -> usize {
    let (mut x, mut y, mut common) = (0, 0, 0);
    while x < a.len() && y < b.len() {
        match a[x].cmp(&b[y]) {
            std::cmp::Ordering::Less => x += 1,
            std::cmp::Ordering::Greater => y += 1,
            std::cmp::Ordering::Equal => {
                common += 1;
                x += 1;
                y += 1;
            }
        }
    }
    2_000 * common / (a.len() + b.len()).max(1)
}

/// Finds which node of the base each outside node is: by stored id, then by content, then by
/// how alike they are.
struct Names<'a> {
    base: &'a Tree<'a>,
    outside: &'a Tree<'a>,
    base_signatures: BTreeMap<EntityId, Hash>,
    outside_signatures: BTreeMap<EntityId, Hash>,
    /// Nodes of the base that people changed since.
    changed: BTreeSet<EntityId>,
    /// From outside nodes to those of the base.
    pairs: BTreeMap<EntityId, EntityId>,
    taken: BTreeSet<EntityId>,
    /// Pairs whose children weren't compared yet.
    open: Vec<(Option<EntityId>, Option<EntityId>)>,
    unsure: bool,
}

impl<'a> Names<'a> {
    fn new(base: &'a Tree<'a>, outside: &'a Tree<'a>, live: &SemanticDoc) -> Self {
        let ids = base.doc.nodes.keys().copied();
        let changed = ids.filter(|id| live.nodes.contains_key(id) && !is_same(base.doc, live, *id));
        Self {
            base,
            outside,
            base_signatures: base.signatures(),
            outside_signatures: outside.signatures(),
            changed: changed.collect(),
            pairs: BTreeMap::new(),
            taken: BTreeSet::new(),
            open: vec![(None, None)],
            unsure: false,
        }
    }

    fn pair(&mut self, base: EntityId, outside: EntityId) {
        self.pairs.insert(outside, base);
        self.taken.insert(base);
        self.open.push((Some(base), Some(outside)));
    }

    fn is_same_kind(&self, base: EntityId, outside: EntityId) -> bool {
        self.base.doc.nodes.get(&base).map(|node| &node.node_kind)
            == self
                .outside
                .doc
                .nodes
                .get(&outside)
                .map(|node| &node.node_kind)
    }

    fn find(&mut self) {
        let outside = self.outside;
        for id in &outside.order {
            if self.base.doc.nodes.contains_key(id) && self.is_same_kind(*id, *id) {
                self.pair(*id, *id);
            }
        }
        loop {
            while let Some((base, outside)) = self.open.pop() {
                self.pair_rows(base, outside);
            }
            if !self.pair_moved() {
                return;
            }
        }
    }

    fn free_base(&self, row: &[EntityId]) -> Vec<EntityId> {
        let ids = row.iter().copied();
        ids.filter(|id| !self.taken.contains(id)).collect()
    }

    fn free_outside(&self, row: &[EntityId]) -> Vec<EntityId> {
        let ids = row.iter().copied();
        ids.filter(|id| !self.pairs.contains_key(id)).collect()
    }

    /// Match the children of two nodes that are the same.
    fn pair_rows(&mut self, base_parent: Option<EntityId>, outside_parent: Option<EntityId>) {
        let (base, outside) = (self.base, self.outside);
        let (base_row, outside_row) = (base.row(base_parent), outside.row(outside_parent));
        let (olds, news) = (self.free_base(base_row), self.free_outside(outside_row));
        let old_hashes: Vec<Hash> = olds.iter().map(|id| self.base_signatures[id]).collect();
        let new_hashes: Vec<Hash> = news.iter().map(|id| self.outside_signatures[id]).collect();
        for (old, new) in matches(&old_hashes, &new_hashes) {
            self.pair(olds[old], news[new]);
        }
        // The same content somewhere else in the row was moved.
        let mut left: BTreeMap<Hash, Vec<EntityId>> = BTreeMap::new();
        for id in self.free_base(base_row).into_iter().rev() {
            let hash = self.base_signatures[&id];
            left.entry(hash).or_default().push(id);
        }
        for id in self.free_outside(outside_row) {
            let hash = self.outside_signatures[&id];
            if let Some(old) = left.get_mut(&hash).and_then(Vec::pop) {
                self.pair(old, id);
            }
        }
        // What is left was changed. It stands between the same neighbours.
        let places: BTreeMap<EntityId, usize> = places_of(base_row);
        let known: Vec<(usize, usize)> = outside_row
            .iter()
            .enumerate()
            .filter_map(|(at, id)| Some((*places.get(self.pairs.get(id)?)?, at)))
            .collect();
        for (olds, news) in gaps(&known, (base_row.len(), outside_row.len())) {
            self.pair_alike(&base_row[olds], &outside_row[news]);
        }
    }

    fn pair_alike(&mut self, base_row: &[EntityId], outside_row: &[EntityId]) {
        let (olds, news) = (self.free_base(base_row), self.free_outside(outside_row));
        let cells = olds.len().saturating_mul(news.len());
        if cells == 0 || cells > MAX_GUESSES {
            return;
        }
        let old_samples: Vec<_> = olds.iter().map(|id| self.base.sample(*id)).collect();
        let new_samples: Vec<_> = news.iter().map(|id| self.outside.sample(*id)).collect();
        let old_grams: Vec<_> = old_samples.iter().map(|text| grams(text)).collect();
        let new_grams: Vec<_> = new_samples.iter().map(|text| grams(text)).collect();
        let mut found: Vec<(usize, usize, usize)> = Vec::new();
        for (old, old_grams) in old_grams.iter().enumerate() {
            for (new, new_grams) in new_grams.iter().enumerate() {
                let score = likeness(old_grams, new_grams);
                if score >= ALIKE && self.is_same_kind(olds[old], news[new]) {
                    found.push((score, old, new));
                }
            }
        }
        found.sort_by_key(|(score, old, new)| (Reverse(*score), old.abs_diff(*new), *old, *new));
        for (score, old, new) in &found {
            if self.taken.contains(&olds[*old]) || self.pairs.contains_key(&news[*new]) {
                continue;
            }
            // Another one is about as likely. That matters only for a block people changed.
            let has_rival = found.iter().any(|(other, rival, same)| {
                same == new
                    && rival != old
                    && other + CLOSE >= *score
                    && !self.taken.contains(&olds[*rival])
            });
            self.unsure |= has_rival && self.changed.contains(&olds[*old]);
            self.pair(olds[*old], news[*new]);
        }
        // Where as many came as went, each took the place of one, such as the cells of a row.
        // Two longer texts without anything in common are not the same block.
        let old_left: Vec<usize> = (0..olds.len())
            .filter(|at| !self.taken.contains(&olds[*at]))
            .collect();
        let new_left: Vec<usize> = (0..news.len())
            .filter(|at| !self.pairs.contains_key(&news[*at]))
            .collect();
        if old_left.len() != new_left.len() {
            return;
        }
        for (old, new) in old_left.into_iter().zip(new_left) {
            let is_long = old_samples[old].len().min(new_samples[new].len()) >= LONG_TEXT;
            let is_other = is_long && likeness(&old_grams[old], &new_grams[new]) < UNLIKE;
            if !is_other && self.is_same_kind(olds[old], news[new]) {
                self.pair(olds[old], news[new]);
            }
        }
    }

    /// Match content that went to another parent. It is left exactly once on both sides.
    fn pair_moved(&mut self) -> bool {
        let olds = only_once(&self.free_base(&self.base.order), &self.base_signatures);
        let news = only_once(
            &self.free_outside(&self.outside.order),
            &self.outside_signatures,
        );
        let mut has_found = false;
        for (hash, old) in olds {
            if let Some(new) = news.get(&hash) {
                self.pair(old, *new);
                has_found = true;
            }
        }
        has_found
    }

    /// The outside version with the ids of the base, and new ids for what is new.
    fn named(&self, new_id: NewId<'_>) -> SemanticDoc {
        let (base, outside) = (self.base.doc, self.outside);
        let mut ids = self.pairs.clone();
        for id in self.free_outside(&outside.order) {
            ids.insert(id, new_id());
        }
        let mut doc = SemanticDoc {
            metadata: outside.doc.metadata.clone(),
            ..SemanticDoc::default()
        };
        for (parent, row) in &outside.rows {
            for (order, id) in row.iter().enumerate() {
                let node = &outside.doc.nodes[id];
                let name = ids[id];
                doc.nodes.insert(
                    name,
                    SemanticNode {
                        id: name,
                        parent: parent.map(|parent| ids[&parent]),
                        order: order as u32,
                        node_kind: node.node_kind.clone(),
                        attrs: node.attrs.clone(),
                    },
                );
                let runs = runs_of(outside.doc, *id);
                if !runs.is_empty() {
                    doc.texts.insert(name, runs);
                }
            }
        }
        for (id, items) in &outside.doc.lists {
            let name = ids.get(id).copied().unwrap_or(*id);
            let items = named_items(items_of(base, name), items, new_id);
            doc.lists.insert(name, items);
        }
        doc
    }
}

fn places_of(row: &[EntityId]) -> BTreeMap<EntityId, usize> {
    row.iter().enumerate().map(|(at, id)| (*id, at)).collect()
}

fn only_once(ids: &[EntityId], signatures: &BTreeMap<EntityId, Hash>) -> BTreeMap<Hash, EntityId> {
    let mut seen: BTreeMap<Hash, Option<EntityId>> = BTreeMap::new();
    for id in ids {
        seen.entry(signatures[id])
            .and_modify(|only| *only = None)
            .or_insert(Some(*id));
    }
    let seen = seen.into_iter();
    seen.filter_map(|(hash, id)| Some((hash, id?))).collect()
}

/// The items of an outside list with the ids of the base: by stored id, then by value, then by
/// place.
fn named_items(
    base: &[SemanticListItem],
    outside: &[SemanticListItem],
    new_id: NewId<'_>,
) -> Vec<SemanticListItem> {
    let ids: Vec<EntityId> = base.iter().map(|item| item.item_id).collect();
    let places = places_of(&ids);
    let mut taken = vec![false; base.len()];
    // For each outside item, its place in the base.
    let mut names: Vec<Option<usize>> = Vec::new();
    for item in outside {
        let place = places.get(&item.item_id).copied();
        let place = place.filter(|place| !taken[*place]);
        if let Some(place) = place {
            taken[place] = true;
        }
        names.push(place);
    }
    let olds: Vec<usize> = (0..base.len()).filter(|at| !taken[*at]).collect();
    let news: Vec<usize> = (0..outside.len())
        .filter(|at| names[*at].is_none())
        .collect();
    let old_values: Vec<&str> = olds.iter().map(|at| &*base[*at].value).collect();
    let new_values: Vec<&str> = news.iter().map(|at| &*outside[*at].value).collect();
    for (old, new) in matches(&old_values, &new_values) {
        taken[olds[old]] = true;
        names[news[new]] = Some(olds[old]);
    }
    let pairs: Vec<(usize, usize)> = names
        .iter()
        .enumerate()
        .filter_map(|(new, old)| Some(((*old)?, new)))
        .collect();
    for (olds, news) in gaps(&pairs, (base.len(), outside.len())) {
        let olds: Vec<usize> = olds.filter(|at| !taken[*at]).collect();
        let news: Vec<usize> = news.filter(|at| names[*at].is_none()).collect();
        if olds.len() == news.len() {
            for (old, new) in olds.into_iter().zip(news) {
                names[new] = Some(old);
            }
        }
    }
    let mut out = Vec::new();
    for (item, name) in outside.iter().zip(names) {
        out.push(SemanticListItem {
            item_id: match name {
                Some(place) => ids[place],
                None => new_id(),
            },
            value: item.value.clone(),
        });
    }
    out
}

/// How much two versions with the same ids differ. What is missing counts more than what is
/// new, because a wrong guess must rather add something twice than lose it.
fn distance(before: &SemanticDoc, after: &SemanticDoc) -> usize {
    let cost = |old: usize, new: usize, same: usize| MISSING * (old - same) + new - same;
    let added = after
        .nodes
        .keys()
        .filter(|id| !before.nodes.contains_key(id));
    let mut out = 0;
    for id in before.nodes.keys().chain(added) {
        let (old, new) = (letters_of(before, *id), letters_of(after, *id));
        out += cost(old.len(), new.len(), matches(&old, &new).len());
        out += match (before.nodes.get(id), after.nodes.get(id)) {
            (Some(old), Some(new)) => {
                let is_moved = usize::from(old.parent != new.parent);
                let is_edited = usize::from(runs_of(before, *id) != runs_of(after, *id));
                changed_keys(&old.attrs, &new.attrs).len() + is_moved + is_edited
            }
            (Some(_), None) => MISSING,
            _ => 1,
        };
    }
    let lists = before.lists.keys().chain(after.lists.keys());
    for id in lists.collect::<BTreeSet<_>>() {
        // A list without a node may be missing in a file.
        if after.lists.contains_key(id) || after.nodes.contains_key(id) {
            let (old, new) = (items_of(before, *id), items_of(after, *id));
            out += cost(old.len(), new.len(), matches(old, new).len());
        }
    }
    out
}

/// Whether more than half of the blocks or of the text would go.
fn removes_most(before: &SemanticDoc, after: &SemanticDoc) -> bool {
    let (mut blocks, mut text, mut text_gone) = (0, 0, 0);
    for (id, node) in &before.nodes {
        let old = letters_of(before, *id);
        let kept = matches(&old, &letters_of(after, *id)).len();
        text += old.len();
        text_gone += old.len() - kept;
        let kept: BTreeSet<EntityId> = items_of(after, *id).iter().map(|i| i.item_id).collect();
        for item in items_of(before, *id) {
            let length = item.value.chars().count();
            text += length;
            text_gone += if kept.contains(&item.item_id) {
                0
            } else {
                length
            };
        }
        let is_empty = match after.nodes.get(id) {
            Some(new) => old.is_empty() && !node.attrs.is_empty() && new.attrs.is_empty(),
            None => true,
        };
        blocks += usize::from(is_empty);
    }
    2 * blocks > before.nodes.len() || 2 * text_gone > text
}

/// Whether some text is too long to work out its changes.
fn is_too_long(before: &SemanticDoc, after: &SemanticDoc) -> bool {
    after.nodes.keys().any(|id| {
        if runs_of(before, *id) == runs_of(after, *id) {
            return false;
        }
        let (old, new) = (letters_of(before, *id), letters_of(after, *id));
        let (start, end) = common_ends(&old, &new);
        (old.len() - start - end).saturating_mul(new.len() - start - end) > MAX_TEXT_CELLS
    })
}

/// Brings what changed from `before` to `after` into `live`. Returns how often people had
/// changed the same key.
fn merge_keys(before: &Keys, after: &Keys, live: &mut Keys) -> usize {
    let mut kept = 0;
    for key in changed_keys(before, after) {
        let new = after.get(key);
        if live.get(key) == before.get(key) {
            match new {
                Some(value) => live.insert(key.clone(), value.clone()),
                None => live.remove(key),
            };
        } else if live.get(key) != new {
            kept += 1;
        }
    }
    kept
}

/// One version of a text, letter by letter.
struct Letters<'a> {
    runs: &'a [RichTextRun],
    chars: Vec<char>,
    /// The run of each letter.
    run: Vec<usize>,
    /// Where each letter of the base is in this version.
    kept: Vec<Option<usize>>,
    /// What this version has new before each letter of the base, and at the end.
    added: Vec<Range<usize>>,
}

impl<'a> Letters<'a> {
    fn new(runs: &'a [RichTextRun], base: &[char]) -> Self {
        let mut chars = Vec::new();
        let mut run = Vec::new();
        for (at, part) in runs.iter().enumerate() {
            chars.extend(part.text.chars());
            run.resize(chars.len(), at);
        }
        let mut kept = vec![None; base.len()];
        let mut added = vec![Range::default(); base.len() + 1];
        let (mut base_from, mut from) = (0, 0);
        let end = (base.len(), chars.len());
        for (base_at, at) in matches(base, &chars).into_iter().chain([end]) {
            added[base_from] = from..at;
            if let Some(kept) = kept.get_mut(base_at) {
                *kept = Some(at);
            }
            (base_from, from) = (base_at + 1, at + 1);
        }
        Self {
            runs,
            chars,
            run,
            kept,
            added,
        }
    }

    fn marks(&self, at: usize) -> &'a Keys {
        &self.runs[self.run[at]].marks
    }

    fn is_replaced(&self) -> bool {
        !self.chars.is_empty() && self.kept.iter().all(Option::is_none)
    }

    fn copy(&self, range: Range<usize>, out: &mut Vec<RichTextRun>) {
        for at in range {
            write(out, self.chars[at], self.marks(at));
        }
    }
}

fn write(out: &mut Vec<RichTextRun>, letter: char, marks: &Keys) {
    match out.last_mut() {
        Some(last) if last.marks == *marks => last.text.push(letter),
        _ => out.push(RichTextRun {
            text: String::from(letter),
            marks: marks.clone(),
        }),
    }
}

/// Both sides' new text stays, and a letter goes when either side removed it. `None` when
/// both wrote something else altogether.
fn merge_text(
    base: &[RichTextRun],
    outside: &[RichTextRun],
    live: &[RichTextRun],
) -> Option<Vec<RichTextRun>> {
    let base = Letters::new(base, &[]);
    let outside = Letters::new(outside, &base.chars);
    let live = Letters::new(live, &base.chars);
    if outside.is_replaced() && live.is_replaced() {
        return None;
    }
    let mut out = Vec::new();
    for (at, (new, now)) in outside.added.iter().zip(&live.added).enumerate() {
        live.copy(now.clone(), &mut out);
        if outside.chars[new.clone()] != live.chars[now.clone()] {
            outside.copy(new.clone(), &mut out);
        }
        let stays = outside.kept.get(at).copied().flatten();
        let stays = stays.zip(live.kept.get(at).copied().flatten());
        if let Some((new, now)) = stays {
            let mut marks = live.marks(now).clone();
            merge_keys(base.marks(at), outside.marks(new), &mut marks);
            write(&mut out, base.chars[at], &marks);
        }
    }
    Some(out)
}

/// The common ids that don't stand in the same order in both rows.
fn moved(from: &[EntityId], to: &[EntityId]) -> BTreeSet<EntityId> {
    let places = places_of(from);
    let common: Vec<(EntityId, usize)> = to
        .iter()
        .filter_map(|id| Some((*id, *places.get(id)?)))
        .collect();
    let still = rising(&common.iter().map(|(_, at)| *at).collect::<Vec<_>>());
    let common = common.into_iter().zip(still);
    common
        .filter(|(_, still)| !still)
        .map(|((id, _), _)| id)
        .collect()
}

/// The live order, with what the other program moved or added put after the same neighbour.
fn merge_order(
    before: &[EntityId],
    after: &[EntityId],
    live: &[EntityId],
    is_here: &dyn Fn(EntityId) -> bool,
) -> Vec<EntityId> {
    let by_outside = moved(before, after);
    let by_people = moved(before, live);
    let stays = |id: &EntityId| !by_outside.contains(id) || by_people.contains(id);
    let staying: Vec<EntityId> = live
        .iter()
        .copied()
        .filter(|id| is_here(*id) && stays(id))
        .collect();
    let anchors: BTreeSet<EntityId> = staying.iter().copied().collect();
    let mut follow: BTreeMap<Option<EntityId>, Vec<EntityId>> = BTreeMap::new();
    let mut anchor = None;
    for id in after {
        if anchors.contains(id) {
            anchor = Some(*id);
        } else if is_here(*id) {
            follow.entry(anchor).or_default().push(*id);
        }
    }
    let mut out = follow.remove(&None).unwrap_or_default();
    for id in staying {
        out.push(id);
        out.extend(follow.remove(&Some(id)).unwrap_or_default());
    }
    out
}

fn merge_items(
    before: &[SemanticListItem],
    after: &[SemanticListItem],
    live: &[SemanticListItem],
) -> (Vec<SemanticListItem>, usize) {
    fn values(items: &[SemanticListItem]) -> BTreeMap<EntityId, &String> {
        let items = items.iter();
        items.map(|item| (item.item_id, &item.value)).collect()
    }
    fn ids(items: &[SemanticListItem]) -> Vec<EntityId> {
        items.iter().map(|item| item.item_id).collect()
    }
    let (old, new, now) = (values(before), values(after), values(live));
    let mut kept = 0;
    let mut out: BTreeMap<EntityId, &String> = BTreeMap::new();
    for (id, value) in &now {
        let by_outside = old.get(id) != new.get(id) && new.get(id) != Some(value);
        let by_people = old.get(id) != Some(value);
        if by_outside && by_people && old.contains_key(id) {
            kept += 1;
        }
        match new.get(id) {
            Some(new) if by_outside && !by_people => out.insert(*id, new),
            None if by_outside && !by_people => None,
            _ => out.insert(*id, value),
        };
    }
    for (id, value) in &new {
        match old.get(id) {
            // People removed it.
            Some(old) => kept += usize::from(!now.contains_key(id) && old != value),
            None => {
                out.entry(*id).or_insert(value);
            }
        }
    }
    let here = |id: EntityId| out.contains_key(&id);
    let order = merge_order(&ids(before), &ids(after), &ids(live), &here);
    let items = order.into_iter().map(|item_id| SemanticListItem {
        item_id,
        value: out[&item_id].clone(),
    });
    (items.collect(), kept)
}

/// The live document with what changed from `base` to `named`, and how many places people had
/// changed too. `None` when it would no longer be a tree.
fn three_way(base: &Tree<'_>, named: &Tree<'_>, live: &Tree<'_>) -> Option<(SemanticDoc, usize)> {
    let mut merged = live.doc.clone();
    merged.texts.retain(|id, _| merged.nodes.contains_key(id));
    let mut kept = merge_keys(
        &base.doc.metadata,
        &named.doc.metadata,
        &mut merged.metadata,
    );
    // New blocks, those that hold others first.
    for id in &named.order {
        if base.doc.nodes.contains_key(id) {
            continue;
        }
        let node = &named.doc.nodes[id];
        if node
            .parent
            .is_some_and(|parent| !merged.nodes.contains_key(&parent))
        {
            kept += 1;
            continue;
        }
        merged.nodes.insert(*id, node.clone());
        if let Some(runs) = named.doc.texts.get(id) {
            merged.texts.insert(*id, runs.clone());
        }
        if let Some(items) = named.doc.lists.get(id) {
            merged.lists.insert(*id, items.clone());
        }
    }
    // Blocks that were there before.
    for (id, after) in &named.doc.nodes {
        let Some(before) = base.doc.nodes.get(id) else {
            continue;
        };
        let has_parent = after
            .parent
            .is_none_or(|parent| merged.nodes.contains_key(&parent));
        let Some(node) = merged.nodes.get_mut(id) else {
            // People deleted it.
            kept += usize::from(!is_same(base.doc, named.doc, *id));
            continue;
        };
        kept += merge_keys(&before.attrs, &after.attrs, &mut node.attrs);
        if before.parent != after.parent && node.parent != after.parent {
            if has_parent && node.parent == before.parent {
                node.parent = after.parent;
            } else {
                kept += 1;
            }
        }
        let (old, new) = (runs_of(base.doc, *id), runs_of(named.doc, *id));
        let now = runs_of(live.doc, *id);
        if old != new && new != now {
            let text = if old == now {
                Some(new)
            } else {
                merge_text(&old, &new, &now)
            };
            match text {
                Some(runs) => {
                    merged.texts.insert(*id, runs);
                }
                None => kept += 1,
            }
        }
    }
    let lists = base.doc.lists.keys().chain(named.doc.lists.keys());
    for id in lists.collect::<BTreeSet<_>>() {
        let was_node = base.doc.nodes.contains_key(id) || named.doc.nodes.contains_key(id);
        let is_compared = if was_node {
            // New lists are there already, and those of deleted blocks don't matter.
            base.doc.nodes.contains_key(id)
                && named.doc.nodes.contains_key(id)
                && live.doc.nodes.contains_key(id)
        } else {
            // A file may leave out a list that belongs to nothing.
            named.doc.lists.contains_key(id)
        };
        let (old, new) = (items_of(base.doc, *id), items_of(named.doc, *id));
        if is_compared && old != new {
            let (items, conflicts) = merge_items(old, new, items_of(live.doc, *id));
            kept += conflicts;
            merged.lists.insert(*id, items);
        }
    }
    // What the other program removed goes, unless people changed it or put something in it.
    let order = Tree::new(&merged).order;
    if order.len() != merged.nodes.len() {
        return None;
    }
    let mut inside: BTreeMap<EntityId, usize> = BTreeMap::new();
    for parent in merged.nodes.values().filter_map(|node| node.parent) {
        *inside.entry(parent).or_default() += 1;
    }
    for id in order.iter().rev() {
        let Some(before) = base.doc.nodes.get(id) else {
            continue;
        };
        if named.doc.nodes.contains_key(id) {
            continue;
        }
        let parent = merged.nodes[id].parent;
        let is_empty = inside.get(id).is_none_or(|count| *count == 0);
        if !is_empty || parent != before.parent || !is_same(base.doc, live.doc, *id) {
            kept += 1;
            continue;
        }
        merged.nodes.remove(id);
        merged.texts.remove(id);
        if let Some(count) = parent.and_then(|parent| inside.get_mut(&parent)) {
            *count -= 1;
        }
    }
    let parents: BTreeSet<Option<EntityId>> =
        merged.nodes.values().map(|node| node.parent).collect();
    for parent in parents {
        let is_here = |id: EntityId| {
            let node = merged.nodes.get(&id);
            node.is_some_and(|node| node.parent == parent)
        };
        let row = merge_order(
            base.row(parent),
            named.row(parent),
            live.row(parent),
            &is_here,
        );
        for (order, id) in row.into_iter().enumerate() {
            if let Some(node) = merged.nodes.get_mut(&id) {
                node.order = order as u32;
            }
        }
    }
    Some((merged, kept))
}

/// The change from `live` to `merged`. Blocks are created first, then moved, then deleted, so
/// that nothing is deleted together with the block it is moved out of.
fn intent(live: &SemanticDoc, merged: &SemanticDoc) -> Option<Intent> {
    let changes = match derive_typed_intent_from_semantic_diff(live, merged)? {
        Intent::Compound(changes) => changes,
        change => vec![change],
    };
    let target = Tree::new(merged);
    let mut rows = Tree::new(live).rows;
    let mut home: BTreeMap<EntityId, Option<EntityId>> = BTreeMap::new();
    home.extend(live.nodes.iter().map(|(id, node)| (*id, node.parent)));
    let (mut ops, mut deleted, mut others) = (Vec::new(), Vec::new(), Vec::new());
    for change in changes {
        match change {
            Intent::CreateNode {
                id,
                parent,
                node_kind,
                attrs,
                ..
            } => {
                let row = rows.entry(parent).or_default();
                let siblings = target.row(parent);
                let at = siblings.iter().position(|other| *other == id);
                let mut earlier = siblings[..at.unwrap_or(0)].iter().rev();
                let index = earlier.find_map(|id| place_after(row, *id)).unwrap_or(0);
                row.insert(index, id);
                home.insert(id, parent);
                ops.push(Intent::CreateNode {
                    id,
                    parent,
                    index: Some(index as u32),
                    node_kind,
                    attrs,
                });
            }
            // These are only right when nothing is created or deleted beside them. See below.
            Intent::MoveNode { .. } => {}
            Intent::DeleteNode { .. } => deleted.push(change),
            _ => others.push(change),
        }
    }
    for parent in [None]
        .into_iter()
        .chain(target.order.iter().copied().map(Some))
    {
        let wanted = target.row(parent);
        let places = places_of(rows.get(&parent).map(Vec::as_slice).unwrap_or(&[]));
        let here: Vec<(EntityId, usize)> = wanted
            .iter()
            .filter_map(|id| Some((*id, *places.get(id)?)))
            .collect();
        let still = rising(&here.iter().map(|(_, at)| *at).collect::<Vec<_>>());
        let here = here.into_iter().zip(still).filter(|(_, still)| *still);
        let staying: BTreeSet<EntityId> = here.map(|((id, _), _)| id).collect();
        let mut earlier = None;
        for id in wanted {
            if !staying.contains(id) {
                if let Some(row) = home.get(id).and_then(|home| rows.get_mut(home)) {
                    row.retain(|other| other != id);
                }
                let row = rows.entry(parent).or_default();
                let index = earlier.and_then(|id| place_after(row, id)).unwrap_or(0);
                row.insert(index, *id);
                home.insert(*id, parent);
                ops.push(Intent::MoveNode {
                    id: *id,
                    new_parent: parent,
                    index: Some(index as u32),
                });
            }
            earlier = Some(*id);
        }
    }
    ops.append(&mut deleted);
    ops.append(&mut others);
    match ops.len() {
        0 | 1 => ops.pop(),
        _ => Some(Intent::Compound(ops)),
    }
}

fn place_after(row: &[EntityId], id: EntityId) -> Option<usize> {
    row.iter()
        .position(|other| *other == id)
        .map(|place| place + 1)
}
