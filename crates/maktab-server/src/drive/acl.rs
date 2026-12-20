//! The single authority for effective Drive permissions (S06-02).
//!
//! [`resolve_path`] is the pure role matrix: it walks an item's closure path from the item
//! to the workspace root by ascending depth, stops after the first `restricted` item, and
//! combines ownership with user, group and workspace grants. [`decide`] maps an
//! [`Authority`] and a [`ShareAction`] to a decision. [`AclAuthority`] feeds both from the
//! regional primary inside the caller's scoped transaction and never answers from a cache
//! without first reading the workspace `acl_epoch` from that primary.
//!
//! Hidden or absent resources are [`Denied::Hidden`] (404). A disallowed action on a
//! visible resource is [`Denied::Forbidden`] (403). Unavailable policy state denies.

use crate::clock::Clock;
use crate::drive::{
    DriveAuthorizer, DriveDbRole, DriveError, DriveItemRow, DriveTxBackend, OutboxInsert, ScopedTx,
};
use maktab_crypto::share::ShareKeys;
use maktab_crypto::{Mac32, SecureRandom};
use maktab_protocol::auth::UnixTime;
use maktab_protocol::drive::{
    AccessBoundary, AclEpoch, DriveErrorCode, DriveScope, EventId, ItemId, Revision,
};
use maktab_protocol::sharing::{
    ChallengeId, EpochResponse, GrantSource, GroupId, InviteId, LinkAudience, LinkId,
    PermissionsResponse, PutPermissionRequest, ShareAction, ShareDecision, ShareRole, SubjectKind,
};
use maktab_protocol::ActorId;
use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

/// Why access was refused.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Denied {
    /// The resource is hidden from the caller or does not exist (404).
    Hidden,
    /// The resource is visible but the action is not allowed (403).
    Forbidden,
    /// Policy state could not be read from the primary. Access is denied, never assumed.
    Unavailable,
}

impl Denied {
    pub const fn error_code(self) -> DriveErrorCode {
        match self {
            Self::Hidden => DriveErrorCode::NotFound,
            Self::Forbidden => DriveErrorCode::Forbidden,
            Self::Unavailable => DriveErrorCode::Unavailable,
        }
    }

    pub const fn decision(self) -> ShareDecision {
        match self {
            Self::Hidden => ShareDecision::Hidden,
            Self::Forbidden => ShareDecision::Forbidden,
            Self::Unavailable => ShareDecision::Unavailable,
        }
    }
}

impl From<Denied> for DriveError {
    fn from(denied: Denied) -> Self {
        DriveError::new(denied.error_code())
    }
}

/// How a principal stands in the workspace.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Standing {
    /// Active workspace account. Matches user, group and workspace grants.
    Member,
    /// Explicitly invited guest. Matches user and group grants, never workspace grants.
    Guest,
}

impl Standing {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Member => "member",
            Self::Guest => "guest",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        match code {
            "member" => Some(Self::Member),
            "guest" => Some(Self::Guest),
            _ => None,
        }
    }
}

/// Row of `workspace_members`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MemberRow {
    pub standing: Standing,
    pub active: bool,
    pub expires_at: Option<UnixTime>,
}

impl MemberRow {
    /// An active row whose expiry, if any, is still in the future.
    pub fn is_current(&self, now: UnixTime) -> bool {
        self.active
            && self
                .expires_at
                .is_none_or(|expiry| now.secs() < expiry.secs())
    }
}

/// An authenticated caller. `tenant_bound` is true only when the session's issuer binding
/// was validated for the tenant in scope.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Actor {
    pub actor_id: ActorId,
    pub tenant_bound: bool,
}

impl Actor {
    pub const fn bound(actor_id: ActorId) -> Self {
        Self {
            actor_id,
            tenant_bound: true,
        }
    }
}

/// A validated principal with its active group memberships in scope.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Principal {
    pub actor_id: ActorId,
    pub standing: Standing,
    pub groups: BTreeSet<GroupId>,
}

/// One item on the closure path, self first.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PathNode {
    pub item_id: ItemId,
    pub owner_id: ActorId,
    pub boundary: AccessBoundary,
    pub trashed: bool,
    pub is_root: bool,
    pub depth: u32,
}

/// Subject of an ACL entry.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum AclSubject {
    User(ActorId),
    Group(GroupId),
    /// Every active member of the workspace in scope (never guests).
    Workspace,
}

impl AclSubject {
    pub const fn kind(self) -> SubjectKind {
        match self {
            Self::User(_) => SubjectKind::User,
            Self::Group(_) => SubjectKind::Group,
            Self::Workspace => SubjectKind::Workspace,
        }
    }

    /// Stored `subject_id`. A workspace subject is always the workspace in scope.
    pub fn id(self, scope: DriveScope) -> Uuid {
        match self {
            Self::User(actor) => actor.0,
            Self::Group(group) => group.0,
            Self::Workspace => scope.workspace_id.0,
        }
    }

    /// Rebuild from stored columns. A workspace subject naming another workspace is invalid.
    pub fn from_parts(kind: SubjectKind, id: Uuid, scope: DriveScope) -> Option<Self> {
        match kind {
            SubjectKind::User => Some(Self::User(ActorId(id))),
            SubjectKind::Group => Some(Self::Group(GroupId(id))),
            SubjectKind::Workspace => (id == scope.workspace_id.0).then_some(Self::Workspace),
        }
    }
}

/// Row of `acl_entries`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AclEntryRow {
    pub item_id: ItemId,
    pub subject: AclSubject,
    pub role: ShareRole,
    pub signer: bool,
}

/// Outcome of the pure path walk.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Grant {
    pub role: ShareRole,
    pub signer: bool,
    pub source: GrantSource,
    pub source_item: Option<ItemId>,
}

/// Effective rights of one principal on one item at one workspace epoch.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Effective {
    pub role: ShareRole,
    pub signer: bool,
    pub source: GrantSource,
    pub source_item: Option<ItemId>,
    pub epoch: AclEpoch,
}

fn subject_matches(principal: &Principal, subject: AclSubject) -> bool {
    match subject {
        AclSubject::User(actor) => actor == principal.actor_id,
        AclSubject::Group(group) => principal.groups.contains(&group),
        AclSubject::Workspace => principal.standing == Standing::Member,
    }
}

/// The role matrix.
///
/// `path` is the closure path of the item: the item itself at depth 0, then each ancestor
/// by ascending depth, ending at the workspace root. A missing self row, a gap in depth,
/// a path that does not end at the root or (unless `include_trashed`) any trashed item on
/// it hides the item. The walk includes the first `restricted` item and stops there, so
/// grants and ownership above a restriction never flow through it.
///
/// Direct ownership is Owner. Ownership of an included ancestor is an inherited Owner.
/// Otherwise the role is the highest matching user, group or workspace grant, and `signer`
/// is the OR of every matching grant's signer flag. No role and no signer hides the item.
pub fn resolve_path(
    principal: &Principal,
    path: &[PathNode],
    entries: &[AclEntryRow],
    include_trashed: bool,
) -> Result<Grant, Denied> {
    let Some(last) = path.last() else {
        return Err(Denied::Hidden);
    };
    if !last.is_root {
        return Err(Denied::Hidden);
    }
    for (index, node) in path.iter().enumerate() {
        let expected_depth = u32::try_from(index).map_err(|_| Denied::Hidden)?;
        let is_last = index + 1 == path.len();
        if node.depth != expected_depth || (node.is_root && !is_last) {
            return Err(Denied::Hidden);
        }
        if node.trashed && !include_trashed {
            return Err(Denied::Hidden);
        }
    }

    let mut grant = Grant {
        role: ShareRole::None,
        signer: false,
        source: GrantSource::None,
        source_item: None,
    };
    for node in path {
        let direct = node.depth == 0;
        if node.owner_id == principal.actor_id && grant.role < ShareRole::Owner {
            grant.role = ShareRole::Owner;
            grant.source = if direct {
                GrantSource::Owner
            } else {
                GrantSource::InheritedOwner
            };
            grant.source_item = Some(node.item_id);
        }
        for entry in entries
            .iter()
            .filter(|entry| entry.item_id == node.item_id)
            .filter(|entry| subject_matches(principal, entry.subject))
        {
            let source = if direct {
                GrantSource::Direct
            } else {
                GrantSource::Inherited
            };
            if entry.role > grant.role {
                grant.role = entry.role;
                grant.source = source;
                grant.source_item = Some(node.item_id);
            }
            if entry.signer {
                grant.signer = true;
                if grant.source == GrantSource::None {
                    grant.source = source;
                    grant.source_item = Some(node.item_id);
                }
            }
        }
        if node.boundary == AccessBoundary::Restricted {
            break;
        }
    }

    if grant.role == ShareRole::None && !grant.signer {
        return Err(Denied::Hidden);
    }
    Ok(grant)
}

/// Organization sharing policy. History and export are separate checks from the role.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ShareOrgPolicy {
    /// Viewers may download or range-read native content.
    pub allow_download: bool,
    /// Lowest role that may read version history, if anyone may.
    pub history_min_role: Option<ShareRole>,
    /// Lowest role that may export, if anyone may.
    pub export_min_role: Option<ShareRole>,
    /// `anyone` links may be created.
    pub allow_anyone_links: bool,
    /// Highest role a link may carry.
    pub max_link_role: ShareRole,
    /// Longest link lifetime, in seconds.
    pub max_link_ttl_secs: u64,
    /// Longest invitation lifetime, in seconds.
    pub max_invite_ttl_secs: u64,
    /// Link sessions may write only with a verified identity.
    pub verified_identity_for_writes: bool,
}

impl Default for ShareOrgPolicy {
    fn default() -> Self {
        Self {
            allow_download: true,
            history_min_role: Some(ShareRole::Editor),
            export_min_role: Some(ShareRole::Viewer),
            allow_anyone_links: true,
            max_link_role: ShareRole::Editor,
            max_link_ttl_secs: 90 * 24 * 3600,
            max_invite_ttl_secs: 30 * 24 * 3600,
            verified_identity_for_writes: true,
        }
    }
}

/// The cap of one share-link session. It never unions with a signed-in session's rights.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LinkCap {
    pub role: ShareRole,
    pub tiles_only: bool,
    pub verified_identity: bool,
    pub epoch: AclEpoch,
    pub generation: u64,
}

/// What a request acts under: an account's effective rights or a link session's cap.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Authority {
    Account {
        item_id: ItemId,
        effective: Effective,
    },
    Link {
        item_id: ItemId,
        cap: LinkCap,
    },
}

impl Authority {
    pub const fn item_id(&self) -> ItemId {
        match self {
            Self::Account { item_id, .. } | Self::Link { item_id, .. } => *item_id,
        }
    }

    pub const fn epoch(&self) -> AclEpoch {
        match self {
            Self::Account { effective, .. } => effective.epoch,
            Self::Link { cap, .. } => cap.epoch,
        }
    }

    pub const fn role(&self) -> ShareRole {
        match self {
            Self::Account { effective, .. } => effective.role,
            Self::Link { cap, .. } => cap.role,
        }
    }
}

fn at_least(role: ShareRole, needed: ShareRole) -> Result<(), Denied> {
    if role >= needed {
        Ok(())
    } else if role >= ShareRole::Viewer {
        Err(Denied::Forbidden)
    } else {
        Err(Denied::Hidden)
    }
}

fn when(role: ShareRole, allowed: bool) -> Result<(), Denied> {
    at_least(role, ShareRole::Viewer)?;
    if allowed {
        Ok(())
    } else {
        Err(Denied::Forbidden)
    }
}

fn min_role_allows(role: ShareRole, min: Option<ShareRole>) -> bool {
    min.is_some_and(|needed| role >= needed)
}

/// Decide one action under one authority.
///
/// Viewer reads current native content unless policy forbids download. Commenter adds
/// discussions, Editor changes content and snapshots, Owner manages grants, links and
/// deletion. History and export need their own policy allowance. Signer alone opens only
/// an assigned Sign ceremony. A link session is bounded by its own cap, never grants
/// history, signing, management or offline sync, and a tiles-only session may only open
/// the shell, list and fetch watermarked tiles.
pub fn decide(
    authority: &Authority,
    action: ShareAction,
    policy: &ShareOrgPolicy,
) -> Result<(), Denied> {
    match authority {
        Authority::Account { effective, .. } => {
            let role = effective.role;
            match action {
                ShareAction::OpenSignCeremony => {
                    if effective.signer {
                        Ok(())
                    } else {
                        when(role, false)
                    }
                }
                ShareAction::Open
                | ShareAction::View
                | ShareAction::List
                | ShareAction::Tile
                | ShareAction::Source
                | ShareAction::TextLayer
                | ShareAction::Thumbnail
                | ShareAction::Print
                | ShareAction::Copy
                | ShareAction::Socket => at_least(role, ShareRole::Viewer),
                ShareAction::Download | ShareAction::Range | ShareAction::OfflineSync => {
                    when(role, policy.allow_download)
                }
                ShareAction::Comment => at_least(role, ShareRole::Commenter),
                ShareAction::Edit => at_least(role, ShareRole::Editor),
                ShareAction::ManageAccess | ShareAction::ManageLinks | ShareAction::Delete => {
                    at_least(role, ShareRole::Owner)
                }
                ShareAction::History => when(role, min_role_allows(role, policy.history_min_role)),
                ShareAction::Export => when(role, min_role_allows(role, policy.export_min_role)),
            }
        }
        Authority::Link { cap, .. } => {
            // A link never carries more than Editor, whatever the stored value says.
            let role = cap.role.min(ShareRole::Editor);
            let may_write = cap.verified_identity || !policy.verified_identity_for_writes;
            match action {
                ShareAction::Open | ShareAction::List | ShareAction::Tile => {
                    at_least(role, ShareRole::Viewer)
                }
                _ if cap.tiles_only => when(role, false),
                ShareAction::View
                | ShareAction::Source
                | ShareAction::TextLayer
                | ShareAction::Thumbnail
                | ShareAction::Print
                | ShareAction::Copy
                | ShareAction::Socket => at_least(role, ShareRole::Viewer),
                ShareAction::Download | ShareAction::Range => when(role, policy.allow_download),
                ShareAction::Comment => {
                    at_least(role, ShareRole::Commenter)?;
                    when(role, may_write)
                }
                ShareAction::Edit => {
                    at_least(role, ShareRole::Editor)?;
                    when(role, may_write)
                }
                ShareAction::Export => when(role, min_role_allows(role, policy.export_min_role)),
                ShareAction::History
                | ShareAction::OpenSignCeremony
                | ShareAction::ManageAccess
                | ShareAction::ManageLinks
                | ShareAction::Delete
                | ShareAction::OfflineSync => when(role, false),
            }
        }
    }
}

/// Proof that one action on one item was authorized against the primary. A permit is
/// consumed by the release it authorizes, so every frame, chunk and tile needs a fresh one.
#[derive(Debug, Eq, PartialEq)]
pub struct Permit {
    item_id: ItemId,
    action: ShareAction,
    role: ShareRole,
    epoch: AclEpoch,
    generation: Option<u64>,
}

impl Permit {
    pub(crate) fn new(authority: &Authority, action: ShareAction) -> Self {
        Self {
            item_id: authority.item_id(),
            action,
            role: authority.role(),
            epoch: authority.epoch(),
            generation: match authority {
                Authority::Account { .. } => None,
                Authority::Link { cap, .. } => Some(cap.generation),
            },
        }
    }

    pub fn item_id(&self) -> ItemId {
        self.item_id
    }

    pub fn action(&self) -> ShareAction {
        self.action
    }

    pub fn role(&self) -> ShareRole {
        self.role
    }

    pub fn epoch(&self) -> AclEpoch {
        self.epoch
    }

    /// Link generation for a link session, `None` for an account.
    pub fn generation(&self) -> Option<u64> {
        self.generation
    }
}

/// Row lock taken when reading a share link.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RowLock {
    None,
    /// `FOR SHARE`: final release decisions.
    Shared,
    /// `FOR UPDATE`: mutating transactions.
    Exclusive,
}

/// Row of `invites`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InviteRow {
    pub invite_id: InviteId,
    pub item_id: ItemId,
    pub issuer_id: ActorId,
    pub email_mac: Mac32,
    pub email_cipher: Vec<u8>,
    pub token_mac: Mac32,
    pub role: ShareRole,
    pub signer: bool,
    pub expires_at: UnixTime,
    pub accepted_by: Option<ActorId>,
    pub revoked_at: Option<UnixTime>,
}

/// Row of `share_links`. The passcode is a PHC string and never formats.
#[derive(Clone, Eq, PartialEq)]
pub struct LinkRow {
    pub link_id: LinkId,
    pub item_id: ItemId,
    pub token_mac: Mac32,
    pub audience: LinkAudience,
    pub role: ShareRole,
    pub tiles_only: bool,
    pub passcode_phc: Option<String>,
    pub otp_required: bool,
    pub expires_at: UnixTime,
    pub generation: u64,
    pub revoked_at: Option<UnixTime>,
}

impl core::fmt::Debug for LinkRow {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("LinkRow")
            .field("link_id", &self.link_id)
            .field("item_id", &self.item_id)
            .field("audience", &self.audience)
            .field("role", &self.role)
            .field("tiles_only", &self.tiles_only)
            .field("has_passcode", &self.passcode_phc.is_some())
            .field("otp_required", &self.otp_required)
            .field("generation", &self.generation)
            .finish_non_exhaustive()
    }
}

impl LinkRow {
    /// Not revoked and not yet at its expiry.
    pub fn is_live(&self, now: UnixTime) -> bool {
        self.revoked_at.is_none() && now.secs() < self.expires_at.secs()
    }
}

/// Row of `link_challenges`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ChallengeRow {
    pub challenge_id: ChallengeId,
    pub link_id: LinkId,
    pub generation: u64,
    pub browser_mac: Mac32,
    pub email_mac: Mac32,
    pub code_mac: Mac32,
    pub attempts: u32,
    pub expires_at: UnixTime,
    pub consumed_at: Option<UnixTime>,
}

/// Row of `link_sessions`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SessionRow {
    pub session_mac: Mac32,
    pub link_id: LinkId,
    pub generation: u64,
    pub actor_id: Option<ActorId>,
    pub identity_mac: Option<Mac32>,
    pub expires_at: UnixTime,
    pub revoked_at: Option<UnixTime>,
}

/// Database operations behind the single authority, invitations, links and the gateway.
/// Every method runs inside the caller's scoped transaction on the regional primary.
pub trait AclTxBackend {
    /// Closure path of an item: itself at depth 0, then ancestors by ascending depth.
    fn acl_path(&mut self, scope: DriveScope, item_id: ItemId)
        -> Result<Vec<PathNode>, DriveError>;
    /// ACL entries on the item and every ancestor.
    fn acl_path_entries(
        &mut self,
        scope: DriveScope,
        item_id: ItemId,
    ) -> Result<Vec<AclEntryRow>, DriveError>;
    fn acl_member(
        &mut self,
        scope: DriveScope,
        principal: ActorId,
    ) -> Result<Option<MemberRow>, DriveError>;
    fn acl_groups_of(
        &mut self,
        scope: DriveScope,
        principal: ActorId,
    ) -> Result<Vec<GroupId>, DriveError>;
    fn acl_group_exists(&mut self, scope: DriveScope, group: GroupId) -> Result<bool, DriveError>;
    /// Insert or replace an entry. With `keep_higher` an existing grant is never lowered.
    fn acl_upsert_entry(
        &mut self,
        scope: DriveScope,
        entry: &AclEntryRow,
        keep_higher: bool,
    ) -> Result<(), DriveError>;
    fn acl_delete_entry(
        &mut self,
        scope: DriveScope,
        item_id: ItemId,
        subject: AclSubject,
    ) -> Result<bool, DriveError>;
    fn acl_set_boundary(
        &mut self,
        scope: DriveScope,
        item_id: ItemId,
        boundary: AccessBoundary,
    ) -> Result<Revision, DriveError>;
    fn acl_set_owner(
        &mut self,
        scope: DriveScope,
        item_id: ItemId,
        owner: ActorId,
    ) -> Result<Revision, DriveError>;
    /// Add a guest row for an accepted invitation. An existing row is left untouched.
    fn acl_insert_guest(&mut self, scope: DriveScope, principal: ActorId)
        -> Result<(), DriveError>;

    // Identity projection (`maktab_drive_admin`).
    fn acl_put_member(
        &mut self,
        scope: DriveScope,
        principal: ActorId,
        member: &MemberRow,
    ) -> Result<(), DriveError>;
    fn acl_remove_member(
        &mut self,
        scope: DriveScope,
        principal: ActorId,
    ) -> Result<bool, DriveError>;
    fn acl_put_group(&mut self, scope: DriveScope, group: GroupId) -> Result<(), DriveError>;
    fn acl_remove_group(&mut self, scope: DriveScope, group: GroupId) -> Result<bool, DriveError>;
    fn acl_put_group_member(
        &mut self,
        scope: DriveScope,
        group: GroupId,
        principal: ActorId,
    ) -> Result<(), DriveError>;
    fn acl_remove_group_member(
        &mut self,
        scope: DriveScope,
        group: GroupId,
        principal: ActorId,
    ) -> Result<bool, DriveError>;

    fn invite_insert(&mut self, scope: DriveScope, invite: &InviteRow) -> Result<(), DriveError>;
    fn invite_get(
        &mut self,
        scope: DriveScope,
        invite_id: InviteId,
        lock: RowLock,
    ) -> Result<Option<InviteRow>, DriveError>;
    fn invite_set_token(
        &mut self,
        scope: DriveScope,
        invite_id: InviteId,
        token_mac: &Mac32,
    ) -> Result<(), DriveError>;
    fn invite_mark_accepted(
        &mut self,
        scope: DriveScope,
        invite_id: InviteId,
        actor: ActorId,
    ) -> Result<(), DriveError>;
    fn invite_mark_revoked(
        &mut self,
        scope: DriveScope,
        invite_id: InviteId,
        now: UnixTime,
    ) -> Result<(), DriveError>;

    fn link_insert(&mut self, scope: DriveScope, link: &LinkRow) -> Result<(), DriveError>;
    fn link_get(
        &mut self,
        scope: DriveScope,
        link_id: LinkId,
        lock: RowLock,
    ) -> Result<Option<LinkRow>, DriveError>;
    /// Write every mutable column of a link, including its raised generation.
    fn link_update(&mut self, scope: DriveScope, link: &LinkRow) -> Result<(), DriveError>;

    fn challenge_insert(
        &mut self,
        scope: DriveScope,
        challenge: &ChallengeRow,
    ) -> Result<(), DriveError>;
    /// Read one challenge `FOR UPDATE`.
    fn challenge_lock(
        &mut self,
        scope: DriveScope,
        challenge_id: ChallengeId,
    ) -> Result<Option<ChallengeRow>, DriveError>;
    /// Count one failed attempt and return the new total.
    fn challenge_fail(
        &mut self,
        scope: DriveScope,
        challenge_id: ChallengeId,
    ) -> Result<u32, DriveError>;
    fn challenge_consume(
        &mut self,
        scope: DriveScope,
        challenge_id: ChallengeId,
        now: UnixTime,
    ) -> Result<(), DriveError>;
    /// Consume every open challenge of a link, or only those of one browser.
    fn challenges_invalidate(
        &mut self,
        scope: DriveScope,
        link_id: LinkId,
        browser_mac: Option<&Mac32>,
        now: UnixTime,
    ) -> Result<u64, DriveError>;

    fn session_insert(&mut self, scope: DriveScope, session: &SessionRow)
        -> Result<(), DriveError>;
    fn session_get(
        &mut self,
        scope: DriveScope,
        session_mac: &Mac32,
    ) -> Result<Option<SessionRow>, DriveError>;
    fn sessions_revoke(
        &mut self,
        scope: DriveScope,
        link_id: LinkId,
        now: UnixTime,
    ) -> Result<u64, DriveError>;
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
struct CacheKey {
    scope: DriveScope,
    principal: ActorId,
    item_id: ItemId,
    epoch: AclEpoch,
}

#[derive(Clone, Copy)]
struct CacheEntry {
    grant: Grant,
    valid_until: Option<UnixTime>,
}

/// Positive decision cache keyed by region, tenant, workspace, principal, item and epoch.
///
/// The epoch in the key is always the value just read from the primary, so an entry from
/// before any ACL, group, membership, owner, boundary, move, Trash, restore or link change
/// can never match again, whether or not an invalidation message arrived. Denials are
/// never cached.
#[derive(Default)]
pub struct PermissionCache {
    entries: Mutex<HashMap<CacheKey, CacheEntry>>,
}

/// Entries kept before the cache is emptied.
const CACHE_CAPACITY: usize = 16_384;

impl PermissionCache {
    pub fn new() -> Self {
        Self::default()
    }

    fn get(&self, key: &CacheKey, now: UnixTime) -> Option<Grant> {
        let entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let entry = entries.get(key)?;
        entry
            .valid_until
            .is_none_or(|until| now.secs() < until.secs())
            .then_some(entry.grant)
    }

    fn put(&self, key: CacheKey, entry: CacheEntry) {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        if entries.len() >= CACHE_CAPACITY {
            entries.clear();
        }
        entries.insert(key, entry);
    }

    /// Drop every entry of a workspace. Only an accelerator: correctness never depends on
    /// an invalidation message arriving.
    pub fn invalidate_workspace(&self, scope: DriveScope) {
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|key, _| key.scope != scope);
    }

    pub fn len(&self) -> usize {
        self.entries.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// The spec contract of the single authority.
pub trait Authorizer {
    /// Resolve the actor's current rights on an item from the primary.
    fn resolve(
        &self,
        tx: &mut ScopedTx<'_>,
        actor: &Actor,
        item: ItemId,
    ) -> Result<Effective, Denied>;

    /// Authorize one action. Re-reads the workspace epoch from the primary and refuses an
    /// authority resolved at another epoch.
    fn require(
        &self,
        tx: &mut ScopedTx<'_>,
        authority: &Authority,
        action: ShareAction,
    ) -> Result<Permit, Denied>;
}

/// The single authority backed by the regional primary.
pub struct AclAuthority {
    clock: Arc<dyn Clock>,
    policy: ShareOrgPolicy,
    cache: Option<Arc<PermissionCache>>,
}

impl AclAuthority {
    pub fn new(clock: Arc<dyn Clock>, policy: ShareOrgPolicy) -> Self {
        Self {
            clock,
            policy,
            cache: None,
        }
    }

    /// Attach a positive decision cache.
    pub fn with_cache(mut self, cache: Arc<PermissionCache>) -> Self {
        self.cache = Some(cache);
        self
    }

    pub fn policy(&self) -> &ShareOrgPolicy {
        &self.policy
    }

    pub(crate) fn now(&self) -> UnixTime {
        self.clock.now()
    }

    /// Read the workspace epoch from the primary. A missing workspace hides everything in
    /// it; any other failure is unavailable policy state.
    pub(crate) fn primary_epoch(
        backend: &mut dyn DriveTxBackend,
        scope: DriveScope,
    ) -> Result<AclEpoch, Denied> {
        match backend.get_workspace(scope) {
            Ok(workspace) => Ok(workspace.acl_epoch),
            Err(err) if err.code == DriveErrorCode::NotFound => Err(Denied::Hidden),
            Err(_) => Err(Denied::Unavailable),
        }
    }

    /// Load and validate a principal: an active, unexpired member or guest row and its
    /// groups. Returns the principal and the instant its standing lapses, if any.
    pub(crate) fn principal_in(
        &self,
        backend: &mut dyn DriveTxBackend,
        scope: DriveScope,
        actor_id: ActorId,
    ) -> Result<(Principal, Option<UnixTime>), Denied> {
        let member = backend
            .acl_member(scope, actor_id)
            .map_err(|_| Denied::Unavailable)?
            .ok_or(Denied::Hidden)?;
        if !member.is_current(self.now()) {
            return Err(Denied::Hidden);
        }
        let groups = backend
            .acl_groups_of(scope, actor_id)
            .map_err(|_| Denied::Unavailable)?
            .into_iter()
            .collect();
        Ok((
            Principal {
                actor_id,
                standing: member.standing,
                groups,
            },
            member.expires_at,
        ))
    }

    /// Resolve against the primary inside the caller's transaction.
    pub(crate) fn resolve_in(
        &self,
        backend: &mut dyn DriveTxBackend,
        scope: DriveScope,
        actor_id: ActorId,
        item_id: ItemId,
        include_trashed: bool,
    ) -> Result<Effective, Denied> {
        // The epoch always comes from the primary first, even when the cache could answer.
        let epoch = Self::primary_epoch(backend, scope)?;
        let key = CacheKey {
            scope,
            principal: actor_id,
            item_id,
            epoch,
        };
        let cache = self.cache.as_ref().filter(|_| !include_trashed);
        if let Some(grant) = cache.and_then(|cache| cache.get(&key, self.now())) {
            return Ok(Effective {
                role: grant.role,
                signer: grant.signer,
                source: grant.source,
                source_item: grant.source_item,
                epoch,
            });
        }
        let (principal, valid_until) = self.principal_in(backend, scope, actor_id)?;
        let path = backend
            .acl_path(scope, item_id)
            .map_err(|_| Denied::Unavailable)?;
        let entries = backend
            .acl_path_entries(scope, item_id)
            .map_err(|_| Denied::Unavailable)?;
        let grant = resolve_path(&principal, &path, &entries, include_trashed)?;
        if let Some(cache) = cache {
            cache.put(key, CacheEntry { grant, valid_until });
        }
        Ok(Effective {
            role: grant.role,
            signer: grant.signer,
            source: grant.source,
            source_item: grant.source_item,
            epoch,
        })
    }

    /// Lock the workspace, then the item, re-read the actor's rights under those locks and
    /// require `action`. Used by every owner-only sharing mutation.
    pub(crate) fn guard_mutation(
        &self,
        tx: &mut ScopedTx<'_>,
        actor: &Actor,
        item_id: ItemId,
        action: ShareAction,
    ) -> Result<(DriveItemRow, Effective), DriveError> {
        if tx.role() != DriveDbRole::App {
            return Err(DriveError::new(DriveErrorCode::Forbidden));
        }
        let scope = tx.scope();
        tx.backend().lock_workspace(scope)?;
        let item = tx
            .backend()
            .lock_items_sorted(scope, &[item_id])?
            .into_iter()
            .next()
            .ok_or_else(|| DriveError::new(DriveErrorCode::NotFound))?;
        let effective = self.resolve(tx, actor, item_id)?;
        let authority = Authority::Account { item_id, effective };
        decide(&authority, action, &self.policy)?;
        Ok((item, effective))
    }
}

fn emit_resolve(
    scope: DriveScope,
    item_id: ItemId,
    decision: ShareDecision,
    epoch: Option<AclEpoch>,
) {
    let epoch = epoch.map_or(0, |epoch| u64::try_from(epoch.0).unwrap_or(0));
    tracing::info!(
        name: "acl.resolve",
        tenant_id = scope.tenant_id.0.as_u128(),
        workspace_id = scope.workspace_id.0.as_u128(),
        doc_id = item_id.0.as_u128(),
        region = scope.region.as_str(),
        decision = decision.as_str(),
        epoch = epoch,
    );
}

impl Authorizer for AclAuthority {
    fn resolve(
        &self,
        tx: &mut ScopedTx<'_>,
        actor: &Actor,
        item: ItemId,
    ) -> Result<Effective, Denied> {
        let scope = tx.scope();
        let outcome = if actor.tenant_bound {
            self.resolve_in(tx.backend(), scope, actor.actor_id, item, false)
        } else {
            Err(Denied::Hidden)
        };
        match &outcome {
            Ok(effective) if effective.role == ShareRole::None => {
                emit_resolve(
                    scope,
                    item,
                    ShareDecision::SignerOnly,
                    Some(effective.epoch),
                );
            }
            Ok(effective) => {
                emit_resolve(scope, item, ShareDecision::Allowed, Some(effective.epoch));
            }
            Err(denied) => emit_resolve(scope, item, denied.decision(), None),
        }
        outcome
    }

    fn require(
        &self,
        tx: &mut ScopedTx<'_>,
        authority: &Authority,
        action: ShareAction,
    ) -> Result<Permit, Denied> {
        let scope = tx.scope();
        let epoch = Self::primary_epoch(tx.backend(), scope)?;
        if epoch != authority.epoch() {
            return Err(Denied::Unavailable);
        }
        decide(authority, action, &self.policy)?;
        Ok(Permit::new(authority, action))
    }
}

/// Bridge for the S06-01 Drive services: every check resolves through the ACL tables in
/// the caller's transaction. Without a transaction nothing can be resolved, so the
/// transaction-less methods deny.
impl DriveAuthorizer for AclAuthority {
    fn can_read(&self, _: DriveScope, _: ActorId, _: &DriveItemRow) -> bool {
        false
    }

    fn can_edit(&self, _: DriveScope, _: ActorId, _: &DriveItemRow) -> bool {
        false
    }

    fn is_owner(&self, _: DriveScope, _: ActorId, _: &DriveItemRow) -> bool {
        false
    }

    fn can_read_in(
        &self,
        tx: &mut dyn DriveTxBackend,
        scope: DriveScope,
        actor: ActorId,
        item: &DriveItemRow,
    ) -> bool {
        self.resolve_in(tx, scope, actor, item.item_id, false)
            .is_ok_and(|effective| effective.role >= ShareRole::Viewer)
    }

    fn can_edit_in(
        &self,
        tx: &mut dyn DriveTxBackend,
        scope: DriveScope,
        actor: ActorId,
        item: &DriveItemRow,
    ) -> bool {
        self.resolve_in(tx, scope, actor, item.item_id, false)
            .is_ok_and(|effective| effective.role >= ShareRole::Editor)
    }

    /// Ownership also holds on trashed items, so owners can list and restore their Trash.
    fn is_owner_in(
        &self,
        tx: &mut dyn DriveTxBackend,
        scope: DriveScope,
        actor: ActorId,
        item: &DriveItemRow,
    ) -> bool {
        self.resolve_in(tx, scope, actor, item.item_id, true)
            .is_ok_and(|effective| effective.role == ShareRole::Owner)
    }
}

/// Queues encrypted outbox references atomically with a sharing change.
pub struct ShareOutbox {
    keys: ShareKeys,
    rng: Arc<dyn SecureRandom>,
}

/// Outbox topic: permission caches and rooms of an item must re-check the primary.
pub const TOPIC_ACL_INVALIDATE: &str = "acl.invalidate";
/// Outbox topic: deliver an invitation by regional mail.
pub const TOPIC_INVITE_MAIL: &str = "share.invite.mail";
/// Outbox topic: disconnect and purge the sessions and tiles of a link.
pub const TOPIC_LINK_DISCONNECT: &str = "share.link.disconnect";

impl ShareOutbox {
    pub fn new(keys: ShareKeys, rng: Arc<dyn SecureRandom>) -> Self {
        Self { keys, rng }
    }

    pub(crate) fn keys(&self) -> &ShareKeys {
        &self.keys
    }

    pub(crate) fn rng(&self) -> &dyn SecureRandom {
        self.rng.as_ref()
    }

    /// Queue `reference`, encrypted, under `topic`. `dedupe` makes a retry a no-op.
    pub(crate) fn publish(
        &self,
        tx: &mut ScopedTx<'_>,
        topic: &'static str,
        dedupe: Vec<u8>,
        reference: &[u8],
        now: UnixTime,
    ) -> Result<(), DriveError> {
        let scope = tx.scope();
        let event_bytes: [u8; 16] = maktab_crypto::random_array(self.rng.as_ref())
            .map_err(|_| DriveError::new(DriveErrorCode::Unavailable))?;
        let sealed = self
            .keys
            .seal_outbox(
                self.rng.as_ref(),
                &[
                    scope.tenant_id.0.as_bytes(),
                    scope.workspace_id.0.as_bytes(),
                    topic.as_bytes(),
                ],
                reference,
            )
            .map_err(|_| DriveError::new(DriveErrorCode::Unavailable))?;
        tx.backend().enqueue_outbox(
            scope,
            &OutboxInsert {
                event_id: EventId(Uuid::from_bytes(event_bytes)),
                topic: String::from(topic),
                dedupe,
                payload_cipher: sealed.as_bytes().to_vec(),
                due_at: now,
            },
        )
    }

    /// Bump the workspace epoch and queue the invalidation for an item in one step.
    pub(crate) fn bump_epoch(
        &self,
        tx: &mut ScopedTx<'_>,
        item_id: ItemId,
        now: UnixTime,
    ) -> Result<AclEpoch, DriveError> {
        let scope = tx.scope();
        let epoch = tx.backend().bump_acl_epoch(scope)?;
        let mut dedupe = item_id.0.as_bytes().to_vec();
        dedupe.extend_from_slice(&epoch.0.to_be_bytes());
        self.publish(tx, TOPIC_ACL_INVALIDATE, dedupe.clone(), &dedupe, now)?;
        Ok(epoch)
    }
}

/// Owner-only ownership transfer command.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TransferOwnership {
    pub successor: ActorId,
    /// The successor confirmed the transfer.
    pub successor_confirmed: bool,
}

/// `GET I/permissions` and the owner-only grant, boundary and transfer mutations.
pub struct PermissionsService {
    authority: Arc<AclAuthority>,
    outbox: ShareOutbox,
}

impl PermissionsService {
    pub fn new(authority: Arc<AclAuthority>, outbox: ShareOutbox) -> Self {
        Self { authority, outbox }
    }

    /// `GET I/permissions`: effective role, signer, source and epoch. The granting item is
    /// named only when the caller can see it.
    pub fn get(
        &self,
        tx: &mut ScopedTx<'_>,
        actor: &Actor,
        item_id: ItemId,
    ) -> Result<PermissionsResponse, DriveError> {
        let effective = self.authority.resolve(tx, actor, item_id)?;
        let scope = tx.scope();
        let source_item = effective.source_item.filter(|source| {
            *source == item_id
                || self
                    .authority
                    .resolve_in(tx.backend(), scope, actor.actor_id, *source, false)
                    .is_ok_and(|seen| seen.role >= ShareRole::Viewer)
        });
        Ok(PermissionsResponse {
            role: effective.role,
            signer: effective.signer,
            source: effective.source,
            source_item,
            epoch: effective.epoch,
        })
    }

    /// `PUT I/permissions/{kind}/{id}`: owner only. The subject must be in scope.
    pub fn put(
        &self,
        tx: &mut ScopedTx<'_>,
        actor: &Actor,
        item_id: ItemId,
        subject: AclSubject,
        request: PutPermissionRequest,
    ) -> Result<EpochResponse, DriveError> {
        if !request.role.is_grantable() || (request.role == ShareRole::None && !request.signer) {
            return Err(DriveError::new(DriveErrorCode::InvalidInput));
        }
        self.authority
            .guard_mutation(tx, actor, item_id, ShareAction::ManageAccess)?;
        let scope = tx.scope();
        let in_scope = match subject {
            AclSubject::User(principal) => tx
                .backend()
                .acl_member(scope, principal)?
                .is_some_and(|member| member.is_current(self.authority.now())),
            AclSubject::Group(group) => tx.backend().acl_group_exists(scope, group)?,
            AclSubject::Workspace => true,
        };
        if !in_scope {
            return Err(DriveError::new(DriveErrorCode::InvalidInput));
        }
        tx.backend().acl_upsert_entry(
            scope,
            &AclEntryRow {
                item_id,
                subject,
                role: request.role,
                signer: request.signer,
            },
            false,
        )?;
        let epoch = self.outbox.bump_epoch(tx, item_id, self.authority.now())?;
        Ok(EpochResponse { epoch })
    }

    /// `DELETE I/permissions/{kind}/{id}`: owner only.
    pub fn delete(
        &self,
        tx: &mut ScopedTx<'_>,
        actor: &Actor,
        item_id: ItemId,
        subject: AclSubject,
    ) -> Result<EpochResponse, DriveError> {
        self.authority
            .guard_mutation(tx, actor, item_id, ShareAction::ManageAccess)?;
        let scope = tx.scope();
        if !tx.backend().acl_delete_entry(scope, item_id, subject)? {
            return Err(DriveError::new(DriveErrorCode::NotFound));
        }
        let epoch = self.outbox.bump_epoch(tx, item_id, self.authority.now())?;
        Ok(EpochResponse { epoch })
    }

    /// `PATCH I/access {boundary}`: owner only.
    pub fn set_boundary(
        &self,
        tx: &mut ScopedTx<'_>,
        actor: &Actor,
        item_id: ItemId,
        boundary: AccessBoundary,
    ) -> Result<EpochResponse, DriveError> {
        let (item, _) =
            self.authority
                .guard_mutation(tx, actor, item_id, ShareAction::ManageAccess)?;
        if item.parent_id.is_none() && boundary != AccessBoundary::Restricted {
            // The workspace root stays restricted.
            return Err(DriveError::new(DriveErrorCode::InvalidInput));
        }
        let scope = tx.scope();
        tx.backend().acl_set_boundary(scope, item_id, boundary)?;
        let epoch = self.outbox.bump_epoch(tx, item_id, self.authority.now())?;
        Ok(EpochResponse { epoch })
    }

    /// `POST I/transfer {successor}`: only the item's current owner, to a confirmed, active
    /// member, replacing the owner atomically. No administrator gains read access by it.
    pub fn transfer(
        &self,
        tx: &mut ScopedTx<'_>,
        actor: &Actor,
        item_id: ItemId,
        command: TransferOwnership,
    ) -> Result<EpochResponse, DriveError> {
        let (item, _) =
            self.authority
                .guard_mutation(tx, actor, item_id, ShareAction::ManageAccess)?;
        if item.owner_id != actor.actor_id {
            return Err(DriveError::new(DriveErrorCode::Forbidden));
        }
        let scope = tx.scope();
        let successor_ok = command.successor_confirmed
            && command.successor != actor.actor_id
            && tx
                .backend()
                .acl_member(scope, command.successor)?
                .is_some_and(|member| {
                    member.standing == Standing::Member && member.is_current(self.authority.now())
                });
        if !successor_ok {
            return Err(DriveError::new(DriveErrorCode::InvalidInput));
        }
        tx.backend()
            .acl_set_owner(scope, item_id, command.successor)?;
        let epoch = self.outbox.bump_epoch(tx, item_id, self.authority.now())?;
        Ok(EpochResponse { epoch })
    }
}

/// Synchronous identity fence (`maktab_drive_admin`): every membership or group change
/// bumps the workspace epoch in the same transaction, so former members, including guests,
/// lose access on the primary at once.
pub struct IdentityFence;

impl IdentityFence {
    fn admin(tx: &ScopedTx<'_>) -> Result<DriveScope, DriveError> {
        if tx.role() != DriveDbRole::Admin {
            return Err(DriveError::new(DriveErrorCode::Forbidden));
        }
        Ok(tx.scope())
    }

    pub fn put_member(
        tx: &mut ScopedTx<'_>,
        principal: ActorId,
        member: MemberRow,
    ) -> Result<AclEpoch, DriveError> {
        let scope = Self::admin(tx)?;
        tx.backend().lock_workspace(scope)?;
        tx.backend().acl_put_member(scope, principal, &member)?;
        tx.backend().bump_acl_epoch(scope)
    }

    pub fn remove_member(
        tx: &mut ScopedTx<'_>,
        principal: ActorId,
    ) -> Result<AclEpoch, DriveError> {
        let scope = Self::admin(tx)?;
        tx.backend().lock_workspace(scope)?;
        tx.backend().acl_remove_member(scope, principal)?;
        tx.backend().bump_acl_epoch(scope)
    }

    pub fn put_group(tx: &mut ScopedTx<'_>, group: GroupId) -> Result<AclEpoch, DriveError> {
        let scope = Self::admin(tx)?;
        tx.backend().lock_workspace(scope)?;
        tx.backend().acl_put_group(scope, group)?;
        tx.backend().bump_acl_epoch(scope)
    }

    pub fn remove_group(tx: &mut ScopedTx<'_>, group: GroupId) -> Result<AclEpoch, DriveError> {
        let scope = Self::admin(tx)?;
        tx.backend().lock_workspace(scope)?;
        tx.backend().acl_remove_group(scope, group)?;
        tx.backend().bump_acl_epoch(scope)
    }

    pub fn put_group_member(
        tx: &mut ScopedTx<'_>,
        group: GroupId,
        principal: ActorId,
    ) -> Result<AclEpoch, DriveError> {
        let scope = Self::admin(tx)?;
        tx.backend().lock_workspace(scope)?;
        tx.backend().acl_put_group_member(scope, group, principal)?;
        tx.backend().bump_acl_epoch(scope)
    }

    pub fn remove_group_member(
        tx: &mut ScopedTx<'_>,
        group: GroupId,
        principal: ActorId,
    ) -> Result<AclEpoch, DriveError> {
        let scope = Self::admin(tx)?;
        tx.backend().lock_workspace(scope)?;
        tx.backend()
            .acl_remove_group_member(scope, group, principal)?;
        tx.backend().bump_acl_epoch(scope)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALICE: u128 = 1;
    const BOB: u128 = 2;
    const CAROL: u128 = 3;

    fn actor(id: u128) -> ActorId {
        ActorId(Uuid::from_u128(id))
    }

    fn item(id: u128) -> ItemId {
        ItemId(Uuid::from_u128(id))
    }

    fn member(id: u128) -> Principal {
        Principal {
            actor_id: actor(id),
            standing: Standing::Member,
            groups: BTreeSet::new(),
        }
    }

    fn guest(id: u128) -> Principal {
        Principal {
            standing: Standing::Guest,
            ..member(id)
        }
    }

    /// `file(30) -> folder(20) -> root(10)`, all owned by ALICE.
    fn path(file_boundary: AccessBoundary, folder_boundary: AccessBoundary) -> Vec<PathNode> {
        vec![
            PathNode {
                item_id: item(30),
                owner_id: actor(ALICE),
                boundary: file_boundary,
                trashed: false,
                is_root: false,
                depth: 0,
            },
            PathNode {
                item_id: item(20),
                owner_id: actor(ALICE),
                boundary: folder_boundary,
                trashed: false,
                is_root: false,
                depth: 1,
            },
            PathNode {
                item_id: item(10),
                owner_id: actor(ALICE),
                boundary: AccessBoundary::Restricted,
                trashed: false,
                is_root: true,
                depth: 2,
            },
        ]
    }

    fn entry(on: u128, subject: AclSubject, role: ShareRole, signer: bool) -> AclEntryRow {
        AclEntryRow {
            item_id: item(on),
            subject,
            role,
            signer,
        }
    }

    const INHERIT: AccessBoundary = AccessBoundary::Inherit;
    const RESTRICTED: AccessBoundary = AccessBoundary::Restricted;

    #[test]
    fn role_matrix_direct_inherited_restricted_and_signer_only() {
        struct Case {
            name: &'static str,
            principal: Principal,
            file: AccessBoundary,
            folder: AccessBoundary,
            entries: Vec<AclEntryRow>,
            expect: Result<(ShareRole, bool, GrantSource), Denied>,
        }
        let bob = AclSubject::User(actor(BOB));
        let group = GroupId(Uuid::from_u128(77));
        let mut bob_in_group = member(BOB);
        bob_in_group.groups.insert(group);
        let cases = vec![
            Case {
                name: "no grant hides the item",
                principal: member(BOB),
                file: INHERIT,
                folder: INHERIT,
                entries: vec![],
                expect: Err(Denied::Hidden),
            },
            Case {
                name: "direct viewer",
                principal: member(BOB),
                file: INHERIT,
                folder: INHERIT,
                entries: vec![entry(30, bob, ShareRole::Viewer, false)],
                expect: Ok((ShareRole::Viewer, false, GrantSource::Direct)),
            },
            Case {
                name: "direct commenter",
                principal: member(BOB),
                file: INHERIT,
                folder: INHERIT,
                entries: vec![entry(30, bob, ShareRole::Commenter, false)],
                expect: Ok((ShareRole::Commenter, false, GrantSource::Direct)),
            },
            Case {
                name: "direct editor",
                principal: member(BOB),
                file: INHERIT,
                folder: INHERIT,
                entries: vec![entry(30, bob, ShareRole::Editor, false)],
                expect: Ok((ShareRole::Editor, false, GrantSource::Direct)),
            },
            Case {
                name: "direct owner",
                principal: member(ALICE),
                file: INHERIT,
                folder: INHERIT,
                entries: vec![],
                expect: Ok((ShareRole::Owner, false, GrantSource::Owner)),
            },
            Case {
                name: "inherited editor from the folder",
                principal: member(BOB),
                file: INHERIT,
                folder: INHERIT,
                entries: vec![entry(20, bob, ShareRole::Editor, false)],
                expect: Ok((ShareRole::Editor, false, GrantSource::Inherited)),
            },
            Case {
                name: "inherited viewer from the root through two inherit levels",
                principal: member(BOB),
                file: INHERIT,
                folder: INHERIT,
                entries: vec![entry(10, bob, ShareRole::Viewer, false)],
                expect: Ok((ShareRole::Viewer, false, GrantSource::Inherited)),
            },
            Case {
                name: "max of direct and inherited",
                principal: member(BOB),
                file: INHERIT,
                folder: INHERIT,
                entries: vec![
                    entry(30, bob, ShareRole::Viewer, false),
                    entry(20, bob, ShareRole::Editor, false),
                ],
                expect: Ok((ShareRole::Editor, false, GrantSource::Inherited)),
            },
            Case {
                name: "restricted file stops inheritance from the folder",
                principal: member(BOB),
                file: RESTRICTED,
                folder: INHERIT,
                entries: vec![entry(20, bob, ShareRole::Editor, false)],
                expect: Err(Denied::Hidden),
            },
            Case {
                name: "restricted file keeps its own grant",
                principal: member(BOB),
                file: RESTRICTED,
                folder: INHERIT,
                entries: vec![
                    entry(30, bob, ShareRole::Viewer, false),
                    entry(20, bob, ShareRole::Editor, false),
                ],
                expect: Ok((ShareRole::Viewer, false, GrantSource::Direct)),
            },
            Case {
                name: "restricted folder is included, then the walk stops",
                principal: member(BOB),
                file: INHERIT,
                folder: RESTRICTED,
                entries: vec![
                    entry(20, bob, ShareRole::Commenter, false),
                    entry(10, bob, ShareRole::Editor, false),
                ],
                expect: Ok((ShareRole::Commenter, false, GrantSource::Inherited)),
            },
            Case {
                name: "nested restrictions hide a root grant",
                principal: member(BOB),
                file: RESTRICTED,
                folder: RESTRICTED,
                entries: vec![entry(10, bob, ShareRole::Editor, false)],
                expect: Err(Denied::Hidden),
            },
            Case {
                name: "restricted item retains its explicit owner",
                principal: member(ALICE),
                file: RESTRICTED,
                folder: RESTRICTED,
                entries: vec![],
                expect: Ok((ShareRole::Owner, false, GrantSource::Owner)),
            },
            Case {
                name: "signer only: no role, signer flag",
                principal: member(BOB),
                file: INHERIT,
                folder: INHERIT,
                entries: vec![entry(30, bob, ShareRole::None, true)],
                expect: Ok((ShareRole::None, true, GrantSource::Direct)),
            },
            Case {
                name: "signer is ORed separately from the max role",
                principal: member(BOB),
                file: INHERIT,
                folder: INHERIT,
                entries: vec![
                    entry(30, bob, ShareRole::None, true),
                    entry(20, bob, ShareRole::Viewer, false),
                ],
                expect: Ok((ShareRole::Viewer, true, GrantSource::Inherited)),
            },
            Case {
                name: "group grant matches an active membership",
                principal: bob_in_group.clone(),
                file: INHERIT,
                folder: INHERIT,
                entries: vec![entry(
                    30,
                    AclSubject::Group(group),
                    ShareRole::Editor,
                    false,
                )],
                expect: Ok((ShareRole::Editor, false, GrantSource::Direct)),
            },
            Case {
                name: "group removal drops the grant",
                principal: member(BOB),
                file: INHERIT,
                folder: INHERIT,
                entries: vec![entry(
                    30,
                    AclSubject::Group(group),
                    ShareRole::Editor,
                    false,
                )],
                expect: Err(Denied::Hidden),
            },
            Case {
                name: "workspace grant matches members",
                principal: member(CAROL),
                file: INHERIT,
                folder: INHERIT,
                entries: vec![entry(20, AclSubject::Workspace, ShareRole::Viewer, false)],
                expect: Ok((ShareRole::Viewer, false, GrantSource::Inherited)),
            },
            Case {
                name: "workspace grant never matches a guest",
                principal: guest(CAROL),
                file: INHERIT,
                folder: INHERIT,
                entries: vec![entry(20, AclSubject::Workspace, ShareRole::Viewer, false)],
                expect: Err(Denied::Hidden),
            },
            Case {
                name: "explicit guest grant",
                principal: guest(CAROL),
                file: INHERIT,
                folder: INHERIT,
                entries: vec![entry(
                    30,
                    AclSubject::User(actor(CAROL)),
                    ShareRole::Commenter,
                    false,
                )],
                expect: Ok((ShareRole::Commenter, false, GrantSource::Direct)),
            },
        ];
        for case in cases {
            let got = resolve_path(
                &case.principal,
                &path(case.file, case.folder),
                &case.entries,
                false,
            )
            .map(|grant| (grant.role, grant.signer, grant.source));
            assert_eq!(got, case.expect, "{}", case.name);
        }
    }

    #[test]
    fn ancestor_ownership_is_inherited_owner_up_to_the_boundary() {
        let mut nodes = path(INHERIT, INHERIT);
        nodes[0].owner_id = actor(BOB);
        let alice = resolve_path(&member(ALICE), &nodes, &[], false).unwrap();
        assert_eq!(alice.role, ShareRole::Owner);
        assert_eq!(alice.source, GrantSource::InheritedOwner);
        assert_eq!(alice.source_item, Some(item(20)));
        let bob = resolve_path(&member(BOB), &nodes, &[], false).unwrap();
        assert_eq!(bob.source, GrantSource::Owner);

        // Behind a restriction the folder owner no longer reaches the file.
        nodes[0].boundary = RESTRICTED;
        assert_eq!(
            resolve_path(&member(ALICE), &nodes, &[], false),
            Err(Denied::Hidden)
        );
    }

    #[test]
    fn invalid_closure_and_trashed_ancestors_hide_before_grants() {
        let bob = AclSubject::User(actor(BOB));
        let entries = [entry(30, bob, ShareRole::Editor, false)];
        assert_eq!(
            resolve_path(&member(BOB), &[], &entries, false),
            Err(Denied::Hidden)
        );

        let mut gap = path(INHERIT, INHERIT);
        gap[1].depth = 2;
        assert_eq!(
            resolve_path(&member(BOB), &gap, &entries, false),
            Err(Denied::Hidden)
        );

        let mut rootless = path(INHERIT, INHERIT);
        rootless[2].is_root = false;
        assert_eq!(
            resolve_path(&member(BOB), &rootless, &entries, false),
            Err(Denied::Hidden)
        );

        let mut missing_self = path(INHERIT, INHERIT);
        missing_self.remove(0);
        assert_eq!(
            resolve_path(&member(BOB), &missing_self, &entries, false),
            Err(Denied::Hidden)
        );

        let mut trashed = path(INHERIT, INHERIT);
        trashed[1].trashed = true;
        assert_eq!(
            resolve_path(&member(BOB), &trashed, &entries, false),
            Err(Denied::Hidden)
        );
        assert_eq!(
            resolve_path(&member(ALICE), &trashed, &[], false),
            Err(Denied::Hidden)
        );
        // Owners still resolve on trashed items when restoring.
        assert_eq!(
            resolve_path(&member(ALICE), &trashed, &[], true).map(|grant| grant.role),
            Ok(ShareRole::Owner)
        );
    }

    fn account(role: ShareRole, signer: bool) -> Authority {
        Authority::Account {
            item_id: item(30),
            effective: Effective {
                role,
                signer,
                source: GrantSource::Direct,
                source_item: Some(item(30)),
                epoch: AclEpoch(1),
            },
        }
    }

    fn link(role: ShareRole, tiles_only: bool, verified_identity: bool) -> Authority {
        Authority::Link {
            item_id: item(30),
            cap: LinkCap {
                role,
                tiles_only,
                verified_identity,
                epoch: AclEpoch(1),
                generation: 1,
            },
        }
    }

    #[test]
    fn action_matrix_for_accounts() {
        use ShareAction as A;
        let policy = ShareOrgPolicy::default();
        let allowed = |role: ShareRole, action: A| decide(&account(role, false), action, &policy);

        for action in [A::Open, A::View, A::List, A::Download, A::Range, A::Tile] {
            assert_eq!(allowed(ShareRole::Viewer, action), Ok(()), "{action}");
        }
        for action in [
            A::Comment,
            A::Edit,
            A::ManageAccess,
            A::ManageLinks,
            A::Delete,
        ] {
            assert_eq!(
                allowed(ShareRole::Viewer, action),
                Err(Denied::Forbidden),
                "{action}"
            );
        }
        assert_eq!(allowed(ShareRole::Commenter, A::Comment), Ok(()));
        assert_eq!(
            allowed(ShareRole::Commenter, A::Edit),
            Err(Denied::Forbidden)
        );
        assert_eq!(allowed(ShareRole::Editor, A::Edit), Ok(()));
        assert_eq!(
            allowed(ShareRole::Editor, A::ManageAccess),
            Err(Denied::Forbidden)
        );
        for action in [A::ManageAccess, A::ManageLinks, A::Delete] {
            assert_eq!(allowed(ShareRole::Owner, action), Ok(()), "{action}");
        }

        // History and export are separate policy checks.
        assert_eq!(
            allowed(ShareRole::Viewer, A::History),
            Err(Denied::Forbidden)
        );
        assert_eq!(allowed(ShareRole::Editor, A::History), Ok(()));
        assert_eq!(allowed(ShareRole::Viewer, A::Export), Ok(()));
        let strict = ShareOrgPolicy {
            allow_download: false,
            history_min_role: None,
            export_min_role: None,
            ..policy
        };
        for action in [A::Download, A::Range, A::OfflineSync, A::History, A::Export] {
            assert_eq!(
                decide(&account(ShareRole::Owner, false), action, &strict),
                Err(Denied::Forbidden),
                "{action}"
            );
        }
        assert_eq!(
            decide(&account(ShareRole::Viewer, false), A::View, &strict),
            Ok(())
        );

        // Signer alone opens only the assigned ceremony and grants no Drive read.
        let signer = account(ShareRole::None, true);
        assert_eq!(decide(&signer, A::OpenSignCeremony, &policy), Ok(()));
        for action in A::ALL {
            if *action != A::OpenSignCeremony {
                assert_eq!(
                    decide(&signer, *action, &policy),
                    Err(Denied::Hidden),
                    "{action}"
                );
            }
        }
        // A reader who is not a signer may not open a ceremony.
        assert_eq!(
            allowed(ShareRole::Editor, A::OpenSignCeremony),
            Err(Denied::Forbidden)
        );
        assert_eq!(
            allowed(ShareRole::None, A::OpenSignCeremony),
            Err(Denied::Hidden)
        );
    }

    #[test]
    fn link_caps_never_grant_history_signing_management_or_more_than_their_role() {
        use ShareAction as A;
        let policy = ShareOrgPolicy::default();
        let viewer = link(ShareRole::Viewer, false, false);
        for action in [A::Open, A::View, A::List, A::Tile, A::Download, A::Range] {
            assert_eq!(decide(&viewer, action, &policy), Ok(()), "{action}");
        }
        for action in [
            A::Comment,
            A::Edit,
            A::History,
            A::OpenSignCeremony,
            A::ManageAccess,
            A::ManageLinks,
            A::Delete,
            A::OfflineSync,
        ] {
            assert_eq!(
                decide(&viewer, action, &policy),
                Err(Denied::Forbidden),
                "{action}"
            );
        }

        // Even an Editor (or a corrupt Owner) cap never manages, signs or reads history.
        for role in [ShareRole::Editor, ShareRole::Owner] {
            let cap = link(role, false, true);
            assert_eq!(decide(&cap, A::Edit, &policy), Ok(()));
            for action in [
                A::History,
                A::OpenSignCeremony,
                A::ManageAccess,
                A::ManageLinks,
                A::Delete,
            ] {
                assert_eq!(
                    decide(&cap, action, &policy),
                    Err(Denied::Forbidden),
                    "{action}"
                );
            }
        }

        // Writes need a verified identity.
        let unverified = link(ShareRole::Editor, false, false);
        assert_eq!(
            decide(&unverified, A::Edit, &policy),
            Err(Denied::Forbidden)
        );
        assert_eq!(
            decide(&unverified, A::Comment, &policy),
            Err(Denied::Forbidden)
        );
        assert_eq!(decide(&unverified, A::View, &policy), Ok(()));
    }

    #[test]
    fn tiles_only_sessions_get_the_shell_listing_and_tiles_and_nothing_else() {
        use ShareAction as A;
        let policy = ShareOrgPolicy::default();
        let tiles = link(ShareRole::Viewer, true, true);
        for action in A::ALL {
            let expected = if matches!(action, A::Open | A::List | A::Tile) {
                Ok(())
            } else {
                Err(Denied::Forbidden)
            };
            assert_eq!(decide(&tiles, *action, &policy), expected, "{action}");
        }
    }

    #[test]
    fn cache_is_keyed_by_epoch_and_expires_with_the_membership() {
        let cache = PermissionCache::new();
        let scope = DriveScope {
            tenant_id: maktab_protocol::TenantId(Uuid::from_u128(1)),
            workspace_id: maktab_protocol::WorkspaceId(Uuid::from_u128(2)),
            region: maktab_protocol::HomeRegion::Eu,
        };
        let key = |epoch: i64| CacheKey {
            scope,
            principal: actor(BOB),
            item_id: item(30),
            epoch: AclEpoch(epoch),
        };
        let grant = Grant {
            role: ShareRole::Editor,
            signer: false,
            source: GrantSource::Direct,
            source_item: Some(item(30)),
        };
        cache.put(
            key(5),
            CacheEntry {
                grant,
                valid_until: Some(UnixTime(100)),
            },
        );
        assert_eq!(cache.get(&key(5), UnixTime(99)), Some(grant));
        // A newer epoch read from the primary never matches the stale entry.
        assert_eq!(cache.get(&key(6), UnixTime(99)), None);
        // The membership behind the entry has lapsed.
        assert_eq!(cache.get(&key(5), UnixTime(100)), None);
        assert_eq!(cache.len(), 1);
        cache.invalidate_workspace(scope);
        assert!(cache.is_empty());
    }

    #[test]
    fn subjects_round_trip_and_reject_foreign_workspaces() {
        let scope = DriveScope {
            tenant_id: maktab_protocol::TenantId(Uuid::from_u128(1)),
            workspace_id: maktab_protocol::WorkspaceId(Uuid::from_u128(2)),
            region: maktab_protocol::HomeRegion::MeKsa,
        };
        for subject in [
            AclSubject::User(actor(BOB)),
            AclSubject::Group(GroupId(Uuid::from_u128(9))),
            AclSubject::Workspace,
        ] {
            assert_eq!(
                AclSubject::from_parts(subject.kind(), subject.id(scope), scope),
                Some(subject)
            );
        }
        assert_eq!(
            AclSubject::from_parts(SubjectKind::Workspace, Uuid::from_u128(3), scope),
            None
        );
        let current = MemberRow {
            standing: Standing::Guest,
            active: true,
            expires_at: Some(UnixTime(10)),
        };
        assert!(current.is_current(UnixTime(9)));
        assert!(!current.is_current(UnixTime(10)));
        assert!(!MemberRow {
            active: false,
            ..current
        }
        .is_current(UnixTime(1)));
        assert_eq!(Standing::from_code("guest"), Some(Standing::Guest));
        assert_eq!(Standing::from_code("admin"), None);
        assert_eq!(Denied::Hidden.error_code().http_status(), 404);
        assert_eq!(Denied::Forbidden.error_code().http_status(), 403);
    }
}
