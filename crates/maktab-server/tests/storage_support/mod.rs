//! Regional storage harness: in-memory database, blob store and KMS behind the same
//! traits production adapters implement. Nothing here contacts a network, and every key,
//! salt and identifier comes from the operating system random source at runtime.

#![allow(dead_code)]

use maktab_crypto::{random_array, OsRandom, SecretBytes, SecureRandom};
use maktab_protocol::acl::{AclEntry, Permissions, PrincipalType};
use maktab_protocol::auth::{Assurance, AuthEnvironment, UnixTime};
use maktab_protocol::objects::{
    CreateObjectRequest, KeyGeneration, ObjectHead, ObjectScope, Purpose, StorageErrorCode,
    STANDARD_SCHEMA_VER,
};
use maktab_protocol::{
    ActorId, EncryptionMode, HomeRegion, ObjectId, OperationId, RequestId, TenantId, WorkspaceId,
    WorkspaceRole,
};
use maktab_server::auth::{MemberStatus, Membership};
use maktab_server::authz::{KeyAdmin, RequestScope};
use maktab_server::clock::{Clock, ManualClock};
use maktab_server::drive::version_api::{DriveError, DriveService};
use maktab_server::storage::blobs::InMemoryBlobStore;
use maktab_server::storage::kms::{KekRef, LocalKms};
use maktab_server::storage::rotation::KeyRotation;
use maktab_server::storage::store::{InMemoryStorageStore, StorageStore, TxScope, VersionRow};
use maktab_server::storage::StorageRuntime;
use std::sync::Arc;
use uuid::Uuid;

/// Fixed fake-clock start (2030-03-17).
pub const START_TIME: u64 = 1_900_000_000;

pub fn id() -> Uuid {
    Uuid::from_bytes(random_array(&OsRandom).unwrap())
}

pub fn local_kek(region: HomeRegion) -> KekRef {
    let name = format!("kms://{}/local/standard-test", region.as_str());
    KekRef::parse(&name, region, AuthEnvironment::Qa).unwrap()
}

pub fn code<T>(result: Result<T, DriveError>) -> Option<StorageErrorCode> {
    result.err().map(DriveError::code)
}

/// One regional deployment.
pub struct World {
    pub region: HomeRegion,
    pub clock: Arc<ManualClock>,
    pub store: Arc<InMemoryStorageStore>,
    pub blobs: Arc<InMemoryBlobStore>,
    pub kms: Arc<LocalKms>,
    pub kek: KekRef,
    pub drive: DriveService,
    pub rotation: KeyRotation,
}

impl World {
    pub fn new(region: HomeRegion) -> Self {
        Self::with_rng(region, Arc::new(OsRandom))
    }

    /// A deployment whose salts and key identifiers come from `rng`. The KMS always uses
    /// the operating system source.
    pub fn with_rng(region: HomeRegion, rng: Arc<dyn SecureRandom>) -> Self {
        let kms = Arc::new(LocalKms::new(region, Arc::new(OsRandom)));
        let kek = local_kek(region);
        kms.create_key(&kek).unwrap();
        Self::from_parts(
            region,
            Arc::new(ManualClock::new(UnixTime(START_TIME))),
            Arc::new(InMemoryStorageStore::new()),
            Arc::new(InMemoryBlobStore::new(region)),
            kms,
            rng,
        )
    }

    pub fn runtime(
        region: HomeRegion,
        clock: Arc<ManualClock>,
        store: Arc<InMemoryStorageStore>,
        blobs: Arc<InMemoryBlobStore>,
        kms: Arc<LocalKms>,
        rng: Arc<dyn SecureRandom>,
    ) -> StorageRuntime {
        StorageRuntime {
            region,
            environment: AuthEnvironment::Qa,
            store,
            blobs,
            kms,
            kek: local_kek(region),
            clock,
            rng,
            address_root: SecretBytes::new(OsRandom.generate(32).unwrap()),
        }
    }

    pub fn from_parts(
        region: HomeRegion,
        clock: Arc<ManualClock>,
        store: Arc<InMemoryStorageStore>,
        blobs: Arc<InMemoryBlobStore>,
        kms: Arc<LocalKms>,
        rng: Arc<dyn SecureRandom>,
    ) -> Self {
        let rt = Self::runtime(
            region,
            clock.clone(),
            store.clone(),
            blobs.clone(),
            kms.clone(),
            rng,
        );
        let drive = DriveService::new(rt.clone()).ok().unwrap();
        let rotation = KeyRotation::new(rt, drive.authorizer().clone(), drive.broker().clone());
        Self {
            region,
            clock,
            store,
            blobs,
            kms,
            kek: local_kek(region),
            drive,
            rotation,
        }
    }

    pub fn now(&self) -> UnixTime {
        self.clock.now()
    }

    /// Request scope of `actor`, freshly authenticated with a passkey.
    pub fn scope(&self, tenant: TenantId, actor: ActorId) -> RequestScope {
        RequestScope {
            region: self.region,
            tenant,
            actor,
            assurance: Assurance::Passkey,
            auth_time: self.now(),
            request_id: RequestId(id()),
            op_id: OperationId(id()),
        }
    }

    /// The same identity after authenticating again now.
    pub fn fresh(&self, scope: &RequestScope) -> RequestScope {
        self.scope(scope.tenant, scope.actor)
    }

    pub fn set_member(
        &self,
        tenant: TenantId,
        actor: ActorId,
        role: WorkspaceRole,
        status: MemberStatus,
    ) {
        self.store.put_membership(Membership {
            tenant,
            actor,
            role,
            status,
        });
    }

    /// Add an active member and return their scope.
    pub fn member(&self, tenant: TenantId, role: WorkspaceRole) -> RequestScope {
        let actor = ActorId(id());
        self.set_member(tenant, actor, role, MemberStatus::Active);
        self.scope(tenant, actor)
    }

    pub fn admin(&self, scope: &RequestScope, workspace: WorkspaceId) -> KeyAdmin {
        self.drive
            .authorizer()
            .authorize_key_admin(&self.fresh(scope), workspace)
            .unwrap()
    }

    /// New tenant with an Owner and one provisioned workspace.
    pub fn provision(&self) -> (RequestScope, WorkspaceId, KeyGeneration) {
        self.provision_ids(TenantId(id()), WorkspaceId(id()))
    }

    pub fn provision_ids(
        &self,
        tenant: TenantId,
        workspace: WorkspaceId,
    ) -> (RequestScope, WorkspaceId, KeyGeneration) {
        let owner = self.member(tenant, WorkspaceRole::Owner);
        let admin = self.admin(&owner, workspace);
        let key = self.rotation.provision_workspace(&admin).unwrap();
        (owner, workspace, key)
    }

    pub fn create_with_id(
        &self,
        scope: &RequestScope,
        workspace: WorkspaceId,
        object: ObjectId,
        mode: EncryptionMode,
        parent: Option<ObjectId>,
    ) -> Result<ObjectHead, DriveError> {
        let request = CreateObjectRequest {
            object_id: object,
            mode,
            parent_id: parent,
        };
        self.drive
            .create_object(scope, workspace, &id().to_string(), &request)
    }

    pub fn create(
        &self,
        scope: &RequestScope,
        workspace: WorkspaceId,
        mode: EncryptionMode,
        parent: Option<ObjectId>,
    ) -> ObjectId {
        let object = ObjectId(id());
        self.create_with_id(scope, workspace, object, mode, parent)
            .unwrap();
        object
    }

    /// Write the next Standard version on top of `head`.
    pub fn write(
        &self,
        scope: &RequestScope,
        workspace: WorkspaceId,
        object: ObjectId,
        head: u64,
        body: &[u8],
    ) -> Result<ObjectHead, DriveError> {
        self.drive.write_version(
            scope,
            workspace,
            object,
            EncryptionMode::Standard,
            Some(head),
            body,
        )
    }

    pub fn read(
        &self,
        scope: &RequestScope,
        workspace: WorkspaceId,
        object: ObjectId,
        version: u64,
    ) -> Result<Vec<u8>, DriveError> {
        self.read_purpose(scope, workspace, object, version, Purpose::Original)
    }

    pub fn read_purpose(
        &self,
        scope: &RequestScope,
        workspace: WorkspaceId,
        object: ObjectId,
        version: u64,
        purpose: Purpose,
    ) -> Result<Vec<u8>, DriveError> {
        self.drive
            .read_version(scope, workspace, object, version, purpose, None)
            .map(|plaintext| plaintext.to_vec())
    }

    /// Grant `allow` on `object` to one actor.
    pub fn grant(
        &self,
        owner: &RequestScope,
        workspace: WorkspaceId,
        object: ObjectId,
        actor: ActorId,
        allow: Permissions,
    ) {
        self.drive
            .share(owner, workspace, object, AclEntry::actor(actor.0, allow))
            .unwrap();
    }

    pub fn tx(scope: &RequestScope) -> TxScope {
        TxScope::bound(scope.tenant, scope.actor)
    }

    pub fn object_scope(
        scope: &RequestScope,
        workspace: WorkspaceId,
        object: ObjectId,
        version: u64,
        purpose: Purpose,
    ) -> ObjectScope {
        ObjectScope {
            tenant_id: scope.tenant,
            workspace_id: workspace,
            object_id: object,
            version,
            purpose,
            schema_ver: STANDARD_SCHEMA_VER,
        }
    }

    /// The stored pointer row of one version.
    pub fn version_row(
        &self,
        scope: &RequestScope,
        workspace: WorkspaceId,
        object: ObjectId,
        version: u64,
    ) -> VersionRow {
        let wanted = Self::object_scope(scope, workspace, object, version, Purpose::Original);
        self.store
            .version(&Self::tx(scope), &wanted)
            .unwrap()
            .unwrap()
    }

    /// Let every cached plaintext key expire.
    pub fn expire_key_cache(&self) {
        self.clock.advance(61);
    }
}

pub fn link_entry(
    link: Uuid,
    generation: u64,
    allow: Permissions,
    watermark_only: bool,
) -> AclEntry {
    AclEntry {
        principal_type: PrincipalType::Link,
        principal_id: link,
        allow,
        deny: Permissions::NONE,
        expires_at: None,
        link_generation: Some(generation),
        watermark_only,
    }
}

pub fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}
