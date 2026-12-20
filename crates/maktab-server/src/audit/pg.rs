//! The audit chain on PostgreSQL (`migrations/0605_quarantine_audit.sql`).
//!
//! Appends go through `audit_append` as the Drive request role: the database locks the
//! head, allocates the sequence, stamps its own clock, encodes the record and hashes it.
//! The region is the one the transaction is bound to. Reads and checkpoints use a second
//! login that may only become `maktab_audit_signer`, which sees the chains of the bound
//! region and nothing else. Neither role can insert, update or delete an audit row.
//!
//! Both logins are verified like every Drive login and run the Drive transaction
//! preamble: `SET LOCAL ROLE`, a pinned `search_path` and parameterized `maktab.*`
//! settings.

use super::chain::{Appended, AuditError, AuditStore, StoredEntry};
use crate::drive::pg::{begin_scoped, verify_runtime_login_role, VerifiedLogin};
use crate::drive::{DriveDbRole, DriveError};
use maktab_crypto::audit::entry_hash;
use maktab_protocol::audit::{
    AuditEntryInput, AuditEventCode, AuditHead, AuditOutcome, AuditRecord, Checkpoint,
    AUDIT_POLICY_VER, PRE_AUTH_TENANT,
};
use maktab_protocol::drive::DriveScope;
use maktab_protocol::{HomeRegion, OperationId, TenantId, WorkspaceId};
use postgres::{Client, Row, Transaction};
use std::sync::{Mutex, MutexGuard};
use uuid::Uuid;

struct Conn {
    client: Client,
    verified: VerifiedLogin,
}

/// Regional audit store backed by PostgreSQL.
pub struct PgAuditStore {
    writer: Mutex<Conn>,
    signer: Mutex<Conn>,
}

fn down<E>(_: E) -> AuditError {
    AuditError::Unavailable
}

fn hash32(bytes: Vec<u8>) -> Result<[u8; 32], AuditError> {
    <[u8; 32]>::try_from(bytes.as_slice()).map_err(down)
}

fn unsigned(value: i64) -> Result<u64, AuditError> {
    u64::try_from(value).map_err(down)
}

fn signed(value: u64) -> Result<i64, AuditError> {
    i64::try_from(value).map_err(down)
}

/// A scope that binds the region and the tenant. Audit rows have no workspace.
fn scope(region: HomeRegion, tenant: TenantId) -> DriveScope {
    DriveScope {
        tenant_id: tenant,
        workspace_id: WorkspaceId(Uuid::nil()),
        region,
    }
}

fn begin<'a>(
    conn: &'a mut Conn,
    region: HomeRegion,
    tenant: TenantId,
) -> Result<Transaction<'a>, AuditError> {
    let verified = conn.verified;
    begin_scoped(&mut conn.client, &verified, scope(region, tenant), None).map_err(down)
}

fn stored(region: HomeRegion, tenant: TenantId, row: &Row) -> Result<StoredEntry, AuditError> {
    let event: String = row.get(4);
    let outcome: String = row.get(6);
    let policy_ver: i32 = row.get(7);
    Ok(StoredEntry {
        record: AuditRecord {
            region,
            tenant,
            seq: unsigned(row.get(0))?,
            prev_hash: hash32(row.get(1))?,
            time_ms: unsigned(row.get(2))?,
            actor_id: row.get(3),
            event: AuditEventCode::from_code(&event).ok_or(AuditError::Unavailable)?,
            target_id: row.get(5),
            outcome: AuditOutcome::from_code(&outcome).ok_or(AuditError::Unavailable)?,
            policy_ver: u32::try_from(policy_ver).map_err(down)?,
            op_id: OperationId(row.get(8)),
        },
        entry_hash: hash32(row.get(9))?,
    })
}

impl PgAuditStore {
    /// `writer` must be a login of `maktab_drive_app` only and `signer` a login of
    /// `maktab_audit_signer` only; both are verified here and again in every
    /// transaction.
    pub fn new(mut writer: Client, mut signer: Client) -> Result<Self, DriveError> {
        let writer_login = verify_runtime_login_role(&mut writer, DriveDbRole::App)?;
        let signer_login = verify_runtime_login_role(&mut signer, DriveDbRole::AuditSigner)?;
        Ok(Self {
            writer: Mutex::new(Conn {
                client: writer,
                verified: writer_login,
            }),
            signer: Mutex::new(Conn {
                client: signer,
                verified: signer_login,
            }),
        })
    }

    fn writer(&self) -> MutexGuard<'_, Conn> {
        self.writer
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn signer(&self) -> MutexGuard<'_, Conn> {
        self.signer
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl AuditStore for PgAuditStore {
    /// `time_ms` is not used: the database stamps the record with its own clock, after
    /// it has locked the head.
    fn append(
        &self,
        region: HomeRegion,
        input: &AuditEntryInput,
        _time_ms: u64,
    ) -> Result<Appended, AuditError> {
        let mut conn = self.writer();
        let mut tx = begin(&mut conn, region, input.tenant)?;
        let policy_ver = i32::try_from(AUDIT_POLICY_VER).map_err(down)?;
        let row = tx
            .query_one(
                "SELECT o_seq, o_prev_hash, o_time_ms, o_entry_hash, o_is_new \
                   FROM public.audit_append($1, $2, $3, $4, $5, $6, $7)",
                &[
                    &input.tenant.0,
                    &input.actor_id,
                    &input.event.as_str(),
                    &input.target_id,
                    &input.outcome.as_str(),
                    &policy_ver,
                    &input.op_id.0,
                ],
            )
            .map_err(down)?;
        tx.commit().map_err(down)?;
        let record = AuditRecord {
            region,
            tenant: input.tenant,
            seq: unsigned(row.get(0))?,
            prev_hash: hash32(row.get(1))?,
            time_ms: unsigned(row.get(2))?,
            actor_id: input.actor_id,
            event: input.event,
            target_id: input.target_id,
            outcome: input.outcome,
            policy_ver: AUDIT_POLICY_VER,
            op_id: input.op_id,
        };
        let entry = StoredEntry {
            record,
            entry_hash: hash32(row.get(3))?,
        };
        let is_new: bool = row.get(4);
        if !is_new {
            return Ok(Appended::Duplicate(entry));
        }
        // The database and this service must agree on the encoding of a record.
        if entry_hash(&record) != entry.entry_hash {
            return Err(AuditError::Unavailable);
        }
        Ok(Appended::New(entry))
    }

    fn head(&self, region: HomeRegion, tenant: TenantId) -> Result<AuditHead, AuditError> {
        let mut conn = self.signer();
        let mut tx = begin(&mut conn, region, tenant)?;
        let row = tx
            .query_opt(
                "SELECT seq, hash FROM audit_head WHERE region = $1 AND tenant_id = $2",
                &[&region.as_str(), &tenant.0],
            )
            .map_err(down)?;
        tx.commit().map_err(down)?;
        match row {
            Some(row) => Ok(AuditHead {
                seq: unsigned(row.get(0))?,
                hash: hash32(row.get(1))?,
            }),
            None => Ok(AuditHead::GENESIS),
        }
    }

    fn entries(
        &self,
        region: HomeRegion,
        tenant: TenantId,
        after: u64,
        limit: usize,
    ) -> Result<Vec<StoredEntry>, AuditError> {
        let mut conn = self.signer();
        let mut tx = begin(&mut conn, region, tenant)?;
        let rows = tx
            .query(
                "SELECT seq, prev_hash, time_ms, actor_id, event_code, target_id, outcome, \
                        policy_ver, op_id, entry_hash \
                   FROM audit_entries \
                  WHERE region = $1 AND tenant_id = $2 AND seq > $3 \
                  ORDER BY seq \
                  LIMIT $4",
                &[
                    &region.as_str(),
                    &tenant.0,
                    &signed(after)?,
                    &i64::try_from(limit).unwrap_or(i64::MAX),
                ],
            )
            .map_err(down)?;
        tx.commit().map_err(down)?;
        rows.iter().map(|row| stored(region, tenant, row)).collect()
    }

    fn tenants(&self, region: HomeRegion) -> Result<Vec<TenantId>, AuditError> {
        let mut conn = self.signer();
        let mut tx = begin(&mut conn, region, PRE_AUTH_TENANT)?;
        let rows = tx
            .query(
                "SELECT tenant_id FROM audit_head WHERE region = $1",
                &[&region.as_str()],
            )
            .map_err(down)?;
        tx.commit().map_err(down)?;
        let mut tenants: Vec<TenantId> = rows.iter().map(|row| TenantId(row.get(0))).collect();
        if !tenants.contains(&PRE_AUTH_TENANT) {
            tenants.push(PRE_AUTH_TENANT);
        }
        tenants.sort_by_key(|tenant| tenant.0);
        Ok(tenants)
    }

    fn started_ms(&self, region: HomeRegion, tenant: TenantId) -> Result<Option<u64>, AuditError> {
        let mut conn = self.signer();
        let mut tx = begin(&mut conn, region, tenant)?;
        let first: Option<i64> = tx
            .query_one(
                "SELECT min(time_ms) FROM audit_entries WHERE region = $1 AND tenant_id = $2",
                &[&region.as_str(), &tenant.0],
            )
            .map_err(down)?
            .get(0);
        tx.commit().map_err(down)?;
        first.map(unsigned).transpose()
    }

    /// The archive object is named after the region, the tenant and the sequence number,
    /// so a checkpoint can only name an object of its own region.
    fn put_checkpoint(&self, checkpoint: Checkpoint) -> Result<(), AuditError> {
        let mut conn = self.signer();
        let mut tx = begin(&mut conn, checkpoint.region, checkpoint.tenant)?;
        let hash: &[u8] = &checkpoint.hash;
        let archive_ref = format!(
            "worm://{}/{}/{}",
            checkpoint.region.as_str(),
            checkpoint.tenant.0,
            checkpoint.seq
        );
        tx.execute(
            "SELECT public.audit_record_checkpoint($1, $2, $3, $4, $5, $6, $7)",
            &[
                &checkpoint.tenant.0,
                &signed(checkpoint.seq)?,
                &hash,
                &signed(checkpoint.at_ms)?,
                &checkpoint.kid,
                &checkpoint.signature,
                &archive_ref,
            ],
        )
        .map_err(down)?;
        tx.commit().map_err(down)
    }

    fn checkpoints(
        &self,
        region: HomeRegion,
        tenant: TenantId,
    ) -> Result<Vec<Checkpoint>, AuditError> {
        let mut conn = self.signer();
        let mut tx = begin(&mut conn, region, tenant)?;
        let rows = tx
            .query(
                "SELECT seq, hash, at_ms, kid, signature \
                   FROM audit_checkpoints \
                  WHERE region = $1 AND tenant_id = $2 \
                  ORDER BY at_ms, seq",
                &[&region.as_str(), &tenant.0],
            )
            .map_err(down)?;
        tx.commit().map_err(down)?;
        rows.iter()
            .map(|row| {
                Ok(Checkpoint {
                    region,
                    tenant,
                    seq: unsigned(row.get(0))?,
                    hash: hash32(row.get(1))?,
                    at_ms: unsigned(row.get(2))?,
                    kid: row.get(3),
                    signature: row.get(4),
                })
            })
            .collect()
    }
}
