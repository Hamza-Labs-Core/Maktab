//! Which agent may do what, for whom, in which documents and until when.
//!
//! A person approves a grant, and only that person changes or removes it. A program proves its
//! grant with a key. The person sees the key once, and the server keeps only its digest.
use super::{
    invalid,
    operations::{AgentService, Caller},
    Reply,
};
use maktab_crypto::{
    base64url_decode, base64url_encode, constant_time_eq, random_array, sha256, SecretString,
};
use maktab_protocol::{
    agents::{
        AgentError, AgentErrorCode, AgentGrantMode, AgentRuntime, AGENT_RATE_PER_MINUTE,
        MAX_GRANT_DAYS, MAX_GRANT_SECS,
    },
    auth::UnixTime,
    drive::DriveScope,
    sharing::ShareRole,
    ActorId, DocumentId, TenantId, WorkspaceId,
};
use serde::Serialize;
use std::{
    fmt,
    sync::{Mutex, MutexGuard},
};
use uuid::Uuid;
use zeroize::Zeroizing;

pub const MAX_GRANT_DOCUMENTS: usize = 200;

const KEY_PREFIX: &str = "mka_";
/// The tenant, the workspace, the agent and the secret.
const KEY_BYTES: usize = 16 + 16 + 16 + 32;
/// The same as base64url text.
const KEY_CHARS: usize = (KEY_BYTES * 4).div_ceil(3);

/// Why an agent is paused.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PauseReason {
    /// It kept answering another agent. It can still read.
    LoopDetected,
    /// Its person paused it. It can't do anything.
    OwnerPaused,
}

impl PauseReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LoopDetected => "loop_detected",
            Self::OwnerPaused => "owner_paused",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        match code {
            "loop_detected" => Some(Self::LoopDetected),
            "owner_paused" => Some(Self::OwnerPaused),
            _ => None,
        }
    }
}

/// One document of a grant. It may be in another workspace, when it was shared from there.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub struct GrantedDocument {
    #[serde(flatten)]
    pub scope: DriveScope,
    #[serde(rename = "document_id")]
    pub document: DocumentId,
}

/// What a person allows one agent to do. As JSON it is what that person may see.
#[derive(Clone, PartialEq, Serialize)]
pub struct AgentGrant {
    #[serde(skip)]
    pub scope: DriveScope,
    pub agent_id: ActorId,
    pub owner_id: ActorId,
    pub display_name: String,
    /// The program, such as `claude-code`.
    pub client_id: String,
    /// The digest of its key. `None` for a program that signs in another way.
    #[serde(skip)]
    pub key_sha256: Option<[u8; 32]>,
    pub mode: AgentGrantMode,
    pub allow_create: bool,
    /// Where new documents go.
    pub create_folder_id: Option<Uuid>,
    pub rate_per_minute: u32,
    pub paused: Option<PauseReason>,
    pub created_at: UnixTime,
    /// At most 90 days after `created_at`.
    pub expires_at: UnixTime,
    pub revoked_at: Option<UnixTime>,
    /// When its person last let it go on. Earlier turns no longer count as a loop.
    pub resumed_at: Option<UnixTime>,
    pub documents: Vec<GrantedDocument>,
}

impl fmt::Debug for AgentGrant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AgentGrant")
            .field("agent_id", &self.agent_id)
            .field("mode", &self.mode)
            .field("paused", &self.paused)
            .finish_non_exhaustive()
    }
}

impl AgentGrant {
    /// Whether the agent may do anything at all.
    pub fn check(&self, now: UnixTime) -> Reply<()> {
        let end = self.expires_at.min(self.created_at.plus(MAX_GRANT_SECS));
        let refused = if self.revoked_at.is_some() {
            AgentErrorCode::GrantRevoked
        } else if now >= end {
            AgentErrorCode::GrantExpired
        } else if self.paused == Some(PauseReason::OwnerPaused) {
            AgentErrorCode::GrantPaused
        } else {
            return Ok(());
        };
        Err(refused.into())
    }
}

/// What a person approves.
#[derive(Clone)]
pub struct NewGrant {
    pub display_name: String,
    pub client_id: String,
    pub mode: AgentGrantMode,
    pub allow_create: bool,
    pub create_folder_id: Option<Uuid>,
    /// 1 to 90.
    pub days: u64,
    pub documents: Vec<GrantedDocument>,
}

/// A new grant with its key. Nothing can show the key again.
pub struct Approved {
    pub grant: AgentGrant,
    pub key: SecretString,
}

/// One change to a grant.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GrantChange {
    Mode(AgentGrantMode),
    /// A new end, at most 90 days after the grant was approved.
    End(UnixTime),
    Pause(PauseReason),
    Resume,
    Revoke,
    /// A document that the agent created.
    Add(GrantedDocument),
}

impl GrantChange {
    /// The code of this change in the regional audit chain.
    pub const fn audit_code(self) -> &'static str {
        match self {
            Self::Revoke => "agent.grant.revoked",
            Self::Pause(PauseReason::LoopDetected) => "agent.loop.paused",
            _ => "agent.grant.changed",
        }
    }

    /// The grant after this change, or `None` when nothing changes. Every store uses this.
    pub fn applied(self, grant: &AgentGrant, now: UnixTime) -> Reply<Option<AgentGrant>> {
        if grant.revoked_at.is_some() {
            return match self {
                Self::Revoke => Ok(None),
                _ => Err(AgentErrorCode::GrantRevoked.into()),
            };
        }
        let mut next = grant.clone();
        match self {
            Self::Mode(mode) => next.mode = mode,
            Self::End(end) => {
                if end <= now || end > grant.created_at.plus(MAX_GRANT_SECS) {
                    return Err(invalid("access ends 1 to 90 days after it was approved"));
                }
                next.expires_at = end;
            }
            Self::Pause(reason) => {
                // What the person decided stays.
                if grant.paused != Some(PauseReason::OwnerPaused) {
                    next.paused = Some(reason);
                }
            }
            Self::Resume => {
                next.paused = None;
                next.resumed_at = Some(now);
            }
            Self::Revoke => next.revoked_at = Some(now),
            Self::Add(document) => {
                if !next.documents.contains(&document) {
                    if next.documents.len() >= MAX_GRANT_DOCUMENTS {
                        return Err(AgentErrorCode::TooLarge.into());
                    }
                    next.documents.push(document);
                }
            }
        }
        Ok((next != *grant).then_some(next))
    }
}

/// Where grants are kept. Each write also adds its record to the regional audit chain, in the
/// same step.
pub trait GrantStore: Send + Sync {
    /// Keep a new grant, with the audit code `agent.grant.approved`.
    fn insert(&self, grant: &AgentGrant, now: UnixTime) -> Reply<()>;
    fn find(&self, scope: DriveScope, agent: ActorId) -> Reply<Option<AgentGrant>>;
    /// Every grant of one person in a workspace, also the ended ones.
    fn owned_by(&self, scope: DriveScope, owner: ActorId) -> Reply<Vec<AgentGrant>>;
    /// Change a grant and return it. With an `owner`, only that person's own.
    fn update(
        &self,
        scope: DriveScope,
        agent: ActorId,
        owner: Option<ActorId>,
        change: GrantChange,
        now: UnixTime,
    ) -> Reply<AgentGrant>;
}

#[derive(Default)]
struct Kept {
    grants: Vec<AgentGrant>,
    audit: Vec<(&'static str, ActorId)>,
}

/// Grants in memory, for tests and local servers.
#[derive(Default)]
pub struct MemoryGrants(Mutex<Kept>);

impl MemoryGrants {
    fn kept(&self) -> MutexGuard<'_, Kept> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The audit codes so far, each with its agent.
    pub fn audit(&self) -> Vec<(&'static str, ActorId)> {
        self.kept().audit.clone()
    }
}

impl GrantStore for MemoryGrants {
    fn insert(&self, grant: &AgentGrant, _: UnixTime) -> Reply<()> {
        let mut kept = self.kept();
        kept.grants.push(grant.clone());
        kept.audit.push(("agent.grant.approved", grant.agent_id));
        Ok(())
    }

    fn find(&self, scope: DriveScope, agent: ActorId) -> Reply<Option<AgentGrant>> {
        let kept = self.kept();
        let mut grants = kept.grants.iter();
        let found = grants.find(|g| g.scope == scope && g.agent_id == agent);
        Ok(found.cloned())
    }

    fn owned_by(&self, scope: DriveScope, owner: ActorId) -> Reply<Vec<AgentGrant>> {
        let kept = self.kept();
        let grants = kept.grants.iter();
        let own = grants.filter(|g| g.scope == scope && g.owner_id == owner);
        Ok(own.cloned().collect())
    }

    fn update(
        &self,
        scope: DriveScope,
        agent: ActorId,
        owner: Option<ActorId>,
        change: GrantChange,
        now: UnixTime,
    ) -> Reply<AgentGrant> {
        let mut kept = self.kept();
        let mut grants = kept.grants.iter_mut();
        let grant = grants
            .find(|g| {
                g.scope == scope && g.agent_id == agent && owner.is_none_or(|o| o == g.owner_id)
            })
            .ok_or(AgentErrorCode::NotFound)?;
        let Some(next) = change.applied(grant, now)? else {
            return Ok(grant.clone());
        };
        *grant = next.clone();
        kept.audit.push((change.audit_code(), agent));
        Ok(next)
    }
}

/// A name as people read it, without marks that change how its letters show.
fn name(text: &str, most: usize) -> Reply<String> {
    let text = text.trim();
    let is_hidden = |c: char| {
        c.is_control()
            || matches!(
                c,
                '\u{200B}' | '\u{200E}' | '\u{200F}' | '\u{202A}'
                    ..='\u{202E}' | '\u{2060}'..='\u{2069}' | '\u{FEFF}'
            )
    };
    if (1..=most).contains(&text.chars().count()) && !text.contains(is_hidden) {
        Ok(text.to_owned())
    } else {
        Err(invalid("a name is empty, too long or has hidden marks"))
    }
}

impl AgentService {
    /// Connect an agent for `owner`. The caller has already checked who `owner` is.
    pub fn approve(&self, scope: DriveScope, owner: ActorId, new: NewGrant) -> Reply<Approved> {
        let display_name = name(&new.display_name, 80)?;
        let client_id = name(&new.client_id, 120)?;
        if !(1..=MAX_GRANT_DAYS).contains(&new.days) {
            return Err(invalid("access ends after 1 to 90 days"));
        }
        if new.allow_create && new.create_folder_id.is_none() {
            return Err(invalid("choose a folder for new documents"));
        }
        if new.documents.is_empty() && !new.allow_create {
            return Err(invalid("choose at least one document"));
        }
        if new.documents.len() > MAX_GRANT_DOCUMENTS {
            return Err(AgentErrorCode::TooLarge.into());
        }
        let mut documents = Vec::with_capacity(new.documents.len());
        for document in new.documents {
            if documents.contains(&document) {
                continue;
            }
            let is_here = document.scope.region == self.region;
            if !is_here || self.documents.role(document, owner)? == ShareRole::None {
                return Err(AgentErrorCode::NotFound.into());
            }
            documents.push(document);
        }
        let agent_id = ActorId(self.new_id()?);
        let key = self.new_key(scope, agent_id)?;
        let now = self.clock.now();
        let grant = AgentGrant {
            scope,
            agent_id,
            owner_id: owner,
            display_name,
            client_id,
            key_sha256: Some(sha256(key.expose().as_bytes())),
            mode: new.mode,
            allow_create: new.allow_create,
            create_folder_id: new.create_folder_id,
            rate_per_minute: AGENT_RATE_PER_MINUTE,
            paused: None,
            created_at: now,
            expires_at: now.plus(new.days * 24 * 60 * 60),
            revoked_at: None,
            resumed_at: None,
            documents,
        };
        self.grants.insert(&grant, now)?;
        tracing::info!(
            name: "agent.grant.create",
            agent_id = agent_id.0.as_u128(),
            actor_id = owner.0.as_u128(),
            workspace_id = scope.workspace_id.0.as_u128(),
            outcome = "ok",
            "agent connected"
        );
        Ok(Approved { grant, key })
    }

    fn new_key(&self, scope: DriveScope, agent: ActorId) -> Reply<SecretString> {
        let secret = random_array::<32>(&*self.rng).map_err(|_| AgentErrorCode::Internal)?;
        let secret = Zeroizing::new(secret);
        let mut bytes = Zeroizing::new(Vec::with_capacity(KEY_BYTES));
        for id in [scope.tenant_id.0, scope.workspace_id.0, agent.0] {
            bytes.extend_from_slice(id.as_bytes());
        }
        bytes.extend_from_slice(secret.as_slice());
        let text = Zeroizing::new(base64url_encode(&bytes));
        Ok(SecretString::new(format!("{KEY_PREFIX}{}", text.as_str())))
    }

    pub fn grants_of(&self, scope: DriveScope, owner: ActorId) -> Reply<Vec<AgentGrant>> {
        self.grants.owned_by(scope, owner)
    }

    /// Change one of the grants of `owner`. The agent's next call already follows it.
    pub fn change_grant(
        &self,
        scope: DriveScope,
        owner: ActorId,
        agent: ActorId,
        change: GrantChange,
    ) -> Reply<AgentGrant> {
        let now = self.clock.now();
        let grant = self.grants.update(scope, agent, Some(owner), change, now)?;
        if change == GrantChange::Revoke {
            tracing::info!(
                name: "agent.grant.revoke",
                agent_id = agent.0.as_u128(),
                actor_id = owner.0.as_u128(),
                workspace_id = scope.workspace_id.0.as_u128(),
                outcome = "ok",
                "agent removed"
            );
        }
        Ok(grant)
    }

    /// The agent that a key belongs to. Its grant is checked on every call, not here.
    pub fn authenticate(&self, key: &str) -> Reply<Caller> {
        let unknown = || AgentError::new(AgentErrorCode::Unauthorized);
        let text = key.strip_prefix(KEY_PREFIX).ok_or_else(unknown)?;
        if text.len() != KEY_CHARS {
            return Err(unknown());
        }
        let bytes = Zeroizing::new(base64url_decode(text).map_err(|_| unknown())?);
        let id = |at: usize| {
            let id = bytes.get(at..at + 16).and_then(|id| id.try_into().ok());
            id.map(Uuid::from_bytes).ok_or_else(unknown)
        };
        let caller = Caller {
            scope: DriveScope {
                tenant_id: TenantId(id(0)?),
                workspace_id: WorkspaceId(id(16)?),
                region: self.region,
            },
            agent_id: ActorId(id(32)?),
        };
        let grant = self.grants.find(caller.scope, caller.agent_id)?;
        let given = sha256(key.as_bytes());
        match grant.and_then(|grant| grant.key_sha256) {
            Some(known) if constant_time_eq(&known, &given) => Ok(caller),
            _ => Err(unknown()),
        }
    }
}
