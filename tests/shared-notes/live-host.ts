// The real room, the staged release and its Content Security Policy, on this computer only. The
// database, the blob store and sign-in are the ones in memory of the room's own tests.
import { createServer } from "node:http";
import { createHash } from "node:crypto";
import { once } from "node:events";
import { mkdtempSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { WebSocketServer } from "ws";
import { STRICT_CSP } from "../../workers/edge-gateway/src/shell.ts";
import { stageRelease } from "../../workers/edge-gateway/scripts/stage-release.ts";
import { SESSION, identify, nameOf } from "../../workers/cloud-server/src/live.ts";
import { Room, denied, fault, respond, roomOf } from "../../workers/cloud-server/src/room.ts";
import { genesis } from "../../workers/cloud-server/src/genesis.ts";
import { MemoryStore, allows, loro } from "../../workers/cloud-server/tests/harness.ts";
import { Model } from "../../crates/maktab-web/js/live-document.mjs";
import { nativeFormats } from "../../crates/maktab-web/js/live-files.mjs";

/** The release as it is published, but with a stand-in for the launcher's own WASM. */
export function release() {
  mkdirSync("target",{recursive:true});
  const dir=mkdtempSync(join("target","live-page-")), out=join(dir,"out");
  writeFileSync(join(dir,"maktab-web_bg.wasm"),Buffer.from([0,97,115,109,1,0,0,0]));
  writeFileSync(join(dir,"maktab-web.js"),`export default async function init(){
    const [,lang,app]=location.pathname.split("/");
    document.documentElement.lang=lang; document.documentElement.dir=lang==="ar"?"rtl":"ltr";
    document.body.innerHTML='<nav class="toolbar-row"></nav><main id="main-workspace"></main>';
    document.querySelector("main").dataset.editor=app;
    // The shortcuts of the application must not hear what is typed in the panel.
    globalThis.leaked=[];
    for(const type of ["keydown","input","paste"]) window.addEventListener(type,()=>globalThis.leaked.push(type));
  }`);
  stageRelease(dir,out,undefined,true);
  return {out,remove:()=>rmSync(dir,{recursive:true,force:true})};
}
const TYPES:Record<string,string>={js:"text/javascript; charset=utf-8",css:"text/css; charset=utf-8",wasm:"application/wasm",json:"application/json",
  svg:"image/svg+xml",woff2:"font/woff2",html:"text/html; charset=utf-8",txt:"text/plain; charset=utf-8"};

export async function host(out:string) {
  if(process.env.MAKTAB_LOCAL_SHARED!=="1") throw Error("Set MAKTAB_LOCAL_SHARED=1");
  const rooms=new Map<string,any>(), away=new Set<string>(), problems:string[]=[], pages=new Map<string,Buffer>();
  /** The organization of somebody, what the server says is in its audit log, and what it answers
      to a question about one organization or to new settings. */
  const companies=new Map<string,{about:any,log?:(after:number)=>any,ask?:(handle:string|null,settings?:any)=>[number,any]}>();
  const server=createServer((req,res)=>{ answer(req,res).catch(error=>{ problems.push(String(error)); res.destroy(); }); });
  server.listen(0,"127.0.0.1");
  await once(server,"listening");
  const authority="127.0.0.1:"+(server.address() as any).port, origin="http://"+authority;
  const who=(req:any)=>/(?:^|; )who=([a-z]+)/.exec(req.headers.cookie??"")?.[1];
  // A page without TLS cannot have the names and the flag that keep these cookies on one host.
  const incoming=(req:any,body?:Buffer)=>new Request(origin+req.url,{method:req.method,body:body?.length?body:undefined,
    headers:Object.entries(req.headers).filter(([name])=>!/^(connection|keep-alive|transfer-encoding|content-length|host)$/.test(name))
      .map(([name,value])=>[name,name==="cookie"?String(value).replaceAll("live_","__Host-live_"):String(value)] as [string,string])});
  // As with the real ones, the end of a session also ends what was opened with it: a room that
  // asks the database again finds that its digest is no longer signed in.
  let older=false, alike:string[]=[], comment:null|(()=>Promise<string>)=null, fate:""|"refused"|"lost"="", posts=0, creating:null|(()=>Promise<string>)=null, created:null|(()=>Promise<unknown>)=null;
  let unnamed=false, ending:null|(()=>Promise<string>)=null, over:null|(()=>Promise<unknown>)=null;
  /** What a provider calls somebody, if that is not the name of their cookie. */
  const called=new Map<string,string>();
  const turns=new Map<string,number>(), ended=new Set<string>();
  const digest=(sub:string)=>"d-"+sub+"-"+(turns.get(sub)??0);
  const account=async(req:Request)=>{ const sub=/(?:^|; )who=([a-z]+)/.exec(req.headers.get("cookie")??"")?.[1]; return sub && !ended.has(sub)?{sub,digest:digest(sub),expires:Date.now()+3600000}:null; };
  function endSession(sub:string) {
    for(const {store} of rooms.values()) store.signedOut.add(digest(sub));
    turns.set(sub,(turns.get(sub)??0)+1);
  }
  function open(id:string,store:MemoryStore) {
    const storage=new Map<string,any>(), sockets=new Set<any>();
    const room=new Room({id,loro,store:store as any,origin,allows,account,sockets:()=>[...sockets] as any,
      storage:{get:async(k:string)=>storage.get(k),put:async(k:string,v:any)=>{storage.set(k,v);},delete:async(k:string)=>storage.delete(k),
        getAlarm:async()=>1,setAlarm:async()=>{}} as any,
      upgrade:(peer:any,protocol:string)=>({status:101,peer,protocol}) as any});
    rooms.set(id,{room,store,sockets});
  }
  async function answer(req:any,res:any) {
    const url=new URL(req.url,origin), name=who(req);
    if(req.headers.host!==authority || name && away.has(name) && url.pathname.startsWith("/v1/")) return void res.destroy();
    if(req.method==="GET" && (url.pathname.startsWith("/assets/") || url.pathname==="/manifest.json" || /^\/(en|ar)\/\w+$/.test(url.pathname) || url.pathname==="/")) {
      const path=url.pathname.startsWith("/assets/") || url.pathname==="/manifest.json"?url.pathname:"/index.html";
      if(!pages.has(path)) pages.set(path,readFileSync(join(out,path)));
      return void res.writeHead(200,{"Content-Type":TYPES[path.split(".").at(-1)!]??"application/octet-stream","Content-Security-Policy":STRICT_CSP,"X-Content-Type-Options":"nosniff"}).end(pages.get(path));
    }
    if(older) delete req.headers["live-actor"];
    if(comment && req.method==="POST" && url.pathname.endsWith("/comments")) {
      const turn=comment;
      comment=null;
      req.headers.cookie="who="+await turn();
    }
    if(creating && req.method==="POST" && url.pathname==="/v1/live") {
      const turn=creating;
      creating=null;
      req.headers.cookie="who="+await turn();
    }
    if(ending && url.pathname==="/v1/live/signout") {
      const turn=ending;
      ending=null;
      req.headers.cookie="who="+await turn();
    }
    const chunks:Buffer[]=[];
    for await(const chunk of req) chunks.push(chunk);
    const end=req.method==="POST" && url.pathname.endsWith("/comments")?fate:null;
    if(end!==null) posts++;
    if(end==="refused") return void res.writeHead(503,{"Content-Type":"application/json"}).end("{}");
    const request=incoming(req,Buffer.concat(chunks));
    let reply:Response;
    if(url.pathname==="/v1/live") {
      const owner=await account(request), meant=request.headers.get("live-actor");
      const name=owner && (await identify("00000000-0000-0000-0000-000000000000"+owner.sub)).slice(0,12);
      if(req.method!=="GET" && request.headers.get("origin")!==origin) reply=denied();
      else if(!["GET","POST"].includes(req.method)) reply=respond({error:"missing"},404);
      else if(!owner) reply=respond({error:"login"},401);
      else if(meant!==null && meant!==name) reply=respond({error:"actor"},412);
      else if(req.method==="POST" && request.headers.has(SESSION) && request.headers.get(SESSION)!==await nameOf(owner.digest)) reply=respond({error:"session"},412);
      else if(req.method==="GET") {
        reply=respond({subject:called.get(owner.sub)??(alike.includes(owner.sub)?alike[0]:owner.sub),...!older && {account:name},originalUploadFormats:Object.values(nativeFormats)});
        if(!unnamed) reply.headers.set(SESSION,await nameOf(owner.digest));
      }
      else try {
        const {id,model,copy,source}=await genesis(request,loro), store=new MemoryStore();
        store.blobs.set(0,copy);
        store.row={rev:0,bytes:model.bytes,policy:{owner:owner.sub,grants:{},links:{}},checkpoint:await Room.mark(model,0,copy)};
        if(source) {
          const {bytes,...metadata}=source;
          store.original=bytes.slice();
          store.row.source=metadata;
        }
        open(id,store);
        reply=respond({id},201);
        await created?.();
        created=null;
      } catch(error) { reply=fault(error); }
    } else if(url.pathname==="/v1/live/signout" && !unnamed) {
      const sub=who(req), meant=request.headers.get(SESSION);
      if(req.method!=="POST" || request.headers.get("origin")!==origin) reply=denied();
      else if(!meant) reply=respond({error:"invalid"},400);
      else if(!sub) reply=respond({error:"login"},401);
      else if(meant!==await nameOf(digest(sub))) reply=respond({error:"session"},412);
      else {
        // The cookie stays where it is, and is worth nothing until `signIn`.
        endSession(sub);
        ended.add(sub);
        const turn=over;
        over=null;
        await turn?.();
        reply=new Response(null,{status:204,headers:{"Cache-Control":"no-store"}});
      }
    } else if(url.pathname==="/v1/live/logout") {
      const allowed=req.method==="POST" && request.headers.get("origin")===origin;
      if(allowed && name) endSession(name);
      reply=!allowed?denied():
        new Response(null,{status:204,headers:{"Set-Cookie":"who=; HttpOnly; Path=/; SameSite=Lax; Max-Age=0"}});
    } else if(url.pathname==="/v1/live/organization") {
      const company=name?companies.get(name):undefined, handle=url.searchParams.get("handle"), asked=req.method==="POST" || handle!==null;
      const [status,body]=asked?company?.ask?.(handle,req.method==="POST"?await request.json():undefined)??[403,{error:"denied"}]:[200,company?.about??{handle:null}];
      reply=Response.json(body,{status});
    } else if(url.pathname==="/v1/audit") {
      const log=name?companies.get(name)?.log:undefined;
      reply=log?Response.json(log(Number(url.searchParams.get("after")))):Response.json({},{status:404});
    }
    else {
      const found=rooms.get(roomOf(url.pathname)??"");
      const leaf=url.pathname.split("/").slice(4).join("/"), shared=!!name && alike.includes(name);
      // Like a regional server: whoever names nobody gets no key if others have the same name.
      if(found && shared && !older && leaf==="recovery/key" && !request.headers.has("live-actor")) reply=respond({error:"writer"},409);
      else reply=found?await found.room.fetch(request):Response.json({},{status:404});
      if(reply.ok && ["room","recovery/key"].includes(leaf)) {
        const {bound,sole,...told}=await reply.json();
        if(shared) told.actor=createHash("sha256").update(roomOf(url.pathname)+alike[0]).digest("hex").slice(0,12);
        reply=new Response(JSON.stringify({...told,...!older && {bound,sole:sole && !shared}}),{status:reply.status,headers:reply.headers});
      }
      if(older) reply.headers.delete("live-actor");
    }
    // Not a connection that ends: a browser may repeat such a request by itself.
    if(end==="lost") return void res.writeHead(503,{"Content-Type":"application/json"}).end("{}");
    const headers=Object.fromEntries(reply.headers);
    if(headers["set-cookie"]) headers["set-cookie"]=headers["set-cookie"].replace("__Host-","").replace(" Secure;","");
    res.writeHead(reply.status,headers).end(Buffer.from(await reply.arrayBuffer()));
  }
  const sockets=new WebSocketServer({noServer:true,handleProtocols:protocols=>[...protocols][0]});
  server.on("upgrade",async(req,socket,head)=>{
    const found=rooms.get(roomOf(new URL(req.url!,origin).pathname)??""), name=who(req);
    const reply=found && !(name && away.has(name))?await found.room.fetch(incoming(req)):{status:404};
    if(reply.status!==101) return void socket.end("HTTP/1.1 403 Forbidden\r\nConnection: close\r\n\r\n");
    sockets.handleUpgrade(req,socket,head,ws=>{
      let kept=structuredClone(reply.peer);
      const end:any={who:name,ws,send:(data:Uint8Array)=>ws.send(data),close:(code:number,reason?:string)=>{ found.sockets.delete(end); ws.close(code,reason); },
        serializeAttachment:(value:any)=>{ kept=structuredClone(value); },deserializeAttachment:()=>structuredClone(kept)};
      found.sockets.add(end);
      const failed=(error:any)=>problems.push(String(error?.stack??error));
      ws.on("message",(data:Buffer,binary:boolean)=>found.room.message(end,binary?new Uint8Array(data).buffer:data.toString()).catch(failed));
      ws.on("close",()=>{ if(found.sockets.delete(end)) found.room.left(end).catch(failed); });
      found.room.ready(end).catch(failed);
    });
  });
  return {origin,rooms,problems,companies,
    grant(id:string,sub:string,role:string){ rooms.get(id).store.row.policy.grants[sub]={role,expires:Date.now()+3600000}; },
    offline(name:string){ away.add(name); for(const {sockets} of rooms.values()) for(const end of sockets) if(end.who===name) end.ws.terminate(); },
    online(name:string){ away.delete(name); },
    /** A sign-out whose answer never reached the browser: its cookie is still there, and worth nothing. */
    signOut(name:string){ endSession(name); ended.add(name); },
    signIn(name:string){ ended.delete(name); },
    /** Out and in again elsewhere in the same browser: what was opened before belongs to the old session. */
    renew(name:string){ endSession(name); },
    /** A server from before requests could say whom they are meant for. */
    older(now:boolean){ older=now; },
    /** Accounts of different providers that are called the same there. The first is one of ours. */
    namesakes(...names:string[]){ alike=names; },
    /** Comments fail before the room has them, or after. And how many were sent. */
    comments(now:""|"refused"|"lost"){ fate=now; },
    posts:()=>posts,
    /** Two accounts of different providers can have one subject. */
    call(name:string,subject:string){ called.set(name,subject); },
    /** Right before the next document is created, the browser belongs to somebody else. */
    beforeCreate(turn:()=>Promise<string>){ creating=turn; },
    /** When the next document exists, and its maker has not heard of it. */
    afterCreate(turn:()=>Promise<unknown>){ created=turn; },
    /** A server from before sessions had names, which cannot end one of them alone. */
    unnamed(now:boolean){ unnamed=now; },
    /** Right before the next request to sign out is looked at, the browser belongs to somebody else. */
    beforeSignOut(turn:()=>Promise<string>){ ending=turn; },
    /** A session has just ended, and the browser has not heard of it. */
    afterSignOut(turn:()=>Promise<unknown>){ over=turn; },
    /** Right before the next comment is taken, the browser belongs to somebody else. */
    beforeComment(turn:()=>Promise<string>){ comment=turn; },
    /** The document as the database has it: the first version and every change after it. */
    stored(id:string) {
      const {store}=rooms.get(id), model=new Model(loro,{id,peer:7,bytes:store.blobs.get(0)});
      for(const entry of store.entries) model.take(entry.update);
      return model;
    },
    close(){ for(const ws of sockets.clients) ws.terminate(); sockets.close(); server.closeAllConnections(); server.close(); }};
}
