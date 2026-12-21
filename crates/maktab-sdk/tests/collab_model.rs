//! Randomised model test of `DocumentActor` on both engines (`S05-01`).
//!
//! Several writers make random edits, deletes, undos, redos and metadata changes while their
//! changes reach each other late and out of order. They checkpoint, close and reopen at random.
//!
//! - After **every step** a copy of the stepped writer's store must open with the content the
//!   writer sees live.
//! - Once everything is delivered all writers, and a late joiner, must hold the same content,
//!   with nothing waiting and nothing dropped.
//!
//! The `forged` variants add a writer that broadcasts hostile frames. No honest text may be
//! lost and every store must still open at every step.
//!
//! The forger is bound to its own client IDs and sends everybody the same frames, as the S05-02
//! room admission guarantees. An engine alone cannot tell apart two writers sharing one client
//! ID, a writer showing different history to different peers, or an early delete of text that
//! does not exist yet but that a change claims to have seen; S05-02 refuses all three.
//!
//! Every failure names its seed. Replay one seed with `MODEL_SEEDS=17`, or soak a range with
//! `MODEL_SEEDS=1000..5000`. `MODEL_STEPS` overrides the steps per seed and `MODEL_LOG` the
//! number of actions shown.

use loro::{ExportMode, LoroDoc};
use maktab_collab::engine::{EngineCapabilities, EngineConfig};
use maktab_collab::identity::PeerRegistry;
use maktab_collab::semantic::SemanticDoc;
use maktab_protocol::collab::{
    ActionSource, Codec, CollabError, Cut, Digest, EntityId, Intent, LocalOrigin, PeerId,
    COLLAB_SCHEMA_VERSION,
};
use maktab_protocol::{ActorId, DocumentId, DocumentRole};
use maktab_sdk::collab::{DocumentActor, InMemoryJournalStore, JournalStore};
use std::collections::{BTreeMap, BTreeSet};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::rc::Rc;
use uuid::Uuid;

/// Seeds every CI run replays, per engine and variant.
const CI_SEEDS: std::ops::Range<u64> = 1..13;
const STEPS: usize = 120;
/// Every sixth seed is a long session, which also fills the buffer for waiting changes.
const LONG_STEPS: usize = 300;

type Actor = DocumentActor<InMemoryJournalStore>;
type Frame = Rc<Sent>;

/// One broadcast change.
struct Sent {
    raw: Vec<u8>,
    label: String,
    forged: bool,
}

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11
    }
    fn below(&mut self, n: usize) -> usize {
        if n == 0 {
            0
        } else {
            (self.next() % n as u64) as usize
        }
    }
    fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }
    fn pick<T: Copy>(&mut self, items: &[T]) -> Option<T> {
        (!items.is_empty()).then(|| items[self.below(items.len())])
    }
}

struct Writer {
    peer: PeerId,
    actor: Option<Actor>,
    registry: PeerRegistry,
    inbox: Vec<Frame>,
    /// Changes refused in a row because the waiting buffer was full.
    refused: usize,
}

struct Model {
    codec: Codec,
    doc_id: DocumentId,
    rng: Rng,
    writers: Vec<Writer>,
    next_id: u128,
    sent: usize,
    /// Unique characters honest writers typed (forged variant only).
    typed: BTreeSet<char>,
    forger: Option<Forger>,
    /// Writers that were told to fetch what they miss.
    resynced: BTreeSet<usize>,
    log: Vec<String>,
}

fn entity(n: u128) -> EntityId {
    EntityId(Uuid::from_u128(n))
}

fn config(codec: Codec, doc_id: DocumentId, peer: PeerId) -> (EngineConfig, EngineCapabilities) {
    (
        EngineConfig {
            doc_id,
            codec,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            peer,
            manifest: Digest([0x42; 32]),
        },
        EngineCapabilities {
            loro_enabled: codec == Codec::LoroV1,
            yrs_enabled: codec == Codec::YrsV1,
        },
    )
}

fn open(
    codec: Codec,
    doc_id: DocumentId,
    peer: PeerId,
    registry: &mut PeerRegistry,
    store: InMemoryJournalStore,
) -> Result<Actor, CollabError> {
    let (cfg, caps) = config(codec, doc_id, peer);
    let counter = store.load_peer_state(doc_id).map_or(0, |p| p.counter);
    let lease = registry.claim_existing(doc_id, peer, counter, "model")?;
    DocumentActor::open(cfg, caps, lease, store)
}

fn pump(actor: &mut Actor) {
    let mut steps = 0;
    while actor.has_pending_replay() {
        actor.replay_step().expect("replay step");
        steps += 1;
        assert!(steps < 10_000, "replay work never finishes");
    }
}

/// Where two documents differ, for failure messages.
fn difference(a: &SemanticDoc, b: &SemanticDoc) -> String {
    let mut out = String::new();
    for id in a.nodes.keys().chain(b.nodes.keys()) {
        if a.nodes.get(id) != b.nodes.get(id) {
            out += &format!("node {:?} / {:?}\n", a.nodes.get(id), b.nodes.get(id));
        }
    }
    for id in a.texts.keys().chain(b.texts.keys()) {
        if a.texts.get(id) != b.texts.get(id) {
            out += &format!("text {:?} / {:?}\n", a.texts.get(id), b.texts.get(id));
        }
    }
    if a.lists != b.lists {
        out += &format!("lists {:?} / {:?}\n", a.lists, b.lists);
    }
    if a.metadata != b.metadata {
        out += &format!("metadata {:?} / {:?}\n", a.metadata, b.metadata);
    }
    out
}

impl Model {
    fn new(codec: Codec, seed: u64, forged: bool) -> Self {
        let mut rng = Rng::new(seed);
        let doc_id = DocumentId(Uuid::from_u128(0x30DE_0000 + u128::from(seed)));
        let count = 2 + rng.below(3);
        let mut peers = BTreeSet::new();
        while peers.len() < count {
            peers.insert(2 + rng.next() % 5_000);
        }
        let mut writers = Vec::new();
        for peer in peers {
            let mut registry = PeerRegistry::new();
            let peer = PeerId(peer);
            let store = InMemoryJournalStore::new();
            let actor = open(codec, doc_id, peer, &mut registry, store).expect("open empty");
            writers.push(Writer {
                peer,
                actor: Some(actor),
                registry,
                inbox: Vec::new(),
                refused: 0,
            });
        }
        Self {
            codec,
            doc_id,
            forger: forged.then(|| Forger::new(codec, seed)),
            rng,
            writers,
            next_id: 1,
            sent: 0,
            typed: BTreeSet::new(),
            resynced: BTreeSet::new(),
            log: Vec::new(),
        }
    }

    fn actor(&mut self, w: usize) -> &mut Actor {
        self.writers[w].actor.as_mut().expect("writer is open")
    }

    fn project(&mut self, w: usize) -> SemanticDoc {
        self.actor(w).project().expect("project")
    }

    fn origin(&mut self, w: usize, source: ActionSource) -> LocalOrigin {
        LocalOrigin {
            doc_id: self.doc_id,
            account_id: ActorId(Uuid::from_u128(0xA0 + w as u128)),
            peer: self.writers[w].peer,
            // A small range, so consecutive edits often share one undo group.
            action_group: Uuid::from_u128(1 + self.rng.below(6) as u128),
            source,
            role: DocumentRole::Editor,
        }
    }

    fn broadcast(&mut self, from: Option<usize>, raw: Vec<u8>, what: &str) {
        self.sent += 1;
        let frame = Rc::new(Sent {
            raw,
            label: format!("#{} {what}", self.sent),
            forged: from.is_none(),
        });
        self.log.push(format!("  sends {}", frame.label));
        for (i, writer) in self.writers.iter_mut().enumerate() {
            if Some(i) != from {
                writer.inbox.push(Rc::clone(&frame));
            }
        }
    }

    fn fresh_id(&mut self) -> EntityId {
        self.next_id += 1;
        entity(self.next_id)
    }

    fn word(&mut self) -> String {
        if self.forger.is_some() {
            // Every character is unique, so a lost one is noticed.
            return (0..1 + self.rng.below(4))
                .map(|_| {
                    let c = char::from_u32(0x4E00 + self.typed.len() as u32).expect("CJK");
                    self.typed.insert(c);
                    c
                })
                .collect();
        }
        ["a", "bc", "عَقْد", "١٢", "x🙂y", " "][self.rng.below(6)].to_owned()
    }

    /// One random intent that is valid for `doc`.
    fn intent(&mut self, doc: &SemanticDoc) -> Intent {
        // The honest writers of a forged run only add, so nothing they typed may disappear.
        let only_add = self.forger.is_some();
        let nodes: Vec<EntityId> = doc
            .nodes
            .keys()
            .copied()
            .filter(|id| !only_add || id.0.as_u128() < FORGED_IDS)
            .collect();
        let node = self.rng.pick(&nodes);
        let text_len = |id: EntityId| {
            doc.plain_text(id)
                .map_or(0, |text| text.chars().count() as u32)
        };
        let list_id = entity(0xF0 << 64 | self.rng.below(2) as u128);
        let list_len = doc.lists.get(&list_id).map_or(0, Vec::len);
        let key = format!("k{}", self.rng.below(3));
        let kind = self.rng.below(if only_add { 30 } else { 100 });
        match (kind, node) {
            (0..=9, _) | (_, None) => Intent::CreateNode {
                id: self.fresh_id(),
                parent: if self.rng.chance(40) { node } else { None },
                index: self.rng.chance(50).then(|| self.rng.below(4) as u32),
                node_kind: "paragraph".into(),
                attrs: BTreeMap::from([(key, "init".into())]),
            },
            (10..=27, Some(target)) => Intent::TextInsert {
                target,
                pos: self.rng.below(text_len(target) as usize + 1) as u32,
                text: self.word(),
            },
            (28..=39, _) => Intent::SetMetadata {
                key,
                value: (only_add || self.rng.chance(70)).then(|| format!("v{}", self.rng.below(9))),
            },
            (40..=55, Some(target)) if text_len(target) > 0 => {
                let pos = self.rng.below(text_len(target) as usize) as u32;
                let left = (text_len(target) - pos) as usize;
                Intent::TextDelete {
                    target,
                    pos,
                    len: 1 + self.rng.below(left) as u32,
                }
            }
            (56..=65, Some(target)) if text_len(target) > 0 => {
                let start = self.rng.below(text_len(target) as usize) as u32;
                let left = (text_len(target) - start) as usize;
                let end = start + 1 + self.rng.below(left) as u32;
                let key = ["bold", "lang"][self.rng.below(2)].to_owned();
                if self.rng.chance(30) {
                    Intent::TextUnmark {
                        target,
                        start,
                        end,
                        key,
                    }
                } else {
                    Intent::TextMark {
                        target,
                        start,
                        end,
                        key,
                        value: "true".into(),
                    }
                }
            }
            (66..=70, Some(id)) => Intent::DeleteNode { id },
            (71..=79, Some(id)) => Intent::MoveNode {
                id,
                new_parent: if self.rng.chance(60) {
                    self.rng.pick(&nodes)
                } else {
                    None
                },
                index: self.rng.chance(50).then(|| self.rng.below(4) as u32),
            },
            (80..=85, _) if list_len > 0 => Intent::ListMove {
                list_id,
                from: self.rng.below(list_len) as u32,
                to: self.rng.below(list_len) as u32,
            },
            (86..=88, _) if list_len > 0 => Intent::ListSet {
                list_id,
                index: self.rng.below(list_len) as u32,
                value: format!("s{}", self.rng.below(9)),
            },
            (89..=91, _) if list_len > 0 => Intent::ListDelete {
                list_id,
                index: self.rng.below(list_len) as u32,
            },
            (80..=94, _) => Intent::ListInsert {
                list_id,
                index: self.rng.below(list_len + 1) as u32,
                item_id: self.fresh_id(),
                value: format!("i{}", self.rng.below(9)),
            },
            (_, Some(id)) => Intent::SetAttr {
                id,
                key,
                value: self
                    .rng
                    .chance(70)
                    .then(|| format!("a{}", self.rng.below(9))),
            },
        }
    }

    fn edit(&mut self, w: usize) {
        let doc = self.project(w);
        let typed = self.typed.clone();
        let mut intent = self.intent(&doc);
        if self.rng.chance(10) {
            intent = Intent::Compound(vec![
                intent,
                Intent::SetMetadata {
                    key: "compound".into(),
                    value: Some(format!("c{}", self.rng.below(9))),
                },
            ]);
        }
        let source = if self.rng.chance(10) {
            ActionSource::Bot
        } else {
            ActionSource::UserEdit
        };
        let origin = self.origin(w, source);
        self.log.push(format!("{w} edit {intent:?}"));
        // Only a move can be invalid: the model does not avoid moving a node under itself.
        let may_refuse = matches!(&intent, Intent::MoveNode { .. })
            || matches!(&intent, Intent::Compound(all) if matches!(all[0], Intent::MoveNode { .. }));
        match self.actor(w).transact(origin, intent) {
            Ok(batch) => self.broadcast(Some(w), batch.raw, &format!("from {w}")),
            Err(CollabError::InvalidIntent { .. }) if may_refuse => {
                self.typed = typed;
                self.log.push("  refused".into());
            }
            Err(err) => panic!("valid local edit refused: {err:?}"),
        }
    }

    fn undo_or_redo(&mut self, w: usize) {
        let undo = self.rng.chance(60);
        let source = if undo {
            ActionSource::Undo
        } else {
            ActionSource::Redo
        };
        let origin = self.origin(w, source);
        self.log
            .push(format!("{w} {}", if undo { "undo" } else { "redo" }));
        let result = if undo {
            self.actor(w).undo(origin)
        } else {
            self.actor(w).redo(origin)
        };
        match result {
            Ok(batch) => self.broadcast(Some(w), batch.raw, &format!("from {w}")),
            Err(CollabError::BlockedUndo { .. }) => self.log.push("  blocked".into()),
            Err(err) => panic!("undo failed: {err:?}"),
        }
    }

    /// Deliver one waiting frame, picked anywhere in the inbox.
    fn deliver(&mut self, w: usize) {
        if self.writers[w].inbox.is_empty() {
            return;
        }
        let at = self.rng.below(self.writers[w].inbox.len());
        let frame = self.writers[w].inbox.swap_remove(at);
        self.log.push(format!("{w} import {}", frame.label));
        let forged = frame.forged;
        match self.actor(w).import(&frame.raw) {
            Ok(applied) => {
                self.writers[w].refused = 0;
                self.log.push(format!("  pending {}", applied.pending));
                if self.rng.chance(5) {
                    self.writers[w].inbox.push(frame); // the network repeats it
                }
            }
            // The waiting buffer is full: the sender tries again later, and a host whose
            // changes keep being refused fetches what it misses.
            Err(CollabError::BudgetExceeded) if !forged => {
                self.writers[w].inbox.push(frame);
                self.writers[w].refused += 1;
                if self.writers[w].refused >= 50 {
                    self.writers[w].refused = 0;
                    self.log.push(format!("{w} keeps being refused"));
                    self.fetch_missing(w);
                }
            }
            Err(err) if forged => self.log.push(format!("  forged frame refused: {err:?}")),
            Err(err) => panic!("honest change refused: {err:?}"),
        }
        assert!(!self.actor(w).is_poisoned(), "import broke the engine");
    }

    fn reopen(&mut self, w: usize) {
        self.log.push(format!("{w} close and reopen"));
        let (codec, doc_id) = (self.codec, self.doc_id);
        let writer = &mut self.writers[w];
        let store = writer
            .actor
            .take()
            .expect("writer is open")
            .close(&mut writer.registry);
        writer.actor = Some(
            open(codec, doc_id, writer.peer, &mut writer.registry, store)
                .expect("a closed document reopens"),
        );
    }

    /// A host that is told a waiting change was dropped fetches what it misses.
    fn resync(&mut self, w: usize) {
        if !self.actor(w).take_resync_request() {
            return;
        }
        self.fetch_missing(w);
    }

    /// Import from every other writer what `w` does not have yet.
    fn fetch_missing(&mut self, w: usize) {
        self.log.push(format!("{w} resync"));
        self.resynced.insert(w);
        for other in (0..self.writers.len()).filter(|&o| o != w) {
            let since = self.actor(w).stamp();
            let delta = self.actor(other).delta(&since).expect("delta");
            self.actor(w).import(&delta).expect("resync");
        }
    }

    /// A copy of the writer's store opens with the content the writer sees.
    fn check_saved(&mut self, w: usize) {
        self.resync(w);
        let (codec, doc_id, peer) = (self.codec, self.doc_id, self.writers[w].peer);
        pump(self.actor(w));
        let live = self.project(w);
        let store = self.actor(w).store().clone();
        let mut saved = open(codec, doc_id, peer, &mut PeerRegistry::new(), store)
            .expect("the saved document opens");
        pump(&mut saved);
        let saved = saved.project().expect("project the saved document");
        assert!(
            live.canonical_equals(&saved),
            "the saved document differs (live / saved):\n{}",
            difference(&live, &saved)
        );
        assert!(live.is_tree_acyclic());
    }

    fn step(&mut self) {
        let w = self.rng.below(self.writers.len());
        if self.forger.is_some() && self.rng.chance(25) {
            let honest: Vec<u64> = self.writers.iter().map(|w| w.peer.0).collect();
            if let Some(forger) = &mut self.forger {
                let (name, frames) = forger.frames(&mut self.rng, &honest);
                for raw in frames {
                    self.broadcast(None, raw, name);
                }
            }
        }
        match self.rng.below(100) {
            0..=44 => self.edit(w),
            // Undoing would remove typed text, which the forged variant counts.
            45..=54 if self.forger.is_none() => self.undo_or_redo(w),
            45..=84 => self.deliver(w),
            85..=92 => {
                self.log.push(format!("{w} checkpoint"));
                self.actor(w).checkpoint(Cut::Full).expect("checkpoint");
            }
            _ => self.reopen(w),
        }
        self.check_saved(w);
    }

    fn deliver_everything(&mut self) {
        let mut rounds = 0;
        while self.writers.iter().any(|w| !w.inbox.is_empty()) {
            for w in 0..self.writers.len() {
                self.deliver(w);
                self.resync(w);
            }
            rounds += 1;
            assert!(rounds < 20_000, "delivery never finishes");
        }
        for w in 0..self.writers.len() {
            self.check_saved(w);
        }
    }

    fn finish_honest(&mut self, all_frames: Vec<Frame>) {
        // A late joiner gets every change in a random order.
        let (codec, doc_id) = (self.codec, self.doc_id);
        let mut registry = PeerRegistry::new();
        let peer = PeerId(9_001);
        let store = InMemoryJournalStore::new();
        let actor = open(codec, doc_id, peer, &mut registry, store).expect("late joiner");
        self.writers.push(Writer {
            peer,
            actor: Some(actor),
            registry,
            inbox: all_frames,
            refused: 0,
        });
        self.deliver_everything();

        let first = self.project(0);
        for w in 0..self.writers.len() {
            let doc = self.project(w);
            assert!(
                first.canonical_equals(&doc),
                "writers 0 and {w} differ after full delivery:\n{}",
                difference(&first, &doc)
            );
            let resynced = self.resynced.contains(&w);
            let actor = self.actor(w);
            // A writer that reopened and fetched what it missed may still count the drop.
            if !resynced {
                assert_eq!(
                    actor.dropped_remote_changes(),
                    0,
                    "writer {w} dropped changes"
                );
            }
            let cp = actor.checkpoint(Cut::Full).expect("final checkpoint");
            assert_eq!(cp.pending, None, "writer {w} still has waiting changes");
        }
    }

    fn finish_forged(&mut self) {
        self.deliver_everything();
        // Honest changes can build on a hostile one that a writer turned away while its buffer
        // was full; they would wait forever. A host that is idle with changes still waiting
        // fetches what it misses.
        for w in 0..self.writers.len() {
            if self
                .actor(w)
                .checkpoint(Cut::Full)
                .expect("checkpoint")
                .pending
                .is_some()
            {
                self.fetch_missing(w);
            }
        }
        let honest = |doc: &SemanticDoc| -> BTreeMap<EntityId, Option<String>> {
            doc.nodes
                .keys()
                .filter(|id| id.0.as_u128() < FORGED_IDS)
                .map(|&id| (id, doc.plain_text(id)))
                .collect()
        };
        let first = honest(&self.project(0));
        for w in 0..self.writers.len() {
            let doc = honest(&self.project(w));
            let text: BTreeSet<char> = doc.values().flatten().flat_map(|t| t.chars()).collect();
            let lost: Vec<char> = self.typed.difference(&text).copied().collect();
            assert!(lost.is_empty(), "writer {w} lost honest text {lost:?}");
            assert_eq!(first, doc, "writers 0 and {w} differ in honest content");
        }
    }
}

/// Entity IDs the forger uses start here.
const FORGED_IDS: u128 = 1 << 100;

/// Broadcasts hostile frames under its own, always fresh client IDs.
struct Forger {
    codec: Codec,
    next_client: u64,
}

/// Just enough of the lib0 v1 encoding to write hostile Yrs updates.
#[derive(Default)]
struct Lib0(Vec<u8>);

type Id = (u64, u64);

impl Lib0 {
    fn var(mut self, mut n: u64) -> Self {
        while n > 0x7f {
            self.0.push((n as u8 & 0x7f) | 0x80);
            n >>= 7;
        }
        self.0.push(n as u8);
        self
    }
    fn byte(mut self, b: u8) -> Self {
        self.0.push(b);
        self
    }
    fn text(mut self, s: &str) -> Self {
        self = self.var(s.len() as u64);
        self.0.extend_from_slice(s.as_bytes());
        self
    }
    /// Header of a client section.
    fn section(self, blocks: u64, client: u64, clock: u64) -> Self {
        self.var(blocks).var(client).var(clock)
    }
    /// A string item continuing after `origin`.
    fn string_after(self, origin: Id, s: &str) -> Self {
        self.byte(0x80 | 4).var(origin.0).var(origin.1).text(s)
    }
    /// A string item at the start of root text `root`.
    fn string_in(self, root: &str, s: &str) -> Self {
        self.byte(4).var(1).text(root).text(s)
    }
    /// A one-string `Any` value under `key` of root map `root`.
    fn map_value(self, root: &str, key: &str, value: &str) -> Self {
        self.byte(0x20 | 8)
            .var(1)
            .text(root)
            .text(key)
            .var(1)
            .byte(119)
            .text(value)
    }
    /// The delete set.
    fn deletes(mut self, sections: &[(u64, u64, u64)]) -> Vec<u8> {
        self = self.var(sections.len() as u64);
        for &(client, clock, len) in sections {
            self = self.var(client).var(1).var(clock).var(len);
        }
        self.0
    }
}

impl Forger {
    fn new(codec: Codec, seed: u64) -> Self {
        Self {
            codec,
            next_client: 100_000 + (seed % 7) * 100_000,
        }
    }

    fn client(&mut self) -> u64 {
        self.next_client += 1;
        self.next_client
    }

    fn frames(&mut self, rng: &mut Rng, honest: &[u64]) -> (&'static str, Vec<Vec<u8>>) {
        match self.codec {
            Codec::YrsV1 => self.yrs(rng, honest),
            Codec::LoroV1 => self.loro(rng, honest),
        }
    }

    /// A placement record as the engine stores it: `(key, value)`.
    fn record(client: u64, node: u128, rank: u64, counter: u64) -> (String, String) {
        let id = Uuid::from_u128(node);
        (
            format!("{id}:{rank:016x}:{client:016x}:{counter:016x}"),
            format!(
                "{{\"entity\":\"{id}\",\"parent\":null,\"order_key\":\"m\",\"rank\":{rank},\
                 \"peer\":{client},\"counter\":{counter},\"deleted\":false}}"
            ),
        )
    }

    fn yrs(&mut self, rng: &mut Rng, honest: &[u64]) -> (&'static str, Vec<Vec<u8>>) {
        let c = self.client();
        let victim = honest[rng.below(honest.len())];
        let node = FORGED_IDS + u128::from(c);
        let rank = 1 + rng.below(60) as u64;
        let far = 1_000_000;
        match rng.below(13) {
            0 => {
                // Round 13: delete what honest writers have not written yet.
                let all: Vec<_> = honest.iter().map(|&h| (h, 0, far)).collect();
                ("future deletes", vec![Lib0::default().var(0).deletes(&all)])
            }
            1 => {
                let raw = Lib0::default().var(1).section(1, c, 0);
                let raw = raw.string_in("content", "x");
                (
                    "block and future delete",
                    vec![raw.deletes(&[(victim, 0, far)])],
                )
            }
            2 => {
                let d = self.client();
                let raw = Lib0::default().var(2);
                let raw = raw.section(1, d, 0).string_after((c, 0), "x");
                let raw = raw.section(1, c, 0).string_after((d, 0), "x");
                ("cycle", vec![raw.deletes(&[])])
            }
            3 => {
                let (k, v) = Self::record(c, node, rank, 1);
                let d = self.client();
                let e = self.client();
                let raw = Lib0::default().var(3);
                let raw = raw.section(1, e, 0).string_after((d, 0), "x");
                let raw = raw.section(1, d, 0).string_after((e, 0), "x");
                let raw = raw.section(1, c, 0).map_value("tree_placements", &k, &v);
                ("over-budget rank with a cycle", vec![raw.deletes(&[])])
            }
            4 => {
                let (k, v) = Self::record(c, node, rank, 1);
                let raw = Lib0::default().var(1).section(1, c, 0);
                let raw = raw.map_value("tree_placements", &k, &v);
                ("rank jump", vec![raw.deletes(&[])])
            }
            5 => {
                let one = |clock, node, rank, counter| {
                    let (k, v) = Self::record(c, node, rank, counter);
                    Lib0::default()
                        .var(1)
                        .section(1, c, clock)
                        .map_value("tree_placements", &k, &v)
                        .deletes(&[])
                };
                let frames = vec![one(0, node, rank + 2, 1), one(1, node + (1 << 64), rank, 2)];
                ("conflicting ranks", frames)
            }
            6 => {
                let (k, v) = Self::record(victim, node, rank, 1);
                let raw = Lib0::default().var(1).section(1, c, 0);
                let raw = raw.map_value("tree_placements", &k, &v);
                ("record of another writer", vec![raw.deletes(&[])])
            }
            7 => {
                let raw = Lib0::default().var(1).section(1, c, 0);
                let raw = raw.string_after((victim, far), "x");
                ("origin nobody wrote", vec![raw.deletes(&[])])
            }
            8 => {
                let raw = Lib0::default().var(1).section(1, c, 5);
                let raw = raw.string_in("content", "gap");
                ("gap block", vec![raw.deletes(&[])])
            }
            9 => {
                let raw = Lib0::default().var(1).section(1, c, 0);
                let raw = raw.byte(0).var(u64::from(u32::MAX) - 8);
                ("giant collected range", vec![raw.deletes(&[])])
            }
            10 => {
                let raw = Lib0::default().var(1).section(1, c, 0);
                let raw = raw.map_value("doc_meta", "forged", "{").deletes(&[]);
                let cut = 1 + rng.below(raw.len() - 1);
                ("truncated", vec![raw[..cut].to_vec()])
            }
            11 => {
                let raw = Lib0::default().var(1).section(1, c, 0);
                let mut raw = raw.map_value("doc_meta", "forged", "value").deletes(&[]);
                // Keep the client ID (bytes 2..5) intact: it stays the forger's own.
                let at = 5 + rng.below(raw.len() - 5);
                raw[at] ^= 1 << rng.below(8);
                ("flipped bit", vec![raw])
            }
            _ => {
                let len = 1 + rng.below(40);
                let raw = (0..len).map(|_| rng.next() as u8 & 0x3f).collect();
                ("noise", vec![raw])
            }
        }
    }

    fn loro(&mut self, rng: &mut Rng, honest: &[u64]) -> (&'static str, Vec<Vec<u8>>) {
        let doc = LoroDoc::new();
        let client = self.client();
        doc.set_peer_id(client).expect("peer");
        let tree = doc.get_tree("nodes");
        let name = match rng.below(7) {
            0 => {
                let node = tree.create(None).expect("node");
                let _ = tree.create(node).expect("child");
                "nodes without an identity"
            }
            1 => {
                let node = tree.create(None).expect("node");
                let meta = tree.get_meta(node).expect("meta");
                meta.insert("entity_id", 7).expect("insert");
                meta.insert("node_kind", true).expect("insert");
                doc.get_map("doc_meta")
                    .insert("forged", 1.5)
                    .expect("insert");
                "wrong value types"
            }
            2 => {
                doc.get_map("texts_registry")
                    .insert("nope", 3)
                    .expect("insert");
                doc.get_map("lists_registry")
                    .insert("nope", 3)
                    .expect("insert");
                let list = doc.get_movable_list(format!("list:{}", entity(0xF0 << 64).0));
                list.push("not a list item").expect("push");
                "junk registries"
            }
            3 => {
                doc.get_text("content").insert(0, "abc").expect("insert");
                doc.commit();
                let base = doc.oplog_vv();
                doc.get_text("content").insert(1, "late").expect("insert");
                doc.commit();
                let raw = doc.export(ExportMode::updates(&base)).expect("export");
                return ("change whose past never arrives", vec![raw]);
            }
            4 => {
                let len = 1 + rng.below(60);
                let raw = (0..len).map(|_| rng.next() as u8).collect();
                return ("noise", vec![raw]);
            }
            5 => {
                // Claims to have seen edits its victim has not made.
                let ahead = LoroDoc::new();
                let victim = honest[rng.below(honest.len())];
                ahead.set_peer_id(victim).expect("peer");
                for n in 0..1 + rng.below(400) as i64 {
                    ahead.get_map("doc_meta").insert("n", n).expect("insert");
                }
                ahead.commit();
                let seen = ahead.oplog_vv();
                doc.import(&ahead.export(ExportMode::all_updates()).expect("export"))
                    .expect("import");
                doc.get_map("doc_meta")
                    .insert("forged", "v")
                    .expect("insert");
                doc.commit();
                let raw = doc.export(ExportMode::updates(&seen)).expect("export");
                return ("change built on edits nobody made", vec![raw]);
            }
            _ => {
                doc.get_map("doc_meta")
                    .insert("forged", "v")
                    .expect("insert");
                doc.commit();
                let mut raw = doc.export(ExportMode::all_updates()).expect("export");
                if rng.chance(50) {
                    raw.truncate(1 + rng.below(raw.len() - 1));
                } else {
                    let at = rng.below(raw.len());
                    raw[at] ^= 1 << rng.below(8);
                }
                return ("damaged update", vec![raw]);
            }
        };
        doc.commit();
        let raw = doc.export(ExportMode::all_updates()).expect("export");
        (name, vec![raw])
    }
}

fn seeds() -> Vec<u64> {
    let Ok(spec) = std::env::var("MODEL_SEEDS") else {
        return CI_SEEDS.collect();
    };
    match spec.split_once("..") {
        Some((from, to)) => (from.parse().expect("seed")..to.parse().expect("seed")).collect(),
        None => vec![spec.parse().expect("seed")],
    }
}

fn run(codec: Codec, forged: bool) {
    let steps = std::env::var("MODEL_STEPS")
        .ok()
        .and_then(|s| s.parse().ok());
    let mut failed = Vec::new();
    for seed in seeds() {
        let steps: usize = steps.unwrap_or(if seed % 6 == 0 { LONG_STEPS } else { STEPS });
        let mut model = Model::new(codec, seed, forged);
        let outcome = catch_unwind(AssertUnwindSafe(|| {
            for _ in 0..steps {
                model.step();
            }
            if forged {
                model.finish_forged();
            } else {
                let frames = model
                    .writers
                    .iter()
                    .filter_map(|w| w.actor.as_ref())
                    .flat_map(|a| a.store().entries(model.doc_id))
                    .enumerate()
                    .map(|(i, entry)| {
                        Rc::new(Sent {
                            raw: entry.batch.raw,
                            label: format!("late {i}"),
                            forged: false,
                        })
                    })
                    .collect();
                model.finish_honest(frames);
            }
        }));
        if outcome.is_err() {
            let tail = std::env::var("MODEL_LOG")
                .ok()
                .and_then(|s| s.parse().ok())
                .unwrap_or(25);
            let from = model.log.len().saturating_sub(tail);
            eprintln!(
                "MODEL FAILURE {codec:?} forged={forged} seed={seed}, last actions of {}:\n{}",
                model.log.len(),
                model.log[from..].join("\n")
            );
            failed.push(seed);
            if failed.len() >= 5 {
                break;
            }
        }
    }
    assert!(
        failed.is_empty(),
        "{codec:?} forged={forged}: failing seeds {failed:?} (replay with MODEL_SEEDS=<seed>)"
    );
}

#[test]
fn yrs_honest_writers_always_reopen_and_converge() {
    run(Codec::YrsV1, false);
}

#[test]
fn loro_honest_writers_always_reopen_and_converge() {
    run(Codec::LoroV1, false);
}

#[test]
fn yrs_forging_writer_never_costs_text_or_a_document() {
    run(Codec::YrsV1, true);
}

#[test]
fn loro_forging_writer_never_costs_text_or_a_document() {
    run(Codec::LoroV1, true);
}
