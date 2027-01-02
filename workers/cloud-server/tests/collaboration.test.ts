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

test("a cursor on the page is no reason to forget how to mark a mention as seen",async t=>{
  const {net,target,say}=await room(t,"nosos",nosos,{vera:"viewer",carl:"commenter"});
  const a=net.join("alice"), v=net.join("vera");
  await net.settle();
  const id=crypto.randomUUID();
  await say("carl","@vera @alice",{id});
  for(const s of [a,v]) s.look({target:target(),start:0,end:3});
  await net.settle(()=>["alice","vera"].every(who=>net.sockets.some(s=>s.client.who===who && s.attachment.at)));
  for(const s of [a,v]) {
    await s.seen(id);
    assert.deepEqual(await s.mentions(),[],s.who);
  }
});

test("an editor who could not ask for the mentions once is told when it works again",async t=>{
  const {net,say}=await room(t,"nosos",nosos,{bob:"editor",carl:"commenter"});
  net.join("alice");
  const b=net.join("bob");
  await net.settle();
  const request=b.request;
  let failed=0;
  b.request=async(path:string,body:any)=>path.includes("mentions") && !failed++?new Response("{}",{status:503}):request(path,body);
  const id=crypto.randomUUID();
  await say("carl","@bob",{id});
  await net.settle(()=>told(b).length);
  assert.ok(failed>1);
  assert.deepEqual(told(b),[{thread:id,comment:id}]);
});

test("a new mention comes first, however many were never seen, and all of them can be paged through",async t=>{
  const {net,say}=await room(t,"nosos",nosos,{bob:"editor",carl:"commenter"});
  const old=Array.from({length:230},()=>crypto.randomUUID());
  for(const comment of old) net.store.mentions.push({subject:"bob",thread:comment,comment,seen:false});
  net.join("alice");
  const b=net.join("bob");
  await net.settle();
  const id=crypto.randomUUID();
  await say("carl","@bob",{id});
  await net.settle(()=>told(b).some(m=>m.comment===id));
  assert.equal((await b.mentions())[0].comment,id);
  const all:string[]=[];
  let cursor:any;
  do {
    const page=await b.mentionPage(cursor);
    assert.ok(page.mentions.length && page.mentions.length<=100);
    all.push(...page.mentions.map((m:any)=>m.comment));
    cursor=page.nextCursor;
  } while(cursor);
  assert.deepEqual(all,[...old,id].reverse());
  for(const bad of ["x","1_","1_"+"-".repeat(36),"-1_"+id,"1_"+id+"x"]) assert.equal((await net.http("bob","/v1/live/"+net.id+"/mentions?cursor="+bad)).status,400,bad);
});

test("a link is no account when the policy of the server is asked",async t=>{
  const {net,path}=await room(t,"nosos",nosos);
  const {url}=await (await net.http("alice",path("link"),{expires:Date.now()+60000})).json();
  const opened=await net.http("",new URL(url).pathname,{});
  const cookie=opened.headers.get("set-cookie")!.split(";")[0];
  const get=(leaf:string)=>net.room.fetch(new Request("https://example.test"+path(leaf),{headers:{cookie}}));
  net.asked=[];
  assert.equal((await get("projection")).status,200);
  assert.equal((await get("mentions")).status,403);
  assert.deepEqual(net.asked.map(([role])=>role),["link","link"]);
});

// ---- Access ----
test("who is revoked while somebody else writes gets neither the change nor a mention",async t=>{
  const {net,target,say}=await room(t,"nosos",nosos,{vera:"viewer",vic:"viewer",bob:"editor",carol:"editor"});
  const [a,v,w,b,c]=["alice","vera","vic","bob","carol"].map(who=>net.join(who));
  await net.settle();
  const sent=()=>["vera","bob"].map(who=>net.sent(who).length);
  const before=sent();
  net.store.race=()=>{ net.grant("vera",null); net.grant("bob",null); };
  a.edit((m:any)=>m.edit(target(),"TOP SECRET"));
  await net.settle(()=>v.status==="revoked" && b.status==="revoked" && [a,w,c].every(s=>s.rev===1 && s.status==="saved"));
  assert.deepEqual(sent(),before);
  assert.ok(net.sent("vic").join().includes("TOP SECRET"));
  // The same for whom a comment names: only those who may read when it is written.
  net.store.race=()=>net.grant("vic",null);
  assert.equal((await say("alice","@vic @carol")).status,200);
  await net.settle(()=>w.status==="revoked" && told(c).length===1);
  assert.deepEqual(net.store.mentions.map(m=>m.subject),["carol"]);
  assert.deepEqual(told(w),[]);
  net.grant("vic","viewer");
  assert.deepEqual(await mentions(net,"vic"),[]);
});

test("an editor who becomes a commenter meanwhile cannot settle what somebody else began",async t=>{
  const {net,path,say}=await room(t,"nosos",nosos,{bob:"editor"});
  net.join("alice");
  await net.settle();
  const [theirs,own]=[crypto.randomUUID(),crypto.randomUUID()];
  await say("alice","a question",{id:theirs});
  await say("bob","change this",{id:own,suggestion:"Second"});
  const settle=(thread:string,more={})=>net.http("bob",path("comments"),{id:crypto.randomUUID(),kind:"resolve",thread,resolved:true,...more});
  const open=()=>net.sessions[0].threads.filter((x:any)=>!x.resolved).length;
  for(const [thread,more] of [[theirs,{}],[own,{accepted:true}]] as any) {
    net.grant("bob","editor");
    net.wake();
    net.store.race=()=>net.grant("bob","commenter");
    assert.equal((await settle(thread,more)).status,403);
    assert.equal(net.store.row.rev,2);
    assert.equal(open(),2);
  }
  // Their own thread is still theirs to close.
  net.grant("bob","editor");
  net.wake();
  net.store.race=()=>net.grant("bob","commenter");
  assert.equal((await settle(own)).status,200);
  await net.settle(()=>open()===1);
});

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

// ---- A regional server, which keeps comments beside the document ----
test("an editor hears of comments and mentions that are kept beside the document",async t=>{
  const {net,path,target}=await room(t,"nosos",nosos,{});
  quiet(t);
  const say=(id:string,text:string,replies:any[]=[])=>({id,actor:"b",text,resolved:false,anchor:{target:target(),start:0,end:3},detached:false,replies});
  let threads:any[]=[], named:any[]=[], status=200, asked=0;
  const answer=(body:any,code=200)=>new Response(JSON.stringify(body),{status:code});
  const a:any=net.join("alice",{request:async(leaf:string,body?:any)=>{
    if(leaf===path("comments") && !body){ asked++; return answer({threads},status); }
    if(leaf===path("mentions") && !body) return answer({mentions:named,nextCursor:null});
    return net.http("alice",leaf,body);
  }});
  const hear=(message:any)=>a.socketEnd.onmessage({data:JSON.stringify(message)});
  const seen=()=>a.threads.map((thread:any)=>[thread.id,thread.replies.length]), mentions=()=>a.events.filter((e:any)=>e.kind==="mention").map((e:any)=>e.comment);
  await net.settle();
  assert.deepEqual(seen(),[]);
  const before=a.events.length;
  threads=[say("one","Is this right?")];
  hear({kind:"comments",rev:1});
  await net.settle(()=>seen().length===1);
  assert.ok(a.events.slice(before).some((e:any)=>e.kind==="patch" && e.threads));
  // A mention comes by itself, and is told once.
  threads=[say("one","Is this right?",[{id:"two",actor:"b",text:"@alice please look"}])];
  named=[{thread:"one",comment:"two"}];
  hear({kind:"mention",thread:"one",comment:"two"});
  hear({kind:"comments",rev:2});
  await net.settle(()=>seen()[0][1]===1);
  assert.deepEqual([mentions(),a.status,a.rev],[["two"],"saved",0]);
  // The answer was lost: it is asked for again, and nothing else stops meanwhile.
  threads=[...threads,say("three","And this?")];
  status=503;
  const tried=asked;
  hear({kind:"comments",rev:3});
  await net.settle(()=>asked>tried+1);
  a.edit((m:any)=>m.edit(target(),"Still writing"));
  await net.settle(()=>a.status==="saved" && a.rev===1);
  status=200;
  await net.settle(()=>seen().length===2);
  // Such a place does not move with the words, so what somebody suggests is not put there unseen.
  assert.throws(()=>a.accept({...a.threads[0],suggestion:"No"}),/stale/);
  hear({kind:"conflicts"});
  hear({kind:"something new"});
  await net.settle(()=>a.events.some((e:any)=>e.kind==="conflicts"));
  assert.equal(a.status,"saved");
  // Whoever may no longer read it has nothing of it left.
  status=403;
  hear({kind:"comments",rev:4});
  await net.settle(()=>a.status==="revoked");
  assert.deepEqual(a.threads,[]);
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
  assert.deepEqual({...entry,actor:undefined},{rev:2,actor:undefined,target:target(),cell:"c:1:0",lost,kept,written:2,replaced:false});
  assert.equal(entry.actor,b.actor);
  await a.settle(entry,true);
  await net.settle(()=>[a,b,v].every(s=>s.status==="saved" && s.rev===3));
  assert.equal(v.view.get(target()).attrs["c:1:0"],lost);
  // It is what stands there now, so nothing is lost any more.
  assert.deepEqual(await b.cellConflicts(),[]);
  assert.match(log(),/live\.cell\.conflict/);
});

test("a formula that was put back stays settled when the cell changes again",async t=>{
  const {net,target,a,b,v}=await clash(t);
  const [entry]=await a.cellConflicts();
  await a.settle(entry,true);
  await net.settle(()=>[a,b,v].every(s=>s.status==="saved" && s.rev===3));
  assert.deepEqual(await a.cellConflicts(),[]);
  a.edit((m:any)=>m.set(target(),{"c:1:0":"=A1+5"}));
  await net.settle(()=>[a,b,v].every(s=>s.status==="saved" && s.rev===4));
  assert.deepEqual(await a.cellConflicts(),[]);
  net.wake();
  assert.deepEqual(await a.cellConflicts(),[]);
});

test("nobody puts a formula back over one that was written since",async t=>{
  const {net,target,a,b,v}=await clash(t);
  const shown=()=>net.store.row.rev, all=(rev:number)=>net.settle(()=>[a,b,v].every(s=>s.status==="saved" && s.rev===rev));
  // Both have the same one on the screen. Bob keeps what stands there and goes on writing.
  const [mine]=await a.cellConflicts(), [theirs]=await b.cellConflicts();
  await b.settle(theirs,false);
  await all(3);
  b.edit((m:any)=>m.set(target(),{"c:1:0":"=4"}));
  await all(4);
  await assert.rejects(a.settle(mine,true),(e:any)=>e.reason==="settled");
  await assert.rejects(a.settle(mine,false),(e:any)=>e.reason==="settled");
  assert.deepEqual([shown(),a.view.get(target()).attrs["c:1:0"]],[4,"=4"]);
});
test("a conflict that is open gives its formula back only to the cell that it was about",async t=>{
  const {net,target,a,b,v}=await clash(t);
  const all=(rev:number)=>net.settle(()=>[a,b,v].every(s=>s.status==="saved" && s.rev===rev)), at=()=>v.view.get(target()).attrs["c:1:0"];
  const [entry]=await a.cellConflicts();
  // Nobody settled it, but another formula stands where the one that won was.
  b.edit((m:any)=>m.set(target(),{"c:1:0":"=4"}));
  await all(3);
  assert.equal((await a.cellConflicts()).length,1);
  await assert.rejects(a.settle(entry,true),(e:any)=>e.reason==="changed");
  await assert.rejects(a.settle(entry,false),(e:any)=>e.reason==="changed");
  // Not even for somebody who has seen the new one: it is no longer the pair of the conflict.
  await assert.rejects(a.settle({...entry,kept:"=4"},true),(e:any)=>e.reason==="changed");
  assert.deepEqual([net.store.row.rev,at()],[3,"=4"]);
  // To keep what is there needs that they saw it, and not only that they guess what it says.
  await assert.rejects(a.settle({...entry,kept:"=4"},false),(e:any)=>e.reason==="changed");
  const [now]=await a.cellConflicts();
  assert.deepEqual([now.kept,now.written,now.replaced],[entry.kept,3,true]);
  await a.settle({...now,kept:"=4"},false);
  await all(4);
  assert.deepEqual([at(),(await a.cellConflicts()).length],["=4",0]);
});
test("a cell that was changed and changed back since is not decided by an old card",async t=>{
  const {net,target,a,b,v}=await clash(t);
  const all=(rev:number)=>net.settle(()=>[a,b,v].every(s=>s.status==="saved" && s.rev===rev)), at=()=>v.view.get(target()).attrs["c:1:0"];
  const [entry]=await a.cellConflicts();
  b.edit((m:any)=>m.set(target(),{"c:1:0":"=4"}));
  await all(3);
  b.edit((m:any)=>m.set(target(),{"c:1:0":entry.kept}));
  await all(4);
  // Alice still has the card from before. The cell reads as it did, but not for the same reason.
  for(const restore of [true,false]) await assert.rejects(a.settle(entry,restore),(e:any)=>e.reason==="changed",String(restore));
  assert.deepEqual([net.store.row.rev,at()],[4,entry.kept]);
  // A room that has to read everything again knows it as well.
  net.wake();
  await assert.rejects(a.settle(entry,true),(e:any)=>e.reason==="changed");
  const [now]=await a.cellConflicts();
  assert.deepEqual([now.rev,now.written,now.replaced],[2,4,true]);
  // What stands there now has nothing to do with the other one: it can only be kept.
  await assert.rejects(a.settle(now,true),(e:any)=>e.reason==="changed");
  await a.settle(now,false);
  await all(5);
  assert.deepEqual([at(),await b.cellConflicts()],[entry.kept,[]]);
});
test("emptying a cell and filling it again counts as a write",async t=>{
  const {net,target,a,b,v}=await clash(t);
  const all=(rev:number)=>net.settle(()=>[a,b,v].every(s=>s.status==="saved" && s.rev===rev));
  const [entry]=await a.cellConflicts();
  b.edit((m:any)=>m.set(target(),{"c:1:0":null}));
  await all(3);
  const [empty]=await a.cellConflicts();
  assert.deepEqual([empty.written,empty.replaced],[3,true]);
  b.edit((m:any)=>m.set(target(),{"c:1:0":entry.kept}));
  await all(4);
  await assert.rejects(a.settle(entry,true),(e:any)=>e.reason==="changed");
  // Another cell is not this cell.
  const [now]=await a.cellConflicts();
  b.edit((m:any)=>m.set(target(),{"c:2:0":"7"}));
  await all(5);
  await a.settle(now,false);
});
test("a third formula at the same time makes the first card old, and can still be decided",async t=>{
  const {net,target}=await room(t,"jadawel",jadawel,{bob:"editor",carl:"editor"});
  quiet(t);
  const [a,b,c]=["alice","bob","carl"].map(who=>net.join(who)), at=()=>a.view.get(target()).attrs["c:1:0"];
  await net.settle();
  for(const s of [b,c]) net.offline(s);
  await net.settle(()=>[b,c].every(s=>s.status==="offline"));
  [a,b,c].forEach((s,i)=>s.edit((m:any)=>m.set(target(),{"c:1:0":"="+(i+1)})));
  await net.settle(()=>a.status==="saved" && net.store.row.rev===1);
  net.online(b);
  await net.settle(()=>[a,b].every(s=>s.status==="saved" && s.rev===2));
  const [first]=await a.cellConflicts();
  net.online(c);
  await net.settle(()=>[a,b,c].every(s=>s.status==="saved" && s.rev===3));
  await assert.rejects(a.settle(first,false),(e:any)=>e.reason==="changed");
  const list=await a.cellConflicts();
  assert.deepEqual(list.map((entry:any)=>entry.written),[3,3]);
  // The newest one is between what stands there and what it won over, or lost to.
  assert.deepEqual([list[0].kept,list[0].replaced],[at(),false]);
  await a.settle(list[0],true);
  await net.settle(()=>[a,b,c].every(s=>s.status==="saved" && s.rev===4));
  assert.equal(at(),list[0].lost);
});
test("to settle a conflict says all that it is about, and one answer counts once",async t=>{
  const {net,path,a}=await clash(t);
  const [{target,cell,lost,kept,written}]=await a.cellConflicts(), id=crypto.randomUUID(), whole={id,target,cell,lost,kept,written,restore:true};
  const post=async(body:any,who="alice")=>{ const res=await net.http(who,path("settle"),body); return [res.status,await res.json() as any]; };
  for(const bad of [{restore:"yes"},{kept:undefined},{kept:7},{lost:undefined},{target:7},{id:"x"},{rev:2},{written:undefined},{written:"2"},{written:2.5}]) assert.equal((await post({...whole,...bad}))[0],400,JSON.stringify(bad));
  for(const who of ["vera","carl","mallory"]) assert.equal((await post(whole,who))[0],403,who);
  assert.deepEqual(await post({...whole,lost:"=never()"}),[409,{error:"settled"}]);
  for(const other of [written-1,written+1]) assert.deepEqual(await post({...whole,written:other}),[409,{error:"changed"}]);
  // The number that it can be undone by is the one that was sent, also when it is asked again.
  for(let turn=0;turn<2;turn++) assert.deepEqual(await post(whole),[200,{rev:3,undo:id}]);
  assert.equal((await post(whole,"bob"))[0],403);
  assert.equal(net.store.entries.length,3);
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
