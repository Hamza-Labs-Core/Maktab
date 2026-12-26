//! Regional history. Only authenticated workspace principals enter this service.
use super::{
    acl::{AclAuthority, AclTxBackend, ReceiptRow},
    pg::{map_pg_err, PgDriveTx},
    DriveError, DriveItemRow, DriveTxBackend, NewVersionRow, VersionRow,
};
use maktab_collab::diff::{compare, Projection, ALGORITHM};
use maktab_crypto::{blob::WorkspaceBlobKeys, SecureRandom};
use maktab_protocol::{
    drive::{
        AclEpoch, DriveErrorCode as Code, DriveScope, EventId, ItemId, Revision, VersionId,
        VersionKind,
    },
    history::*,
    sharing::ShareRole,
    ActorId, OperationId,
};
use serde::Serialize;
use serde_json::json;
use uuid::Uuid;
type Result<T> = std::result::Result<T, DriveError>;
fn unavailable<T>(_: T) -> DriveError {
    Code::Unavailable.into()
}
fn encode<T: Serialize>(value: &T) -> Result<Vec<u8>> {
    serde_json::to_vec(value).map_err(unavailable)
}
mod routes;
mod worker;
pub use routes::handle_history;

/// Trusted regional adapter. No permissive fallback for missing policy or room support.
pub trait HistoryAdapter {
    /// Explicit organization exception for a viewer or commenter.
    fn viewer_history(
        &self,
        _tx: &mut PgDriveTx<'_>,
        _actor: ActorId,
        _item: &DriveItemRow,
    ) -> Result<bool> {
        Ok(false)
    }
    /// Reject signed, locked or protected restores and return the current
    /// redaction-policy revision under the workspace lock.
    fn policy(
        &self,
        tx: &mut PgDriveTx<'_>,
        actor: ActorId,
        item: &DriveItemRow,
        restore: bool,
    ) -> Result<i64>;
    fn readable(&self, tx: &mut PgDriveTx<'_>, actor: ActorId, version: &VersionRow) -> Result<()>;
    /// Return a bounded, masked immutable preview (opaque ciphertext for Vault).
    fn preview(&self, scope: DriveScope, actor: ActorId, version: &VersionRow) -> Result<Vec<u8>>;
    /// Drain and fence the room through transaction end. Verify cold reconstruction,
    /// preserve any dirty cut, and stage restore as fresh operations in the same epoch.
    /// For Vault require verified client-assisted recovery. No external effects before commit.
    fn stage(
        &self,
        tx: &mut PgDriveTx<'_>,
        actor: ActorId,
        item: &DriveItemRow,
        source: Option<&VersionRow>,
        expected: &[u8],
    ) -> Result<Staged>;
    /// Reconstruct in a bounded worker using the pinned schema and permission mask.
    fn projection(
        &self,
        scope: DriveScope,
        actor: ActorId,
        version: &VersionRow,
        policy: i64,
    ) -> Result<Projection>;
}
pub struct Staged {
    pub dirty: Option<VersionRow>,
    pub published: VersionRow,
}
pub struct History<'a> {
    pub acl: &'a AclAuthority,
    pub keys: &'a WorkspaceBlobKeys,
    pub rng: &'a dyn SecureRandom,
    pub adapter: &'a dyn HistoryAdapter,
}
struct Access {
    s: DriveScope,
    actor: ActorId,
    item: DriveItemRow,
    epoch: AclEpoch,
    generation: Uuid,
    policy: i64,
}
#[derive(Serialize)]
enum Action {
    List(Option<i64>, i64),
    Preview(VersionId),
    Name(Checkpoint),
    Restore(VersionId, Restore, Revision),
    Compare(Pair),
    Page(Uuid, Mode, Option<String>),
    Cancel(Uuid),
}
impl History<'_> {
    fn id(&self) -> Result<Uuid> {
        Ok(Uuid::from_bytes(
            maktab_crypto::random_array(self.rng).map_err(unavailable)?,
        ))
    }
    fn access(
        &self,
        tx: &mut PgDriveTx<'_>,
        actor: ActorId,
        i: ItemId,
        write: bool,
        restore: bool,
    ) -> Result<Access> {
        let s = tx.scoped().scope();
        if (s.tenant_id, s.workspace_id, s.region)
            != (
                self.keys.tenant_id(),
                self.keys.workspace_id(),
                self.keys.region(),
            )
        {
            return Err(Code::WrongRegion.into());
        }
        let ws = tx.lock_workspace(s)?;
        let item = tx.lock_items_sorted(s, &[i])?.pop().ok_or(Code::NotFound)?;
        let effective = self.acl.resolve_in(tx, s, actor, i, false)?;
        if effective.role < ShareRole::Viewer || item.kind.is_folder() || item.trashed_at.is_some()
        {
            return Err(Code::NotFound.into());
        }
        if effective.role < ShareRole::Editor
            && (write || !self.adapter.viewer_history(tx, actor, &item)?)
        {
            return Err(Code::Forbidden.into());
        }
        let policy = self.adapter.policy(tx, actor, &item, restore)?;
        Ok(Access {
            s,
            actor,
            item,
            epoch: ws.acl_epoch,
            generation: ws.restore_generation,
            policy,
        })
    }
    fn read(&self, tx: &mut PgDriveTx<'_>, a: &Access, id: VersionId) -> Result<VersionRow> {
        let v = tx
            .get_version(a.s, a.item.item_id, id)?
            .ok_or(Code::NotFound)?;
        self.adapter.readable(tx, a.actor, &v)?;
        Ok(v)
    }
    fn list(
        &self,
        tx: &mut PgDriveTx<'_>,
        a: &Access,
        before: Option<i64>,
        limit: i64,
    ) -> Result<Vec<u8>> {
        let s = a.s;
        let rows = tx
            .raw()
            .query(
                LIST_VERSIONS,
                &[
                    &s.tenant_id.0,
                    &s.workspace_id.0,
                    &a.item.item_id.0,
                    &before,
                    &limit,
                ],
            )
            .map_err(map_pg_err)?;
        let mut page = Vec::new();
        for row in rows {
            let id = row.get(0);
            let v = self.read(tx, a, VersionId(id))?;
            let label = if let Some(cipher) = row.get::<_, Option<&[u8]>>(2) {
                Some(
                    String::from_utf8(
                        self.keys
                            .open_outbox_payload("history.label", EventId(id), cipher)
                            .map_err(unavailable)?
                            .expose()
                            .to_vec(),
                    )
                    .map_err(unavailable)?,
                )
            } else {
                None
            };
            page.push(json!({"version_id":id,"seq":v.seq,"actor":v.author_id,"reason":v.kind.as_str(),"parent":v.parent_version,"restored_from":v.restored_from,"created_at":row.get::<_,i64>(1),"label":label}));
        }
        encode(&page)
    }
    fn enqueue(&self, tx: &mut PgDriveTx<'_>, a: &Access, topic: &str, id: Uuid) -> Result<()> {
        let event = self.id()?;
        let mac = self
            .keys
            .compute_request_mac(topic, &[a.item.item_id.0.as_bytes(), id.as_bytes()]);
        let payload = encode(&(a.actor, a.item.item_id, id))?;
        let cipher = self
            .keys
            .seal_outbox_payload(self.rng, topic, EventId(event), &payload)
            .map_err(unavailable)?;
        tx.raw()
            .execute(
                INSERT_OUTBOX,
                &[
                    &a.s.tenant_id.0,
                    &a.s.workspace_id.0,
                    &event,
                    &topic,
                    &mac.as_bytes().as_slice(),
                    &cipher,
                ],
            )
            .map_err(map_pg_err)?;
        Ok(())
    }
    fn append(
        &self,
        tx: &mut PgDriveTx<'_>,
        a: &Access,
        op: OperationId,
        action: &Action,
        source: Option<&VersionRow>,
    ) -> Result<Vec<u8>> {
        let (expected, label) = match action {
            Action::Name(c) => (&c.expected_frontier, Some(&c.label)),
            Action::Restore(_, r, rev) => {
                if *rev != a.item.revision || r.expected_epoch != a.item.doc_epoch {
                    return Err(Code::RevisionConflict.into());
                }
                (&r.expected_frontier, None)
            }
            _ => return Err(Code::InvalidInput.into()),
        };
        if a.item.head_id.is_none() {
            return Err(Code::Conflict.into());
        }
        let staged = self.adapter.stage(tx, a.actor, &a.item, source, expected)?;
        let mut parent = a.item.head_id;
        if source.is_some() && staged.dirty.is_none() {
            let current = self.read(tx, a, parent.ok_or(Code::Conflict)?)?;
            if current.frontier != *expected {
                return Err(Code::RevisionConflict.into());
            }
        }
        if let Some(dirty) = staged.dirty {
            if source.is_none() || dirty.frontier != *expected || dirty.item_id != a.item.item_id {
                return Err(Code::Conflict.into());
            }
            let row = position(
                a,
                &dirty,
                VersionId(self.id()?),
                OperationId(self.id()?),
                parent,
                None,
                VersionKind::Auto,
            );
            tx.insert_version_and_advance_head(a.s, &row)?;
            parent = Some(row.version_id);
        }
        let v = staged.published;
        if v.item_id != a.item.item_id
            || source.is_none() && v.frontier != *expected
            || source.is_some() && v.frontier == *expected
        {
            return Err(Code::Conflict.into());
        }
        let id = VersionId(self.id()?);
        let restored = source.map(|x| x.version_id);
        let row = position(
            a,
            &v,
            id,
            op,
            parent,
            restored,
            if restored.is_some() {
                VersionKind::Restore
            } else {
                VersionKind::Named
            },
        );
        let (_, revision) = tx.insert_version_and_advance_head(a.s, &row)?;
        if let Some(label) = label {
            let cipher = self
                .keys
                .seal_outbox_payload(self.rng, "history.label", EventId(id.0), label.as_bytes())
                .map_err(unavailable)?;
            tx.raw()
                .execute(
                    INSERT_VERSION_LABELS,
                    &[
                        &a.s.tenant_id.0,
                        &a.s.workspace_id.0,
                        &a.item.item_id.0,
                        &id.0,
                        &cipher,
                    ],
                )
                .map_err(map_pg_err)?;
        }
        self.enqueue(tx, a, "history.published", id.0)?;
        encode(&Head {
            head: id,
            parent,
            restored_from: restored,
            doc_epoch: a.item.doc_epoch,
            revision,
        })
    }
    fn execute(
        &self,
        mut tx: PgDriveTx<'_>,
        actor: ActorId,
        i: ItemId,
        op: Option<OperationId>,
        action: Action,
    ) -> Result<Vec<u8>> {
        let a = self.access(
            &mut tx,
            actor,
            i,
            matches!(action, Action::Name(_) | Action::Restore(..)),
            matches!(action, Action::Restore(..)),
        )?;
        if a.item.vault
            && matches!(
                action,
                Action::Compare(_) | Action::Page(..) | Action::Name(_)
            )
        {
            return Err(Code::Forbidden.into());
        }
        let bytes = match action {
            Action::List(before, limit) => self.list(&mut tx, &a, before, limit)?,
            Action::Preview(id) => {
                let v = self.read(&mut tx, &a, id)?;
                encode(
                    &json!({"version_id":id,"frontier":v.frontier,"preview":self.adapter.preview(a.s,actor,&v)?}),
                )?
            }
            Action::Page(id, _, cursor) => self.page(&mut tx, &a, id, cursor)?,
            _ => self.mutate(&mut tx, &a, op.ok_or(Code::InvalidInput)?, action)?,
        };
        tx.commit()?;
        Ok(bytes)
    }
    fn mutate(
        &self,
        tx: &mut PgDriveTx<'_>,
        a: &Access,
        op: OperationId,
        action: Action,
    ) -> Result<Vec<u8>> {
        let i = a.item.item_id;
        let s = a.s;
        let source = match action {
            Action::Restore(id, ..) => Some(self.read(tx, a, id)?),
            Action::Compare(pair) => {
                self.read(tx, a, pair.base)?;
                self.read(tx, a, pair.target)?;
                None
            }
            _ => None,
        };
        let mac = self.keys.compute_request_mac(
            "history",
            &[a.actor.0.as_bytes(), i.0.as_bytes(), &encode(&action)?],
        );
        if let Some(r) = tx.receipt_get(s, op)? {
            if r.actor_id != a.actor
                || r.target != i.0
                || r.operation != "history"
                || r.request_mac != mac
            {
                return Err(Code::IdempotencyConflict.into());
            }
            if matches!(action, Action::Restore(..) | Action::Name(_)) {
                let head: Head = serde_json::from_slice(&r.result).map_err(unavailable)?;
                self.read(tx, a, head.head)?;
            }
            return Ok(r.result);
        }
        let (code, result) = match action {
            Action::Name(_) | Action::Restore(..) => (
                if source.is_some() {
                    "version_restore"
                } else {
                    "snapshot_seal"
                },
                self.append(tx, a, op, &action, source.as_ref())?,
            ),
            Action::Compare(pair) => {
                let id = self.id()?;
                tx.raw()
                    .execute(
                        INSERT_COMPARISONS,
                        &[
                            &s.tenant_id.0,
                            &s.workspace_id.0,
                            &i.0,
                            &id,
                            &a.actor.0,
                            &pair.base.0,
                            &pair.target.0,
                            &a.epoch.0,
                            &a.item.doc_epoch.0,
                            &a.generation,
                            &a.policy,
                            &ALGORITHM,
                        ],
                    )
                    .map_err(map_pg_err)?;
                self.enqueue(tx, a, "history.compare", id)?;
                ("diff_queued", encode(&json!({"comparison":id}))?)
            }
            Action::Cancel(id) => {
                if tx
                    .raw()
                    .execute(
                        DELETE_COMPARISONS,
                        &[&s.tenant_id.0, &s.workspace_id.0, &i.0, &id, &a.actor.0],
                    )
                    .map_err(map_pg_err)?
                    != 1
                {
                    return Err(Code::NotFound.into());
                }
                ("diff_cancelled", vec![])
            }
            _ => return Err(Code::InvalidInput.into()),
        };
        tx.audit_chain_append(s, code, Some(a.actor), Some(i), self.acl.now())?;
        tx.receipt_insert(
            s,
            &ReceiptRow {
                op_id: op,
                actor_id: a.actor,
                operation: "history".into(),
                target: i.0,
                request_mac: mac,
                result: result.clone(),
            },
            self.acl.now(),
        )?;
        Ok(result)
    }
}
fn position(
    a: &Access,
    v: &VersionRow,
    version_id: VersionId,
    op_id: OperationId,
    parent_version: Option<VersionId>,
    restored_from: Option<VersionId>,
    kind: VersionKind,
) -> NewVersionRow {
    NewVersionRow {
        item_id: a.item.item_id,
        version_id,
        parent_version,
        restored_from,
        author_id: a.actor,
        op_id,
        frontier: v.frontier.clone(),
        kind,
        original: v.original,
        snapshot: v.snapshot,
        manifest: v.manifest,
        projection: v.projection,
    }
}

const LIST_VERSIONS: &str =
    "SELECT v.version_id, floor(extract(epoch FROM v.created_at))::bigint,l.label_cipher
 FROM versions v LEFT JOIN version_labels l USING(tenant_id,workspace_id,item_id,version_id)
    WHERE v.tenant_id=$1
    AND v.workspace_id=$2
    AND v.item_id=$3
    AND ($4::bigint IS NULL OR v.seq<$4)
    ORDER BY v.seq DESC LIMIT $5";
const INSERT_OUTBOX: &str =
    "INSERT INTO outbox(tenant_id,workspace_id,event_id,topic,dedupe,payload_cipher,due_at)
    VALUES($1,$2,$3,$4,$5,$6,clock_timestamp())";
const INSERT_VERSION_LABELS: &str =
    "INSERT INTO version_labels(tenant_id,workspace_id,item_id,version_id,label_cipher)
    VALUES($1,$2,$3,$4,$5)";
const INSERT_COMPARISONS: &str = "INSERT INTO comparisons
    (tenant_id, workspace_id, item_id, comparison_id, actor_id, base_id, target_id,
     acl_epoch, doc_epoch, restore_generation, policy_revision, algorithm_rev, state)
    VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, 'queued')";
const DELETE_COMPARISONS: &str = "DELETE FROM comparisons
    WHERE tenant_id=$1
    AND workspace_id=$2
    AND item_id=$3
    AND comparison_id=$4
    AND actor_id=$5";
