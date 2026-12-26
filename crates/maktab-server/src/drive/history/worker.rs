use super::super::pg::VerifiedLogin;
use super::*;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD as B64, Engine as _};
use std::time::Instant;

struct Job {
    pair: Pair,
    state: String,
    cipher: Option<Vec<u8>>,
    binding: Vec<u8>,
}
impl History<'_> {
    fn job(&self, tx: &mut PgDriveTx<'_>, a: &Access, id: Uuid) -> Result<Job> {
        if a.item.vault {
            return Err(Code::Forbidden.into());
        }
        let s = a.s;
        let r = tx
            .raw()
            .query_opt(
                SELECT_COMPARISONS,
                &[
                    &s.tenant_id.0,
                    &s.workspace_id.0,
                    &a.item.item_id.0,
                    &id,
                    &a.actor.0,
                    &a.epoch.0,
                    &a.item.doc_epoch.0,
                    &a.generation,
                    &a.policy,
                    &ALGORITHM,
                ],
            )
            .map_err(map_pg_err)?
            .ok_or(Code::NotFound)?;
        let pair = Pair {
            base: VersionId(r.get(0)),
            target: VersionId(r.get(1)),
        };
        self.read(tx, a, pair.base)?;
        self.read(tx, a, pair.target)?;
        let binding = encode(&(
            s,
            a.actor,
            a.item.item_id,
            id,
            pair,
            a.epoch,
            a.item.doc_epoch,
            a.generation,
            a.policy,
            ALGORITHM,
        ))?;
        Ok(Job {
            pair,
            state: r.get(2),
            cipher: r.get(3),
            binding,
        })
    }
    /// Called from the regional outbox consumer after opening the authenticated reference.
    pub fn compute(
        &self,
        client: &mut postgres::Client,
        login: &VerifiedLogin,
        s: DriveScope,
        reference: (ActorId, ItemId, Uuid),
    ) -> Result<()> {
        let (actor, i, id) = reference;
        let started = Instant::now();
        let mut tx = PgDriveTx::begin_as(client, login, s, actor)?;
        let a = self.access(&mut tx, actor, i, false, false)?;
        let j = self.job(&mut tx, &a, id)?;
        if j.state != "queued" {
            return tx.commit();
        }
        let base = self.read(&mut tx, &a, j.pair.base)?;
        let target = self.read(&mut tx, &a, j.pair.target)?;
        tx.commit()?;
        let result = (|| -> Result<Report> {
            if j.pair.base == j.pair.target {
                return Ok(Report::default());
            }
            let left = self.adapter.projection(s, actor, &base, a.policy)?;
            let right = self.adapter.projection(s, actor, &target, a.policy)?;
            let report = compare(j.pair, &left, &right, 10_000);
            if started.elapsed().as_secs() >= 10 {
                return Ok(Report {
                    incomplete: true,
                    ..Default::default()
                });
            }
            Ok(report)
        })();
        let mut tx = PgDriveTx::begin_as(client, login, s, actor)?;
        let fresh = self.access(&mut tx, actor, i, false, false)?;
        let current = self.job(&mut tx, &fresh, id)?;
        if current.binding != j.binding {
            return Err(Code::Forbidden.into());
        }
        if current.state != "queued" {
            return tx.commit();
        }
        let (state, cipher, count) = match result {
            Ok(report) => {
                let bytes = encode(&(&j.binding, &report))?;
                let cipher = self
                    .keys
                    .seal_outbox_payload(self.rng, "history.result", EventId(id), &bytes)
                    .map_err(unavailable)?;
                ("ready", Some(cipher), report.hunks.len())
            }
            Err(_) => ("failed", None, 0),
        };
        if tx
            .raw()
            .execute(
                UPDATE_COMPARISONS,
                &[
                    &s.tenant_id.0,
                    &s.workspace_id.0,
                    &i.0,
                    &id,
                    &state,
                    &cipher,
                ],
            )
            .map_err(map_pg_err)?
            != 1
        {
            return Err(Code::NotFound.into());
        }
        tx.commit()?;
        tracing::info!(name:"diff.compute",tenant_id=%s.tenant_id.0,workspace_id=%s.workspace_id.0,region=?s.region,doc_id=%i.0,hunk_count=count,outcome=state,latency_ms=started.elapsed().as_millis() as u64);
        Ok(())
    }
    fn cursor(&self, binding: &[u8], offset: u32) -> String {
        let mac = self
            .keys
            .compute_request_mac("history.page", &[binding, &offset.to_be_bytes()]);
        B64.encode([&offset.to_be_bytes()[..], &mac.as_bytes()[..]].concat())
    }
    pub(super) fn page(
        &self,
        tx: &mut PgDriveTx<'_>,
        a: &Access,
        id: Uuid,
        cursor: Option<String>,
    ) -> Result<Vec<u8>> {
        let j = self.job(tx, a, id)?;
        let offset = if let Some(token) = cursor {
            let raw = B64.decode(&token).map_err(|_| Code::InvalidInput)?;
            if raw.len() != 36 {
                return Err(Code::InvalidInput.into());
            }
            let n = u32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]]);
            if self.cursor(&j.binding, n) != token {
                return Err(Code::InvalidInput.into());
            }
            n as usize
        } else {
            0
        };
        let Some(cipher) = j.cipher else {
            return encode(&json!({"state":j.state,"comparison":id}));
        };
        let plain = self
            .keys
            .open_outbox_payload("history.result", EventId(id), &cipher)
            .map_err(unavailable)?;
        let (binding, report): (Vec<u8>, Report) =
            serde_json::from_slice(plain.expose()).map_err(unavailable)?;
        if binding != j.binding {
            return Err(Code::Forbidden.into());
        }
        let total = report.hunks.len();
        if offset > total {
            return Err(Code::InvalidInput.into());
        }
        let next = (offset + 100 < total).then(|| self.cursor(&binding, (offset + 100) as u32));
        encode(&Page {
            comparison: id,
            pair: j.pair,
            total,
            incomplete: report.incomplete,
            hunks: report.hunks.into_iter().skip(offset).take(100).collect(),
            next,
        })
    }
    pub fn expire(&self, mut tx: PgDriveTx<'_>) -> Result<u64> {
        let s = tx.scoped().scope();
        tx.lock_workspace(s)?;
        let n = tx
            .raw()
            .execute(EXPIRE_COMPARISONS, &[&s.tenant_id.0, &s.workspace_id.0])
            .map_err(map_pg_err)?;
        tx.commit()?;
        Ok(n)
    }
}

const SELECT_COMPARISONS: &str = "SELECT base_id,target_id,state,result_cipher FROM comparisons
    WHERE tenant_id=$1
    AND workspace_id=$2
    AND item_id=$3
    AND comparison_id=$4
    AND actor_id=$5
    AND acl_epoch=$6
    AND doc_epoch=$7
    AND restore_generation=$8
    AND policy_revision=$9
    AND algorithm_rev=$10
    AND expires_at>clock_timestamp()";
const UPDATE_COMPARISONS: &str = "UPDATE comparisons
    SET state=$5,result_cipher=$6
    WHERE tenant_id=$1
    AND workspace_id=$2
    AND item_id=$3
    AND comparison_id=$4
    AND state='queued'
    AND expires_at>clock_timestamp()";
const EXPIRE_COMPARISONS: &str = "DELETE FROM comparisons
    WHERE tenant_id=$1
    AND workspace_id=$2
    AND expires_at<=clock_timestamp()";
