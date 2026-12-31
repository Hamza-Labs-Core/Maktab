import { registerHooks } from "node:module";
import { createHash } from "node:crypto";
import assert from "node:assert/strict";
import test from "node:test";
import { SignJWT, exportJWK, generateKeyPair } from "jose";
import { verify } from "../../../crates/maktab-web/js/live-audit.mjs";

// The Worker's own sign-in and audit log, with the real check of signatures. Only the database
// and the network are ours: `rows` is the one, `providers` the other.
const g=globalThis as any;
const hooks=registerHooks({resolve(specifier,ctx,next) {
  const stub:Record<string,string>={"@neondatabase/serverless":"export const neon=()=>globalThis.sql",
    "cloudflare:workers":"export class DurableObject {}","loro-crdt":"export const LoroDoc=null","./policy.ts":"export const allows=()=>false"};
  if(stub[specifier] && ctx.parentURL?.includes("/src/")) return {shortCircuit:true,url:"data:text/javascript,"+encodeURIComponent(stub[specifier])};
  return next(specifier,ctx);
}});
const {default:host}=await import("../src/index.ts") as any;
hooks.deregister();

const origin="https://example.test", own="https://auth.hamzalabs.dev";
const acme={id:"aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",handle:"acme",issuer:"https://login.acme.test/tenant/v2.0",client_id:"acme-client",domains:["acme.test"],admins:[] as string[],enabled:true};
const other={id:"bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb",handle:"other",issuer:"https://id.other.test",client_id:"other-client",domains:[] as string[],admins:[] as string[],enabled:true};
const digest=(value:string)=>createHash("sha256").update(value).digest("hex");
const keys=await generateKeyPair("RS256"), stranger=await generateKeyPair("RS256");
const jwk={...await exportJWK(keys.publicKey),kid:"k1",alg:"RS256"};

function world() {
  const rows={orgs:structuredClone([acme,other]),sessions:new Map<string,any>(),audit:[] as any[]}, calls:any[]=[], logs:string[]=[];
  const env={LIVE_ENABLED:"true",ORIGIN:origin,DATABASE_URL:"",OIDC_CLIENT_ID:"maktab",OIDC_CLIENT_SECRET:"own secret",
    OIDC_ORG_SECRETS:JSON.stringify({acme:"acme secret",other:"other secret"})} as any;
  const add=([tenant,seq,prev,time_ms,actor,event,target,outcome,policy,op,hash]:any[])=>{
    if(rows.audit.some(r=>r.tenant===tenant && r.seq===seq)) throw Object.assign(Error("twice"),{code:"23505"});
    rows.audit.push({tenant,seq,prev,time_ms,actor,event,target,outcome,policy,op,hash});
  };
  g.sql=async(parts:string[],...args:any[])=>{
    const text=parts.join("?").replace(/\s+/g," ").trim(), live=(id:any)=>id===null || rows.orgs.some(o=>o.id===id && o.enabled);
    if(text.startsWith("SELECT s.subject")){ const s=rows.sessions.get(args[0]); return s && live(s.tenant)?[s]:[]; }
    if(text.includes("FROM maktab_live.organizations WHERE handle=")) return rows.orgs.filter(o=>o.handle===args[0] && o.enabled);
    if(text.includes("FROM maktab_live.organizations WHERE id=")) return rows.orgs.filter(o=>o.id===args[0] && o.enabled);
    if(text.startsWith("SELECT seq,encode(hash")) return rows.audit.filter(r=>r.tenant===args[0]).sort((a,b)=>b.seq-a.seq).slice(0,1);
    if(text.startsWith("SELECT seq,encode(prev")) {
      const mine=rows.audit.filter(r=>r.tenant===args[1]).sort((a,b)=>a.seq-b.seq), last=mine.at(-1);
      return mine.filter(r=>r.seq>args[2]).slice(0,args[3]).map(r=>({...r,seq:String(r.seq),head:{seq:last.seq,hash:last.hash}}));
    }
    if(text.startsWith("INSERT INTO maktab_live.audit_events")) return void add(args)??[];
    if(text.startsWith("WITH written AS ( INSERT INTO maktab_live.sessions")) {
      const [key,subject,tenant,mfa,...record]=args;
      add([tenant,...record]);
      rows.sessions.set(key,{subject,tenant,mfa,expires:new Date(Date.now()+3600000)});
      return [];
    }
    if(text.startsWith("INSERT INTO maktab_live.sessions")){ rows.sessions.set(args[0],{subject:args[1],tenant:null,mfa:false,expires:new Date(Date.now()+3600000)}); return []; }
    if(text.startsWith("DELETE FROM maktab_live.sessions")){ rows.sessions.delete(args[0]); return []; }
    throw Error("unexpected SQL "+text);
  };
  /** What each provider says of itself, and the token that it hands out next. */
  const providers:Record<string,any>=Object.fromEntries([own,acme.issuer,other.issuer].map(iss=>[iss,{info:{issuer:iss,authorization_endpoint:iss+"/authorize?kind=work",
    token_endpoint:iss+"/token",jwks_uri:iss+"/keys"},token:""}]));
  g.fetch=async(input:any,init:any)=>{
    const url=String(input?.url??input);
    calls.push({url,redirect:init?.redirect,body:init?.body && Object.fromEntries(init.body)});
    for(const p of Object.values(providers)) {
      if(url===p.info.issuer+"/.well-known/openid-configuration" || url===p.at) return Response.json(p.info);
      if(url===p.info.token_endpoint) return Response.json({id_token:p.token});
      if(url===p.info.jwks_uri) return Response.json({keys:[jwk]});
    }
    throw Error("unexpected "+url);
  };
  const get=(path:string,cookie="")=>host.fetch(new Request(origin+path,{headers:{cookie}}),env) as Promise<Response>;
  const cookies=(res:Response)=>res.headers.getSetCookie().map(c=>c.split(";")[0]).filter(c=>!c.endsWith("=")).join("; ");
  async function begin(org="") {
    const res=await get("/v1/live/login"+(org && "?org="+org));
    return {res,cookie:cookies(res),query:res.status===302?new URL(res.headers.get("location")!).searchParams:new URLSearchParams()};
  }
  /** Sign in, with claims and a way back that can be spoiled. */
  async function sign(org:string,claims:any={},{key=keys.privateKey,back={},alg="RS256",raw}:any={}) {
    const {cookie,query}=await begin(org), at=rows.orgs.find(o=>o.handle===org), iss=at?.issuer??own, now=Math.floor(Date.now()/1000);
    const all:any={iss,aud:at?.client_id??"maktab",sub:"person-1",nonce:query.get("nonce"),iat:now,exp:now+300,email:"sara@acme.test",email_verified:true,...claims};
    for(const name of Object.keys(all)) if(all[name]===undefined) delete all[name];
    providers[iss].token=raw?raw(all):await new SignJWT(all).setProtectedHeader({alg,kid:"k1"}).sign(key);
    const res=await get("/v1/live/callback?"+new URLSearchParams({code:"c0de",state:query.get("state")!,...back}),cookie);
    return {res,cookie:cookies(res)};
  }
  for(const name of ["info","warn","log","error","debug"] as const) (console as any)[name]=(...words:any[])=>logs.push(JSON.stringify(words));
  return {rows,env,calls,logs,providers,get,begin,sign};
}
const kept={...console}, net=globalThis.fetch;
test.afterEach(()=>{ Object.assign(console,kept); g.fetch=net; });

test("each organization signs in at its own provider, with a proof that only this browser has",async()=>{
  const w=world(), {res,query,cookie}=await w.begin("acme"), to=new URL(res.headers.get("location")!);
  assert.equal(to.origin+to.pathname,acme.issuer+"/authorize");
  assert.deepEqual([query.get("kind"),query.get("client_id"),query.get("scope"),query.get("code_challenge_method"),query.get("redirect_uri")],
    ["work","acme-client","openid email","S256",origin+"/v1/live/callback"]);
  assert.match(cookie,/^__Host-maktab_flow=[0-9a-f]{64}\.[0-9a-f]{64}\.[0-9a-f]{64}\.acme$/);
  const {res:done}=await w.sign("acme");
  assert.equal(done.status,302);
  const exchange=w.calls.find(c=>c.url===acme.issuer+"/token").body;
  assert.equal(exchange.client_secret,"acme secret");
  assert.match(exchange.code_verifier,/^[0-9a-f]{64}$/);
  assert.ok(w.calls.filter(c=>!c.url.endsWith("/keys")).every(c=>c.redirect==="error"));
  const plain=await w.begin();
  assert.deepEqual([new URL(plain.res.headers.get("location")!).origin,plain.query.get("scope")],[own,"openid"]);
});
test("a session belongs to one organization, and ends with it",async()=>{
  const w=world(), {cookie}=await w.sign("acme");
  const {subject}=await (await w.get("/v1/live",cookie)).json() as any;
  assert.match(subject,/^o\.a{8}a{4}4aaa8a{3}a{12}\.[0-9a-f]{32}$/);
  assert.ok(!subject.includes("person"));
  // The same name at another provider is somebody else.
  const elsewhere=await (await w.get("/v1/live",(await w.sign("other")).cookie)).json() as any;
  assert.notEqual(elsewhere.subject.split(".")[2],subject.split(".")[2]);
  const [session]=w.rows.sessions.values();
  session.tenant=other.id;
  assert.equal((await w.get("/v1/live",cookie)).status,401);
  session.tenant=null;
  assert.equal((await w.get("/v1/live",cookie)).status,401);
  session.tenant=acme.id;
  assert.equal((await w.get("/v1/live",cookie)).status,200);
  w.rows.orgs[0].enabled=false;
  assert.equal((await w.get("/v1/live",cookie)).status,401);
  assert.equal((await w.begin("acme")).res.status,503);
});
test("no token gets in that is not exactly right",async()=>{
  const now=Math.floor(Date.now()/1000), b64=(v:any)=>Buffer.from(JSON.stringify(v)).toString("base64url");
  const wrong:Record<string,[any,any?]>={
    "the signature of somebody else":[{},{key:stranger.privateKey}],
    "no signature":[{},{raw:(c:any)=>b64({alg:"none"})+"."+b64(c)+"."}],
    "a shared secret as the signature":[{},{key:new TextEncoder().encode("acme secret ".repeat(4)),alg:"HS256"}],
    "another issuer":[{iss:other.issuer}],"another audience":[{aud:"other-client"}],"no audience":[{aud:undefined}],
    "several audiences and nobody named":[{aud:["acme-client","other-client"]}],"made for another client":[{azp:"other-client"}],
    "it has run out":[{exp:now-120,iat:now-400}],"it does not count yet":[{nbf:now+600}],"it never runs out":[{exp:undefined}],
    "it is old":[{iat:now-3600}],"another nonce":[{nonce:"ab".repeat(32)}],"no nonce":[{nonce:undefined}],"nobody":[{sub:undefined}],"an empty name":[{sub:""}],
    "an address of another domain":[{email:"sara@evil.test"}],"a domain that only ends like it":[{email:"sara@notacme.test"}],"two addresses":[{email:"sara@evil.test@acme.test"}],
    "an address that nobody checked":[{email_verified:false}],"an address that says it was checked":[{email_verified:"true"}],"no address":[{email:undefined}],
    "an answer from another issuer":[{},{back:{iss:other.issuer}}],
  };
  for(const [name,[claims,options]] of Object.entries(wrong)) {
    const w=world(), {res}=await w.sign("acme",claims,options);
    assert.equal(res.status,503,name);
    assert.equal(w.rows.sessions.size,0,name);
    assert.deepEqual(w.rows.audit.map(r=>[r.tenant,r.event,r.outcome]),[[acme.id,"login_denied","denied"]],name);
  }
  const w=world();
  for(const claims of [{email:"SARA@ACME.TEST"},{azp:"acme-client",aud:["acme-client","x"]},{nbf:now-5}]) assert.equal((await w.sign("acme",claims)).res.status,302,JSON.stringify(claims));
  // An account of Maktab itself cannot look like one of an organization.
  assert.equal((await w.sign("",{sub:"o."+"a".repeat(32)+".x"})).res.status,503);
  assert.equal((await w.sign("",{sub:"alice"})).res.status,302);
});
test("the way back has to be the way that was begun",async()=>{
  const w=world(), {cookie,query}=await w.begin("acme");
  const back=(state:string,jar:string)=>w.get("/v1/live/callback?code=c&state="+state,jar);
  assert.equal((await back("wrong",cookie)).status,503);
  assert.equal((await back(query.get("state")!,"")).status,503);
  // Whoever changes the organization on the way has the wrong provider for the token.
  w.providers[other.issuer].token=await new SignJWT({iss:acme.issuer,aud:"acme-client",sub:"x",nonce:query.get("nonce")!}).setProtectedHeader({alg:"RS256",kid:"k1"})
    .setIssuedAt().setExpirationTime("5m").sign(keys.privateKey);
  assert.equal((await back(query.get("state")!,cookie.replace(/acme$/,"other"))).status,503);
  assert.equal(w.rows.sessions.size,0);
});
test("a provider that is not who it says, or not safe to talk to, is not asked",async()=>{
  for(const change of [{issuer:"https://evil.test"},{token_endpoint:"http://login.acme.test/token"},{jwks_uri:"http://login.acme.test/keys"},{authorization_endpoint:"javascript:alert(1)"},{jwks_uri:undefined}]) {
    const w=world();
    w.providers[acme.issuer].at=acme.issuer+"/.well-known/openid-configuration";
    Object.assign(w.providers[acme.issuer].info,change);
    assert.equal((await w.begin("acme")).res.status,503,JSON.stringify(change));
  }
  const w=world();
  w.providers[own].info.token_endpoint="https://elsewhere.test/token";
  assert.equal((await w.begin()).res.status,503);
  for(const org of ["nobody","ACME","../acme","acme.x","%00"]) assert.equal((await w.begin(org)).res.status,503,org);
  // Without its secret an organization cannot sign in: there is no other one to fall back to.
  for(const secrets of [undefined,"{}","not json",'{"acme":""}']) {
    const w=world();
    w.env.OIDC_ORG_SECRETS=secrets;
    assert.equal((await w.sign("acme")).res.status,503);
    assert.ok(!w.calls.some(c=>c.body));
  }
});
test("the audit log is for admins who signed in with a second factor, and its chain holds",async()=>{
  const w=world(), admin=await w.sign("acme",{amr:["pwd","mfa"]}), person=await w.sign("acme",{sub:"person-2",amr:["pwd","mfa"]});
  const read=async(path:string,cookie:string)=>{ const res=await w.get("/v1/live/"+path,cookie); return {status:res.status,...await res.json() as any}; };
  w.rows.orgs[0].admins=[(await read("",admin.cookie).catch(()=>null),[...w.rows.sessions.values()][0].subject)];
  assert.deepEqual(await read("organization",admin.cookie),{status:200,handle:"acme",admin:true,mfa:true,issuer:acme.issuer,clientId:"acme-client"});
  assert.deepEqual(await read("organization",person.cookie),{status:200,handle:"acme",admin:false});
  assert.equal((await read("audit",person.cookie)).status,403);
  const weak=await w.sign("acme",{amr:["pwd"]});
  assert.deepEqual(await read("audit",weak.cookie),{status:403,error:"mfa"});
  await w.sign("other");
  const log=await read("audit",admin.cookie);
  assert.deepEqual(log.records.map((r:any)=>[r.seq,r.event,r.outcome]),[[1,"login","success"],[2,"login","success"],[3,"audit_read","denied"],
    [4,"login","success"],[5,"audit_read","denied"],[6,"audit_read","success"]]);
  assert.deepEqual([log.tenant,log.region,log.head.seq],[acme.id,"edge",6]);
  assert.deepEqual(await verify(log),{ok:true,seq:6});
  // The rest of it, for who has the first part.
  assert.deepEqual((await read("audit?after=5",admin.cookie)).records.map((r:any)=>r.seq),[6,7]);
  assert.equal((await read("audit?after=-1",admin.cookie)).status,400);
  assert.equal((await read("audit","")).status,401);
  assert.equal((await read("audit",(await w.sign("")).cookie)).status,404);
});
test("two sign-ins at once make one chain",async()=>{
  const w=world();
  const done=await Promise.all(Array.from({length:5},(_,i)=>w.sign("other",{sub:"p"+i})));
  assert.ok(done.every(({res})=>res.status===302));
  assert.deepEqual(w.rows.audit.map(r=>r.seq).sort(),[1,2,3,4,5]);
  const records=[...w.rows.audit].sort((a,b)=>a.seq-b.seq);
  assert.deepEqual(await verify({region:"edge",tenant:other.id,head:records.at(-1),records}),{ok:true,seq:5});
});
test("nothing that names a person gets into a log or the audit chain",async()=>{
  const w=world();
  await w.sign("acme",{sub:"employee-4711"});
  await w.sign("acme",{sub:"employee-4711",email:"sara@evil.test"});
  const all=w.logs.join("\n")+JSON.stringify(w.rows.audit);
  for(const word of ["4711","sara","acme.test","secret","c0de","acme-client","eyJ"]) assert.ok(!all.includes(word),word);
  assert.ok(w.logs.some(line=>line.includes("live.login.ok")) && w.logs.some(line=>line.includes("live.login.refused")));
});
