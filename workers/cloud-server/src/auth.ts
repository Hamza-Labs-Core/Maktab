import { createRemoteJWKSet, errors, jwtVerify } from "jose";
import { append, logged, organizationOf } from "./audit.ts";
import type { Entry } from "./audit.ts";
import { SESSION, identify, nameOf, tenantOf } from "./live.ts";
import type { Env } from "./index.ts";
import { neon } from "@neondatabase/serverless";
import type { Sql } from "./store.ts";

const issuer = "https://auth.hamzalabs.dev";
const session = "__Host-maktab_live";
const transaction = "__Host-maktab_flow";
export const HANDLE = /^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/;
const random = () => crypto.randomUUID().replaceAll("-","") + crypto.randomUUID().replaceAll("-","");
const cookie = (key:string,value:string,age:number) =>
  key+"="+value+"; Path=/; Secure; HttpOnly; SameSite=Lax; Max-Age="+age;
const database = (env:Env) => neon(env.DATABASE_URL) as unknown as Sql;
function read(request:Request,key:string) {
  const pairs = (request.headers.get("cookie")??"").split(";").map(v=>v.trim()).filter(s=>s.startsWith(key+"="));
  return pairs.length===1 ? pairs[0].slice(key.length+1) : "";
}
/** The answer to a sign-in that was not right, unlike one that could not be checked just now. */
class Refusal extends Error { status:number; constructor(status:400|403,why:string){ super(why); this.status=status; } }
/** An organization that signs in with its own provider. `domains` are those of its people's addresses. */
export type Organization = {id:string,handle:string,issuer:string,client_id:string,domains:string[],admins:string[]};
export type Account = {sub:string,expires:number,digest:string,mfa:boolean};

export async function account(request:Request,env:Env):Promise<Account|null> {
  const value=read(request,session);
  if (!/^[0-9a-f]{64}$/.test(value)) return null;
  const digest=await identify(value);
  const [row]=await database(env)`SELECT s.subject,s.expires,s.tenant,s.mfa FROM maktab_live.sessions s WHERE s.digest=${digest} AND s.expires>now()
    AND (s.tenant IS NULL OR EXISTS(SELECT 1 FROM maktab_live.organizations o WHERE o.id=s.tenant AND o.enabled))`;
  // A session belongs to the organization that its account is of, or it is none.
  if (!row || (row.tenant??null)!==organizationOf(row.subject)) return null;
  return {sub:row.subject,expires:new Date(row.expires).getTime(),digest,mfa:row.mfa===true};
}
/** The organization of an account, for those who belong to one. */
export async function organization(env:Env,sub:string):Promise<Organization|null> {
  const id=organizationOf(sub);
  if (!id) return null;
  const [row]=await database(env)`SELECT id,handle,issuer,client_id,domains,admins FROM maktab_live.organizations WHERE id=${id} AND enabled`;
  return row??null;
}
/** By the name that people type. An unknown one and a disabled one look the same. */
async function named(sql:Sql,handle:string):Promise<Organization> {
  if (!HANDLE.test(handle)) throw Error("organization");
  const [row]=await sql`SELECT id,handle,issuer,client_id,domains,admins FROM maktab_live.organizations WHERE handle=${handle} AND enabled`;
  if (!row) throw Error("organization");
  return row as Organization;
}
/** Secrets come from the deployment alone. They are in no table, no answer and no log. */
export function secretOf(env:Env,handle:string) {
  let secrets:any;
  try { secrets=JSON.parse(env.OIDC_ORG_SECRETS??"{}"); } catch { throw Error("secret"); }
  const secret=secrets && Object.hasOwn(secrets,handle) && secrets[handle];
  if (typeof secret!=="string" || !secret) throw Error("secret");
  return secret;
}
const https = (value:unknown) => { try { return new URL(String(value)).protocol==="https:"; } catch { return false; } };
export async function discover(expected:string,own:boolean) {
  if (!https(expected)) throw Error("issuer");
  const found=await fetch(expected.replace(/\/$/,"")+"/.well-known/openid-configuration",{redirect:"error"});
  if (!found.ok) throw Error("discovery");
  const info:any=await found.json();
  // The issuer has to call itself exactly what was configured. Ours has all of it in one place.
  if (info.issuer!==expected || ![info.authorization_endpoint,info.token_endpoint,info.jwks_uri]
      .every(e=>https(e) && (!own || new URL(e).origin===issuer))) throw Error("issuer");
  return info;
}
/** Which address somebody has decides nothing unless their provider has checked it. */
function belongs(payload:any,domains:string[]) {
  if (!domains.length) return true;
  const domain=payload.email_verified===true && typeof payload.email==="string" && /^[^@\s]+@([^@\s]+)$/.exec(payload.email)?.[1].toLowerCase();
  return !!domain && domains.some(d=>typeof d==="string" && d.toLowerCase()===domain);
}
/** Whether it was the token that was wrong, and not that its keys could not be had. */
const untrue = (error:unknown) => error instanceof errors.JOSEError &&
  !["ERR_JOSE_GENERIC","ERR_JWKS_TIMEOUT","ERR_JWKS_INVALID"].includes(error.code);

/** Sign in, come back, sign out. A way back that leads nowhere is over: its proof is taken from the
    browser, and whoever wants to try again begins anew. */
export async function auth(request:Request,env:Env) {
  try { return await visit(request,env); }
  catch(error) {
    if (new URL(request.url).pathname!=="/v1/live/callback") throw error;
    const status=error instanceof Refusal?error.status:503;
    if (status===503) console.warn("live.login.failed");
    return Response.json({error:status===400?"invalid":status===403?"denied":"unavailable"},{status,headers:{"Cache-Control":"no-store",
      "Referrer-Policy":"no-referrer","X-Content-Type-Options":"nosniff","Set-Cookie":cookie(transaction,"",0)}});
  }
}
/** Ends the session that the browser names in `SESSION`, or none, and says why not. The browser may
    belong to somebody else since it asked for that name, and may again before the answer arrives.
    So another session is left alone, and no answer touches the cookie: that of an ended session is
    worth nothing, and a newer one is not ours to take. */
export async function signOut(request:Request,env:Env):Promise<[string,number]|null> {
  const meant=request.headers.get(SESSION)??"", value=read(request,session);
  if (!/^[0-9a-f]{64}$/.test(meant)) return ["invalid",400];
  if (!/^[0-9a-f]{64}$/.test(value)) return ["login",401];
  const digest=await identify(value);
  if (await nameOf(digest)!==meant) return ["session",412];
  await database(env)`DELETE FROM maktab_live.sessions WHERE digest=${digest}`;
  return null;
}
async function visit(request:Request,env:Env) {
  const url = new URL(request.url);
  const headers = new Headers({"Cache-Control":"no-store","Referrer-Policy":"no-referrer"});
  const sql=database(env);
  if (url.pathname==="/v1/live/logout" && request.method==="POST") {
    const digest=await identify(read(request,session));
    await sql`DELETE FROM maktab_live.sessions WHERE digest=${digest}`;
    headers.append("Set-Cookie",cookie(session,"",0));
    return new Response(null,{status:204,headers});
  }
  if (request.method!=="GET") return new Response(null,{status:405});
  const login=url.pathname==="/v1/live/login";
  const [state,nonce,code_verifier,flow]=login?[]:read(request,transaction).split(".");
  if (!login && (!state || !nonce || !code_verifier || flow===undefined || state!==url.searchParams.get("state"))) throw new Refusal(400,"flow");
  // On the way back it is the organization that the way began with, whatever the address says.
  const handle=login?url.searchParams.get("org")??"":flow, org=handle?await named(sql,handle):null;
  const expected=org?.issuer??issuer, client_id=org?.client_id??env.OIDC_CLIENT_ID;
  const info=await discover(expected,!org);
  const redirect_uri=env.ORIGIN+"/v1/live/callback";
  if (login) {
    const state=random(), nonce=random(), verifier=random();
    const sha=new Uint8Array(await crypto.subtle.digest("SHA-256",new TextEncoder().encode(verifier)));
    const code_challenge=btoa(String.fromCharCode(...sha)).replaceAll("+","-").replaceAll("/","_").replaceAll("=","");
    const target=new URL(info.authorization_endpoint);
    for (const [key,value] of Object.entries({client_id,state,nonce,redirect_uri,scope:org?.domains.length?"openid email":"openid",response_type:"code",
      code_challenge,code_challenge_method:"S256"})) target.searchParams.set(key,value);
    headers.set("Location",target.href);
    headers.append("Set-Cookie",cookie(transaction,[state,nonce,verifier,handle].join("."),300));
    console.info("live.login.started",{organization:!!org});
    return new Response(null,{status:302,headers});
  }
  let payload:any;
  try {
    const code=url.searchParams.get("code"), from=url.searchParams.get("iss");
    // RFC 9207: a provider that says it names itself in the answer has to do it.
    if (from!==expected && (from!==null || info.authorization_response_iss_parameter_supported===true)) throw new Refusal(403,"issuer");
    if (!code) throw new Refusal(400,"flow");
    const token=await fetch(info.token_endpoint,{method:"POST",redirect:"error",
      body:new URLSearchParams({client_id,client_secret:org?secretOf(env,org.handle):env.OIDC_CLIENT_SECRET,code,code_verifier,redirect_uri,grant_type:"authorization_code"})});
    if (!token.ok) throw token.status<500?new Refusal(403,"exchange"):Error("exchange");
    const {id_token}:any=await token.json();
    if (typeof id_token!=="string") throw new Refusal(403,"token");
    // The signature, `iss`, `aud`, `exp` and `nbf`. A token that is not fresh was not made for this.
    ({payload}=await jwtVerify(id_token,createRemoteJWKSet(new URL(info.jwks_uri)),{issuer:expected,audience:client_id,
      algorithms:["RS256","ES256"],requiredClaims:["sub","iat","exp","nonce"],...org && {maxTokenAge:600,clockTolerance:30}}));
    const several=Array.isArray(payload.aud) && payload.aud.length>1, named=typeof payload.sub==="string" && payload.sub.length>0;
    if (payload.nonce!==nonce || !named || (payload.azp!==undefined || several) && payload.azp!==client_id) throw new Refusal(403,"claims");
    if (org?!belongs(payload,org.domains):tenantOf(payload.sub)) throw new Refusal(403,"claims");
  } catch(error) {
    const refused=error instanceof Refusal || untrue(error);
    if (!refused) throw error;
    console.info("live.login.refused",{organization:!!org});
    if (org) await append(sql,org.id,{event:"login_denied",outcome:"denied"});
    throw error instanceof Refusal?error:new Refusal(403,"token");
  }
  // The same person at two providers is two accounts, and neither can be written by hand.
  const subject=org?"o."+org.id.replaceAll("-","")+"."+(await identify(expected+"\n"+payload.sub)).slice(0,32):payload.sub;
  const mfa=Array.isArray(payload.amr) && payload.amr.includes("mfa");
  const value=random(),digest=await identify(value);
  if (org) await logged(sql,org.id,{event:"login",outcome:"success",actor:subject},(r:Entry)=>sql`WITH written AS (
      INSERT INTO maktab_live.sessions(digest,subject,expires,tenant,mfa) VALUES(${digest},${subject},now()+interval '1 hour',${org.id},${mfa}) RETURNING tenant)
    INSERT INTO maktab_live.audit_events(tenant,seq,prev,time_ms,actor,event,target,outcome,policy,op,hash)
    SELECT tenant,${r.seq}::bigint,decode(${r.prev},'hex'),${r.time_ms}::bigint,${r.actor}::uuid,${r.event}::text,${r.target}::uuid,${r.outcome}::text,
      ${r.policy}::integer,${r.op}::uuid,decode(${r.hash},'hex') FROM written`);
  else await sql`INSERT INTO maktab_live.sessions(digest,subject,expires,mfa) VALUES(${digest},${subject},now()+interval '1 hour',${mfa})`;
  headers.append("Set-Cookie",cookie(transaction,"",0));
  headers.append("Set-Cookie",cookie(session,value,3600));
  headers.set("Location",env.ORIGIN+"/");
  console.info("live.login.ok",{organization:!!org,mfa});
  return new Response(null,{status:302,headers});
}
