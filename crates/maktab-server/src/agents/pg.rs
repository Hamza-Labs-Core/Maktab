//! Grants and journals in PostgreSQL (`migrations/0902_agent_grants.sql`).
//!
//! The rows of a journal show who changed which place and when. What was written, and what was
//! there before, is sealed with the workspace's key. A host stores the bytes of a document in
//! the same transaction as [`append_review`], so there is never one without the other.
use super::{
    grants::{AgentGrant, GrantChange, GrantStore, GrantedDocument, PauseReason},
    Reply,
};
use crate::drive::{
    acl::AclTxBackend,
    pg::{verify_runtime_login_role, PgDriveTx, VerifiedLogin},
    DriveDbRole,
};
use maktab_crypto::{blob::WorkspaceBlobKeys, sha256, SecureRandom};
use maktab_protocol::{
    agents::{
        AgentError, AgentErrorCode, AgentGrantMode, Commit, JournalStep, LoopPause, ReviewState,
    },
    auth::UnixTime,
    drive::{DriveScope, EventId, ItemId},
    ActorId, DocumentId, HomeRegion, TenantId, WorkspaceId,
};
use postgres::{Client, Row};
use serde::{Deserialize, Serialize};
use std::sync::Mutex;
use uuid::Uuid;
use zeroize::Zeroizing;

/// The database's own words may have values in them, so they stay here.
fn down<E>(_: E) -> AgentError {
    AgentErrorCode::Internal.into()
}

fn secs(at: UnixTime) -> f64 {
    at.secs() as f64
}

struct Conn {
    client: Client,
    verified: VerifiedLogin,
}

/// Grants of every workspace of one region. Row-level security shows each call only the
/// workspace it names.
pub struct PgGrants(Mutex<Conn>);

const COLUMNS: &str = "agent_id, owner_id, display_name, client_id, key_sha256, mode, \
     allow_create, create_folder_id, rate_per_minute, paused_reason, \
     extract(epoch FROM created_at)::bigint, extract(epoch FROM expires_at)::bigint, \
     extract(epoch FROM revoked_at)::bigint, extract(epoch FROM resumed_at)::bigint";

impl PgGrants {
    /// `client` must be a login of `maktab_drive_app` only.
    pub fn new(mut client: Client) -> Reply<Self> {
        let verified = verify_runtime_login_role(&mut client, DriveDbRole::App).map_err(down)?;
        Ok(Self(Mutex::new(Conn { client, verified })))
    }

    fn in_tx<T>(
        &self,
        scope: DriveScope,
        work: impl FnOnce(&mut PgDriveTx<'_>) -> Reply<T>,
    ) -> Reply<T> {
        let mut conn = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let Conn { client, verified } = &mut *conn;
        let mut tx = PgDriveTx::begin(client, verified, scope, false).map_err(down)?;
        // Dropping the transaction after an error rolls it back.
        let done = work(&mut tx)?;
        tx.commit().map_err(down)?;
        Ok(done)
    }
}

/// Grants of a workspace. `which` is fixed SQL about `$3`.
fn grants(
    tx: &mut PgDriveTx<'_>,
    scope: DriveScope,
    which: &'static str,
    id: ActorId,
) -> Reply<Vec<AgentGrant>> {
    let query = format!(
        "SELECT {COLUMNS} FROM agent_grants \
          WHERE tenant_id = $1 AND workspace_id = $2 AND {which}"
    );
    let rows = tx
        .raw()
        .query(
            query.as_str(),
            &[&scope.tenant_id.0, &scope.workspace_id.0, &id.0],
        )
        .map_err(down)?;
    rows.iter()
        .map(|row| {
            let agent = ActorId(row.get(0));
            let documents = documents(tx, scope, agent)?;
            grant(scope, row, documents)
        })
        .collect()
}

fn grant(scope: DriveScope, row: &Row, documents: Vec<GrantedDocument>) -> Reply<AgentGrant> {
    let key: Option<Vec<u8>> = row.get(4);
    let mode: &str = row.get(5);
    let paused: Option<&str> = row.get(9);
    let at = |column: usize| -> Option<UnixTime> {
        let secs: Option<i64> = row.get(column);
        secs.and_then(|secs| u64::try_from(secs).ok()).map(UnixTime)
    };
    Ok(AgentGrant {
        scope,
        agent_id: ActorId(row.get(0)),
        owner_id: ActorId(row.get(1)),
        display_name: row.get(2),
        client_id: row.get(3),
        key_sha256: key.map(<[u8; 32]>::try_from).transpose().map_err(down)?,
        mode: AgentGrantMode::from_code(mode).ok_or(AgentErrorCode::Internal)?,
        allow_create: row.get(6),
        create_folder_id: row.get(7),
        rate_per_minute: u32::try_from(row.get::<_, i32>(8)).map_err(down)?,
        paused: paused
            .map(|code| PauseReason::from_code(code).ok_or(AgentErrorCode::Internal))
            .transpose()?,
        created_at: at(10).ok_or(AgentErrorCode::Internal)?,
        expires_at: at(11).ok_or(AgentErrorCode::Internal)?,
        revoked_at: at(12),
        resumed_at: at(13),
        documents,
    })
}

fn documents(
    tx: &mut PgDriveTx<'_>,
    scope: DriveScope,
    agent: ActorId,
) -> Reply<Vec<GrantedDocument>> {
    let rows = tx
        .raw()
        .query(
            "SELECT doc_tenant_id, doc_workspace_id, doc_region, doc_id \
               FROM agent_grant_documents \
              WHERE tenant_id = $1 AND workspace_id = $2 AND agent_id = $3 \
              ORDER BY doc_tenant_id, doc_workspace_id, doc_id",
            &[&scope.tenant_id.0, &scope.workspace_id.0, &agent.0],
        )
        .map_err(down)?;
    let document = |row: &Row| -> Reply<GrantedDocument> {
        Ok(GrantedDocument {
            scope: DriveScope {
                tenant_id: TenantId(row.get(0)),
                workspace_id: WorkspaceId(row.get(1)),
                region: region(row.get(2)).ok_or(AgentErrorCode::Internal)?,
            },
            document: DocumentId(row.get(3)),
        })
    };
    rows.iter().map(document).collect()
}

fn region(code: &str) -> Option<HomeRegion> {
    let all = [
        HomeRegion::MeKsa,
        HomeRegion::Eu,
        HomeRegion::Us,
        HomeRegion::Ae,
    ];
    all.into_iter().find(|region| region.as_str() == code)
}

fn add_document(
    tx: &mut PgDriveTx<'_>,
    grant: &AgentGrant,
    document: GrantedDocument,
) -> Reply<()> {
    tx.raw()
        .execute(
            "INSERT INTO agent_grant_documents \
             (tenant_id, workspace_id, agent_id, doc_tenant_id, doc_workspace_id, doc_region, \
              doc_id) \
             VALUES ($1, $2, $3, $4, $5, $6, $7)",
            &[
                &grant.scope.tenant_id.0,
                &grant.scope.workspace_id.0,
                &grant.agent_id.0,
                &document.scope.tenant_id.0,
                &document.scope.workspace_id.0,
                &document.scope.region.as_str(),
                &document.document.0,
            ],
        )
        .map_err(down)?;
    Ok(())
}

/// Add the record of a change to the tenant's hash chain, as the last step of a transaction.
/// Its subject is the agent, not a document.
fn audit(
    tx: &mut PgDriveTx<'_>,
    grant: &AgentGrant,
    code: &'static str,
    now: UnixTime,
) -> Reply<()> {
    let subject = Some(ItemId(grant.agent_id.0));
    tx.audit_chain_append(grant.scope, code, Some(grant.owner_id), subject, now)
        .map_err(down)
}

impl GrantStore for PgGrants {
    fn insert(&self, grant: &AgentGrant, now: UnixTime) -> Reply<()> {
        self.in_tx(grant.scope, |tx| {
            let key: Option<&[u8]> = grant.key_sha256.as_ref().map(<[u8; 32]>::as_slice);
            let rate = i32::try_from(grant.rate_per_minute).map_err(down)?;
            tx.raw()
                .execute(
                    "INSERT INTO agent_grants \
                     (tenant_id, workspace_id, agent_id, owner_id, display_name, client_id, \
                      key_sha256, mode, allow_create, create_folder_id, rate_per_minute, \
                      created_at, expires_at) \
                     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, \
                             to_timestamp($12::double precision), \
                             to_timestamp($13::double precision))",
                    &[
                        &grant.scope.tenant_id.0,
                        &grant.scope.workspace_id.0,
                        &grant.agent_id.0,
                        &grant.owner_id.0,
                        &grant.display_name,
                        &grant.client_id,
                        &key,
                        &grant.mode.as_str(),
                        &grant.allow_create,
                        &grant.create_folder_id,
                        &rate,
                        &secs(grant.created_at),
                        &secs(grant.expires_at),
                    ],
                )
                .map_err(down)?;
            for document in &grant.documents {
                add_document(tx, grant, *document)?;
            }
            audit(tx, grant, "agent.grant.approved", now)
        })
    }

    fn find(&self, scope: DriveScope, agent: ActorId) -> Reply<Option<AgentGrant>> {
        self.in_tx(scope, |tx| {
            Ok(grants(tx, scope, "agent_id = $3", agent)?.pop())
        })
    }

    fn owned_by(&self, scope: DriveScope, owner: ActorId) -> Reply<Vec<AgentGrant>> {
        let own = "owner_id = $3 ORDER BY created_at, agent_id";
        self.in_tx(scope, |tx| grants(tx, scope, own, owner))
    }

    fn update(
        &self,
        scope: DriveScope,
        agent: ActorId,
        owner: Option<ActorId>,
        change: GrantChange,
        now: UnixTime,
    ) -> Reply<AgentGrant> {
        self.in_tx(scope, |tx| {
            let grant = grants(tx, scope, "agent_id = $3 FOR UPDATE", agent)?.pop();
            let grant = grant.filter(|g| owner.is_none_or(|owner| owner == g.owner_id));
            let grant = grant.ok_or(AgentErrorCode::NotFound)?;
            let Some(next) = change.applied(&grant, now)? else {
                return Ok(grant);
            };
            tx.raw()
                .execute(
                    "UPDATE agent_grants \
                        SET mode = $4, paused_reason = $5, \
                            expires_at = to_timestamp($6::double precision), \
                            revoked_at = to_timestamp($7::double precision), \
                            resumed_at = to_timestamp($8::double precision) \
                      WHERE tenant_id = $1 AND workspace_id = $2 AND agent_id = $3",
                    &[
                        &scope.tenant_id.0,
                        &scope.workspace_id.0,
                        &agent.0,
                        &next.mode.as_str(),
                        &next.paused.map(PauseReason::as_str),
                        &secs(next.expires_at),
                        &next.revoked_at.map(secs),
                        &next.resumed_at.map(secs),
                    ],
                )
                .map_err(down)?;
            if let GrantChange::Add(document) = change {
                add_document(tx, &next, document)?;
            }
            audit(tx, &next, change.audit_code(), now)?;
            Ok(next)
        })
    }
}

/// The sealed part of a journal row.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Payload {
    /// Without its `before`, which has a column of its own.
    step: JournalStep,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pause: Option<LoopPause>,
}

const PAYLOAD: &str = "agent.journal";
const BEFORE: &str = "agent.journal.before";

/// Binds sealed bytes to their row, so rows can't trade their content.
fn row_id(item: ItemId, lsn: u64) -> EventId {
    let mut row = item.0.as_bytes().to_vec();
    row.extend_from_slice(&lsn.to_be_bytes());
    let mut id = [0; 16];
    id.copy_from_slice(&sha256(&row)[..16]);
    EventId(Uuid::from_bytes(id))
}

fn number(lsn: u64) -> Reply<i64> {
    i64::try_from(lsn).map_err(down)
}

/// The record of a document, from its journal.
pub fn load_review(
    tx: &mut PgDriveTx<'_>,
    keys: &WorkspaceBlobKeys,
    item: ItemId,
) -> Reply<ReviewState> {
    let scope = tx.scoped().scope();
    let rows = tx
        .raw()
        .query(
            "SELECT lsn, payload_cipher, before_cipher FROM agent_change_journal \
              WHERE tenant_id = $1 AND workspace_id = $2 AND item_id = $3 ORDER BY lsn",
            &[&scope.tenant_id.0, &scope.workspace_id.0, &item.0],
        )
        .map_err(down)?;
    let mut state = ReviewState::default();
    for row in rows {
        let lsn = u64::try_from(row.get::<_, i64>(0)).map_err(down)?;
        let id = row_id(item, lsn);
        let payload = keys
            .open_outbox_payload(PAYLOAD, id, row.get(1))
            .map_err(down)?;
        let Payload { mut step, pause } = serde_json::from_slice(payload.expose()).map_err(down)?;
        if step.entry.lsn != lsn {
            return Err(AgentErrorCode::Internal.into());
        }
        if let Some(before) = row.get::<_, Option<&[u8]>>(2) {
            let before = keys.open_outbox_payload(BEFORE, id, before).map_err(down)?;
            let before = std::str::from_utf8(before.expose()).map_err(down)?;
            step.entry.before = Some(before.to_owned());
        }
        state.absorb(step);
        if pause.is_some() {
            state.pause = pause;
        }
    }
    Ok(state)
}

/// Add the entries of a commit to the journal of a document, after the entry `base`. This also
/// keeps what people changed, as steps without an agent.
///
/// Returns `false` when another change was faster. Then roll the transaction back.
pub fn append_review(
    tx: &mut PgDriveTx<'_>,
    keys: &WorkspaceBlobKeys,
    rng: &dyn SecureRandom,
    item: ItemId,
    base: u64,
    commit: &Commit,
) -> Reply<bool> {
    let scope = tx.scoped().scope();
    let last: i64 = tx
        .raw()
        .query_one(
            "SELECT coalesce(max(lsn), 0) FROM agent_change_journal \
              WHERE tenant_id = $1 AND workspace_id = $2 AND item_id = $3",
            &[&scope.tenant_id.0, &scope.workspace_id.0, &item.0],
        )
        .map_err(down)?
        .get(0);
    if last != number(base)? {
        return Ok(false);
    }
    let seal = |topic, id, plain: &[u8]| {
        let sealed = keys.seal_outbox_payload(rng, topic, id, plain);
        sealed.map_err(down)
    };
    let mut steps = commit.steps.iter().peekable();
    let mut expected = base;
    while let Some(step) = steps.next() {
        expected += 1;
        if step.entry.lsn != expected {
            return Err(AgentErrorCode::Internal.into());
        }
        let id = row_id(item, expected);
        let mut step = step.clone();
        let before = step.entry.before.take().map(Zeroizing::new);
        let before = before.map(|text| seal(BEFORE, id, text.as_bytes()));
        let before: Option<Vec<u8>> = before.transpose()?;
        let is_last = steps.peek().is_none();
        let payload = Payload {
            pause: commit.pause.clone().filter(|_| is_last),
            step,
        };
        let plain = Zeroizing::new(serde_json::to_vec(&payload).map_err(down)?);
        let sealed = seal(PAYLOAD, id, &plain)?;
        let entry = &payload.step.entry;
        let caused_by_lsn = entry.caused_by_lsn.map(number).transpose()?;
        let stored = tx
            .raw()
            .execute(
                "INSERT INTO agent_change_journal \
                 (tenant_id, workspace_id, item_id, lsn, actor_id, agent_id, action_group, kind, \
                  target_key, caused_by_lsn, caused_by_agent_id, payload_cipher, before_cipher, \
                  committed_at) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, \
                         to_timestamp($14::double precision)) \
                 ON CONFLICT DO NOTHING",
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &item.0,
                    &number(expected)?,
                    &entry.actor_id.0,
                    &entry.agent_id.map(|id| id.0),
                    &entry.action_group,
                    &entry.kind.as_str(),
                    &entry.target.to_string(),
                    &caused_by_lsn,
                    &entry.caused_by_agent_id.map(|id| id.0),
                    &sealed,
                    &before,
                    &secs(entry.at),
                ],
            )
            .map_err(down)?;
        if stored != 1 {
            return Ok(false);
        }
    }
    Ok(true)
}
