import { createRemoteJWKSet, jwtVerify } from "jose";
import { identify } from "./live.ts";
import type { Env } from "./index.ts";
import { neon } from "@neondatabase/serverless";

const issuer = "https://auth.hamzalabs.dev";
const session = "__Host-maktab_live";
const random = () => crypto.randomUUID().replaceAll("-","") + crypto.randomUUID().replaceAll("-","");
const cookie = (key:string,value:string,age:number) =>
  key+"="+value+"; Path=/; Secure; HttpOnly; SameSite=Lax; Max-Age="+age;
function read(request:Request,key:string) {
  const pairs = (request.headers.get("cookie")??"").split(";").map(v=>v.trim()).filter(s=>s.startsWith(key+"="));
  return pairs.length===1 ? pairs[0].slice(key.length+1) : "";
}
export async function account(request:Request,env:Env) {
  const value=read(request,session);
  if (!/^[0-9a-f]{64}$/.test(value)) return null;
  const digest=await identify(value);
  const sql=neon(env.DATABASE_URL);
  const [row]=await sql`SELECT subject,expires FROM maktab_live.sessions WHERE digest=${digest} AND expires>now()`;
  return row ? {sub:row.subject,expires:new Date(row.expires).getTime(),digest} : null;
}

export async function auth(request:Request,env:Env) {
  const url = new URL(request.url);
  const headers = new Headers({"Cache-Control":"no-store","Referrer-Policy":"no-referrer"});
  const sql=neon(env.DATABASE_URL);
  if (url.pathname==="/v1/live/logout" && request.method==="POST") {
    const digest=await identify(read(request,session));
    await sql`DELETE FROM maktab_live.sessions WHERE digest=${digest}`;
    headers.append("Set-Cookie",cookie(session,"",0));
    return new Response(null,{status:204,headers});
  }
  if (request.method!=="GET") return new Response(null,{status:405});
  const discovery=await fetch(issuer+"/.well-known/openid-configuration",{redirect:"error"});
  if (!discovery.ok) throw Error("discovery");
  const info:any=await discovery.json();
  if (info.issuer!==issuer || ![info.authorization_endpoint,info.token_endpoint,info.jwks_uri]
      .every(e=>new URL(e).origin===issuer)) throw Error("issuer");
  const redirect_uri=env.ORIGIN+"/v1/live/callback";
  const client_id=env.OIDC_CLIENT_ID;
  const transaction="__Host-maktab_flow";
  if (url.pathname==="/v1/live/login") {
    const state=random(), nonce=random(), verifier=random();
    const sha=new Uint8Array(await crypto.subtle.digest("SHA-256",new TextEncoder().encode(verifier)));
    const code_challenge=btoa(String.fromCharCode(...sha)).replaceAll("+","-").replaceAll("/","_").replaceAll("=","");
    const target=new URL(info.authorization_endpoint);
    target.search=new URLSearchParams({client_id,state,nonce,redirect_uri,scope:"openid",response_type:"code",
      code_challenge,code_challenge_method:"S256"}).toString();
    headers.set("Location",target.href);
    headers.append("Set-Cookie",cookie(transaction,[state,nonce,verifier].join("."),300));
  } else {
    const [state,nonce,code_verifier]=read(request,transaction).split(".");
    const code=url.searchParams.get("code");
    if (!state || !nonce || !code_verifier || !code || state!==url.searchParams.get("state")) throw Error("flow");
    const token=await fetch(info.token_endpoint,{method:"POST",redirect:"error",
      body:new URLSearchParams({client_id,client_secret:env.OIDC_CLIENT_SECRET,code,code_verifier,redirect_uri,grant_type:"authorization_code"})});
    if (!token.ok) throw Error("exchange");
    const {id_token}:any=await token.json();
    const {payload}=await jwtVerify(id_token,createRemoteJWKSet(new URL(info.jwks_uri)),{
      issuer,audience:client_id,algorithms:["RS256","ES256"],requiredClaims:["sub","iat","exp","nonce"]});
    if (payload.nonce!==nonce || !payload.sub || (payload.azp && payload.azp!==client_id)) throw Error("claims");
    const handle=random(),digest=await identify(handle);
    await sql`INSERT INTO maktab_live.sessions(digest,subject,expires) VALUES(${digest},${payload.sub},now()+interval '1 hour')`;
    headers.append("Set-Cookie",cookie(transaction,"",0));
    headers.append("Set-Cookie",cookie(session,handle,3600));
    headers.set("Location",env.ORIGIN+"/");
  }
  return new Response(null,{status:302,headers});
}
