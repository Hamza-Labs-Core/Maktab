//! S04-04 on the Drive blob path against PostgreSQL.
//!
//! The blob service holds no key. It asks the key broker for the generation each blob row
//! names, so blobs sealed before a key rotation stay readable, a disabled generation
//! stops at once, and every `(dek_id, salt)` is reserved before anything is sealed. Who
//! may read is decided by the one sharing model (`0602_acl.sql`, `drive::acl`).
//!
//! Runs only when `DATABASE_URL` names a throwaway PostgreSQL (CI provides one). All rows
//! are synthetic, key references are names only and the key-encryption keys are random
//! values that live in this process.

#![cfg(not(target_arch = "wasm32"))]

#[path = "support/drive_keys.rs"]
mod drive_keys;
#[path = "support/share_db.rs"]
mod share_db;

use drive_keys::{install_generation, TestWorkspaceKeys};
use maktab_crypto::blob::WorkspaceBlobKeys;
use maktab_crypto::{OsRandom, SecretBytes};
use maktab_protocol::drive::{BlobPurpose, DekId, DriveErrorCode, ItemId, VersionId, VersionKind};
use maktab_protocol::objects::KeyStatus;
use maktab_protocol::sharing::ShareRole;
use maktab_protocol::{ActorId, OperationId};
use maktab_server::drive::acl::AclSubject;
use maktab_server::drive::blobs::{ByteStream, DriveBlobService, UploadLease, VersionParts};
use maktab_server::drive::quota::{DriveQuotaService, ReserveUpload};
use maktab_server::drive::{DriveError, InMemoryObjectStorage, InMemoryRetentionHolds};
use maktab_server::storage::pg::PgStorageTx;
use postgres::Client;
use share_db::World;
use std::sync::Arc;
use uuid::Uuid;

const RESERVED: u64 = 4096;

struct Rig {
    world: World,
    keys: Arc<TestWorkspaceKeys>,
    blobs: DriveBlobService,
    quota: DriveQuotaService,
    raw: Client,
}

impl Rig {
    fn new(suffix: &str) -> Option<Self> {
        let world = World::new(suffix)?;
        let sc = world.sc;
        let root_secret = SecretBytes::random(&OsRandom, 32).expect("regional root");
        let blob_keys = WorkspaceBlobKeys::derive_from_regional_root(
            sc.region,
            sc.tenant_id,
            sc.workspace_id,
            &root_secret,
        )
        .expect("workspace blob keys");
        let keys = Arc::new(TestWorkspaceKeys::new(
            sc.region,
            world.db.connect_app(),
            world.db.connect_admin_role(),
            world.clock.clone(),
        ));
        let blobs = DriveBlobService::new(
            world.authority.clone(),
            Arc::new(InMemoryRetentionHolds::new()),
            keys.clone(),
            Arc::new(InMemoryObjectStorage::new()),
            world.clock.clone(),
            Arc::new(OsRandom),
            blob_keys.clone(),
            1 << 20,
        )
        .with_chunk_size(64);
        let quota = DriveQuotaService::new(
            world.authority.clone(),
            world.clock.clone(),
            blob_keys,
            1 << 20,
        );
        let raw = world.db.connect_superuser();
        Some(Self {
            world,
            keys,
            blobs,
            quota,
            raw,
        })
    }

    fn owner(&self) -> ActorId {
        self.world.owner.actor_id
    }

    /// Reserve an upload on `item` and return its lease.
    fn lease(&self, item: ItemId) -> UploadLease {
        let op_id = OperationId(self.world.fresh());
        let reserved = self
            .world
            .app(|tx| {
                self.quota.reserve_upload(
                    tx,
                    ReserveUpload {
                        actor_id: self.owner(),
                        op_id,
                        item_id: item,
                        max_bytes: RESERVED,
                        lease_ttl_secs: Some(600),
                    },
                )
            })
            .expect("reserve upload");
        UploadLease {
            op_id,
            actor_id: self.owner(),
            item_id: item,
            reserved_bytes: RESERVED,
            expires_at: reserved.expires_at,
            vault: false,
        }
    }

    /// Upload one complete version and return its ID.
    fn upload(
        &self,
        item: ItemId,
        head: Option<VersionId>,
        kind: VersionKind,
        body: &[u8],
    ) -> VersionId {
        let lease = self.lease(item);
        let stage = |purpose: BlobPurpose, tag: &[u8]| {
            self.blobs
                .stage_sync(
                    &lease,
                    purpose,
                    ByteStream::from_bytes([body, tag].concat()),
                )
                .expect("stage blob")
        };
        let version_id = VersionId(self.world.fresh());
        let parts = VersionParts {
            op_id: lease.op_id,
            actor_id: self.owner(),
            item_id: item,
            version_id,
            expected_head: head,
            kind,
            restored_from: None,
            frontier: vec![1],
            original: stage(BlobPurpose::Original, b""),
            snapshot: stage(BlobPurpose::Snapshot, b" snapshot"),
            manifest: stage(BlobPurpose::Manifest, b" manifest"),
            projection: stage(BlobPurpose::Projection, b" projection"),
        };
        self.world
            .app(|tx| self.blobs.finalize_version(tx, parts))
            .expect("finalize version");
        version_id
    }

    fn read(&self, who: ActorId, item: ItemId, version: VersionId) -> Result<Vec<u8>, DriveError> {
        self.world
            .app(|tx| {
                self.blobs
                    .read_version_blob(tx, who, item, version, BlobPurpose::Original)
            })
            .map(|plain| plain.expose().to_vec())
    }

    fn count(&mut self, sql: &str) -> i64 {
        let sc = self.world.sc;
        self.raw
            .query_one(sql, &[&sc.tenant_id.0, &sc.workspace_id.0])
            .expect("count")
            .get(0)
    }

    /// Key generation the original blob of `version` is sealed under.
    fn generation_of(&mut self, item: ItemId, version: VersionId) -> Uuid {
        let sc = self.world.sc;
        self.raw
            .query_one(
                "SELECT b.dek_id FROM versions v \
                   JOIN blobs b ON b.tenant_id = v.tenant_id AND b.workspace_id = v.workspace_id \
                                AND b.blob_id = v.original \
                  WHERE v.tenant_id = $1 AND v.workspace_id = $2 AND v.item_id = $3 \
                    AND v.version_id = $4",
                &[&sc.tenant_id.0, &sc.workspace_id.0, &item.0, &version.0],
            )
            .expect("blob generation")
            .get(0)
    }
}

const RESERVATIONS: &str =
    "SELECT count(*) FROM write_reservations WHERE tenant_id = $1 AND workspace_id = $2";
const BLOBS: &str = "SELECT count(*) FROM blobs WHERE tenant_id = $1 AND workspace_id = $2";
const UNRESERVED_BLOBS: &str = "SELECT count(*) FROM blobs b \
      WHERE b.tenant_id = $1 AND b.workspace_id = $2 AND NOT EXISTS ( \
            SELECT 1 FROM write_reservations r \
             WHERE r.dek_id = b.dek_id AND r.salt = b.salt AND r.object_id = b.object_id)";

#[test]
fn blobs_stay_readable_across_a_key_rotation_and_salts_are_reserved_before_sealing() {
    let Some(mut rig) = Rig::new("s0404_rotation") else {
        return;
    };
    let sc = rig.world.sc;
    let owner = rig.owner();
    let file = rig.world.file(rig.world.root, "report");
    let first = b"the first body, sealed under generation one";
    let second = b"the second body, sealed under generation two";

    // 1. The first write installs nothing by itself: the workspace key generation is a
    //    row of `workspace_keys`, and the blob names it.
    let v1 = rig.upload(file, None, VersionKind::Import, first);
    let gen1 = rig.generation_of(file, v1);
    assert_eq!(rig.count(BLOBS), 4);
    assert_eq!(rig.count(RESERVATIONS), 4);
    assert_eq!(rig.count(UNRESERVED_BLOBS), 0);

    // 2. The salt and dimensions are reserved, durably, before the envelope is sealed:
    //    a staged blob that is never committed has already used up its `(dek_id, salt)`.
    let draft = rig.world.file(rig.world.root, "draft");
    let abandoned = rig.lease(draft);
    let staged = rig
        .blobs
        .stage_sync(
            &abandoned,
            BlobPurpose::Original,
            ByteStream::from_bytes(b"never committed".to_vec()),
        )
        .expect("stage");
    assert_eq!(rig.count(RESERVATIONS), 5);
    assert_eq!(rig.count(BLOBS), 4);
    let salt = staged.salt.expect("standard salt");
    let reserved: i64 = rig
        .raw
        .query_one(
            "SELECT count(*) FROM write_reservations \
              WHERE dek_id = $1 AND salt = $2 AND object_id = $3 AND item_id = $4",
            &[&gen1, &salt.as_slice(), &staged.object_id.0, &draft.0],
        )
        .expect("reservation")
        .get(0);
    assert_eq!(reserved, 1);

    // 3. Rotate. New writes use generation two; the blob service was not rebuilt and was
    //    never handed a key.
    let gen2 = rig
        .keys
        .with_admin(|client, verified| install_generation(client, verified, rig.keys.kms(), sc, 2));
    let v2 = rig.upload(file, Some(v1), VersionKind::Auto, second);
    assert_eq!(rig.generation_of(file, v1), gen1);
    assert_eq!(rig.generation_of(file, v2), gen2.0);
    assert_ne!(gen1, gen2.0);

    // 4. Both versions open: each blob is read under the generation its row names.
    assert_eq!(rig.read(owner, file, v1).expect("read v1"), first);
    assert_eq!(rig.read(owner, file, v2).expect("read v2"), second);

    // 5. Plaintext keys are cached for at most 60 seconds, per workspace and generation.
    let calls = rig.keys.kms().unwrap_calls();
    rig.read(owner, file, v1).expect("cached read");
    assert_eq!(
        rig.keys.kms().unwrap_calls(),
        calls,
        "served from the cache"
    );
    assert!(rig.keys.inner().broker().cached_keys() >= 1);
    rig.world.clock.advance(61);
    assert_eq!(rig.keys.inner().broker().cached_keys(), 0, "cache expired");
    rig.read(owner, file, v1).expect("read after expiry");
    assert_eq!(rig.keys.kms().unwrap_calls(), calls + 1);

    // 6. Who may read is the sharing model's decision, made on the primary.
    let viewer = rig.world.add_member(0xB0B);
    let stranger = rig.world.add_member(0xCA7);
    rig.world.grant(
        file,
        AclSubject::User(viewer.actor_id),
        ShareRole::Viewer,
        false,
    );
    assert_eq!(rig.read(viewer.actor_id, file, v1).expect("viewer"), first);
    assert_eq!(
        rig.read(stranger.actor_id, file, v1).unwrap_err().code,
        DriveErrorCode::NotFound
    );

    // 7. A KMS outage is a retryable failure, never a fallback. Cached keys run out.
    rig.world.clock.advance(61);
    rig.keys.kms().set_unavailable(true);
    assert_eq!(
        rig.read(owner, file, v2).unwrap_err().code,
        DriveErrorCode::Unavailable
    );
    rig.keys.kms().set_unavailable(false);
    assert_eq!(rig.read(owner, file, v2).expect("kms back"), second);

    // 8. Disabling the old generation stops its blobs at once, even with its plaintext
    //    key still inside the cache window. The current generation is unaffected.
    assert_eq!(rig.read(owner, file, v1).expect("warm the cache"), first);
    rig.keys.with_admin(|client, verified| {
        let mut tx = PgStorageTx::begin(client, verified, sc, None).expect("admin tx");
        assert!(tx
            .set_key_status(DekId(gen1), KeyStatus::Retiring, KeyStatus::Disabled)
            .expect("disable generation one"));
        tx.commit().expect("commit");
    });
    assert_eq!(
        rig.read(owner, file, v1).unwrap_err().code,
        DriveErrorCode::Conflict
    );
    assert_eq!(rig.read(owner, file, v2).expect("generation two"), second);

    // 9. With no active generation there is no new work.
    rig.keys.with_admin(|client, verified| {
        let mut tx = PgStorageTx::begin(client, verified, sc, None).expect("admin tx");
        assert!(tx
            .set_key_status(gen2, KeyStatus::Active, KeyStatus::Disabled)
            .expect("disable generation two"));
        tx.commit().expect("commit");
    });
    let lease = rig.lease(file);
    let err = rig
        .blobs
        .stage_sync(
            &lease,
            BlobPurpose::Original,
            ByteStream::from_bytes(b"refused".to_vec()),
        )
        .unwrap_err();
    assert_eq!(err.code, DriveErrorCode::Unavailable);
    assert_eq!(rig.count(UNRESERVED_BLOBS), 0);
}
