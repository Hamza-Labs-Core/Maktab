import { DurableObject } from "cloudflare:workers";
import { neon } from "@neondatabase/serverless";
import { account, auth } from "./auth.ts";
import { allows } from "./policy.ts";
import { apply, authorize, can, identify, initial, project, protocol, validateUpgrade } from "./live.ts";
import type { Change, Identity, Meta, Role, State } from "./live.ts";

export interface Env {
  ROOMS:DurableObjectNamespace<DocumentRoom>;
  BLOBS:R2Bucket;
  DATABASE_URL:string;
  LIVE_ENABLED:string;
  OIDC_CLIENT_ID:string;
  OIDC_CLIENT_SECRET:string;
  ORIGIN:string;
}
type Peer = Identity & {room:string,digest?:string,actor:string};
type RecordRow = {state:State,policy:Meta};
const encode=(value:unknown)=>new TextEncoder().encode(JSON.stringify(value));
const respond=(payload:unknown,status=200)=>Response.json(payload,{status,headers:{
  "cache-control":"no-store","referrer-policy":"no-referrer","x-content-type-options":"nosniff"}});
const denied=()=>respond({error:"denied"},403);
const roomPattern=/^\/v1\/live\/([0-9a-f-]{36})\/(room|projection|comments|invite|link|stop|revoke|changes)$/;
const tokenPattern=/^\/s\/([0-9a-f]{32})([0-9a-f]{64})$/;
const uuid=(s:string)=>s.slice(0,8)+"-"+s.slice(8,12)+"-"+s.slice(12,16)+"-"+s.slice(16,20)+"-"+s.slice(20);
const current=(role:Role,doc:State,ack?:string)=>({kind:"snapshot",...project(doc,role),ack});
const fault=(err:any)=>{
  if (err?.code==="MK413" || err?.code==="MK429") return respond({error:"limit"},err.code==="MK413"?413:429);
  console.warn("live.request.failed");
  return respond({error:"unavailable"},503);
};
async function payload(req:Request,max=65536) {
  const reader=req.body?.getReader();
  if (!reader || req.headers.get("content-type")!=="application/json") throw Error("body");
  const chunks=[];
  let size=0;
  for (;;) {
    const {done,value}=await reader.read();
    if (done) break;
    size+=value.byteLength;
    if (size>max) { await reader.cancel(); throw Error("limit"); }
    chunks.push(value);
  }
  return JSON.parse(await new Blob(chunks).text());
}

async function passcode(value:string,salt:string) {
  const enc=new TextEncoder();
  const key=await crypto.subtle.importKey("raw",enc.encode(value),"PBKDF2",false,["deriveBits"]);
  const bits=await crypto.subtle.deriveBits({name:"PBKDF2",hash:"SHA-256",salt:enc.encode(salt),iterations:100000},key,256);
  return btoa(String.fromCharCode(...new Uint8Array(bits)));
}

export default {
  async fetch(req:Request,env:Env) {
    const url=new URL(req.url);
    if (env.LIVE_ENABLED!=="true" || url.origin!==env.ORIGIN) return denied();
    if ((req.method!=="GET" || req.headers.has("upgrade")) && req.headers.get("origin")!==env.ORIGIN) return denied();
    try {
      if (/^\/v1\/live\/(login|callback|logout)$/.test(url.pathname)) return await auth(req,env);
      if (url.pathname==="/v1/live" && req.method==="POST") {
        const owner=await account(req,env);
        if (!owner) return respond({error:"login"},401);
        const {app,fields}=await payload(req,25000000);
        const doc=initial(app,fields);
        const id=crypto.randomUUID(), data=encode(fields);
        const sql=neon(env.DATABASE_URL);
        const policy={owner:owner.sub,grants:{},links:{}};
        await env.BLOBS.put("initial/"+id,data);
        // Never acknowledge before both the immutable genesis and SQL commit.
        await sql`INSERT INTO maktab_live.rooms(id,owner,state,policy,bytes)
          VALUES(${id},${owner.sub},${JSON.stringify(doc)}::jsonb,${JSON.stringify(policy)}::jsonb,${data.length})`;
        console.info("live.create.ok");
        return respond({id},201);
      }
      const token=tokenPattern.exec(url.pathname);
      if (token && req.method==="GET") return new Response(null,{status:303,headers:{
        Location:env.ORIGIN+"/#s/"+token[1]+token[2],"Referrer-Policy":"no-referrer","Cache-Control":"no-store"}});
      const room=token ? uuid(token[1]) : roomPattern.exec(url.pathname)?.[1];
      if (!room) return respond({error:"missing"},404);
      return await env.ROOMS.get(env.ROOMS.idFromName(room)).fetch(req);
    } catch(err) {return fault(err);}
  },
  async scheduled(_event:ScheduledController,env:Env) {
    if (env.LIVE_ENABLED!=="true") return;
    const sql=neon(env.DATABASE_URL);
    await sql`DELETE FROM maktab_live.sessions WHERE expires<=now()`;
    const due=await sql`SELECT id FROM maktab_live.rooms WHERE purge_after<=now() LIMIT 100`;
    for(const {id} of due){
      await env.BLOBS.delete("initial/"+id);
      await sql`DELETE FROM maktab_live.rooms WHERE id=${id} AND purge_after<=now()`;
    }
    console.info("live.sweep.ok");
  }
};

export class DocumentRoom extends DurableObject<Env> {
  // HTTP and socket events share ordering, including across awaited Neon I/O.
  private tail=Promise.resolve();
  private ordered<T>(fn:()=>Promise<T>) {
    const next=this.tail.then(fn);
    this.tail=next.then(()=>{},()=>{});
    return next;
  }
  private async read(room:string):Promise<RecordRow|null> {
    const sql=neon(this.env.DATABASE_URL);
    const [row]=await sql`SELECT state,policy FROM maktab_live.rooms WHERE id=${room} AND purge_after IS NULL`;
    return (row as RecordRow)??null;
  }
  private async check(peer:Peer,meta:Meta) {
    if(peer.digest) {
      const sql=neon(this.env.DATABASE_URL);
      const [ok]=await sql`SELECT 1 FROM maktab_live.sessions WHERE digest=${peer.digest} AND subject=${peer.sub} AND expires>now()`;
      if(!ok) return null;
    }
    return authorize(meta,peer,Date.now());
  }
  private async sendAll(row:RecordRow,extra?:object,source?:WebSocket,ack?:string) {
    for(const socket of this.ctx.getWebSockets()){
      const peer:Peer=socket.deserializeAttachment();
      const role=await this.check(peer,row.policy);
      if(!role){ socket.close(4003,"revoked"); continue; }
      if(extra && socket===source) continue;
      try { socket.send(encode(extra??current(role,row.state,source===socket?ack:undefined))); }
      catch { socket.close(1011); }
    }
  }
  private async change(peer:Peer,row:RecordRow,role:Role,event:Change,socket?:WebSocket) {
    const path="/v1/live/"+peer.room+"/";
    const kind=event.kind;
    if(!can(role,kind) || !allows(role,kind==="presence"?"GET":"POST",
        path+(kind==="presence"?"projection":kind==="edit"?"changes":"comments"))) return denied();
    const sql=neon(this.env.DATABASE_URL);
    const rev=row.state.rev;
    if(kind!=="presence") {
      const [prior]=await sql`SELECT subject FROM maktab_live.changes WHERE room=${peer.room} AND id=${event.id}`;
      if(prior){
        if(prior.subject!==peer.sub) return denied();
        socket?.send(encode(current(role,row.state,event.id)));
        return respond({rev});
      }
    }
    const presence=apply(row.state,event,peer.actor,role);
    if(presence){
      await this.sendAll(row,presence,socket);
      return respond({rev});
    }
    const bytes=encode(Object.values(row.state.fields).map(f=>f.text)).length;
    // If either operation fails, there is no commit and no acknowledgment.
    const [receipt]=await sql`WITH written AS (
        UPDATE maktab_live.rooms SET rev=rev+1,state=${JSON.stringify(row.state)}::jsonb,bytes=${bytes}
        WHERE id=${peer.room} AND rev=${rev} AND purge_after IS NULL
        AND EXISTS(SELECT 1 FROM maktab_live.sessions WHERE digest=${peer.digest} AND expires>now())
        RETURNING rev)
      INSERT INTO maktab_live.changes(room,rev,id,subject,event)
        SELECT ${peer.room},rev,${event.id},${peer.sub},${JSON.stringify({...event,actor:peer.actor})}::jsonb FROM written RETURNING rev`;
    if(!receipt) return denied();
    console.info("live.commit.ok");
    await this.sendAll(row,undefined,socket,event.id);
    return respond({rev:row.state.rev});
  }
  async fetch(req:Request) {
    return this.ordered(async()=>{
      const path=new URL(req.url).pathname;
      const token=tokenPattern.exec(path);
      const route=roomPattern.exec(path);
      const room=token?uuid(token[1]):route![1];
      const row=await this.read(room);
      if(!row) return denied();
      const {policy,state}=row;
      if(token && req.method==="POST"){
        const digest=await identify(token[1]+token[2]);
        const link=policy.links[digest];
        if(!link || link.expires<=Date.now()) return denied();
        const {password}=await payload(req,1024);
        if(link.pass && (!password || await passcode(password,digest)!==link.pass)) return denied();
        const ticket=crypto.randomUUID();
        await this.ctx.storage.put("ticket/"+await identify(ticket),{link:digest,expires:Math.min(link.expires,Date.now()+3600000)});
        return new Response(JSON.stringify({id:room}),{headers:{
          "content-type":"application/json","cache-control":"no-store",
          "set-cookie":"__Host-live_"+room+"="+ticket+"; Path=/; Secure; HttpOnly; SameSite=Strict; Max-Age=3600"}});
      }
      if(!route) return denied();
      const action=route[2];
      const ticket=req.headers.get("cookie")?.split(";").map(v=>v.trim()).find(s=>s.startsWith("__Host-live_"+room+"="))?.split("=")[1];
      const who=await account(req,this.env);
      const link=ticket && await this.ctx.storage.get<Identity>("ticket/"+await identify(ticket));
      const identity=who && authorize(policy,who,Date.now())?who:link;
      if(!identity) return denied();
      const role=authorize(policy,identity,Date.now());
      const peer:Peer={...identity,room,actor:(await identify(room+("sub" in identity?identity.sub:ticket))).slice(0,12)};
      if(!role || !allows(role,req.method,action==="room"?"/v1/live/"+room+"/projection":path)) return denied();
      if(action==="room"){
        if(!validateUpgrade(req.headers,this.env.ORIGIN)) return denied();
        const [client,server]=Object.values(new WebSocketPair());
        this.ctx.acceptWebSocket(server);
        server.serializeAttachment(peer);
        server.send(encode(current(role,state)));
        return new Response(null,{status:101,webSocket:client,headers:{"Sec-WebSocket-Protocol":protocol}});
      }
      if(req.method==="GET") return respond(current(role,state));
      const body=await payload(req);
      if(action==="changes"||action==="comments") return this.change(peer,row,role,body);
      if(role!=="owner") return denied();
      const sql=neon(this.env.DATABASE_URL);
      const expires=body.expires;
      let result={};
      if(action==="stop"){
        if(body.savedRev!==state.rev) return respond({error:"changed"},409);
        policy.stopped=true;
        policy.links={}; policy.grants={};
      } else if(action==="revoke"){
        delete policy.grants[body.subject];
        delete policy.links[body.link];
      } else {
        if(!Number.isSafeInteger(expires) || expires<=Date.now()) return denied();
        if(action==="invite"){
          if(!["viewer","editor","commenter"].includes(body.role) || !/^[a-zA-Z0-9_.@:-]{1,200}$/.test(body.subject)
            || Object.hasOwn(Object.prototype,body.subject)) return denied();
          policy.grants[body.subject]={role:body.role,expires};
          result={url:this.env.ORIGIN+"/#live/"+room};
        } else if(action==="link"){
          const secret=room.replaceAll("-","")+crypto.randomUUID().replaceAll("-","")+crypto.randomUUID().replaceAll("-","");
          const digest=await identify(secret);
          policy.links[digest]={expires,pass:body.password?await passcode(body.password,digest):undefined};
          result={url:this.env.ORIGIN+"/s/"+secret,link:digest};
        } else return denied();
      }
      const [updated]=await sql`UPDATE maktab_live.rooms SET policy=${JSON.stringify(policy)}::jsonb,
        purge_after=CASE WHEN ${!!policy.stopped} THEN now() ELSE NULL END
        WHERE id=${room} AND rev=${state.rev} AND purge_after IS NULL RETURNING id`;
      if(!updated) return respond({error:"changed"},409);
      await this.sendAll(row);
      return respond(result);
    }).catch(fault);
  }
  async webSocketMessage(socket:WebSocket,message:ArrayBuffer|string) {
    return this.ordered(async()=>{
      if(typeof message==="string" || message.byteLength>65536) return socket.close(1003);
      const peer:Peer=socket.deserializeAttachment();
      const row=await this.read(peer.room);
      const role=row && await this.check(peer,row.policy);
      if(!row || !role) return socket.close(4003,"revoked");
      const change=JSON.parse(new TextDecoder("utf-8",{fatal:true}).decode(message));
      const res=await this.change(peer,row,role,change,socket);
      if(!res.ok) socket.close(4003,"revoked");
    }).catch(()=>socket.close(1011));
  }
  async webSocketClose(socket:WebSocket) {
    const peer:Peer=socket.deserializeAttachment();
    socket.close();
    await this.ordered(async()=>{
      const row=await this.read(peer.room);
      if(row) await this.sendAll(row,{kind:"leave",actor:peer.actor},socket);
    });
  }
}
