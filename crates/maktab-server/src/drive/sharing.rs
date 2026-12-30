//! Opt-in sharing on the verified Drive connection. A reservation does not
//! consume a document slot. The first committed head consumes it atomically.
use super::{
    blobs::DriveBlobService,
    pg::{PgDriveTx, VerifiedLogin},
    DriveError,
};
use crate::collab::{CheckpointBlobStore, RoomActor, RoomPolicyGuard, RoomScope, RoomWalStore};
use maktab_protocol::{
    drive::{BlobPurpose, DriveScope, ItemId, VersionId},
    shared_document::{Download, RoomPosition, Seal, SharingError as Error, StopSharing},
    ActorId, DocumentId,
};
use postgres::Client;
use uuid::Uuid;

pub trait Editors {
    /// Dispatch synchronously to the room holding the writer lease.
    fn revoke(&mut self, scope: RoomScope, generation: u64, restore: Uuid);
}

impl<W: RoomWalStore, B: CheckpointBlobStore, P: RoomPolicyGuard> Editors for RoomActor<W, B, P> {
    fn revoke(&mut self, scope: RoomScope, generation: u64, restore: Uuid) {
        if self.room().scope == scope {
            self.on_access_change(generation, restore, None);
        }
    }
}

pub struct Sharing<'a> {
    pub client: &'a mut Client,
    pub login: &'a VerifiedLogin,
    pub scope: DriveScope,
    pub actor: ActorId,
    pub tree: &'a super::tree::DriveTreeService,
    pub blobs: &'a DriveBlobService,
    pub editors: &'a mut dyn Editors,
}

fn unavailable<T>(_: T) -> Error {
    Error::Unavailable
}
fn begin<'a>(
    client: &'a mut Client,
    login: &VerifiedLogin,
    scope: DriveScope,
    actor: ActorId,
) -> Result<PgDriveTx<'a>, Error> {
    let mut tx = PgDriveTx::begin_as(client, login, scope, actor).map_err(unavailable)?;
    let row = tx
        .raw()
        .query_one("SELECT enabled FROM sharing_settings", &[])
        .map_err(unavailable)?;
    if !row.get::<_, bool>(0) {
        return Err(Error::Disabled);
    }
    Ok(tx)
}

fn download(
    tx: &mut PgDriveTx<'_>,
    blobs: &DriveBlobService,
    actor: ActorId,
    item: ItemId,
) -> Result<Download, Error> {
    tx.raw()
        .query_one(
            "SELECT acl_epoch FROM workspaces WHERE NOT reconcile_pending FOR UPDATE",
            &[],
        )
        .map_err(unavailable)?;
    let row = tx
        .raw()
        .query_opt(
            "SELECT i.head_id, i.revision
           FROM drive_items i JOIN versions v
             ON (i.tenant_id,i.workspace_id,i.item_id,i.head_id) =
                (v.tenant_id,v.workspace_id,v.item_id,v.version_id)
          WHERE i.item_id=$1 AND i.owner_id=$2 AND i.trashed_at IS NULL
          FOR UPDATE OF i",
            &[&item.0, &actor.0],
        )
        .map_err(unavailable)?
        .ok_or(Error::Denied)?;
    let version = VersionId(row.get(0));
    let publication = tx
        .raw()
        .query_opt("SELECT * FROM sharing_room_point($1,false)", &[&item.0])
        .map_err(unavailable)?;
    let bytes = blobs
        .read_version_blob(
            &mut tx.scoped(),
            actor,
            item,
            version,
            BlobPurpose::Original,
        )
        .map_err(|_: DriveError| Error::Unavailable)?;
    let digest = maktab_crypto::sha256(bytes.expose());
    let room = match publication {
        None => None,
        Some(row) => {
            let published: Option<Vec<u8>> = row.get(2);
            if published.as_deref() != Some(digest.as_slice()) {
                return Err(Error::Unpublished);
            }
            Some(RoomPosition {
                epoch: row.get(0),
                lsn: row.get(1),
            })
        }
    };
    Ok(Download {
        seal: Seal {
            item,
            version,
            revision: row.get(1),
            room,
            digest,
        },
        bytes: bytes.expose().to_vec(),
    })
}

impl StopSharing for Sharing<'_> {
    fn latest(&mut self, item: ItemId) -> Result<Download, Error> {
        let mut tx = begin(self.client, self.login, self.scope, self.actor)?;
        let copy = download(&mut tx, self.blobs, self.actor, item)?;
        tx.commit().map_err(unavailable)?;
        Ok(copy)
    }
    fn stop(&mut self, saved: Seal) -> Result<(), Error> {
        let mut tx = begin(self.client, self.login, self.scope, self.actor)?;
        if download(&mut tx, self.blobs, self.actor, saved.item)?.seal != saved {
            return Err(Error::Changed);
        }
        let id = &saved.item.0;
        revoke_sharing(tx.raw(), saved.item).map_err(unavailable)?;
        use super::tree::{DriveTree, Trash};
        let op_id = maktab_protocol::OperationId(Uuid::from_bytes(
            maktab_crypto::random_array(&maktab_crypto::OsRandom).map_err(unavailable)?,
        ));
        self.tree
            .trash(
                &mut tx.scoped(),
                Trash {
                    actor_id: self.actor,
                    item_id: saved.item,
                    op_id,
                },
            )
            .map_err(unavailable)?;
        let row = tx
            .raw()
            .query_one(
                "SELECT acl_epoch,restore_generation FROM workspaces WHERE workspace_id=$1",
                &[&self.scope.workspace_id.0],
            )
            .map_err(unavailable)?;
        tx.raw()
            .query_opt("SELECT * FROM sharing_room_point($1,true)", &[id])
            .map_err(unavailable)?;
        self.tree
            .record_stop(&mut tx.scoped(), saved.item, row.get(0))
            .map_err(unavailable)?;
        let scope = RoomScope {
            tenant_id: self.scope.tenant_id,
            workspace_id: self.scope.workspace_id,
            region: self.scope.region,
            doc_id: DocumentId(*id),
        };
        // A lost commit reply is ambiguous. Close local subscribers even then.
        // Other hosts must recheck access against the durable writer fence.
        let result = tx.commit().map_err(unavailable);
        self.editors
            .revoke(scope, row.get::<_, i64>(0) as u64, row.get(1));
        result
    }
}

/// Also applied by recovery while the workspace is fenced. Never reissue a
/// token or allow an inherited grant to reappear on a subsequent restore.
pub(crate) fn revoke_sharing(
    tx: &mut postgres::Transaction<'_>,
    item: ItemId,
) -> Result<bool, postgres::Error> {
    let mut changed = false;
    // Accepted invitations became ACL grants. The schema allows revocation
    // only for outstanding invitations, so remove both forms of access.
    for sql in [
        "UPDATE invites SET revoked_at=now()
              WHERE item_id=$1 AND accepted_by IS NULL AND revoked_at IS NULL",
        "UPDATE link_sessions SET revoked_at=now()
              WHERE revoked_at IS NULL AND link_id IN
                    (SELECT link_id FROM share_links WHERE item_id=$1)",
        "UPDATE share_links SET revoked_at=now(), generation=generation+1
              WHERE item_id=$1 AND revoked_at IS NULL",
        "DELETE FROM acl_entries WHERE item_id=$1",
        "UPDATE live_documents SET policy='{}' WHERE doc_id=$1 AND policy<>'{}'",
        "DELETE FROM ownership_transfers WHERE item_id=$1",
        "UPDATE drive_items SET boundary='restricted' WHERE item_id=$1 AND boundary<>'restricted'",
    ] {
        changed |= tx.execute(sql, &[&item.0])? > 0;
    }
    Ok(changed)
}
