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
use crate::drive::gateway::{RevocationLedgerEntry, RevocationLedgerSink};
use crate::drive::{
    DriveAuthorizer, DriveDbRole, DriveError, DriveItemRow, DriveTxBackend, OutboxInsert, ScopedTx,
};
use maktab_crypto::share::ShareKeys;
use maktab_crypto::{Mac32, SealedBox, SecureRandom};
use maktab_protocol::acl::Permissions;
use maktab_protocol::auth::UnixTime;
use maktab_protocol::drive::{
    AccessBoundary, AclEpoch, DriveErrorCode, DriveScope, EventId, ItemId, Revision, VersionId,
};
use maktab_protocol::drive_gateway::BlobRegion;
use maktab_protocol::sharing::{
    ChallengeId, EpochResponse, GrantSource, GroupId, InviteId, LinkAudience, LinkId,
    PermissionsResponse, PutPermissionRequest, ShareAction, ShareDecision, ShareRole, SubjectKind,
};
use maktab_protocol::{ActorId, DocumentId, HomeRegion, OperationId};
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
    /// The item is Private Vault content. A share link never reaches it.
    pub vault: bool,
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

/// The highest role at or below `role` whose defining right the organization ceiling
/// still allows: Owner needs MANAGE_ACL, Editor EDIT, Commenter COMMENT and Viewer READ.
/// A ceiling without READ leaves no role.
pub fn cap_role(role: ShareRole, ceiling: Permissions) -> ShareRole {
    let allowed = |role: ShareRole| match role {
        ShareRole::None => true,
        ShareRole::Viewer => ceiling.contains(Permissions::READ),
        ShareRole::Commenter => ceiling.contains(Permissions::READ.union(Permissions::COMMENT)),
        ShareRole::Editor => ceiling.contains(
            Permissions::READ
                .union(Permissions::COMMENT)
                .union(Permissions::EDIT),
        ),
        ShareRole::Owner => ceiling.contains(
            Permissions::READ
                .union(Permissions::COMMENT)
                .union(Permissions::EDIT)
                .union(Permissions::MANAGE_ACL),
        ),
    };
    [
        ShareRole::Owner,
        ShareRole::Editor,
        ShareRole::Commenter,
        ShareRole::Viewer,
    ]
    .into_iter()
    .find(|&candidate| candidate <= role && allowed(candidate))
    .unwrap_or(ShareRole::None)
}

/// A resolved grant within the organization ceiling. Signing survives only while the
/// ceiling allows SIGN; a grant left with neither role nor signing hides the item.
fn cap_grant(grant: Grant, ceiling: Permissions) -> Result<Grant, Denied> {
    let capped = Grant {
        role: cap_role(grant.role, ceiling),
        signer: grant.signer && ceiling.contains(Permissions::SIGN),
        ..grant
    };
    if capped.role == ShareRole::None && !capped.signer {
        return Err(Denied::Hidden);
    }
    Ok(capped)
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
    /// Lowest role that may search workspace content (org search ceiling).
    pub search_min_role: Option<ShareRole>,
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
            search_min_role: Some(ShareRole::Viewer),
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
                ShareAction::Search => when(role, min_role_allows(role, policy.search_min_role)),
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
                | ShareAction::Search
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
    version: Option<VersionId>,
    session: Option<PermitSession>,
}

/// The link session a permit was issued to: where it lives and which link and session
/// passed the check. A release compares these with what it is about to serve.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PermitSession {
    pub scope: DriveScope,
    pub link_id: LinkId,
    pub session_mac: Mac32,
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
            version: None,
            session: None,
        }
    }

    /// Bind the permit to the link session that passed the check.
    pub(crate) fn with_session(mut self, session: PermitSession) -> Self {
        self.session = Some(session);
        self
    }

    /// The link session this permit was issued to, `None` for an account.
    pub fn session(&self) -> Option<PermitSession> {
        self.session
    }

    /// Attach the item's current version, read from the primary in the same check.
    pub(crate) fn with_version(mut self, version: Option<VersionId>) -> Self {
        self.version = version;
        self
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

    /// The item's current version when the check ran, if the item has content. A
    /// version-bound release serves this version and never one named by the caller.
    pub fn version(&self) -> Option<VersionId> {
        self.version
    }
}

/// What one subject may fetch from the blob gateway right now, as decided by the ACL
/// resolver or by a live share link. `generation` is the workspace ACL epoch.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BlobAccess {
    /// The account, or the link for a link subject.
    pub actor: Uuid,
    pub role: ShareRole,
    /// Watermarked tiles only, never the native bytes.
    pub view_only: bool,
    pub generation: u64,
    pub expires_at: Option<UnixTime>,
}

/// One access revocation, as the revocation ledger keeps it so the restore reconcile can
/// make it again on a database restored from before it.
///
/// Each variant names the change exactly. The reconcile applies an entry only when its id
/// is not recorded in `drive_ledger_applied` (the restored database does not have the
/// change), and then corrects the restored state itself, so nothing is left for a later,
/// unrelated change to undo. Epochs are never compared to decide it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AclRevocation {
    /// The ACL entry of `subject` on `item_id` was removed (`kept: None`) or lowered to
    /// `kept` (role, signer).
    Grant {
        item_id: ItemId,
        subject: AclSubject,
        kept: Option<(ShareRole, bool)>,
    },
    /// `item_id` was made restricted, cutting what was inherited through it.
    Restricted { item_id: ItemId },
    /// Ownership of `item_id` passed from `from` to `to`.
    OwnerTransferred {
        item_id: ItemId,
        from: ActorId,
        to: ActorId,
    },
    /// The group was removed.
    GroupRemoved { group: GroupId },
    /// The account was removed from the group.
    GroupMemberRemoved { group: GroupId, member: ActorId },
    /// The account was removed from the workspace.
    MemberRemoved { member: ActorId },
    /// The account was deactivated.
    MemberDeactivated { member: ActorId },
    /// The account was turned from a member into a guest.
    MemberToGuest { member: ActorId },
    /// The account's access was set to end at `ends_at`, earlier than before.
    MemberEnds { member: ActorId, ends_at: UnixTime },
    /// The organization took permissions out of its ceiling, leaving `ceiling`.
    CeilingLowered { ceiling: Permissions },
    /// `item_id` was moved under `parent`, away from what it inherited before. Every move
    /// is kept, whatever the two folders share: access to either can change later.
    Moved { item_id: ItemId, parent: ItemId },
    /// `item_id` was moved to the Trash.
    Trashed { item_id: ItemId },
    /// Remove all pre-stop grants even if the owner later restores the item.
    SharingStopped { item_id: ItemId },
    /// `item_id` was deleted permanently, with everything in it. The entry's `items` lists
    /// every item of the deletion, top down: a restored database may have any of them in
    /// another folder. One entry per deletion, in one append.
    Purged { item_id: ItemId },
    /// The link on `item_id` was revoked. A revoked link is revoked again whatever the
    /// restored state.
    LinkRevoked { item_id: ItemId, link: LinkId },
    /// The link on `item_id` was narrowed (audience, role, expiry, tiles-only, one-time
    /// code, passcode) or its secret rotated. A database restored from before the change
    /// has the wider link or the old, possibly leaked, secret, so the reconcile revokes it.
    LinkChanged { item_id: ItemId, link: LinkId },
    /// The pending invitation to `item_id` was cancelled.
    InviteCancelled { item_id: ItemId, invite: InviteId },
    /// The pending offer of `item_id` to `successor` was withdrawn, or replaced by an offer
    /// to someone else.
    TransferWithdrawn { item_id: ItemId, successor: ActorId },
    /// A source of wrong passcodes or one-time codes on the link was made to wait
    /// (`link_failures`): `failures` in a row and `day_failures` on `day`, waiting until
    /// `until`. A restore would reset the count and let the guessing go on, so the
    /// reconcile keeps the higher count and the later wait.
    LinkLockout {
        item_id: ItemId,
        link: LinkId,
        source: Mac32,
        failures: u32,
        day: u64,
        day_failures: u32,
        until: UnixTime,
    },
    /// The link reached its daily ceiling of wrong attempts (`link_pressure`): `failures`
    /// on `day`. The reconcile keeps the higher count, so the link stays at its ceiling.
    LinkCeiling {
        item_id: ItemId,
        link: LinkId,
        day: u64,
        failures: u32,
    },
}

impl AclRevocation {
    /// The item the revocation was made on, if it was made on one.
    pub const fn item(self) -> Option<ItemId> {
        match self {
            Self::Grant { item_id, .. }
            | Self::Restricted { item_id }
            | Self::Moved { item_id, .. }
            | Self::Trashed { item_id }
            | Self::SharingStopped { item_id }
            | Self::Purged { item_id }
            | Self::OwnerTransferred { item_id, .. }
            | Self::LinkRevoked { item_id, .. }
            | Self::LinkChanged { item_id, .. }
            | Self::InviteCancelled { item_id, .. }
            | Self::TransferWithdrawn { item_id, .. }
            | Self::LinkLockout { item_id, .. }
            | Self::LinkCeiling { item_id, .. } => Some(item_id),
            Self::GroupRemoved { .. }
            | Self::GroupMemberRemoved { .. }
            | Self::MemberRemoved { .. }
            | Self::MemberDeactivated { .. }
            | Self::MemberToGuest { .. }
            | Self::MemberEnds { .. }
            | Self::CeilingLowered { .. } => None,
        }
    }

    /// Whether the correction changes the identity projection or the organization ceiling
    /// (`maktab_drive_admin`) rather than the ACL, the items or the links (`maktab_drive_app`).
    pub const fn is_identity(self) -> bool {
        matches!(
            self,
            Self::GroupRemoved { .. }
                | Self::GroupMemberRemoved { .. }
                | Self::MemberRemoved { .. }
                | Self::MemberDeactivated { .. }
                | Self::MemberToGuest { .. }
                | Self::MemberEnds { .. }
                | Self::CeilingLowered { .. }
        )
    }

    /// The ledger's `subject_id`: who lost access, such as `user:<id>`, `group:<id>`,
    /// `workspace:<id>`, `member:<id>`, `share:<link>` or, for an offer of access nobody
    /// holds yet, `invite:<id>` or `offer:<account>`.
    pub fn subject_id(self, scope: DriveScope) -> String {
        let subject = |subject: AclSubject| match subject {
            AclSubject::User(actor) => format!("user:{}", actor.0),
            AclSubject::Group(group) => format!("group:{}", group.0),
            AclSubject::Workspace => format!("workspace:{}", scope.workspace_id.0),
        };
        match self {
            Self::Grant { subject: s, .. } => subject(s),
            Self::Restricted { .. }
            | Self::CeilingLowered { .. }
            | Self::Moved { .. }
            | Self::Trashed { .. }
            | Self::SharingStopped { .. }
            | Self::Purged { .. } => subject(AclSubject::Workspace),
            Self::OwnerTransferred { from, .. } => subject(AclSubject::User(from)),
            Self::GroupRemoved { group } => subject(AclSubject::Group(group)),
            Self::GroupMemberRemoved { member, .. } | Self::MemberToGuest { member } => {
                subject(AclSubject::User(member))
            }
            Self::MemberRemoved { member }
            | Self::MemberDeactivated { member }
            | Self::MemberEnds { member, .. } => {
                format!("member:{}", member.0)
            }
            Self::LinkRevoked { link, .. } | Self::LinkChanged { link, .. } => {
                crate::drive::share_blob::link_subject(link)
            }
            Self::InviteCancelled { invite, .. } => format!("invite:{}", invite.0),
            Self::TransferWithdrawn { successor, .. } => format!("offer:{}", successor.0),
            // No access row has this subject: the reconcile never revokes one for it.
            Self::LinkLockout { link, .. } | Self::LinkCeiling { link, .. } => {
                format!("counter:{}", link.0)
            }
        }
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
    /// The link secret sealed for its tenant, workspace, link and generation.
    pub token_box: Vec<u8>,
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
    /// Whether the challenge checked the passcode before the code was mailed. A link at
    /// its daily ceiling mails the code first, and its redemption checks the passcode.
    pub passcode_checked: bool,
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

/// Row of `share_receipts`: one idempotency key bound to its actor, operation, target and
/// keyed request digest, with the result to replay.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReceiptRow {
    pub op_id: OperationId,
    pub actor_id: ActorId,
    pub operation: String,
    pub target: Uuid,
    pub request_mac: Mac32,
    pub result: Vec<u8>,
}

/// Row of `ownership_transfers`: the one pending transfer of an item.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TransferRow {
    pub item_id: ItemId,
    pub from_owner: ActorId,
    pub successor: ActorId,
    pub expires_at: UnixTime,
}

/// Outcome of reserving one attempt for a source on a link.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AttemptSlot {
    /// The attempt is counted. `failures` is the consecutive count including it and
    /// `day_failures` the count for the day.
    Reserved { failures: u32, day_failures: u32 },
    /// The source is backing off until `until`. Nothing was counted.
    Blocked { until: UnixTime },
}

/// Database operations behind the single authority, invitations, links and the gateway.
/// Every method runs inside the caller's scoped transaction on the regional primary.
pub trait AclTxBackend {
    /// Record, in the caller's transaction, that a revocation-ledger entry is applied to
    /// this database, and return the entry's new id. A database restored from a backup
    /// then holds the ids of exactly the ledgered changes the backup has.
    fn ledger_entry_applied(&mut self, scope: DriveScope) -> Result<Uuid, DriveError>;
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
    fn acl_entry_exists(
        &mut self,
        scope: DriveScope,
        item_id: ItemId,
        subject: AclSubject,
    ) -> Result<bool, DriveError>;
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
    /// Take every permission outside `ceiling` out of the organization ceiling, without
    /// moving the epoch. Returns whether that changed it. Restore reconcile only: the
    /// database refuses it in a workspace that is not fenced.
    fn ceiling_narrow(
        &mut self,
        scope: DriveScope,
        ceiling: Permissions,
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

    /// Cancel every pending invitation of the workspace. Returns how many there were.
    /// Restore reconcile only.
    fn invites_cancel_pending(
        &mut self,
        scope: DriveScope,
        now: UnixTime,
    ) -> Result<u64, DriveError>;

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

    fn receipt_get(
        &mut self,
        scope: DriveScope,
        op_id: OperationId,
    ) -> Result<Option<ReceiptRow>, DriveError>;
    fn receipt_insert(
        &mut self,
        scope: DriveScope,
        receipt: &ReceiptRow,
        now: UnixTime,
    ) -> Result<(), DriveError>;

    /// Delete receipts written before `before`. Sweeper role only.
    fn receipts_purge(&mut self, scope: DriveScope, before: UnixTime) -> Result<u64, DriveError>;

    /// Take the pending transfer of an item in one `DELETE ... RETURNING`: only if it
    /// names this successor, comes from this owner and has not expired at `now`.
    fn transfer_take(
        &mut self,
        scope: DriveScope,
        item_id: ItemId,
        successor: ActorId,
        from_owner: ActorId,
        now: UnixTime,
    ) -> Result<Option<TransferRow>, DriveError>;
    /// Replace the pending transfer of an item.
    fn transfer_put(
        &mut self,
        scope: DriveScope,
        transfer: &TransferRow,
        now: UnixTime,
    ) -> Result<(), DriveError>;
    /// Delete the pending transfer of an item and return the successor it named.
    fn transfer_delete(
        &mut self,
        scope: DriveScope,
        item_id: ItemId,
    ) -> Result<Option<ActorId>, DriveError>;
    /// Withdraw every pending transfer of the workspace. Returns how many there were.
    /// Restore reconcile only.
    fn transfers_delete_all(&mut self, scope: DriveScope) -> Result<u64, DriveError>;
    /// End every link visit of the workspace: consume every open one-time-code challenge
    /// and revoke every live link session. Returns how many of each. Restore reconcile
    /// only: a restored challenge may have been used, or have had its wrong attempts
    /// counted, after the backup, and a restored session may have been ended.
    fn link_visits_end_all(
        &mut self,
        scope: DriveScope,
        now: UnixTime,
    ) -> Result<(u64, u64), DriveError>;

    /// Count one attempt of `source` on a link, unless the source is backing off at `now`.
    /// `day` is days since the Unix epoch. One atomic statement.
    fn attempt_reserve(
        &mut self,
        scope: DriveScope,
        link_id: LinkId,
        source: &Mac32,
        day: u64,
        now: UnixTime,
    ) -> Result<AttemptSlot, DriveError>;
    fn attempt_block(
        &mut self,
        scope: DriveScope,
        link_id: LinkId,
        source: &Mac32,
        until: UnixTime,
    ) -> Result<(), DriveError>;
    /// Give a reserved attempt back. The day's count loses the reservation and the
    /// back-off it set is cleared. `passed` also ends the run of consecutive failures;
    /// without it (nothing was checked) only this reservation leaves that count.
    fn attempt_refund(
        &mut self,
        scope: DriveScope,
        link_id: LinkId,
        source: &Mac32,
        passed: bool,
    ) -> Result<(), DriveError>;
    /// Add one failed attempt to the link's total for `day` and return that total.
    fn link_pressure_add(
        &mut self,
        scope: DriveScope,
        link_id: LinkId,
        day: u64,
    ) -> Result<u32, DriveError>;
    /// The link's total of failed attempts on `day`.
    fn link_pressure(
        &mut self,
        scope: DriveScope,
        link_id: LinkId,
        day: u64,
    ) -> Result<u32, DriveError>;
    /// Claim the link's one ceiling alert of `day`. `false` when it was already raised.
    fn link_alert_claim(
        &mut self,
        scope: DriveScope,
        link_id: LinkId,
        day: u64,
    ) -> Result<bool, DriveError>;
    /// Take one of the `limit` passcode checks the link may run in `minute`, counted
    /// across every gateway process. `false` when the minute is used up.
    fn link_lane_take(
        &mut self,
        scope: DriveScope,
        link_id: LinkId,
        minute: u64,
        limit: u32,
    ) -> Result<bool, DriveError>;
    /// Delete the failure counters whose last day is before `before_day` and that hold
    /// no wait past `now`. Returns how many rows went.
    fn link_counters_purge(
        &mut self,
        scope: DriveScope,
        before_day: u64,
        now: UnixTime,
    ) -> Result<u64, DriveError>;

    /// Write the blob gateway's row for `subject` on `item_id`: the given access, or
    /// revoked when there is none. Nothing is written for an item without blob storage.
    fn blob_access_project(
        &mut self,
        scope: DriveScope,
        item_id: ItemId,
        subject: &str,
        access: Option<&BlobAccess>,
    ) -> Result<(), DriveError>;
    /// Append one record to the tenant's hash-chained audit trail (`drive_audit_events`).
    fn audit_chain_append(
        &mut self,
        scope: DriveScope,
        event_code: &str,
        actor: Option<ActorId>,
        item_id: Option<ItemId>,
        now: UnixTime,
    ) -> Result<(), DriveError>;
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
struct CacheKey {
    scope: DriveScope,
    principal: ActorId,
    item_id: ItemId,
    epoch: AclEpoch,
    /// A restore winds `epoch` back, and the reconcile then moves it to values a server
    /// that kept running may have cached under. The restore generation is new after every
    /// reconcile, so no decision cached before it can match after it.
    restore_generation: Uuid,
}

#[derive(Clone, Copy)]
struct CacheEntry {
    grant: Grant,
    valid_until: Option<UnixTime>,
}

/// Positive decision cache keyed by region, tenant, workspace, principal, item, epoch and
/// restore generation.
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
    ledgers: Vec<Arc<dyn RevocationLedgerSink>>,
}

impl AclAuthority {
    pub fn new(clock: Arc<dyn Clock>, policy: ShareOrgPolicy) -> Self {
        Self {
            clock,
            policy,
            cache: None,
            ledgers: Vec::new(),
        }
    }

    /// Attach a positive decision cache.
    pub fn with_cache(mut self, cache: Arc<PermissionCache>) -> Self {
        self.cache = Some(cache);
        self
    }

    /// Attach the object-locked revocation ledger of a blob region: the same sink the
    /// region's blob gateway reconciles from after a restore. A later sink of the same
    /// region replaces the earlier one.
    ///
    /// Every access revocation in a workspace of that region (see [`AclRevocation`]) then
    /// appends an entry before its transaction commits. A workspace of a blob region
    /// without a ledger cannot revoke at all: the change fails closed.
    pub fn with_revocation_ledger(mut self, ledger: Arc<dyn RevocationLedgerSink>) -> Self {
        let region = ledger.region();
        self.ledgers.retain(|known| known.region() != region);
        self.ledgers.push(ledger);
        self
    }

    /// Append `revocation` to the region's ledger at the ACL epoch it raised. Call it
    /// inside the revoking transaction, after the epoch bump and before the commit: a
    /// failed append fails the change. Withdrawing an offer nobody took up yet (an
    /// invitation, an ownership transfer) changes nobody's access and raises no epoch; its
    /// entry carries the current one.
    ///
    /// The entry's id is recorded in `drive_ledger_applied` in the same transaction, so a
    /// database restored from a backup holds the ids of exactly the ledgered changes the
    /// backup has, and the reconcile makes every other one again.
    ///
    /// The append runs under the workspace lock on purpose. The entry's generation is the
    /// epoch the change raised, which belongs to this change alone only under that lock,
    /// and the reconcile raises the restored epoch to it. Appending after the commit would
    /// leave a window in which the change is committed without an entry: a restore in
    /// that window would bring the access back. An append whose transaction then fails to
    /// commit leaves an entry for a change that never happened, with no applied record;
    /// the next startup fences the workspace and the reconcile makes that change anyway
    /// (fails closed, see the DR runbook).
    ///
    /// KSA membership restrictions require the separate offline history. The
    /// blob gateway cannot record them. Other non-blob changes retain their policy.
    pub(crate) fn ledger_revocation(
        &self,
        tx: &mut ScopedTx<'_>,
        scope: DriveScope,
        revocation: AclRevocation,
        epoch: AclEpoch,
    ) -> Result<(), DriveError> {
        self.ledger_change(scope, revocation, epoch, || {
            tx.backend().ledger_entry_applied(scope)
        })
    }

    /// Ledger one permanent deletion: a single entry that names every item of it, top
    /// down, appended once. Either the ledger has the whole deletion or none of it, and
    /// its id is recorded as applied in the deleting transaction, so the reconcile knows
    /// whether the database made it: recorded, it did all of it; not recorded (restored
    /// from before it, or its commit failed after the append), it made none of it, and
    /// the reconcile puts every item of it back in the Trash, restricted.
    pub(crate) fn ledger_purge(
        &self,
        tx: &mut ScopedTx<'_>,
        scope: DriveScope,
        items: &[ItemId],
        epoch: AclEpoch,
    ) -> Result<(), DriveError> {
        let Some(&root) = items.first() else {
            return Ok(());
        };
        self.ledger_entry(
            scope,
            AclRevocation::Purged { item_id: root },
            items.to_vec(),
            epoch,
            || tx.backend().ledger_entry_applied(scope),
        )
    }

    /// [`Self::ledger_revocation`] for a transaction that is not a Drive one: `record`
    /// inserts the `drive_ledger_applied` row and returns its id.
    pub(crate) fn ledger_change(
        &self,
        scope: DriveScope,
        revocation: AclRevocation,
        epoch: AclEpoch,
        record: impl FnOnce() -> Result<Uuid, DriveError>,
    ) -> Result<(), DriveError> {
        self.ledger_entry(scope, revocation, Vec::new(), epoch, record)
    }

    fn ledger_entry(
        &self,
        scope: DriveScope,
        revocation: AclRevocation,
        items: Vec<ItemId>,
        epoch: AclEpoch,
        record: impl FnOnce() -> Result<Uuid, DriveError>,
    ) -> Result<(), DriveError> {
        let region = match scope.region {
            HomeRegion::Eu => BlobRegion::Eu,
            HomeRegion::Us => BlobRegion::Us,
            HomeRegion::MeKsa
                if matches!(
                    revocation,
                    AclRevocation::MemberRemoved { .. }
                        | AclRevocation::MemberDeactivated { .. }
                        | AclRevocation::MemberToGuest { .. }
                        | AclRevocation::MemberEnds { .. }
                ) =>
            {
                return Err(DriveError::new(DriveErrorCode::Unavailable))
            }
            _ => return Ok(()),
        };
        let ledger = self
            .ledgers
            .iter()
            .find(|ledger| ledger.region() == region)
            .ok_or_else(|| DriveError::new(DriveErrorCode::Unavailable))?;
        let min_generation = u64::try_from(epoch.0)
            .ok()
            .filter(|generation| *generation >= 1)
            .ok_or_else(|| DriveError::new(DriveErrorCode::Unavailable))?;
        // Recorded before the append: a failed record leaves nothing in the ledger.
        let entry_id = record()?;
        ledger
            .append_locked(&RevocationLedgerEntry {
                entry_id,
                region,
                tenant_id: scope.tenant_id,
                workspace_id: scope.workspace_id,
                doc_id: DocumentId(revocation.item().map_or(Uuid::nil(), |item| item.0)),
                subject_id: revocation.subject_id(scope),
                min_generation,
                revoked_at: self.now(),
                acl: Some(revocation),
                items,
            })
            .map(|_| ())
            .map_err(|_| DriveError::new(DriveErrorCode::Unavailable))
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
        Self::primary_policy(backend, scope).map(|(epoch, _)| epoch)
    }

    /// The workspace epoch and the organization ceiling, read together from the primary.
    /// A ceiling change moves the epoch in the same statement (`storage::pg`), so a
    /// decision cached under an epoch was made under that epoch's ceiling.
    pub(crate) fn primary_policy(
        backend: &mut dyn DriveTxBackend,
        scope: DriveScope,
    ) -> Result<(AclEpoch, Permissions), Denied> {
        Self::primary_state(backend, scope).map(|(epoch, ceiling, _)| (epoch, ceiling))
    }

    /// [`Self::primary_policy`] and the workspace's restore generation.
    fn primary_state(
        backend: &mut dyn DriveTxBackend,
        scope: DriveScope,
    ) -> Result<(AclEpoch, Permissions, Uuid), Denied> {
        match backend.get_workspace(scope) {
            Ok(workspace) => Ok((
                workspace.acl_epoch,
                workspace.ceiling,
                workspace.restore_generation,
            )),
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
        let (epoch, ceiling, restore_generation) = Self::primary_state(backend, scope)?;
        let key = CacheKey {
            scope,
            principal: actor_id,
            item_id,
            epoch,
            restore_generation,
        };
        let cache = self.cache.as_ref().filter(|_| !include_trashed);
        if let Some(grant) = cache.and_then(|cache| cache.get(&key, self.now())) {
            let grant = cap_grant(grant, ceiling)?;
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
        let grant = cap_grant(grant, ceiling)?;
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

    fn record_revocation(
        &self,
        tx: &mut ScopedTx<'_>,
        revocation: AclRevocation,
        epoch: AclEpoch,
    ) -> Result<(), DriveError> {
        let scope = tx.scope();
        self.ledger_revocation(tx, scope, revocation, epoch)
    }

    fn record_purge(
        &self,
        tx: &mut ScopedTx<'_>,
        items: &[ItemId],
        epoch: AclEpoch,
    ) -> Result<(), DriveError> {
        let scope = tx.scope();
        self.ledger_purge(tx, scope, items, epoch)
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
/// Outbox topic: mail a one-time code after the challenge has committed.
pub const TOPIC_CODE_MAIL: &str = "share.code.mail";
/// Outbox topic: tell a link's owner that the link is under a guessing attack.
pub const TOPIC_LINK_ALERT: &str = "share.link.alert";
/// Outbox topic: the sharing audit trail. Records carry opaque IDs and codes only.
pub const TOPIC_SHARE_AUDIT: &str = "drive.audit.share";

/// What a sharing audit record reports.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ShareAuditEvent {
    GrantPut,
    GrantDelete,
    BoundarySet,
    TransferOffer,
    TransferAccept,
    TransferCancel,
    LinkCreate,
    LinkPatch,
    LinkRevoke,
    InviteAccept,
    InviteCancel,
    PasscodeLockout,
    OtpLockout,
    /// The link's daily ceiling of failed attempts was reached.
    LinkCeiling,
    /// A pinned template edition was published.
    TemplatePublish,
    /// A template edition was retired.
    TemplateRetire,
    /// A new document was instantiated from a template edition.
    TemplateClone,
}

impl ShareAuditEvent {
    pub const ALL: [Self; 17] = [
        Self::GrantPut,
        Self::GrantDelete,
        Self::BoundarySet,
        Self::TransferOffer,
        Self::TransferAccept,
        Self::TransferCancel,
        Self::LinkCreate,
        Self::LinkPatch,
        Self::LinkRevoke,
        Self::InviteAccept,
        Self::InviteCancel,
        Self::PasscodeLockout,
        Self::OtpLockout,
        Self::LinkCeiling,
        Self::TemplatePublish,
        Self::TemplateRetire,
        Self::TemplateClone,
    ];

    /// Stable decision code.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::GrantPut => "grant.put",
            Self::GrantDelete => "grant.delete",
            Self::BoundarySet => "boundary.set",
            Self::TransferOffer => "transfer.offer",
            Self::TransferAccept => "transfer.accept",
            Self::TransferCancel => "transfer.cancel",
            Self::LinkCreate => "link.create",
            Self::LinkPatch => "link.patch",
            Self::LinkRevoke => "link.revoke",
            Self::InviteAccept => "invite.accept",
            Self::InviteCancel => "invite.cancel",
            Self::PasscodeLockout => "passcode.lockout",
            Self::OtpLockout => "otp.lockout",
            Self::LinkCeiling => "link.ceiling",
            Self::TemplatePublish => "template.publish",
            Self::TemplateRetire => "template.retire",
            Self::TemplateClone => "template.clone",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|event| event.as_str() == code)
    }
}

/// One sharing audit record: a decision code, opaque IDs and a time. It never carries a
/// name, a mailbox, a secret or a digest of one.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ShareAuditRecord {
    pub event: ShareAuditEvent,
    /// The signed-in account that acted. `None` for an anonymous link visitor.
    pub actor: Option<ActorId>,
    pub item_id: Option<ItemId>,
    /// The link, invitation, grant subject or other account the event is about.
    pub object: Option<Uuid>,
    pub at: UnixTime,
}

fn put_optional(wire: Wire, id: Option<Uuid>) -> Wire {
    match id {
        Some(id) => wire.byte(1).uuid(id),
        None => wire.byte(0),
    }
}

fn take_optional(wire: &mut Unwire<'_>) -> Result<Option<Uuid>, DriveError> {
    match wire.byte()? {
        0 => Ok(None),
        1 => wire.uuid().map(Some),
        _ => Err(DriveError::new(DriveErrorCode::Unavailable)),
    }
}

impl ShareAuditRecord {
    /// Outbox payload, before sealing.
    pub fn encode(&self) -> Vec<u8> {
        let code = self.event.as_str().as_bytes();
        let mut wire = Wire::new()
            .byte(u8::try_from(code.len()).unwrap_or(u8::MAX))
            .bytes(code);
        wire = put_optional(wire, self.actor.map(|actor| actor.0));
        wire = put_optional(wire, self.item_id.map(|item| item.0));
        wire = put_optional(wire, self.object);
        wire.u64(self.at.secs()).done()
    }

    /// Read back a payload produced by [`Self::encode`].
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let mut wire = Unwire::new(bytes);
        let len = usize::from(wire.byte().ok()?);
        let code = wire.slice(len).ok()?;
        let event = ShareAuditEvent::from_code(core::str::from_utf8(code).ok()?)?;
        let actor = take_optional(&mut wire).ok()?.map(ActorId);
        let item_id = take_optional(&mut wire).ok()?.map(ItemId);
        let object = take_optional(&mut wire).ok()?;
        let at = UnixTime(wire.u64().ok()?);
        wire.finish().ok()?;
        Some(Self {
            event,
            actor,
            item_id,
            object,
            at,
        })
    }
}

/// Builder for the small fixed-layout byte strings kept in receipts and outbox payloads.
pub(crate) struct Wire(Vec<u8>);

impl Wire {
    pub(crate) fn new() -> Self {
        Self(Vec::new())
    }

    pub(crate) fn byte(mut self, value: u8) -> Self {
        self.0.push(value);
        self
    }

    pub(crate) fn uuid(mut self, value: Uuid) -> Self {
        self.0.extend_from_slice(value.as_bytes());
        self
    }

    pub(crate) fn u64(mut self, value: u64) -> Self {
        self.0.extend_from_slice(&value.to_be_bytes());
        self
    }

    pub(crate) fn i64(mut self, value: i64) -> Self {
        self.0.extend_from_slice(&value.to_be_bytes());
        self
    }

    pub(crate) fn bytes(mut self, value: &[u8]) -> Self {
        self.0.extend_from_slice(value);
        self
    }

    pub(crate) fn done(self) -> Vec<u8> {
        self.0
    }
}

/// Reader for [`Wire`] byte strings. A short or over-long string is corrupt state.
pub(crate) struct Unwire<'a>(&'a [u8]);

impl<'a> Unwire<'a> {
    pub(crate) fn new(bytes: &'a [u8]) -> Self {
        Self(bytes)
    }

    pub(crate) fn slice(&mut self, len: usize) -> Result<&'a [u8], DriveError> {
        if self.0.len() < len {
            return Err(DriveError::new(DriveErrorCode::Unavailable));
        }
        let (head, rest) = self.0.split_at(len);
        self.0 = rest;
        Ok(head)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], DriveError> {
        <[u8; N]>::try_from(self.slice(N)?)
            .map_err(|_| DriveError::new(DriveErrorCode::Unavailable))
    }

    pub(crate) fn byte(&mut self) -> Result<u8, DriveError> {
        self.array::<1>().map(|bytes| bytes[0])
    }

    pub(crate) fn uuid(&mut self) -> Result<Uuid, DriveError> {
        self.array::<16>().map(Uuid::from_bytes)
    }

    pub(crate) fn u64(&mut self) -> Result<u64, DriveError> {
        self.array::<8>().map(u64::from_be_bytes)
    }

    pub(crate) fn i64(&mut self) -> Result<i64, DriveError> {
        self.array::<8>().map(i64::from_be_bytes)
    }

    /// Everything not yet read.
    pub(crate) fn rest(&mut self) -> &'a [u8] {
        core::mem::take(&mut self.0)
    }

    pub(crate) fn finish(self) -> Result<(), DriveError> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(DriveError::new(DriveErrorCode::Unavailable))
        }
    }
}

/// An `Idempotency-Key` bound to the request it first carried.
pub(crate) struct Receipt {
    op_id: OperationId,
    actor: ActorId,
    operation: &'static str,
    target: Uuid,
    request_mac: Mac32,
}

pub(crate) fn epoch_result(epoch: AclEpoch) -> Vec<u8> {
    Wire::new().i64(epoch.0).done()
}

pub(crate) fn stored_epoch(stored: &[u8]) -> Result<EpochResponse, DriveError> {
    let mut wire = Unwire::new(stored);
    let epoch = AclEpoch(wire.i64()?);
    wire.finish()?;
    Ok(EpochResponse { epoch })
}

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

    /// Decrypt an outbox payload queued under `topic` in `scope`.
    pub fn open(
        &self,
        scope: DriveScope,
        topic: &str,
        payload_cipher: &[u8],
    ) -> Result<Vec<u8>, DriveError> {
        self.keys
            .open_outbox(
                &[
                    scope.tenant_id.0.as_bytes(),
                    scope.workspace_id.0.as_bytes(),
                    topic.as_bytes(),
                ],
                &SealedBox::from_bytes(payload_cipher.to_vec()),
            )
            .map(|plain| plain.expose().to_vec())
            .map_err(|_| DriveError::new(DriveErrorCode::Unavailable))
    }

    /// Queue one audit record in the caller's transaction, so it commits or rolls back
    /// with the change it reports.
    pub(crate) fn audit(
        &self,
        tx: &mut ScopedTx<'_>,
        event: ShareAuditEvent,
        actor: Option<ActorId>,
        item_id: Option<ItemId>,
        object: Option<Uuid>,
        now: UnixTime,
    ) -> Result<(), DriveError> {
        // Only the app role writes sharing records. The sweeper and the identity
        // projection never change sharing, so a record from them is refused here rather
        // than written outside the hash chain.
        if tx.role() != DriveDbRole::App {
            return Err(DriveError::new(DriveErrorCode::Forbidden));
        }
        let record = ShareAuditRecord {
            event,
            actor,
            item_id,
            object,
            at: now,
        };
        // Every record is its own event: the dedupe value is random, not derived.
        let dedupe: [u8; 16] = maktab_crypto::random_array(self.rng.as_ref())
            .map_err(|_| DriveError::new(DriveErrorCode::Unavailable))?;
        self.publish(
            tx,
            TOPIC_SHARE_AUDIT,
            dedupe.to_vec(),
            &record.encode(),
            now,
        )?;
        // The same record joins the tenant's hash chain, next to the blob gateway's own,
        // in every home region. Taken last: the chain's advisory lock comes after every
        // row lock of the change it reports (see `PgDriveStore::append_audit_tx`).
        let scope = tx.scope();
        let code = format!("share.{}", event.as_str());
        tx.backend()
            .audit_chain_append(scope, &code, actor, item_id, now)
    }

    /// Bind an idempotency key to its actor, operation, target and a keyed digest of the
    /// request. `parts` must hold every input that changes what the request does.
    pub(crate) fn receipt(
        &self,
        scope: DriveScope,
        op_id: OperationId,
        actor: ActorId,
        operation: &'static str,
        target: Uuid,
        parts: &[&[u8]],
    ) -> Receipt {
        let mut bound: Vec<&[u8]> = vec![
            scope.tenant_id.0.as_bytes(),
            scope.workspace_id.0.as_bytes(),
            operation.as_bytes(),
            actor.0.as_bytes(),
            target.as_bytes(),
        ];
        bound.extend_from_slice(parts);
        Receipt {
            op_id,
            actor,
            operation,
            target,
            request_mac: self.keys.request_mac(&bound),
        }
    }

    /// The stored result of an earlier request under this key, if there was one. The
    /// caller must already hold the workspace lock and have authorized the actor again.
    /// A key first used by another actor, for another operation or target, or with other
    /// input is a conflict (409).
    pub(crate) fn replay(
        &self,
        tx: &mut ScopedTx<'_>,
        receipt: &Receipt,
    ) -> Result<Option<Vec<u8>>, DriveError> {
        let scope = tx.scope();
        match tx.backend().receipt_get(scope, receipt.op_id)? {
            None => Ok(None),
            Some(row)
                if row.actor_id == receipt.actor
                    && row.operation == receipt.operation
                    && row.target == receipt.target
                    && row.request_mac == receipt.request_mac =>
            {
                Ok(Some(row.result))
            }
            Some(_) => Err(DriveError::new(DriveErrorCode::IdempotencyConflict)),
        }
    }

    /// Store the result under the key, in the caller's transaction.
    pub(crate) fn record(
        &self,
        tx: &mut ScopedTx<'_>,
        receipt: &Receipt,
        result: &[u8],
        now: UnixTime,
    ) -> Result<(), DriveError> {
        let scope = tx.scope();
        tx.backend().receipt_insert(
            scope,
            &ReceiptRow {
                op_id: receipt.op_id,
                actor_id: receipt.actor,
                operation: String::from(receipt.operation),
                target: receipt.target,
                request_mac: receipt.request_mac,
                result: result.to_vec(),
            },
            now,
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

/// How long a pending ownership transfer waits for its successor.
pub const TRANSFER_OFFER_TTL_SECS: u64 = 7 * 24 * 3600;

/// A pending ownership transfer, as returned to the owner who offered it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TransferOffer {
    pub item_id: ItemId,
    pub successor: ActorId,
    pub expires_at: UnixTime,
}

/// `GET I/permissions` and the owner-only grant, boundary and transfer mutations.
///
/// Every mutation takes the caller's `Idempotency-Key`. Its receipt, its audit record and
/// the change itself commit in one transaction. A retry is authorized again under the
/// workspace and item locks before it gets the stored result.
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
        op_id: OperationId,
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
        let subject_id = subject.id(scope);
        let receipt = self.outbox.receipt(
            scope,
            op_id,
            actor.actor_id,
            "share.grant.put.v1",
            item_id.0,
            &[
                subject.kind().as_str().as_bytes(),
                subject_id.as_bytes(),
                &request.role.rank().to_be_bytes(),
                &[u8::from(request.signer)],
            ],
        );
        if let Some(stored) = self.outbox.replay(tx, &receipt)? {
            return stored_epoch(&stored);
        }
        let now = self.authority.now();
        let in_scope = match subject {
            AclSubject::User(principal) => tx
                .backend()
                .acl_member(scope, principal)?
                .is_some_and(|member| member.is_current(now)),
            AclSubject::Group(group) => tx.backend().acl_group_exists(scope, group)?,
            AclSubject::Workspace => true,
        };
        if !in_scope {
            return Err(DriveError::new(DriveErrorCode::InvalidInput));
        }
        // Lowering a grant (a lower role, or the signer right taken away) is a revocation,
        // kept across a restore.
        let lowers = tx
            .backend()
            .acl_path_entries(scope, item_id)?
            .iter()
            .any(|entry| {
                entry.item_id == item_id
                    && entry.subject == subject
                    && (request.role < entry.role || (entry.signer && !request.signer))
            });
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
        let epoch = self.outbox.bump_epoch(tx, item_id, now)?;
        if lowers {
            self.authority.ledger_revocation(
                tx,
                scope,
                AclRevocation::Grant {
                    item_id,
                    subject,
                    kept: Some((request.role, request.signer)),
                },
                epoch,
            )?;
        }
        self.outbox.audit(
            tx,
            ShareAuditEvent::GrantPut,
            Some(actor.actor_id),
            Some(item_id),
            Some(subject_id),
            now,
        )?;
        self.outbox
            .record(tx, &receipt, &epoch_result(epoch), now)?;
        Ok(EpochResponse { epoch })
    }

    /// `DELETE I/permissions/{kind}/{id}`: owner only.
    pub fn delete(
        &self,
        tx: &mut ScopedTx<'_>,
        actor: &Actor,
        op_id: OperationId,
        item_id: ItemId,
        subject: AclSubject,
    ) -> Result<EpochResponse, DriveError> {
        self.authority
            .guard_mutation(tx, actor, item_id, ShareAction::ManageAccess)?;
        let scope = tx.scope();
        let subject_id = subject.id(scope);
        let receipt = self.outbox.receipt(
            scope,
            op_id,
            actor.actor_id,
            "share.grant.delete.v1",
            item_id.0,
            &[subject.kind().as_str().as_bytes(), subject_id.as_bytes()],
        );
        if let Some(stored) = self.outbox.replay(tx, &receipt)? {
            return stored_epoch(&stored);
        }
        if !tx.backend().acl_delete_entry(scope, item_id, subject)? {
            return Err(DriveError::new(DriveErrorCode::NotFound));
        }
        let now = self.authority.now();
        let epoch = self.outbox.bump_epoch(tx, item_id, now)?;
        self.authority.ledger_revocation(
            tx,
            scope,
            AclRevocation::Grant {
                item_id,
                subject,
                kept: None,
            },
            epoch,
        )?;
        self.outbox.audit(
            tx,
            ShareAuditEvent::GrantDelete,
            Some(actor.actor_id),
            Some(item_id),
            Some(subject_id),
            now,
        )?;
        self.outbox
            .record(tx, &receipt, &epoch_result(epoch), now)?;
        Ok(EpochResponse { epoch })
    }

    /// `PATCH I/access {boundary}`: owner only.
    pub fn set_boundary(
        &self,
        tx: &mut ScopedTx<'_>,
        actor: &Actor,
        op_id: OperationId,
        item_id: ItemId,
        boundary: AccessBoundary,
    ) -> Result<EpochResponse, DriveError> {
        let (item, _) =
            self.authority
                .guard_mutation(tx, actor, item_id, ShareAction::ManageAccess)?;
        let scope = tx.scope();
        let receipt = self.outbox.receipt(
            scope,
            op_id,
            actor.actor_id,
            "share.boundary.set.v1",
            item_id.0,
            &[boundary.as_str().as_bytes()],
        );
        if let Some(stored) = self.outbox.replay(tx, &receipt)? {
            return stored_epoch(&stored);
        }
        if item.parent_id.is_none() && boundary != AccessBoundary::Restricted {
            // The workspace root stays restricted.
            return Err(DriveError::new(DriveErrorCode::InvalidInput));
        }
        tx.backend().acl_set_boundary(scope, item_id, boundary)?;
        let now = self.authority.now();
        let epoch = self.outbox.bump_epoch(tx, item_id, now)?;
        // Restricting an item cuts what was inherited through it, for everyone.
        if boundary == AccessBoundary::Restricted && item.boundary != AccessBoundary::Restricted {
            self.authority.ledger_revocation(
                tx,
                scope,
                AclRevocation::Restricted { item_id },
                epoch,
            )?;
        }
        self.outbox.audit(
            tx,
            ShareAuditEvent::BoundarySet,
            Some(actor.actor_id),
            Some(item_id),
            None,
            now,
        )?;
        self.outbox
            .record(tx, &receipt, &epoch_result(epoch), now)?;
        Ok(EpochResponse { epoch })
    }

    /// `POST I/transfer {successor}`, step one: the item's current owner records a pending
    /// transfer to an active member. Nothing changes hands here, and an earlier pending
    /// transfer of the item is replaced. No administrator gains read access by it.
    pub fn offer_transfer(
        &self,
        tx: &mut ScopedTx<'_>,
        actor: &Actor,
        op_id: OperationId,
        item_id: ItemId,
        successor: ActorId,
    ) -> Result<TransferOffer, DriveError> {
        let (item, effective) =
            self.authority
                .guard_mutation(tx, actor, item_id, ShareAction::ManageAccess)?;
        if item.owner_id != actor.actor_id {
            return Err(DriveError::new(DriveErrorCode::Forbidden));
        }
        let scope = tx.scope();
        let receipt = self.outbox.receipt(
            scope,
            op_id,
            actor.actor_id,
            "share.transfer.offer.v1",
            item_id.0,
            &[successor.0.as_bytes()],
        );
        if let Some(stored) = self.outbox.replay(tx, &receipt)? {
            let mut wire = Unwire::new(&stored);
            let expires_at = UnixTime(wire.u64()?);
            wire.finish()?;
            return Ok(TransferOffer {
                item_id,
                successor,
                expires_at,
            });
        }
        let now = self.authority.now();
        let successor_ok = successor != actor.actor_id
            && tx
                .backend()
                .acl_member(scope, successor)?
                .is_some_and(|member| {
                    member.standing == Standing::Member && member.is_current(now)
                });
        if !successor_ok {
            return Err(DriveError::new(DriveErrorCode::InvalidInput));
        }
        let expires_at = now.plus(TRANSFER_OFFER_TTL_SECS);
        let replaced = tx.backend().transfer_delete(scope, item_id)?;
        tx.backend().transfer_put(
            scope,
            &TransferRow {
                item_id,
                from_owner: actor.actor_id,
                successor,
                expires_at,
            },
            now,
        )?;
        // The replaced offer is withdrawn: kept across a restore, or its successor could
        // take the item from the restored offer.
        if let Some(replaced) = replaced.filter(|replaced| *replaced != successor) {
            self.authority.ledger_revocation(
                tx,
                scope,
                AclRevocation::TransferWithdrawn {
                    item_id,
                    successor: replaced,
                },
                effective.epoch,
            )?;
        }
        self.outbox.audit(
            tx,
            ShareAuditEvent::TransferOffer,
            Some(actor.actor_id),
            Some(item_id),
            Some(successor.0),
            now,
        )?;
        self.outbox.record(
            tx,
            &receipt,
            &Wire::new().u64(expires_at.secs()).done(),
            now,
        )?;
        Ok(TransferOffer {
            item_id,
            successor,
            expires_at,
        })
    }

    /// `DELETE I/transfer`: the owner withdraws the pending transfer. 404 when there is
    /// none.
    pub fn cancel_transfer(
        &self,
        tx: &mut ScopedTx<'_>,
        actor: &Actor,
        op_id: OperationId,
        item_id: ItemId,
    ) -> Result<(), DriveError> {
        let (item, effective) =
            self.authority
                .guard_mutation(tx, actor, item_id, ShareAction::ManageAccess)?;
        if item.owner_id != actor.actor_id {
            return Err(DriveError::new(DriveErrorCode::Forbidden));
        }
        let scope = tx.scope();
        let receipt = self.outbox.receipt(
            scope,
            op_id,
            actor.actor_id,
            "share.transfer.cancel.v1",
            item_id.0,
            &[],
        );
        if self.outbox.replay(tx, &receipt)?.is_some() {
            return Ok(());
        }
        let successor = tx
            .backend()
            .transfer_delete(scope, item_id)?
            .ok_or_else(|| DriveError::new(DriveErrorCode::NotFound))?;
        // Kept across a restore: the restored offer could still be accepted.
        self.authority.ledger_revocation(
            tx,
            scope,
            AclRevocation::TransferWithdrawn { item_id, successor },
            effective.epoch,
        )?;
        let now = self.authority.now();
        self.outbox.audit(
            tx,
            ShareAuditEvent::TransferCancel,
            Some(actor.actor_id),
            Some(item_id),
            Some(successor.0),
            now,
        )?;
        self.outbox.record(tx, &receipt, &[], now)
    }

    /// `POST I/transfer/accept`, step two: the named successor accepts in a request
    /// authenticated as the successor. Under the workspace and item locks the item must
    /// be live and the caller an active member, and the pending transfer is taken by one
    /// `DELETE ... RETURNING` that requires it to name this caller, come from the item's
    /// current owner and be unexpired. Then the owner is replaced. Every refusal is the
    /// same 404, so the item's existence is not revealed.
    pub fn accept_transfer(
        &self,
        tx: &mut ScopedTx<'_>,
        successor: &Actor,
        op_id: OperationId,
        item_id: ItemId,
    ) -> Result<EpochResponse, DriveError> {
        let hidden = || DriveError::new(DriveErrorCode::NotFound);
        if tx.role() != DriveDbRole::App {
            return Err(DriveError::new(DriveErrorCode::Forbidden));
        }
        if !successor.tenant_bound {
            return Err(hidden());
        }
        let scope = tx.scope();
        let now = self.authority.now();
        tx.backend().lock_workspace(scope)?;
        let item = tx
            .backend()
            .lock_items_sorted(scope, &[item_id])?
            .into_iter()
            .next()
            .ok_or_else(hidden)?;
        let is_member = tx
            .backend()
            .acl_member(scope, successor.actor_id)?
            .is_some_and(|member| member.standing == Standing::Member && member.is_current(now));
        if !is_member {
            return Err(hidden());
        }
        let receipt = self.outbox.receipt(
            scope,
            op_id,
            successor.actor_id,
            "share.transfer.accept.v1",
            item_id.0,
            &[],
        );
        if let Some(stored) = self.outbox.replay(tx, &receipt)? {
            return stored_epoch(&stored);
        }
        if !tx.backend().is_item_live(scope, item_id)? {
            return Err(hidden());
        }
        // One statement takes the offer: it must name this caller, come from the item's
        // current owner and be unexpired. A second acceptance finds no row.
        let pending = tx
            .backend()
            .transfer_take(scope, item_id, successor.actor_id, item.owner_id, now)?
            .ok_or_else(hidden)?;
        tx.backend()
            .acl_set_owner(scope, item_id, successor.actor_id)?;
        let epoch = self.outbox.bump_epoch(tx, item_id, now)?;
        // The former owner loses ownership: kept across a restore.
        self.authority.ledger_revocation(
            tx,
            scope,
            AclRevocation::OwnerTransferred {
                item_id,
                from: item.owner_id,
                to: successor.actor_id,
            },
            epoch,
        )?;
        self.outbox.audit(
            tx,
            ShareAuditEvent::TransferAccept,
            Some(successor.actor_id),
            Some(item_id),
            Some(pending.from_owner.0),
            now,
        )?;
        self.outbox
            .record(tx, &receipt, &epoch_result(epoch), now)?;
        Ok(EpochResponse { epoch })
    }
}

/// How long an idempotency receipt is kept.
pub const RECEIPT_RETENTION_SECS: u64 = 7 * 24 * 3600;

/// Sweeper step (`maktab_drive_purge`): delete the sharing receipts of this scope that are
/// older than [`RECEIPT_RETENTION_SECS`] at `now`. Returns how many were removed.
///
/// A receipt is the only memory of its `Idempotency-Key`. A key that is used again after
/// its receipt was swept is a new request and runs again, so clients must not retry a
/// sharing mutation for longer than the retention.
pub fn purge_share_receipts(tx: &mut ScopedTx<'_>, now: UnixTime) -> Result<u64, DriveError> {
    if tx.role() != DriveDbRole::Purge {
        return Err(DriveError::new(DriveErrorCode::Forbidden));
    }
    let scope = tx.scope();
    let before = UnixTime(now.secs().saturating_sub(RECEIPT_RETENTION_SECS));
    tx.backend().receipts_purge(scope, before)
}

/// Sweeper step (`maktab_drive_purge`): delete the link failure counters of this scope
/// (`link_failures` and `link_pressure`) that are more than a day old at `now`. A counter
/// restarts each UTC day, so an older row holds nothing the back-off still needs, unless
/// its wait runs past `now`. Returns how many rows were removed.
pub fn purge_link_counters(tx: &mut ScopedTx<'_>, now: UnixTime) -> Result<u64, DriveError> {
    if tx.role() != DriveDbRole::Purge {
        return Err(DriveError::new(DriveErrorCode::Forbidden));
    }
    let scope = tx.scope();
    let before_day = (now.secs() / 86_400).saturating_sub(1);
    tx.backend().link_counters_purge(scope, before_day, now)
}

/// Synchronous identity fence (`maktab_drive_admin`): every membership or group change
/// bumps the workspace epoch in the same transaction, so former members, including guests,
/// lose access on the primary at once. Each removal also appends a revocation ledger
/// entry through `authority` in that transaction, so a restore cannot bring it back.
pub struct IdentityFence;

impl IdentityFence {
    fn admin(tx: &ScopedTx<'_>) -> Result<DriveScope, DriveError> {
        if tx.role() != DriveDbRole::Admin {
            return Err(DriveError::new(DriveErrorCode::Forbidden));
        }
        Ok(tx.scope())
    }

    /// Deactivating a current member, bringing their end date forward, or turning a member
    /// into a guest (who loses every workspace grant), is ledgered as a revocation. One call
    /// can do the last two at once; each gets an entry.
    pub fn put_member(
        tx: &mut ScopedTx<'_>,
        authority: &AclAuthority,
        principal: ActorId,
        member: MemberRow,
    ) -> Result<AclEpoch, DriveError> {
        let scope = Self::admin(tx)?;
        tx.backend().lock_workspace(scope)?;
        let now = authority.now();
        let before = tx.backend().acl_member(scope, principal)?;
        // Reject before any mutation, even if the caller commits after an error.
        if scope.region == HomeRegion::MeKsa
            && before.is_some_and(|old| {
                (old.active && !member.active)
                    || (old.standing == Standing::Member && member.standing == Standing::Guest)
                    || member.expires_at.is_some_and(|end| {
                        // The legacy projection rounds fractional PG times to a
                        // second. Even equality might shorten the actual grant.
                        old.expires_at
                            .is_none_or(|prior| end.secs() <= prior.secs())
                    })
            })
        {
            return Err(DriveError::new(DriveErrorCode::Unavailable));
        }
        let before = before.filter(|before| before.is_current(now));
        tx.backend().acl_put_member(scope, principal, &member)?;
        let epoch = tx.backend().bump_acl_epoch(scope)?;
        let Some(before) = before else {
            return Ok(epoch);
        };
        if !member.is_current(now) {
            let revocation = AclRevocation::MemberDeactivated { member: principal };
            authority.ledger_revocation(tx, scope, revocation, epoch)?;
            return Ok(epoch);
        }
        if before.standing == Standing::Member && member.standing == Standing::Guest {
            let revocation = AclRevocation::MemberToGuest { member: principal };
            authority.ledger_revocation(tx, scope, revocation, epoch)?;
        }
        if let Some(ends_at) = member.expires_at.filter(|ends_at| {
            before
                .expires_at
                .is_none_or(|before| ends_at.secs() < before.secs())
        }) {
            let revocation = AclRevocation::MemberEnds {
                member: principal,
                ends_at,
            };
            authority.ledger_revocation(tx, scope, revocation, epoch)?;
        }
        Ok(epoch)
    }

    pub fn remove_member(
        tx: &mut ScopedTx<'_>,
        authority: &AclAuthority,
        principal: ActorId,
    ) -> Result<AclEpoch, DriveError> {
        let scope = Self::admin(tx)?;
        tx.backend().lock_workspace(scope)?;
        if scope.region == HomeRegion::MeKsa && tx.backend().acl_member(scope, principal)?.is_some()
        {
            return Err(DriveError::new(DriveErrorCode::Unavailable));
        }
        let removed = tx.backend().acl_remove_member(scope, principal)?;
        let epoch = tx.backend().bump_acl_epoch(scope)?;
        if removed {
            authority.ledger_revocation(
                tx,
                scope,
                AclRevocation::MemberRemoved { member: principal },
                epoch,
            )?;
        }
        Ok(epoch)
    }

    pub fn put_group(tx: &mut ScopedTx<'_>, group: GroupId) -> Result<AclEpoch, DriveError> {
        let scope = Self::admin(tx)?;
        tx.backend().lock_workspace(scope)?;
        tx.backend().acl_put_group(scope, group)?;
        tx.backend().bump_acl_epoch(scope)
    }

    pub fn remove_group(
        tx: &mut ScopedTx<'_>,
        authority: &AclAuthority,
        group: GroupId,
    ) -> Result<AclEpoch, DriveError> {
        let scope = Self::admin(tx)?;
        tx.backend().lock_workspace(scope)?;
        let removed = tx.backend().acl_remove_group(scope, group)?;
        let epoch = tx.backend().bump_acl_epoch(scope)?;
        if removed {
            authority.ledger_revocation(tx, scope, AclRevocation::GroupRemoved { group }, epoch)?;
        }
        Ok(epoch)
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
        authority: &AclAuthority,
        group: GroupId,
        principal: ActorId,
    ) -> Result<AclEpoch, DriveError> {
        let scope = Self::admin(tx)?;
        tx.backend().lock_workspace(scope)?;
        let removed = tx
            .backend()
            .acl_remove_group_member(scope, group, principal)?;
        let epoch = tx.backend().bump_acl_epoch(scope)?;
        if removed {
            authority.ledger_revocation(
                tx,
                scope,
                AclRevocation::GroupMemberRemoved {
                    group,
                    member: principal,
                },
                epoch,
            )?;
        }
        Ok(epoch)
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
                vault: false,
            },
            PathNode {
                item_id: item(20),
                owner_id: actor(ALICE),
                boundary: folder_boundary,
                trashed: false,
                is_root: false,
                depth: 1,
                vault: false,
            },
            PathNode {
                item_id: item(10),
                owner_id: actor(ALICE),
                boundary: AccessBoundary::Restricted,
                trashed: false,
                is_root: true,
                depth: 2,
                vault: false,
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
            restore_generation: Uuid::nil(),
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
        // After a restore the epoch can come back to 5, but under a new restore
        // generation: the decision cached before the restore never matches again.
        let restored = CacheKey {
            restore_generation: Uuid::from_u128(7),
            ..key(5)
        };
        assert_eq!(cache.get(&restored, UnixTime(99)), None);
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
