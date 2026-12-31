//! Edits made on the phone, kept in the encrypted journal of the SDK until the home region has
//! them.
//!
//! Each paragraph, cell and pen stroke that was touched is one node of a Loro document. The
//! journal makes an edit durable before the reader is told that it is saved. After a crash the
//! same operations are there again, with the same numbers, and wait in the outbox. The frames
//! for the server come from here as bytes: the host owns the socket, and may open it only to
//! the host name of the home region.

mod recovery;
use recovery::Pending;
pub use recovery::SyncRecovery;

use crate::error::MobileError;
use crate::text_window::{minimal_change, scalar_boundaries, EditTarget};
use maktab_collab::engine::EngineCapabilities;
use maktab_collab::identity::{mint_entity_id, PeerRegistry};
use maktab_crypto::{random_array, OsRandom};
use maktab_protocol::collab::{
    decode_frame, decode_frame_header, ActionSource, Codec, CollabError, Digest, EntityId,
    FrameBody, FrameKind, Intent, LocalOrigin, WireErrorCode, COLLAB_SCHEMA_VERSION,
};
use maktab_protocol::native::Locale;
use maktab_protocol::{ActorId, DocumentId, DocumentRole, HomeRegion, KeyId};
use maktab_sdk::collab::{ClientAction, SaveStatus, SyncClient};
use maktab_sdk::journal::sqlite::SqliteJournal;
use maktab_sdk::journal::{JournalCipherKey, JournalError, JournalScope};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use uuid::Uuid;

/// Most bytes the journal of one document may take.
const JOURNAL_QUOTA: u64 = 64 * 1024 * 1024;
/// Attribute that says which part of the file a node stands for.
const REFERENCE: &str = "ref";
const PARAGRAPH: &str = "paragraph";
const CELL: &str = "cell";
const INK: &str = "ink-stroke";
const STEP: &str = "studio-step";
/// A step that gives slides other numbers.
const SLIDE_STEP: &str = "studio-slides";
/// Attribute with the mark of the text that was in the document before somebody typed.
const BASE: &str = "base";

/// Whether the last edit is safe, in the words of the SDK.
#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record)]
pub struct SaveReport {
    /// Edits the home region does not have yet.
    pub outbox: u32,
    /// The home region has everything.
    pub synced: bool,
    pub label_en: String,
    pub label_ar: String,
}

/// What to do after a frame of the server.
#[derive(Clone, Debug, Default, Eq, PartialEq, uniffi::Record)]
pub struct SyncStep {
    /// Frames to send, in this order.
    pub send: Vec<Vec<u8>>,
    /// Close the socket.
    pub close: bool,
    /// It may be opened again after a pause.
    pub retry: bool,
    /// Close the transport, fetch and install this checkpoint before disconnecting the SDK.
    pub recovery: Option<SyncRecovery>,
}

fn journal_fault(error: &JournalError) -> MobileError {
    match error {
        JournalError::QuotaExhausted | JournalError::BudgetExceeded => MobileError::BudgetExceeded,
        // Another window writes to this document, or its history moved on.
        JournalError::LeaseConflict
        | JournalError::UndoStackEmpty
        | JournalError::UndoHistoryCleared
        | JournalError::UndoBlocked(_) => MobileError::Stale,
        JournalError::Revoked => MobileError::PermissionLost,
        // The journal opens only with the key that wrote it.
        JournalError::CorruptStorage | JournalError::CryptoFailed => MobileError::KeyLocked,
        JournalError::IoFailed => MobileError::Internal,
    }
}

fn sync_fault(error: &CollabError) -> MobileError {
    match error {
        CollabError::PermissionDenied => MobileError::PermissionLost,
        CollabError::BudgetExceeded => MobileError::BudgetExceeded,
        _ => MobileError::Internal,
    }
}

/// Which journal belongs to a document.
#[derive(Clone, Copy)]
pub(crate) struct Scope {
    pub(crate) document: DocumentId,
    pub(crate) account: ActorId,
    pub(crate) region: HomeRegion,
    /// SHA-256 of the file that the edits are made to.
    pub(crate) source: [u8; 32],
}

/// The last step that gave slides other numbers. `None`: the file as it was opened.
///
/// Paragraphs and slides are known by their number, and such a step gives the same number to
/// another one. So a number is only worth something together with the layout it was read on.
pub(crate) type Layout = Option<Uuid>;

/// A paragraph or a cell that somebody typed in.
pub(crate) struct SavedText {
    pub(crate) layout: Layout,
    pub(crate) target: EditTarget,
    pub(crate) text: String,
    /// Mark of the text that was there before. Only on a layout that a step made.
    pub(crate) base: Option<String>,
}

impl SavedText {
    /// What was typed there was taken back again.
    pub(crate) fn untouched(&self) -> bool {
        self.base.as_ref() == Some(&mark_of(&self.text))
    }
}

/// A pen stroke, on the slide that it was drawn on.
pub(crate) struct SavedInk {
    pub(crate) layout: Layout,
    pub(crate) surface: u32,
    pub(crate) id: Uuid,
    pub(crate) data: String,
}

pub(crate) struct SavedStep {
    pub(crate) id: Uuid,
    pub(crate) data: String,
    /// It makes a new [`Layout`].
    pub(crate) slides: bool,
}

/// What happens to the steps of a document together with its texts.
pub(crate) enum StepChange<'a> {
    Add {
        id: Uuid,
        data: &'a str,
        slides: bool,
    },
    Remove(Uuid),
}

#[derive(Clone)]
struct Node {
    reference: String,
    kind: String,
    text: String,
    base: Option<String>,
}

impl Node {
    fn layout(&self) -> Option<Layout> {
        Some(read(&self.reference)?.1)
    }

    fn typed(&self) -> Option<SavedText> {
        if !matches!(self.kind.as_str(), PARAGRAPH | CELL) {
            return None;
        }
        let (place, layout) = read(&self.reference)?;
        Some(SavedText {
            layout,
            target: target_of(place)?,
            text: self.text.clone(),
            base: self.base.clone(),
        })
    }

    fn drawn(&self) -> Option<(Layout, u32)> {
        if self.kind != INK {
            return None;
        }
        let (place, layout) = read(&self.reference)?;
        Some((layout, place.strip_prefix("i/")?.parse().ok()?))
    }

    /// The layout a step was made on, and its number.
    fn step(&self) -> Option<(Layout, u64)> {
        if !matches!(self.kind.as_str(), STEP | SLIDE_STEP) {
            return None;
        }
        let (place, layout) = read(&self.reference)?;
        Some((layout, place.strip_prefix("s/")?.parse().ok()?))
    }
}

pub(crate) struct OfflineStore {
    /// `None` only while it is being closed.
    client: Option<SyncClient<SqliteJournal>>,
    pending: Option<Pending>,
    ticket: u64,
    peers: PeerRegistry,
    scope: JournalScope,
    source: Digest,
    writer: Uuid,
    nodes: BTreeMap<EntityId, Node>,
}

fn reference_of(target: EditTarget) -> (String, &'static str) {
    match target {
        EditTarget::Paragraph { block } => (format!("p/{block}"), PARAGRAPH),
        EditTarget::Cell { sheet, row, col } => (format!("c/{sheet}/{row}/{col}"), CELL),
    }
}

fn target_of(reference: &str) -> Option<EditTarget> {
    let mut parts = reference.split('/');
    let kind = parts.next()?;
    let mut number = || parts.next()?.parse().ok();
    let target = match kind {
        "p" => EditTarget::Paragraph { block: number()? },
        "c" => EditTarget::Cell {
            sheet: number()?,
            row: number()?,
            col: number()?,
        },
        _ => return None,
    };
    parts.next().is_none().then_some(target)
}

/// The place that a reference names, and the layout on which it names it.
fn read(reference: &str) -> Option<(&str, Layout)> {
    match reference.split_once('@') {
        Some((place, layout)) => Some((place, Some(Uuid::parse_str(layout).ok()?))),
        None => Some((reference, None)),
    }
}

/// The reference that [`read`] reads. On the file as it was opened it is only the place, which
/// is the name that the other apps know.
fn write(place: &str, layout: Layout) -> String {
    layout.map_or_else(
        || place.to_owned(),
        |layout| format!("{place}@{}", layout.simple()),
    )
}

/// Tells whether a text is still the same one.
pub(crate) fn mark_of(text: &str) -> String {
    let digest = maktab_crypto::sha256(text.as_bytes());
    let bytes = digest.iter().take(8);
    let mark = bytes.fold(0u64, |mark, byte| (mark << 8) | u64::from(*byte));
    format!("{mark:016x}")
}

pub(crate) fn random_uuid() -> Result<Uuid, MobileError> {
    let random: [u8; 16] = random_array(&OsRandom).map_err(|_| MobileError::Internal)?;
    Ok(uuid::Builder::from_random_bytes(random).into_uuid())
}

impl OfflineStore {
    /// Open the journal at `path` and bring back what was written to it before.
    pub(crate) fn open(path: &Path, key: &[u8; 32], scope: Scope) -> Result<Self, MobileError> {
        let source = Digest(scope.source);
        let scope = JournalScope {
            account_id: scope.account,
            region: scope.region,
            doc_id: scope.document,
        };
        // The same for every start, so the journal knows its key by name.
        let cipher = JournalCipherKey::new(KeyId(scope.doc_id.0), *key);
        let journal = SqliteJournal::open(path, cipher, Arc::new(OsRandom), Some(JOURNAL_QUOTA))
            .map_err(|e| journal_fault(&e))?;
        let writer = random_uuid()?;
        let mut peers = PeerRegistry::new();
        let lease = peers
            .allocate_exclusive(scope.doc_id, "mobile")
            .map_err(|e| sync_fault(&e))?;
        let client = SyncClient::open(
            scope,
            Codec::LoroV1,
            COLLAB_SCHEMA_VERSION,
            1,
            source,
            1,
            1,
            writer,
            EngineCapabilities {
                loro_enabled: true,
                yrs_enabled: false,
            },
            lease,
            journal,
        )
        .map_err(|e| journal_fault(&e))?;
        let mut store = Self {
            client: Some(client),
            ticket: 0,
            pending: None,
            peers,
            scope,
            source,
            writer,
            nodes: BTreeMap::new(),
        };
        // Finish a reset interrupted between the two atomic journal transactions.
        // A conflict must not make the whole document impossible to open.
        // The SDK keeps the branch marked RecoveryRequired until replay commits.
        if store.resume_replay().is_err() {
            tracing::warn!(name: "sync.replay_pending", outbox = store.report().outbox);
        }
        store.refresh()?;
        Ok(store)
    }

    fn client(&mut self) -> Result<&mut SyncClient<SqliteJournal>, MobileError> {
        self.client.as_mut().ok_or(MobileError::Stale)
    }

    /// Read the live state again, after a start and after changes of others.
    fn refresh(&mut self) -> Result<(), MobileError> {
        let live = self.client()?.project_live().map_err(|e| sync_fault(&e))?;
        self.nodes = live
            .nodes
            .iter()
            .filter_map(|(id, node)| {
                let entry = Node {
                    reference: node.attrs.get(REFERENCE)?.clone(),
                    kind: node.node_kind.clone(),
                    text: live.plain_text(*id).unwrap_or_default(),
                    base: node.attrs.get(BASE).cloned(),
                };
                Some((*id, entry))
            })
            .collect();
        Ok(())
    }

    /// The paragraphs and cells that were typed in, on every layout.
    pub(crate) fn texts(&self) -> Vec<SavedText> {
        self.nodes.values().filter_map(Node::typed).collect()
    }

    /// The pen strokes, on every layout.
    pub(crate) fn strokes(&self) -> Vec<SavedInk> {
        self.nodes
            .iter()
            .filter_map(|(id, node)| {
                let (layout, surface) = node.drawn()?;
                Some(SavedInk {
                    layout,
                    surface,
                    id: id.0,
                    data: node.text.clone(),
                })
            })
            .collect()
    }

    /// Every step in the order in which it can be made again: those on a layout come before the
    /// one that makes the next layout. `true` when some have no place in it. They were made on a
    /// layout that was taken back, or somebody else changed the same slides first.
    pub(crate) fn steps(&self) -> (Vec<SavedStep>, bool) {
        let mut waiting: BTreeMap<Layout, Vec<_>> = BTreeMap::new();
        let mut left = 0usize;
        for (id, node) in &self.nodes {
            if let Some((layout, number)) = node.step() {
                waiting
                    .entry(layout)
                    .or_default()
                    .push((number, id.0, node));
                left += 1;
            }
        }
        let mut steps = Vec::with_capacity(left);
        let mut layout = None;
        while let Some(mut stage) = waiting.remove(&layout) {
            // All devices have to choose the same order, and the same next layout.
            stage.sort_unstable_by_key(|(number, id, _)| (*number, *id));
            let (slides, others): (Vec<_>, Vec<_>) = stage
                .into_iter()
                .partition(|(_, _, node)| node.kind == SLIDE_STEP);
            let next = slides.into_iter().next();
            layout = next.map(|(_, id, _)| id);
            steps.extend(
                others
                    .into_iter()
                    .chain(next)
                    .map(|(_, id, node)| SavedStep {
                        id,
                        data: node.text.clone(),
                        slides: node.kind == SLIDE_STEP,
                    }),
            );
        }
        let stray = steps.len() != left;
        (steps, stray)
    }

    fn commit(&mut self, intents: Vec<Intent>, source: ActionSource) -> Result<(), MobileError> {
        let (scope, writer) = (self.scope, self.writer);
        let action_group = random_uuid()?;
        let client = self.client()?;
        // A phone sleeps for hours between two edits. The lease is ours as long as nobody else
        // took it, and the write below fails if somebody did.
        let _renewed = client.journal_mut().renew_writer_lease(scope, writer);
        let origin = LocalOrigin {
            doc_id: scope.doc_id,
            account_id: scope.account_id,
            peer: client.peer(),
            action_group,
            source,
            role: DocumentRole::Editor,
        };
        client
            .apply_local_edit(origin, Intent::Compound(intents))
            .map_err(|e| journal_fault(&e))?;
        Ok(())
    }

    /// The change of one paragraph or cell from `before` to `after`, and its node after that.
    /// Nothing when the journal says so already.
    fn text_intents(
        &self,
        layout: Layout,
        target: EditTarget,
        before: &str,
        after: &str,
        intents: &mut Vec<Intent>,
    ) -> Option<(EntityId, Node)> {
        let old = intents.len();
        let (place, kind) = reference_of(target);
        let reference = write(&place, layout);
        let id = mint_entity_id(self.scope.doc_id, self.source, &reference);
        let mut base = layout.map(|_| mark_of(before));
        let live = match self.nodes.get(&id) {
            Some(node) => {
                if node.text == before {
                    base.clone_from(&node.base);
                } else if base != node.base {
                    // It was typed over a text that came from an earlier layout.
                    intents.push(Intent::SetAttr {
                        id,
                        key: BASE.into(),
                        value: base.clone(),
                    });
                }
                node.text.clone()
            }
            None => {
                let mut attrs = BTreeMap::from([(REFERENCE.into(), reference.clone())]);
                attrs.extend(base.iter().map(|base| (BASE.into(), base.clone())));
                intents.push(Intent::CreateNode {
                    id,
                    parent: None,
                    index: None,
                    node_kind: kind.into(),
                    attrs,
                });
                if !before.is_empty() {
                    intents.push(Intent::TextInsert {
                        target: id,
                        pos: 0,
                        text: before.into(),
                    });
                }
                before.to_owned()
            }
        };
        if let Some(change) = minimal_change(&live, after) {
            // The collaborative text counts characters, not UTF-16 units.
            let scalars = |utf16: u32| {
                scalar_boundaries(&live)
                    .iter()
                    .take_while(|(at, _)| *at < utf16)
                    .count() as u32
            };
            let start = scalars(change.start_utf16);
            let end = scalars(change.end_utf16);
            if end > start {
                intents.push(Intent::TextDelete {
                    target: id,
                    pos: start,
                    len: end - start,
                });
            }
            if !change.text.is_empty() {
                intents.push(Intent::TextInsert {
                    target: id,
                    pos: start,
                    text: change.text,
                });
            }
        }
        (intents.len() > old).then(|| {
            let node = Node {
                reference,
                kind: kind.into(),
                text: after.into(),
                base,
            };
            (id, node)
        })
    }

    /// Keep the change of one paragraph or cell from `before` to `after`.
    pub(crate) fn record_text(
        &mut self,
        layout: Layout,
        target: EditTarget,
        before: &str,
        after: &str,
        ime: bool,
    ) -> Result<(), MobileError> {
        let mut intents = Vec::new();
        let Some((id, node)) = self.text_intents(layout, target, before, after, &mut intents)
        else {
            return Ok(());
        };
        let source = if ime {
            ActionSource::ImeComposition
        } else {
            ActionSource::UserEdit
        };
        self.commit(intents, source)?;
        self.nodes.insert(id, node);
        Ok(())
    }

    /// Keep a step, or take one away, together with what it did to the texts that are known on
    /// this layout. All of it is kept, or nothing.
    pub(crate) fn record_step(
        &mut self,
        step: &StepChange<'_>,
        layout: Layout,
        texts: &[(EditTarget, String)],
    ) -> Result<(), MobileError> {
        let mut intents = Vec::new();
        let mut nodes = Vec::new();
        let mut gone = None;
        match *step {
            StepChange::Add { id, data, slides } => {
                let last = self.nodes.values().filter_map(Node::step);
                let last = last.map(|(_, number)| number).max();
                let number = last.map_or(0, |last| last.saturating_add(1));
                let node = Node {
                    reference: write(&format!("s/{number}"), layout),
                    kind: if slides { SLIDE_STEP } else { STEP }.into(),
                    text: data.to_owned(),
                    base: None,
                };
                let id = EntityId(id);
                intents.push(Intent::CreateNode {
                    id,
                    parent: None,
                    index: None,
                    node_kind: node.kind.clone(),
                    attrs: BTreeMap::from([(REFERENCE.into(), node.reference.clone())]),
                });
                intents.push(Intent::TextInsert {
                    target: id,
                    pos: 0,
                    text: node.text.clone(),
                });
                nodes.push((id, node));
            }
            StepChange::Remove(id) => {
                let id = EntityId(id);
                if !self.nodes.contains_key(&id) {
                    return Err(MobileError::Stale);
                }
                intents.push(Intent::DeleteNode { id });
                gone = Some(id);
            }
        }
        for (target, text) in texts {
            nodes.extend(self.text_intents(layout, *target, text, text, &mut intents));
        }
        self.commit(intents, ActionSource::UserEdit)?;
        if let Some(id) = gone {
            self.nodes.remove(&id);
        }
        self.nodes.extend(nodes);
        Ok(())
    }

    /// Take the step away that made the layout `id`, so that the layout before it, `to`, is the
    /// last one again. `carry` tells on which slide of `to` a pen stroke is then. Texts do not
    /// come along: nothing but this step may be left on the layout.
    pub(crate) fn take_back(
        &mut self,
        id: Uuid,
        to: Layout,
        carry: impl Fn(u32) -> u32,
    ) -> Result<(), MobileError> {
        let step = EntityId(id);
        if !self.nodes.contains_key(&step) {
            return Err(MobileError::Stale);
        }
        let mut intents = Vec::new();
        let mut nodes = Vec::new();
        let here = self.nodes.iter();
        for (at, node) in here.filter(|(_, node)| node.layout() == Some(Some(id))) {
            if let Some((_, surface)) = node.drawn() {
                let reference = write(&format!("i/{}", carry(surface)), to);
                intents.push(Intent::SetAttr {
                    id: *at,
                    key: REFERENCE.into(),
                    value: Some(reference.clone()),
                });
                let node = Node {
                    reference,
                    ..node.clone()
                };
                nodes.push((*at, node));
            } else if node.typed().is_none_or(|text| !text.untouched()) {
                return Err(MobileError::Stale);
            }
        }
        // Last, so that no stroke is without its layout when a large change comes in parts.
        intents.push(Intent::DeleteNode { id: step });
        self.commit(intents, ActionSource::UserEdit)?;
        self.nodes.remove(&step);
        self.nodes.extend(nodes);
        Ok(())
    }

    /// Keep a pen stroke. The number of the stroke makes a second call do nothing.
    pub(crate) fn record_ink(
        &mut self,
        layout: Layout,
        surface: u32,
        stroke: Uuid,
        data: &str,
    ) -> Result<(), MobileError> {
        let id = EntityId(stroke);
        if self.nodes.contains_key(&id) {
            return Ok(());
        }
        let reference = write(&format!("i/{surface}"), layout);
        let intents = vec![
            Intent::CreateNode {
                id,
                parent: None,
                index: None,
                node_kind: INK.into(),
                attrs: BTreeMap::from([(REFERENCE.into(), reference.clone())]),
            },
            Intent::TextInsert {
                target: id,
                pos: 0,
                text: data.into(),
            },
        ];
        self.commit(intents, ActionSource::UserEdit)?;
        let node = Node {
            reference,
            kind: INK.into(),
            text: data.into(),
            base: None,
        };
        self.nodes.insert(id, node);
        Ok(())
    }

    pub(crate) fn remove_ink(&mut self, stroke: Uuid) -> Result<(), MobileError> {
        let id = EntityId(stroke);
        if !self.nodes.contains_key(&id) {
            return Err(MobileError::Stale);
        }
        self.commit(vec![Intent::DeleteNode { id }], ActionSource::UserEdit)?;
        self.nodes.remove(&id);
        Ok(())
    }

    pub(crate) fn report(&self) -> SaveReport {
        let (status, outbox) = match &self.client {
            Some(client) => (client.save_status(), client.outbox().len()),
            None => (SaveStatus::SessionExpired, 0),
        };
        let label = status.label();
        SaveReport {
            outbox: u32::try_from(outbox).unwrap_or(u32::MAX),
            synced: status == SaveStatus::Synced,
            label_en: label.text(Locale::En).into(),
            label_ar: label.text(Locale::Ar).into(),
        }
    }

    /// The first frame of a new connection.
    pub(crate) fn connect(&mut self, now_ms: u64) -> Result<Vec<u8>, MobileError> {
        self.pending = None;
        if self.resume_replay()? {
            self.refresh()?;
        }
        self.client()?
            .begin_connect(now_ms, true)
            .map_err(|e| sync_fault(&e))
    }

    /// Take a frame of the server, and offer what waits as soon as the connection is live.
    pub(crate) fn receive(&mut self, frame: &[u8], now_ms: u64) -> Result<SyncStep, MobileError> {
        // No later frame may change the receipt query's ordered outbox prefix.
        if self.pending.is_some() {
            return Err(MobileError::Stale);
        }
        let header = decode_frame_header(frame).map_err(|_| MobileError::PermissionLost)?;
        if header.kind == FrameKind::Error {
            let error = decode_frame(frame, Some(self.scope.doc_id))
                .map_err(|_| MobileError::PermissionLost)?;
            if let FrameBody::Error(e) = error.body {
                if matches!(
                    e.code,
                    WireErrorCode::Denied
                        | WireErrorCode::Protected
                        | WireErrorCode::RegionMismatch
                        | WireErrorCode::ForeignClientId
                        | WireErrorCode::UpgradeRequired
                        | WireErrorCode::CodecMismatch
                        | WireErrorCode::InvalidFrame
                        | WireErrorCode::CorruptCheckpoint
                ) {
                    return Err(MobileError::PermissionLost);
                }
            }
        }
        // Revocation fences the journal. Never erase the encrypted outbox here.
        let actions = self
            .client()?
            .on_server_binary(frame, now_ms, false)
            .map_err(|e| journal_fault(&e))?;
        let step = self.step(actions)?;
        self.refresh()?;
        Ok(step)
    }

    fn step(&mut self, actions: Vec<ClientAction>) -> Result<SyncStep, MobileError> {
        let mut step = SyncStep::default();
        for action in actions {
            match action {
                ClientAction::SendBinary(frame) => step.send.push(frame),
                ClientAction::FetchSnapshot(snapshot) => {
                    step.recovery = Some(self.prepare(Pending::Snapshot(snapshot))?);
                }
                ClientAction::EpochResetRequired(reset) => {
                    let count = self.client()?.outbox().len();
                    step.recovery = Some(self.prepare(Pending::Reset(reset, count))?);
                }
                ClientAction::CloseSocket { retryable: false } => {
                    return Err(MobileError::PermissionLost)
                }
                ClientAction::CloseSocket { retryable: true } => {
                    step.close = true;
                    step.retry = true;
                }
            }
        }
        if !step.close && self.pending.is_none() {
            step.send.extend(
                self.client()?
                    .flush_pending_offers()
                    .map_err(|e| sync_fault(&e))?,
            );
        }
        Ok(step)
    }

    pub(crate) fn tick(&mut self, now_ms: u64) -> Result<SyncStep, MobileError> {
        let actions = self.client()?.on_timer(now_ms);
        self.step(actions)
    }

    pub(crate) fn disconnect(&mut self) {
        self.pending = None;
        if let Some(client) = &mut self.client {
            client.on_disconnect();
        }
    }
}

impl Drop for OfflineStore {
    fn drop(&mut self) {
        if let Some(client) = self.client.take() {
            // Gives the writer lease back, so the next start need not wait for it.
            let _journal = client.close(&mut self.peers);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn references_name_exactly_one_place() {
        for target in [
            EditTarget::Paragraph { block: 12 },
            EditTarget::Cell {
                sheet: 1,
                row: 40,
                col: 3,
            },
        ] {
            assert_eq!(target_of(&reference_of(target).0), Some(target));
        }
        for wrong in ["", "p", "p/x", "p/1/2", "c/1/2", "i/1", "c/1/2/3/4"] {
            assert_eq!(target_of(wrong), None, "{wrong}");
        }
    }
}
