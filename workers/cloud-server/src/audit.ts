// What an organization can hold anybody to: sign-ins and changes of access, as a chain of hashes.
// Nothing in it names a person or a document. Ids are hashes, events and outcomes fixed words.
import { follow } from "../../../crates/maktab-web/js/live-audit.mjs";
import { identify, tenantOf } from "./live.ts";
import type { Sql } from "./store.ts";

/** This service keeps one chain for each organization, apart from those of the regional servers. */
export const REGION="edge";
export const PAGE=500;
export type Event={event:"login"|"login_denied"|"acl_change"|"revocation"|"audit_read",outcome:"success"|"denied",actor?:string,target?:string};
export type Entry={seq:number,prev:string,time_ms:number,actor:string,event:string,target:string,outcome:string,policy:number,op:string,hash:string};

const NOBODY="00000000-0000-0000-0000-000000000000";
const uuid=(s:string)=>[s.slice(0,8),s.slice(8,12),s.slice(12,16),s.slice(16,20),s.slice(20,32)].join("-");
/** The organization of an account, as the id of its row. */
export const organizationOf=(sub?:string)=>{ const id=tenantOf(sub); return id && uuid(id); };
const entry=(row:any):Entry=>({seq:Number(row.seq),prev:row.prev,time_ms:Number(row.time_ms),actor:row.actor,event:row.event,target:row.target,
  outcome:row.outcome,policy:Number(row.policy),op:row.op,hash:row.hash});

/** Writes a record in the same statement as what it is about: `write` gets the record, and both
    are there or neither. When somebody else was first, it is linked to theirs and tried again. */
export async function logged<T>(sql:Sql,tenant:string,{event,outcome,actor,target=NOBODY}:Event,write:(record:Entry)=>Promise<T>):Promise<T> {
  const who=actor?uuid(await identify(actor)):NOBODY;
  for(let i=0;i<8;i++) {
    const [last]=await sql`SELECT seq,encode(hash,'hex') AS hash FROM maktab_live.audit_events WHERE tenant=${tenant} ORDER BY seq DESC LIMIT 1`;
    const record=await follow({region:REGION,tenant},last && {seq:Number(last.seq),hash:last.hash},
      {time_ms:Date.now(),actor:who,event,target,outcome,policy:1,op:crypto.randomUUID()}) as Entry;
    try { return await write(record); }
    catch(error:any) { if(error?.code!=="23505") throw error; }
  }
  console.warn("live.audit.busy");
  throw Error("audit");
}
/** A record of its own, for something that was refused or only read. */
export const append=(sql:Sql,tenant:string,event:Event)=>logged(sql,tenant,event,r=>sql`INSERT INTO maktab_live.audit_events
  (tenant,seq,prev,time_ms,actor,event,target,outcome,policy,op,hash)
  VALUES(${tenant},${r.seq},decode(${r.prev},'hex'),${r.time_ms},${r.actor},${r.event},${r.target},${r.outcome},${r.policy},${r.op},decode(${r.hash},'hex'))`);

/** The part of the chain after `after`, and its last record as it is at that moment. */
export async function page(sql:Sql,tenant:string,after:number) {
  const rows=await sql`SELECT seq,encode(prev,'hex') AS prev,time_ms,actor,event,target,outcome,policy,op,encode(hash,'hex') AS hash,
    (SELECT jsonb_build_object('seq',seq,'hash',encode(hash,'hex')) FROM maktab_live.audit_events WHERE tenant=${tenant} ORDER BY seq DESC LIMIT 1) AS head
    FROM maktab_live.audit_events WHERE tenant=${tenant} AND seq>${after} ORDER BY seq LIMIT ${PAGE}`;
  return {region:REGION,tenant,head:rows[0]?.head??null,records:rows.map(entry)};
}
