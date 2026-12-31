// How an organization signs in: whoever runs this service adds it, and its admins look after it.
// The client secret stays with the deployment. Here one only learns whether there is one.
import { logged } from "./audit.ts";
import type { Entry } from "./audit.ts";
import { HANDLE, account, discover, organization, secretOf } from "./auth.ts";
import type { Account, Organization } from "./auth.ts";
import type { Env } from "./index.ts";
import { tenantOf } from "./live.ts";
import { denied, payload, respond } from "./room.ts";
import { connect } from "./store.ts";

const DOMAIN=/^(?=.{1,253}$)(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z](?:[a-z0-9-]{0,61}[a-z0-9])$/;
const LIST=100;
type Settings=Organization & {enabled:boolean};
const invalid=(field:string)=>respond({error:"invalid",field},400);

function operates(env:Env,sub:string) {
  let list:unknown;
  try { list=JSON.parse(env.LIVE_OPERATORS??"[]"); } catch { return false; }
  // Nobody of an organization runs the service that all of them use.
  return Array.isArray(list) && list.includes(sub) && !tenantOf(sub);
}
function hasSecret(env:Env,handle:string){ try { return !!secretOf(env,handle); } catch { return false; } }
const shown=(env:Env,{handle,issuer,client_id,domains,admins,enabled}:Settings)=>
  ({handle,issuer,clientId:client_id,domains,admins,enabled,secret:hasSecret(env,handle)});
async function named(env:Env,handle:string):Promise<Settings|null> {
  const [row]=await connect(env.DATABASE_URL)`SELECT id,handle,issuer,client_id,domains,admins,enabled FROM maktab_live.organizations WHERE handle=${handle}`;
  return row as Settings??null;
}
/** What the panel shows of somebody's organization. Its admins see how it signs in as well, and
    whoever runs the service sees that of any, by its name. */
export async function settings(req:Request,env:Env,url:URL) {
  const who=await account(req,env);
  if(!who) return respond({error:"login"},401);
  const asked=url.searchParams.get("handle");
  if(operates(env,who.sub)) {
    // Most accounts have none, and to ask is no mistake.
    if(asked===null) return respond({handle:null,operator:true,mfa:who.mfa});
    if(!who.mfa) return respond({error:"mfa"},403);
    const org=HANDLE.test(asked)?await named(env,asked):null;
    return org?respond({operator:true,mfa:true,...shown(env,org)}):respond({error:"missing"},404);
  }
  const org=await organization(env,who.sub);
  if(asked!==null && asked!==org?.handle) return denied();
  if(!org) return respond({handle:null});
  const admin=org.admins.includes(who.sub);
  return respond({handle:org.handle,admin,...admin && {mfa:who.mfa,...shown(env,{...org,enabled:true})}});
}

const strings=(value:unknown,fits:(item:string)=>boolean):value is string[]=>
  Array.isArray(value) && value.length<=LIST && value.every(item=>typeof item==="string" && fits(item)) && new Set(value).size===value.length;
/** An address that `discover` can ask, written the way the table takes it. */
function address(value:unknown):value is string {
  if(typeof value!=="string" || value.length>255 || !/^https:\/\/[^/?#@\s]+(\/[^?#\s]*)?$/.test(value)) return false;
  try { return new URL(value).protocol==="https:"; } catch { return false; }
}
/** Add an organization or change how it signs in. An admin of it changes everything but the
    issuer: with another one all its accounts are others, and nobody could sign in to undo it. */
export async function configure(req:Request,env:Env) {
  const who=await account(req,env);
  if(!who) return respond({error:"login"},401);
  const operator=operates(env,who.sub), own=operator?null:await organization(env,who.sub);
  if(!operator && !own?.admins.includes(who.sub)) return denied();
  if(!who.mfa) return respond({error:"mfa"},403);
  const {handle=own?.handle,issuer,clientId,domains,admins,enabled,...rest}=await payload(req,65536);
  if(Object.keys(rest).length) return invalid(Object.keys(rest)[0]!);
  if(typeof handle!=="string" || !HANDLE.test(handle)) return invalid("handle");
  if(own && handle!==own.handle) return denied();
  const before=own?{...own,enabled:true}:await named(env,handle);
  const next:Settings={id:before?.id??crypto.randomUUID(),handle,issuer:issuer??before?.issuer,client_id:clientId??before?.client_id,
    domains:domains===undefined?before?.domains??[]:Array.isArray(domains)?domains.map(d=>typeof d==="string"?d.trim().toLowerCase():d):domains,
    admins:admins??before?.admins??[],enabled:enabled??before?.enabled??true};
  if(!address(next.issuer)) return invalid("issuer");
  if(typeof next.client_id!=="string" || !/^[\x21-\x7e]{1,255}$/.test(next.client_id)) return invalid("clientId");
  if(!strings(next.domains,d=>DOMAIN.test(d))) return invalid("domains");
  const mine="o."+next.id.replaceAll("-","")+".";
  if(!strings(next.admins,a=>a.startsWith(mine) && /^[0-9a-f]{32}$/.test(a.slice(mine.length)))) return invalid("admins");
  if(typeof next.enabled!=="boolean") return invalid("enabled");
  if(own) {
    if(next.issuer!==own.issuer || !next.enabled) return respond({error:"operator"},403);
    // Whoever saves this can still come back to change it.
    if(!next.admins.includes(who.sub)) return invalid("admins");
  }
  if(next.issuer!==before?.issuer) try { await discover(next.issuer,false); } catch { return respond({error:"issuer",field:"issuer"},422); }
  if(!await write(env,who,before,next)) return respond({error:"changed"},409);
  console.info("live.organization.saved",{created:!before,operator});
  return respond({operator,mfa:true,admin:!!own,...shown(env,next)},before?200:201);
}
/** The change and its record are one statement, and it only follows what was looked at. */
async function write(env:Env,who:Account,before:Settings|null,next:Settings) {
  const sql=connect(env.DATABASE_URL), was=before && JSON.stringify([before.issuer,before.client_id,before.domains,before.admins,before.enabled]);
  const rows=await logged(sql,next.id,{event:"binding",outcome:"success",actor:who.sub,target:next.id},(r:Entry)=>sql`WITH changed AS (
      INSERT INTO maktab_live.organizations AS o(id,handle,issuer,client_id,domains,admins,enabled)
      SELECT ${next.id}::uuid,${next.handle}::text,${next.issuer}::text,${next.client_id}::text,${JSON.stringify(next.domains)}::jsonb,
        ${JSON.stringify(next.admins)}::jsonb,${next.enabled}::boolean
      ON CONFLICT(handle) DO UPDATE SET issuer=EXCLUDED.issuer,client_id=EXCLUDED.client_id,domains=EXCLUDED.domains,admins=EXCLUDED.admins,enabled=EXCLUDED.enabled
        WHERE o.id=EXCLUDED.id AND jsonb_build_array(o.issuer,o.client_id,o.domains,o.admins,o.enabled)=${was}::jsonb RETURNING id),
    -- Whoever signed in another way is not one of its accounts any more.
    ended AS (DELETE FROM maktab_live.sessions s USING changed WHERE s.tenant=changed.id AND ${!!before && (before.issuer!==next.issuer || !next.enabled)}::boolean)
    INSERT INTO maktab_live.audit_events(tenant,seq,prev,time_ms,actor,event,target,outcome,policy,op,hash)
    SELECT id,${r.seq}::bigint,decode(${r.prev},'hex'),${r.time_ms}::bigint,${r.actor}::uuid,${r.event}::text,${r.target}::uuid,${r.outcome}::text,
      ${r.policy}::integer,${r.op}::uuid,decode(${r.hash},'hex') FROM changed RETURNING seq`);
  return rows.length===1;
}
