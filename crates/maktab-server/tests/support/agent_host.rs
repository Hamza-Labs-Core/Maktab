//! A small Drive and a small text engine for the connected agent tests (`S09-08`).
use maktab_crypto::OsRandom;
use maktab_protocol::{
    agents::*,
    auth::{AuthEnvironment, UnixTime},
    drive::DriveScope,
    sharing::ShareRole,
    ActorId, AppType, DocumentId, HomeRegion, TenantId, WorkspaceId,
};
use maktab_server::{
    agents::{
        grants::{GrantedDocument, MemoryGrants, NewGrant},
        mcp::handle_mcp,
        operations::{
            AgentDocuments, AgentService, AgentWrite, Caller, HostedDocument, MemoryRates,
            NewDocument, Surface,
        },
        rest::handle_rest,
        HttpAnswer,
    },
    clock::ManualClock,
    http::{origin::RegionalSite, Method, RequestHead},
};
use serde_json::{from_slice, from_str, json, to_value, Value};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};
use uuid::Uuid;

type Reply<T> = Result<T, AgentError>;

pub const SCOPE: DriveScope = scope(1, 2);
pub const OTHER_SCOPE: DriveScope = scope(1, 3);
pub const OWNER: ActorId = ActorId(Uuid::from_u128(0xb1));
pub const COLLEAGUE: ActorId = ActorId(Uuid::from_u128(0xb2));
pub const STRANGER: ActorId = ActorId(Uuid::from_u128(0xb3));
pub const DOC: DocumentId = DocumentId(Uuid::from_u128(0xd1));
/// A document that no agent is connected to.
pub const PRIVATE: DocumentId = DocumentId(Uuid::from_u128(0xd2));
pub const FOLDER: Uuid = Uuid::from_u128(0xf1);
pub const START: UnixTime = UnixTime(1_800_000_000);

const fn scope(tenant: u128, workspace: u128) -> DriveScope {
    DriveScope {
        tenant_id: TenantId(Uuid::from_u128(tenant)),
        workspace_id: WorkspaceId(Uuid::from_u128(workspace)),
        region: HomeRegion::Eu,
    }
}

pub const fn place(document: DocumentId) -> GrantedDocument {
    GrantedDocument {
        scope: SCOPE,
        document,
    }
}

/// A paragraph and whether it is bold.
type Line = (String, bool);

/// A text engine. A file is the JSON list of its paragraphs.
struct Lines;

fn parse(bytes: &[u8]) -> Reply<Vec<Line>> {
    serde_json::from_slice(bytes).map_err(|_| AgentErrorCode::Unreadable.into())
}

fn write(lines: &[Line]) -> Vec<u8> {
    serde_json::to_vec(lines).unwrap()
}

fn before(line: &Line) -> String {
    serde_json::to_string(std::slice::from_ref(line)).unwrap()
}

pub fn block(at: u32) -> TargetPath {
    TargetPath::new(Axis::Block, at)
}

fn line(lines: &mut [Line], at: u32) -> Reply<&mut Line> {
    lines
        .get_mut(at as usize)
        .ok_or_else(|| AgentErrorCode::NotFound.into())
}

fn items(lines: &[Line]) -> Vec<DocumentItem> {
    let numbered = (0..).zip(lines);
    numbered
        .map(|(at, (text, _))| DocumentItem::new(block(at), "paragraph", text.clone()))
        .collect()
}

impl DocumentEngine for Lines {
    fn create(&self, seed: &DocumentSeed) -> Reply<Vec<u8>> {
        let DocumentSeed::Nosos(seed) = seed else {
            return Err(AgentErrorCode::Unsupported.into());
        };
        let lines = seed.paragraphs.iter().map(|p| (p.text.clone(), false));
        Ok(write(&lines.collect::<Vec<_>>()))
    }

    fn outline(&self, _: AppType, bytes: &[u8]) -> Reply<Vec<DocumentItem>> {
        Ok(items(&parse(bytes)?))
    }

    fn read(&self, _: AppType, bytes: &[u8], part: &PartRange) -> Reply<Vec<DocumentItem>> {
        let PartRange::Blocks {
            start_block,
            end_block,
        } = part
        else {
            return Err(AgentErrorCode::Unsupported.into());
        };
        let mut items = items(&parse(bytes)?);
        items.truncate(*end_block as usize + 1);
        Ok(items.into_iter().skip(*start_block as usize).collect())
    }

    fn search(&self, _: AppType, bytes: &[u8], query: &str, _: usize) -> Reply<Vec<SearchHit>> {
        let items = items(&parse(bytes)?).into_iter();
        let hits = items.filter(|item| item.text.contains(query));
        Ok(hits
            .map(|item| SearchHit {
                target: item.target,
                start_char: 0,
                end_char: 1,
                snippet: item.text,
            })
            .collect())
    }

    fn change(&self, _: AppType, bytes: &[u8], change: &ContentMutation) -> Reply<EngineEdit> {
        let ContentMutation::Nosos(edit) = change else {
            return Err(AgentErrorCode::Unsupported.into());
        };
        let mut lines = parse(bytes)?;
        let change = match edit {
            NososMutation::InsertParagraph { index, text, .. } => {
                if *index as usize > lines.len() {
                    return Err(AgentErrorCode::NotFound.into());
                }
                lines.insert(*index as usize, (text.clone(), false));
                UnitChange::new(block(*index), ChangeEffect::Created).moving(1)
            }
            NososMutation::ReplaceParagraphText {
                block_index,
                new_text,
                ..
            } => {
                let line = line(&mut lines, *block_index)?;
                let old = before(line);
                line.0 = new_text.clone();
                UnitChange::new(block(*block_index), ChangeEffect::Changed).with_before(old)
            }
            _ => return Err(AgentErrorCode::Unsupported.into()),
        };
        Ok(EngineEdit {
            bytes: write(&lines),
            changes: vec![change],
            before_style: None,
        })
    }

    fn style(&self, _: AppType, bytes: &[u8], style: &StylePatch) -> Reply<EngineEdit> {
        let StylePatch::Nosos(patch) = style else {
            return Err(AgentErrorCode::Unsupported.into());
        };
        let NososStyleTarget::ParagraphRange { start_block, .. } = &patch.target else {
            return Err(AgentErrorCode::Unsupported.into());
        };
        let mut lines = parse(bytes)?;
        let line = line(&mut lines, *start_block)?;
        let old = before(line);
        let mut before_style = patch.clone();
        before_style.bold = Some(line.1);
        line.1 = patch.bold == Some(true);
        let change = UnitChange::new(block(*start_block), ChangeEffect::Changed);
        Ok(EngineEdit {
            bytes: write(&lines),
            changes: vec![change.with_before(old)],
            before_style: Some(StylePatch::Nosos(before_style)),
        })
    }

    fn revert(&self, _: AppType, bytes: &[u8], steps: &[RevertStep]) -> Reply<Vec<u8>> {
        let mut lines = parse(bytes)?;
        for step in steps {
            let (_, at) = step.target.last().ok_or(AgentErrorCode::Internal)?;
            let old = match &step.before {
                Some(old) => parse(old.as_bytes())?,
                None => Vec::new(),
            };
            let now = match step.effect {
                ChangeEffect::Removed => 0,
                _ => step.span as usize,
            };
            let at = at as usize;
            if at + now > lines.len() {
                return Err(AgentErrorCode::NotReversible.into());
            }
            let rest = lines.split_off(at + now);
            lines.truncate(at);
            lines.extend(old);
            lines.extend(rest);
        }
        Ok(write(&lines))
    }

    fn locate(&self, _: AppType, bytes: &[u8], target: &CommentTarget) -> Reply<TargetPath> {
        let CommentTarget::Text { block_index, .. } = target else {
            return Err(AgentErrorCode::Unsupported.into());
        };
        line(&mut parse(bytes)?, *block_index)?;
        Ok(block(*block_index))
    }

    fn units(&self, _: AppType, _: &[u8]) -> Reply<Option<Vec<UnitDigest>>> {
        Ok(None)
    }
}

struct Doc {
    scope: DriveScope,
    title: String,
    bytes: Vec<u8>,
    state: ReviewState,
    roles: BTreeMap<ActorId, ShareRole>,
}

impl Doc {
    fn role(&self, person: ActorId) -> ShareRole {
        self.roles.get(&person).copied().unwrap_or(ShareRole::None)
    }
}

type Hook = Box<dyn FnOnce() + Send>;

/// Documents in memory, with the live role of each person.
#[derive(Default)]
pub struct FakeDrive {
    docs: Mutex<BTreeMap<DocumentId, Doc>>,
    after_open: Mutex<Option<Hook>>,
}

impl FakeDrive {
    fn with<T>(&self, id: DocumentId, work: impl FnOnce(&mut Doc) -> T) -> T {
        work(self.docs.lock().unwrap().get_mut(&id).unwrap())
    }

    pub fn add(
        &self,
        id: DocumentId,
        title: &str,
        lines: &[String],
        roles: &[(ActorId, ShareRole)],
    ) {
        let lines: Vec<Line> = lines.iter().map(|text| (text.clone(), false)).collect();
        let doc = Doc {
            scope: SCOPE,
            title: title.to_owned(),
            bytes: write(&lines),
            state: ReviewState::default(),
            roles: roles.iter().copied().collect(),
        };
        self.docs.lock().unwrap().insert(id, doc);
    }

    pub fn set_role(&self, id: DocumentId, person: ActorId, role: ShareRole) {
        self.with(id, |doc| doc.roles.insert(person, role));
    }

    pub fn role_of(&self, id: DocumentId, person: ActorId) -> ShareRole {
        self.with(id, |doc| doc.role(person))
    }

    pub fn texts(&self, id: DocumentId) -> Vec<String> {
        let lines = self.with(id, |doc| parse(&doc.bytes)).unwrap();
        lines.into_iter().map(|(text, _)| text).collect()
    }

    pub fn state(&self, id: DocumentId) -> ReviewState {
        self.with(id, |doc| doc.state.clone())
    }

    /// A person types in the app. The live document records it.
    pub fn person_writes(
        &self,
        id: DocumentId,
        person: ActorId,
        at: u32,
        text: &str,
        now: UnixTime,
    ) {
        self.with(id, |doc| {
            let mut lines = parse(&doc.bytes).unwrap();
            line(&mut lines, at).unwrap().0 = text.to_owned();
            doc.bytes = write(&lines);
            let lsn = doc.state.seq() + 1;
            let group = Uuid::from_u128(u128::from(lsn));
            let effect = ChangeEffect::Changed;
            let entry = HistoryEntry::by_person(lsn, group, person, block(at), effect, now);
            doc.state.absorb(JournalStep::plain(entry));
        });
    }

    /// Run something right after the next document was opened, before its change is stored.
    pub fn after_next_open(&self, hook: impl FnOnce() + Send + 'static) {
        *self.after_open.lock().unwrap() = Some(Box::new(hook));
    }
}

impl AgentDocuments for FakeDrive {
    fn role(&self, place: GrantedDocument, person: ActorId) -> Reply<ShareRole> {
        let docs = self.docs.lock().unwrap();
        let doc = docs.get(&place.document).filter(|d| d.scope == place.scope);
        Ok(doc.map_or(ShareRole::None, |doc| doc.role(person)))
    }

    fn open(&self, place: GrantedDocument) -> Reply<HostedDocument> {
        let opened = self.with(place.document, |doc| HostedDocument {
            app: AppType::Nosos,
            title: doc.title.clone(),
            bytes: doc.bytes.clone(),
            state: doc.state.clone(),
        });
        let hook = self.after_open.lock().unwrap().take();
        if let Some(hook) = hook {
            hook();
        }
        Ok(opened)
    }

    fn store(&self, write: &AgentWrite<'_>, mut commit: Commit) -> Reply<bool> {
        self.with(write.place.document, |doc| {
            if role_ceiling(doc.role(write.person)) < Some(write.needs) {
                return Err(AgentErrorCode::Forbidden.into());
            }
            let opened = write.opened;
            if doc.bytes != opened.bytes || doc.state.seq() != opened.state.seq() {
                return Ok(false);
            }
            if let Some(bytes) = commit.bytes.take() {
                doc.bytes = bytes;
            }
            commit.apply_to(&mut doc.state);
            Ok(true)
        })
    }

    fn create(&self, new: NewDocument<'_>) -> Reply<GrantedDocument> {
        if new.folder != FOLDER {
            return Err(AgentErrorCode::Forbidden.into());
        }
        let mut docs = self.docs.lock().unwrap();
        let id = DocumentId(Uuid::from_u128(0xdd00 + docs.len() as u128));
        let doc = Doc {
            scope: new.scope,
            title: new.title.to_owned(),
            bytes: new.bytes,
            state: new.state,
            roles: BTreeMap::from([(new.person, ShareRole::Owner)]),
        };
        docs.insert(id, doc);
        Ok(GrantedDocument {
            scope: new.scope,
            document: id,
        })
    }
}

/// A connected agent with the key it was given.
pub struct Agent {
    pub id: ActorId,
    pub key: String,
    pub caller: Caller,
}

pub struct World {
    pub drive: Arc<FakeDrive>,
    pub grants: Arc<MemoryGrants>,
    pub clock: Arc<ManualClock>,
    pub service: AgentService,
}

impl World {
    /// One document with `lines`, owned by [`OWNER`] and edited by [`COLLEAGUE`].
    pub fn with_lines(lines: &[String]) -> Self {
        let drive = Arc::new(FakeDrive::default());
        let roles = [(OWNER, ShareRole::Owner), (COLLEAGUE, ShareRole::Editor)];
        drive.add(DOC, "Quarterly plan", lines, &roles);
        drive.add(PRIVATE, "Salaries", &["nobody asked".to_owned()], &roles);
        let grants = Arc::new(MemoryGrants::default());
        let clock = Arc::new(ManualClock::new(START));
        let service = AgentService {
            region: HomeRegion::Eu,
            grants: grants.clone(),
            documents: drive.clone(),
            engine: Arc::new(Lines),
            rates: Arc::new(MemoryRates::default()),
            clock: clock.clone(),
            rng: Arc::new(OsRandom),
        };
        Self {
            drive,
            grants,
            clock,
            service,
        }
    }

    pub fn new() -> Self {
        Self::with_lines(&["one", "two", "three"].map(str::to_owned))
    }

    /// Connect an agent to [`DOC`] for 30 days.
    pub fn connect(&self, person: ActorId, mode: AgentGrantMode) -> Agent {
        self.connect_in(SCOPE, person, mode)
    }

    pub fn connect_in(&self, scope: DriveScope, person: ActorId, mode: AgentGrantMode) -> Agent {
        let approved = self
            .service
            .approve(scope, person, new_grant(mode))
            .unwrap();
        let key = approved.key.expose().to_owned();
        Agent {
            id: approved.grant.agent_id,
            caller: self.service.authenticate(&key).unwrap(),
            key,
        }
    }

    pub fn revision(&self) -> String {
        self.drive.with(DOC, |doc| {
            revision_of(&self.service, &doc.bytes, &doc.state)
        })
    }

    /// One call, a second after the one before it.
    pub fn call(&self, agent: &Agent, tool: AgentTool, arguments: Value) -> Reply<AgentReply> {
        self.clock.advance(1);
        self.service
            .request(Surface::Mcp, &agent.caller, tool.as_str(), arguments)
    }

    /// Replace one paragraph, based on the current content.
    pub fn write(&self, agent: &Agent, at: u32, text: &str) -> Reply<AgentReply> {
        let arguments = json!({
            "document_id": DOC,
            "expected_revision": self.revision(),
            "change": replace(at, text),
        });
        self.call(agent, AgentTool::ApplyChange, arguments)
    }

    /// Arguments that work for a tool right now.
    pub fn example(&self, tool: AgentTool, document: DocumentId) -> Value {
        let revision = self.revision();
        let state = self.drive.state(DOC);
        let thread = state.threads.first().map(|t| &t.thread);
        let thread_id = thread.map_or(Uuid::from_u128(1), |t| t.thread_id);
        let thread_revision = thread.map_or(1, |t| t.revision.value());
        let part = json!({ "kind": "blocks", "start_block": 0, "end_block": 1 });
        let place = json!({ "kind": "text", "block_index": 0, "start_char": 0, "end_char": 2 });
        let mut arguments = match tool {
            AgentTool::ListDocuments => return json!({}),
            AgentTool::CreateDocument => {
                let seed = json!({ "engine": "nosos", "paragraphs": [{ "text": "Hello" }] });
                return json!({ "title": "New plan", "seed": seed });
            }
            AgentTool::ReadOutline
            | AgentTool::ListSuggestions
            | AgentTool::ListComments
            | AgentTool::ReadHistory
            | AgentTool::UndoAgentChanges => json!({}),
            AgentTool::ReadPart => json!({ "part": part }),
            AgentTool::SearchDocument => json!({ "query": "t" }),
            AgentTool::ApplyChange | AgentTool::SuggestChange => {
                json!({ "expected_revision": revision, "change": replace(0, "changed") })
            }
            AgentTool::ApplyStyle => {
                let target = json!({ "kind": "paragraph_range", "start_block": 1, "end_block": 1 });
                let style = json!({ "engine": "nosos", "target": target, "bold": true });
                json!({ "expected_revision": revision, "style": style })
            }
            AgentTool::AddComment => json!({ "target": place, "body": "Is this right?" }),
            AgentTool::ReplyComment => json!({ "thread_id": thread_id, "body": "Yes." }),
            AgentTool::ResolveComment => json!({
                "thread_id": thread_id,
                "expected_thread_revision": thread_revision,
                "resolved": true
            }),
        };
        arguments["document_id"] = json!(document);
        arguments
    }
}

pub fn replace(at: u32, text: &str) -> Value {
    json!({
        "engine": "nosos", "op": "replace_paragraph_text", "block_index": at, "new_text": text
    })
}

pub fn new_grant(mode: AgentGrantMode) -> NewGrant {
    NewGrant {
        display_name: "Research helper".to_owned(),
        client_id: "claude-code".to_owned(),
        mode,
        allow_create: true,
        create_folder_id: Some(FOLDER),
        days: 30,
        documents: vec![place(DOC)],
    }
}

pub fn value(answer: Result<AgentReply, AgentError>) -> Value {
    to_value(answer.unwrap()).unwrap()
}

/// Two agents take turns on the first paragraph. Returns whether each change paused them.
pub fn take_turns(world: &World, agents: [&Agent; 2], turns: usize) -> Vec<bool> {
    let turn = |turn: usize| {
        let answer = value(world.write(agents[turn % 2], 0, &format!("turn {turn}")));
        answer["paused"] == true
    };
    (0..turns).map(turn).collect()
}

pub fn site() -> RegionalSite {
    RegionalSite::new(AuthEnvironment::Qa, HomeRegion::Eu).unwrap()
}

pub fn head(method: Method, path: &str, key: &str) -> RequestHead {
    RequestHead::new(method, path)
        .with_header("host", site().host())
        .with_header("content-type", "application/json")
        .with_header("authorization", format!("Bearer {key}"))
}

pub fn body(answer: &HttpAnswer) -> Value {
    from_slice(&answer.1).unwrap()
}

pub fn tools_call(tool: &str, arguments: &Value) -> Value {
    json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": { "name": tool, "arguments": arguments }
    })
}

pub fn mcp(world: &World, key: &str, message: &Value) -> HttpAnswer {
    let head = head(Method::Post, "/mcp", key);
    handle_mcp(
        &world.service,
        &site(),
        &head,
        message.to_string().as_bytes(),
    )
}

/// The JSON inside an MCP tool result, and whether it is an error.
pub fn tool_result(answer: &HttpAnswer) -> (Value, bool) {
    let result = &body(answer)["result"];
    let text = result["content"][0]["text"].as_str().unwrap();
    (from_str(text).unwrap(), result["isError"] == true)
}

/// Send the REST request of a tool, with the same arguments as its MCP call.
pub fn rest(world: &World, key: &str, tool: AgentTool, mut arguments: Value) -> HttpAnswer {
    let (method, path) = tool.rest();
    let mut path = path.to_owned();
    for (part, name) in [("{id}", "document_id"), ("{thread}", "thread_id")] {
        if path.contains(part) {
            let id = arguments.as_object_mut().unwrap().remove(name).unwrap();
            path = path.replace(part, id.as_str().unwrap());
        }
    }
    let (method, sent) = match method {
        "GET" => (Method::Get, String::new()),
        _ => (Method::Post, arguments.to_string()),
    };
    let head = head(method, &path, key);
    handle_rest(&world.service, &site(), &head, sent.as_bytes())
}
