use std::collections::BTreeSet;
pub type InstanceId = u64;
pub type Id = u64;
#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Owner,
    Editor,
    Commenter,
    #[default]
    Viewer,
}
#[derive(Clone, Copy)]
pub enum Audience {
    Restricted,
    Workspace,
    Anyone,
}
/// What a person lets their agent do, from the least to the most.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum AgentMode {
    Read,
    Comment,
    Suggest,
    Edit,
}
#[derive(Clone, Copy)]
pub struct Policy {
    pub audience: Audience,
    pub expires_ms: Option<u64>,
    pub passcode_required: bool,
    pub otp: bool,
    pub watermarked_view_only: bool,
}
pub enum CloudIntent {
    SignIn,
    Resume(Id),
    SwitchTo(Id),
    SignOut(Id),
    Retry,
    Inspect,
    Follow(Id),
    Stop,
    Invite(Id),
    ChangeRole(Id, Role),
    SetLinkPolicy(u64, Policy),
    Revoke(u64),
    Reply(Id),
    Mention(Id),
    Resolve(Id),
    Reopen(Id),
    Mute,
    Reattach(Id),
    NameVersion(Id),
    Compare(Id, Id),
    RestoreConfirmed(Id),
    Request(Id),
    ApproveAgent(AgentMode),
    ChangeAgentMode(Id, AgentMode),
    RevokeAgent(Id),
    ResumeAgentLoop(Id),
    UndoAgentChanges(Id),
    Refresh,
}
pub struct UnsentIntent(pub CloudIntent);
pub trait UiPort {
    fn dispatch(&self, intent: CloudIntent) -> Result<(), UnsentIntent>;
}
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum Phase {
    Dirty,
    Saved,
    Syncing,
    Synced,
    Offline,
    #[default]
    Locked,
    Recovery,
}
#[derive(Clone, Default)]
pub struct Model {
    pub phase: Phase,
    pub role: Role,
    pub signer: bool,
    pub can_share: bool,
    pub can_request: bool,
    pub link_generation: u64,
    pub frozen_version: Option<Id>,
    pub pending: Option<u32>,
    pub candidates: BTreeSet<Id>,
    pub peers: BTreeSet<Id>,
    pub subscription: u64,
    pub accounts: BTreeSet<Id>,
    pub versions: BTreeSet<Id>,
    pub threads: BTreeSet<Id>,
    /// The agents that this person connected.
    pub agents: BTreeSet<Id>,
    /// Agents that wait for their person after a loop.
    pub paused_agents: BTreeSet<Id>,
    /// Agents that changed this document, whoever connected them.
    pub document_agents: BTreeSet<Id>,
    pub dirty: bool,
    pub locked: bool,
}
impl Model {
    fn permits(&self, intent: &CloudIntent) -> bool {
        use CloudIntent::*;
        if matches!(intent, SignIn | Refresh | Inspect | Stop) {
            return true;
        }
        if let Resume(id) | SignOut(id) = intent {
            return self.accounts.contains(id);
        }
        if self.locked {
            return false;
        }
        let edit = matches!(self.role, Role::Owner | Role::Editor);
        let comment = edit || self.role == Role::Commenter;
        // An agent never gets more than its person has.
        let grantable = match self.role {
            Role::Owner | Role::Editor => AgentMode::Edit,
            Role::Commenter => AgentMode::Comment,
            Role::Viewer => AgentMode::Read,
        };
        match intent {
            SwitchTo(id) => !self.dirty && self.accounts.contains(id),
            Follow(id) => self.peers.contains(id),
            Invite(_) | ChangeRole(..) => self.can_share,
            Revoke(g) | SetLinkPolicy(g, _) => self.can_share && *g == self.link_generation,
            Mention(id) => comment && self.candidates.contains(id),
            Reply(id) | Resolve(id) | Reopen(id) => comment && self.threads.contains(id),
            Reattach(id) => edit && self.threads.contains(id),
            NameVersion(id) | RestoreConfirmed(id) => edit && self.versions.contains(id),
            Compare(a, b) => a != b && self.versions.contains(a) && self.versions.contains(b),
            Request(id) => {
                self.can_request
                    && !self.dirty
                    && self.pending == Some(0)
                    && self.frozen_version == Some(*id)
            }
            ApproveAgent(mode) => *mode <= grantable,
            ChangeAgentMode(id, mode) => self.agents.contains(id) && *mode <= grantable,
            RevokeAgent(id) => self.agents.contains(id),
            ResumeAgentLoop(id) => self.agents.contains(id) && self.paused_agents.contains(id),
            UndoAgentChanges(id) => edit && self.document_agents.contains(id),
            Mute | Retry => true,
            _ => false,
        }
    }
}
pub struct UiEvent {
    pub account_gen: u64,
    pub instance: InstanceId,
    pub seq: u64,
    pub patch: UiPatch,
}
pub enum UiPatch {
    Snapshot(Box<Model>),
    Status(u32),
    Peers {
        subscription: u64,
        ids: BTreeSet<Id>,
    },
}
#[derive(PartialEq, Eq, Debug, Clone, Copy)]
pub enum Effect {
    Ignored,
    Refresh,
    Render,
}
#[derive(Clone)]
pub struct State {
    account_gen: u64,
    instance: InstanceId,
    seq: u64,
    gap: Option<u64>,
    disposed: bool,
    model: Model,
}
impl State {
    pub fn new(account_gen: u64, instance: InstanceId) -> Self {
        Self {
            account_gen,
            instance,
            seq: 0,
            gap: None,
            disposed: false,
            model: Model::default(),
        }
    }
    pub fn model(&self) -> &Model {
        &self.model
    }
    pub fn dispose(&mut self) {
        self.disposed = true;
        self.model = Model::default();
    }
    pub fn submit(&self, intent: CloudIntent, port: &impl UiPort) -> Result<(), UnsentIntent> {
        let accepted = !self.disposed
            && (self.gap.is_none() || matches!(intent, CloudIntent::Refresh | CloudIntent::Stop))
            && self.model.permits(&intent);
        tracing::info!(name:"ui.intent",component="controller",accepted);
        if accepted {
            port.dispatch(intent)
        } else {
            Err(UnsentIntent(intent))
        }
    }
    pub fn apply(&mut self, event: UiEvent) -> Effect {
        if self.disposed
            || event.account_gen != self.account_gen
            || event.instance != self.instance
            || event.seq <= self.seq
        {
            return Effect::Ignored;
        }
        if !matches!(event.patch, UiPatch::Snapshot(_)) {
            if let Some(high) = self.gap {
                self.gap = Some(high.max(event.seq));
                return Effect::Ignored;
            }
            if event.seq != self.seq + 1 {
                self.gap = Some(event.seq);
                return Effect::Refresh;
            }
        }
        if self.gap.is_some_and(|high| event.seq < high) {
            return Effect::Ignored;
        }
        self.seq = event.seq;
        match event.patch {
            UiPatch::Snapshot(m) => {
                self.model = *m;
                self.gap = None;
            }
            UiPatch::Status(count) => self.model.pending = Some(count),
            UiPatch::Peers { subscription, ids } if subscription == self.model.subscription => {
                self.model.peers = ids
            }
            _ => return Effect::Ignored,
        }
        Effect::Render
    }
}
