//! The fifteen operations for connected agents, with every check that comes before them.
//!
//! A call passes these in order: the grant (removed, ended, paused), the rate limit, the
//! arguments, the document and the person's live role there. The shared core then does the
//! work on a copy. Right before the result is stored, the grant and the role are checked once
//! more, so removing an agent also stops the change it is making.
use super::{
    grants::{AgentGrant, GrantChange, GrantStore, GrantedDocument, PauseReason},
    invalid, Reply,
};
use crate::clock::Clock;
use maktab_crypto::{random_array, sha256, SecureRandom};
use maktab_protocol::{
    agents::{
        app_code, created, effective_mode, execute, hex, revision_of, AgentCall, AgentContext,
        AgentError, AgentErrorCode, AgentGrantMode, AgentReply, AgentRuntime, AgentTool,
        ChangeResult, Commit, CreateDocument, DocumentEngine, DocumentSummary, OpenDocument,
        ReviewState, TargetPath, UndoAgentChanges, UndoScope, UntrustedContent, AGENT_RATE_PER_DAY,
    },
    auth::UnixTime,
    drive::{validate_item_name, DriveScope},
    sharing::ShareRole,
    ActorId, AppType, DocumentId, HomeRegion,
};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    panic::{catch_unwind, AssertUnwindSafe},
    sync::{Arc, Mutex},
};
use uuid::Uuid;

/// An agent that proved who it is.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Caller {
    /// The workspace of its grant.
    pub scope: DriveScope,
    pub agent_id: ActorId,
}

/// A document as the host loaded it.
pub struct HostedDocument {
    pub app: AppType,
    pub title: String,
    pub bytes: Vec<u8>,
    pub state: ReviewState,
}

/// A document that an agent created for its person.
pub struct NewDocument<'a> {
    pub scope: DriveScope,
    pub folder: Uuid,
    pub person: ActorId,
    pub title: &'a str,
    pub app: AppType,
    pub bytes: Vec<u8>,
    pub state: ReviewState,
}

/// Where a change goes, and what it is based on.
pub struct AgentWrite<'a> {
    pub place: GrantedDocument,
    pub person: ActorId,
    pub agent: ActorId,
    /// What the person must still be allowed to do.
    pub needs: AgentGrantMode,
    pub opened: &'a HostedDocument,
}

/// The documents of a region and what people may do with them.
pub trait AgentDocuments: Send + Sync {
    /// The person's role right now. A document that is missing or in the trash gives
    /// [`ShareRole::None`], like one that was never shared.
    fn role(&self, place: GrantedDocument, person: ActorId) -> Reply<ShareRole>;
    fn open(&self, place: GrantedDocument) -> Reply<HostedDocument>;
    /// Store all of a commit in one step, or nothing.
    ///
    /// Read the person's role again under the document's lock. Return `false` when the bytes or
    /// the journal changed since the document was opened. The state in `write` may have a
    /// different pause than the stored one, because a pause ends for each agent on its own.
    fn store(&self, write: &AgentWrite<'_>, commit: Commit) -> Reply<bool>;
    /// Keep a new document that belongs to `person`, if they may add one to the folder.
    fn create(&self, new: NewDocument<'_>) -> Reply<GrantedDocument>;
}

/// How many calls each agent made. Servers that share agents need a shared store.
pub trait RateStore: Send + Sync {
    /// Count one call, or say in how many seconds the next one may come.
    fn take(&self, agent: ActorId, per_minute: u32, now_ms: u64) -> Result<(), u32>;
}

const MINUTE_MS: u64 = 60_000;
const DAY_MS: u64 = 24 * 60 * MINUTE_MS;

struct Bucket {
    /// Unused time, up to a minute. Each call costs its share of a minute.
    credit_ms: u64,
    at_ms: u64,
    day: u64,
    used: u32,
}

/// Counts in the memory of one server.
#[derive(Default)]
pub struct MemoryRates(Mutex<BTreeMap<ActorId, Bucket>>);

fn whole_secs(ms: u64) -> u32 {
    u32::try_from(ms.div_ceil(1_000)).unwrap_or(u32::MAX)
}

impl RateStore for MemoryRates {
    fn take(&self, agent: ActorId, per_minute: u32, now_ms: u64) -> Result<(), u32> {
        let day = now_ms / DAY_MS;
        let mut buckets = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if buckets.len() > 10_000 {
            buckets.retain(|_, bucket| bucket.day == day);
        }
        let bucket = buckets.entry(agent).or_insert(Bucket {
            credit_ms: MINUTE_MS,
            at_ms: now_ms,
            day,
            used: 0,
        });
        if bucket.day != day {
            bucket.day = day;
            bucket.used = 0;
        }
        if bucket.used >= AGENT_RATE_PER_DAY {
            return Err(whole_secs(DAY_MS - now_ms % DAY_MS));
        }
        let cost = MINUTE_MS.div_ceil(u64::from(per_minute.max(1)));
        let earned = now_ms.saturating_sub(bucket.at_ms);
        bucket.credit_ms = MINUTE_MS.min(bucket.credit_ms.saturating_add(earned));
        bucket.at_ms = bucket.at_ms.max(now_ms);
        if bucket.credit_ms < cost {
            return Err(whole_secs(cost - bucket.credit_ms));
        }
        bucket.credit_ms -= cost;
        bucket.used += 1;
        Ok(())
    }
}

/// How a request reached the server.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Surface {
    Mcp,
    Rest,
}

/// What a request was about, for the log.
#[derive(Default)]
struct Seen {
    tool: Option<AgentTool>,
    document: Option<DocumentId>,
    app: Option<AppType>,
}

/// What the agent may do in one document right now.
#[derive(Clone, Copy, PartialEq)]
struct Rights {
    mode: AgentGrantMode,
    history: bool,
}

impl Rights {
    fn of(role: ShareRole, mode: AgentGrantMode) -> Reply<Self> {
        Ok(Self {
            mode: effective_mode(mode, role).ok_or(AgentErrorCode::NotFound)?,
            // The same rule as for the person.
            history: role >= ShareRole::Editor,
        })
    }
}

/// Whose work it is.
struct Acting<'a> {
    /// The workspace of the agent's grant.
    scope: DriveScope,
    agent_id: ActorId,
    agent_name: &'a str,
    person_id: ActorId,
    /// Turns up to here don't count as a loop.
    resumed_at: Option<UnixTime>,
}

/// Connected agents of one region.
pub struct AgentService {
    pub region: HomeRegion,
    pub grants: Arc<dyn GrantStore>,
    pub documents: Arc<dyn AgentDocuments>,
    pub engine: Arc<dyn DocumentEngine + Send + Sync>,
    pub rates: Arc<dyn RateStore>,
    pub clock: Arc<dyn Clock>,
    pub rng: Arc<dyn SecureRandom>,
}

impl AgentRuntime for AgentService {
    fn now(&self) -> UnixTime {
        self.clock.now()
    }

    fn new_id(&self) -> Reply<Uuid> {
        let bytes = random_array::<16>(&*self.rng).map_err(|_| AgentErrorCode::Internal)?;
        Ok(uuid::Builder::from_random_bytes(bytes).into_uuid())
    }

    fn sha256(&self, bytes: &[u8]) -> [u8; 32] {
        sha256(bytes)
    }
}

impl AgentService {
    /// The grant of a caller, if it still counts.
    pub fn grant(&self, caller: &Caller) -> Reply<AgentGrant> {
        let grant = self.grants.find(caller.scope, caller.agent_id)?;
        let grant = grant.ok_or(AgentErrorCode::Unauthorized)?;
        grant.check(self.clock.now())?;
        Ok(grant)
    }

    /// Answer one request: a tool name with its arguments.
    pub fn request(
        &self,
        via: Surface,
        caller: &Caller,
        tool: &str,
        arguments: Value,
    ) -> Reply<AgentReply> {
        let start = self.clock.now_ms();
        let mut seen = Seen {
            tool: AgentTool::from_code(tool),
            ..Seen::default()
        };
        let answer = self.run(caller, arguments, &mut seen);
        let refused = answer.as_ref().err().map(|e| e.code);
        self.trace(via, Some(caller.agent_id), &seen, refused, start);
        answer
    }

    /// Log a request that was refused before it reached a tool.
    pub(super) fn refused(&self, via: Surface, error: &AgentError) {
        let start = self.clock.now_ms();
        self.trace(via, None, &Seen::default(), Some(error.code), start);
    }

    fn trace(
        &self,
        via: Surface,
        agent: Option<ActorId>,
        seen: &Seen,
        refused: Option<AgentErrorCode>,
        start: u64,
    ) {
        let agent_id = agent.map(|id| id.0.as_u128());
        let doc_id = seen.document.map(|id| id.0.as_u128());
        let tool = seen.tool.map_or("unknown", AgentTool::as_str);
        let engine = seen.app.map(app_code);
        let outcome = refused.map_or("ok", AgentErrorCode::as_str);
        let duration_ms = self.clock.now_ms().saturating_sub(start);
        macro_rules! event {
            ($name:literal) => {
                tracing::info!(
                    name: $name,
                    agent_id,
                    doc_id,
                    tool,
                    engine,
                    outcome,
                    duration_ms,
                    "agent request"
                )
            };
        }
        match via {
            Surface::Mcp => event!("agent.mcp.call"),
            Surface::Rest => event!("agent.rest.call"),
        }
    }

    fn run(&self, caller: &Caller, arguments: Value, seen: &mut Seen) -> Reply<AgentReply> {
        let grant = self.grant(caller)?;
        let now_ms = self.clock.now_ms();
        self.rates
            .take(grant.agent_id, grant.rate_per_minute, now_ms)
            .map_err(AgentError::rate_limited)?;
        let tool = seen.tool.ok_or(AgentErrorCode::UnknownTool)?;
        let call = tool
            .read_call(arguments)
            .map_err(|_| invalid("the arguments don't match the tool's schema"))?;
        if grant.mode < tool.required_mode() {
            return Err(AgentErrorCode::Forbidden.into());
        }
        if grant.paused.is_some() && tool.writes() {
            return Err(AgentErrorCode::AgentLoopPaused.into());
        }
        let id = match &call {
            AgentCall::ListDocuments(call) => return self.list(&grant, call.app),
            AgentCall::CreateDocument(call) => return self.create(caller, &grant, call, seen),
            _ => call.document().ok_or(AgentErrorCode::InvalidRequest)?,
        };
        seen.document = Some(id);
        let mut places = grant.documents.iter();
        let place = places.find(|place| place.document == id).copied();
        let place = place.ok_or(AgentErrorCode::NotFound)?;
        let who = Acting {
            scope: grant.scope,
            agent_id: grant.agent_id,
            agent_name: &grant.display_name,
            person_id: grant.owner_id,
            resumed_at: grant.resumed_at,
        };
        let rights = || -> Reply<Rights> {
            let grant = self.grant(caller)?;
            Rights::of(self.documents.role(place, grant.owner_id)?, grant.mode)
        };
        self.work(place, &who, &call, &rights, seen)
    }

    /// Run a call on one document and store what it changed.
    fn work(
        &self,
        place: GrantedDocument,
        who: &Acting<'_>,
        call: &AgentCall,
        rights: &dyn Fn() -> Reply<Rights>,
        seen: &mut Seen,
    ) -> Reply<AgentReply> {
        for _ in 0..3 {
            let allowed = rights()?;
            for mention in call.mentions() {
                if self.documents.role(place, mention.recipient_id)? == ShareRole::None {
                    return Err(invalid("someone mentioned here can't open this document"));
                }
            }
            let mut opened = self.documents.open(place)?;
            seen.app = Some(opened.app);
            if let Some(at) = who.resumed_at {
                go_on(&mut opened.state, at);
            }
            let ctx = AgentContext {
                agent_id: who.agent_id,
                agent_name: who.agent_name,
                person_id: who.person_id,
                mode: allowed.mode,
                history: allowed.history,
                // The live document records what people change.
                track_units: false,
            };
            let document = OpenDocument {
                id: place.document,
                app: opened.app,
                bytes: &opened.bytes,
                state: &opened.state,
            };
            // A damaged file must not end the program.
            let adapter = opened
                .title
                .rsplit_once('.')
                .and_then(|(_, ext)| crate::drive::drive_format(opened.app, ext, None))
                .and_then(|format| {
                    maktab_protocol::agents::file_extension(opened.app, format.extension())
                })
                .and_then(|ext| self.engine.for_format(ext));
            let run = || {
                execute(
                    adapter.as_deref().unwrap_or(&*self.engine),
                    self,
                    &ctx,
                    &document,
                    call,
                )
            };
            let (reply, commit) = catch_unwind(AssertUnwindSafe(run))
                .unwrap_or_else(|_| (Err(AgentErrorCode::Internal.into()), Commit::default()));
            if matches!(&reply, Err(error) if error.code == AgentErrorCode::AgentLoopPaused) {
                // Paused by an agent of another workspace. Now its own person sees it too.
                self.pause(&[who.scope], &[who.agent_id]);
            }
            let reply = reply?;
            if commit.is_empty() {
                return Ok(reply);
            }
            if rights()? != allowed {
                continue;
            }
            let pause = commit.pause.clone();
            let write = AgentWrite {
                place,
                person: who.person_id,
                agent: who.agent_id,
                needs: allowed.mode,
                opened: &opened,
            };
            if self.documents.store(&write, commit)? {
                if let Some(pause) = pause {
                    self.pause(&[who.scope, place.scope], &pause.agents);
                }
                return Ok(reply);
            }
        }
        Err(AgentError::hinted(
            AgentErrorCode::Locked,
            "this document keeps changing, try again",
        ))
    }

    /// Stop agents from writing until their people let them go on.
    fn pause(&self, scopes: &[DriveScope], agents: &[ActorId]) {
        let change = GrantChange::Pause(PauseReason::LoopDetected);
        let now = self.clock.now();
        for agent in agents {
            for scope in scopes {
                // An agent of a third workspace isn't found here. The pause in the document
                // holds for it, and its own next call pauses its grant.
                let _ = self.grants.update(*scope, *agent, None, change, now);
            }
        }
    }

    fn list(&self, grant: &AgentGrant, app: Option<AppType>) -> Reply<AgentReply> {
        let mut list = Vec::new();
        for place in &grant.documents {
            let role = self.documents.role(*place, grant.owner_id)?;
            let Some(mode) = effective_mode(grant.mode, role) else {
                continue;
            };
            // No tool could open this one, so it isn't offered.
            let Ok(opened) = self.documents.open(*place) else {
                continue;
            };
            if app.is_some_and(|app| app != opened.app) {
                continue;
            }
            list.push(DocumentSummary {
                document_id: place.document,
                app: opened.app,
                revision: revision_of(self, &opened.bytes, &opened.state),
                title: opened.title,
                mode,
            });
        }
        // Titles are people's words too.
        let revisions: Vec<&str> = list.iter().map(|d| d.revision.as_str()).collect();
        let digest = hex(&sha256(revisions.join("\n").as_bytes()));
        Ok(AgentReply::Documents(UntrustedContent::new(digest, list)))
    }

    fn create(
        &self,
        caller: &Caller,
        grant: &AgentGrant,
        call: &CreateDocument,
        seen: &mut Seen,
    ) -> Reply<AgentReply> {
        let app = call.seed.app();
        seen.app = Some(app);
        let folder = grant.create_folder_id.filter(|_| grant.allow_create);
        let folder = folder.ok_or(AgentErrorCode::Forbidden)?;
        let extension = call.extension()?;
        let adapter = if extension == call.seed.extension() {
            None
        } else {
            Some(
                self.engine
                    .for_format(extension)
                    .ok_or(AgentErrorCode::Unsupported)?,
            )
        };
        let name = call
            .format
            .as_ref()
            .map(|_| format!("{}.{}", call.title.trim(), extension));
        let title = name.as_deref().unwrap_or_else(|| call.title.trim());
        validate_item_name(title).map_err(|_| invalid("the title is empty or too long"))?;
        let ctx = AgentContext {
            agent_id: grant.agent_id,
            agent_name: &grant.display_name,
            person_id: grant.owner_id,
            mode: grant.mode,
            history: true,
            track_units: false,
        };
        let run = || {
            created(
                adapter.as_deref().unwrap_or(&*self.engine),
                self,
                &ctx,
                &call.seed,
            )
        };
        let (bytes, state) = catch_unwind(AssertUnwindSafe(run))
            .unwrap_or_else(|_| Err(AgentErrorCode::Internal.into()))?;
        let revision = revision_of(self, &bytes, &state);
        let first = state.journal.first().ok_or(AgentErrorCode::Internal)?;
        let action_group = first.action_group;
        let now = self.grant(caller)?;
        if now.mode < grant.mode || now.paused.is_some() {
            return Err(AgentErrorCode::Forbidden.into());
        }
        let place = self.documents.create(NewDocument {
            scope: grant.scope,
            folder,
            person: grant.owner_id,
            title,
            app,
            bytes,
            state,
        })?;
        seen.document = Some(place.document);
        let change = GrantChange::Add(place);
        let now = self.clock.now();
        self.grants
            .update(grant.scope, grant.agent_id, None, change, now)?;
        Ok(AgentReply::Changed(ChangeResult {
            document_id: place.document,
            revision,
            action_group,
            changed: vec![TargetPath::ROOT],
            before_style: None,
            paused: false,
        }))
    }

    /// Undo what an agent did in a document, for a person who may edit it. This also works for
    /// someone else's agent, and for one that was removed.
    pub fn undo_agent(
        &self,
        place: GrantedDocument,
        person: ActorId,
        agent: ActorId,
        scope: &UndoScope,
    ) -> Reply<AgentReply> {
        let rights = || -> Reply<Rights> {
            let rights = Rights::of(self.documents.role(place, person)?, AgentGrantMode::Edit)?;
            if rights.mode < AgentGrantMode::Edit {
                return Err(AgentErrorCode::Forbidden.into());
            }
            Ok(rights)
        };
        rights()?;
        let journal = self.documents.open(place)?.state.journal;
        let mut newest_first = journal.into_iter().rev();
        let entry = newest_first.find(|entry| entry.agent_id == Some(agent));
        let entry = entry.ok_or(AgentErrorCode::NotFound)?;
        let who = Acting {
            scope: place.scope,
            agent_id: agent,
            agent_name: entry.agent_name.as_deref().unwrap_or_default(),
            person_id: person,
            // A pause of the agent doesn't hold back a person.
            resumed_at: Some(UnixTime(u64::MAX)),
        };
        let call = AgentCall::UndoAgentChanges(UndoAgentChanges {
            document_id: place.document,
            action_group: scope.action_group,
            since_lsn: scope.since_lsn,
        });
        self.work(place, &who, &call, &rights, &mut Seen::default())
    }
}

/// Forget the turns from before a person let this agent go on.
fn go_on(state: &mut ReviewState, at: UnixTime) {
    let mut newest_first = state.journal.iter().rev();
    let seen = newest_first.find(|entry| entry.at <= at);
    let seen = seen.map_or(0, |entry| entry.lsn);
    state.resumed_lsn = state.resumed_lsn.max(seen);
    let resumed_lsn = state.resumed_lsn;
    state.pause = state.pause.take().filter(|p| p.at_lsn > resumed_lsn);
}
