//! Direct grants only. Every live item has a restricted boundary, a single
//! workspace root parent and no native version. All queries run under Drive RLS.
use super::{map_pg_err, PgDriveTx};
use crate::drive::{
    acl::{AclAuthority, AclRevocation, AclSubject},
    DriveError,
};
use maktab_protocol::{
    drive::{AclEpoch, ItemId},
    sharing::ShareRole,
};

mod ledger;
pub use ledger::LiveLedger;
use maktab_protocol::{drive::DriveErrorCode, ActorId, DocumentRole};
use uuid::Uuid;

pub struct Access {
    pub role: Option<DocumentRole>,
    pub policy: String,
    pub notes: Option<Vec<u8>>,
    pub revision: u64,
    pub limit: usize,
}

fn denied() -> DriveError {
    DriveErrorCode::Forbidden.into()
}

impl PgDriveTx<'_> {
    // Same lock order as collab_room_access_state_locked.
    fn live_lock(&mut self) -> Result<(), DriveError> {
        self.tx
            .query_opt(
                "SELECT 1 FROM workspaces WHERE NOT reconcile_pending
            AND (SELECT enabled FROM sharing_settings) FOR UPDATE",
                &[],
            )
            .map_err(map_pg_err)?
            .ok_or_else(denied)?;
        Ok(())
    }

    pub fn live_create(
        &mut self,
        doc: Uuid,
        actor: ActorId,
        app: &str,
        digest: &[u8],
        bytes: i64,
    ) -> Result<bool, DriveError> {
        self.live_lock()?;
        let row = self
            .tx
            .query_one(
                "SELECT file_bytes,documents,
            (SELECT count(*) FROM drive_items i JOIN live_documents d ON d.doc_id=i.item_id
            WHERE i.owner_id=$1 AND i.trashed_at IS NULL) FROM sharing_settings",
                &[&actor.0],
            )
            .map_err(map_pg_err)?;
        if bytes > row.get::<_, i64>(0) || row.get::<_, i64>(2) >= row.get::<_, i64>(1) {
            return Ok(false);
        }
        const ROOT: &str = "SELECT item_id FROM drive_items WHERE parent_id IS NULL
            AND EXISTS(SELECT FROM workspace_members WHERE principal_id=$1 AND kind='member' AND active
            AND (expires_at IS NULL OR expires_at>now()))";
        let root = self
            .tx
            .query_opt(ROOT, &[&actor.0])
            .map_err(map_pg_err)?
            .ok_or_else(denied)?
            .get::<_, Uuid>(0);
        let t = self.scope.tenant_id.0;
        let w = self.scope.workspace_id.0;
        const CREATE_ITEM: &str = "INSERT INTO drive_items(tenant_id,workspace_id,item_id,parent_id,kind,name,owner_id,encryption_mode,boundary)
            VALUES ($1,$2,$3,$4,$5,$6,$7,'standard','restricted')";
        self.tx
            .execute(
                CREATE_ITEM,
                &[&t, &w, &doc, &root, &app, &doc.to_string(), &actor.0],
            )
            .map_err(map_pg_err)?;
        self.tx
            .execute(
                "INSERT INTO item_ancestors(tenant_id,workspace_id,ancestor_id,descendant_id,depth)
            VALUES ($1,$2,$3,$3,0),($1,$2,$4,$3,1)",
                &[&t, &w, &doc, &root],
            )
            .map_err(map_pg_err)?;
        const STORE_SOURCE: &str =
            "INSERT INTO live_documents(tenant_id,workspace_id,doc_id,digest) VALUES ($1,$2,$3,$4)";
        self.tx
            .execute(STORE_SOURCE, &[&t, &w, &doc, &digest])
            .map_err(map_pg_err)?;
        Ok(true)
    }

    pub fn live_access(
        &mut self,
        doc: Uuid,
        actor: ActorId,
        write: bool,
    ) -> Result<Access, DriveError> {
        if write {
            self.live_lock()?;
        }
        const ACCESS: &str = "SELECT d.policy::text,d.notes,r.head_lsn,s.file_bytes,
            CASE WHEN m.active AND (m.expires_at IS NULL OR m.expires_at>clock_timestamp()) THEN
                CASE WHEN i.owner_id=$2 THEN 4 WHEN (d.policy->'expires'->>($2::uuid)::text)::bigint >
                extract(epoch FROM clock_timestamp())*1000 THEN a.role END END
            FROM live_documents d JOIN drive_items i ON i.item_id=d.doc_id
            JOIN drive_items root ON root.item_id=i.parent_id AND root.parent_id IS NULL
            JOIN collab_rooms r ON r.doc_id=d.doc_id
            JOIN workspaces w ON w.workspace_id=d.workspace_id AND NOT w.reconcile_pending
            CROSS JOIN sharing_settings s
            LEFT JOIN workspace_members m ON m.principal_id=$2
            LEFT JOIN acl_entries a ON a.item_id=d.doc_id AND a.subject_kind='user' AND a.subject_id=$2
            WHERE s.enabled AND d.doc_id=$1 AND i.trashed_at IS NULL AND i.boundary='restricted'
            AND i.encryption_mode='standard' AND i.head_id IS NULL";
        let row = self
            .tx
            .query_opt(ACCESS, &[&doc, &actor.0])
            .map_err(map_pg_err)?
            .ok_or_else(denied)?;
        let role = match row.get::<_, Option<i32>>(4) {
            Some(4) => Some(DocumentRole::Owner),
            Some(3) => Some(DocumentRole::Editor),
            Some(2) => Some(DocumentRole::Commenter),
            Some(1) => Some(DocumentRole::Viewer),
            _ => None,
        };
        Ok(Access {
            role,
            policy: row.get(0),
            notes: row.get(1),
            revision: row.get::<_, i64>(2) as u64,
            limit: row.get::<_, i64>(3) as usize,
        })
    }

    /// Whether somebody may read a live document now. `None` if it is another kind of item.
    pub fn live_reader(&mut self, doc: Uuid, actor: ActorId) -> Result<Option<bool>, DriveError> {
        let live = self
            .tx
            .query_opt("SELECT 1 FROM live_documents WHERE doc_id=$1", &[&doc])
            .map_err(map_pg_err)?;
        if live.is_none() {
            return Ok(None);
        }
        match self.live_access(doc, actor, false) {
            Ok(access) => Ok(Some(access.role.is_some())),
            // Stopped, in Trash, or sharing is switched off.
            Err(e) if e.code == DriveErrorCode::Forbidden => Ok(Some(false)),
            Err(e) => Err(e),
        }
    }

    /// The owner and everybody with a grant, also one that ran out. Not a check of access.
    pub fn live_people(&mut self, doc: Uuid) -> Result<Vec<Uuid>, DriveError> {
        const PEOPLE: &str = "SELECT owner_id FROM drive_items WHERE item_id=$1
            UNION SELECT subject_id FROM acl_entries WHERE item_id=$1 AND subject_kind='user'";
        let rows = self.tx.query(PEOPLE, &[&doc]).map_err(map_pg_err)?;
        Ok(rows.iter().map(|row| row.get(0)).collect())
    }

    pub fn live_grant(
        &mut self,
        authority: &AclAuthority,
        doc: Uuid,
        actor: ActorId,
        grant: Option<(ShareRole, u64)>,
    ) -> Result<(), DriveError> {
        self.live_lock()?;
        let previous = self
            .tx
            .query_opt(
                "SELECT a.role, a.signer, (d.policy->'expires'->>a.subject_id::text)::bigint
             FROM acl_entries a LEFT JOIN live_documents d ON d.doc_id=a.item_id
             WHERE a.item_id=$1 AND a.subject_kind='user' AND a.subject_id=$2",
                &[&doc, &actor.0],
            )
            .map_err(map_pg_err)?;
        if let Some((role, _)) = grant {
            if !matches!(
                role,
                ShareRole::Viewer | ShareRole::Commenter | ShareRole::Editor
            ) {
                return Err(denied());
            }
            const GRANT_ACCESS: &str = "INSERT INTO acl_entries(tenant_id,workspace_id,item_id,subject_kind,subject_id,role)
                SELECT tenant_id,workspace_id,$1,'user',$2,$3 FROM workspace_members WHERE principal_id=$2 AND active
                AND (expires_at IS NULL OR expires_at>now())
                ON CONFLICT (tenant_id,workspace_id,item_id,subject_kind,subject_id) DO UPDATE SET role=excluded.role, signer=false";
            let n = self
                .tx
                .execute(GRANT_ACCESS, &[&doc, &actor.0, &role.rank()])
                .map_err(map_pg_err)?;
            if n != 1 {
                return Err(denied());
            }
        } else {
            const REVOKE_ACCESS: &str = "DELETE FROM acl_entries WHERE item_id=$1 AND subject_kind='user' AND subject_id=$2";
            self.tx
                .execute(REVOKE_ACCESS, &[&doc, &actor.0])
                .map_err(map_pg_err)?;
        }
        let epoch = self
            .tx
            .query_one(
                "UPDATE workspaces SET acl_epoch=acl_epoch+1 RETURNING acl_epoch",
                &[],
            )
            .map_err(map_pg_err)?
            .get(0);
        if let Some(old) = previous {
            // A shortened deadline cannot be represented by a role cap. Drop
            // the old grant on replay instead of restoring a longer lifetime.
            let kept = if let Some((role, expires)) = grant {
                let shortened = old
                    .get::<_, Option<i64>>(2)
                    .is_some_and(|end| i128::from(end) > i128::from(expires));
                if !shortened && role.rank() >= old.get::<_, i16>(0) && !old.get::<_, bool>(1) {
                    return Ok(());
                }
                (!shortened).then_some((role, false))
            } else {
                None
            };
            let scope = self.scope;
            authority.ledger_revocation(
                &mut self.scoped(),
                scope,
                AclRevocation::Grant {
                    item_id: ItemId(doc),
                    subject: AclSubject::User(actor),
                    kept,
                },
                AclEpoch(epoch),
            )?;
        }
        Ok(())
    }

    pub fn live_save(
        &mut self,
        doc: Uuid,
        policy: &str,
        notes: Option<&[u8]>,
    ) -> Result<(), DriveError> {
        self.tx
            .execute(
                "UPDATE live_documents SET policy=($2::text)::jsonb,notes=$3 WHERE doc_id=$1",
                &[&doc, &policy, &notes],
            )
            .map_err(map_pg_err)?;
        Ok(())
    }

    pub fn live_stop(
        &mut self,
        authority: &AclAuthority,
        doc: Uuid,
        actor: ActorId,
    ) -> Result<(), DriveError> {
        self.live_lock()?;
        let item_id = ItemId(doc);
        crate::drive::sharing::revoke_sharing(&mut self.tx, item_id).map_err(map_pg_err)?;
        let epoch = self
            .tx
            .query_one(
                "UPDATE workspaces SET acl_epoch=acl_epoch+1 RETURNING acl_epoch",
                &[],
            )
            .map_err(map_pg_err)?
            .get(0);
        const TRASH: &str = "UPDATE drive_items SET trashed_at=now(),revision=revision+1 WHERE item_id=$1 AND owner_id=$2";
        let n = self
            .tx
            .execute(TRASH, &[&doc, &actor.0])
            .map_err(map_pg_err)?;
        if n != 1 {
            return Err(denied());
        }
        let scope = self.scope;
        authority.ledger_revocation(
            &mut self.scoped(),
            scope,
            AclRevocation::SharingStopped { item_id },
            AclEpoch(epoch),
        )
    }
}
