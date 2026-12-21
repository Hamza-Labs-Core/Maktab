//! PostgreSQL backend for effective permissions, invitations, share links and the gateway
//! (S06-02), plus the isolated locator connection.
//!
//! Scoped operations run inside a [`PgDriveTx`]. The locator ([`PgShareLocator`]) uses its
//! own login, a member of only `maktab_drive_locator`. Each of its transactions switches to
//! that role, pins the search path and binds only the looked-up digest with a parameterized
//! `set_config`; it never binds a tenant or workspace scope.

use super::{map_pg_err, parse_bytes32, PgDriveTx, VERIFY_RUNTIME_LOGIN_SQL};
use crate::db::{
    DRIVE_LOCATOR_SERVICE_ROLE, PIN_DRIVE_SEARCH_PATH_SQL, SET_DRIVE_LOCATOR_ROLE_SQL,
    SET_LOOKUP_SQL,
};
use crate::drive::acl::{
    AclEntryRow, AclSubject, AclTxBackend, AttemptSlot, BlobAccess, ChallengeRow, InviteRow,
    LinkRow, MemberRow, PathNode, ReceiptRow, RowLock, SessionRow, Standing, TransferRow,
};
use crate::drive::gateway::pg_store::{AuditRecord, PgDriveStore};
use crate::drive::gateway::RlsScope;
use crate::drive::share_gateway::ShareLocator;
use crate::drive::DriveError;
use maktab_crypto::Mac32;
use maktab_protocol::acl::Permissions;
use maktab_protocol::auth::UnixTime;
use maktab_protocol::drive::{AccessBoundary, DriveErrorCode, DriveScope, ItemId, Revision};
use maktab_protocol::sharing::{
    ChallengeId, GroupId, InviteId, LinkAudience, LinkId, ShareRole, SubjectKind,
};
use maktab_protocol::{ActorId, DocumentId, OperationId, TenantId, WorkspaceId};
use postgres::{Client, Row};
use uuid::Uuid;

/// Apply the S06-02 migration DDL on a PostgreSQL connection (after `0601_drive`).
pub fn apply_acl_migration(client: &mut Client) -> Result<(), postgres::Error> {
    if let Err(err) = client.batch_execute(crate::ACL_MIGRATION_SQL) {
        let _ = client.batch_execute("ROLLBACK;");
        return Err(err);
    }
    Ok(())
}

/// Apply the S06-02 hardening migration DDL (after `0602_acl`).
pub fn apply_share_hardening_migration(client: &mut Client) -> Result<(), postgres::Error> {
    if let Err(err) = client.batch_execute(crate::SHARE_HARDENING_MIGRATION_SQL) {
        let _ = client.batch_execute("ROLLBACK;");
        return Err(err);
    }
    Ok(())
}

fn corrupt() -> DriveError {
    DriveError::new(DriveErrorCode::Unavailable)
}

fn not_found() -> DriveError {
    DriveError::new(DriveErrorCode::NotFound)
}

fn secs(time: UnixTime) -> f64 {
    time.secs() as f64
}

fn time(secs: i64) -> UnixTime {
    UnixTime(u64::try_from(secs).unwrap_or(0))
}

fn opt_time(secs: Option<i64>) -> Option<UnixTime> {
    secs.map(time)
}

fn mac(row: &Row, index: usize) -> Result<Mac32, DriveError> {
    let bytes: Vec<u8> = row.get(index);
    Ok(Mac32::from_bytes(parse_bytes32(&bytes)?))
}

fn role(rank: i16) -> Result<ShareRole, DriveError> {
    ShareRole::from_rank(rank).ok_or_else(corrupt)
}

fn generation(value: i64) -> Result<u64, DriveError> {
    u64::try_from(value).map_err(|_| corrupt())
}

fn generation_param(value: u64) -> Result<i64, DriveError> {
    i64::try_from(value).map_err(|_| DriveError::new(DriveErrorCode::InvalidInput))
}

const fn lock_clause(lock: RowLock) -> &'static str {
    match lock {
        RowLock::None => "",
        RowLock::Shared => " FOR SHARE",
        RowLock::Exclusive => " FOR UPDATE",
    }
}

const INVITE_COLS: &str = "invite_id, item_id, issuer_id, email_mac, email_cipher, token_mac, \
     role, signer, EXTRACT(EPOCH FROM expires_at)::bigint, accepted_by, \
     EXTRACT(EPOCH FROM revoked_at)::bigint";

fn row_to_invite(row: &Row) -> Result<InviteRow, DriveError> {
    Ok(InviteRow {
        invite_id: InviteId(row.get(0)),
        item_id: ItemId(row.get(1)),
        issuer_id: ActorId(row.get(2)),
        email_mac: mac(row, 3)?,
        email_cipher: row.get(4),
        token_mac: mac(row, 5)?,
        role: role(row.get(6))?,
        signer: row.get(7),
        expires_at: time(row.get(8)),
        accepted_by: row.get::<_, Option<Uuid>>(9).map(ActorId),
        revoked_at: opt_time(row.get(10)),
    })
}

const LINK_COLS: &str = "link_id, item_id, token_mac, audience, role, tiles_only, passcode_phc, \
     otp_required, EXTRACT(EPOCH FROM expires_at)::bigint, generation, \
     EXTRACT(EPOCH FROM revoked_at)::bigint, token_box";

fn row_to_link(row: &Row) -> Result<LinkRow, DriveError> {
    let audience: String = row.get(3);
    Ok(LinkRow {
        link_id: LinkId(row.get(0)),
        item_id: ItemId(row.get(1)),
        token_mac: mac(row, 2)?,
        audience: LinkAudience::from_code(&audience).ok_or_else(corrupt)?,
        role: role(row.get(4))?,
        tiles_only: row.get(5),
        passcode_phc: row.get(6),
        otp_required: row.get(7),
        expires_at: time(row.get(8)),
        generation: generation(row.get(9))?,
        revoked_at: opt_time(row.get(10)),
        token_box: row.get(11),
    })
}

const CHALLENGE_COLS: &str = "challenge_id, link_id, generation, browser_mac, email_mac, \
     code_mac, attempts, EXTRACT(EPOCH FROM expires_at)::bigint, \
     EXTRACT(EPOCH FROM consumed_at)::bigint, passcode_checked";

fn row_to_challenge(row: &Row) -> Result<ChallengeRow, DriveError> {
    let attempts: i16 = row.get(6);
    Ok(ChallengeRow {
        challenge_id: ChallengeId(row.get(0)),
        link_id: LinkId(row.get(1)),
        generation: generation(row.get(2))?,
        browser_mac: mac(row, 3)?,
        email_mac: mac(row, 4)?,
        code_mac: mac(row, 5)?,
        attempts: u32::try_from(attempts).map_err(|_| corrupt())?,
        expires_at: time(row.get(7)),
        consumed_at: opt_time(row.get(8)),
        passcode_checked: row.get(9),
    })
}

fn row_to_session(row: &Row) -> Result<SessionRow, DriveError> {
    let identity: Option<Vec<u8>> = row.get(4);
    Ok(SessionRow {
        session_mac: mac(row, 0)?,
        link_id: LinkId(row.get(1)),
        generation: generation(row.get(2))?,
        actor_id: row.get::<_, Option<Uuid>>(3).map(ActorId),
        identity_mac: identity
            .map(|bytes| parse_bytes32(&bytes).map(Mac32::from_bytes))
            .transpose()?,
        expires_at: time(row.get(5)),
        revoked_at: opt_time(row.get(6)),
    })
}

impl AclTxBackend for PgDriveTx<'_> {
    fn ledger_entry_applied(&mut self, scope: DriveScope) -> Result<Uuid, DriveError> {
        let row = self
            .tx
            .query_one(
                "INSERT INTO drive_ledger_applied (tenant_id, workspace_id) \
                 VALUES ($1, $2) RETURNING entry_id",
                &[&scope.tenant_id.0, &scope.workspace_id.0],
            )
            .map_err(map_pg_err)?;
        Ok(row.get(0))
    }

    fn acl_path(
        &mut self,
        scope: DriveScope,
        item_id: ItemId,
    ) -> Result<Vec<PathNode>, DriveError> {
        let rows = self
            .tx
            .query(
                "SELECT i.item_id, i.owner_id, i.boundary, i.trashed_at IS NOT NULL, \
                        i.parent_id IS NULL, ia.depth, i.vault \
                   FROM item_ancestors ia \
                   JOIN drive_items i \
                     ON i.tenant_id = ia.tenant_id \
                    AND i.workspace_id = ia.workspace_id \
                    AND i.item_id = ia.ancestor_id \
                  WHERE ia.tenant_id = $1 AND ia.workspace_id = $2 AND ia.descendant_id = $3 \
                  ORDER BY ia.depth ASC",
                &[&scope.tenant_id.0, &scope.workspace_id.0, &item_id.0],
            )
            .map_err(map_pg_err)?;
        rows.iter()
            .map(|row| {
                let boundary: String = row.get(2);
                let depth: i32 = row.get(5);
                Ok(PathNode {
                    item_id: ItemId(row.get(0)),
                    owner_id: ActorId(row.get(1)),
                    boundary: AccessBoundary::from_code(&boundary).ok_or_else(corrupt)?,
                    trashed: row.get(3),
                    is_root: row.get(4),
                    depth: u32::try_from(depth).map_err(|_| corrupt())?,
                    vault: row.get(6),
                })
            })
            .collect()
    }

    fn acl_path_entries(
        &mut self,
        scope: DriveScope,
        item_id: ItemId,
    ) -> Result<Vec<AclEntryRow>, DriveError> {
        let rows = self
            .tx
            .query(
                "SELECT e.item_id, e.subject_kind, e.subject_id, e.role, e.signer \
                   FROM item_ancestors ia \
                   JOIN acl_entries e \
                     ON e.tenant_id = ia.tenant_id \
                    AND e.workspace_id = ia.workspace_id \
                    AND e.item_id = ia.ancestor_id \
                  WHERE ia.tenant_id = $1 AND ia.workspace_id = $2 AND ia.descendant_id = $3",
                &[&scope.tenant_id.0, &scope.workspace_id.0, &item_id.0],
            )
            .map_err(map_pg_err)?;
        rows.iter()
            .map(|row| {
                let kind: String = row.get(1);
                let kind = SubjectKind::from_code(&kind).ok_or_else(corrupt)?;
                Ok(AclEntryRow {
                    item_id: ItemId(row.get(0)),
                    subject: AclSubject::from_parts(kind, row.get(2), scope).ok_or_else(corrupt)?,
                    role: role(row.get(3))?,
                    signer: row.get(4),
                })
            })
            .collect()
    }

    fn acl_member(
        &mut self,
        scope: DriveScope,
        principal: ActorId,
    ) -> Result<Option<MemberRow>, DriveError> {
        let row = self
            .tx
            .query_opt(
                "SELECT kind, active, EXTRACT(EPOCH FROM expires_at)::bigint \
                   FROM workspace_members \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND principal_id = $3",
                &[&scope.tenant_id.0, &scope.workspace_id.0, &principal.0],
            )
            .map_err(map_pg_err)?;
        row.map(|row| {
            let kind: String = row.get(0);
            Ok(MemberRow {
                standing: Standing::from_code(&kind).ok_or_else(corrupt)?,
                active: row.get(1),
                expires_at: opt_time(row.get(2)),
            })
        })
        .transpose()
    }

    fn acl_groups_of(
        &mut self,
        scope: DriveScope,
        principal: ActorId,
    ) -> Result<Vec<GroupId>, DriveError> {
        let rows = self
            .tx
            .query(
                "SELECT group_id FROM group_members \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND principal_id = $3",
                &[&scope.tenant_id.0, &scope.workspace_id.0, &principal.0],
            )
            .map_err(map_pg_err)?;
        Ok(rows.iter().map(|row| GroupId(row.get(0))).collect())
    }

    fn acl_group_exists(&mut self, scope: DriveScope, group: GroupId) -> Result<bool, DriveError> {
        let row = self
            .tx
            .query_opt(
                "SELECT 1 FROM workspace_groups \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND group_id = $3",
                &[&scope.tenant_id.0, &scope.workspace_id.0, &group.0],
            )
            .map_err(map_pg_err)?;
        Ok(row.is_some())
    }

    fn acl_upsert_entry(
        &mut self,
        scope: DriveScope,
        entry: &AclEntryRow,
        keep_higher: bool,
    ) -> Result<(), DriveError> {
        let kind = entry.subject.kind().as_str();
        let subject_id = entry.subject.id(scope);
        self.tx
            .execute(
                "INSERT INTO acl_entries \
                    (tenant_id, workspace_id, item_id, subject_kind, subject_id, role, signer) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7) \
                 ON CONFLICT (tenant_id, workspace_id, item_id, subject_kind, subject_id) \
                 DO UPDATE SET \
                    role = CASE WHEN $8 THEN GREATEST(acl_entries.role, EXCLUDED.role) \
                                ELSE EXCLUDED.role END, \
                    signer = CASE WHEN $8 THEN acl_entries.signer OR EXCLUDED.signer \
                                  ELSE EXCLUDED.signer END",
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &entry.item_id.0,
                    &kind,
                    &subject_id,
                    &entry.role.rank(),
                    &entry.signer,
                    &keep_higher,
                ],
            )
            .map_err(map_pg_err)?;
        Ok(())
    }

    fn acl_entry_exists(
        &mut self,
        scope: DriveScope,
        item_id: ItemId,
        subject: AclSubject,
    ) -> Result<bool, DriveError> {
        let kind = subject.kind().as_str();
        let subject_id = subject.id(scope);
        let row = self
            .tx
            .query_opt(
                "SELECT 1 FROM acl_entries \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND item_id = $3 \
                    AND subject_kind = $4 AND subject_id = $5",
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &item_id.0,
                    &kind,
                    &subject_id,
                ],
            )
            .map_err(map_pg_err)?;
        Ok(row.is_some())
    }

    fn acl_delete_entry(
        &mut self,
        scope: DriveScope,
        item_id: ItemId,
        subject: AclSubject,
    ) -> Result<bool, DriveError> {
        let kind = subject.kind().as_str();
        let subject_id = subject.id(scope);
        let removed = self
            .tx
            .execute(
                "DELETE FROM acl_entries \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND item_id = $3 \
                    AND subject_kind = $4 AND subject_id = $5",
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &item_id.0,
                    &kind,
                    &subject_id,
                ],
            )
            .map_err(map_pg_err)?;
        Ok(removed > 0)
    }

    fn acl_set_boundary(
        &mut self,
        scope: DriveScope,
        item_id: ItemId,
        boundary: AccessBoundary,
    ) -> Result<Revision, DriveError> {
        let boundary = boundary.as_str();
        let row = self
            .tx
            .query_opt(
                "UPDATE drive_items SET boundary = $4, revision = revision + 1 \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND item_id = $3 \
                 RETURNING revision",
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &item_id.0,
                    &boundary,
                ],
            )
            .map_err(map_pg_err)?
            .ok_or_else(not_found)?;
        Ok(Revision(row.get(0)))
    }

    fn acl_set_owner(
        &mut self,
        scope: DriveScope,
        item_id: ItemId,
        owner: ActorId,
    ) -> Result<Revision, DriveError> {
        let row = self
            .tx
            .query_opt(
                "UPDATE drive_items SET owner_id = $4, revision = revision + 1 \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND item_id = $3 \
                 RETURNING revision",
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &item_id.0,
                    &owner.0,
                ],
            )
            .map_err(map_pg_err)?
            .ok_or_else(not_found)?;
        Ok(Revision(row.get(0)))
    }

    fn acl_insert_guest(
        &mut self,
        scope: DriveScope,
        principal: ActorId,
    ) -> Result<(), DriveError> {
        self.tx
            .execute(
                "INSERT INTO workspace_members (tenant_id, workspace_id, principal_id, kind) \
                 VALUES ($1, $2, $3, 'guest') \
                 ON CONFLICT (tenant_id, workspace_id, principal_id) DO NOTHING",
                &[&scope.tenant_id.0, &scope.workspace_id.0, &principal.0],
            )
            .map_err(map_pg_err)?;
        Ok(())
    }

    fn acl_put_member(
        &mut self,
        scope: DriveScope,
        principal: ActorId,
        member: &MemberRow,
    ) -> Result<(), DriveError> {
        let kind = member.standing.as_str();
        let expires = member.expires_at.map(secs);
        self.tx
            .execute(
                "INSERT INTO workspace_members \
                    (tenant_id, workspace_id, principal_id, kind, active, expires_at) \
                 VALUES ($1, $2, $3, $4, $5, to_timestamp($6::float8)) \
                 ON CONFLICT (tenant_id, workspace_id, principal_id) \
                 DO UPDATE SET kind = EXCLUDED.kind, active = EXCLUDED.active, \
                               expires_at = EXCLUDED.expires_at",
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &principal.0,
                    &kind,
                    &member.active,
                    &expires,
                ],
            )
            .map_err(map_pg_err)?;
        Ok(())
    }

    fn acl_remove_member(
        &mut self,
        scope: DriveScope,
        principal: ActorId,
    ) -> Result<bool, DriveError> {
        let removed = self
            .tx
            .execute(
                "DELETE FROM workspace_members \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND principal_id = $3",
                &[&scope.tenant_id.0, &scope.workspace_id.0, &principal.0],
            )
            .map_err(map_pg_err)?;
        Ok(removed > 0)
    }

    fn ceiling_narrow(
        &mut self,
        scope: DriveScope,
        ceiling: Permissions,
    ) -> Result<bool, DriveError> {
        let bits = i32::try_from(ceiling.bits())
            .map_err(|_| DriveError::new(DriveErrorCode::InvalidInput))?;
        let narrowed = self
            .tx
            .execute(
                "UPDATE workspaces SET ceiling_bits = ceiling_bits & $3 \
                  WHERE tenant_id = $1 AND workspace_id = $2 \
                    AND ceiling_bits & $3 <> ceiling_bits",
                &[&scope.tenant_id.0, &scope.workspace_id.0, &bits],
            )
            .map_err(map_pg_err)?;
        Ok(narrowed > 0)
    }

    fn acl_put_group(&mut self, scope: DriveScope, group: GroupId) -> Result<(), DriveError> {
        self.tx
            .execute(
                "INSERT INTO workspace_groups (tenant_id, workspace_id, group_id) \
                 VALUES ($1, $2, $3) \
                 ON CONFLICT (tenant_id, workspace_id, group_id) DO NOTHING",
                &[&scope.tenant_id.0, &scope.workspace_id.0, &group.0],
            )
            .map_err(map_pg_err)?;
        Ok(())
    }

    fn acl_remove_group(&mut self, scope: DriveScope, group: GroupId) -> Result<bool, DriveError> {
        let removed = self
            .tx
            .execute(
                "DELETE FROM workspace_groups \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND group_id = $3",
                &[&scope.tenant_id.0, &scope.workspace_id.0, &group.0],
            )
            .map_err(map_pg_err)?;
        Ok(removed > 0)
    }

    fn acl_put_group_member(
        &mut self,
        scope: DriveScope,
        group: GroupId,
        principal: ActorId,
    ) -> Result<(), DriveError> {
        self.tx
            .execute(
                "INSERT INTO group_members (tenant_id, workspace_id, group_id, principal_id) \
                 VALUES ($1, $2, $3, $4) \
                 ON CONFLICT (tenant_id, workspace_id, group_id, principal_id) DO NOTHING",
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &group.0,
                    &principal.0,
                ],
            )
            .map_err(map_pg_err)?;
        Ok(())
    }

    fn acl_remove_group_member(
        &mut self,
        scope: DriveScope,
        group: GroupId,
        principal: ActorId,
    ) -> Result<bool, DriveError> {
        let removed = self
            .tx
            .execute(
                "DELETE FROM group_members \
                  WHERE tenant_id = $1 AND workspace_id = $2 \
                    AND group_id = $3 AND principal_id = $4",
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &group.0,
                    &principal.0,
                ],
            )
            .map_err(map_pg_err)?;
        Ok(removed > 0)
    }

    fn invite_insert(&mut self, scope: DriveScope, invite: &InviteRow) -> Result<(), DriveError> {
        let accepted = invite.accepted_by.map(|actor| actor.0);
        let revoked = invite.revoked_at.map(secs);
        self.tx
            .execute(
                "INSERT INTO invites \
                    (tenant_id, workspace_id, invite_id, item_id, issuer_id, email_mac, \
                     email_cipher, token_mac, role, signer, expires_at, accepted_by, revoked_at) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, to_timestamp($11::float8), \
                         $12, to_timestamp($13::float8))",
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &invite.invite_id.0,
                    &invite.item_id.0,
                    &invite.issuer_id.0,
                    &invite.email_mac.as_bytes().as_slice(),
                    &invite.email_cipher,
                    &invite.token_mac.as_bytes().as_slice(),
                    &invite.role.rank(),
                    &invite.signer,
                    &secs(invite.expires_at),
                    &accepted,
                    &revoked,
                ],
            )
            .map_err(map_pg_err)?;
        Ok(())
    }

    fn invite_get(
        &mut self,
        scope: DriveScope,
        invite_id: InviteId,
        lock: RowLock,
    ) -> Result<Option<InviteRow>, DriveError> {
        let query = format!(
            "SELECT {INVITE_COLS} FROM invites \
              WHERE tenant_id = $1 AND workspace_id = $2 AND invite_id = $3{}",
            lock_clause(lock)
        );
        let row = self
            .tx
            .query_opt(
                &query,
                &[&scope.tenant_id.0, &scope.workspace_id.0, &invite_id.0],
            )
            .map_err(map_pg_err)?;
        row.as_ref().map(row_to_invite).transpose()
    }

    fn invite_set_token(
        &mut self,
        scope: DriveScope,
        invite_id: InviteId,
        token_mac: &Mac32,
    ) -> Result<(), DriveError> {
        let changed = self
            .tx
            .execute(
                "UPDATE invites SET token_mac = $4 \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND invite_id = $3",
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &invite_id.0,
                    &token_mac.as_bytes().as_slice(),
                ],
            )
            .map_err(map_pg_err)?;
        if changed == 0 {
            return Err(not_found());
        }
        Ok(())
    }

    fn invite_mark_accepted(
        &mut self,
        scope: DriveScope,
        invite_id: InviteId,
        actor: ActorId,
    ) -> Result<(), DriveError> {
        let changed = self
            .tx
            .execute(
                "UPDATE invites SET accepted_by = $4 \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND invite_id = $3 \
                    AND accepted_by IS NULL AND revoked_at IS NULL",
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &invite_id.0,
                    &actor.0,
                ],
            )
            .map_err(map_pg_err)?;
        if changed == 0 {
            return Err(DriveError::new(DriveErrorCode::Conflict));
        }
        Ok(())
    }

    fn invite_mark_revoked(
        &mut self,
        scope: DriveScope,
        invite_id: InviteId,
        now: UnixTime,
    ) -> Result<(), DriveError> {
        self.tx
            .execute(
                "UPDATE invites SET revoked_at = to_timestamp($4::float8) \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND invite_id = $3 \
                    AND accepted_by IS NULL AND revoked_at IS NULL",
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &invite_id.0,
                    &secs(now),
                ],
            )
            .map_err(map_pg_err)?;
        Ok(())
    }

    fn invites_cancel_pending(
        &mut self,
        scope: DriveScope,
        now: UnixTime,
    ) -> Result<u64, DriveError> {
        self.tx
            .execute(
                "UPDATE invites SET revoked_at = to_timestamp($3::float8) \
                  WHERE tenant_id = $1 AND workspace_id = $2 \
                    AND accepted_by IS NULL AND revoked_at IS NULL",
                &[&scope.tenant_id.0, &scope.workspace_id.0, &secs(now)],
            )
            .map_err(map_pg_err)
    }

    fn link_insert(&mut self, scope: DriveScope, link: &LinkRow) -> Result<(), DriveError> {
        let audience = link.audience.as_str();
        let revoked = link.revoked_at.map(secs);
        self.tx
            .execute(
                "INSERT INTO share_links \
                    (tenant_id, workspace_id, link_id, item_id, token_mac, audience, role, \
                     tiles_only, passcode_phc, otp_required, expires_at, generation, revoked_at, \
                     token_box) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, to_timestamp($11::float8), \
                         $12, to_timestamp($13::float8), $14)",
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &link.link_id.0,
                    &link.item_id.0,
                    &link.token_mac.as_bytes().as_slice(),
                    &audience,
                    &link.role.rank(),
                    &link.tiles_only,
                    &link.passcode_phc,
                    &link.otp_required,
                    &secs(link.expires_at),
                    &generation_param(link.generation)?,
                    &revoked,
                    &link.token_box,
                ],
            )
            .map_err(map_pg_err)?;
        Ok(())
    }

    fn link_get(
        &mut self,
        scope: DriveScope,
        link_id: LinkId,
        lock: RowLock,
    ) -> Result<Option<LinkRow>, DriveError> {
        let query = format!(
            "SELECT {LINK_COLS} FROM share_links \
              WHERE tenant_id = $1 AND workspace_id = $2 AND link_id = $3{}",
            lock_clause(lock)
        );
        let row = self
            .tx
            .query_opt(
                &query,
                &[&scope.tenant_id.0, &scope.workspace_id.0, &link_id.0],
            )
            .map_err(map_pg_err)?;
        row.as_ref().map(row_to_link).transpose()
    }

    fn link_update(&mut self, scope: DriveScope, link: &LinkRow) -> Result<(), DriveError> {
        let audience = link.audience.as_str();
        let revoked = link.revoked_at.map(secs);
        let changed = self
            .tx
            .execute(
                "UPDATE share_links \
                    SET token_mac = $4, audience = $5, role = $6, tiles_only = $7, \
                        passcode_phc = $8, otp_required = $9, \
                        expires_at = to_timestamp($10::float8), generation = $11, \
                        revoked_at = to_timestamp($12::float8), token_box = $13 \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND link_id = $3",
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &link.link_id.0,
                    &link.token_mac.as_bytes().as_slice(),
                    &audience,
                    &link.role.rank(),
                    &link.tiles_only,
                    &link.passcode_phc,
                    &link.otp_required,
                    &secs(link.expires_at),
                    &generation_param(link.generation)?,
                    &revoked,
                    &link.token_box,
                ],
            )
            .map_err(map_pg_err)?;
        if changed == 0 {
            return Err(not_found());
        }
        Ok(())
    }

    fn challenge_insert(
        &mut self,
        scope: DriveScope,
        challenge: &ChallengeRow,
    ) -> Result<(), DriveError> {
        let attempts = i16::try_from(challenge.attempts)
            .map_err(|_| DriveError::new(DriveErrorCode::InvalidInput))?;
        let consumed = challenge.consumed_at.map(secs);
        self.tx
            .execute(
                "INSERT INTO link_challenges \
                    (tenant_id, workspace_id, challenge_id, link_id, generation, browser_mac, \
                     email_mac, code_mac, attempts, expires_at, consumed_at, \
                     passcode_checked) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, to_timestamp($10::float8), \
                         to_timestamp($11::float8), $12)",
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &challenge.challenge_id.0,
                    &challenge.link_id.0,
                    &generation_param(challenge.generation)?,
                    &challenge.browser_mac.as_bytes().as_slice(),
                    &challenge.email_mac.as_bytes().as_slice(),
                    &challenge.code_mac.as_bytes().as_slice(),
                    &attempts,
                    &secs(challenge.expires_at),
                    &consumed,
                    &challenge.passcode_checked,
                ],
            )
            .map_err(map_pg_err)?;
        Ok(())
    }

    fn challenge_lock(
        &mut self,
        scope: DriveScope,
        challenge_id: ChallengeId,
    ) -> Result<Option<ChallengeRow>, DriveError> {
        let query = format!(
            "SELECT {CHALLENGE_COLS} FROM link_challenges \
              WHERE tenant_id = $1 AND workspace_id = $2 AND challenge_id = $3 FOR UPDATE"
        );
        let row = self
            .tx
            .query_opt(
                &query,
                &[&scope.tenant_id.0, &scope.workspace_id.0, &challenge_id.0],
            )
            .map_err(map_pg_err)?;
        row.as_ref().map(row_to_challenge).transpose()
    }

    fn challenge_fail(
        &mut self,
        scope: DriveScope,
        challenge_id: ChallengeId,
    ) -> Result<u32, DriveError> {
        let row = self
            .tx
            .query_opt(
                "UPDATE link_challenges SET attempts = LEAST(attempts + 1, 5) \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND challenge_id = $3 \
                 RETURNING attempts",
                &[&scope.tenant_id.0, &scope.workspace_id.0, &challenge_id.0],
            )
            .map_err(map_pg_err)?
            .ok_or_else(not_found)?;
        let attempts: i16 = row.get(0);
        u32::try_from(attempts).map_err(|_| corrupt())
    }

    fn challenge_consume(
        &mut self,
        scope: DriveScope,
        challenge_id: ChallengeId,
        now: UnixTime,
    ) -> Result<(), DriveError> {
        let changed = self
            .tx
            .execute(
                "UPDATE link_challenges SET consumed_at = to_timestamp($4::float8) \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND challenge_id = $3 \
                    AND consumed_at IS NULL",
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &challenge_id.0,
                    &secs(now),
                ],
            )
            .map_err(map_pg_err)?;
        if changed == 0 {
            return Err(DriveError::new(DriveErrorCode::Conflict));
        }
        Ok(())
    }

    fn challenges_invalidate(
        &mut self,
        scope: DriveScope,
        link_id: LinkId,
        browser_mac: Option<&Mac32>,
        now: UnixTime,
    ) -> Result<u64, DriveError> {
        let browser = browser_mac.map(|mac| mac.as_bytes().as_slice());
        self.tx
            .execute(
                "UPDATE link_challenges SET consumed_at = to_timestamp($4::float8) \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND link_id = $3 \
                    AND consumed_at IS NULL \
                    AND ($5::bytea IS NULL OR browser_mac = $5)",
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &link_id.0,
                    &secs(now),
                    &browser,
                ],
            )
            .map_err(map_pg_err)
    }

    fn session_insert(
        &mut self,
        scope: DriveScope,
        session: &SessionRow,
    ) -> Result<(), DriveError> {
        let actor = session.actor_id.map(|actor| actor.0);
        let identity = session
            .identity_mac
            .as_ref()
            .map(|mac| mac.as_bytes().as_slice());
        let revoked = session.revoked_at.map(secs);
        self.tx
            .execute(
                "INSERT INTO link_sessions \
                    (tenant_id, workspace_id, session_mac, link_id, generation, actor_id, \
                     identity_mac, expires_at, revoked_at) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, to_timestamp($8::float8), \
                         to_timestamp($9::float8))",
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &session.session_mac.as_bytes().as_slice(),
                    &session.link_id.0,
                    &generation_param(session.generation)?,
                    &actor,
                    &identity,
                    &secs(session.expires_at),
                    &revoked,
                ],
            )
            .map_err(map_pg_err)?;
        Ok(())
    }

    fn session_get(
        &mut self,
        scope: DriveScope,
        session_mac: &Mac32,
    ) -> Result<Option<SessionRow>, DriveError> {
        let row = self
            .tx
            .query_opt(
                "SELECT session_mac, link_id, generation, actor_id, identity_mac, \
                        EXTRACT(EPOCH FROM expires_at)::bigint, \
                        EXTRACT(EPOCH FROM revoked_at)::bigint \
                   FROM link_sessions \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND session_mac = $3",
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &session_mac.as_bytes().as_slice(),
                ],
            )
            .map_err(map_pg_err)?;
        row.as_ref().map(row_to_session).transpose()
    }

    fn sessions_revoke(
        &mut self,
        scope: DriveScope,
        link_id: LinkId,
        now: UnixTime,
    ) -> Result<u64, DriveError> {
        self.tx
            .execute(
                "UPDATE link_sessions SET revoked_at = to_timestamp($4::float8) \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND link_id = $3 \
                    AND revoked_at IS NULL",
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &link_id.0,
                    &secs(now),
                ],
            )
            .map_err(map_pg_err)
    }

    fn receipt_get(
        &mut self,
        scope: DriveScope,
        op_id: OperationId,
    ) -> Result<Option<ReceiptRow>, DriveError> {
        let row = self
            .tx
            .query_opt(
                "SELECT actor_id, operation, target_id, request_mac, result \
                   FROM share_receipts \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND op_id = $3",
                &[&scope.tenant_id.0, &scope.workspace_id.0, &op_id.0],
            )
            .map_err(map_pg_err)?;
        row.map(|row| {
            Ok(ReceiptRow {
                op_id,
                actor_id: ActorId(row.get(0)),
                operation: row.get(1),
                target: row.get(2),
                request_mac: mac(&row, 3)?,
                result: row.get(4),
            })
        })
        .transpose()
    }

    fn receipt_insert(
        &mut self,
        scope: DriveScope,
        receipt: &ReceiptRow,
        now: UnixTime,
    ) -> Result<(), DriveError> {
        self.tx
            .execute(
                "INSERT INTO share_receipts \
                    (tenant_id, workspace_id, op_id, actor_id, operation, target_id, \
                     request_mac, result, created_at) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, to_timestamp($9::float8))",
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &receipt.op_id.0,
                    &receipt.actor_id.0,
                    &receipt.operation,
                    &receipt.target,
                    &receipt.request_mac.as_bytes().as_slice(),
                    &receipt.result,
                    &secs(now),
                ],
            )
            .map_err(map_pg_err)?;
        Ok(())
    }

    fn receipts_purge(&mut self, scope: DriveScope, before: UnixTime) -> Result<u64, DriveError> {
        self.tx
            .execute(
                "DELETE FROM share_receipts \
                  WHERE tenant_id = $1 AND workspace_id = $2 \
                    AND created_at < to_timestamp($3::float8)",
                &[&scope.tenant_id.0, &scope.workspace_id.0, &secs(before)],
            )
            .map_err(map_pg_err)
    }

    fn transfer_take(
        &mut self,
        scope: DriveScope,
        item_id: ItemId,
        successor: ActorId,
        from_owner: ActorId,
        now: UnixTime,
    ) -> Result<Option<TransferRow>, DriveError> {
        let row = self
            .tx
            .query_opt(
                "DELETE FROM ownership_transfers \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND item_id = $3 \
                    AND successor = $4 AND from_owner = $5 \
                    AND expires_at > to_timestamp($6::float8) \
                  RETURNING EXTRACT(EPOCH FROM expires_at)::bigint",
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &item_id.0,
                    &successor.0,
                    &from_owner.0,
                    &secs(now),
                ],
            )
            .map_err(map_pg_err)?;
        Ok(row.map(|row| TransferRow {
            item_id,
            from_owner,
            successor,
            expires_at: time(row.get(0)),
        }))
    }

    fn transfer_put(
        &mut self,
        scope: DriveScope,
        transfer: &TransferRow,
        now: UnixTime,
    ) -> Result<(), DriveError> {
        self.transfer_delete(scope, transfer.item_id)?;
        self.tx
            .execute(
                "INSERT INTO ownership_transfers \
                    (tenant_id, workspace_id, item_id, from_owner, successor, created_at, \
                     expires_at) \
                 VALUES ($1, $2, $3, $4, $5, to_timestamp($6::float8), \
                         to_timestamp($7::float8))",
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &transfer.item_id.0,
                    &transfer.from_owner.0,
                    &transfer.successor.0,
                    &secs(now),
                    &secs(transfer.expires_at),
                ],
            )
            .map_err(map_pg_err)?;
        Ok(())
    }

    fn transfer_delete(
        &mut self,
        scope: DriveScope,
        item_id: ItemId,
    ) -> Result<Option<ActorId>, DriveError> {
        let row = self
            .tx
            .query_opt(
                "DELETE FROM ownership_transfers \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND item_id = $3 \
                  RETURNING successor",
                &[&scope.tenant_id.0, &scope.workspace_id.0, &item_id.0],
            )
            .map_err(map_pg_err)?;
        Ok(row.map(|row| ActorId(row.get(0))))
    }

    fn link_visits_end_all(
        &mut self,
        scope: DriveScope,
        now: UnixTime,
    ) -> Result<(u64, u64), DriveError> {
        let challenges = self
            .tx
            .execute(
                "UPDATE link_challenges SET consumed_at = to_timestamp($3::float8) \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND consumed_at IS NULL",
                &[&scope.tenant_id.0, &scope.workspace_id.0, &secs(now)],
            )
            .map_err(map_pg_err)?;
        let sessions = self
            .tx
            .execute(
                "UPDATE link_sessions SET revoked_at = to_timestamp($3::float8) \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND revoked_at IS NULL",
                &[&scope.tenant_id.0, &scope.workspace_id.0, &secs(now)],
            )
            .map_err(map_pg_err)?;
        Ok((challenges, sessions))
    }

    fn transfers_delete_all(&mut self, scope: DriveScope) -> Result<u64, DriveError> {
        self.tx
            .execute(
                "DELETE FROM ownership_transfers WHERE tenant_id = $1 AND workspace_id = $2",
                &[&scope.tenant_id.0, &scope.workspace_id.0],
            )
            .map_err(map_pg_err)
    }

    fn attempt_reserve(
        &mut self,
        scope: DriveScope,
        link_id: LinkId,
        source: &Mac32,
        day: u64,
        now: UnixTime,
    ) -> Result<AttemptSlot, DriveError> {
        let day = i64::try_from(day).map_err(|_| DriveError::new(DriveErrorCode::InvalidInput))?;
        // One statement: the attempt is counted only while the source is not blocked, and a
        // concurrent attempt of the same source waits here for this transaction.
        let row = self
            .tx
            .query_opt(
                "INSERT INTO link_failures AS f \
                    (tenant_id, workspace_id, link_id, source_mac, failures, day, day_failures) \
                 VALUES ($1, $2, $3, $4, 1, $5, 1) \
                 ON CONFLICT (tenant_id, workspace_id, link_id, source_mac) DO UPDATE SET \
                    failures = LEAST(f.failures + 1, 1000000), \
                    day_failures = CASE WHEN f.day = EXCLUDED.day \
                                        THEN LEAST(f.day_failures + 1, 1000000) \
                                        ELSE 1 END, \
                    day = EXCLUDED.day \
                  WHERE f.blocked_until IS NULL \
                     OR f.blocked_until <= to_timestamp($6::float8) \
                 RETURNING failures, day_failures",
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &link_id.0,
                    &source.as_bytes().as_slice(),
                    &day,
                    &secs(now),
                ],
            )
            .map_err(map_pg_err)?;
        if let Some(row) = row {
            let failures: i32 = row.get(0);
            let day_failures: i32 = row.get(1);
            return Ok(AttemptSlot::Reserved {
                failures: u32::try_from(failures).map_err(|_| corrupt())?,
                day_failures: u32::try_from(day_failures).map_err(|_| corrupt())?,
            });
        }
        let until: Option<i64> = self
            .tx
            .query_opt(
                "SELECT EXTRACT(EPOCH FROM blocked_until)::bigint FROM link_failures \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND link_id = $3 \
                    AND source_mac = $4",
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &link_id.0,
                    &source.as_bytes().as_slice(),
                ],
            )
            .map_err(map_pg_err)?
            .and_then(|row| row.get(0));
        Ok(AttemptSlot::Blocked {
            until: opt_time(until).ok_or_else(corrupt)?,
        })
    }

    fn attempt_block(
        &mut self,
        scope: DriveScope,
        link_id: LinkId,
        source: &Mac32,
        until: UnixTime,
    ) -> Result<(), DriveError> {
        self.tx
            .execute(
                "UPDATE link_failures SET blocked_until = to_timestamp($5::float8) \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND link_id = $3 \
                    AND source_mac = $4",
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &link_id.0,
                    &source.as_bytes().as_slice(),
                    &secs(until),
                ],
            )
            .map_err(map_pg_err)?;
        Ok(())
    }

    fn attempt_refund(
        &mut self,
        scope: DriveScope,
        link_id: LinkId,
        source: &Mac32,
        passed: bool,
    ) -> Result<(), DriveError> {
        self.tx
            .execute(
                "UPDATE link_failures \
                    SET failures = CASE WHEN $5 THEN 0 ELSE GREATEST(failures - 1, 0) END, \
                        day_failures = GREATEST(day_failures - 1, 0), \
                        blocked_until = NULL \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND link_id = $3 \
                    AND source_mac = $4",
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &link_id.0,
                    &source.as_bytes().as_slice(),
                    &passed,
                ],
            )
            .map_err(map_pg_err)?;
        Ok(())
    }

    fn link_pressure_add(
        &mut self,
        scope: DriveScope,
        link_id: LinkId,
        day: u64,
    ) -> Result<u32, DriveError> {
        let day = i64::try_from(day).map_err(|_| DriveError::new(DriveErrorCode::InvalidInput))?;
        let total: i32 = self
            .tx
            .query_one(
                "INSERT INTO link_pressure AS p \
                    (tenant_id, workspace_id, link_id, day, day_failures) \
                 VALUES ($1, $2, $3, $4, 1) \
                 ON CONFLICT (tenant_id, workspace_id, link_id) DO UPDATE SET \
                    day_failures = CASE WHEN p.day = EXCLUDED.day \
                                        THEN LEAST(p.day_failures + 1, 100000000) \
                                        ELSE 1 END, \
                    day = EXCLUDED.day \
                 RETURNING day_failures",
                &[&scope.tenant_id.0, &scope.workspace_id.0, &link_id.0, &day],
            )
            .map_err(map_pg_err)?
            .get(0);
        u32::try_from(total).map_err(|_| corrupt())
    }

    fn link_pressure(
        &mut self,
        scope: DriveScope,
        link_id: LinkId,
        day: u64,
    ) -> Result<u32, DriveError> {
        let day = i64::try_from(day).map_err(|_| DriveError::new(DriveErrorCode::InvalidInput))?;
        let total: Option<i32> = self
            .tx
            .query_opt(
                "SELECT day_failures FROM link_pressure \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND link_id = $3 AND day = $4",
                &[&scope.tenant_id.0, &scope.workspace_id.0, &link_id.0, &day],
            )
            .map_err(map_pg_err)?
            .map(|row| row.get(0));
        u32::try_from(total.unwrap_or(0)).map_err(|_| corrupt())
    }

    fn blob_access_project(
        &mut self,
        scope: DriveScope,
        item_id: ItemId,
        subject: &str,
        access: Option<&BlobAccess>,
    ) -> Result<(), DriveError> {
        let Some(access) = access else {
            self.tx
                .execute(
                    "UPDATE drive_access_grants SET revoked = true, updated_at = now() \
                      WHERE tenant_id = $1 AND workspace_id = $2 AND doc_id = $3 \
                        AND subject_id = $4 AND NOT revoked",
                    &[
                        &scope.tenant_id.0,
                        &scope.workspace_id.0,
                        &item_id.0,
                        &subject,
                    ],
                )
                .map_err(map_pg_err)?;
            return Ok(());
        };
        let generation = generation_param(access.generation)?;
        let expires = access.expires_at.map(secs);
        let role = access.role.as_str();
        // The row exists only for an item whose blob storage is servable (the SELECT
        // finds it): a Standard item only once its original left quarantine and Drive
        // committed it. A row revoked at this generation or a later one stays revoked. A
        // restore reconcile corrects the restored ACL from the revocation ledger, then
        // revokes the ledgered rows at the epoch it raised. Any later ACL change in the
        // workspace, for this subject or not, raises the epoch, and the corrected ACL
        // decides again.
        self.tx
            .execute(
                "INSERT INTO drive_access_grants \
                   (tenant_id, workspace_id, doc_id, subject_id, actor_id, role, view_only, \
                    generation, revoked, share_expires_at) \
                 SELECT d.tenant_id, d.workspace_id, d.doc_id, $4::text, $5::uuid, $6::text, \
                        $7::boolean, $8::bigint, false, to_timestamp($9::double precision) \
                   FROM drive_blob_authorizations d \
                  WHERE d.tenant_id = $1 AND d.workspace_id = $2 AND d.doc_id = $3 \
                    AND public.drive_blob_servable(d.tenant_id, d.workspace_id, d.doc_id, \
                                                   d.blob_id, d.storage_mac, \
                                                   d.watermarked_tile_blob_id, \
                                                   d.watermarked_tile_storage_mac) \
                 ON CONFLICT (tenant_id, workspace_id, doc_id, subject_id) DO UPDATE \
                    SET actor_id = EXCLUDED.actor_id, role = EXCLUDED.role, \
                        view_only = EXCLUDED.view_only, generation = EXCLUDED.generation, \
                        revoked = false, share_expires_at = EXCLUDED.share_expires_at, \
                        updated_at = now() \
                  WHERE NOT (drive_access_grants.revoked \
                             AND drive_access_grants.generation >= EXCLUDED.generation) \
                    AND (drive_access_grants.actor_id, drive_access_grants.role, \
                         drive_access_grants.view_only, drive_access_grants.generation, \
                         drive_access_grants.revoked, drive_access_grants.share_expires_at) \
                        IS DISTINCT FROM \
                        (EXCLUDED.actor_id, EXCLUDED.role, EXCLUDED.view_only, \
                         EXCLUDED.generation, false, EXCLUDED.share_expires_at)",
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &item_id.0,
                    &subject,
                    &access.actor,
                    &role,
                    &access.view_only,
                    &generation,
                    &expires,
                ],
            )
            .map_err(map_pg_err)?;
        Ok(())
    }

    fn audit_chain_append(
        &mut self,
        scope: DriveScope,
        event_code: &str,
        actor: Option<ActorId>,
        item_id: Option<ItemId>,
        now: UnixTime,
    ) -> Result<(), DriveError> {
        let epoch: i64 = self
            .tx
            .query_one(
                "SELECT acl_epoch FROM workspaces WHERE tenant_id = $1 AND workspace_id = $2",
                &[&scope.tenant_id.0, &scope.workspace_id.0],
            )
            .map_err(map_pg_err)?
            .get(0);
        let rls = RlsScope {
            tenant_id: scope.tenant_id,
            workspace_id: scope.workspace_id,
            region: scope.region,
        };
        // A record about no one item, or by no account, carries the nil id.
        PgDriveStore::append_audit_tx(
            &mut self.tx,
            &AuditRecord {
                scope: &rls,
                doc_id: DocumentId(item_id.map_or_else(Uuid::nil, |item| item.0)),
                actor_id: actor.unwrap_or(ActorId(Uuid::nil())),
                event: event_code,
                generation: 0,
                epoch: u64::try_from(epoch).unwrap_or(0),
                now,
            },
        )
        .map_err(|_| DriveError::new(DriveErrorCode::Unavailable))
    }

    fn link_alert_claim(
        &mut self,
        scope: DriveScope,
        link_id: LinkId,
        day: u64,
    ) -> Result<bool, DriveError> {
        let day = i64::try_from(day).map_err(|_| DriveError::new(DriveErrorCode::InvalidInput))?;
        let claimed = self
            .tx
            .execute(
                "UPDATE link_pressure SET alerted_day = $4 \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND link_id = $3 \
                    AND alerted_day IS DISTINCT FROM $4",
                &[&scope.tenant_id.0, &scope.workspace_id.0, &link_id.0, &day],
            )
            .map_err(map_pg_err)?;
        Ok(claimed > 0)
    }

    fn link_lane_take(
        &mut self,
        scope: DriveScope,
        link_id: LinkId,
        minute: u64,
        limit: u32,
    ) -> Result<bool, DriveError> {
        let minute =
            i64::try_from(minute).map_err(|_| DriveError::new(DriveErrorCode::InvalidInput))?;
        let limit = i32::try_from(limit).unwrap_or(i32::MAX);
        // One statement: concurrent checks of the same link wait here for each other.
        let taken = self
            .tx
            .execute(
                "UPDATE link_pressure \
                    SET lane_checks = CASE WHEN lane_minute = $4 THEN lane_checks + 1 ELSE 1 END, \
                        lane_minute = $4 \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND link_id = $3 \
                    AND (lane_minute <> $4 OR lane_checks < $5)",
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &link_id.0,
                    &minute,
                    &limit,
                ],
            )
            .map_err(map_pg_err)?;
        Ok(taken > 0)
    }

    fn link_counters_purge(
        &mut self,
        scope: DriveScope,
        before_day: u64,
        now: UnixTime,
    ) -> Result<u64, DriveError> {
        let before_day =
            i64::try_from(before_day).map_err(|_| DriveError::new(DriveErrorCode::InvalidInput))?;
        let sources = self
            .tx
            .execute(
                "DELETE FROM link_failures \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND day < $3 \
                    AND (blocked_until IS NULL OR blocked_until <= to_timestamp($4::float8))",
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &before_day,
                    &secs(now),
                ],
            )
            .map_err(map_pg_err)?;
        let links = self
            .tx
            .execute(
                "DELETE FROM link_pressure \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND day < $3",
                &[&scope.tenant_id.0, &scope.workspace_id.0, &before_day],
            )
            .map_err(map_pg_err)?;
        Ok(sources + links)
    }
}

/// Proof that a pooled connection is a locator connection: its login is `NOINHERIT`,
/// unprivileged, owns nothing and is a member of only `maktab_drive_locator`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct VerifiedLocator(());

/// Verify a locator connection once, before it joins the pool.
pub fn verify_locator_login(client: &mut Client) -> Result<VerifiedLocator, DriveError> {
    let ok: bool = client
        .query_one(VERIFY_RUNTIME_LOGIN_SQL, &[&DRIVE_LOCATOR_SERVICE_ROLE])
        .map_err(map_pg_err)?
        .get(0);
    if !ok {
        return Err(DriveError::new(DriveErrorCode::Forbidden));
    }
    Ok(VerifiedLocator(()))
}

fn hex(mac: &Mac32) -> String {
    use core::fmt::Write;
    let mut out = String::with_capacity(64);
    for byte in mac.as_bytes() {
        // Writing to a String cannot fail.
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// Routing lookups on the dedicated locator connection.
pub struct PgShareLocator<'a> {
    client: &'a mut Client,
}

impl<'a> PgShareLocator<'a> {
    pub fn new(client: &'a mut Client, _verified: &VerifiedLocator) -> Self {
        Self { client }
    }

    /// One read-only transaction: re-verify the login, switch to the locator role, pin the
    /// search path, bind the digest and read the routing columns of the single row the
    /// digest policy exposes.
    fn lookup(
        &mut self,
        sql: &str,
        digest: &Mac32,
    ) -> Result<Option<(Uuid, Uuid, Uuid)>, DriveError> {
        let mut tx = self.client.transaction().map_err(map_pg_err)?;
        let ok: bool = tx
            .query_one(VERIFY_RUNTIME_LOGIN_SQL, &[&DRIVE_LOCATOR_SERVICE_ROLE])
            .map_err(map_pg_err)?
            .get(0);
        if !ok {
            return Err(DriveError::new(DriveErrorCode::Forbidden));
        }
        tx.batch_execute(SET_DRIVE_LOCATOR_ROLE_SQL)
            .map_err(map_pg_err)?;
        tx.query_one(PIN_DRIVE_SEARCH_PATH_SQL, &[])
            .map_err(map_pg_err)?;
        tx.query_one(SET_LOOKUP_SQL, &[&hex(digest)])
            .map_err(map_pg_err)?;
        let row = tx
            .query_opt(sql, &[&digest.as_bytes().as_slice()])
            .map_err(map_pg_err)?;
        tx.rollback().map_err(map_pg_err)?;
        Ok(row.map(|row| (row.get(0), row.get(1), row.get(2))))
    }
}

impl ShareLocator for PgShareLocator<'_> {
    fn find_link(
        &mut self,
        token_mac: &Mac32,
    ) -> Result<Option<(TenantId, WorkspaceId, LinkId)>, DriveError> {
        Ok(self
            .lookup(
                "SELECT tenant_id, workspace_id, link_id FROM share_links WHERE token_mac = $1",
                token_mac,
            )?
            .map(|(tenant, workspace, id)| (TenantId(tenant), WorkspaceId(workspace), LinkId(id))))
    }

    fn find_invite(
        &mut self,
        token_mac: &Mac32,
    ) -> Result<Option<(TenantId, WorkspaceId, InviteId)>, DriveError> {
        Ok(self
            .lookup(
                "SELECT tenant_id, workspace_id, invite_id FROM invites WHERE token_mac = $1",
                token_mac,
            )?
            .map(|(tenant, workspace, id)| {
                (TenantId(tenant), WorkspaceId(workspace), InviteId(id))
            }))
    }

    fn find_session(
        &mut self,
        session_mac: &Mac32,
    ) -> Result<Option<(TenantId, WorkspaceId, LinkId)>, DriveError> {
        Ok(self
            .lookup(
                "SELECT tenant_id, workspace_id, link_id FROM link_sessions \
                  WHERE session_mac = $1",
                session_mac,
            )?
            .map(|(tenant, workspace, id)| (TenantId(tenant), WorkspaceId(workspace), LinkId(id))))
    }
}
