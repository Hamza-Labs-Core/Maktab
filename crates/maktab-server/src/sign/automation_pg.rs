//! All operations require a transaction scoped to one tenant/workspace/region
//! as maktab_app. Roll back on any error. Callbacks persist the ordinary
//! envelope, event and invitation outbox on this same transaction.
use maktab_sign_service::{automation::command, webhooks::Outcome, Hash};
use postgres::Transaction;
use uuid::Uuid;
type Result<T> = std::result::Result<T, postgres::Error>;

/// The verifier consumes a fresh challenge, verifies contact ownership,
/// checks allowed input roles and domains against the pinned policy, and
/// derives region-keyed address and client MACs. No raw contact is persisted.
pub trait Challenge {
    fn verify(
        &self,
        form: Uuid,
        policy: Uuid,
        input: &super::automation::Start,
    ) -> Option<Verified>;
}
pub struct Verified {
    pub contact_mac: Hash,
    pub client_mac: Hash,
    pub input_ref: Uuid,
}
pub struct Start {
    pub form: Uuid,

    pub workspace_limit: i64,
    pub address_limit: i64,
    pub client_limit: i64,
}
impl Start {
    /// The caller always returns the same pending representation.
    pub fn reserve(
        &self,
        tx: &mut Transaction<'_>,
        input: &super::automation::Start,
        verifier: &dyn Challenge,
        create: impl FnOnce(&mut Transaction<'_>, Uuid, i64, Uuid) -> Result<Uuid>,
    ) -> Result<()> {
        let Some(row)=tx.query_opt("SELECT policy_ref FROM sign_powerform WHERE id=$1 AND NOT revoked AND expires_at>clock_timestamp()",&[&self.form])? else{return Ok(())};
        let policy: Uuid = row.get(0);
        let Some(verified) = verifier.verify(self.form, policy, input) else {
            return Ok(());
        };
        tx.query_one("SELECT pg_advisory_xact_lock(hashtextextended(current_setting('maktab.workspace_id'),806))",&[])?;
        let form=tx.query_opt("SELECT template_id,version FROM sign_powerform WHERE id=$1 AND NOT revoked AND remaining>0 AND policy_ref=$2 AND expires_at>clock_timestamp() FOR UPDATE",&[&self.form,&policy])?;
        let Some(form) = form else { return Ok(()) };
        let allowed:bool=tx.query_one("SELECT NOT EXISTS(SELECT FROM sign_form_start WHERE form_id=$1 AND contact_mac=$2) AND count(*)<$4::bigint AND count(*) FILTER(WHERE contact_mac=$2)<$5::bigint AND count(*) FILTER(WHERE client_mac=$3)<$6::bigint FROM sign_form_start WHERE started_at>now()-interval '1 day'",&[&self.form,&&verified.contact_mac[..],&&verified.client_mac[..],&self.workspace_limit,&self.address_limit,&self.client_limit])?.get(0);
        tracing::info!(name:"form.start",allowed);
        if !allowed {
            return Ok(());
        }
        let envelope = create(tx, form.get(0), form.get(1), verified.input_ref)?;
        tx.execute("INSERT INTO sign_form_start (tenant_id,workspace_id,region,form_id,contact_mac,client_mac,envelope_id) SELECT tenant_id,workspace_id,region,id,$2,$3,$4 FROM sign_powerform WHERE id=$1",&[&self.form,&&verified.contact_mac[..],&&verified.client_mac[..],&envelope])?;
        tx.execute(
            "UPDATE sign_powerform SET remaining=remaining-1 WHERE id=$1",
            &[&self.form],
        )?;
        Ok(())
    }
}
/// Validate every requested row under the pinned job lock.
pub fn dispatch(
    tx: &mut Transaction<'_>,
    job: Uuid,
    owner: Uuid,
    preview: Hash,
    selection: Hash,
    rows: &[i32],
    retry: bool,
) -> Result<bool> {
    let existing=tx.query_opt("SELECT selection_sha FROM sign_bulk_job WHERE id=$1 AND owner_id=$2 AND preview_sha=$3 AND expires_at>now() FOR UPDATE",&[&job,&owner,&&preview[..]])?;
    let Some(existing) = existing else {
        return Ok(false);
    };
    let pinned: Option<Vec<u8>> = existing.get(0);
    if !retry && pinned.is_some() {
        if pinned.as_deref() != Some(selection.as_slice()) {
            return Ok(false);
        }
        tx.execute("UPDATE sign_bulk_job SET paused=false WHERE id=$1", &[&job])?;
        return Ok(true);
    }
    if retry && pinned.is_none() {
        return Ok(false);
    }
    let from = if retry { "failed" } else { "valid" };
    let count: i64 = tx
        .query_one(
            "SELECT count(*) FROM sign_bulk_row WHERE job_id=$1 AND state=$2 AND row_no=ANY($3)",
            &[&job, &from, &rows],
        )?
        .get(0);
    if count == 0 || count as usize != rows.len() {
        return Ok(false);
    }
    tx.execute("UPDATE sign_bulk_job SET selection_sha=coalesce(selection_sha,$2),paused=false WHERE id=$1",&[&job,&&selection[..]])?;
    tx.execute(
        "UPDATE sign_bulk_row SET state='queued' WHERE job_id=$1 AND state=$2 AND row_no=ANY($3)",
        &[&job, &from, &rows],
    )?;
    tracing::info!(name:"bulk.dispatch",count=count as u64,retry);
    Ok(true)
}
pub enum Send {
    Committed(Uuid),
    Quota,
    Failed,
}
pub struct Claim {
    pub template: Uuid,
    pub version: i64,
    pub input: Uuid,
    pub policy: Uuid,
    pub command: Uuid,
}
pub fn fan_out(
    tx: &mut Transaction<'_>,
    job: Uuid,
    send: impl FnOnce(&mut Transaction<'_>, Claim) -> Result<Send>,
) -> Result<bool> {
    let row=tx.query_opt("SELECT r.row_no,r.input_ref,j.template_id,j.version,j.policy_ref FROM sign_bulk_row r JOIN sign_bulk_job j ON (j.tenant_id,j.workspace_id,j.region,j.id)=(r.tenant_id,r.workspace_id,r.region,r.job_id) WHERE j.id=$1 AND NOT j.paused AND j.expires_at>now() AND j.selection_sha IS NOT NULL AND r.state='queued' ORDER BY row_no LIMIT 1 FOR UPDATE OF r SKIP LOCKED",&[&job])?;
    let Some(row) = row else { return Ok(false) };
    let n: i32 = row.get(0);
    let mut save = tx.transaction()?;
    let result = send(
        &mut save,
        Claim {
            template: row.get(2),
            version: row.get(3),
            input: row.get(1),
            policy: row.get(4),
            command: command(job, n as u32),
        },
    )?;
    let (state, id) = match result {
        Send::Quota => {
            save.rollback()?;
            tx.execute("UPDATE sign_bulk_job SET paused=true WHERE id=$1", &[&job])?;
            return Ok(false);
        }
        Send::Failed => {
            save.rollback()?;
            ("failed", None)
        }
        Send::Committed(id) => {
            save.commit()?;
            ("sent", Some(id))
        }
    };
    tx.execute("UPDATE sign_bulk_row SET state=$3,envelope_id=$4,attempts=attempts+1 WHERE job_id=$1 AND row_no=$2",&[&job,&n,&state,&id])?;
    Ok(true)
}
pub fn receive(tx: &mut Transaction<'_>, subscription: Uuid, event: Uuid) -> Result<bool> {
    Ok(tx.execute("INSERT INTO sign_received SELECT tenant_id,workspace_id,region,id,$2 FROM sign_subscription WHERE id=$1 ON CONFLICT DO NOTHING",&[&subscription,&event])?==1)
}
pub fn replay(
    tx: &mut Transaction<'_>,
    delivery: Uuid,
    actor: Uuid,
    key: Uuid,
    reason: Uuid,
) -> Result<bool> {
    Ok(tx.execute("WITH d AS (UPDATE sign_delivery SET fence=fence+1,attempts=0,state='queued',due_at=now() WHERE id=$1 AND state IN ('dead','delivered') RETURNING *) INSERT INTO sign_replay (tenant_id,workspace_id,region,id,delivery_id,actor,reason_ref) SELECT tenant_id,workspace_id,region,$2,id,$3,$4 FROM d",&[&delivery,&key,&actor,&reason])?==1)
}
pub struct Lease {
    pub id: Uuid,
    pub subscription: Uuid,
    pub body: Uuid,
    pub attempt: i32,
    pub fence: i64,
}
/// The fence advances even when an administrator resets the retry budget.
pub fn lease(tx: &mut Transaction<'_>) -> Result<Option<Lease>> {
    tx.execute("UPDATE sign_delivery SET state='dead' WHERE state='queued' AND due_at<=now() AND attempts>=8",&[])?;
    let row=tx.query_opt("UPDATE sign_delivery SET fence=fence+1,attempts=attempts+1,due_at=now()+interval '2 minutes' WHERE id=(SELECT id FROM sign_delivery WHERE state='queued' AND due_at<=now() ORDER BY due_at LIMIT 1 FOR UPDATE SKIP LOCKED) RETURNING id,subscription_id,body_ref,attempts,fence",&[])?;
    Ok(row.map(|r| Lease {
        id: r.get(0),
        subscription: r.get(1),
        body: r.get(2),
        attempt: r.get(3),
        fence: r.get(4),
    }))
}
pub fn finish(tx: &mut Transaction<'_>, lease: &Lease, result: Outcome) -> Result<bool> {
    let (state, delay) = match result {
        Outcome::Delivered => ("delivered", 0),
        Outcome::Dead => ("dead", 0),
        Outcome::Retry(s) => ("queued", s),
    };
    Ok(tx.execute("UPDATE sign_delivery SET state=$3,due_at=now()+make_interval(secs=>$4) WHERE id=$1 AND fence=$2 AND state='queued'",&[&lease.id,&lease.fence,&state,&(delay as f64)])?==1)
}

/// Host supplies the authenticated actor, scoped transaction and fresh opaque
/// encrypted response reference. On conflict no operation runs.
pub enum Receipt {
    New,
    Repeat(Uuid),
    Conflict,
}
pub fn begin(
    tx: &mut Transaction<'_>,
    actor: Uuid,
    route: &str,
    request: &super::automation::Request,
    response: Uuid,
) -> Result<Receipt> {
    let key = request.key;
    let inserted=tx.execute("INSERT INTO sign_automation_receipt VALUES (current_setting('maktab.tenant_id')::uuid,current_setting('maktab.workspace_id')::uuid,current_setting('maktab.region'),$1,$2,$3,$4,$5) ON CONFLICT DO NOTHING",&[&actor,&route,&key,&&request.digest[..],&response])?;
    if inserted == 1 {
        return Ok(Receipt::New);
    }
    let r=tx.query_one("SELECT digest,response_ref FROM sign_automation_receipt WHERE actor=$1 AND route=$2 AND command_key=$3",&[&actor,&route,&key])?;
    Ok(if r.get::<_, Vec<u8>>(0) == request.digest {
        Receipt::Repeat(r.get(1))
    } else {
        Receipt::Conflict
    })
}
pub fn draft(tx: &mut Transaction<'_>, actor: Uuid, id: Uuid, manifest: Uuid) -> Result<()> {
    tx.execute("INSERT INTO sign_template VALUES (current_setting('maktab.tenant_id')::uuid,current_setting('maktab.workspace_id')::uuid,current_setting('maktab.region'),$1,$2,1,$3)",&[&id,&actor,&manifest])?;
    Ok(())
}
pub fn edit(
    tx: &mut Transaction<'_>,
    actor: Uuid,
    id: Uuid,
    revision: i64,
    manifest: Uuid,
) -> Result<bool> {
    Ok(tx.execute("UPDATE sign_template SET draft_ref=$4,draft_version=draft_version+1 WHERE id=$1 AND owner_id=$2 AND draft_version=$3",&[&id,&actor,&revision,&manifest])?==1)
}
pub fn publish(
    tx: &mut Transaction<'_>,
    actor: Uuid,
    id: Uuid,
    revision: i64,
    digest: Hash,
) -> Result<bool> {
    Ok(tx.execute("INSERT INTO sign_template_version SELECT tenant_id,workspace_id,region,id,draft_version,draft_ref,$4 FROM sign_template WHERE id=$1 AND owner_id=$2 AND draft_version=$3 FOR UPDATE ON CONFLICT DO NOTHING",&[&id,&actor,&revision,&&digest[..]])?==1)
}
pub struct Job {
    pub id: Uuid,
    pub owner: Uuid,
    pub template: Uuid,
    pub version: i64,
    pub policy: Uuid,
    pub digest: Hash,
    pub expires: i64,
}
impl Job {
    /// Each input is an encrypted regional reference. No send/outbox writes.
    pub fn preview(&self, tx: &mut Transaction<'_>, inputs: &[(i32, Uuid, bool)]) -> Result<()> {
        tx.execute("INSERT INTO sign_bulk_job (tenant_id,workspace_id,region,id,owner_id,template_id,version,policy_ref,preview_sha,expires_at) VALUES (current_setting('maktab.tenant_id')::uuid,current_setting('maktab.workspace_id')::uuid,current_setting('maktab.region'),$1,$2,$3,$4,$5,$6,to_timestamp($7))",&[&self.id,&self.owner,&self.template,&self.version,&self.policy,&&self.digest[..],&(self.expires as f64)])?;
        let stmt=tx.prepare("INSERT INTO sign_bulk_row (tenant_id,workspace_id,region,job_id,row_no,input_ref,state) SELECT tenant_id,workspace_id,region,id,$2,$3,$4 FROM sign_bulk_job WHERE id=$1")?;
        for (n, input, valid) in inputs {
            let state = if *valid { "valid" } else { "invalid" };
            tx.execute(&stmt, &[&self.id, n, input, &state])?;
        }
        tracing::info!(name:"bulk.preview",count=inputs.len() as u64);
        Ok(())
    }
}
pub fn rows(
    tx: &mut Transaction<'_>,
    owner: Uuid,
    job: Uuid,
    cursor: i32,
) -> Result<Vec<(i32, String, i32)>> {
    Ok(tx.query("SELECT row_no,state,attempts FROM sign_bulk_row r JOIN sign_bulk_job j ON (r.tenant_id,r.workspace_id,r.region,r.job_id)=(j.tenant_id,j.workspace_id,j.region,j.id) WHERE j.owner_id=$1 AND j.id=$2 AND row_no>$3 ORDER BY row_no LIMIT 100",&[&owner,&job,&cursor])?.iter().map(|r|(r.get(0),r.get(1),r.get(2))).collect())
}
pub fn subscribe(
    tx: &mut Transaction<'_>,
    id: Uuid,
    destination: Uuid,
    filters: Uuid,
    key: Uuid,
) -> Result<()> {
    tx.execute("INSERT INTO sign_subscription (tenant_id,workspace_id,region,id,destination_ref,filters_ref,key_ref) VALUES (current_setting('maktab.tenant_id')::uuid,current_setting('maktab.workspace_id')::uuid,current_setting('maktab.region'),$1,$2,$3,$4)",&[&id,&destination,&filters,&key])?;
    Ok(())
}
pub fn enqueue(
    tx: &mut Transaction<'_>,
    id: Uuid,
    subscription: Uuid,
    event: Uuid,
    envelope: Uuid,
    seq: i64,
    body: Uuid,
) -> Result<bool> {
    Ok(tx.execute("INSERT INTO sign_delivery (tenant_id,workspace_id,region,id,subscription_id,event_id,envelope_id,seq,body_ref,state) SELECT tenant_id,workspace_id,region,$1,$2,$3,envelope_id,seq,$6,'queued' FROM sign_event WHERE envelope_id=$4 AND seq=$5 ON CONFLICT DO NOTHING",&[&id,&subscription,&event,&envelope,&seq,&body])?==1)
}
pub fn consume(tx: &mut Transaction<'_>, digest: Hash, binding: Uuid) -> Result<bool> {
    Ok(tx.execute("UPDATE sign_launch SET used=true WHERE code_sha=$1 AND binding_ref=$2 AND NOT used AND expires_at>clock_timestamp()",&[&&digest[..],&binding])?==1)
}

pub fn revoke(tx: &mut Transaction<'_>, form: Uuid) -> Result<bool> {
    Ok(tx.execute(
        "UPDATE sign_powerform SET revoked=true WHERE id=$1",
        &[&form],
    )? == 1)
}
pub fn register_launch(
    tx: &mut Transaction<'_>,
    code: Hash,
    envelope: Uuid,
    slot: Uuid,
    binding: Uuid,
) -> Result<()> {
    tx.execute("INSERT INTO sign_launch (tenant_id,workspace_id,region,code_sha,envelope_id,slot_id,binding_ref,expires_at) VALUES (current_setting('maktab.tenant_id')::uuid,current_setting('maktab.workspace_id')::uuid,current_setting('maktab.region'),$1,$2,$3,$4,clock_timestamp()+interval '60 seconds')",&[&&code[..],&envelope,&slot,&binding])?;
    Ok(())
}

/// Regional runtime boundary. Resolve immutable inputs and authorize each
/// object under this actor before writing. Response bytes live in regional
/// encrypted storage, including the one-use launch response.
pub trait Regional: Challenge {
    fn actor(&self) -> Uuid;
    fn fresh(&self) -> Uuid;
    fn freeze(&self, template: Uuid, version: u64) -> Option<Hash>;
    fn form(&self, id: Uuid) -> Option<Start>;
    fn instantiate(
        &self,
        tx: &mut Transaction<'_>,
        template: Uuid,
        version: i64,
        input: Uuid,
    ) -> Result<Uuid>;
    fn launch(
        &self,
        request: &maktab_protocol::sign::automation::Embedded,
        response: Uuid,
    ) -> Option<(Hash, Uuid)>;
    fn import(&self, input: &super::automation::Import, response: Uuid) -> Option<Prepared>;
    fn filters(&self, subscription: &super::automation::Subscription) -> Option<Uuid>;
    fn resource(&self, response: Uuid, id: Uuid) -> bool;
}
pub struct Prepared {
    pub job: Job,
    pub inputs: Vec<(i32, Uuid, bool)>,
}
pub enum Reply {
    Stored(Uuid),
    Pending,
    Conflict,
    Stale,
    Rejected,
}
/// Run after post() and object authorization. A rejected command rolls back
/// its receipt and all writes. The outer transaction owns the regional scope.
pub fn execute(
    tx: &mut Transaction<'_>,
    host: &impl Regional,
    route: &str,
    request: &super::automation::Request,
) -> Result<Reply> {
    use super::automation::Command;
    let actor = host.actor();
    let response = host.fresh();
    let mut save = tx.transaction()?;
    let public = matches!(&request.command, Command::Start(..));
    match begin(&mut save, actor, route, request, response)? {
        Receipt::Repeat(id) => {
            return Ok(if public {
                Reply::Pending
            } else {
                Reply::Stored(id)
            })
        }
        Receipt::Conflict => return Ok(Reply::Conflict),
        Receipt::New => {}
    }
    let resource = match &request.command {
        Command::Create(input) => {
            let id = host.fresh();
            draft(&mut save, actor, id, input.manifest)?;
            Some(id)
        }
        Command::Publish(id, p) => {
            let Some(hash) = host.freeze(*id, p.draft_version) else {
                return Ok(Reply::Rejected);
            };
            if !publish(&mut save, actor, *id, p.draft_version as i64, hash)? {
                return Ok(Reply::Stale);
            }
            Some(*id)
        }
        Command::Start(id, input) => {
            if let Some(form) = host.form(*id).filter(|f| f.form == *id) {
                form.reserve(&mut save, input, host, |db, t, v, r| {
                    host.instantiate(db, t, v, r)
                })?;
            }
            save.commit()?;
            return Ok(Reply::Pending);
        }
        Command::Embed(input) => {
            let Some((digest, binding)) = host.launch(input, response) else {
                return Ok(Reply::Rejected);
            };
            register_launch(&mut save, digest, input.envelope, input.slot, binding)?;
            None
        }
        Command::Preview(input) => {
            let Some(prepared) = host.import(input, response) else {
                return Ok(Reply::Rejected);
            };
            if prepared.job.owner != actor
                || prepared.job.template != input.template
                || prepared.job.version <= 0
                || prepared.job.version as u64 != input.version
            {
                return Ok(Reply::Rejected);
            }
            prepared.job.preview(&mut save, &prepared.inputs)?;
            None
        }
        Command::Dispatch(job, d) | Command::Retry(job, d) => {
            let retry = matches!(&request.command, Command::Retry(..));
            let mut selected = d.rows.clone();
            selected.sort_unstable();
            if selected.iter().any(|r| !(2..=5001).contains(r)) {
                return Ok(Reply::Rejected);
            }
            let selection = maktab_crypto::secret::sha256(
                &serde_json::to_vec(&(job, d.preview_sha, &selected)).expect("integer rows"),
            );
            let numbers: Vec<_> = selected.into_iter().map(|n| n as i32).collect();
            if !dispatch(
                &mut save,
                *job,
                actor,
                d.preview_sha,
                selection,
                &numbers,
                retry,
            )? {
                return Ok(Reply::Conflict);
            }
            Some(*job)
        }
        Command::Subscribe(s) => {
            let Some(filters) = host.filters(s) else {
                return Ok(Reply::Rejected);
            };
            let id = host.fresh();
            subscribe(&mut save, id, s.destination, filters, s.key_ref)?;
            Some(id)
        }
        Command::Replay(id, r) => {
            if !replay(&mut save, *id, actor, request.key, r.reason)? {
                return Ok(Reply::Conflict);
            }
            Some(*id)
        }
    };
    if resource.is_some_and(|id| !host.resource(response, id)) {
        return Ok(Reply::Rejected);
    }
    save.commit()?;
    Ok(Reply::Stored(response))
}
