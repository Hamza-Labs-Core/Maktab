//! Direct grants only. Every live item has a restricted boundary, a single
//! workspace root parent and no native version. All queries run under Drive RLS.
use super::{map_pg_err, PgDriveTx};
use crate::drive::{
    acl::{AclAuthority, AclRevocation, AclSubject},
    DriveError,
};
use maktab_protocol::{
    audit::{AuditEventCode, AuditOutcome},
    drive::{AclEpoch, ItemId},
    sharing::ShareRole,
};

mod ledger;
use crate::clock::{Clock, SystemClock};
pub use ledger::LiveLedger;
use maktab_protocol::{drive::DriveErrorCode, ActorId, DocumentRole};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use uuid::Uuid;

pub struct Access {
    pub role: Option<DocumentRole>,
    pub policy: String,
    pub notes: Option<Vec<u8>>,
    pub revision: u64,
    pub limit: usize,
    /// Their unbroken membership of the workspace, see `0905_member_tenure.sql`.
    pub tenure: Option<Uuid>,
}

fn denied() -> DriveError {
    DriveErrorCode::Forbidden.into()
}

fn role_of(rank: Option<i32>) -> Option<DocumentRole> {
    match rank {
        Some(4) => Some(DocumentRole::Owner),
        Some(3) => Some(DocumentRole::Editor),
        Some(2) => Some(DocumentRole::Commenter),
        Some(1) => Some(DocumentRole::Viewer),
        _ => None,
    }
}

/// What a policy gives somebody at `now_ms`: the highest role of what they were given by name
/// and of every link they came with, and the last moment that any of it counts. As
/// `live_rank` in `0904_live_history.sql`, which decides about access.
pub fn granted(policy: &Value, actor: ActorId, now_ms: u64) -> Option<(ShareRole, u64)> {
    let key = actor.0.to_string();
    let read = |grant: &Value| {
        let role = match grant["rank"].as_i64()? {
            3 => ShareRole::Editor,
            2 => ShareRole::Commenter,
            1 => ShareRole::Viewer,
            _ => return None,
        };
        let expires = grant["expires"].as_u64().filter(|end| *end > now_ms)?;
        Some((role, expires))
    };
    let links = policy["joined"][&key].as_array().into_iter().flatten();
    std::iter::once(&policy["direct"][&key])
        .chain(links.filter_map(|link| Some(&policy["links"][link.as_str()?])))
        .filter_map(read)
        .reduce(|a, b| {
            let role = if a.0.rank() >= b.0.rank() { a.0 } else { b.0 };
            (role, a.1.max(b.1))
        })
}

/// What the audit log calls a document: a part of the hash of its id, as in the live service.
/// Whoever has the id can find it there, nobody else learns it.
pub fn audit_name(doc: Uuid) -> Uuid {
    let hash = maktab_crypto::sha256(doc.to_string().as_bytes());
    let mut name = [0; 16];
    name.copy_from_slice(&hash[..16]);
    Uuid::from_bytes(name)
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
                CASE WHEN i.owner_id=$2 THEN 4 ELSE live_rank(d.policy,$2,a.role::integer) END END,
            m.tenure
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
        Ok(Access {
            role: role_of(row.get(4)),
            policy: row.get(0),
            notes: row.get(1),
            revision: row.get::<_, i64>(2) as u64,
            limit: row.get::<_, i64>(3) as usize,
            tenure: row.get(5),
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

    /// The owner and everybody who may read a live document now, with their role.
    pub fn live_roles(&mut self, doc: Uuid) -> Result<Vec<(ActorId, DocumentRole)>, DriveError> {
        const ROLES: &str = "SELECT i.owner_id,4 FROM drive_items i WHERE i.item_id=$1
            UNION ALL SELECT a.subject_id,live_rank(d.policy,a.subject_id,a.role::integer)
            FROM acl_entries a JOIN live_documents d ON d.doc_id=a.item_id
            JOIN workspace_members m ON m.principal_id=a.subject_id AND m.active
                AND (m.expires_at IS NULL OR m.expires_at>clock_timestamp())
            WHERE a.item_id=$1 AND a.subject_kind='user'";
        let rows = self.tx.query(ROLES, &[&doc]).map_err(map_pg_err)?;
        Ok(rows
            .iter()
            .filter_map(|row| Some((ActorId(row.get(0)), role_of(row.get(1))?)))
            .collect())
    }

    /// Everybody who may edit a live document now, by the rules of `live_access`, and the
    /// `tenure` of each. With the lock of the workspace held, no grant changes before the end of
    /// the transaction.
    pub fn live_editors(&mut self, doc: Uuid) -> Result<BTreeMap<Uuid, Uuid>, DriveError> {
        const EDITORS: &str = "SELECT m.principal_id,m.tenure
            FROM live_documents d JOIN drive_items i ON i.item_id=d.doc_id
            JOIN workspace_members m ON m.active
                AND (m.expires_at IS NULL OR m.expires_at>clock_timestamp())
            LEFT JOIN acl_entries a ON a.item_id=d.doc_id AND a.subject_kind='user'
                AND a.subject_id=m.principal_id
            WHERE d.doc_id=$1 AND (i.owner_id=m.principal_id
                OR live_rank(d.policy,m.principal_id,a.role::integer)>=3)";
        let rows = self.tx.query(EDITORS, &[&doc]).map_err(map_pg_err)?;
        Ok(rows.iter().map(|row| (row.get(0), row.get(1))).collect())
    }

    /// Whether somebody is an active member of this workspace, as every grant asks for.
    pub fn live_member(&mut self, actor: ActorId) -> Result<bool, DriveError> {
        const MEMBER: &str = "SELECT 1 FROM workspace_members WHERE principal_id=$1 AND active
            AND (expires_at IS NULL OR expires_at>now())";
        let row = self.tx.query_opt(MEMBER, &[&actor.0]).map_err(map_pg_err)?;
        Ok(row.is_some())
    }

    /// Change what somebody has been given, by name or with a link, and bring the Drive
    /// permission in line with what is left of it. The caller saves the policy in the same
    /// transaction.
    pub fn live_regrant(
        &mut self,
        authority: &AclAuthority,
        doc: Uuid,
        actor: ActorId,
        policy: &mut Value,
        change: impl FnOnce(&mut Value),
    ) -> Result<(), DriveError> {
        self.live_lock()?;
        let key = actor.0.to_string();
        let now = SystemClock.now_ms();
        if policy["direct"].get(&key).is_none() && policy["joined"].get(&key).is_none() {
            // Given before links could be the reason: the row is what was given by name.
            let held = self
                .tx
                .query_opt(
                    "SELECT role FROM acl_entries
                     WHERE item_id=$1 AND subject_kind='user' AND subject_id=$2",
                    &[&doc, &actor.0],
                )
                .map_err(map_pg_err)?;
            let expires = policy["expires"].get(&key).and_then(Value::as_u64);
            if let (Some(held), Some(expires)) = (held, expires) {
                policy["direct"][&key] = json!({"rank":held.get::<_, i16>(0),"expires":expires});
            }
        }
        let before = granted(policy, actor, now);
        // The row bounds what the policy says, and a restore may have taken it back.
        let row = self
            .tx
            .query_opt(
                "SELECT i.owner_id=$2,EXISTS(SELECT FROM acl_entries a WHERE a.item_id=i.item_id
                     AND a.subject_kind='user' AND a.subject_id=$2 AND a.role=3)
                 FROM drive_items i WHERE i.item_id=$1",
                &[&doc, &actor.0],
            )
            .map_err(map_pg_err)?
            .ok_or_else(denied)?;
        let (owns, edited): (bool, bool) = (row.get(0), row.get(1));
        change(policy);
        let left = if self.live_member(actor)? {
            granted(policy, actor, now)
        } else {
            None
        };
        if let Some((_, expires)) = left {
            policy["expires"][&key] = json!(expires);
        } else {
            for part in ["direct", "joined", "expires"] {
                if let Some(map) = policy[part].as_object_mut() {
                    map.remove(&key);
                }
            }
        }
        // What somebody kept as an editor belongs to that grant. It ends with the grant, and
        // one that is given later starts with nothing. The owner edits without any grant.
        let editor =
            |grant: &Option<(ShareRole, u64)>| matches!(grant, Some((ShareRole::Editor, _)));
        if !owns && !(edited && editor(&before) && editor(&left)) {
            if let Some(kept) = policy.get_mut("recovery").and_then(Value::as_object_mut) {
                kept.remove(&key);
            }
        }
        // Every new grant ends the open sockets, so one that changes nothing is not written.
        if left.is_none() || left != before {
            self.live_grant(authority, doc, actor, left)?;
        }
        Ok(())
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

    /// The sealed history of a document, if it has any yet.
    pub fn live_history(&mut self, doc: Uuid) -> Result<Option<Vec<u8>>, DriveError> {
        let row = self
            .tx
            .query_opt(
                "SELECT history FROM live_documents WHERE doc_id=$1",
                &[&doc],
            )
            .map_err(map_pg_err)?
            .ok_or_else(denied)?;
        Ok(row.get(0))
    }

    /// Take the lock that every change of a policy or a history is made under.
    pub fn live_hold(&mut self) -> Result<(), DriveError> {
        self.live_lock()
    }

    pub fn live_keep_history(&mut self, doc: Uuid, sealed: &[u8]) -> Result<(), DriveError> {
        self.tx
            .execute(
                "UPDATE live_documents SET history=$2 WHERE doc_id=$1",
                &[&doc, &sealed],
            )
            .map_err(map_pg_err)?;
        Ok(())
    }

    /// Append a record to the audit chain of the tenant, in the transaction of what it is
    /// about. The last statement of it, for the end of the chain is held until the commit.
    pub fn live_audit(
        &mut self,
        actor: ActorId,
        event: AuditEventCode,
        target: Option<Uuid>,
        outcome: AuditOutcome,
        op: Uuid,
    ) -> Result<(), DriveError> {
        let target = target.map_or_else(Uuid::nil, audit_name);
        self.tx
            .query_one(
                "SELECT o_seq FROM audit_append($1,$2,$3,$4,$5,1,$6)",
                &[
                    &self.scope.tenant_id.0,
                    &actor.0,
                    &event.as_str(),
                    &target,
                    &outcome.as_str(),
                    &op,
                ],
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
