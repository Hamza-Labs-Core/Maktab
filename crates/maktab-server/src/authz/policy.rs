//! Tenant authorization and the typed storage capabilities.
//!
//! Every data operation starts here. The policy resolves the transaction-local tenant
//! scope, the workspace home region, active membership and the document ACL, then mints a
//! capability. Capability fields are private to this module, so no other code can
//! construct one:
//!
//! * [`StandardRead`] is the only value [`crate::storage::kms::KeyBroker`] unwraps a key
//!   for. It is never issued for a Vault object, so no service, job or administrator can
//!   obtain server-side plaintext of Vault data.
//! * [`QuarantineWrite`] and [`StandardPublish`] are separate checked write capabilities.
//! * [`VaultRead`] and [`VaultPublish`] move opaque client ciphertext only.
//! * [`JobAuthorization`] is a scoped, short-lived grant for workers. It is rechecked
//!   against the current ACL generation when redeemed.
//! * [`KeyAdmin`] lets an organization Owner or Admin with recent strong authentication
//!   manage keys. It grants no content read.
//!
//! Who holds which role is decided by the one sharing model: [`acl::resolve_path`] walks
//! the item path over ownership and the user, group and workspace grants of
//! `acl_entries`, and stops at the first restricted item. This module maps that role to
//! rights and intersects them with the organization ceiling. Nothing is granted by
//! default, mentions grant nothing and signing is an independent flag. Hidden objects are
//! indistinguishable from missing ones. Share links never reach this policy: a link
//! visitor is served by the share gateway under its own link session.

use crate::auth::session::ActiveSession;
use crate::clock::Clock;
use crate::drive::acl::{self, Denied, Grant, PathNode, Principal, Standing};
use crate::storage::store::{StorageStore, StoreError, TxScope, WorkspaceRow};
use crate::storage::telemetry::{self, Trace};
use maktab_protocol::acl::Permissions;
use maktab_protocol::auth::{Assurance, UnixTime};
use maktab_protocol::drive::{DekId, DriveScope, ItemId};
use maktab_protocol::objects::{
    KeyGeneration, ObjectScope, Purpose, StorageErrorCode, StorageOutcome, StorageReason,
    STANDARD_SCHEMA_VER,
};
use maktab_protocol::sharing::ShareRole;
use maktab_protocol::{
    ActorId, DocumentRole, EncryptionMode, HomeRegion, KeyId, ObjectId, OperationId, RequestId,
    TenantId, WorkspaceId, WorkspaceRole,
};
use std::sync::Arc;
use uuid::Uuid;

/// Longest lifetime of a worker job authorization.
pub const MAX_JOB_TTL_SECS: u64 = 5 * 60;
/// A key administration capability is valid for the step-up window only.
pub const KEY_ADMIN_TTL_SECS: u64 = 5 * 60;

/// Authenticated regional request identity. Built from a verified web session (or, once
/// S04-02 lands, a DPoP-bound access token). It carries no authority by itself.
#[derive(Clone, Copy, Debug)]
pub struct RequestScope {
    pub region: HomeRegion,
    pub tenant: TenantId,
    pub actor: ActorId,
    pub assurance: Assurance,
    pub auth_time: UnixTime,
    pub request_id: RequestId,
    pub op_id: OperationId,
}

impl RequestScope {
    /// Scope of an authenticated regional web session.
    pub fn from_session(
        region: HomeRegion,
        session: &ActiveSession,
        request_id: RequestId,
        op_id: OperationId,
    ) -> Self {
        Self {
            region,
            tenant: session.tenant(),
            actor: session.actor(),
            assurance: session.record.assurance,
            auth_time: session.record.auth_time,
            request_id,
            op_id,
        }
    }

    fn holder(&self) -> Holder {
        Holder {
            region: self.region,
            tenant: self.tenant,
            actor: self.actor,
            request_id: self.request_id,
            op_id: self.op_id,
        }
    }
}

/// Who a capability was issued to.
#[derive(Clone, Copy, Debug)]
struct Holder {
    region: HomeRegion,
    tenant: TenantId,
    actor: ActorId,
    request_id: RequestId,
    op_id: OperationId,
}

impl Holder {
    fn tx(&self) -> TxScope {
        TxScope::bound(self.tenant, self.actor)
    }

    fn trace(&self, workspace: Option<WorkspaceId>, object: Option<ObjectId>) -> Trace {
        Trace {
            region: self.region,
            tenant: Some(self.tenant),
            workspace,
            object,
            actor: Some(self.actor),
            request_id: Some(self.request_id),
            op_id: Some(self.op_id),
        }
    }
}

macro_rules! capability_accessors {
    ($name:ident) => {
        impl $name {
            pub fn scope(&self) -> &ObjectScope {
                &self.scope
            }

            pub fn acl_generation(&self) -> u64 {
                self.acl_generation
            }

            pub fn actor(&self) -> ActorId {
                self.holder.actor
            }

            pub(crate) fn tx(&self) -> TxScope {
                self.holder.tx()
            }

            pub(crate) fn trace(&self) -> Trace {
                self.holder
                    .trace(Some(self.scope.workspace_id), Some(self.scope.object_id))
            }
        }
    };
}

/// Permission to decrypt one published Standard representation.
#[derive(Clone, Debug)]
pub struct StandardRead {
    scope: ObjectScope,
    acl_generation: u64,
    dek_id: KeyId,
    holder: Holder,
}

/// Permission to seal untrusted upload bytes into quarantine staging.
#[derive(Clone, Debug)]
pub struct QuarantineWrite {
    scope: ObjectScope,
    acl_generation: u64,
    key: KeyGeneration,
    holder: Holder,
}

/// Permission to publish one verified Standard representation.
#[derive(Clone, Debug)]
pub struct StandardPublish {
    scope: ObjectScope,
    acl_generation: u64,
    key: KeyGeneration,
    expected_head: u64,
    holder: Holder,
}

/// Permission to fetch opaque Vault ciphertext. It can never yield plaintext.
#[derive(Clone, Debug)]
pub struct VaultRead {
    scope: ObjectScope,
    acl_generation: u64,
    holder: Holder,
}

/// Permission to store opaque client-encrypted Vault ciphertext.
#[derive(Clone, Debug)]
pub struct VaultPublish {
    scope: ObjectScope,
    acl_generation: u64,
    expected_head: u64,
    holder: Holder,
}

capability_accessors!(StandardRead);
capability_accessors!(QuarantineWrite);
capability_accessors!(StandardPublish);
capability_accessors!(VaultRead);
capability_accessors!(VaultPublish);

impl StandardRead {
    pub fn dek_id(&self) -> KeyId {
        self.dek_id
    }
}

/// Stored identity of one quarantined upload (`quarantine_uploads` row). It carries no authority:
/// a worker redeems it against the current membership, ACL, mode and head.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct QuarantineTicket {
    pub region: HomeRegion,
    pub tenant: TenantId,
    pub workspace: WorkspaceId,
    pub object: ObjectId,
    /// The version this upload becomes: the head at reservation plus one.
    pub version: u64,
    pub actor: ActorId,
    pub key: KeyGeneration,
    pub acl_generation: u64,
    pub request_id: RequestId,
    pub op_id: OperationId,
}

impl QuarantineWrite {
    /// The identity to persist with the upload.
    pub fn ticket(&self) -> QuarantineTicket {
        QuarantineTicket {
            region: self.holder.region,
            tenant: self.holder.tenant,
            workspace: self.scope.workspace_id,
            object: self.scope.object_id,
            version: self.scope.version,
            actor: self.holder.actor,
            key: self.key,
            acl_generation: self.acl_generation,
            request_id: self.holder.request_id,
            op_id: self.holder.op_id,
        }
    }

    pub fn dek_id(&self) -> KeyId {
        self.key.dek_id
    }

    pub fn key(&self) -> KeyGeneration {
        self.key
    }
}

impl StandardPublish {
    pub fn dek_id(&self) -> KeyId {
        self.key.dek_id
    }

    pub fn key(&self) -> KeyGeneration {
        self.key
    }

    pub fn expected_head(&self) -> u64 {
        self.expected_head
    }
}

impl VaultPublish {
    pub fn expected_head(&self) -> u64 {
        self.expected_head
    }
}

/// A checked write, typed by the stored mode of the object.
#[derive(Clone, Debug)]
pub enum WriteGrant {
    Standard(StandardPublish),
    Vault(VaultPublish),
}

/// Permission to create an object in a workspace.
#[derive(Clone, Debug)]
pub struct CreateGrant {
    workspace: WorkspaceId,
    holder: Holder,
}

impl CreateGrant {
    pub fn workspace(&self) -> WorkspaceId {
        self.workspace
    }

    pub fn actor(&self) -> ActorId {
        self.holder.actor
    }

    pub(crate) fn tx(&self) -> TxScope {
        self.holder.tx()
    }
}

/// Use of one workspace key generation by the Drive blob path (`drive::blobs`). Only this
/// crate can build one, and the blob service builds it after its own checks: a read after
/// the Drive authorizer allowed the caller on the primary, a write for the holder of a
/// live upload reservation. It names one tenant, workspace and generation, so the key
/// broker never shares a cached key across workspaces.
#[derive(Clone, Copy, Debug)]
pub struct BlobKeyUse {
    region: HomeRegion,
    tenant: TenantId,
    workspace: WorkspaceId,
    actor: ActorId,
    dek_id: KeyId,
    encrypt: bool,
}

impl BlobKeyUse {
    // Made only by the PostgreSQL key adapter, which is not built for wasm32.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub(crate) fn new(scope: DriveScope, actor: ActorId, dek_id: DekId, encrypt: bool) -> Self {
        Self {
            region: scope.region,
            tenant: scope.tenant_id,
            workspace: scope.workspace_id,
            actor,
            dek_id: KeyId(dek_id.0),
            encrypt,
        }
    }

    pub fn workspace(&self) -> WorkspaceId {
        self.workspace
    }

    pub fn dek_id(&self) -> KeyId {
        self.dek_id
    }

    /// A write needs the active generation; a read accepts a retiring one.
    pub fn encrypts(&self) -> bool {
        self.encrypt
    }

    pub(crate) fn tx(&self) -> TxScope {
        TxScope::bound(self.tenant, self.actor)
    }

    pub(crate) fn trace(&self) -> Trace {
        Trace {
            region: self.region,
            tenant: Some(self.tenant),
            workspace: Some(self.workspace),
            object: None,
            actor: Some(self.actor),
            request_id: None,
            op_id: None,
        }
    }
}

/// Permission to change the ACL of one object.
#[derive(Clone, Debug)]
pub struct AclGrant {
    workspace: WorkspaceId,
    object: ObjectId,
    holder: Holder,
}

impl AclGrant {
    pub fn workspace(&self) -> WorkspaceId {
        self.workspace
    }

    pub fn object(&self) -> ObjectId {
        self.object
    }

    pub(crate) fn tx(&self) -> TxScope {
        self.holder.tx()
    }
}

/// Key administration for one workspace. No content read is implied.
#[derive(Clone, Debug)]
pub struct KeyAdmin {
    workspace: WorkspaceId,
    expires_at: UnixTime,
    holder: Holder,
}

impl KeyAdmin {
    pub fn workspace(&self) -> WorkspaceId {
        self.workspace
    }

    pub fn tenant(&self) -> TenantId {
        self.holder.tenant
    }

    pub fn expires_at(&self) -> UnixTime {
        self.expires_at
    }

    pub(crate) fn tx(&self) -> TxScope {
        self.holder.tx()
    }

    pub(crate) fn trace(&self) -> Trace {
        self.holder.trace(Some(self.workspace), None)
    }
}

/// Scoped, short-lived worker authorization for one pinned Standard version.
#[derive(Clone, Debug)]
pub struct JobAuthorization {
    job_id: Uuid,
    read: StandardRead,
    expires_at: UnixTime,
}

impl JobAuthorization {
    pub fn job_id(&self) -> Uuid {
        self.job_id
    }

    pub fn scope(&self) -> &ObjectScope {
        &self.read.scope
    }

    pub fn expires_at(&self) -> UnixTime {
        self.expires_at
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AuthzError {
    /// Missing, hidden, wrong tenant, wrong region or no longer authorized.
    NotFound,
    /// Visible, but the action is not permitted.
    Forbidden,
    /// The request names a different protection mode than the stored one.
    ModeMismatch,
    /// A version write did not state the head it replaces.
    PreconditionRequired,
    /// The stated head is no longer current.
    StaleHead,
    /// Recent passkey or multi-factor authentication is required.
    StepUp,
    /// Authorization state cannot be read. Fail closed.
    Unavailable,
}

impl AuthzError {
    pub const fn code(self) -> StorageErrorCode {
        match self {
            Self::NotFound => StorageErrorCode::NotFound,
            Self::Forbidden => StorageErrorCode::Forbidden,
            Self::ModeMismatch => StorageErrorCode::ModeMismatch,
            Self::PreconditionRequired => StorageErrorCode::PreconditionRequired,
            Self::StaleHead => StorageErrorCode::StaleHead,
            Self::StepUp => StorageErrorCode::StepUpRequired,
            Self::Unavailable => StorageErrorCode::Unavailable,
        }
    }
}

/// Effective rights on one object.
#[derive(Clone, Copy, Debug)]
pub struct Decision {
    pub permissions: Permissions,
    pub acl_generation: u64,
    pub mode: EncryptionMode,
    pub head_version: u64,
}

/// Rights of a resolved role. No role carries signing; the signer flag adds it and
/// implies no read or edit right.
fn permissions_of(grant: &Grant) -> Permissions {
    let role = match grant.role {
        ShareRole::None => Permissions::NONE,
        ShareRole::Viewer => DocumentRole::Viewer.permissions(),
        ShareRole::Commenter => DocumentRole::Commenter.permissions(),
        ShareRole::Editor => DocumentRole::Editor.permissions(),
        ShareRole::Owner => DocumentRole::Owner.permissions(),
    };
    if grant.signer {
        role.union(Permissions::SIGN)
    } else {
        role
    }
}

/// The regional authorization policy.
#[derive(Clone)]
pub struct Authorizer {
    region: HomeRegion,
    store: Arc<dyn StorageStore>,
    clock: Arc<dyn Clock>,
}

impl Authorizer {
    pub fn new(region: HomeRegion, store: Arc<dyn StorageStore>, clock: Arc<dyn Clock>) -> Self {
        Self {
            region,
            store,
            clock,
        }
    }

    pub fn region(&self) -> HomeRegion {
        self.region
    }

    fn deny(&self, trace: &Trace, reason: StorageReason, error: AuthzError) -> AuthzError {
        let outcome = if error == AuthzError::Unavailable {
            StorageOutcome::Unavailable
        } else {
            StorageOutcome::Denied
        };
        telemetry::authorize(trace, outcome, reason);
        error
    }

    fn store_error(&self, trace: &Trace, error: StoreError) -> AuthzError {
        match error {
            StoreError::Unavailable => {
                self.deny(trace, StorageReason::Store, AuthzError::Unavailable)
            }
            StoreError::NoScope => self.deny(trace, StorageReason::NoScope, AuthzError::NotFound),
            _ => self.deny(trace, StorageReason::Hidden, AuthzError::NotFound),
        }
    }

    /// Workspace of this tenant, homed in this region.
    fn workspace(
        &self,
        holder: &Holder,
        trace: &Trace,
        workspace: WorkspaceId,
    ) -> Result<WorkspaceRow, AuthzError> {
        if holder.region != self.region {
            return Err(self.deny(trace, StorageReason::WrongRegion, AuthzError::NotFound));
        }
        let row = self
            .store
            .workspace(&holder.tx(), workspace)
            .map_err(|error| self.store_error(trace, error))?
            .ok_or_else(|| self.deny(trace, StorageReason::Hidden, AuthzError::NotFound))?;
        // No cross-region access and no remote fallback.
        if row.home_region != self.region {
            return Err(self.deny(trace, StorageReason::WrongRegion, AuthzError::NotFound));
        }
        Ok(row)
    }

    fn active_role(&self, holder: &Holder, trace: &Trace) -> Result<WorkspaceRole, AuthzError> {
        let membership = self
            .store
            .membership(&holder.tx(), holder.actor)
            .map_err(|error| self.store_error(trace, error))?;
        match membership {
            Some(membership) if membership.is_active() => Ok(membership.role),
            // Suspension overrides every grant.
            _ => Err(self.deny(trace, StorageReason::Membership, AuthzError::NotFound)),
        }
    }

    fn resolve(
        &self,
        holder: &Holder,
        workspace_id: WorkspaceId,
        object_id: ObjectId,
    ) -> Result<Decision, AuthzError> {
        let trace = holder.trace(Some(workspace_id), Some(object_id));
        let tx = holder.tx();
        let workspace = self.workspace(holder, &trace, workspace_id)?;
        let role = self.active_role(holder, &trace)?;
        let object = self
            .store
            .object(&tx, workspace_id, object_id)
            .map_err(|error| self.store_error(&trace, error))?
            .ok_or_else(|| self.deny(&trace, StorageReason::Hidden, AuthzError::NotFound))?;
        let groups = self
            .store
            .groups_of(&tx, holder.actor)
            .map_err(|error| self.store_error(&trace, error))?;
        let ancestors = self
            .store
            .ancestors(&tx, workspace_id, object_id)
            .map_err(|error| self.store_error(&trace, error))?;
        // A guest matches grants that name them or one of their groups, never a grant to
        // the whole workspace.
        let principal = Principal {
            actor_id: holder.actor,
            standing: if role == WorkspaceRole::Guest {
                Standing::Guest
            } else {
                Standing::Member
            },
            groups: groups.into_iter().collect(),
        };
        // The item first, then each ancestor up to the top of its tree.
        let mut path = Vec::with_capacity(ancestors.len() + 1);
        let mut entries = Vec::new();
        for (depth, item) in core::iter::once(&object)
            .chain(ancestors.iter())
            .enumerate()
        {
            let depth = u32::try_from(depth)
                .map_err(|_| self.deny(&trace, StorageReason::Hidden, AuthzError::NotFound))?;
            path.push(PathNode {
                item_id: ItemId(item.object_id.0),
                owner_id: item.owner_id,
                boundary: item.boundary,
                trashed: false,
                is_root: item.parent_id.is_none(),
                depth,
                vault: item.mode == EncryptionMode::Vault,
            });
            entries.extend(
                self.store
                    .acl(&tx, workspace_id, item.object_id)
                    .map_err(|error| self.store_error(&trace, error))?,
            );
        }
        let held = match acl::resolve_path(&principal, &path, &entries, false) {
            Ok(grant) => permissions_of(&grant),
            // No role: the callers below report the object as missing.
            Err(Denied::Hidden | Denied::Forbidden) => Permissions::NONE,
            Err(Denied::Unavailable) => {
                return Err(self.deny(&trace, StorageReason::Store, AuthzError::Unavailable));
            }
        };
        Ok(Decision {
            permissions: held.intersect(workspace.ceiling),
            acl_generation: workspace.acl_generation,
            mode: object.mode,
            head_version: object.head_version,
        })
    }

    /// Effective rights of the caller on one object. Hidden objects are `NotFound`.
    pub fn evaluate(
        &self,
        scope: &RequestScope,
        workspace: WorkspaceId,
        object: ObjectId,
    ) -> Result<Decision, AuthzError> {
        let holder = scope.holder();
        let decision = self.resolve(&holder, workspace, object)?;
        let trace = holder.trace(Some(workspace), Some(object));
        if !decision.permissions.contains(Permissions::READ) {
            return Err(self.deny(&trace, StorageReason::Hidden, AuthzError::NotFound));
        }
        Ok(decision)
    }

    /// Resolve and require `need`. No read right means hidden; a visible object without
    /// the needed right is forbidden.
    fn require(
        &self,
        holder: &Holder,
        workspace: WorkspaceId,
        object: ObjectId,
        need: Permissions,
    ) -> Result<Decision, AuthzError> {
        let resolved = self.resolve(holder, workspace, object)?;
        let trace = holder.trace(Some(workspace), Some(object));
        let held = resolved.permissions;
        if !held.contains(Permissions::READ) {
            return Err(self.deny(&trace, StorageReason::Hidden, AuthzError::NotFound));
        }
        if !held.contains(need) {
            return Err(self.deny(&trace, StorageReason::Permission, AuthzError::Forbidden));
        }
        Ok(resolved)
    }

    /// Authorize decrypting one published Standard representation.
    pub fn authorize_read(
        &self,
        scope: &RequestScope,
        workspace: WorkspaceId,
        object: ObjectId,
        version: u64,
        purpose: Purpose,
    ) -> Result<StandardRead, AuthzError> {
        let _span = tracing::info_span!("storage.authorize").entered();
        let holder = scope.holder();
        let trace = holder.trace(Some(workspace), Some(object));
        let need = if purpose == Purpose::Export {
            Permissions::READ.union(Permissions::EXPORT)
        } else {
            Permissions::READ
        };
        let resolved = self.require(&holder, workspace, object, need)?;
        // Vault data has no server-side plaintext path at all.
        if resolved.mode != EncryptionMode::Standard {
            return Err(self.deny(&trace, StorageReason::Mode, AuthzError::ModeMismatch));
        }
        let wanted = ObjectScope {
            tenant_id: holder.tenant,
            workspace_id: workspace,
            object_id: object,
            version,
            purpose,
            schema_ver: STANDARD_SCHEMA_VER,
        };
        let row = self
            .store
            .version(&holder.tx(), &wanted)
            .map_err(|error| self.store_error(&trace, error))?
            .ok_or_else(|| self.deny(&trace, StorageReason::Hidden, AuthzError::NotFound))?;
        let Some(dek_id) = row
            .pointer
            .dek_id
            .filter(|_| row.mode == EncryptionMode::Standard)
        else {
            return Err(self.deny(&trace, StorageReason::Mode, AuthzError::ModeMismatch));
        };
        telemetry::authorize(&trace, StorageOutcome::Authorized, StorageReason::None);
        Ok(StandardRead {
            scope: row.scope,
            acl_generation: resolved.acl_generation,
            dek_id,
            holder,
        })
    }

    /// Authorize fetching opaque Vault ciphertext.
    pub fn authorize_vault_read(
        &self,
        scope: &RequestScope,
        workspace: WorkspaceId,
        object: ObjectId,
        version: u64,
    ) -> Result<VaultRead, AuthzError> {
        let _span = tracing::info_span!("storage.authorize").entered();
        let holder = scope.holder();
        let trace = holder.trace(Some(workspace), Some(object));
        let resolved = self.require(&holder, workspace, object, Permissions::READ)?;
        if resolved.mode != EncryptionMode::Vault {
            return Err(self.deny(&trace, StorageReason::Mode, AuthzError::ModeMismatch));
        }
        telemetry::authorize(&trace, StorageOutcome::Authorized, StorageReason::None);
        Ok(VaultRead {
            scope: ObjectScope {
                tenant_id: holder.tenant,
                workspace_id: workspace,
                object_id: object,
                version,
                purpose: Purpose::Original,
                schema_ver: STANDARD_SCHEMA_VER,
            },
            acl_generation: resolved.acl_generation,
            holder,
        })
    }

    fn active_key(
        &self,
        holder: &Holder,
        trace: &Trace,
        workspace: WorkspaceId,
    ) -> Result<KeyGeneration, AuthzError> {
        self.store
            .active_key(&holder.tx(), workspace)
            .map_err(|error| self.store_error(trace, error))?
            .map(|row| KeyGeneration {
                dek_id: row.dek_id,
                generation: row.generation,
            })
            // No active generation (disabled or never provisioned): deny new work.
            .ok_or_else(|| self.deny(trace, StorageReason::KeyMissing, AuthzError::Unavailable))
    }

    /// Authorize writing the next original version. The stored mode decides the grant
    /// type. Mode and head checks run only after the caller is known to hold edit rights.
    pub fn authorize_write(
        &self,
        scope: &RequestScope,
        workspace: WorkspaceId,
        object: ObjectId,
        declared_mode: EncryptionMode,
        if_match: Option<u64>,
    ) -> Result<WriteGrant, AuthzError> {
        let _span = tracing::info_span!("storage.authorize").entered();
        let holder = scope.holder();
        let trace = holder.trace(Some(workspace), Some(object));
        let resolved = self.require(&holder, workspace, object, Permissions::EDIT)?;
        let decision = resolved;
        if decision.mode != declared_mode {
            return Err(self.deny(&trace, StorageReason::Mode, AuthzError::ModeMismatch));
        }
        let Some(expected_head) = if_match else {
            return Err(self.deny(
                &trace,
                StorageReason::StaleHead,
                AuthzError::PreconditionRequired,
            ));
        };
        if expected_head != decision.head_version {
            return Err(self.deny(&trace, StorageReason::StaleHead, AuthzError::StaleHead));
        }
        let scope = ObjectScope {
            tenant_id: holder.tenant,
            workspace_id: workspace,
            object_id: object,
            version: expected_head + 1,
            purpose: Purpose::Original,
            schema_ver: STANDARD_SCHEMA_VER,
        };
        let grant = match decision.mode {
            EncryptionMode::Standard => WriteGrant::Standard(StandardPublish {
                scope,
                acl_generation: decision.acl_generation,
                key: self.active_key(&holder, &trace, workspace)?,
                expected_head,
                holder,
            }),
            EncryptionMode::Vault => WriteGrant::Vault(VaultPublish {
                scope,
                acl_generation: decision.acl_generation,
                expected_head,
                holder,
            }),
        };
        telemetry::authorize(&trace, StorageOutcome::Authorized, StorageReason::None);
        Ok(grant)
    }

    /// Authorize sealing an upload for the next version into quarantine staging.
    /// Vault objects never enter the quarantine pipeline.
    pub fn authorize_quarantine_write(
        &self,
        scope: &RequestScope,
        workspace: WorkspaceId,
        object: ObjectId,
    ) -> Result<QuarantineWrite, AuthzError> {
        let _span = tracing::info_span!("storage.authorize").entered();
        let holder = scope.holder();
        let trace = holder.trace(Some(workspace), Some(object));
        let resolved = self.require(&holder, workspace, object, Permissions::EDIT)?;
        if resolved.mode != EncryptionMode::Standard {
            return Err(self.deny(&trace, StorageReason::Mode, AuthzError::ModeMismatch));
        }
        let key = self.active_key(&holder, &trace, workspace)?;
        telemetry::authorize(&trace, StorageOutcome::Authorized, StorageReason::None);
        Ok(QuarantineWrite {
            scope: ObjectScope {
                tenant_id: holder.tenant,
                workspace_id: workspace,
                object_id: object,
                version: resolved.head_version + 1,
                purpose: Purpose::Quarantine,
                schema_ver: STANDARD_SCHEMA_VER,
            },
            acl_generation: resolved.acl_generation,
            key,
            holder,
        })
    }

    /// Worker recheck of a stored upload. The uploader must still be an active member
    /// holding edit rights under the current ACL, the object must still be Standard and
    /// the reserved version must still be the next one.
    pub fn redeem_quarantine(
        &self,
        ticket: &QuarantineTicket,
    ) -> Result<QuarantineWrite, AuthzError> {
        let _span = tracing::info_span!("storage.authorize").entered();
        let holder = Holder {
            region: ticket.region,
            tenant: ticket.tenant,
            actor: ticket.actor,
            request_id: ticket.request_id,
            op_id: ticket.op_id,
        };
        let trace = holder.trace(Some(ticket.workspace), Some(ticket.object));
        let resolved = self.require(&holder, ticket.workspace, ticket.object, Permissions::EDIT)?;
        if resolved.mode != EncryptionMode::Standard {
            return Err(self.deny(&trace, StorageReason::Mode, AuthzError::ModeMismatch));
        }
        if resolved.head_version.checked_add(1) != Some(ticket.version) {
            return Err(self.deny(&trace, StorageReason::StaleHead, AuthzError::StaleHead));
        }
        telemetry::authorize(&trace, StorageOutcome::Authorized, StorageReason::None);
        Ok(QuarantineWrite {
            scope: ObjectScope {
                tenant_id: ticket.tenant,
                workspace_id: ticket.workspace,
                object_id: ticket.object,
                version: ticket.version,
                purpose: Purpose::Quarantine,
                schema_ver: STANDARD_SCHEMA_VER,
            },
            acl_generation: resolved.acl_generation,
            key: ticket.key,
            holder,
        })
    }

    /// Authorize publishing a validated upload as the next original version. Every
    /// check of [`Self::redeem_quarantine`] runs again, and the bytes are sealed under
    /// the active key generation.
    pub fn authorize_promotion(
        &self,
        grant: &QuarantineWrite,
    ) -> Result<StandardPublish, AuthzError> {
        let current = self.redeem_quarantine(&grant.ticket())?;
        let holder = current.holder;
        let trace = current.trace();
        let key = self.active_key(&holder, &trace, current.scope.workspace_id)?;
        Ok(StandardPublish {
            scope: ObjectScope {
                purpose: Purpose::Original,
                ..current.scope
            },
            acl_generation: current.acl_generation,
            key,
            expected_head: current.scope.version - 1,
            holder,
        })
    }

    /// Authorize a worker to publish a derivative of the pinned Standard version.
    pub fn authorize_derivative(
        &self,
        job: &JobAuthorization,
        purpose: Purpose,
    ) -> Result<StandardPublish, AuthzError> {
        let _span = tracing::info_span!("storage.authorize").entered();
        let read = self.redeem_job(job)?;
        let holder = read.holder;
        let trace = read.trace();
        if !purpose.is_derivative() {
            return Err(self.deny(&trace, StorageReason::Permission, AuthzError::Forbidden));
        }
        let object = self
            .store
            .object(&holder.tx(), read.scope.workspace_id, read.scope.object_id)
            .map_err(|error| self.store_error(&trace, error))?
            .ok_or_else(|| self.deny(&trace, StorageReason::Hidden, AuthzError::NotFound))?;
        let key = self.active_key(&holder, &trace, read.scope.workspace_id)?;
        telemetry::authorize(&trace, StorageOutcome::Authorized, StorageReason::None);
        Ok(StandardPublish {
            scope: ObjectScope {
                purpose,
                ..read.scope
            },
            acl_generation: read.acl_generation,
            key,
            expected_head: object.head_version,
            holder,
        })
    }

    /// Authorize creating an object. Guests cannot create; a parent requires edit rights.
    pub fn authorize_create(
        &self,
        scope: &RequestScope,
        workspace: WorkspaceId,
        parent: Option<ObjectId>,
    ) -> Result<CreateGrant, AuthzError> {
        let _span = tracing::info_span!("storage.authorize").entered();
        let holder = scope.holder();
        let trace = holder.trace(Some(workspace), parent);
        match parent {
            Some(parent) => {
                self.require(&holder, workspace, parent, Permissions::EDIT)?;
            }
            None => {
                self.workspace(&holder, &trace, workspace)?;
                if self.active_role(&holder, &trace)? == WorkspaceRole::Guest {
                    return Err(self.deny(&trace, StorageReason::Membership, AuthzError::NotFound));
                }
            }
        }
        telemetry::authorize(&trace, StorageOutcome::Authorized, StorageReason::None);
        Ok(CreateGrant { workspace, holder })
    }

    /// Authorize changing the ACL of one object.
    pub fn authorize_acl_change(
        &self,
        scope: &RequestScope,
        workspace: WorkspaceId,
        object: ObjectId,
    ) -> Result<AclGrant, AuthzError> {
        let _span = tracing::info_span!("storage.authorize").entered();
        let holder = scope.holder();
        self.require(&holder, workspace, object, Permissions::MANAGE_ACL)?;
        telemetry::authorize(
            &holder.trace(Some(workspace), Some(object)),
            StorageOutcome::Authorized,
            StorageReason::None,
        );
        Ok(AclGrant {
            workspace,
            object,
            holder,
        })
    }

    /// Authorize key administration: an active organization Owner or Admin with passkey
    /// or multi-factor authentication at most five minutes old.
    pub fn authorize_key_admin(
        &self,
        scope: &RequestScope,
        workspace: WorkspaceId,
    ) -> Result<KeyAdmin, AuthzError> {
        let _span = tracing::info_span!("storage.authorize").entered();
        let holder = scope.holder();
        let trace = holder.trace(Some(workspace), None);
        if holder.region != self.region {
            return Err(self.deny(&trace, StorageReason::WrongRegion, AuthzError::NotFound));
        }
        let role = self.active_role(&holder, &trace)?;
        if !matches!(role, WorkspaceRole::Owner | WorkspaceRole::Admin) {
            return Err(self.deny(&trace, StorageReason::Permission, AuthzError::NotFound));
        }
        // An existing workspace must be homed here. Provisioning creates it here.
        let existing = self
            .store
            .workspace(&holder.tx(), workspace)
            .map_err(|error| self.store_error(&trace, error))?;
        if existing.is_some_and(|row| row.home_region != self.region) {
            return Err(self.deny(&trace, StorageReason::WrongRegion, AuthzError::NotFound));
        }
        let now = self.clock.now();
        if !scope.assurance.satisfies_step_up(scope.auth_time, now) {
            return Err(self.deny(&trace, StorageReason::StepUp, AuthzError::StepUp));
        }
        telemetry::authorize(&trace, StorageOutcome::Authorized, StorageReason::None);
        Ok(KeyAdmin {
            workspace,
            expires_at: now.plus(KEY_ADMIN_TTL_SECS),
            holder,
        })
    }

    /// Whether a key administration capability is still inside its window.
    pub fn key_admin_is_current(&self, admin: &KeyAdmin) -> bool {
        self.clock.now() < admin.expires_at
    }

    /// Recheck a grant at read, publication and stream renewal: the ACL generation must
    /// be unchanged and the holder must still be an active member.
    pub fn recheck(&self, grant: &StandardRead) -> Result<(), AuthzError> {
        self.recheck_generation(
            &grant.holder,
            grant.scope.workspace_id,
            grant.scope.object_id,
            grant.acl_generation,
        )
    }

    fn recheck_generation(
        &self,
        holder: &Holder,
        workspace: WorkspaceId,
        object: ObjectId,
        acl_generation: u64,
    ) -> Result<(), AuthzError> {
        let trace = holder.trace(Some(workspace), Some(object));
        let row = self.workspace(holder, &trace, workspace)?;
        self.active_role(holder, &trace)?;
        if row.acl_generation != acl_generation {
            return Err(self.deny(&trace, StorageReason::StaleGrant, AuthzError::NotFound));
        }
        Ok(())
    }

    /// Issue a scoped worker authorization for the version a read grant pins.
    pub fn issue_job(&self, grant: &StandardRead, job_id: Uuid, ttl_secs: u64) -> JobAuthorization {
        JobAuthorization {
            job_id,
            read: grant.clone(),
            expires_at: self.clock.now().plus(ttl_secs.min(MAX_JOB_TTL_SECS)),
        }
    }

    /// Redeem a worker authorization. Expired grants and grants issued before an ACL
    /// change, a move or a suspension are refused, and the object must still be Standard.
    pub fn redeem_job(&self, job: &JobAuthorization) -> Result<StandardRead, AuthzError> {
        let _span = tracing::info_span!("storage.authorize").entered();
        let trace = job.read.trace();
        if self.clock.now() >= job.expires_at {
            return Err(self.deny(&trace, StorageReason::ExpiredGrant, AuthzError::NotFound));
        }
        self.recheck(&job.read)?;
        let scope = job.read.scope;
        let object = self
            .store
            .object(&job.read.holder.tx(), scope.workspace_id, scope.object_id)
            .map_err(|error| self.store_error(&trace, error))?
            .ok_or_else(|| self.deny(&trace, StorageReason::Hidden, AuthzError::NotFound))?;
        if object.mode != EncryptionMode::Standard {
            return Err(self.deny(&trace, StorageReason::Mode, AuthzError::ModeMismatch));
        }
        telemetry::authorize(&trace, StorageOutcome::Authorized, StorageReason::None);
        Ok(job.read.clone())
    }
}

macro_rules! recheckable {
    ($($name:ident),+) => {$(
        impl $name {
            /// Recheck the ACL generation and membership this capability was issued under.
            pub fn recheck(&self, authorizer: &Authorizer) -> Result<(), AuthzError> {
                authorizer.recheck_generation(
                    &self.holder,
                    self.scope.workspace_id,
                    self.scope.object_id,
                    self.acl_generation,
                )
            }
        }
    )+};
}

recheckable!(StandardPublish, QuarantineWrite, VaultRead, VaultPublish);
