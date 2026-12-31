// What a room does for people around the document: it tells whom a comment names, it ends what
// somebody may no longer do, and it keeps the formula that lost when two were written at once.
import test from "node:test";
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { Net } from "./harness.ts";

const nosos=[{ref:"p0",kind:"paragraph",text:"First paragraph"}];
const jadawel=[{ref:"s1",kind:"sheet",attrs:{name:"Sales","c:0:0":"10","c:1:0":"20"}}];
async function room(t:any,app:string,nodes:any[],people:Record<string,string>={}) {
  const net=await Net.create(app,nodes);
  t.after(()=>net.close());
  for(const [who,role] of Object.entries(people)) net.grant(who,role);
  const path=(leaf:string)=>"/v1/live/"+net.id+"/"+leaf;
  const target=()=>net.sessions[0].view.list()[0].id;
  const say=(who:string,text:string,more:any={})=>net.http(who,path("comments"),{id:crypto.randomUUID(),kind:"comment",text,
    anchor:{target:target(),start:0,end:5,rev:net.store.row.rev},...more});
  return {net,path,target,say};
}
const mentions=async(net:Net,who:string)=>(await (await net.http(who,"/v1/live/"+net.id+"/mentions")).json()).mentions;
const told=(s:any)=>s.events.filter((e:any)=>e.kind==="mention").map(({thread,comment}:any)=>({thread,comment}));
/** The log is not a place for names, comments, formulas or documents. */
function quiet(t:any,...secrets:string[]) {
  const lines:string[]=[];
  for(const level of ["debug","info","warn","error","log"]) t.mock.method(console,level,(...args:any[])=>lines.push(JSON.stringify(args)));
  return ()=>{ for(const s of secrets) assert.ok(!lines.join("\n").includes(s),s); return lines.join("\n"); };
}

// ---- Mentions ----
test("a comment tells everybody it names who may read, once, and nobody else",async t=>{
  const {net,say}=await room(t,"nosos",nosos,{vera:"viewer",carl:"commenter",bob:"editor",erin:"viewer"});
  net.store.row.policy.grants.erin.expires=Date.now()-1;
  const log=quiet(t,"vera","carl","please look");
  const [a,v,b]=["alice","vera","bob"].map(who=>net.join(who));
  await net.settle();
  const id=crypto.randomUUID();
  const hash=createHash("sha256").update(net.id+"bob").digest("hex").slice(0,12);
  const text=`@vera @vera please look, @${hash} @erin @mallory @carl @alice`;
  assert.equal((await say("carl",text,{id})).status,200);
  await net.settle();
  const entry={thread:id,comment:id};
  for(const who of ["vera","bob","alice"]) assert.deepEqual(await mentions(net,who),[entry],who);
  // Not to the one who wrote it, to nobody without access, and nobody learns who has none.
  assert.deepEqual(await mentions(net,"carl"),[]);
  assert.deepEqual(net.store.mentions.map(m=>m.subject).sort(),["alice","bob","vera"]);
  for(const who of ["erin","mallory"]) assert.equal((await net.http(who,"/v1/live/"+net.id+"/mentions")).status,403);
  for(const s of [a,v,b]) assert.deepEqual(told(s),[entry],s.who);
  // The answer got lost: the same comment once more names nobody again.
  assert.equal((await say("carl",text,{id})).status,200);
  assert.equal(net.store.mentions.length,3);
  assert.match(log(),/live\.mention\.recorded/);
});

test("a reply names people as well, and what was seen is not told again",async t=>{
  const {net,say}=await room(t,"nosos",nosos,{vera:"viewer",carl:"commenter"});
  net.join("alice");
  const v=net.join("vera");
  await net.settle();
  const thread=crypto.randomUUID(), reply=crypto.randomUUID();
  await say("carl","nobody here",{id:thread});
  assert.deepEqual(net.store.mentions,[]);
  assert.equal((await net.http("carl","/v1/live/"+net.id+"/comments",{id:reply,kind:"reply",thread,text:"for @vera"})).status,200);
  await net.settle();
  assert.deepEqual(await v.mentions(),[{thread,comment:reply}]);
  // Somebody else cannot answer for her.
  assert.equal((await net.http("carl","/v1/live/"+net.id+"/mentions",{comment:reply})).status,200);
  assert.deepEqual(await v.mentions(),[{thread,comment:reply}]);
  await v.seen(reply);
  assert.deepEqual(await v.mentions(),[]);
  assert.equal((await net.http("vera","/v1/live/"+net.id+"/mentions",{comment:"x"})).status,400);
});

test("who lost access reads no mention, and one that waits is there after a restart",async t=>{
  const {net,say}=await room(t,"nosos",nosos,{vera:"viewer",carl:"commenter"});
  net.join("alice");
  await net.settle();
  await say("carl","@vera");
  net.wake();
  assert.equal((await mentions(net,"vera")).length,1);
  net.grant("vera",null);
  net.wake();
  assert.equal((await net.http("vera","/v1/live/"+net.id+"/mentions")).status,403);
});

// ---- Access ----
test("an edit that meets a downgrade at the database is not written, and only its writer starts over",async t=>{
  const {net,target}=await room(t,"nosos",nosos,{bob:"editor",carol:"editor"});
  const [a,b,c]=["alice","bob","carol"].map(who=>net.join(who));
  await net.settle();
  net.store.race=()=>net.grant("bob","viewer");
  b.edit((m:any)=>m.edit(target(),"TOO LATE"));
  await net.settle(()=>b.role==="viewer" && b.status==="saved");
  assert.equal(net.store.row.rev,0);
  assert.equal(b.model,null);
  assert.ok(b.events.some((e:any)=>e.kind==="unsent"));
  // The others were never disconnected, and never got it.
  assert.ok(net.sockets.filter(s=>["alice","carol"].includes(s.client.who)).every(s=>s.open));
  a.edit((m:any)=>m.edit(target(),"First paragraph, still"));
  await net.settle(()=>[a,b,c].every(s=>s.rev===1 && s.status==="saved"));
  assert.ok(!["alice","carol","bob"].some(who=>net.sent(who).join().includes("TOO LATE")));
});

test("an edit or a comment that meets a revocation at the database ends the connection",async t=>{
  const {net,say}=await room(t,"nosos",nosos,{bob:"editor",carl:"commenter"});
  const [a,b,c]=["alice","bob","carl"].map(who=>net.join(who));
  await net.settle();
  net.store.race=()=>net.grant("bob",null);
  b.edit((m:any)=>m.edit(b.view.list()[0].id,"TOO LATE"));
  await net.settle(()=>b.status==="revoked");
  net.store.race=()=>net.grant("carl",null);
  assert.equal((await say("carl","TOO LATE")).status,403);
  await net.settle(()=>c.status==="revoked");
  assert.equal(net.store.row.rev,0);
  a.edit((m:any)=>m.edit(a.view.list()[0].id,"fine"));
  await net.settle(()=>a.status==="saved" && net.store.row.rev===1);
});

test("a commenter whose grant became a viewer's starts over at the next sign of life",async t=>{
  const {net}=await room(t,"nosos",nosos,{carl:"commenter"});
  net.join("alice");
  const c=net.join("carl");
  await net.settle();
  net.grant("carl","viewer");
  net.wake();
  c.socketEnd.send(new TextEncoder().encode('{"kind":"ping"}'));
  await net.settle(()=>c.role==="viewer" && c.status==="saved");
  assert.equal(net.sockets.filter(s=>s.client.who==="carl").flatMap(s=>s.seen).filter(v=>typeof v==="number").join(),"4001");
});

test("a grant that ran out gets no cursor either",async t=>{
  const {net,target}=await room(t,"nosos",nosos,{vera:"viewer"});
  const a=net.join("alice"), v=net.join("vera");
  await net.settle();
  // Half a minute can pass until her browser says something.
  net.store.row.policy.grants.vera.expires=Date.now()-1;
  net.wake();
  const before=net.sent("vera").length;
  a.look({target:target(),start:0,end:3});
  await net.settle(()=>v.status==="revoked");
  assert.equal(net.sent("vera").length,before);
});

// ---- Cells ----
async function clash(t:any) {
  const {net,path,target}=await room(t,"jadawel",jadawel,{bob:"editor",vera:"viewer",carl:"commenter"});
  const log=quiet(t,"LOSER","WINNER","SUM");
  const [a,b,v]=["alice","bob","vera"].map(who=>net.join(who));
  await net.settle();
  net.offline(b);
  await net.settle(()=>b.status==="offline");
  a.edit((m:any)=>m.set(target(),{"c:1:0":"=SUM(A1)+1"}));
  b.edit((m:any)=>m.set(target(),{"c:1:0":"=SUM(A1)+2"}));
  await net.settle(()=>a.status==="saved" && net.store.row.rev===1);
  net.online(b);
  await net.settle(()=>[a,b,v].every(s=>s.status==="saved" && s.rev===2));
  return {net,path,target,log,a,b,v};
}
test("two formulas for one cell at the same time: one shows, the other can be put back",async t=>{
  const {net,target,log,a,b,v}=await clash(t);
  const kept=a.view.get(target()).attrs["c:1:0"], lost=kept.endsWith("1")?"=SUM(A1)+2":"=SUM(A1)+1";
  net.wake();
  const [entry,...more]=await a.cellConflicts();
  assert.equal(more.length,0);
  assert.deepEqual({...entry,actor:undefined},{rev:2,actor:undefined,target:target(),cell:"c:1:0",lost,kept});
  assert.equal(entry.actor,b.actor);
  a.restore(entry);
  await net.settle(()=>[a,b,v].every(s=>s.status==="saved" && s.rev===3));
  assert.equal(v.view.get(target()).attrs["c:1:0"],lost);
  // It is what stands there now, so nothing is lost any more.
  assert.deepEqual(await b.cellConflicts(),[]);
  assert.match(log(),/live\.cell\.conflict/);
});

test("a formula that lost is only for those who may edit",async t=>{
  const {net,path,target,a}=await clash(t);
  const lost=(await a.cellConflicts())[0].lost;
  for(const who of ["vera","carl","mallory"]) assert.equal((await net.http(who,path("conflicts"))).status,403,who);
  // Nothing that Vera gets has it. She may have seen Alice's, while it stood there alone.
  if(lost.endsWith("2")) assert.ok(!net.sent("vera").join().includes(lost));
  const projection=await (await net.http("vera",path("projection"))).text();
  assert.ok(!projection.includes(lost));
  assert.ok(!projection.includes("conflict"));
  a.edit((m:any)=>m.remove(target()));
  await net.settle(()=>a.status==="saved");
  assert.deepEqual(await a.cellConflicts(),[]);
});
