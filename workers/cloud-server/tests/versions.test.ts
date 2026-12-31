import test from "node:test";
import assert from "node:assert/strict";
import { Net } from "./harness.ts";

const paper=()=>Net.create("nosos",[{ref:"a",kind:"paragraph",text:"First"},{ref:"b",kind:"paragraph",text:"Second"}]);
const grid=()=>Net.create("jadawel",[{ref:"s",kind:"sheet",attrs:{name:"S","c:0:0":"1"}}]);
const at=(s:any,ref:string)=>s.view.list().find((n:any)=>n.attrs.ref===ref).id;
const texts=(nodes:any[])=>nodes.map(n=>n.text);
const ask=async(net:Net,who:string,leaf:string,body?:any)=>{ const res=await net.http(who,"/v1/live/"+net.id+"/"+leaf,body); return {status:res.status,...await res.json() as any}; };
const restore=(net:Net,who:string,rev:number,expected=net.store.row.rev,id=crypto.randomUUID())=>ask(net,who,"restore",{id,rev,expected});

test("the history shows the first version, named ones and automatic ones, newest first",async t=>{
  const net=await paper(); t.after(()=>net.close());
  net.grant("bob","editor");
  const a=net.join("alice");
  await net.settle();
  assert.deepEqual((await ask(net,"alice","versions")).versions,[{rev:0,kind:"original"}]);
  // Nothing has changed yet, so there is nothing to name.
  assert.equal((await ask(net,"alice","versions",{label:"Draft"})).status,409);
  a.edit((m:any)=>m.edit(at(a,"a"),"First, changed"));
  await net.settle();
  assert.deepEqual(await ask(net,"bob","versions",{label:"  مسودة أولى  "}),{status:200,rev:1});
  a.edit((m:any)=>m.edit(at(a,"b"),"Second, changed"));
  await net.settle();
  // The last one leaves, and what is there is kept.
  a.stop();
  await net.settle(()=>net.store.versionRows.length===2);
  const {versions,head,before}=await ask(net,"alice","versions");
  assert.deepEqual([head,before],[2,null]);
  assert.deepEqual(versions.map(({rev,kind,label}:any)=>[rev,kind,label]),[[2,"auto",undefined],[1,"named","مسودة أولى"],[0,"original",undefined]]);
  assert.match(versions[1].actor,/^[0-9a-f]{12}$/);
  assert.ok(!JSON.stringify(versions).includes("bob"),"an account id left the room");
  for(const label of ["","   ","x".repeat(121),"a\nb",7]) assert.equal((await ask(net,"alice","versions",{label})).status,400);
  assert.equal((await ask(net,"alice","versions",{label:"Later",rev:3})).status,400);
});
test("a long history comes in pages, and every version is in exactly one",async t=>{
  const net=await paper(); t.after(()=>net.close());
  net.store.row.rev=230;
  net.store.versionRows=Array.from({length:230},(_,i)=>({rev:i+1,kind:"auto",at:i}));
  const seen:number[]=[];
  for(let before:number|null=null;;) {
    const page:any=await ask(net,"alice","versions"+(before===null?"":"?before="+before));
    seen.push(...page.versions.map((v:any)=>v.rev));
    if((before=page.before)===null) break;
  }
  assert.deepEqual(seen,Array.from({length:231},(_,i)=>230-i));
  assert.equal((await ask(net,"alice","versions?before=x")).status,400);
});
test("a version is shown as it was, and to look at it changes nothing",async t=>{
  const net=await paper(); t.after(()=>net.close());
  net.grant("bob","editor");
  const a=net.join("alice"), b=net.join("bob");
  await net.settle();
  a.edit((m:any)=>m.edit(at(a,"a"),"One"));
  await net.settle();
  b.edit((m:any)=>m.create("paragraph",{after:at(b,"b"),text:"Three"}).ops);
  await net.settle();
  a.edit((m:any)=>m.remove(at(a,"b")));
  await net.settle();
  const shown=async(rev:number)=>texts((await ask(net,"bob","versions?rev="+rev)).nodes);
  assert.deepEqual(await Promise.all([0,1,2,3].map(shown)),[["First","Second"],["One","Second"],["One","Second","Three"],["One","Three"]]);
  assert.equal(net.store.row.rev,3);
  assert.deepEqual(texts(a.view.list()),["One","Three"]);
  assert.equal((await ask(net,"bob","versions?rev=4")).status,400);
  // The same after the object was away and read everything from a later checkpoint.
  a.stop(); b.stop();
  await net.settle(()=>net.store.row.checkpoint.rev===3);
  net.wake();
  assert.deepEqual(await shown(1),["One","Second"]);
});
test("to restore is a new change: nothing in between is lost, and comments stay",async t=>{
  const net=await paper(); t.after(()=>net.close());
  net.grant("bob","editor"); net.grant("vera","viewer");
  const a=net.join("alice"), b=net.join("bob"), v=net.join("vera");
  await net.settle();
  a.edit((m:any)=>m.remove(at(a,"b")));
  await net.settle();
  await a.note({kind:"comment",anchor:{target:at(a,"a"),start:0,end:5},text:"Keep me"});
  a.edit((m:any)=>m.edit(at(a,"a"),"First, much later"));
  await net.settle();
  const kept=net.store.entries.map((e:any)=>e.id);
  const done=await restore(net,"bob",0);
  assert.deepEqual(done,{status:200,rev:4});
  await net.settle(()=>[a,b,v].every(s=>s.status==="saved" && s.rev===4));
  for(const s of [a,b,v]) {
    assert.deepEqual(texts(s.view.list()),["First","Second"],s.who);
    assert.deepEqual(s.threads.map((x:any)=>x.text),["Keep me"],s.who);
  }
  assert.deepEqual(net.store.entries.slice(0,3).map((e:any)=>e.id),kept);
  const {versions}=await ask(net,"alice","versions");
  assert.deepEqual(versions.map(({rev,kind,restoredFrom}:any)=>[rev,kind,restoredFrom]),[[4,"restore",0],[3,"auto",undefined],[0,"original",undefined]]);
  assert.deepEqual(texts((await ask(net,"alice","versions?rev=3")).nodes),["First, much later"]);
  // What came back can be edited, and the version before it can come back as well.
  a.edit((m:any)=>m.edit(at(a,"b"),"Second again"));
  await net.settle();
  assert.equal((await restore(net,"alice",3)).status,200);
  await net.settle(()=>[a,b,v].every(s=>s.rev===6));
  net.wake();
  assert.deepEqual(texts((await ask(net,"vera","projection")).nodes),["First, much later"]);
});
test("a restore does not run over somebody who is writing",async t=>{
  const net=await paper(); t.after(()=>net.close());
  net.grant("bob","editor");
  const a=net.join("alice"), b=net.join("bob");
  await net.settle();
  a.edit((m:any)=>m.edit(at(a,"a"),"One"));
  await net.settle();
  b.edit((m:any)=>m.edit(at(b,"b"),"Two"));
  await net.settle();
  // Alice looked at version 1 when she asked. Bob's words are newer than that.
  assert.deepEqual(await restore(net,"alice",0,1),{status:409,error:"changed",head:2});
  assert.equal(net.store.entries.length,2);
  // What somebody wrote without a connection comes in afterwards, on top of the restored one.
  net.offline(b);
  await net.settle(()=>b.status==="offline");
  b.edit((m:any)=>m.create("paragraph",{after:at(b,"b"),text:"written offline"}).ops);
  assert.equal((await restore(net,"alice",0)).status,200);
  net.online(b);
  await net.settle(()=>[a,b].every(s=>s.status==="saved" && s.rev===net.store.row.rev));
  assert.deepEqual(texts(a.view.list()),["First","Second","written offline"]);
  assert.deepEqual(texts(b.view.list()),texts(a.view.list()));
});
test("whoever looked at a version puts it back over what they saw, and nothing newer",async t=>{
  const net=await paper(); t.after(()=>net.close());
  net.grant("bob","editor");
  const a=net.join("alice"), b=net.join("bob");
  await net.settle();
  a.edit((m:any)=>m.edit(at(a,"a"),"One"));
  await net.settle();
  const shown=await a.version(0);
  assert.deepEqual([shown.head,texts(shown.outline.list())],[1,["First","Second"]]);
  b.edit((m:any)=>m.edit(at(b,"b"),"Two"));
  await net.settle(()=>[a,b].every(s=>s.status==="saved" && s.rev===2));
  // Alice's own page has what Bob wrote, but not the preview that she decides by.
  await assert.rejects(a.restoreVersion(0,shown.head),(e:any)=>e.reason==="changed");
  assert.deepEqual([net.store.row.rev,texts(b.view.list())],[2,["One","Two"]]);
  const again=await a.version(0);
  await a.restoreVersion(0,again.head);
  await net.settle(()=>[a,b].every(s=>s.status==="saved" && s.rev===3));
  assert.deepEqual(texts(b.view.list()),["First","Second"]);
  // It is the same as what is there: that is not somebody else's change.
  await assert.rejects(a.restoreVersion(0,(await a.version(0)).head),(e:any)=>e.reason==="unchanged");
});
test("a lost answer does not restore twice, and what is there already is no change",async t=>{
  const net=await paper(); t.after(()=>net.close());
  const a=net.join("alice");
  await net.settle();
  a.edit((m:any)=>m.edit(at(a,"a"),"One"));
  await net.settle();
  const id=crypto.randomUUID();
  assert.deepEqual(await restore(net,"alice",0,1,id),{status:200,rev:2});
  assert.deepEqual(await restore(net,"alice",0,1,id),{status:200,rev:2});
  assert.equal(net.store.entries.length,2);
  assert.deepEqual(await restore(net,"alice",0),{status:409,error:"unchanged"});
  for(const bad of [{rev:0,expected:2},{id,rev:-1,expected:2},{id,rev:9,expected:2},{id,rev:0,expected:2,force:true}])
    assert.equal((await ask(net,"alice","restore",{...bad,...bad.id && {id:crypto.randomUUID()}})).status,400);
});
test("only editors restore. Readers see the history if the owner lets them, and a link never does",async t=>{
  const net=await paper(); t.after(()=>net.close());
  net.grant("bob","editor"); net.grant("carol","commenter"); net.grant("vera","viewer");
  const a=net.join("alice");
  await net.settle();
  a.edit((m:any)=>m.edit(at(a,"a"),"One"));
  await net.settle();
  for(const who of ["carol","vera"]) {
    assert.equal((await ask(net,who,"versions")).status,403,who);
    assert.equal((await ask(net,who,"versions?rev=0")).status,403,who);
  }
  assert.equal((await ask(net,"bob","access",{history:true})).status,403);
  assert.equal((await ask(net,"alice","access",{history:"yes"})).status,400);
  assert.equal((await ask(net,"alice","access",{history:true})).status,200);
  for(const who of ["carol","vera"]) {
    assert.deepEqual(texts((await ask(net,who,"versions?rev=0")).nodes),["First","Second"],who);
    assert.equal((await restore(net,who,0)).status,403,who);
    assert.equal((await ask(net,who,"versions",{label:"Mine"})).status,403,who);
  }
  assert.equal((await ask(net,"mallory","versions")).status,403);
  assert.equal((await ask(net,"alice","access",{history:false})).status,200);
  assert.equal((await ask(net,"vera","versions")).status,403);
});
test("a right that is gone at the moment of writing restores nothing",async t=>{
  const net=await paper(); t.after(()=>net.close());
  net.grant("bob","editor");
  const a=net.join("alice");
  await net.settle();
  a.edit((m:any)=>m.edit(at(a,"a"),"One"));
  await net.settle();
  net.store.race=()=>net.grant("bob","commenter");
  assert.equal((await restore(net,"bob",0)).status,403);
  assert.equal(net.store.entries.length,1);
  assert.deepEqual(texts((await ask(net,"alice","projection")).nodes),["One","Second"]);
});
test("a history that cannot be written does not stop the document",async t=>{
  const net=await paper(); t.after(()=>net.close());
  const a=net.join("alice");
  await net.settle();
  a.edit((m:any)=>m.edit(at(a,"a"),"One"));
  await net.settle();
  net.store.fail="version";
  assert.equal((await restore(net,"alice",0)).status,200);
  await net.settle(()=>a.rev===2 && a.status==="saved");
  assert.deepEqual(texts(a.view.list()),["First","Second"]);
});

test("whoever keeps the current formula settles the conflict for everybody",async t=>{
  const net=await grid(); t.after(()=>net.close());
  net.grant("bob","editor"); net.grant("carol","commenter");
  const a=net.join("alice"), b=net.join("bob");
  await net.settle();
  const target=at(a,"s");
  net.offline(b);
  await net.settle(()=>b.status==="offline");
  b.edit((m:any)=>m.set(target,{"c:0:0":"=1+1"}));
  a.edit((m:any)=>m.set(target,{"c:0:0":"=2+2"}));
  await net.settle(()=>a.status==="saved");
  net.online(b);
  await net.settle(()=>[a,b].every(s=>s.status==="saved" && s.rev===2));
  const [entry]=await a.cellConflicts(), {cell,lost,kept,written}=entry;
  assert.deepEqual([lost,kept].sort(),["=1+1","=2+2"]);
  const heard=b.events.length;
  await a.settle(entry);
  await net.settle(()=>[a,b].every(s=>s.rev===3));
  // The cell is as it was, nobody is asked again, and the other editor hears of it.
  for(const s of [a,b]) { assert.equal(s.view.get(target).attrs[cell],kept); assert.deepEqual(await s.cellConflicts(),[]); }
  assert.ok(b.events.slice(heard).some((e:any)=>e.kind==="patch" && e.settled));
  assert.equal((await ask(net,"bob","settle",{id:crypto.randomUUID(),target,cell,lost,written})).status,409);
  assert.equal((await ask(net,"carol","settle",{id:crypto.randomUUID(),target,cell,lost,written})).status,403);
  assert.equal((await ask(net,"bob","settle",{target,cell,lost,written})).status,400);
  net.wake();
  assert.deepEqual(await b.cellConflicts(),[]);
});
test("a formula that a restored version brings back is no conflict any more",async t=>{
  const net=await grid(); t.after(()=>net.close());
  net.grant("bob","editor");
  const a=net.join("alice"), b=net.join("bob");
  await net.settle();
  const target=at(a,"s");
  net.offline(b);
  await net.settle(()=>b.status==="offline");
  a.edit((m:any)=>m.set(target,{"c:0:0":"=1+1"}));
  await net.settle(()=>a.status==="saved");
  // A clock that is ahead: Bob's formula wins.
  b.edit((m:any)=>m.set(target,{"c:0:1":"x"}));
  b.edit((m:any)=>m.set(target,{"c:0:0":"=2+2"}));
  net.online(b);
  await net.settle(()=>[a,b].every(s=>s.status==="saved" && s.rev===3));
  const [conflict]=await a.cellConflicts();
  if(conflict.lost==="=1+1") {
    assert.equal((await restore(net,"alice",1)).status,200);
    await net.settle(()=>[a,b].every(s=>s.rev===4));
    assert.deepEqual(await b.cellConflicts(),[]);
  }
});
