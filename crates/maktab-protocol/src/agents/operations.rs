//! The fifteen operations over one document. The local app and the regional server both run
//! this code, so an agent gets the same answers from both.
use super::{
    agent_turns, current_place, outside_changes, plan_undo, undone_lsns, AgentError,
    AgentErrorCode, AgentGrantMode, AgentMark, AgentTool, ChangeEffect, ChangeKind, CommentTarget,
    ContentMutation, DocumentSeed, HistoryEntry, JadawelMutation, JadawelStyleTarget, JournalStep,
    LoopPause, NososMutation, NososStyleTarget, PartRange, PreservedHumanEdit, RevertStep,
    ReviewState, ReviewThread, RosoomMutation, RosoomStyleTarget, Shara2e7Mutation,
    Shara2e7StyleTarget, Shift, StylePatch, SuggestionRecord, SuggestionState, TargetPath,
    UndoScope, UnitDigest, UnitIndex, UntrustedContent, WathaeqMutation, WathaeqStyleTarget,
    AGENT_LOOP_TURNS, MAX_AGENT_HITS, MAX_AGENT_ITEMS, MAX_AGENT_TEXT_BYTES,
};
use crate::{
    auth::UnixTime,
    comments::{
        Affinity, Anchor, AnchorState, Binding, Comment, CommentBody, CommentThread, DiagramTarget,
        MentionSpan, StickyIndex,
    },
    drive::{Revision, VersionId},
    ActorId, AppType, DocumentId,
};
use alloc::{
    borrow::ToOwned,
    boxed::Box,
    format,
    string::{String, ToString},
    vec::Vec,
};
use core::fmt;
use serde::{Deserialize, Deserializer, Serialize};
use uuid::Uuid;

type Reply<T> = Result<T, AgentError>;

/// One place of a document, as an agent reads it.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct DocumentItem {
    pub target: TargetPath,
    /// `paragraph`, `heading`, `table`, `cell`, `sheet`, `slide`, `shape`, `notes`, `page`,
    /// `node`, `edge` or `annotation`.
    pub kind: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
    /// Heading level, or 0.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub level: u8,
    /// The id to use in edits: shapes, nodes, edges and annotations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<u64>,
    /// Rows and columns, or width and height.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<(f32, f32)>,
    /// Left, top, width and height.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bounds: Option<[f32; 4]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub formula: Option<String>,
    /// The ids of the nodes a connector joins.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub joins: Vec<u64>,
}

fn is_zero(level: &u8) -> bool {
    *level == 0
}

impl DocumentItem {
    pub fn new(target: TargetPath, kind: &str, text: impl Into<String>) -> Self {
        Self {
            target,
            kind: kind.to_owned(),
            text: text.into(),
            level: 0,
            id: None,
            size: None,
            bounds: None,
            formula: None,
            joins: Vec::new(),
        }
    }
}

impl fmt::Debug for DocumentItem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "DocumentItem({} {})", self.kind, self.target)
    }
}

/// One search result. `start_char` and `end_char` count the characters of the place's text.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchHit {
    pub target: TargetPath,
    pub start_char: u32,
    pub end_char: u32,
    pub snippet: String,
}

impl fmt::Debug for SearchHit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SearchHit({})", self.target)
    }
}

/// What one edit did to one place.
#[derive(Clone)]
pub struct UnitChange {
    pub target: TargetPath,
    pub span: u32,
    pub effect: ChangeEffect,
    pub also: Vec<TargetPath>,
    pub shifts: Vec<Shift>,
    pub before: Option<String>,
}

impl UnitChange {
    pub const fn new(target: TargetPath, effect: ChangeEffect) -> Self {
        Self {
            target,
            span: 1,
            effect,
            also: Vec::new(),
            shifts: Vec::new(),
            before: None,
        }
    }

    fn can_be_undone(&self) -> bool {
        match self.effect {
            ChangeEffect::Changed => self.before.is_some(),
            ChangeEffect::Removed => self.before.is_some() && !self.shifts.is_empty(),
            ChangeEffect::Created | ChangeEffect::Reordered => !self.shifts.is_empty(),
            ChangeEffect::Noted => false,
        }
    }

    #[must_use]
    pub fn with_before(mut self, before: String) -> Self {
        self.before = Some(before);
        self
    }

    /// Record that the change added or removed its `span` places.
    #[must_use]
    pub fn moving(mut self, span: u32) -> Self {
        self.span = span;
        if let Some((axis, at)) = self.target.last() {
            let (removed, inserted) = match self.effect {
                ChangeEffect::Created => (0, span),
                ChangeEffect::Removed => (span, 0),
                _ => return self,
            };
            self.shifts.push(Shift::splice(
                self.target.parent(),
                axis,
                at,
                removed,
                inserted,
            ));
        }
        self
    }
}

/// The new bytes of a document and what changed in it.
pub struct EngineEdit {
    pub bytes: Vec<u8>,
    pub changes: Vec<UnitChange>,
    /// The previous formatting of the first place, after a style change.
    pub before_style: Option<StylePatch>,
}

/// The five document engines, over byte buffers.
pub trait DocumentEngine {
    /// A typed adapter for a non-default container. Existing hosts can decline conversions.
    fn for_format(&self, _format: &'static str) -> Option<Box<dyn DocumentEngine>> {
        None
    }
    fn create(&self, seed: &DocumentSeed) -> Reply<Vec<u8>>;
    fn outline(&self, app: AppType, bytes: &[u8]) -> Reply<Vec<DocumentItem>>;
    /// Places outside the document are left out.
    fn read(&self, app: AppType, bytes: &[u8], part: &PartRange) -> Reply<Vec<DocumentItem>>;
    fn search(
        &self,
        app: AppType,
        bytes: &[u8],
        query: &str,
        limit: usize,
    ) -> Reply<Vec<SearchHit>>;
    fn change(&self, app: AppType, bytes: &[u8], change: &ContentMutation) -> Reply<EngineEdit>;
    fn style(&self, app: AppType, bytes: &[u8], style: &StylePatch) -> Reply<EngineEdit>;
    fn revert(&self, app: AppType, bytes: &[u8], steps: &[RevertStep]) -> Reply<Vec<u8>>;
    /// The place of a comment target, if it exists.
    fn locate(&self, app: AppType, bytes: &[u8], target: &CommentTarget) -> Reply<TargetPath>;
    /// A digest of every place, or `None` when there are too many.
    fn units(&self, app: AppType, bytes: &[u8]) -> Reply<Option<Vec<UnitDigest>>>;
}

/// What the core needs from its host.
pub trait AgentRuntime {
    fn now(&self) -> UnixTime;
    fn new_id(&self) -> Reply<Uuid>;
    fn sha256(&self, bytes: &[u8]) -> [u8; 32];
}

/// Who is asking, after the host checked the grant and the person's live role.
#[derive(Clone, Copy)]
pub struct AgentContext<'a> {
    pub agent_id: ActorId,
    pub agent_name: &'a str,
    pub person_id: ActorId,
    /// `min(grant, live role)`.
    pub mode: AgentGrantMode,
    /// Whether the person may see this document's history.
    pub history: bool,
    /// Keep a digest of every place, to notice later changes from other programs.
    pub track_units: bool,
}

/// A document as the host loaded it.
#[derive(Clone, Copy)]
pub struct OpenDocument<'a> {
    pub id: DocumentId,
    pub app: AppType,
    pub bytes: &'a [u8],
    pub state: &'a ReviewState,
}

/// What the host must store, all of it or nothing.
#[derive(Default)]
pub struct Commit {
    pub bytes: Option<Vec<u8>>,
    pub steps: Vec<JournalStep>,
    pub pause: Option<LoopPause>,
    pub index: Option<UnitIndex>,
}

impl Commit {
    pub fn is_empty(&self) -> bool {
        self.bytes.is_none() && self.steps.is_empty() && self.pause.is_none()
    }

    /// Bring a record up to date with this commit.
    pub fn apply_to(self, state: &mut ReviewState) {
        for step in self.steps {
            state.absorb(step);
        }
        if self.pause.is_some() {
            state.pause = self.pause;
        }
        if self.index.is_some() {
            state.index = self.index;
        }
    }
}

macro_rules! arguments {
    ($($(#[$meta:meta])* pub struct $name:ident {
        $($(#[$fmeta:meta])* $field:ident: $ty:ty),* $(,)?
    })+) => {$(
        $(#[$meta])*
        #[derive(Clone, Serialize, Deserialize)]
        #[serde(deny_unknown_fields)]
        pub struct $name {
            $($(#[$fmeta])* pub $field: $ty,)*
        }
    )+};
}

arguments! {
    pub struct ListDocuments {
        #[serde(default)]
        app: Option<AppType>,
    }
    pub struct CreateDocument {
        /// The name without a file ending.
        title: String,
        seed: DocumentSeed,
        #[serde(default,skip_serializing_if="Option::is_none")]
        format: Option<String>,
    }
    pub struct ReadOutline { document_id: DocumentId }
    pub struct ReadPart { document_id: DocumentId, part: PartRange }
    pub struct SearchDocument {
        document_id: DocumentId,
        query: String,
        #[serde(default)]
        limit: Option<u32>,
    }
    pub struct ApplyChange {
        document_id: DocumentId,
        expected_revision: String,
        change: ContentMutation,
    }
    /// Exactly one of `change` and `style`.
    pub struct SuggestChange {
        document_id: DocumentId,
        expected_revision: String,
        #[serde(default)]
        change: Option<ContentMutation>,
        #[serde(default)]
        style: Option<StylePatch>,
        #[serde(default)]
        note: Option<String>,
    }
    pub struct ListSuggestions { document_id: DocumentId }
    pub struct ApplyStyle {
        document_id: DocumentId,
        expected_revision: String,
        style: StylePatch,
    }
    pub struct ListComments { document_id: DocumentId }
    pub struct AddComment {
        document_id: DocumentId,
        target: CommentTarget,
        body: String,
        #[serde(default)]
        mentions: Vec<MentionSpan>,
    }
    pub struct ReplyComment {
        document_id: DocumentId,
        thread_id: Uuid,
        body: String,
        #[serde(default)]
        mentions: Vec<MentionSpan>,
    }
    pub struct ResolveComment {
        document_id: DocumentId,
        thread_id: Uuid,
        expected_thread_revision: i64,
        resolved: bool,
    }
    pub struct ReadHistory {
        document_id: DocumentId,
        #[serde(default)]
        limit: Option<u32>,
        /// Only changes before this one.
        #[serde(default)]
        before_lsn: Option<u64>,
    }
    pub struct UndoAgentChanges {
        document_id: DocumentId,
        #[serde(default)]
        action_group: Option<Uuid>,
        #[serde(default)]
        since_lsn: Option<u64>,
    }
}

macro_rules! calls {
    ($($name:ident = $code:literal),+ $(,)?) => {
        /// One request. On the wire it is a tool name with its arguments.
        #[derive(Clone, Serialize, Deserialize)]
        #[serde(tag = "name", content = "arguments")]
        pub enum AgentCall {
            $(#[serde(rename = $code)] $name($name),)+
        }

        impl AgentCall {
            pub const fn tool(&self) -> AgentTool {
                match self {
                    $(Self::$name(_) => AgentTool::$name,)+
                }
            }
        }

        impl AgentTool {
            /// Read the arguments of this tool.
            pub fn read_call<'de, D: Deserializer<'de>>(
                self,
                arguments: D,
            ) -> Result<AgentCall, D::Error> {
                match self {
                    $(Self::$name => $name::deserialize(arguments).map(AgentCall::$name),)+
                }
            }
        }

        $(impl From<$name> for AgentCall {
            fn from(arguments: $name) -> Self {
                Self::$name(arguments)
            }
        })+
    };
}

calls! {
    ListDocuments = "list_documents",
    CreateDocument = "create_document",
    ReadOutline = "read_outline",
    ReadPart = "read_part",
    SearchDocument = "search_document",
    ApplyChange = "apply_change",
    SuggestChange = "suggest_change",
    ListSuggestions = "list_suggestions",
    ApplyStyle = "apply_style",
    ListComments = "list_comments",
    AddComment = "add_comment",
    ReplyComment = "reply_comment",
    ResolveComment = "resolve_comment",
    ReadHistory = "read_history",
    UndoAgentChanges = "undo_agent_changes",
}

impl AgentCall {
    /// The document the call is about. Listing and creating have none.
    pub const fn document(&self) -> Option<DocumentId> {
        Some(match self {
            Self::ListDocuments(_) | Self::CreateDocument(_) => return None,
            Self::ReadOutline(call) => call.document_id,
            Self::ReadPart(call) => call.document_id,
            Self::SearchDocument(call) => call.document_id,
            Self::ApplyChange(call) => call.document_id,
            Self::SuggestChange(call) => call.document_id,
            Self::ListSuggestions(call) => call.document_id,
            Self::ApplyStyle(call) => call.document_id,
            Self::ListComments(call) => call.document_id,
            Self::AddComment(call) => call.document_id,
            Self::ReplyComment(call) => call.document_id,
            Self::ResolveComment(call) => call.document_id,
            Self::ReadHistory(call) => call.document_id,
            Self::UndoAgentChanges(call) => call.document_id,
        })
    }

    /// People the call mentions. The host checks that they can already open the document.
    pub fn mentions(&self) -> &[MentionSpan] {
        match self {
            Self::AddComment(call) => &call.mentions,
            Self::ReplyComment(call) => &call.mentions,
            _ => &[],
        }
    }
}

impl fmt::Debug for AgentCall {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "AgentCall({})", self.tool())
    }
}

/// One granted document in a list.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct DocumentSummary {
    pub document_id: DocumentId,
    pub app: AppType,
    pub title: String,
    pub revision: String,
    pub mode: AgentGrantMode,
}

/// The result of a write.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct ChangeResult {
    pub document_id: DocumentId,
    pub revision: String,
    pub action_group: Uuid,
    pub changed: Vec<TargetPath>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_style: Option<StylePatch>,
    /// Both agents are paused on this document from now on.
    #[serde(default, skip_serializing_if = "core::ops::Not::not")]
    pub paused: bool,
}

/// A comment as an agent reads it.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct CommentView {
    pub comment_id: Uuid,
    pub author_id: ActorId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<ActorId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_name: Option<String>,
    pub body: String,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct ThreadView {
    pub thread_id: Uuid,
    pub revision: i64,
    /// Where the thread is now. An orphaned thread keeps its last known place.
    pub target: TargetPath,
    pub anchor: Anchor,
    pub anchor_state: AnchorState,
    pub resolved: bool,
    /// Whether this agent opened the thread.
    pub own: bool,
    pub comments: Vec<CommentView>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct SuggestionView {
    #[serde(flatten)]
    pub suggestion: SuggestionRecord,
    /// The document changed since the suggestion was written.
    pub outdated: bool,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct HistoryRow {
    pub lsn: u64,
    pub kind: ChangeKind,
    pub summary: String,
    pub target: TargetPath,
    pub action_group: Uuid,
    pub actor_id: ActorId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<ActorId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caused_by_lsn: Option<u64>,
    pub undone: bool,
    pub at: UnixTime,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UndoAgentResult {
    pub undone_count: u32,
    pub preserved_human_targets: Vec<PreservedHumanEdit>,
    pub new_revision: String,
    pub message_en: String,
    pub message_ar: String,
}

/// The answer to one call.
#[derive(Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum AgentReply {
    Documents(UntrustedContent<Vec<DocumentSummary>>),
    Items(UntrustedContent<Vec<DocumentItem>>),
    Hits(UntrustedContent<Vec<SearchHit>>),
    Changed(ChangeResult),
    Suggestion(Box<UntrustedContent<SuggestionView>>),
    Suggestions(UntrustedContent<Vec<SuggestionView>>),
    Thread(UntrustedContent<ThreadView>),
    Threads(UntrustedContent<Vec<ThreadView>>),
    History(UntrustedContent<Vec<HistoryRow>>),
    Undone(UndoAgentResult),
}

impl fmt::Debug for AgentReply {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AgentReply([REDACTED])")
    }
}

/// Lowercase hexadecimal text.
pub fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(char::from(DIGITS[usize::from(byte >> 4)]));
        out.push(char::from(DIGITS[usize::from(byte & 0x0f)]));
    }
    out
}

/// The revision an agent names in its next write.
pub fn revision_of(runtime: &dyn AgentRuntime, bytes: &[u8], state: &ReviewState) -> String {
    format!("{}:{}", hex(&runtime.sha256(bytes)), state.seq())
}

impl CreateDocument {
    pub fn extension(&self) -> Reply<&'static str> {
        let Some(ext) = self.format.as_deref() else {
            return Ok(self.seed.extension());
        };
        file_extension(self.seed.app(), ext).ok_or_else(|| AgentErrorCode::InvalidRequest.into())
    }
}

/// A local agent never selects a path using untrusted format text.
pub fn file_extension(app: AppType, extension: &str) -> Option<&'static str> {
    use crate::web::LocalFormat;
    let format = LocalFormat::from_extension(extension)?;
    if format.engine().to_app_type() != app
        || matches!(
            format,
            LocalFormat::Xfdf | LocalFormat::MaktabDiagram | LocalFormat::Fodg
        )
    {
        return None;
    }
    Some(format.extension())
}

/// The record of a new document, with its first entry.
pub fn created(
    engine: &dyn DocumentEngine,
    runtime: &dyn AgentRuntime,
    ctx: &AgentContext<'_>,
    seed: &DocumentSeed,
) -> Reply<(Vec<u8>, ReviewState)> {
    let bytes = engine.create(seed)?;
    let mut state = ReviewState::default();
    let mut entry = entry(runtime, ctx, 1, runtime.new_id()?, ChangeKind::Create);
    entry.effect = ChangeEffect::Created;
    state.absorb(JournalStep::plain(entry));
    if ctx.track_units {
        state.index = Some(index_of(engine, runtime, seed.app(), &bytes)?);
    }
    Ok((bytes, state))
}

/// Digest every place of a file.
pub fn index_of(
    engine: &dyn DocumentEngine,
    runtime: &dyn AgentRuntime,
    app: AppType,
    bytes: &[u8],
) -> Reply<UnitIndex> {
    let units = engine.units(app, bytes)?;
    Ok(UnitIndex {
        digest: hex(&runtime.sha256(bytes)),
        complete: units.is_some(),
        units: units.unwrap_or_default(),
    })
}

fn entry(
    runtime: &dyn AgentRuntime,
    ctx: &AgentContext<'_>,
    lsn: u64,
    action_group: Uuid,
    kind: ChangeKind,
) -> HistoryEntry {
    HistoryEntry {
        kind,
        agent_id: Some(ctx.agent_id),
        agent_name: Some(ctx.agent_name.to_owned()),
        ..HistoryEntry::by_person(
            lsn,
            action_group,
            ctx.person_id,
            TargetPath::ROOT,
            ChangeEffect::Noted,
            runtime.now(),
        )
    }
}

struct Run<'a> {
    engine: &'a dyn DocumentEngine,
    runtime: &'a dyn AgentRuntime,
    ctx: &'a AgentContext<'a>,
    doc: &'a OpenDocument<'a>,
    /// The record, including changes other programs made since the last entry.
    state: ReviewState,
    revision: String,
    commit: Commit,
}

/// Run one call on one open document.
///
/// The host stores the returned commit in one step. After an error it is empty.
pub fn execute(
    engine: &dyn DocumentEngine,
    runtime: &dyn AgentRuntime,
    ctx: &AgentContext<'_>,
    doc: &OpenDocument<'_>,
    call: &AgentCall,
) -> (Reply<AgentReply>, Commit) {
    if ctx.mode < call.tool().required_mode() {
        return (Err(AgentErrorCode::Forbidden.into()), Commit::default());
    }
    if call.document() != Some(doc.id) {
        return (Err(AgentErrorCode::NotFound.into()), Commit::default());
    }
    let mut run = Run {
        engine,
        runtime,
        ctx,
        doc,
        state: doc.state.clone(),
        revision: revision_of(runtime, doc.bytes, doc.state),
        commit: Commit::default(),
    };
    match run.notice_outside_changes().and_then(|()| run.call(call)) {
        Ok(reply) => {
            if !call.tool().writes() {
                // Reading never writes. The next change records what was noticed.
                run.commit = Commit::default();
            }
            (Ok(reply), run.commit)
        }
        Err(error) => (Err(error), Commit::default()),
    }
}

impl Run<'_> {
    fn call(&mut self, call: &AgentCall) -> Reply<AgentReply> {
        let paused = self
            .state
            .pause
            .as_ref()
            .is_some_and(|pause| pause.agents.contains(&self.ctx.agent_id));
        if paused && call.tool().writes() {
            return Err(AgentErrorCode::AgentLoopPaused.into());
        }
        let (app, bytes) = (self.doc.app, self.doc.bytes);
        match call {
            AgentCall::ListDocuments(_) | AgentCall::CreateDocument(_) => {
                Err(AgentErrorCode::InvalidRequest.into())
            }
            AgentCall::ReadOutline(_) => {
                let mut items = self.engine.outline(app, bytes)?;
                items.truncate(MAX_AGENT_ITEMS);
                Ok(AgentReply::Items(self.untrusted(items)))
            }
            AgentCall::ReadPart(call) => {
                let mut items = self.engine.read(app, bytes, &call.part)?;
                items.truncate(MAX_AGENT_ITEMS);
                Ok(AgentReply::Items(self.untrusted(items)))
            }
            AgentCall::SearchDocument(call) => self.search(call),
            AgentCall::ApplyChange(call) => {
                self.expect(&call.expected_revision, &part_of_change(&call.change))?;
                self.same_app(call.change.app())?;
                call.change.validate()?;
                let edit = self.engine.change(app, bytes, &call.change)?;
                self.write(ChangeKind::Content, edit)
            }
            AgentCall::ApplyStyle(call) => {
                self.expect(&call.expected_revision, &part_of_style(&call.style))?;
                self.same_app(call.style.app())?;
                call.style.validate()?;
                let edit = self.engine.style(app, bytes, &call.style)?;
                self.write(ChangeKind::Style, edit)
            }
            AgentCall::SuggestChange(call) => self.suggest(call),
            AgentCall::ListSuggestions(_) => {
                let list = self.state.suggestions.iter();
                let list = list.map(|s| self.suggestion_view(s)).collect();
                Ok(AgentReply::Suggestions(self.untrusted(list)))
            }
            AgentCall::ListComments(_) => {
                let list = self.state.threads.iter();
                let list = list.map(|t| self.thread_view(t)).collect();
                Ok(AgentReply::Threads(self.untrusted(list)))
            }
            AgentCall::AddComment(call) => self.add_comment(call),
            AgentCall::ReplyComment(call) => self.reply(call),
            AgentCall::ResolveComment(call) => self.resolve(call),
            AgentCall::ReadHistory(call) => self.history(call),
            AgentCall::UndoAgentChanges(call) => self.undo(call),
        }
    }

    fn untrusted<T>(&self, data: T) -> UntrustedContent<T> {
        UntrustedContent::new(self.revision.clone(), data)
    }

    fn next_lsn(&self) -> u64 {
        self.state.seq() + 1
    }

    fn record(&mut self, step: JournalStep) {
        self.state.absorb(step.clone());
        self.commit.steps.push(step);
    }

    /// Record what other programs or people did to the file since the last entry.
    fn notice_outside_changes(&mut self) -> Reply<()> {
        let Some(index) = self.state.index.clone() else {
            return Ok(());
        };
        let (app, bytes) = (self.doc.app, self.doc.bytes);
        if index.digest == hex(&self.runtime.sha256(bytes)) {
            return Ok(());
        }
        let current = index_of(self.engine, self.runtime, app, bytes)?;
        let group = self.runtime.new_id()?;
        for change in outside_changes(&index, &current) {
            let mut entry = HistoryEntry::by_person(
                self.next_lsn(),
                group,
                self.ctx.person_id,
                change.target,
                change.effect,
                self.runtime.now(),
            );
            entry.also = change.also;
            entry.shifts = change.shifts;
            self.record(JournalStep::plain(entry));
        }
        self.state.index = Some(current.clone());
        self.commit.index = Some(current);
        Ok(())
    }

    /// Refuse a write that is based on old content, and send the current content back. New
    /// comments and suggestions alone don't make content old.
    fn expect(&self, expected: &str, part: &PartRange) -> Reply<()> {
        if revision_digest(expected) == revision_digest(&self.revision) {
            return Ok(());
        }
        let (app, bytes) = (self.doc.app, self.doc.bytes);
        let mut items = self
            .engine
            .read(app, bytes, part)
            .ok()
            .filter(|items| !items.is_empty())
            .map_or_else(|| self.engine.outline(app, bytes), Ok)?;
        items.truncate(200);
        let mut error = AgentError::new(AgentErrorCode::RevisionConflict);
        error.current = Some(Box::new(self.untrusted(items)));
        Err(error)
    }

    fn same_app(&self, app: AppType) -> Reply<()> {
        if app == self.doc.app {
            Ok(())
        } else {
            Err(AgentError::hinted(
                AgentErrorCode::InvalidRequest,
                "the change is for another app",
            ))
        }
    }

    fn search(&self, call: &SearchDocument) -> Reply<AgentReply> {
        if call.query.trim().is_empty() || call.query.len() > 1024 {
            return Err(AgentError::hinted(
                AgentErrorCode::InvalidRequest,
                "the search text is empty or too long",
            ));
        }
        let limit = call.limit.map_or(50, |limit| limit as usize);
        let limit = limit.clamp(1, MAX_AGENT_HITS);
        let mut hits = self
            .engine
            .search(self.doc.app, self.doc.bytes, &call.query, limit)?;
        hits.truncate(limit);
        Ok(AgentReply::Hits(self.untrusted(hits)))
    }

    /// The last change on a place, when another agent made it.
    fn cause(&self, target: &TargetPath) -> (Option<u64>, Option<ActorId>) {
        let last = self
            .state
            .journal
            .iter()
            .rev()
            .find(|e| e.kind != ChangeKind::Undo && e.target.overlaps(e.span, target, 1));
        match last.map(|e| (e.lsn, e.agent_id)) {
            Some((lsn, Some(agent))) if agent != self.ctx.agent_id => (Some(lsn), Some(agent)),
            _ => (None, None),
        }
    }

    fn write(&mut self, kind: ChangeKind, edit: EngineEdit) -> Reply<AgentReply> {
        if edit.changes.is_empty() {
            return Err(AgentError::hinted(
                AgentErrorCode::InvalidRequest,
                "nothing would change",
            ));
        }
        if !edit.changes.iter().all(UnitChange::can_be_undone) {
            return Err(AgentErrorCode::NotReversible.into());
        }
        let action_group = self.runtime.new_id()?;
        let mut changed = Vec::new();
        for change in edit.changes {
            let (caused_by_lsn, caused_by_agent_id) = self.cause(&change.target);
            if changed.len() < 100 {
                changed.push(change.target.clone());
            }
            let entry = HistoryEntry {
                target: change.target,
                span: change.span,
                effect: change.effect,
                also: change.also,
                shifts: change.shifts,
                before: change.before,
                caused_by_lsn,
                caused_by_agent_id,
                ..entry(self.runtime, self.ctx, self.next_lsn(), action_group, kind)
            };
            self.record(JournalStep::plain(entry));
        }
        let revision = self.store_bytes(edit.bytes)?;
        let paused = self.check_loop(&changed);
        Ok(AgentReply::Changed(ChangeResult {
            document_id: self.doc.id,
            revision,
            action_group,
            changed,
            before_style: edit.before_style,
            paused,
        }))
    }

    fn store_bytes(&mut self, bytes: Vec<u8>) -> Reply<String> {
        if self.ctx.track_units {
            let index = index_of(self.engine, self.runtime, self.doc.app, &bytes)?;
            self.commit.index = Some(index);
        }
        let revision = revision_of(self.runtime, &bytes, &self.state);
        self.commit.bytes = Some(bytes);
        Ok(revision)
    }

    /// Pause agents that keep answering each other on one place.
    fn check_loop(&mut self, targets: &[TargetPath]) -> bool {
        for target in targets {
            let (turns, agents) = agent_turns(&self.state.journal, target, self.state.resumed_lsn);
            if turns >= AGENT_LOOP_TURNS {
                let pause = LoopPause {
                    agents: agents.into_iter().collect(),
                    target: target.clone(),
                    at_lsn: self.state.seq(),
                };
                tracing::warn!(
                    name: "agent.loop.pause",
                    doc_id = self.doc.id.0.as_u128(),
                    agents = pause.agents.len() as u64,
                    "agents paused"
                );
                self.state.pause = Some(pause.clone());
                self.commit.pause = Some(pause);
                return true;
            }
        }
        false
    }

    fn suggestion_view(&self, suggestion: &SuggestionRecord) -> SuggestionView {
        SuggestionView {
            outdated: suggestion.state == SuggestionState::Pending
                && revision_digest(&suggestion.base_revision) != revision_digest(&self.revision),
            suggestion: suggestion.clone(),
        }
    }

    fn suggest(&mut self, call: &SuggestChange) -> Reply<AgentReply> {
        let (part, app) = match (&call.change, &call.style) {
            (Some(change), None) => (part_of_change(change), change.app()),
            (None, Some(style)) => (part_of_style(style), style.app()),
            _ => {
                return Err(AgentError::hinted(
                    AgentErrorCode::InvalidRequest,
                    "send either a change or a style",
                ))
            }
        };
        self.expect(&call.expected_revision, &part)?;
        self.same_app(app)?;
        if call.note.as_ref().is_some_and(|note| note.len() > 8192) {
            return Err(AgentErrorCode::TooLarge.into());
        }
        // Try it on a copy, so a person is never offered a change that can't be applied.
        let (app, bytes) = (self.doc.app, self.doc.bytes);
        let edit = match (&call.change, &call.style) {
            (Some(change), _) => {
                change.validate()?;
                self.engine.change(app, bytes, change)?
            }
            (None, Some(style)) => {
                style.validate()?;
                self.engine.style(app, bytes, style)?
            }
            (None, None) => return Err(AgentErrorCode::InvalidRequest.into()),
        };
        let mut entry = entry(
            self.runtime,
            self.ctx,
            self.next_lsn(),
            self.runtime.new_id()?,
            ChangeKind::Suggestion,
        );
        if let Some(first) = edit.changes.first() {
            entry.target = first.target.clone();
            (entry.caused_by_lsn, entry.caused_by_agent_id) = self.cause(&first.target);
        }
        let suggestion = SuggestionRecord {
            suggestion_id: self.runtime.new_id()?,
            author_id: self.ctx.person_id,
            agent_id: Some(self.ctx.agent_id),
            agent_name: Some(self.ctx.agent_name.to_owned()),
            state: SuggestionState::Pending,
            base_revision: call.expected_revision.clone(),
            lsn: entry.lsn,
            change: call.change.clone(),
            style: call.style.clone(),
            note: call.note.clone(),
            at: self.runtime.now(),
        };
        let target = entry.target.clone();
        self.record(JournalStep {
            suggestion: Some(suggestion.clone()),
            ..JournalStep::plain(entry)
        });
        self.check_loop(&[target]);
        self.revision = revision_of(self.runtime, self.doc.bytes, &self.state);
        let view = self.suggestion_view(&suggestion);
        Ok(AgentReply::Suggestion(Box::new(self.untrusted(view))))
    }

    fn thread_view(&self, review: &ReviewThread) -> ThreadView {
        let place = current_place(&self.state.journal, &review.target, review.lsn);
        let agent = |id: Uuid| review.agents.iter().find(|mark| mark.comment_id == id);
        ThreadView {
            thread_id: review.thread.thread_id,
            revision: review.thread.revision.value(),
            anchor: review.thread.binding.anchor.clone(),
            anchor_state: if place.is_some() {
                review.thread.anchor_state
            } else {
                AnchorState::Orphaned
            },
            target: place.unwrap_or_else(|| review.target.clone()),
            resolved: review.thread.resolved_by.is_some(),
            own: review.opened_by_agent == Some(self.ctx.agent_id),
            comments: review
                .thread
                .comments
                .iter()
                .map(|comment| {
                    let mark = agent(comment.comment_id);
                    CommentView {
                        comment_id: comment.comment_id,
                        author_id: comment.author_id,
                        agent_id: mark.map(|m| m.agent_id),
                        agent_name: mark.map(|m| m.agent_name.clone()),
                        body: comment.content.body.clone(),
                    }
                })
                .collect(),
        }
    }

    /// A fixed id for a place, so the same place always gets the same anchor.
    fn place_id(&self, parts: &str) -> Uuid {
        let mut seed = self.doc.id.0.as_bytes().to_vec();
        seed.extend_from_slice(parts.as_bytes());
        let digest = self.runtime.sha256(&seed);
        let mut bytes = [0u8; 16];
        bytes.copy_from_slice(&digest[..16]);
        // Version 8 (custom) and the RFC variant, which also makes the id non-nil.
        bytes[6] = (bytes[6] & 0x0f) | 0x80;
        bytes[8] = (bytes[8] & 0x3f) | 0x80;
        Uuid::from_bytes(bytes)
    }

    fn anchor(&self, target: &CommentTarget, place: &TargetPath) -> Reply<Anchor> {
        let id = |name: &str| self.place_id(name);
        let place_text = place.to_string();
        let parent = place.parent().to_string();
        let anchor = match target {
            CommentTarget::Text {
                start_char,
                end_char,
                ..
            } => Anchor::Text {
                block: id(&place_text),
                start: StickyIndex {
                    character: id(&format!("{place_text}#{start_char}")),
                    affinity: Affinity::After,
                },
                end: StickyIndex {
                    character: id(&format!("{place_text}#{end_char}")),
                    affinity: Affinity::Before,
                },
                suggestion: None,
            },
            CommentTarget::Cells {
                start_row,
                start_col,
                end_row,
                end_col,
                ..
            } => {
                let sheet = place.steps().first().map_or(0, |(_, index)| *index);
                let row = |at: &u32| id(&format!("sheet/{sheet}/row/{at}"));
                let col = |at: &u32| id(&format!("sheet/{sheet}/col/{at}"));
                Anchor::Cells {
                    sheet: id(&format!("sheet/{sheet}")),
                    from: (row(start_row), col(start_col)),
                    to: (row(end_row), col(end_col)),
                }
            }
            CommentTarget::Shape { .. } => Anchor::Slide {
                slide: id(&parent),
                shape: id(&place_text),
            },
            CommentTarget::Node { .. } => Anchor::Diagram {
                page: id(&parent),
                target: DiagramTarget::Node(id(&place_text)),
            },
            CommentTarget::Edge { .. } => Anchor::Diagram {
                page: id(&parent),
                target: DiagramTarget::Edge(id(&place_text)),
            },
            CommentTarget::Region { bbox, .. } => Anchor::Pdf {
                slot: id(&place_text),
                bbox: *bbox,
            },
        };
        anchor.validate(anchor.kind()).map_err(|_| {
            AgentError::hinted(
                AgentErrorCode::InvalidRequest,
                "the comment place is invalid",
            )
        })?;
        Ok(anchor)
    }

    fn body(text: &str, mentions: &[MentionSpan]) -> Reply<CommentBody> {
        let body = CommentBody {
            body: text.to_owned(),
            mentions: mentions.to_vec(),
        };
        body.validate().map_err(|_| {
            AgentError::hinted(
                AgentErrorCode::InvalidRequest,
                "the comment text is invalid",
            )
        })?;
        Ok(body)
    }

    fn add_comment(&mut self, call: &AddComment) -> Reply<AgentReply> {
        let content = Self::body(&call.body, &call.mentions)?;
        let (app, bytes) = (self.doc.app, self.doc.bytes);
        let place = self.engine.locate(app, bytes, &call.target)?;
        let anchor = self.anchor(&call.target, &place)?;
        let lsn = self.next_lsn();
        let review = ReviewThread {
            thread: CommentThread {
                thread_id: self.runtime.new_id()?,
                author_id: self.ctx.person_id,
                binding: Binding {
                    version: VersionId(self.place_id(revision_digest(&self.revision))),
                    frontier: self.revision.as_bytes().to_vec(),
                    anchor,
                },
                anchor_state: AnchorState::Attached,
                resolved_by: None,
                revision: Revision::INITIAL,
                comments: Vec::new(),
            },
            target: place,
            lsn,
            opened_by_agent: Some(self.ctx.agent_id),
            agents: Vec::new(),
        };
        self.push_comment(review, content)
    }

    fn push_comment(
        &mut self,
        mut review: ReviewThread,
        content: CommentBody,
    ) -> Reply<AgentReply> {
        if review.thread.comments.len() >= 500 {
            return Err(AgentErrorCode::TooLarge.into());
        }
        let comment_id = self.runtime.new_id()?;
        review.thread.comments.push(Comment {
            comment_id,
            author_id: self.ctx.person_id,
            content,
        });
        review.agents.push(AgentMark {
            comment_id,
            agent_id: self.ctx.agent_id,
            agent_name: self.ctx.agent_name.to_owned(),
        });
        self.store_thread(review)
    }

    fn store_thread(&mut self, review: ReviewThread) -> Reply<AgentReply> {
        let target = current_place(&self.state.journal, &review.target, review.lsn)
            .unwrap_or_else(|| review.target.clone());
        let mut entry = entry(
            self.runtime,
            self.ctx,
            self.next_lsn(),
            self.runtime.new_id()?,
            ChangeKind::Comment,
        );
        entry.target = target.clone();
        (entry.caused_by_lsn, entry.caused_by_agent_id) = self.cause(&target);
        self.record(JournalStep {
            thread: Some(review.clone()),
            ..JournalStep::plain(entry)
        });
        self.check_loop(&[target]);
        self.revision = revision_of(self.runtime, self.doc.bytes, &self.state);
        Ok(AgentReply::Thread(
            self.untrusted(self.thread_view(&review)),
        ))
    }

    fn find_thread(&self, id: Uuid) -> Reply<ReviewThread> {
        self.state
            .threads
            .iter()
            .find(|t| t.thread.thread_id == id)
            .cloned()
            .ok_or_else(|| AgentErrorCode::NotFound.into())
    }

    fn reply(&mut self, call: &ReplyComment) -> Reply<AgentReply> {
        let content = Self::body(&call.body, &call.mentions)?;
        let mut review = self.find_thread(call.thread_id)?;
        review.thread.revision = Revision(review.thread.revision.value() + 1);
        self.push_comment(review, content)
    }

    fn resolve(&mut self, call: &ResolveComment) -> Reply<AgentReply> {
        let mut review = self.find_thread(call.thread_id)?;
        let own = review.opened_by_agent == Some(self.ctx.agent_id);
        if !own && self.ctx.mode < AgentGrantMode::Edit {
            return Err(AgentErrorCode::Forbidden.into());
        }
        if review.thread.revision.value() != call.expected_thread_revision {
            return Err(AgentErrorCode::ThreadConflict.into());
        }
        review.thread.resolved_by = call.resolved.then_some(self.ctx.person_id);
        review.thread.revision = Revision(review.thread.revision.value() + 1);
        self.store_thread(review)
    }

    fn history(&self, call: &ReadHistory) -> Reply<AgentReply> {
        if !self.ctx.history {
            return Err(AgentErrorCode::Forbidden.into());
        }
        let undone = undone_lsns(&self.state.journal);
        let limit = call.limit.map_or(100, |limit| limit as usize).clamp(1, 500);
        let rows = self
            .state
            .journal
            .iter()
            .rev()
            .filter(|e| call.before_lsn.is_none_or(|before| e.lsn < before))
            .take(limit)
            .map(|e| HistoryRow {
                lsn: e.lsn,
                kind: e.kind,
                summary: super::entry_summary(e),
                target: e.target.clone(),
                action_group: e.action_group,
                actor_id: e.actor_id,
                agent_id: e.agent_id,
                agent_name: e.agent_name.clone(),
                caused_by_lsn: e.caused_by_lsn,
                undone: undone.contains(&e.lsn),
                at: e.at,
            })
            .collect();
        Ok(AgentReply::History(self.untrusted(rows)))
    }

    fn undo(&mut self, call: &UndoAgentChanges) -> Reply<AgentReply> {
        let scope = UndoScope {
            action_group: call.action_group,
            since_lsn: call.since_lsn,
        };
        let group = self.runtime.new_id()?;
        let mut undone = 0;
        let mut preserved = Vec::new();
        // An agent that may no longer edit can still take back its comments and suggestions.
        if self.ctx.mode == AgentGrantMode::Edit {
            let plan = plan_undo(&self.state.journal, self.ctx.agent_id, &scope);
            if !plan.steps.is_empty() {
                let bytes = self
                    .engine
                    .revert(self.doc.app, self.doc.bytes, &plan.steps)?;
                undone = plan.steps.len();
                for step in plan.steps {
                    let effect = match step.effect {
                        ChangeEffect::Created => ChangeEffect::Removed,
                        ChangeEffect::Removed => ChangeEffect::Created,
                        other => other,
                    };
                    let entry = HistoryEntry {
                        target: step.target,
                        span: step.span,
                        effect,
                        shifts: step.shifts,
                        refers_to_lsn: Some(step.refers_to_lsn),
                        ..entry(
                            self.runtime,
                            self.ctx,
                            self.next_lsn(),
                            group,
                            ChangeKind::Undo,
                        )
                    };
                    self.record(JournalStep::plain(entry));
                }
                self.store_bytes(bytes)?;
            }
            preserved = plan.preserved;
        }
        undone += self.withdraw(&scope, group);
        let bytes = self.commit.bytes.as_deref().unwrap_or(self.doc.bytes);
        self.revision = revision_of(self.runtime, bytes, &self.state);
        tracing::info!(
            name: "agent.undo",
            doc_id = self.doc.id.0.as_u128(),
            actor_id = self.ctx.agent_id.0.as_u128(),
            undone = undone as u64,
            kept = preserved.len() as u64,
            "agent changes undone"
        );
        Ok(AgentReply::Undone(UndoAgentResult {
            undone_count: undone as u32,
            message_en: undo_message_en(undone, preserved.len()),
            message_ar: undo_message_ar(undone, preserved.len()),
            preserved_human_targets: preserved,
            new_revision: self.revision.clone(),
        }))
    }

    /// Take back this agent's open suggestions, and its threads that nobody else answered.
    fn withdraw(&mut self, scope: &UndoScope, group: Uuid) -> usize {
        let agent = self.ctx.agent_id;
        let undone = undone_lsns(&self.state.journal);
        let covered: Vec<(u64, TargetPath)> = self
            .state
            .journal
            .iter()
            .filter(|e| {
                e.agent_id == Some(agent)
                    && matches!(e.kind, ChangeKind::Suggestion | ChangeKind::Comment)
                    && !undone.contains(&e.lsn)
                    && scope.covers(e)
            })
            .map(|e| (e.lsn, e.target.clone()))
            .collect();
        let mut count = 0;
        for (lsn, target) in covered.into_iter().rev() {
            let suggestion = self
                .state
                .suggestions
                .iter()
                .find(|s| s.lsn == lsn && s.state == SuggestionState::Pending)
                .cloned()
                .map(|s| SuggestionRecord {
                    state: SuggestionState::Withdrawn,
                    ..s
                });
            let thread = self
                .state
                .threads
                .iter()
                .find(|t| {
                    t.lsn == lsn
                        && t.opened_by_agent == Some(agent)
                        && t.thread.resolved_by.is_none()
                        && t.thread.comments.iter().all(|c| {
                            t.agents
                                .iter()
                                .any(|m| m.comment_id == c.comment_id && m.agent_id == agent)
                        })
                })
                .cloned()
                .map(|mut t| {
                    t.thread.resolved_by = Some(self.ctx.person_id);
                    t.thread.revision = Revision(t.thread.revision.value() + 1);
                    t
                });
            if suggestion.is_none() && thread.is_none() {
                continue;
            }
            let entry = HistoryEntry {
                target,
                refers_to_lsn: Some(lsn),
                ..entry(
                    self.runtime,
                    self.ctx,
                    self.next_lsn(),
                    group,
                    ChangeKind::Undo,
                )
            };
            self.record(JournalStep {
                entry,
                thread,
                suggestion,
            });
            count += 1;
        }
        count
    }
}

/// The content digest in a revision.
fn revision_digest(revision: &str) -> &str {
    revision.split(':').next().unwrap_or(revision)
}

/// The banner after an agent's changes were undone.
pub fn undo_message_en(undone: usize, kept: usize) -> String {
    let changes = if undone == 1 { "change" } else { "changes" };
    if kept == 0 {
        return format!("Undid {undone} {changes}.");
    }
    let places = if kept == 1 { "place" } else { "places" };
    format!("Undid {undone} {changes}. Kept {kept} {places} edited by others since then.")
}

/// The banner after an agent's changes were undone.
pub fn undo_message_ar(undone: usize, kept: usize) -> String {
    let done = format!("عدد التغييرات التي تم التراجع عنها: {undone}.");
    if kept == 0 {
        done
    } else {
        format!("{done} عدد المواضع المحفوظة لأن غيره حررها بعد ذلك: {kept}.")
    }
}

/// The part of a document to send back when a change was based on old content.
pub fn part_of_change(change: &ContentMutation) -> PartRange {
    let blocks = |at: u32| PartRange::Blocks {
        start_block: at.saturating_sub(2),
        end_block: at.saturating_add(2),
    };
    let cells = |sheet: &str, rows: (u32, u32), cols: (u32, u32)| PartRange::Cells {
        sheet: sheet.to_owned(),
        start_row: rows.0,
        start_col: cols.0,
        end_row: rows.1,
        end_col: cols.1,
    };
    match change {
        ContentMutation::Nosos(edit) => match edit {
            NososMutation::InsertParagraph { index: at, .. }
            | NososMutation::InsertTable { index: at, .. }
            | NososMutation::ReplaceParagraphText {
                block_index: at, ..
            }
            | NososMutation::DeleteParagraph { block_index: at }
            | NososMutation::ReplaceSpan {
                block_index: at, ..
            } => blocks(*at),
            NososMutation::SetTableCell { .. } => PartRange::Blocks {
                start_block: 0,
                end_block: 199,
            },
        },
        ContentMutation::Jadawel(edit) => match edit {
            JadawelMutation::SetCells { sheet, edits } => {
                let rows = edits.iter().map(|e| e.row);
                let cols = edits.iter().map(|e| e.col);
                cells(
                    sheet,
                    (rows.clone().min().unwrap_or(0), rows.max().unwrap_or(0)),
                    (cols.clone().min().unwrap_or(0), cols.max().unwrap_or(0)),
                )
            }
            JadawelMutation::ClearRange {
                sheet,
                start_row,
                start_col,
                end_row,
                end_col,
            } => cells(sheet, (*start_row, *end_row), (*start_col, *end_col)),
            JadawelMutation::InsertRows {
                sheet, at_row: at, ..
            }
            | JadawelMutation::DeleteRows {
                sheet, at_row: at, ..
            } => cells(sheet, (at.saturating_sub(2), at.saturating_add(2)), (0, 25)),
            JadawelMutation::InsertCols {
                sheet, at_col: at, ..
            }
            | JadawelMutation::DeleteCols {
                sheet, at_col: at, ..
            } => cells(sheet, (0, 25), (at.saturating_sub(2), at.saturating_add(2))),
            JadawelMutation::AddSheet { name: sheet, .. }
            | JadawelMutation::RenameSheet {
                old_name: sheet, ..
            } => cells(sheet, (0, 25), (0, 25)),
        },
        ContentMutation::Shara2e7(edit) => PartRange::Slide {
            slide_index: match edit {
                Shara2e7Mutation::AddSlide { index, .. } => index.unwrap_or(0),
                Shara2e7Mutation::MoveSlide {
                    from_index: slide, ..
                }
                | Shara2e7Mutation::DeleteSlide { slide_index: slide }
                | Shara2e7Mutation::AddShape {
                    slide_index: slide, ..
                }
                | Shara2e7Mutation::UpdateShapeText {
                    slide_index: slide, ..
                }
                | Shara2e7Mutation::MoveResizeShape {
                    slide_index: slide, ..
                }
                | Shara2e7Mutation::DeleteShape {
                    slide_index: slide, ..
                }
                | Shara2e7Mutation::SetSpeakerNotes {
                    slide_index: slide, ..
                } => *slide,
            },
        },
        ContentMutation::Rosoom(edit) => PartRange::Page {
            page_index: match edit {
                RosoomMutation::AddPage { .. } => 0,
                RosoomMutation::AddNode { page_index, .. }
                | RosoomMutation::UpdateNodeLabel { page_index, .. }
                | RosoomMutation::MoveResizeNode { page_index, .. }
                | RosoomMutation::DeleteNode { page_index, .. }
                | RosoomMutation::ConnectNodes { page_index, .. }
                | RosoomMutation::UpdateEdgeLabel { page_index, .. }
                | RosoomMutation::DeleteEdge { page_index, .. } => *page_index,
            },
        },
        ContentMutation::Wathaeq(edit) => PartRange::Page {
            page_index: match edit {
                WathaeqMutation::ReorderPages { .. } => 0,
                WathaeqMutation::RotatePage { page_index, .. }
                | WathaeqMutation::AddMarkupAnnotation { page_index, .. }
                | WathaeqMutation::ProposeRedactionMark { page_index, .. } => *page_index,
            },
        },
    }
}

/// The part of a document to send back when a style was based on old content.
pub fn part_of_style(style: &StylePatch) -> PartRange {
    match style {
        StylePatch::Nosos(patch) => match &patch.target {
            NososStyleTarget::ParagraphRange {
                start_block,
                end_block,
            } => PartRange::Blocks {
                start_block: *start_block,
                end_block: *end_block,
            },
            NososStyleTarget::TextSpan { block_index, .. } => PartRange::Blocks {
                start_block: *block_index,
                end_block: *block_index,
            },
            NososStyleTarget::TableCells { .. } => PartRange::Blocks {
                start_block: 0,
                end_block: 199,
            },
        },
        StylePatch::Jadawel(patch) => match &patch.target {
            JadawelStyleTarget::CellRange {
                sheet,
                start_row,
                start_col,
                end_row,
                end_col,
            } => PartRange::Cells {
                sheet: sheet.clone(),
                start_row: *start_row,
                start_col: *start_col,
                end_row: *end_row,
                end_col: *end_col,
            },
        },
        StylePatch::Shara2e7(patch) => PartRange::Slide {
            slide_index: match &patch.target {
                Shara2e7StyleTarget::Slide { slide_index }
                | Shara2e7StyleTarget::Shape { slide_index, .. } => *slide_index,
            },
        },
        StylePatch::Rosoom(patch) => PartRange::Page {
            page_index: match &patch.target {
                RosoomStyleTarget::Node { page_index, .. }
                | RosoomStyleTarget::Edge { page_index, .. } => *page_index,
            },
        },
        StylePatch::Wathaeq(patch) => PartRange::Page {
            page_index: match &patch.target {
                WathaeqStyleTarget::Annotation { page_index, .. } => *page_index,
            },
        },
    }
}

/// Longest text of one item in an outline.
pub const OUTLINE_CHARS: usize = 160;

/// The start of a longer text.
pub fn shorten(text: &str, chars: usize) -> String {
    match text.char_indices().nth(chars) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text.to_owned(),
    }
}

/// Refuse text above the request limit.
pub const fn check_text(text: &str) -> Reply<()> {
    if text.len() > MAX_AGENT_TEXT_BYTES {
        Err(AgentError::new(AgentErrorCode::TooLarge))
    } else {
        Ok(())
    }
}
