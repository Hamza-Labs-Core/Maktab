import { DurableObject } from "cloudflare:workers";
import * as loro from "loro-crdt";
import { append, page } from "./audit.ts";
import { account, auth, organization, signOut } from "./auth.ts";
import { configure, settings } from "./organization.ts";
import { SESSION, identify, nameOf } from "./live.ts";
import { allows } from "./policy.ts";
import { ACTOR, Room, TOKEN, denied, fault, respond, roomOf } from "./room.ts";
import { connect, database, share, sweep } from "./store.ts";
import { genesis } from "./genesis.ts";
import { nativeFormats } from "../../../crates/maktab-web/js/live-files.mjs";

export interface Env {
  ROOMS:DurableObjectNamespace<DocumentRoom>;
  BLOBS:R2Bucket;
  DATABASE_URL:string;
  LIVE_ENABLED:string;
  OIDC_CLIENT_ID:string;
  OIDC_CLIENT_SECRET:string;
  /** JSON, from the name of an organization to its client secret. */
  OIDC_ORG_SECRETS?:string;
  /** JSON, the account IDs of those who run this service. They add organizations. */
  LIVE_OPERATORS?:string;
  ORIGIN:string;
}

/** In place of a document, for the name of an account where there is none yet. */
const NOWHERE="00000000-0000-0000-0000-000000000000";

/** The audit log of somebody's organization, for its admins. */
async function audit(req:Request,env:Env,url:URL) {
  const who=await account(req,env);
  if(!who) return respond({error:"login"},401);
  const org=await organization(env,who.sub);
  if(!org) return respond({error:"missing"},404);
  const after=url.searchParams.get("after")??"0";
  if(!/^\d{1,15}$/.test(after)) return respond({error:"invalid"},400);
  const sql=connect(env.DATABASE_URL), admin=org.admins.includes(who.sub), allowed=admin && who.mfa;
  // Reading it is an event of its own, and so is being refused.
  await append(sql,org.id,{event:"audit_read",outcome:allowed?"success":"denied",actor:who.sub});
  console.info("live.audit.read",{allowed});
  return allowed?respond(await page(sql,org.id,Number(after))):respond({error:admin?"mfa":"denied"},403);
}

export default {
  async fetch(req:Request,env:Env) {
    const url=new URL(req.url);
    if(env.LIVE_ENABLED!=="true" || url.origin!==env.ORIGIN) return denied();
    if((req.method!=="GET" || req.headers.has("upgrade")) && req.headers.get("origin")!==env.ORIGIN) return denied();
    try {
      if(/^\/v1\/live\/(login|callback|logout)$/.test(url.pathname)) return await auth(req,env);
      if(url.pathname==="/v1/live/signout") {
        if(req.method!=="POST") return respond({error:"method"},405);
        const [error,status]=await signOut(req,env)??[];
        return error?respond({error},status):new Response(null,{status:204,headers:{"Cache-Control":"no-store","Referrer-Policy":"no-referrer"}});
      }
      // The regional servers have their log at /v1/audit too. The other name is an older one.
      if(["/v1/audit","/v1/live/audit"].includes(url.pathname)) return req.method==="GET"?await audit(req,env,url):respond({error:"method"},405);
      if(url.pathname==="/v1/live/organization") {
        if(req.method==="GET") return await settings(req,env,url);
        return req.method==="POST"?await configure(req,env):respond({error:"method"},405);
      }
      if(url.pathname==="/v1/live" && ["GET","POST"].includes(req.method)) {
        const owner=await account(req,env);
        if(!owner) return respond({error:"login"},401);
        const name=(await identify(NOWHERE+owner.sub)).slice(0,12), meant=req.headers.get(ACTOR);
        const create=async()=>{
          const {id,app,model,copy,source}=await genesis(req,loro);
          await share(connect(env.DATABASE_URL),env.BLOBS,id,owner.sub,app,model.bytes,copy,await Room.mark(model,0,copy),source);
          console.info("live.create.ok");
          return respond({id},201);
        };
        // Whoever wants to be invited has to know what to tell the owner: that is the subject.
        const known=async()=>{
          const answer=respond({subject:owner.sub,account:name,originalUploadFormats:Object.values(nativeFormats)});
          answer.headers.set(SESSION,await nameOf(owner.digest));
          return answer;
        };
        // A new document is of the account that began it, or of nobody. And consent to send an original is of
        // one sign-in. Nothing is read before that.
        const sitting=req.method==="POST"?req.headers.get(SESSION):null;
        const other=meant!==null && meant!==name?"actor":sitting!==null && sitting!==await nameOf(owner.digest)?"session":"";
        const answer=other?respond({error:other},412):req.method==="POST"?await create().catch(fault):await known();
        answer.headers.set(ACTOR,name);
        return answer;
      }
      // The secret goes on in the fragment, which no server and no log gets to see.
      if(TOKEN.test(url.pathname) && req.method==="GET") return new Response(null,{status:303,headers:{
        Location:env.ORIGIN+"/#s/"+url.pathname.slice(3),"Referrer-Policy":"no-referrer","Cache-Control":"no-store"}});
      const room=roomOf(url.pathname);
      return room?await env.ROOMS.get(env.ROOMS.idFromName(room)).fetch(req):respond({error:"missing"},404);
    } catch(error) { return fault(error); }
  },
  async scheduled(_event:ScheduledController,env:Env) {
    if(env.LIVE_ENABLED!=="true") return;
    await sweep(connect(env.DATABASE_URL),env.BLOBS);
    console.info("live.sweep.ok");
  },
};

/** One room, on the sockets and the storage of a Durable Object. */
export class DocumentRoom extends DurableObject<Env> {
  private room:Room|undefined;
  private at(id:string) {
    return this.room??=new Room({id,loro,origin:this.env.ORIGIN,storage:this.ctx.storage,allows,
      store:database(connect(this.env.DATABASE_URL),this.env.BLOBS,id),
      sockets:()=>this.ctx.getWebSockets(),
      account:req=>account(req,this.env),
      upgrade:(peer,protocol)=>{
        const [client,server]=Object.values(new WebSocketPair());
        this.ctx.acceptWebSocket(server);
        server.serializeAttachment(peer);
        this.ctx.waitUntil(this.at(id).ready(server));
        return new Response(null,{status:101,webSocket:client,headers:{"Sec-WebSocket-Protocol":protocol}});
      }});
  }
  async fetch(req:Request) {
    if(this.env.LIVE_ENABLED!=="true" || new URL(req.url).origin!==this.env.ORIGIN) return denied();
    const id=roomOf(new URL(req.url).pathname);
    return id?this.at(id).fetch(req):denied();
  }
  async webSocketMessage(socket:WebSocket,message:ArrayBuffer|string) {
    await this.at(socket.deserializeAttachment().room).message(socket,message);
  }
  async webSocketClose(socket:WebSocket) {
    socket.close();
    await this.at(socket.deserializeAttachment().room).left(socket);
  }
  /** Forget tickets and wrong passcodes when their time is over. */
  async alarm() {
    const store=this.ctx.storage;
    let startAfter:string|undefined, next=Infinity;
    for(;;) {
      const page=await store.list<{expires:number}>({startAfter,limit:100});
      const expired:string[]=[];
      for(const [key,item] of page) {
        startAfter=key;
        if(item.expires<=Date.now()) expired.push(key); else next=Math.min(next,item.expires);
      }
      if(expired.length) await store.delete(expired);
      if(page.size<100) break;
    }
    if(Number.isFinite(next)) await store.setAlarm(Math.min(next,Date.now()+60000));
  }
}
