import { registerHooks } from "node:module";
import { strict as assert } from "node:assert";
import test from "node:test";
import { allows, loro } from "./harness.ts";
import { PROTOCOL as LIVE, authorize, edits, identify, seat, validateUpgrade } from "../src/live.ts";
import { PROTOCOL as COLLAB, Outbound } from "../../../crates/maktab-web/js/live-wire.mjs";
import { Model } from "../../../crates/maktab-web/js/live-document.mjs";

// Only what Cloudflare and the network provide is replaced. The Worker, the Durable Object, the
// room and the statements they send are the real ones. These tests have no database or secret.
const g=globalThis as any;
g.loro=loro; g.allows=allows;
const imports=new Map([
  ["cloudflare:workers","export class DurableObject { constructor(ctx,env){Object.assign(this,{ctx,env})} }"],
  ["loro-crdt","export const {LoroDoc,Cursor,VersionVector,encodeFrontiers,decodeFrontiers}=globalThis.loro"],
  ["@neondatabase/serverless","export const neon=()=>globalThis.sql"],
  ["./auth.ts",`export const account=async req=>req.headers.get('x-fixture')?{sub:req.headers.get('x-fixture'),digest:'session',mfa:req.headers.has('x-mfa')}:null;
    export const organization=async(env,sub)=>globalThis.org;export const auth=()=>{throw Error()};
    export const HANDLE=/^$/, discover=auth, secretOf=auth, signOut=auth`],
  ["./policy.ts","export const allows=globalThis.allows"],
]);
const hooks=registerHooks({resolve(specifier,ctx,next) {
  if(imports.has(specifier) && ctx.parentURL?.includes("/src/")) return {shortCircuit:true,url:"data:text/javascript,"+encodeURIComponent(imports.get(specifier)!)};
  return next(specifier,ctx);
}});
const {default:host,DocumentRoom}=await import("../src/index.ts") as any;
hooks.deregister();

const origin="https://example.test";
const nodes=[{ref:"0",kind:"paragraph",text:"hidden"}];
const request=(path:string,body?:any,subject="alice",headers={})=>new Request(origin+path,{method:body?"POST":"GET",
  body:body && JSON.stringify(body),headers:{origin,"content-type":"application/json","x-fixture":subject,...headers}});

async function fixture({reject="" }={}) {
  const id="af81117a-bc7c-411e-b777-12f9af801171";
  const calls:[string,any[]][]=[], blobs=new Map<string,any>(), storage:any=new Map(), sockets:any[]=[], changes:any[]=[];
  const envelopes=new Map<string,any>();
  const row:any={rev:"0",policy:{owner:"alice",grants:{},links:{}}};
  storage.put=async(k:string,v:any)=>storage.set(k,v);
  storage.list=async()=>new Map(storage);
  storage.getAlarm=async()=>null;
  storage.setAlarm=async()=>{};
  g.sql=async(parts:string[],...args:any[])=>{
    const text=parts.join("?").replace(/\s+/g," ").trim();
    calls.push([text,args]);
    if(text.startsWith("INSERT INTO maktab_live.recovery_envelopes")) {
      const [room,subject,generation,material]=args, key=room+"/"+subject;
      if(!envelopes.has(key)) envelopes.set(key,{generation,material});
      return [envelopes.get(key)];
    }
    if(text.startsWith("SELECT rev,policy")) return row.checkpoint?[structuredClone(row)]:[];
    if(text.startsWith("SELECT digest")) return JSON.parse(args[0]).map((digest:string)=>({digest}));
    if(text.startsWith("SELECT rev,id,encode")) return changes.filter(c=>c.rev>args[1]).slice(0,args[2]);
    if(text.startsWith("SELECT rev,subject") || text.startsWith("SELECT subject")) return [];
    if(text.startsWith("SELECT thread,comment") || text.startsWith("SELECT DISTINCT x")) return [];
    if(text.startsWith("INSERT INTO maktab_live.uploads") || text.startsWith("DELETE FROM maktab_live")) return [];
    if(text.startsWith("INSERT INTO maktab_live.rooms")) {
      if(reject) throw Object.assign(Error("SECRET sql text"),{code:reject});
      Object.assign(row,{policy:JSON.parse(args[2]),checkpoint:JSON.parse(args[4]),source_sha256:args[5],source_format:args[6],manifest_digest:args[7],import_profile:args[8]});
      return [{id:args.at(-1)}];
    }
    if(text.startsWith("WITH written")) {
      const [,,,,,change,subject,,,,offer,data]=args;
      row.rev=String(Number(row.rev)+1);
      changes.push({rev:Number(row.rev),id:change,subject,offer,data});
      // Whatever the room asked for, the database has the last word on who may be told.
      return [{policy:structuredClone(row.policy),...text.includes("maktab_live.mentions") && {mentions:JSON.parse(args[13])}}];
    }
    throw Error("unexpected SQL "+text);
  };
  const instances=new Map<string,any>();
  const env={LIVE_ENABLED:"true",ORIGIN:origin,BLOBS:{put:async(k:string,v:any)=>blobs.set(k,v),delete:async(k:string)=>blobs.delete(k),
    get:async(k:string)=>blobs.has(k)?new Response(blobs.get(k)):null},
    ROOMS:{idFromName:(name:string)=>name,get:(room:string)=>{
      if(!instances.has(room)) instances.set(room,new DocumentRoom({storage,getWebSockets:()=>sockets,waitUntil(){},acceptWebSocket(){}},env));
      return instances.get(room);
    }}} as any;
  /** Put one document there, as `alice`. */
  const open=async()=>{
    const res=await host.fetch(request("/v1/live",{app:"nosos",nodes}),env);
    assert.equal(res.status,201);
    return (await res.json()).id;
  };
  return {id,row,env,blobs,storage,calls,sockets,open,room:(id:string)=>env.ROOMS.get(id)};
}

test("off and wrong-origin requests stop before SQL or R2",async()=>{
  const {env,blobs,calls}=await fixture();
  const req=request("/v1/live",{app:"nosos",nodes});
  assert.equal((await host.fetch(req,{...env,LIVE_ENABLED:"false"})).status,403);
  req.headers.set("origin","https://example.org");
  assert.equal((await host.fetch(req,env)).status,403);
  assert.equal(blobs.size+calls.length,0);
});

test("a rejected share cannot leave its original in R2, and says nothing about the database",async()=>{
  for(const [reject,status] of [["MK429",429],["MK413",413]] as const) {
    const {env,blobs}=await fixture({reject});
    const res=await host.fetch(request("/v1/live",{app:"nosos",nodes}),env);
    assert.equal(res.status,status);
    assert.ok(!(await res.text()).includes("SECRET"));
    assert.equal(blobs.size,0);
  }
  const {env,blobs}=await fixture();
  for(const body of [{app:"nosos"},{app:"other",nodes},{app:"nosos",nodes:[{ref:"0",kind:"sheet"}]},{app:"nosos",nodes:[{ref:"0",kind:"paragraph",hidden:"x"}]}])
    assert.equal((await host.fetch(request("/v1/live",body),env)).status,400);
  assert.equal(blobs.size,0);
});

test("passcode failures are bounded per link, including across object restarts",async()=>{
  const f=await fixture();
  const id=await f.open(), secret=id.replaceAll("-","")+"a".repeat(64), digest=await identify(secret);
  f.row.policy.links[digest]={expires:Date.now()+10000,pass:"unknown"};
  for(let i=0;i<5;i++) assert.equal((await host.fetch(request("/s/"+secret,{password:"bad"},""),f.env)).status,403);
  assert.equal((await host.fetch(request("/s/"+secret,{password:"bad"},""),f.env)).status,429);
  const opened=await host.fetch(request("/s/"+secret,undefined,""),f.env);
  assert.deepEqual([opened.status,opened.headers.get("location")],[303,origin+"/#s/"+secret]);
});

test("an edit goes through the object to a viewer as clean JSON, and an ended session is closed",async()=>{
  const f=await fixture();
  const id=await f.open(), seen:any[]=[];
  Object.assign(f.row.policy.grants,{bob:{role:"viewer",expires:Date.now()+30000}});
  const socket=(sub:string,mode:string)=>{
    let kept:any={room:id,sub,digest:"session",actor:sub,mode,role:mode==="live"?"viewer":"editor",waiting:false,joined:seen.length,heard:0,said:0,open:true,
      session:crypto.randomUUID()};
    return {deserializeAttachment:()=>structuredClone(kept),serializeAttachment:(v:any)=>{kept=structuredClone(v);},
      send:(b:Uint8Array)=>seen.push([sub,b]),close:(code:number)=>seen.push([sub,code])};
  };
  const owner=socket("alice","collab");
  f.sockets.push(owner,socket("bob","live"),socket("mallory","live"));
  const bytes=f.blobs.get("initial/"+id), model=new Model(loro,{id,peer:77,bytes}), out=new Outbound(id), stamp=model.stamp();
  const send=(data:Uint8Array)=>f.room(id).webSocketMessage(owner,data.slice().buffer);
  await send(out.frame("hello",{codec:stamp.codec,schema:1,peer:77,vector:stamp.vector,frontier:stamp.frontier,last_lsn:0,generation:0,capabilities:0}));
  const {opId}=await import("../../../crates/maktab-web/js/live-wire.mjs");
  const [{base,intent,update,counter}]=model.edit(model.list()[0].id,"new");
  for(const frame of await out.offer({op_id:await opId(id,77,counter),peer:77,counter,base,intent,policy_rev:0},update)) await send(frame);
  const to=(who:string)=>seen.filter(([sub])=>sub===who).map(([,value])=>value);
  assert.deepEqual(to("mallory"),[4003]);
  const patch=JSON.parse(new TextDecoder().decode(to("bob").at(-1)));
  assert.deepEqual([patch.kind,patch.rev,patch.upserts[0].text],["patch",1,"new"]);
  assert.ok(!to("bob").some(value=>Buffer.from(value).toString("latin1").includes("hidden")));
  const late=await host.fetch(request("/v1/live/"+id+"/projection",undefined,"bob"),f.env);
  assert.equal(late.status,200);
  assert.ok(!(await late.text()).includes("hidden"));
  for(const [leaf,status] of [["checkpoint",403],["room",200]] as const)
    assert.equal((await host.fetch(request("/v1/live/"+id+"/"+leaf,undefined,"bob"),f.env)).status,status);
  assert.equal((await host.fetch(request("/v1/live/"+id+"/invite",{subject:"eve",role:"owner",expires:Date.now()+9999},"bob"),f.env)).status,403);
  // No text of the document is in what the statements carry besides the update and its offer.
  assert.ok(f.calls.filter(([text])=>!text.startsWith("WITH written")).every(([,args])=>!JSON.stringify(args).includes("new")));
});

test("expired links, stopped rooms, downgraded users, wrong origin and protocol fail closed",async()=>{
  const meta:any={owner:"owner",grants:{two:{role:"commenter",expires:200}},links:{test:{expires:120}}};
  assert.equal(authorize(meta,{sub:"two"},100),"commenter");
  assert.equal(authorize(meta,{sub:"two"},200),null);
  assert.equal(authorize(meta,{sub:"owner",expires:100},100),null);
  assert.equal(authorize(meta,{link:"test"},119),"viewer");
  assert.equal(authorize(meta,{link:"test"},120),null);
  assert.equal(authorize(meta,{link:"constructor"},1),null);
  assert.equal(authorize({...meta,stopped:true},{sub:"owner"},100),null);
  assert.deepEqual(["owner","editor","commenter","viewer",null].map(role=>edits(role as any)),[true,true,false,false,false]);
  const headers={origin:"https://example.org",upgrade:"websocket","sec-websocket-protocol":LIVE}, both=[LIVE,COLLAB];
  assert.equal(validateUpgrade(new Headers(headers),headers.origin,both),LIVE);
  assert.equal(validateUpgrade(new Headers({...headers,"sec-websocket-protocol":COLLAB}),headers.origin,both),COLLAB);
  assert.equal(validateUpgrade(new Headers(headers),"https://invalid.example",both),null);
  assert.equal(validateUpgrade(new Headers({...headers,"sec-websocket-protocol":"other"}),headers.origin,both),null);
  assert.notEqual(await identify("secret"),"secret");
  assert.deepEqual([seat("editor",99),seat("editor",100),seat("owner",100),seat("commenter",100)],["editor","viewer","owner","commenter"]);
});

test("only signed-in accounts see their invitation ID and the supported original uploads",async()=>{
  const {env,calls}=await fixture();
  const res=await host.fetch(request("/v1/live",undefined,"bob"),env);
  const account=(await identify("00000000-0000-0000-0000-000000000000bob")).slice(0,12);
  assert.equal(res.headers.get("live-actor"),account);
  assert.deepEqual([res.status,await res.json(),res.headers.get("cache-control")],
    [200,{subject:"bob",account,originalUploadFormats:["docx","xlsx","pptx","vsdx","pdf"]},"no-store"]);
  const guest=await host.fetch(request("/v1/live",undefined,""),env);
  assert.deepEqual([guest.status,await guest.json()],[401,{error:"login"}]);
  assert.equal((await host.fetch(new Request(origin+"/v1/live",{method:"DELETE",headers:{origin}}),env)).status,404);
  assert.equal(calls.length,0);
});

test("a document is created for the account that began it, or not at all",async()=>{
  const f=await fixture(), body={app:"nosos",nodes};
  const {account}=await (await host.fetch(request("/v1/live"),f.env)).json();
  const send=(who:string,headers={},data:any=body)=>host.fetch(request("/v1/live",data,who,headers),f.env);
  // Not even looked at: this body is refused if somebody reads it.
  for(const data of [body,{app:"unknown"}]) {
    const other=await send("bob",{"live-actor":account},data);
    assert.deepEqual([other.status,await other.json()],[412,{error:"actor"}]);
    assert.notEqual(other.headers.get("live-actor"),account);
  }
  const nobody=await send("",{"live-actor":account});
  assert.deepEqual([nobody.status,nobody.headers.get("live-actor")],[401,null]);
  assert.deepEqual([f.calls.length,f.blobs.size],[0,0]);
  const made=await send("alice",{"live-actor":account});
  assert.deepEqual([made.status,made.headers.get("live-actor")],[201,account]);
  assert.equal(f.row.policy.owner,"alice");
  const invalid=await send("alice",{"live-actor":account},{app:"unknown"});
  assert.deepEqual([invalid.status,invalid.headers.get("live-actor")],[400,account]);
  // A client from before this says nothing, and creates as it always did.
  const older=await fixture();
  assert.equal((await host.fetch(request("/v1/live",body,"bob"),older.env)).status,201);
  assert.equal(older.row.policy.owner,"bob");
});

test("native review seals a separate source, unavailable to readers and link tickets",async()=>{
  const {nativeSource}=await import("../../../crates/maktab-web/js/live-files.mjs");
  const {readFileSync}=await import("node:fs");
  const original=new Uint8Array(readFileSync("tests/web/fixtures/desktop/Loom Yard.docx"));
  const f=await fixture(), legacy=await f.open();
  const room=async(id:string,who="alice")=>{
    const info=await host.fetch(request("/v1/live/"+id+"/room",undefined,who),f.env);
    assert.equal(info.status,200);
    assert.equal(info.headers.get("cache-control"),"no-store");
    return info.json();
  };
  assert.equal(f.blobs.has("source/"+legacy),false);
  assert.equal((await room(legacy)).sourceFormat,undefined);
  assert.equal((await host.fetch(request("/v1/live/"+legacy+"/source"),f.env)).status,404);
  const upload=await nativeSource(original,"docx");
  const send=(body:Uint8Array,headers:any)=>host.fetch(new Request(origin+"/v1/live",{method:"POST",body,
    headers:{origin,"x-fixture":"alice",...headers}}),f.env);
  assert.equal((await send(original,{...upload.headers,"import-profile":"visible-only"})).status,400);
  assert.equal((await send(original,{...upload.headers,"manifest-digest":"0".repeat(64)})).status,400);
  assert.equal((await send(original.slice(1),upload.headers)).status,400);
  assert.equal((await send(new Uint8Array(25000001),upload.headers)).status,413);
  const res=await send(original,upload.headers);
  assert.equal(res.status,201);
  assert.equal(res.headers.get("cache-control"),"no-store");
  const {id}=await res.json(), path="/v1/live/"+id+"/", key="source/"+id;
  assert.deepEqual(f.blobs.get(key),original);
  assert.equal(f.row.import_profile,"native-review");
  assert.match(f.row.source_sha256,/^[a-f0-9]{64}$/);
  assert.equal(f.row.source_format,"docx");
  assert.equal(f.row.manifest_digest,upload.headers["manifest-digest"]);
  const expires=Date.now()+60000;
  for(const role of ["viewer","commenter","editor"]) f.row.policy.grants[role]={role,expires};
  for(const who of ["alice","editor"]) {
    assert.equal((await room(id,who)).sourceFormat,"docx");
    const reply=await host.fetch(request(path+"source",undefined,who),f.env);
    assert.equal(reply.headers.get("cache-control"),"no-store");
    assert.equal(reply.headers.get("source-sha256"),f.row.source_sha256);
    assert.deepEqual(new Uint8Array(await reply.arrayBuffer()),original);
  }
  f.row.policy.grants.editor.role="viewer";
  for(const who of ["viewer","commenter","editor",""]) {
    if(who) assert.equal((await room(id,who)).sourceFormat,undefined);
    assert.equal((await host.fetch(request(path+"source",undefined,who),f.env)).status,403);
    assert.ok(!(await (await host.fetch(request(path+"projection",undefined,who),f.env)).text()).includes(f.row.manifest_digest));
  }
  const token=id.replaceAll("-","")+"b".repeat(64);
  f.row.policy.links[await identify(token)]={expires};
  const ticket=await host.fetch(request("/s/"+token,{},""),f.env);
  const cookie=ticket.headers.get("set-cookie")!.split(";")[0];
  assert.equal((await host.fetch(request(path+"source",undefined,"",{cookie}),f.env)).status,403);
  f.blobs.set(key,Buffer.from("deleted revision and private notes"));
  const bad=await host.fetch(request(path+"source"),f.env);
  assert.equal(bad.status,503);
  assert.doesNotMatch(await bad.text(),/deleted revision/);
});

test("native upload rejects a small ZIP expanding beyond the Worker budget with 413",async()=>{
  const {pack}=await import("./office.ts");
  const {createHash}=await import("node:crypto");
  const {LIMITS}=await import("../../../crates/maktab-web/js/live-document.mjs");
  // No declared inflated size. The actual stream must still be bounded.
  const body=pack({"[Content_Types].xml":" ".repeat(LIMITS.bytes+1)});
  assert.ok(body.length<100000);
  const f=await fixture();
  const response=await host.fetch(new Request(origin+"/v1/live",{method:"POST",body,
    headers:{origin,"x-fixture":"alice","content-type":"application/octet-stream","import-profile":"native-review",
      "source-format":"docx","source-sha256":createHash("sha256").update(body).digest("hex"),"manifest-digest":"0".repeat(64)}}),f.env);
  assert.equal(response.status,413);
  assert.equal(f.blobs.size,0);
});

test("recovery keys require an enabled host, origin and signed-in writer and stay private",async()=>{
  const f=await fixture(), id=await f.open(), path="/v1/live/"+id+"/recovery/key";
  const expires=Date.now()+60000;
  for(const role of ["editor","viewer","commenter"]) f.row.policy.grants[role]={role,expires};
  const post=(who:string,headers={})=>host.fetch(request(path,{},who,headers),f.env);
  assert.equal((await host.fetch(request(path,{}),{...f.env,LIVE_ENABLED:"false"})).status,403);
  assert.equal((await post("alice",{origin:"https://wrong.test"})).status,403);
  assert.equal((await post("")).status,401);
  for(const who of ["viewer","commenter","other"]) assert.equal((await post(who)).status,403);
  const response=await post("alice");
  assert.equal(response.status,200);
  assert.equal(response.headers.get("cache-control"),"no-store");
  const key=await response.json();
  assert.match(key.material,/^[a-f0-9]{64}$/);
  assert.equal(key.sole,true);
  assert.deepEqual(await (await post("alice")).json(),key);
  assert.notEqual((await (await post("editor")).json()).material,key.material);
  assert.ok(!(await (await host.fetch(request("/v1/live/"+id+"/projection"),f.env)).text()).includes(key.material));
});

test("a comment and whom it names go to the database in one statement, and reading them back is bounded",async()=>{
  const f=await fixture(), id=await f.open(), expires=Date.now()+60000;
  Object.assign(f.row.policy.grants,{vera:{role:"viewer",expires},carl:{role:"commenter",expires}});
  const [node]=(await (await host.fetch(request("/v1/live/"+id+"/projection"),f.env)).json()).nodes;
  const comment=crypto.randomUUID();
  const res=await host.fetch(request("/v1/live/"+id+"/comments",{id:comment,kind:"comment",text:"@vera @stranger",
    anchor:{target:node.id,start:0,end:1,rev:0}},"carl"),f.env);
  assert.equal(res.status,200);
  const writes=f.calls.filter(([text])=>text.startsWith("WITH written"));
  assert.equal(writes.length,1);
  assert.match(writes[0][0],/INSERT INTO maktab_live\.changes.*INSERT INTO maktab_live\.mentions/);
  // The policy under the lock decides, not the one that the room had read.
  assert.match(writes[0][0],/RETURNING rev,policy.*maktab_live\.role_of\(written\.policy,m\.subject,clock_timestamp\(\)\) IS NOT NULL/);
  assert.equal(writes[0][0].split("?").length,writes[0][1].length+1);
  assert.ok(writes[0][1].includes('["vera"]'));
  assert.ok(!JSON.stringify(writes[0][1]).includes("stranger"));
  await host.fetch(request("/v1/live/"+id+"/mentions",undefined,"vera"),f.env);
  const read=f.calls.find(([text])=>text.startsWith("SELECT thread,comment"))!;
  assert.match(read[0],/ORDER BY created_at DESC,comment DESC LIMIT \?$/);
  assert.deepEqual(read[1].slice(0,2),[id,"vera"]);
});

test("what names nobody is written without the table of mentions",async()=>{
  const f=await fixture(), id=await f.open(), path="/v1/live/"+id+"/";
  const [node]=(await (await host.fetch(request(path+"projection"),f.env)).json()).nodes;
  for(const text of ["no name","@stranger"]) assert.equal((await host.fetch(request(path+"comments",{id:crypto.randomUUID(),kind:"comment",text,
    anchor:{target:node.id,start:0,end:1,rev:Number(f.row.rev)}}),f.env)).status,200);
  const writes=f.calls.filter(([text])=>text.startsWith("WITH written"));
  assert.equal(writes.length,2);
  for(const [text,args] of writes) {
    assert.doesNotMatch(text,/mentions/);
    assert.equal(text.split("?").length,args.length+1);
  }
  assert.equal(f.row.rev,"2");
});

test("a decision that only an editor may make says so in its event",async()=>{
  const f=await fixture(), id=await f.open(), path="/v1/live/"+id+"/", expires=Date.now()+60000;
  f.row.policy.grants.carl={role:"commenter",expires};
  const [node]=(await (await host.fetch(request(path+"projection"),f.env)).json()).nodes;
  const thread=crypto.randomUUID();
  const post=(who:string,body:any)=>host.fetch(request(path+"comments",{id:crypto.randomUUID(),...body},who),f.env);
  assert.equal((await post("carl",{id:thread,kind:"comment",text:"x",anchor:{target:node.id,start:0,end:1,rev:0}})).status,200);
  for(const who of ["carl","alice"]) assert.equal((await post(who,{kind:"resolve",thread,resolved:who==="carl"})).status,200);
  const events=f.calls.filter(([text])=>text.startsWith("WITH written")).map(([,args])=>JSON.parse(args[7]));
  assert.deepEqual(events,[{kind:"comment"},{kind:"resolve"},{kind:"resolve",editor_only:true}]);
});
