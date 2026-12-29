import { registerHooks } from "node:module";
import { strict as assert } from "node:assert";
import test from "node:test";
import { identify, initial } from "../src/live.ts";
import { edit } from "../../../crates/maktab-web/js/live-model.mjs";

// Stub transport bindings only. These tests run without a DB, secrets, or network.
const imports = new Map([
  ["cloudflare:workers","export class DurableObject { constructor(ctx,env){Object.assign(this,{ctx,env})} }"],
  ["@neondatabase/serverless","export const neon=()=>globalThis.fixture.sql"],
  ["./auth.ts","export const account=async req=>req.headers.get('x-fixture')?{sub:req.headers.get('x-fixture'),digest:'session'}:null;export const auth=()=>{throw Error()}"],
  ["./policy.ts","export const allows=role=>!!role"],
]);
const hooks=registerHooks({
  resolve(specifier,ctx,next){
    if(imports.has(specifier)) return {shortCircuit:true,url:"data:text/javascript,"+encodeURIComponent(imports.get(specifier))};
    return next(specifier,ctx);
  }
});
const {default:host,DocumentRoom}=await import("../src/index.ts");
hooks.deregister();
const id="af81117a-bc7c-411e-b777-12f9af801171";
const origin="https://example.test";
const url="/v1/live/"+id;
const request=(path,body?,subject="alice")=>new Request(origin+path,{
  headers:{origin,"content-type":"application/json","x-fixture":subject},
  method:body?"POST":"GET",body:body?JSON.stringify(body):undefined,
});

function fixture(){
  const row={state:initial("nosos",{body:"hidden"}),policy:{owner:"alice",grants:{},links:{}}};
  const calls=[],blobs=new Map(),storage=new Map(),sockets=[];
  storage.put=storage.set.bind(storage);
  storage.getAlarm=async()=>null;
  storage.setAlarm=async()=>{};
  const db={
    sql:async(parts,...args)=>{
      const text=parts.join("?").trim();
      calls.push(text);
      if(text.startsWith("SELECT state")) return [structuredClone(row)];
      if(text.startsWith("SELECT 1")) return [{}];
      if(text.startsWith("SELECT subject")) return [];
      if(text.startsWith("INSERT INTO maktab_live.uploads") || text.startsWith("DELETE FROM maktab_live.uploads")) return [];
      if(text.startsWith("INSERT INTO maktab_live.rooms")) throw Object.assign(Error(),{code:"MK429"});
      if(text.startsWith("WITH written")){
        row.state=JSON.parse(args[0]);
        return [{rev:row.state.rev}];
      }
      throw Error("unexpected SQL");
    }
  };
  globalThis.fixture=db;
  const env={LIVE_ENABLED:"true",ORIGIN:origin,BLOBS:{
    put:async(key,bytes)=>blobs.set(key,bytes),
    delete:async key=>blobs.delete(key),
  },ROOMS:{idFromName:name=>name,get:room=>{assert.equal(room,id);return instance;}}};
  const instance=new DocumentRoom({storage,getWebSockets:()=>sockets},env);
  return {row,env,instance,blobs,storage,calls,sockets};
}
test("off and wrong-origin requests stop before SQL or R2",async()=>{
  const {env,blobs,calls}=fixture();
  const req=request("/v1/live",{app:"nosos",fields:{body:"a"}});
  assert.equal((await host.fetch(req,{...env,LIVE_ENABLED:"false"})).status,403);
  req.headers.set("origin","https://example.org");
  assert.equal((await host.fetch(req,env)).status,403);
  assert.equal(blobs.size+calls.length,0);
});
test("a rejected share cannot leave its original in R2",async()=>{
  const {env,blobs}=fixture();
  const res=await host.fetch(request("/v1/live",{app:"nosos",fields:{body:"a"}}),env);
  assert.equal(res.status,429);
  assert.equal(blobs.size,0);
});
test("passcode failures are bounded per link, including across object restarts",async()=>{
  const {row,env}=fixture();
  const secret=id.replaceAll("-","")+"a".repeat(64);
  const digest=await identify(secret);
  row.policy.links[digest]={expires:Date.now()+10000,pass:"unknown"};
  for(let i=0;i<5;i++) assert.equal((await host.fetch(request("/s/"+secret,{password:"bad"},""),env)).status,403);
  assert.equal((await host.fetch(request("/s/"+secret,{password:"bad"},""),env)).status,429);
});
test("a committed edit reaches the current viewer and closes a revoked session",async()=>{
  const {row,sockets,instance,env}=fixture();
  const seen=[];
  row.policy.grants.bob={role:"viewer",expires:Date.now()+30000};
  function socket(sub){
    return {deserializeAttachment:()=>({sub,room:id,actor:sub,digest:"session"}),
      send:bytes=>seen.push([sub,JSON.parse(new TextDecoder().decode(bytes))]),
      close:code=>seen.push([sub,code])};
  }
  const owner=socket("alice");
  sockets.push(owner,socket("bob"),socket("mallory"));
  const e=edit("body",row.state.fields.body,"new");
  await instance.webSocketMessage(owner,new TextEncoder().encode(JSON.stringify(e)).buffer);
  assert.equal(seen[0][1].ack,e.id);
  assert.equal(seen[1][1].fields.body.text,"new");
  assert.ok(!JSON.stringify(seen).includes("hidden"));
  assert.deepEqual(seen.at(-1),["mallory",4003]);
  const late=await host.fetch(request(url+"/projection",null,"bob"),env);
  assert.equal(late.status,200);
  assert.ok(!(await late.text()).includes("hidden"));
  const refusal=await host.fetch(request(url+"/changes",e,"bob"),env);
  assert.equal(refusal.status,403);
});
