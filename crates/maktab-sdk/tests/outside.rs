//! S09-09: files that other programs rewrite while people work on them.
#![cfg(not(target_arch = "wasm32"))]

use maktab_collab::{
    engine::{EngineCapabilities, EngineConfig},
    identity::PeerRegistry,
    semantic::{coalesce_runs, RichTextRun, SemanticDoc, SemanticListItem, SemanticNode},
    undo::derive_typed_intent_from_semantic_diff,
};
use maktab_protocol::{
    collab::{ActionSource, Codec, Digest, EntityId, Intent, LocalOrigin, COLLAB_SCHEMA_VERSION},
    ActorId, DocumentId, DocumentRole,
};
use maktab_sdk::{
    collab::{DocumentActor, InMemoryJournalStore},
    outside::{
        merge, FileSample, FileSource, LocalFile, MergeDecision, MergePlan, OutsideFile,
        OutsideNotice, OutsideStep, Settle, SettleConfig, Settled,
    },
};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    sync::{Arc, Mutex},
};
use uuid::Uuid;

const NOTICES: [OutsideNotice; 4] = [
    OutsideNotice::MostlyRemoved,
    OutsideNotice::Unsure,
    OutsideNotice::Unreadable,
    OutsideNotice::Paused,
];

fn id(number: u128) -> EntityId {
    EntityId(Uuid::from_u128(number))
}

/// Ids that nothing else in these tests has.
fn new_ids(from: u128) -> impl FnMut() -> EntityId + Send + 'static {
    let mut next = from << 64;
    move || {
        next += 1;
        id(next)
    }
}

fn add(doc: &mut SemanticDoc, node: EntityId, parent: Option<EntityId>, kind: &str, text: &str) {
    let siblings = doc.nodes.values().filter(|node| node.parent == parent);
    let order = siblings.count() as u32;
    doc.nodes.insert(
        node,
        SemanticNode {
            id: node,
            parent,
            order,
            node_kind: kind.into(),
            attrs: BTreeMap::new(),
        },
    );
    if !text.is_empty() {
        doc.set_plain_text(node, text);
    }
}

/// Paragraphs with the ids 1, 2, 3 and so on.
fn page(texts: &[&str]) -> SemanticDoc {
    let mut doc = SemanticDoc::default();
    for (at, text) in texts.iter().enumerate() {
        add(&mut doc, id(at as u128 + 1), None, "paragraph", text);
    }
    doc
}

fn set(doc: &mut SemanticDoc, node: u128, text: &str) {
    doc.set_plain_text(id(node), text);
}

fn remove(doc: &mut SemanticDoc, node: EntityId) {
    doc.nodes.remove(&node);
    doc.texts.remove(&node);
    let ids: Vec<EntityId> = doc.nodes.keys().copied().collect();
    for child in ids {
        if doc
            .nodes
            .get(&child)
            .is_some_and(|it| it.parent == Some(node))
        {
            remove(doc, child);
        }
    }
    close_gaps(doc);
}

/// Every order is the place among the siblings again.
fn close_gaps(doc: &mut SemanticDoc) {
    let mut rows: BTreeMap<Option<EntityId>, Vec<(u32, EntityId)>> = BTreeMap::new();
    for node in doc.nodes.values() {
        let row = rows.entry(node.parent).or_default();
        row.push((node.order, node.id));
    }
    for mut row in rows.into_values() {
        row.sort_unstable();
        for (order, (_, node)) in row.into_iter().enumerate() {
            if let Some(node) = doc.nodes.get_mut(&node) {
                node.order = order as u32;
            }
        }
    }
}

/// Put a node between two places. Orders are doubled first so that there is room.
fn put(doc: &mut SemanticDoc, node: EntityId, parent: Option<EntityId>, before: u32) {
    for other in doc.nodes.values_mut() {
        other.order = other.order * 2 + 1;
    }
    if let Some(node) = doc.nodes.get_mut(&node) {
        node.parent = parent;
        node.order = before * 2;
    }
    close_gaps(doc);
}

/// All text in reading order.
fn lines(doc: &SemanticDoc) -> Vec<String> {
    fn walk(doc: &SemanticDoc, parent: Option<EntityId>, out: &mut Vec<String>) {
        let mut row: Vec<_> = doc
            .nodes
            .values()
            .filter(|it| it.parent == parent)
            .collect();
        row.sort_by_key(|node| node.order);
        for node in row {
            let text = doc.plain_text(node.id).unwrap_or_default();
            if !text.is_empty() {
                out.push(text);
            }
            walk(doc, Some(node.id), out);
        }
    }
    let mut out = Vec::new();
    walk(doc, None, &mut out);
    out
}

/// The same content as a program without our ids writes it.
fn without_ids(doc: &SemanticDoc, mut new_id: impl FnMut() -> EntityId) -> SemanticDoc {
    let names: BTreeMap<EntityId, EntityId> = doc.nodes.keys().map(|id| (*id, new_id())).collect();
    let mut out = SemanticDoc {
        metadata: doc.metadata.clone(),
        ..SemanticDoc::default()
    };
    for (old, node) in &doc.nodes {
        let mut node = node.clone();
        node.id = names[old];
        node.parent = node.parent.map(|parent| names[&parent]);
        out.nodes.insert(node.id, node);
    }
    for (old, runs) in &doc.texts {
        out.texts.insert(names[old], runs.clone());
    }
    for (old, items) in &doc.lists {
        let items = items.iter().map(|item| SemanticListItem {
            item_id: new_id(),
            value: item.value.clone(),
        });
        out.lists.insert(names[old], items.collect());
    }
    out
}

#[track_caller]
fn plan(base: &SemanticDoc, outside: &SemanticDoc, live: &SemanticDoc) -> MergePlan {
    match merge(&[base], outside, live, &mut new_ids(0xAA)) {
        MergeDecision::Merge(plan) => *plan,
        other => panic!("not merged: {other:?}"),
    }
}

fn decide(base: &SemanticDoc, outside: &SemanticDoc, live: &SemanticDoc) -> MergeDecision {
    merge(&[base], outside, live, &mut new_ids(0xAB))
}

const UNSURE: MergeDecision = MergeDecision::KeepBothAndAsk(OutsideNotice::Unsure);
const MOSTLY_REMOVED: MergeDecision = MergeDecision::KeepBothAndAsk(OutsideNotice::MostlyRemoved);

/// A shared document in the real engine.
struct Shared {
    actor: DocumentActor<InMemoryJournalStore>,
    origin: LocalOrigin,
    groups: u128,
}

impl Shared {
    fn new(doc: &SemanticDoc) -> Self {
        let doc_id = DocumentId(Uuid::from_u128(0x5D09_0909));
        let mut peers = PeerRegistry::new();
        let lease = peers.allocate_exclusive(doc_id, "desktop-1").unwrap();
        let peer = lease.peer();
        let actor = DocumentActor::open(
            EngineConfig {
                doc_id,
                codec: Codec::LoroV1,
                schema: COLLAB_SCHEMA_VERSION,
                epoch: 1,
                peer,
                manifest: Digest([0x99; 32]),
            },
            EngineCapabilities {
                loro_enabled: true,
                yrs_enabled: false,
            },
            lease,
            InMemoryJournalStore::new(),
        )
        .expect("open");
        let mut shared = Self {
            actor,
            origin: LocalOrigin {
                doc_id,
                account_id: ActorId(Uuid::from_u128(0xAC)),
                peer,
                action_group: Uuid::from_u128(0),
                source: ActionSource::UserEdit,
                role: DocumentRole::Owner,
            },
            groups: 0,
        };
        let content = derive_typed_intent_from_semantic_diff(&SemanticDoc::default(), doc);
        shared.write(ActionSource::Import, content.expect("some content"));
        shared
    }

    fn write(&mut self, source: ActionSource, intent: Intent) {
        self.groups += 1;
        let origin = LocalOrigin {
            action_group: Uuid::from_u128(self.groups),
            source,
            ..self.origin
        };
        self.actor
            .transact(origin, intent)
            .expect("the engine takes it");
    }

    fn type_text(&mut self, target: EntityId, pos: usize, text: &str) {
        let intent = Intent::TextInsert {
            target,
            pos: pos as u32,
            text: text.into(),
        };
        self.write(ActionSource::UserEdit, intent);
    }

    fn doc(&self) -> SemanticDoc {
        self.actor.project().expect("project")
    }

    /// The engine ends up with exactly what the plan promised.
    #[track_caller]
    fn apply(&mut self, plan: &MergePlan) {
        self.write(MergePlan::SOURCE, plan.intent.clone());
        assert_same(&self.doc(), &plan.merged);
    }
}

#[track_caller]
fn assert_same(one: &SemanticDoc, other: &SemanticDoc) {
    fn texts(doc: &SemanticDoc) -> BTreeMap<EntityId, Vec<RichTextRun>> {
        let texts = doc
            .texts
            .iter()
            .filter(|(id, _)| doc.nodes.contains_key(id))
            .map(|(id, runs)| (*id, coalesce_runs(runs)));
        texts.filter(|(_, runs)| !runs.is_empty()).collect()
    }
    fn lists(doc: &SemanticDoc) -> BTreeMap<EntityId, Vec<SemanticListItem>> {
        let lists = doc.lists.iter().map(|(id, items)| (*id, items.clone()));
        lists.filter(|(_, items)| !items.is_empty()).collect()
    }
    assert_eq!(one.nodes, other.nodes);
    assert_eq!(texts(one), texts(other));
    assert_eq!(lists(one), lists(other));
    assert_eq!(one.metadata, other.metadata);
}

/// A file with one line per paragraph. It ends with a line `END`, so half of it is noticed.
struct Disk {
    bytes: RefCell<Option<Vec<u8>>>,
    modified_ms: Cell<u64>,
    is_locked: Cell<bool>,
    next_id: Cell<u128>,
}

impl Disk {
    fn new(doc: &SemanticDoc) -> Self {
        Self {
            bytes: RefCell::new(Some(file_of(doc))),
            modified_ms: Cell::new(0),
            is_locked: Cell::new(false),
            next_id: Cell::new(0xF11E << 64),
        }
    }

    fn write(&self, now_ms: u64, bytes: Vec<u8>) {
        *self.bytes.borrow_mut() = Some(bytes);
        self.modified_ms.set(now_ms);
    }

    /// Reads the file like an app's engine. Nothing in it has a stored id.
    fn parse(&self, bytes: &[u8]) -> Option<SemanticDoc> {
        let text = std::str::from_utf8(bytes).ok()?.strip_suffix("END\n")?;
        let mut doc = SemanticDoc::default();
        for line in text.lines() {
            self.next_id.set(self.next_id.get() + 1);
            add(&mut doc, id(self.next_id.get()), None, "paragraph", line);
        }
        Some(doc)
    }
}

impl FileSource for Disk {
    fn sample(&self) -> Option<FileSample> {
        self.bytes.borrow().as_ref().map(|bytes| FileSample {
            size: bytes.len() as u64,
            modified_ms: self.modified_ms.get(),
            can_open: !self.is_locked.get(),
        })
    }

    fn read(&self) -> Option<Vec<u8>> {
        let bytes = self.bytes.borrow().clone();
        bytes.filter(|_| !self.is_locked.get())
    }
}

fn file_of(doc: &SemanticDoc) -> Vec<u8> {
    let mut out = lines(doc);
    out.push(String::from("END\n"));
    out.join("\n").into_bytes()
}

/// One app with its shared document and the file beside it.
struct App {
    shared: Shared,
    disk: Disk,
    outside: OutsideFile,
    merges: usize,
}

impl App {
    fn new(doc: &SemanticDoc) -> Self {
        let disk = Disk::new(doc);
        let outside = OutsideFile::new(
            DocumentId(Uuid::from_u128(0x5D09_0909)),
            SettleConfig::default(),
            &disk,
            &file_of(doc),
            doc.clone(),
            Box::new(new_ids(0xA9)),
        );
        Self {
            shared: Shared::new(doc),
            disk,
            outside,
            merges: 0,
        }
    }

    fn poll(&mut self, now_ms: u64) -> OutsideStep {
        let live = self.shared.doc();
        let parse = |bytes: &[u8]| self.disk.parse(bytes);
        self.outside.poll(now_ms, &self.disk, &parse, &live)
    }

    /// Look at the file and merge. Anything else comes back.
    fn tick(&mut self, now_ms: u64) -> OutsideStep {
        match self.poll(now_ms) {
            OutsideStep::Merge(plan) => {
                self.shared.apply(&plan);
                self.outside.applied();
                self.merges += 1;
                OutsideStep::Nothing
            }
            step => step,
        }
    }

    #[track_caller]
    fn quiet(&mut self, from_ms: u64, to_ms: u64) {
        for now in (from_ms..to_ms).step_by(500) {
            let step = self.tick(now);
            assert!(matches!(step, OutsideStep::Nothing), "{now}: {step:?}");
        }
    }

    fn save(&mut self, now_ms: u64) {
        assert!(self.outside.can_write(now_ms));
        let doc = self.shared.doc();
        let bytes = file_of(&doc);
        self.disk.write(now_ms, bytes.clone());
        self.outside.saved(&bytes, doc);
    }
}

fn sample(size: u64, modified_ms: u64) -> Option<FileSample> {
    Some(FileSample {
        size,
        modified_ms,
        can_open: true,
    })
}

// Waiting for a quiet file.

#[test]
fn a_change_is_ready_after_two_quiet_seconds() {
    let mut settle = Settle::new(SettleConfig::default(), sample(10, 0));
    assert_eq!(settle.observe(5_000, sample(10, 0)), Settled::Nothing);
    assert_eq!(settle.observe(6_000, sample(11, 1)), Settled::Waiting);
    assert_eq!(settle.observe(7_900, sample(11, 1)), Settled::Waiting);
    // The size is the same, but it was written again.
    assert_eq!(settle.observe(7_950, sample(11, 2)), Settled::Waiting);
    assert!(!settle.is_quiet(9_900));
    assert_eq!(settle.observe(9_949, sample(11, 2)), Settled::Waiting);
    assert_eq!(settle.observe(9_950, sample(11, 2)), Settled::Ready);
    assert_eq!(settle.observe(9_960, sample(11, 2)), Settled::Ready);
    settle.handled();
    assert_eq!(settle.observe(9_970, sample(11, 2)), Settled::Nothing);
    assert!(settle.is_quiet(9_970));
}

#[test]
fn constant_writing_is_read_after_a_minute_at_most() {
    let config = SettleConfig {
        quiet_ms: 2_000,
        cap_ms: 3_600_000,
    };
    let mut settle = Settle::new(config, sample(0, 0));
    for second in 1..=60 {
        let now = second * 1_000;
        assert_eq!(settle.observe(now, sample(second, now)), Settled::Waiting);
    }
    assert_eq!(settle.observe(61_000, sample(61, 61)), Settled::Ready);
    settle.handled();
    assert_eq!(settle.observe(62_000, sample(62, 62)), Settled::Waiting);
    assert_eq!(settle.observe(121_000, sample(63, 63)), Settled::Waiting);
    assert_eq!(settle.observe(122_000, sample(64, 64)), Settled::Ready);
}

#[test]
fn a_locked_or_missing_file_is_never_ready() {
    let mut settle = Settle::new(SettleConfig::default(), sample(10, 0));
    let locked = sample(20, 1).map(|sample| FileSample {
        can_open: false,
        ..sample
    });
    for now in (1_000..200_000).step_by(1_000) {
        let state = if now < 100_000 { locked } else { None };
        assert_eq!(settle.observe(now, state), Settled::Waiting);
        assert!(!settle.is_quiet(now));
    }
    assert_eq!(settle.observe(200_000, sample(20, 2)), Settled::Ready);
}

// Following one file.

#[test]
fn a_program_rewrites_the_file_for_ten_minutes_while_two_people_type() {
    let start = page(&["Mona writes here. ", "Omar writes here.", "Log:", "Shared:"]);
    let mut app = App::new(&start);
    // The program read the file once and never again.
    let mut own_copy = start.clone();
    let (mut mona, mut omar, mut log) = (String::new(), String::new(), String::from("Log:"));
    let mut in_shared = 0;
    for second in 1..=600_u64 {
        let now = second * 1_000;
        log.push_str(&format!(" {second}"));
        set(&mut own_copy, 3, &log);
        app.disk.write(now, file_of(&own_copy));

        let letter = char::from(b'a' + (second % 26) as u8);
        let end = "Mona writes here. ".len() + mona.len();
        app.shared.type_text(id(1), end, &letter.to_string());
        mona.push(letter);
        app.shared.type_text(id(2), omar.chars().count(), "ش");
        omar.push('ش');
        if second % 100 == 0 {
            // One of them also types where the program writes.
            app.shared.type_text(id(3), 0, "!");
            app.shared.type_text(id(4), "Shared:".len(), "+");
            in_shared += 1;
        }
        let step = app.tick(now + 100);
        assert!(matches!(step, OutsideStep::Nothing), "{second}: {step:?}");
        assert!(!app.outside.can_write(now + 100));
    }
    // One group a minute, not one a second.
    assert!((9..=11).contains(&app.merges), "{} merges", app.merges);
    app.quiet(600_500, 606_000);
    let marks = "!".repeat(in_shared);
    let pluses = "+".repeat(in_shared);
    let wanted = [
        format!("Mona writes here. {mona}"),
        format!("{omar}Omar writes here."),
        format!("{marks}{log}"),
        format!("Shared:{pluses}"),
    ];
    let live = app.shared.doc();
    assert_eq!(lines(&live), wanted);
    let ids: Vec<EntityId> = live.nodes.keys().copied().collect();
    assert_eq!(ids, [id(1), id(2), id(3), id(4)]);

    // Now the file is quiet, and people's work goes into it. The program then writes its old
    // copy once more, without what people wrote.
    app.save(606_500);
    app.quiet(607_000, 612_000);
    log.push_str(" end");
    set(&mut own_copy, 3, &log);
    app.disk.write(612_500, file_of(&own_copy));
    app.quiet(613_000, 618_000);
    let live = lines(&app.shared.doc());
    assert_eq!(live[..2], wanted[..2]);
    assert_eq!(live[2], format!("{marks}{log}"));
    assert_eq!(live[3], wanted[3]);
}

#[test]
fn the_own_save_never_comes_back() {
    let mut app = App::new(&page(&["one", "two"]));
    app.shared.type_text(id(1), 3, " more");
    for round in 0..20 {
        let now = 10_000 * (round + 1);
        app.shared.type_text(id(2), 0, "x");
        app.save(now);
        let before = app.shared.groups;
        app.quiet(now + 500, now + 9_000);
        assert_eq!(app.shared.groups, before);
    }
    assert_eq!(app.merges, 0);
    assert!(!app.outside.is_paused());
}

#[test]
fn an_edit_in_another_program_is_merged_with_what_people_typed_meanwhile() {
    let mut app = App::new(&page(&["First", "Second", "Third"]));
    app.shared.type_text(id(1), 5, " by Mona");
    let edited = page(&["First", "Second, checked", "Third", "مرحبًا من برنامج آخر"]);
    app.disk.write(1_000, file_of(&edited));
    app.quiet(1_500, 5_000);
    assert_eq!(app.merges, 1);
    let live = app.shared.doc();
    assert_eq!(
        lines(&live),
        [
            "First by Mona",
            "Second, checked",
            "Third",
            "مرحبًا من برنامج آخر"
        ]
    );
    assert_eq!(live.nodes[&id(2)].order, 1);
    // The next save has both, and the file stays quiet.
    app.save(6_000);
    app.quiet(6_500, 20_000);
    assert_eq!(app.merges, 1);
}

#[test]
fn a_broken_file_changes_nothing_and_is_told_once_after_a_minute() {
    let good = file_of(&page(&["one", "two", "three"]));
    let broken: [Vec<u8>; 3] = [
        Vec::new(),
        good[..good.len() / 2].to_vec(),
        vec![0xFF, 0xD8, 0xFF, 0xE0, 1, 2, 3],
    ];
    for bytes in broken {
        let mut app = App::new(&page(&["one", "two"]));
        let before = app.shared.doc();
        app.disk.write(1_000, bytes);
        app.quiet(1_500, 63_000);
        let step = app.tick(64_000);
        assert!(
            matches!(step, OutsideStep::Tell(OutsideNotice::Unreadable)),
            "{step:?}"
        );
        app.quiet(65_000, 300_000);
        assert_same(&app.shared.doc(), &before);
        // The next good version is merged as usual.
        app.disk.write(300_000, good.clone());
        app.quiet(300_500, 304_000);
        assert_eq!(lines(&app.shared.doc()), ["one", "two", "three"]);
    }
}

#[test]
fn a_locked_file_waits_until_it_is_free() {
    let mut app = App::new(&page(&["one"]));
    app.disk.write(1_000, file_of(&page(&["one", "two"])));
    app.disk.is_locked.set(true);
    app.quiet(1_500, 200_000);
    assert_eq!(lines(&app.shared.doc()), ["one"]);
    app.disk.is_locked.set(false);
    app.quiet(200_000, 203_000);
    assert_eq!(lines(&app.shared.doc()), ["one", "two"]);
}

#[test]
fn a_rewrite_without_most_of_the_content_is_kept_apart_and_asked_about() {
    let mut app = App::new(&page(&["one", "two", "three", "four"]));
    let before = app.shared.doc();
    let rest = file_of(&page(&["one"]));
    app.disk.write(1_000, rest.clone());
    let step = app.poll(1_100);
    assert!(matches!(step, OutsideStep::Nothing));
    let step = app.poll(3_100);
    assert!(
        matches!(step, OutsideStep::Ask(OutsideNotice::MostlyRemoved)),
        "{step:?}"
    );
    assert_eq!(app.outside.copy(), Some(&rest[..]));
    assert!(!app.outside.can_write(3_100));
    app.outside.set_aside();
    assert_eq!(app.outside.copy(), None);
    assert_same(&app.shared.doc(), &before);
    app.quiet(3_500, 10_000);
    // The full document goes back into the file.
    app.save(10_000);
    app.quiet(10_500, 20_000);
    assert_same(&app.shared.doc(), &before);
}

#[test]
fn two_programs_answering_each_other_are_paused() {
    let mut app = App::new(&page(&["one", "two", "three"]));
    let one = file_of(&page(&["one", "two", "three", "from A"]));
    let other = file_of(&page(&["one", "two", "three", "from B"]));
    let mut told = 0;
    for round in 0..20_u64 {
        let now = 10_000 * (round + 1);
        let bytes = if round % 2 == 0 { &one } else { &other };
        app.disk.write(now, bytes.clone());
        for at in [now + 100, now + 3_000, now + 6_000] {
            match app.tick(at) {
                OutsideStep::Nothing => {}
                OutsideStep::Tell(OutsideNotice::Paused) => told += 1,
                step => panic!("{round}: {step:?}"),
            }
        }
    }
    assert_eq!(told, 1);
    assert!(app.outside.is_paused());
    assert!(!app.outside.can_write(1_000_000));
    assert!(app.merges <= 2, "{} merges", app.merges);
    assert_eq!(lines(&app.shared.doc())[..3], ["one", "two", "three"]);

    // A person looked into it and wants the changes again.
    app.outside.resume(1_000_000);
    assert!(!app.outside.is_paused());
    let news = file_of(&page(&["one", "two", "three", "from B", "after the pause"]));
    app.disk.write(1_000_000, news);
    app.quiet(1_000_500, 1_005_000);
    let live = lines(&app.shared.doc());
    assert!(live.contains(&String::from("after the pause")), "{live:?}");
}

#[test]
fn a_program_that_always_restores_its_own_version_is_paused() {
    let mut app = App::new(&page(&["one", "two", "three"]));
    let stale = file_of(&page(&["one", "two", "three", "stamp"]));
    let mut told = 0;
    for round in 0..10_u64 {
        let now = 20_000 * (round + 1);
        app.disk.write(now, stale.clone());
        for at in (now + 100..now + 10_000).step_by(1_000) {
            told += usize::from(matches!(app.tick(at), OutsideStep::Tell(_)));
        }
        app.shared.type_text(id(1), 0, "x");
        if !app.outside.is_paused() {
            app.save(now + 11_000);
        }
    }
    assert_eq!(told, 1);
    assert!(app.outside.is_paused());
    let wanted = format!("{}one", "x".repeat(10));
    assert_eq!(
        lines(&app.shared.doc()),
        [&*wanted, "two", "three", "stamp"]
    );
}

#[test]
fn writing_the_same_content_again_and_again_is_not_a_quarrel() {
    let mut app = App::new(&page(&["one", "two"]));
    let bytes = file_of(&page(&["one", "two", "three"]));
    for round in 0..50 {
        let now = 10_000 * (round + 1);
        app.disk.write(now, bytes.clone());
        app.quiet(now + 100, now + 6_000);
    }
    assert!(!app.outside.is_paused());
    assert_eq!(app.merges, 1);
}

#[test]
fn a_program_that_read_an_old_version_does_not_remove_what_came_later() {
    let mut app = App::new(&page(&["one", "two", "three"]));
    // Another program opened the file here.
    let mut its_copy = page(&["one", "two", "three"]);
    app.shared
        .type_text(id(1), 3, " and a whole sentence by Mona");
    app.save(10_000);
    app.quiet(10_500, 15_000);
    app.shared.type_text(id(2), 3, " and one by Omar");
    app.save(15_000);
    app.quiet(15_500, 20_000);
    // It saves now, with a small change of its own.
    set(&mut its_copy, 3, "three!");
    app.disk.write(20_000, file_of(&its_copy));
    app.quiet(20_500, 25_000);
    assert_eq!(
        lines(&app.shared.doc()),
        [
            "one and a whole sentence by Mona",
            "two and one by Omar",
            "three!"
        ]
    );
}

#[test]
fn a_program_that_read_the_first_version_hours_ago_removes_nothing() {
    let mut app = App::new(&page(&["one", "two", "three"]));
    let mut its_copy = page(&["one", "two", "three"]);
    for round in 0..100 {
        let now = 10_000 * (round + 1);
        app.shared.type_text(id(1), 3, "y");
        app.save(now);
        app.quiet(now + 500, now + 4_000);
    }
    set(&mut its_copy, 2, "two!");
    app.disk.write(2_000_000, file_of(&its_copy));
    app.quiet(2_000_500, 2_004_000);
    let wanted = format!("one{}", "y".repeat(100));
    assert_eq!(lines(&app.shared.doc()), [&*wanted, "two!", "three"]);
}

#[test]
fn a_refused_plan_can_be_set_aside() {
    let mut app = App::new(&page(&["one", "two"]));
    let bytes = file_of(&page(&["one", "two", "three"]));
    app.disk.write(1_000, bytes.clone());
    assert!(matches!(app.poll(1_100), OutsideStep::Nothing));
    assert!(matches!(app.poll(3_200), OutsideStep::Merge(_)));
    // The document may be read only by now. The same plan is offered until the app decides.
    assert!(matches!(app.poll(3_300), OutsideStep::Merge(_)));
    assert_eq!(app.outside.copy(), Some(&bytes[..]));
    app.outside.set_aside();
    assert!(matches!(app.poll(3_400), OutsideStep::Nothing));
    assert_eq!(lines(&app.shared.doc()), ["one", "two"]);
}

// Merging three versions.

#[test]
fn nothing_new_is_no_change() {
    let base = page(&["one", "two"]);
    let mut live = base.clone();
    set(&mut live, 1, "one by people");
    assert_eq!(decide(&base, &base, &live), MergeDecision::Unchanged);
    let copy = without_ids(&base, new_ids(7));
    assert_eq!(decide(&base, &copy, &live), MergeDecision::Unchanged);
    // Both wrote the same.
    assert_eq!(decide(&base, &live, &live), MergeDecision::Unchanged);
}

#[test]
fn attributes_merge_key_by_key_and_people_win() {
    let mut base = page(&["one", "two", "three"]);
    let attrs = [("style", "Normal"), ("align", "start"), ("size", "12")];
    let node = base.nodes.get_mut(&id(1)).unwrap();
    node.attrs = attrs
        .map(|(key, value)| (String::from(key), String::from(value)))
        .into();
    base.metadata.insert("title".into(), "Plan".into());
    let (mut outside, mut live) = (base.clone(), base.clone());
    let node = outside.nodes.get_mut(&id(1)).unwrap();
    node.attrs.insert("style".into(), "Heading 1".into());
    node.attrs.insert("size".into(), "20".into());
    node.attrs.remove("align");
    outside.metadata.insert("title".into(), "New plan".into());
    let node = live.nodes.get_mut(&id(1)).unwrap();
    node.attrs.insert("size".into(), "14".into());
    let plan = plan(&base, &outside, &live);
    let wanted = [("style", "Heading 1"), ("size", "14")];
    let wanted = BTreeMap::from(wanted.map(|(k, v)| (String::from(k), String::from(v))));
    assert_eq!(plan.merged.nodes[&id(1)].attrs, wanted);
    assert_eq!(plan.merged.metadata["title"], "New plan");
    assert_eq!(plan.kept, 1);
    Shared::new(&live).apply(&plan);
}

#[test]
fn both_texts_stay_when_both_wrote_into_the_same_paragraph() {
    let base = page(&["The meeting is on Monday at ten.", "التقرير جاهز للمراجعة"]);
    let (mut outside, mut live) = (base.clone(), base.clone());
    set(
        &mut outside,
        1,
        "The meeting is on Monday at ten. Bring the report.",
    );
    set(&mut live, 1, "The short meeting is on Monday at ten.");
    set(&mut outside, 2, "التقرير جاهز للمراجعة اليوم");
    set(&mut live, 2, "هذا التقرير جاهز للمراجعة");
    let plan = plan(&base, &outside, &live);
    assert_eq!(
        lines(&plan.merged),
        [
            "The short meeting is on Monday at ten. Bring the report.",
            "هذا التقرير جاهز للمراجعة اليوم"
        ]
    );
    assert_eq!(plan.kept, 0);
    Shared::new(&live).apply(&plan);
}

#[test]
fn a_cell_that_both_changed_is_never_glued_together() {
    let base = page(&["Total", "5", "Tax", "1", "Sum", "6"]);
    let (mut outside, mut live) = (base.clone(), base.clone());
    set(&mut outside, 2, "7");
    set(&mut outside, 4, "2");
    set(&mut live, 2, "9");
    let plan = plan(&base, &without_ids(&outside, new_ids(8)), &live);
    assert_eq!(lines(&plan.merged), ["Total", "9", "Tax", "2", "Sum", "6"]);
    assert_eq!(plan.kept, 1);
}

#[test]
fn formatting_and_typing_in_one_paragraph_both_stay() {
    let base = page(&["plain and bold text", "more"]);
    let (mut outside, mut live) = (base.clone(), base.clone());
    let run = |text: &str, marks: &[&str]| RichTextRun {
        text: text.into(),
        marks: marks
            .iter()
            .map(|key| (String::from(*key), "true".into()))
            .collect(),
    };
    outside.texts.insert(
        id(1),
        vec![
            run("plain and ", &[]),
            run("bold", &["bold"]),
            run(" text", &[]),
        ],
    );
    set(&mut live, 1, "plain, and bold text!");
    let plan = plan(&base, &outside, &live);
    assert_eq!(
        plan.merged.texts[&id(1)],
        [
            run("plain, and ", &[]),
            run("bold", &["bold"]),
            run(" text!", &[])
        ]
    );
}

#[test]
fn what_people_changed_is_never_deleted() {
    let base = page(&["one", "two", "three", "four", "five"]);
    let mut outside = base.clone();
    remove(&mut outside, id(2));
    remove(&mut outside, id(4));
    let mut live = base.clone();
    set(&mut live, 2, "two, still needed");
    let plan = plan(&base, &outside, &live);
    assert_eq!(
        lines(&plan.merged),
        ["one", "two, still needed", "three", "five"]
    );
    assert_eq!(plan.kept, 1);
    Shared::new(&live).apply(&plan);
}

#[test]
fn what_people_deleted_does_not_come_back() {
    let base = page(&["one", "two", "three", "four"]);
    let mut outside = base.clone();
    set(&mut outside, 2, "two!");
    let mut live = base.clone();
    remove(&mut live, id(2));
    // Nothing can be merged, and the other program's text must not get lost.
    assert_eq!(decide(&base, &outside, &live), UNSURE);
    set(&mut outside, 4, "four!");
    let plan = plan(&base, &outside, &live);
    assert_eq!(lines(&plan.merged), ["one", "three", "four!"]);
    assert_eq!(plan.kept, 1);
}

#[test]
fn moved_and_added_paragraphs_keep_their_neighbours() {
    let base = page(&["one", "two", "three", "four", "five"]);
    let mut outside = base.clone();
    put(&mut outside, id(5), None, 0);
    add(&mut outside, id(90), None, "paragraph", "new outside");
    put(&mut outside, id(90), None, 3);
    let mut live = base.clone();
    add(&mut live, id(91), None, "paragraph", "new by people");
    put(&mut live, id(91), None, 1);
    assert_eq!(
        lines(&outside),
        ["five", "one", "two", "new outside", "three", "four"]
    );
    assert_eq!(
        lines(&live),
        ["one", "new by people", "two", "three", "four", "five"]
    );
    let wanted = [
        "five",
        "one",
        "new by people",
        "two",
        "new outside",
        "three",
        "four",
    ];
    for outside in [outside.clone(), without_ids(&outside, new_ids(9))] {
        let plan = plan(&base, &outside, &live);
        assert_eq!(lines(&plan.merged), wanted);
        assert_eq!(plan.merged.nodes[&id(5)].order, 0);
        // Only one paragraph is moved, however many stand elsewhere now.
        let Intent::Compound(ops) = &plan.intent else {
            panic!("{:?}", plan.intent);
        };
        let moves = ops
            .iter()
            .filter(|op| matches!(op, Intent::MoveNode { .. }));
        assert_eq!(moves.count(), 1);
        Shared::new(&live).apply(&plan);
    }
}

/// Two sections with three paragraphs each: 10 has 11 to 13, and 20 has 21 to 23.
fn sections() -> SemanticDoc {
    let mut doc = SemanticDoc::default();
    for section in [10, 20] {
        add(&mut doc, id(section), None, "section", "");
        for at in 1..=3 {
            let text = format!("Paragraph {at} in section {section}");
            add(
                &mut doc,
                id(section + at),
                Some(id(section)),
                "paragraph",
                &text,
            );
        }
    }
    doc
}

#[test]
fn a_paragraph_moved_out_of_a_deleted_section_survives() {
    let base = sections();
    let mut outside = base.clone();
    put(&mut outside, id(12), Some(id(20)), 1);
    remove(&mut outside, id(10));
    let live = base.clone();
    for outside in [outside.clone(), without_ids(&outside, new_ids(9))] {
        let plan = plan(&base, &outside, &live);
        assert_eq!(
            lines(&plan.merged),
            [
                "Paragraph 1 in section 20",
                "Paragraph 2 in section 10",
                "Paragraph 2 in section 20",
                "Paragraph 3 in section 20"
            ]
        );
        assert_eq!(plan.merged.nodes[&id(12)].parent, Some(id(20)));
        Shared::new(&live).apply(&plan);
    }
}

#[test]
fn a_deleted_section_stays_when_people_added_to_it() {
    let base = sections();
    let mut outside = base.clone();
    remove(&mut outside, id(10));
    let mut live = base.clone();
    add(&mut live, id(99), Some(id(10)), "paragraph", "Just written");
    let plan = plan(&base, &outside, &live);
    assert_eq!(
        lines(&plan.merged),
        [
            "Just written",
            "Paragraph 1 in section 20",
            "Paragraph 2 in section 20",
            "Paragraph 3 in section 20"
        ]
    );
    assert_eq!(plan.merged.nodes[&id(99)].parent, Some(id(10)));
    assert_eq!(plan.kept, 1);
    Shared::new(&live).apply(&plan);
}

#[test]
fn list_items_merge_one_by_one() {
    let item = |number: u128, value: &str| SemanticListItem {
        item_id: id(number),
        value: value.into(),
    };
    let mut base = page(&["one", "two"]);
    let items = [(31, "a"), (32, "b"), (33, "c"), (34, "d")];
    base.lists
        .insert(id(1), items.map(|(id, value)| item(id, value)).into());
    let (mut outside, mut live) = (base.clone(), base.clone());
    outside.lists.insert(
        id(1),
        vec![
            item(31, "a"),
            item(33, "C"),
            item(77, "new outside"),
            item(34, "D"),
        ],
    );
    live.lists.insert(
        id(1),
        vec![
            item(31, "a"),
            item(32, "b"),
            item(88, "new by people"),
            item(33, "c"),
            item(34, "d by people"),
        ],
    );
    let plan = plan(&base, &outside, &live);
    let values: Vec<&str> = plan.merged.lists[&id(1)]
        .iter()
        .map(|item| item.value.as_str())
        .collect();
    assert_eq!(
        values,
        ["a", "new by people", "C", "new outside", "d by people"]
    );
    assert_eq!(plan.kept, 1);
    Shared::new(&live).apply(&plan);
}

#[test]
fn more_than_half_is_asked_about_and_exactly_half_is_merged() {
    let base = page(&["aaaa", "bbbb", "cccc", "dddd"]);
    let mut outside = base.clone();
    remove(&mut outside, id(1));
    remove(&mut outside, id(2));
    let half = plan(&base, &outside, &base);
    assert_eq!(lines(&half.merged), ["cccc", "dddd"]);
    set(&mut outside, 3, "ccc");
    assert_eq!(decide(&base, &outside, &base), MOSTLY_REMOVED);
    // Most of the text can go with only one paragraph.
    let long = "A long paragraph with nearly everything in it";
    let base = page(&[long, "b", "c", "d"]);
    let mut outside = base.clone();
    set(&mut outside, 1, "A");
    assert_eq!(decide(&base, &outside, &base), MOSTLY_REMOVED);
    // It counts even when people changed all of it, so that nothing would be deleted.
    let mut live = base.clone();
    for (node, text) in [(1, "Changed"), (2, "bb"), (3, "cc"), (4, "dd")] {
        set(&mut live, node, text);
    }
    assert_eq!(
        decide(&base, &SemanticDoc::default(), &live),
        MOSTLY_REMOVED
    );
    // A document that was empty can take anything.
    let empty = SemanticDoc::default();
    assert_eq!(lines(&plan(&empty, &base, &empty).merged), lines(&base));
}

#[test]
fn an_unclear_match_is_asked_about_only_when_people_changed_it() {
    let base = page(&[
        "Introduction to the yearly report",
        "Item 1: apples",
        "Item 2: apples",
        "Closing words and signatures",
    ]);
    let mut outside = base.clone();
    remove(&mut outside, id(3));
    set(&mut outside, 2, "Item 3: apples");
    let outside = without_ids(&outside, new_ids(9));
    let quiet = plan(&base, &outside, &base);
    assert_eq!(lines(&quiet.merged)[1], "Item 3: apples");
    assert_eq!(quiet.merged.nodes.len(), 3);
    let mut live = base.clone();
    set(&mut live, 2, "Item 1: apples and pears");
    assert_eq!(decide(&base, &outside, &live), UNSURE);
}

#[test]
fn a_file_without_a_proper_tree_is_never_merged() {
    let base = sections();
    let mut lost = base.clone();
    lost.nodes.get_mut(&id(11)).unwrap().parent = Some(id(404));
    assert_eq!(decide(&base, &lost, &base), UNSURE);
    let mut circle = base.clone();
    circle.nodes.get_mut(&id(10)).unwrap().parent = Some(id(11));
    assert_eq!(decide(&base, &circle, &base), UNSURE);
}

#[test]
fn moves_that_would_make_a_circle_together_are_asked_about() {
    let base = sections();
    let (mut outside, mut live) = (base.clone(), base.clone());
    put(&mut outside, id(10), Some(id(20)), 0);
    put(&mut live, id(20), Some(id(10)), 0);
    assert_eq!(decide(&base, &outside, &live), UNSURE);
}

#[test]
fn an_older_version_counts_when_the_program_started_from_it() {
    let old = page(&["one", "two", "three"]);
    let mut newer = old.clone();
    set(&mut newer, 1, "one with much more text by people");
    let mut outside = old.clone();
    set(&mut outside, 3, "three!");
    let outside = without_ids(&outside, new_ids(9));
    let decision = merge(&[&newer, &old], &outside, &newer, &mut new_ids(1));
    let MergeDecision::Merge(plan) = decision else {
        panic!("{decision:?}");
    };
    assert_eq!(
        lines(&plan.merged),
        ["one with much more text by people", "two", "three!"]
    );
}

#[test]
fn long_texts_with_many_changes_are_merged_in_time() {
    let words: Vec<String> = (0..6_000).map(|at| format!("word{at}")).collect();
    let base = page(&[&words.join(" "), "end"]);
    let mut edited = words.clone();
    for at in (0..6_000).step_by(100) {
        edited[at] = format!("changed{at}");
    }
    let mut outside = base.clone();
    set(&mut outside, 1, &edited.join(" "));
    let mut live = base.clone();
    set(
        &mut live,
        1,
        &format!("{} typed at the end", words.join(" ")),
    );
    let decision = merge(&[&base], &outside, &live, &mut new_ids(1));
    // Either all of it is right, or a person is asked. Guessing is not an option.
    match decision {
        MergeDecision::Merge(plan) => assert_eq!(
            lines(&plan.merged)[0],
            format!("{} typed at the end", edited.join(" "))
        ),
        other => assert_eq!(other, UNSURE),
    }
}

/// A piece of text that has no letter in common with the document.
fn marker(name: &str, step: usize) -> String {
    format!("<{name}{}>", ["A", "B", "C", "D", "E", "F", "G"][step])
}

/// Numbers that look random and are the same in every run.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(0x5851_F42D_4C95_7F2D)
            .wrapping_add(0x1405_7B7E_F767_814F);
        (self.0 >> 33) as usize % sides
    }

    fn pick(&mut self, doc: &SemanticDoc, kind: &str) -> Option<EntityId> {
        let nodes = doc.nodes.values().filter(|node| node.node_kind == kind);
        let ids: Vec<EntityId> = nodes.map(|node| node.id).collect();
        (!ids.is_empty()).then(|| ids[self.roll(ids.len())])
    }

    /// Change some places. Every new text has its own marker.
    fn edit(&mut self, doc: &mut SemanticDoc, name: &str, from: u128) {
        for step in 0..=self.roll(6) {
            let marker = marker(name, step);
            let Some(paragraph) = self.pick(doc, "paragraph") else {
                return;
            };
            match self.roll(8) {
                0 => remove(doc, paragraph),
                1 => {
                    let section = self.pick(doc, "section");
                    let place = self.roll(4) as u32;
                    put(doc, paragraph, section, place);
                }
                2 | 3 => {
                    let section = self.pick(doc, "section");
                    let new = id(from + step as u128);
                    add(doc, new, section, "paragraph", &marker);
                    let place = self.roll(4) as u32;
                    put(doc, new, section, place);
                }
                _ => {
                    let text = doc.plain_text(paragraph).unwrap_or_default();
                    let mut text: Vec<char> = text.chars().collect();
                    let at = self.roll(text.len() + 1);
                    text.splice(at..at, marker.chars());
                    let text: String = text.into_iter().collect();
                    doc.set_plain_text(paragraph, &text);
                }
            }
        }
    }
}

#[test]
fn random_changes_never_lose_what_people_wrote() {
    let mut merged = 0;
    for seed in 0..200 {
        let mut dice = Dice(seed);
        let base = sections();
        let (mut outside, mut live) = (base.clone(), base.clone());
        dice.edit(&mut outside, "O", 1_000);
        dice.edit(&mut live, "L", 2_000);
        let ours = lines(&live).join("\n");
        let theirs = lines(&outside).join("\n");
        if seed % 2 == 1 {
            outside = without_ids(&outside, new_ids(9));
        }
        let plan = match decide(&base, &outside, &live) {
            MergeDecision::Merge(plan) => plan,
            _ => continue,
        };
        merged += 1;
        let result = lines(&plan.merged).join("\n");
        for step in 0..7 {
            let ours_is = marker("L", step);
            assert!(
                !ours.contains(&ours_is) || result.contains(&ours_is),
                "seed {seed} lost {ours_is}:\n{ours}\n--\n{theirs}\n--\n{result}"
            );
            let theirs_is = marker("O", step);
            assert!(
                !theirs.contains(&theirs_is) || result.contains(&theirs_is) || plan.kept > 0,
                "seed {seed} dropped {theirs_is}:\n{ours}\n--\n{theirs}\n--\n{result}"
            );
        }
        Shared::new(&live).apply(&plan);
    }
    assert!(merged >= 50, "{merged} of 200 merged");
}

// What people see and what the log holds.

#[test]
fn every_notice_is_in_both_languages() {
    for notice in NOTICES {
        let (en, ar) = (notice.message_en(), notice.message_ar());
        assert!(en.is_ascii() && en.ends_with(['.', '?']), "{en}");
        assert!(ar.ends_with(['.', '؟']), "{ar}");
        let mut letters = ar.chars().filter(|letter| letter.is_alphabetic());
        assert!(letters.clone().count() > 20, "{ar}");
        assert!(letters.all(|letter| !letter.is_ascii()), "{ar}");
        assert!(!en.contains("  ") && !ar.contains("  "), "{en} {ar}");
    }
}

struct Sometimes;

impl tracing::Subscriber for Sometimes {
    fn register_callsite(
        &self,
        _: &'static tracing::Metadata<'static>,
    ) -> tracing::subscriber::Interest {
        tracing::subscriber::Interest::sometimes()
    }

    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        false
    }

    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }

    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}

    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}

    fn event(&self, _: &tracing::Event<'_>) {}

    fn enter(&self, _: &tracing::span::Id) {}

    fn exit(&self, _: &tracing::span::Id) {}
}

/// Keeps the name and the fields of every event as text.
struct Log(Arc<Mutex<Vec<String>>>);

struct Line(String);

impl tracing::field::Visit for Line {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        self.0.push_str(&format!(" {}={value:?}", field.name()));
    }
}

impl tracing::Subscriber for Log {
    fn register_callsite(
        &self,
        _: &'static tracing::Metadata<'static>,
    ) -> tracing::subscriber::Interest {
        tracing::subscriber::Interest::sometimes()
    }

    fn enabled(&self, about: &tracing::Metadata<'_>) -> bool {
        about.target().starts_with("maktab")
    }

    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }

    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}

    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}

    fn event(&self, event: &tracing::Event<'_>) {
        let mut line = Line(String::from(event.metadata().name()));
        event.record(&mut line);
        self.0.lock().unwrap().push(line.0);
    }

    fn enter(&self, _: &tracing::span::Id) {}

    fn exit(&self, _: &tracing::span::Id) {}
}

#[test]
fn the_log_says_what_happened_without_any_content() {
    static INIT: std::sync::Once = std::sync::Once::new();
    INIT.call_once(|| {
        let _ = tracing::subscriber::set_global_default(Sometimes);
    });
    tracing::callsite::rebuild_interest_cache();
    let log = Arc::new(Mutex::new(Vec::new()));
    tracing::subscriber::with_default(Log(Arc::clone(&log)), || {
        let mut app = App::new(&page(&["one", "two", "three"]));
        let canary = page(&["one", "two", "three", "SECRET-CONTENT"]);
        app.disk.write(1_000, file_of(&canary));
        app.quiet(1_500, 5_000);
        app.disk
            .write(6_000, b"SECRET-CONTENT but no document".to_vec());
        app.quiet(6_500, 60_000);
        assert!(matches!(app.tick(70_000), OutsideStep::Tell(_)));
        app.disk.write(71_000, file_of(&page(&["one"])));
        for now in [71_500, 74_000] {
            if let OutsideStep::Ask(_) = app.tick(now) {
                app.outside.set_aside();
            }
        }
    });
    let log = log.lock().unwrap();
    let ours: Vec<&String> = log
        .iter()
        .filter(|line| line.starts_with("outside.file.merge "))
        .collect();
    assert_eq!(ours.len(), 3, "{ours:?}");
    for (line, outcome) in ours.iter().zip(["merged", "unreadable", "set_aside"]) {
        assert!(line.contains(&format!("outcome=\"{outcome}\"")), "{line}");
        assert!(
            line.contains(&format!("doc_id={}", 0x5D09_0909_u128)),
            "{line}"
        );
    }
    assert!(!log.iter().any(|line| line.contains("SECRET")), "{log:?}");
}

#[test]
fn a_real_file_is_sampled_and_read_within_its_limit() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("plan.docx");
    let file = LocalFile::new(&path, 10);
    assert_eq!(file.sample(), None);
    assert_eq!(file.read(), None);
    std::fs::write(&path, b"0123456789").unwrap();
    let sample = file.sample().unwrap();
    assert_eq!(sample.size, 10);
    assert!(sample.can_open && sample.modified_ms > 0);
    assert_eq!(file.read().as_deref(), Some(&b"0123456789"[..]));
    std::fs::write(&path, b"0123456789+").unwrap();
    assert_eq!(file.sample().unwrap().size, 11);
    assert_eq!(file.read(), None, "too large");
    // A folder is not a file.
    assert_eq!(LocalFile::new(folder.path(), 10).sample(), None);
}
