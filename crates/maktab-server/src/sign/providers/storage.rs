use super::*;

/// Dedicated non-owner connection. Caller must not hold a separate database
/// lock on the parent while this transaction rechecks the durable fence.
pub struct PgInbox<'a>(pub &'a mut postgres::Client);

impl Inbox for PgInbox<'_> {
    fn reserve(&mut self, route: &Route, intent: &Intent, event: Uuid) -> Result<()> {
        let s = intent.scope;
        let l = intent.lease;
        let p = &route.policy;
        let binding = intent.binding()?;
        let number = |v: u64| i64::try_from(v).map_err(|_| Error::Denied);
        let subject = match intent.subject {
            Subject::Organization => "organization",
            Subject::Individual => "individual",
        };
        let mut tx = self.0.transaction().map_err(|_| Error::Pending)?;
        tx.query_one("SELECT set_config('maktab.tenant_id',$1,true), set_config('maktab.workspace_id',$2,true), set_config('maktab.region',$3,true)",
 &[&s.tenant.to_string(),&s.workspace.to_string(),&s.region.as_str()]).map_err(|_|Error::Pending)?;
        let count = tx
            .execute(
                "WITH live AS (
 SELECT tenant_id,workspace_id,region,id FROM sign_envelope
 WHERE tenant_id=$1 AND workspace_id=$2 AND region=$3 AND id=$4
 AND state IN ('Sent','Delivered') AND lease_slot=$5 AND lease_op=$6
 AND lease_generation=$7 AND fence=$8 AND lease_until>clock_timestamp()
 AND expires_at>clock_timestamp() FOR UPDATE
 )
 INSERT INTO sign_provider_op
 (tenant_id,workspace_id,region,envelope_id,slot_id,id,generation,fence,provider,
 policy_version,intent_sha,subject_kind,expires_at,state)
 SELECT tenant_id,workspace_id,region,id,$5,$6,$7,$8,$9,$10,$11,$12,
 to_timestamp($13::bigint::double precision),'dispatched' FROM live
 WHERE to_timestamp($13::bigint::double precision)>clock_timestamp()
 ON CONFLICT DO NOTHING",
                &[
                    &s.tenant,
                    &s.workspace,
                    &s.region.as_str(),
                    &s.envelope,
                    &l.slot,
                    &l.operation,
                    &number(l.generation)?,
                    &number(l.fence)?,
                    &p.deployment,
                    &number(p.version)?,
                    &&binding[..],
                    &subject,
                    &number(intent.expires)?,
                ],
            )
            .map_err(|_| Error::Pending)?;
        if count != 1 {
            return Err(Error::Replay);
        }
        let inserted=tx.execute(
 "INSERT INTO sign_provider_inbox (tenant_id,workspace_id,region,provider,event_id,op_id)
 VALUES ($1,$2,$3,$4,$5,$6) ON CONFLICT DO NOTHING",
 &[&s.tenant,&s.workspace,&s.region.as_str(),&p.deployment,&event,&l.operation]
 ).map_err(|_|Error::Pending)?;
        if inserted != 1 {
            return Err(Error::Replay);
        }
        tx.commit().map_err(|_| Error::Pending)
    }
}

impl Receipt {
    /// Call inside the same scoped transaction as the fenced envelope commit
    /// and its outbox. A failure requires rolling back the entire transaction.
    pub fn record(&self, tx: &mut postgres::Transaction<'_>, evidence: Uuid) -> Result<()> {
        if evidence.is_nil() {
            return Err(Error::Denied);
        }
        let s = self.scope;
        let count = tx
            .execute(
                "UPDATE sign_provider_op SET state='verified', receipt_ref=$1
             WHERE tenant_id=$2 AND workspace_id=$3 AND region=$4 AND envelope_id=$5
             AND id=$6 AND intent_sha=$7 AND state='dispatched'
             AND expires_at>clock_timestamp()",
                &[
                    &evidence,
                    &s.tenant,
                    &s.workspace,
                    &s.region.as_str(),
                    &s.envelope,
                    &self.lease.operation,
                    &&self.binding[..],
                ],
            )
            .map_err(|_| Error::Pending)?;
        if count != 1 {
            return Err(Error::Stale);
        }
        Ok(())
    }
}
