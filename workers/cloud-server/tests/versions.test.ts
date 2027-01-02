import test from "node:test";
import assert from "node:assert/strict";
import { MemoryJournal, Net } from "./harness.ts";
import { LIMITS } from "../../../crates/maktab-web/js/live-document.mjs";

const paper=()=>Net.create("nosos",[{ref:"a",kind:"paragraph",text:"First"},{ref:"b",kind:"paragraph",text:"Second"}]);
const grid=()=>Net.create("jadawel",[{ref:"s",kind:"sheet",attrs:{name:"S","c:0:0":"1"}}]);
const at=(s:any,ref:string)=>s.view.list().find((n:any)=>n.attrs.ref===ref).id;
const texts=(nodes:any[])=>nodes.map(n=>n.text);
const ask=async(net:Net,who:string,leaf:string,body?:any,way:"http"|"arrives"="http")=>{ const res=await net[way](who,"/v1/live/"+net.id+"/"+leaf,body); return {status:res.status,...await res.json() as any}; };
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
test("nothing is restored over a change that is in the room and not here yet",async t=>{
  const net=await paper(); t.after(()=>net.close());
  net.grant("bob","editor");
  const a=net.join("alice"), b=net.join("bob");
  await net.settle();
  a.edit((m:any)=>m.edit(at(a,"a"),"One"));
  await net.settle();
  const end=a.socketEnd, hear=end.onmessage, late:any[]=[];
  end.onmessage=(event:any)=>late.push(event);
  b.edit((m:any)=>m.edit(at(b,"b"),"Two"));
  await net.settle(()=>b.status==="saved" && b.rev===2 && late.length>0);
  const {head}=await a.version(0);
  assert.deepEqual([head,a.rev,texts(a.view.list())],[2,1,["One","Second"]]);
  // Neither over what the room has by then, nor over what is on Alice's screen.
  for(const seen of [head,a.rev]) await assert.rejects(a.restoreVersion(0,seen),(e:any)=>e.reason==="changed");
  assert.equal(net.store.row.rev,2);
  end.onmessage=hear;
  for(const event of late) hear(event);
  await net.settle(()=>a.rev===2);
  await assert.rejects(a.restoreVersion(0,1),(e:any)=>e.reason==="changed");
  await a.restoreVersion(0,a.rev);
  await net.settle(()=>[a,b].every(s=>s.status==="saved" && s.rev===3));
  for(const s of [a,b]) assert.deepEqual(texts(s.view.list()),["First","Second"]);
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
/** The lost formula of a conflict is put back by Alice. `undo` takes back a change, this one if no other is named. */
async function putBack(t:any) {
  const net=await grid(), {a,b}=await contested(t,(path,body,actor,who)=>net.http(who,path,body,actor),net);
  const [{target,cell,lost,kept}]=await a.cellConflicts(), entry=(await a.cellConflicts())[0], made=await a.settle(entry,true);
  await net.settle(()=>[a,b].every(s=>s.rev===3 && s.status==="saved"));
  assert.deepEqual([made.rev,typeof made.undo],[3,"string"]);
  const undo=(who="alice",more:any={})=>ask(net,who,"settle",{id:crypto.randomUUID(),undo:made.undo,target,cell,...more});
  const value=(s:any)=>s.view.get(target).attrs[cell];
  const put=(s:any,text:string,at=cell)=>s.edit((m:any)=>m.set(target,{[at]:text}));
  assert.deepEqual([a,b].map(value),[lost,lost]);
  return {net,a,b,target,cell,lost,kept,made,undo,value,put};
}
test("a formula that was put back is undone once, by whoever put it back",async t=>{
  const {net,a,b,kept,undo,value,put}=await putBack(t), id=crypto.randomUUID();
  net.grant("carol","commenter");
  // What is written beside it has nothing to do with it.
  put(b,"beside it","c:0:1"); put(a,"below","c:1:0");
  await net.settle(()=>[a,b].every(s=>s.rev===5));
  for(const [who,more,status] of [["bob",{},403],["carol",{},403],["alice",{undo:crypto.randomUUID()},409],["alice",{undo:net.store.entries[3].id},net.store.entries[3].subject==="alice"?409:403],
    ["alice",{cell:"c:0:1"},409],["alice",{target:crypto.randomUUID()},409],["alice",{undo:"x"},400],["alice",{value:"=9"},400],["alice",{cell:7},400]] as [string,any,number][])
    assert.equal((await undo(who,more)).status,status,JSON.stringify([who,more]));
  assert.equal(net.store.row.rev,5);
  const done=await undo("alice",{id}), {peer,counter}=net.store.entries[5];
  // The answer names the write itself, which is the room's, for whoever has all of it in one piece.
  assert.deepEqual(done,{status:200,rev:6,by:{peer,counter}});
  assert.notEqual(peer,net.store.entries[4].peer);
  // The answer got lost: it is done already. Another request is about a change that is over.
  assert.deepEqual(await undo("alice",{id}),done);
  assert.deepEqual(await undo(),{status:409,error:"changed"});
  await net.settle(()=>[a,b].every(s=>s.rev===6));
  for(const s of [a,b]) { assert.equal(value(s),kept); assert.deepEqual(await s.cellConflicts(),[]); }
  assert.deepEqual([a.view.list()[0].attrs["c:0:1"],a.view.list()[0].attrs["c:1:0"]],["beside it","below"]);
  net.wake();
  assert.equal((await undo()).status,409);
});
test("the number of anything but a formula that was put back undoes nothing",async t=>{
  const {net,a,b,target,cell,kept,lost,undo,value,put}=await putBack(t), ids=()=>net.store.entries.map((e:any)=>e.id);
  const refused=async(undone:string,at=cell)=>{
    const {rev}=net.store.row;
    assert.deepEqual(await undo("alice",{undo:undone,cell:at}),{status:409,error:"changed"});
    assert.equal(net.store.row.rev,rev);
  };
  // An edit of her own, which is still what the cell has: one that wrote it first, and one on top.
  put(a,"=9","c:2:0");
  await net.settle(()=>[a,b].every(s=>s.rev===4 && s.status==="saved"));
  await refused(ids()[3],"c:2:0");
  put(a,"=8","c:2:0");
  await net.settle(()=>[a,b].every(s=>s.rev===5 && s.status==="saved"));
  await refused(ids()[4],"c:2:0");
  assert.equal(value(a),lost);
  // The undoing itself is not undone by its number either, and it stays.
  const id=crypto.randomUUID();
  assert.equal((await undo("alice",{id})).status,200);
  await refused(id);
  await net.settle(()=>[a,b].every(s=>s.rev===6));
  assert.deepEqual([value(a),value(b)],[kept,kept]);
  // Nor is a version that was brought back.
  const back=crypto.randomUUID();
  assert.equal((await restore(net,"alice",3,6,back)).status,200);
  await refused(back);
  await refused(back,"c:2:0");
  await net.settle(()=>[a,b].every(s=>s.rev===7));
  assert.deepEqual([value(a),a.view.get(target).attrs["c:2:0"]],[lost,undefined]);
});
test("to keep the current formula is nothing that can be undone",async t=>{
  const net=await grid(), {a,b}=await contested(t,(path,body,actor,who)=>net.http(who,path,body,actor),net);
  const [entry]=await a.cellConflicts(), {target,cell}=entry, made=await a.settle(entry,false), {rev}=net.store.row;
  assert.equal(made.undo,undefined);
  assert.deepEqual(await ask(net,"alice","settle",{id:crypto.randomUUID(),undo:net.store.entries.at(-1)!.id,target,cell}),{status:409,error:"changed"});
  assert.equal(net.store.row.rev,rev);
  await net.settle(()=>[a,b].every(s=>s.rev===rev));
});
for(const who of ["alice","bob"]) for(const again of [false,true]) test("nothing is undone once "+who+" wrote there, "+(again?"also the same words":"whatever it was"),async t=>{
  const {net,a,b,lost,undo,value,put}=await putBack(t), s=who==="alice"?a:b;
  put(s,"=9+9");
  if(again) put(s,lost);
  const rev=again?5:4, now=again?lost:"=9+9";
  await net.settle(()=>[a,b].every(s=>s.rev===rev && s.status==="saved"));
  assert.deepEqual(await undo(),{status:409,error:"changed"});
  assert.deepEqual([net.store.row.rev,value(a),value(b)],[rev,now,now]);
});
for(const same of [false,true]) test("a write that did not know of the formula keeps it from being undone, "+(same?"with the same words":"whoever wins"),async t=>{
  const net=await grid(), {a,b}=await contested(t,(path,body,actor,who)=>net.http(who,path,body,actor),net);
  const [entry]=await a.cellConflicts(), {target,cell,lost}=entry;
  net.offline(b);
  await net.settle(()=>b.status==="offline");
  // Bob is away when it is put back, and sends what he wrote only then.
  for(const text of same?["=9+9",lost]:["=9+9"]) b.edit((m:any)=>m.set(target,{[cell]:text}));
  const {undo}=await a.settle(entry,true);
  net.online(b);
  await net.settle(()=>[a,b].every(s=>s.status==="saved" && s.rev===(same?5:4)));
  const now=a.view.get(target).attrs[cell];
  assert.equal((await ask(net,"alice","settle",{id:crypto.randomUUID(),undo,target,cell})).status,409);
  assert.deepEqual([a,b].map(s=>s.view.get(target).attrs[cell]),[now,now]);
});
/** Alice undoes what she put back. Before that is here she writes `mine` in the cell, and it loses by
    the clock. Her request arrives. What comes over her socket, and what she writes, is late. */
async function lostToUndoing(t:any,mine:string|null="=7+7") {
  const made=await putBack(t), {net,a,b,target,cell,kept,value,put}=made, over=crypto.randomUUID();
  const {generation:grant}=await ask(net,"alice","recovery/key",{});
  net.offline(a);
  await net.settle(()=>a.status==="offline");
  a.edit((m:any)=>m.set(target,{[cell]:mine}));
  for(const text of ["1","2","3"]) put(b,text,"c:0:1");
  await net.settle(()=>b.rev===6 && b.status==="saved");
  assert.equal((await ask(net,"alice","settle",{id:over,undo:made.made.undo,target,cell},"arrives")).status,200);
  assert.deepEqual([net.store.row.rev,a.status,value(a)],[7,"offline",mine??undefined]);
  net.online(a);
  await net.settle(()=>[a,b].every(s=>s.status==="saved" && s.rev===8));
  assert.deepEqual([a,b].map(value),[kept,kept]);
  const recover=(who="alice",more:any={})=>ask(net,who,"settle",{id:crypto.randomUUID(),over:[over],target,cell,value:mine,grant,...more});
  return {...made,over,grant,recover};
}
test("what lost to an undoing by the clock goes on top of it, once and only for its writer",async t=>{
  const {net,a,b,target,cell,value,over,recover}=await lostToUndoing(t), id=crypto.randomUUID();
  const {generation:his}=await ask(net,"bob","recovery/key",{});
  for(const [who,more,status] of [["bob",{},409],["bob",{grant:his},409],["alice",{grant:crypto.randomUUID()},409],["alice",{over:[crypto.randomUUID()]},409],["alice",{cell:"c:0:1"},409],
    ["alice",{target:crypto.randomUUID()},409],["alice",{over:[]},400],["alice",{over},400],["alice",{over:Array(17).fill(over)},400],["alice",{cell:"name"},400],["alice",{value:7},400],
    ["alice",{value:undefined},400],["alice",{grant:undefined},400],["alice",{lost:"x"},400]] as [string,any,number][])
    // Only whoever has the grant hears which revision the refusal is about. Bob has one, but the undoing is hers.
    assert.deepEqual(await recover(who,more),status===400?{status,error:"invalid"}:
      {status,error:"changed",...(who==="bob"?more.grant===his:!more.grant) && {rev:8}},JSON.stringify([who,more]));
  // Nor does it go on top of anything but an undoing: an edit of hers or of Bob, or what she put back.
  const number=(rev:number)=>net.store.entries[rev-1].id, bobs=number(4);
  assert.deepEqual([1,2,3,4,8].map(rev=>net.store.entries[rev-1].subject).sort(),["alice","alice","alice","bob","bob"]);
  for(const rev of [1,2,3,4,8]) assert.deepEqual(await recover("alice",{over:[number(rev)]}),{status:409,error:"changed",rev:8});
  assert.equal(net.store.row.rev,8);
  // What is somebody else's in the list changes nothing.
  const done=await recover("alice",{id,over:[bobs,over]});
  assert.deepEqual(done,{status:200,rev:9});
  // The answer got lost, and the room has been away. It is the same one.
  net.wake();
  assert.deepEqual(await recover("alice",{id}),done);
  await net.settle(()=>[a,b].every(s=>s.rev===9));
  assert.deepEqual([a,b].map(value),["=7+7","=7+7"]);
  assert.deepEqual(await b.cellConflicts(),[]);
  // The cell has it from there now, and not from the undoing. She has emptied it meanwhile, and says so.
  assert.deepEqual(await recover("alice",{value:null}),{status:409,error:"changed",rev:9});
  assert.deepEqual(await recover("alice",{value:null,over:[over,id]}),{status:200,rev:10});
  await net.settle(()=>[a,b].every(s=>s.rev===10));
  assert.deepEqual([a.view.get(target).attrs[cell],b.view.get(target).attrs[cell]],[undefined,undefined]);
});
for(const same of [false,true]) test("what lost to an undoing never goes on top of a later write, "+(same?"also one of the same words":"whoever has seen it"),async t=>{
  const {net,a,b,kept,value,put,recover}=await lostToUndoing(t,null);
  // Bob has seen the undoing. Alice writes a lot beside it before she hears of him.
  put(b,"=9+9");
  if(same) put(b,kept);
  await net.settle(()=>b.status==="saved");
  for(let i=0;i<20;i++) put(a,"n"+i,"c:3:0");
  await net.settle();
  const {rev}=net.store.row, now=same?kept:"=9+9";
  // Whoever is refused hears which state of the document it is about.
  assert.deepEqual(await recover(),{status:409,error:"changed",rev});
  // What they wanted to have there is there, though it is Bob's. Nothing is written, and nothing is wrong.
  assert.deepEqual(await recover("alice",{value:now}),{status:200,rev});
  await net.settle(()=>[a,b].every(s=>s.rev===rev && s.status==="saved"));
  assert.deepEqual([net.store.row.rev,value(a),value(b)],[rev,now,now]);
});
test("a value is recovered over the undoing itself, and over no other change of its number or its writer",async t=>{
  for(const reused of [true,false]) {
    const {net,a,b,target,cell,lost,kept,made,value}=await putBack(t), id=crypto.randomUUID();
    const {generation:grant}=await ask(net,"alice","recovery/key",{});
    const undo=()=>ask(net,"alice","settle",{id,undo:made.undo,target,cell});
    const recover=(over:string[],at=cell)=>ask(net,"alice","settle",{id:crypto.randomUUID(),over,target,cell:at,value:"=7+7",grant});
    const refused=async(over:string[],at=cell)=>{
      const before=[net.store.row.rev,a.view.get(target).attrs[at]];
      assert.deepEqual(await recover(over,at),{status:409,error:"changed",rev:net.store.row.rev});
      assert.deepEqual([net.store.row.rev,a.view.get(target).attrs[at]],before);
    };
    // The undoing cannot be written. Nothing has its number then.
    net.store.fail="commit";
    assert.ok((await undo()).status>=500);
    assert.equal(net.store.row.rev,3);
    await refused([id]);
    if(reused) {
      // A version that is brought back gets it, and writes this cell.
      assert.deepEqual(await restore(net,"alice",0,3,id),{status:200,rev:4});
      await net.settle(()=>[a,b].every(s=>s.rev===4 && s.status==="saved"));
      assert.notEqual(value(a),lost);
      await refused([id]);
      // Alice writes one cell after the other, and one of them away and back, over one connection.
      for(const [at,text] of [["c:5:0","=1"],["c:6:0","=1"],["c:6:0","=2"],["c:6:0","=1"]]) a.edit((m:any)=>m.set(target,{[at]:text}));
      await net.settle(()=>[a,b].every(s=>s.rev===8 && s.status==="saved"));
      const [other,first,,last]=net.store.entries.slice(4).map((e:any)=>e.id);
      for(const over of [[other],[first],[last],[other,first,last,id]]) await refused(over,"c:6:0");
    } else {
      // Asked again it is the undoing, as it would have been at first.
      assert.equal((await undo()).status,200);
      await net.settle(()=>[a,b].every(s=>s.rev===4 && s.status==="saved"));
      assert.equal(value(a),kept);
      assert.deepEqual(await recover([id]),{status:200,rev:5});
      await net.settle(()=>[a,b].every(s=>s.rev===5 && s.status==="saved"));
      assert.deepEqual([a,b].map(value),["=7+7","=7+7"]);
    }
  }
});
test("what another tab has recovered is replaced by something newer that names it, and the limit for that stays",async t=>{
  const {net,a,b,value,over,recover}=await lostToUndoing(t), first=crypto.randomUUID(), others=()=>Array.from({length:15},()=>crypto.randomUUID());
  // The answer got lost, and fifteen more attempts never arrived. Without the first number nobody can tell
  // any more that it is their own. It is refused, and says so.
  assert.deepEqual(await recover("alice",{id:first}),{status:200,rev:9});
  assert.deepEqual(await recover("alice",{value:null,over:[over,...others()]}),{status:409,error:"changed",rev:9});
  assert.equal((await recover("alice",{value:null,over:[over,first,...others()]})).status,400);
  await net.settle(()=>[a,b].every(s=>s.rev===9));
  assert.deepEqual([a,b].map(value),["=7+7","=7+7"]);
  assert.deepEqual(await recover("alice",{value:null,over:[over,first,...others().slice(1)]}),{status:200,rev:10});
  await net.settle(()=>[a,b].every(s=>s.rev===10));
  assert.deepEqual([a,b].map(value),[undefined,undefined]);
});
for(const newest of ["the value of the undoing","what is there already","nothing twice"]) test("what its writer deliberately writes again is newer than a request that is late, with "+newest,async t=>{
  const {net,a,b,target,cell,kept,put,over,recover}=await lostToUndoing(t), [late,first,last]=Array.from({length:3},()=>crypto.randomUUID());
  const reads=(s:any)=>s.view.get(target).attrs[cell]??null, want=newest==="the value of the undoing"?kept:newest==="nothing twice"?null:"=7+7";
  let rev=8;
  // Otherwise the same value went on top before, under another number.
  if(want!==kept) assert.deepEqual(await recover("alice",{id:first,value:want}),{status:200,rev:++rev});
  // Nothing grows, so there is room for it also in a full document.
  if(want!==null) ((await (net as any).room.load(net.store.row)) as any).bytes=LIMITS.bytes;
  const again=()=>recover("alice",{id:last,value:want,over:want===kept?[over,late]:[over,first,late]});
  assert.deepEqual(await again(),{status:200,rev:++rev});
  // Each of them arrives twice, and the late one cannot know of the last.
  const older=()=>recover("alice",{id:late,value:"=8+8",over:want===kept?[over]:[over,first]});
  for(let turn=0;turn<2;turn++) {
    assert.deepEqual(await older(),{status:409,error:"changed",rev});
    assert.deepEqual(await again(),{status:200,rev});
    net.wake();
  }
  await net.settle(()=>[a,b].every(s=>s.rev===rev && s.status==="saved"));
  assert.deepEqual([net.store.row.rev,...[a,b].map(reads)],[rev,want,want]);
  // Bob writes the same words. These are his, and nothing goes on top of them.
  put(b,"=9+9");
  if(want===null) b.edit((m:any)=>m.set(target,{[cell]:null})); else put(b,want);
  await net.settle(()=>[a,b].every(s=>s.rev===rev+2 && s.status==="saved"));
  const {subject}=net.store.entries.at(-1)!;
  assert.equal(subject,"bob");
  assert.deepEqual(await recover("alice",{value:want,over:[over,last]}),{status:200,rev:rev+2});
  assert.deepEqual(await recover("alice",{value:"=8+8",over:[over,last]}),{status:409,error:"changed",rev:rev+2});
  assert.deepEqual([net.store.row.rev,...[a,b].map(reads)],[rev+2,want,want]);
});
test("a cell that is written again as it is has its value from that change",async t=>{
  const net=await grid(); t.after(()=>net.close());
  net.grant("bob","editor");
  const a=net.join("alice"), b=net.join("bob");
  await net.settle();
  const target=at(a,"s"), write=(s:any,cell:string,value:string|null,anew?:boolean)=>s.edit((m:any)=>m.set(target,{[cell]:value},anew)).length;
  assert.deepEqual([write(b,"c:0:0","1"),write(b,"c:3:3",null)],[0,0]);
  for(const [cell,value] of [["c:0:0","1"],["c:3:3",null]] as [string,string|null][]) {
    assert.equal(write(b,cell,value,true),1);
    await net.settle(()=>[a,b].every(s=>s.rev===net.store.row.rev && s.status==="saved"));
    assert.deepEqual([a,b].map(s=>s.view.get(target).attrs[cell]??null),[value,value]);
    assert.deepEqual(a.model.wrote([{target,cell}]).map(({peer}:any)=>peer),[b.own]);
  }
  assert.equal(net.store.row.rev,2);
  assert.deepEqual(await a.cellConflicts(),[]);
});
test("a value that does not fit in the document any more is refused for good, until there is room",async t=>{
  const {net,a,b,kept,value,recover}=await lostToUndoing(t), id=crypto.randomUUID();
  ((net as any).room.model as any).bytes=LIMITS.bytes;
  assert.deepEqual(await recover("alice",{id}),{status:413,error:"limit",rev:8});
  assert.deepEqual([net.store.row.rev,value(a),value(b)],[8,kept,kept]);
  // The same number again, once it fits.
  assert.deepEqual(await recover("alice",{id}),{status:200,rev:9});
  await net.settle(()=>[a,b].every(s=>s.rev===9));
  assert.deepEqual([a,b].map(value),["=7+7","=7+7"]);
});
test("what lost to an undoing ends with the grant, also if that is replaced right before the room writes",async t=>{
  const {net,b,kept,value,recover}=await lostToUndoing(t), next=crypto.randomUUID();
  net.store.race=()=>{ net.store.envelopes.get("alice")!.generation=next; };
  assert.equal((await recover()).status,403);
  assert.deepEqual(await recover(),{status:409,error:"changed"});
  assert.deepEqual([net.store.row.rev,value(b)],[8,kept]);
});
for(const beside of [true,false]) test("after a reconnect that begins at a newer checkpoint, a formula "+(beside?"is still undone":"that was written over stays"),async t=>{
  const {net,a,b,lost,kept,undo,value,put}=await putBack(t);
  net.offline(a);
  await net.settle(()=>a.status==="offline");
  put(b,beside?"beside it":"=9+9",beside?"c:0:1":"c:0:0");
  if(!beside) put(b,lost);
  const rev=beside?4:5;
  await net.settle(()=>b.rev===rev && b.status==="saved");
  await (net.room as any).save(net.store.row);
  assert.equal(net.store.row.checkpoint.rev,rev);
  // More than fits into the changes one by one.
  const since=net.store.since.bind(net.store);
  net.store.since=async(from,limit)=>limit===501?Array(501):since(from,limit);
  net.online(a);
  await net.settle(()=>a.status==="saved" && a.rev===rev);
  assert.equal((await undo()).status,beside?200:409);
  await net.settle(()=>[a,b].every(s=>s.rev===(beside?rev+1:rev)));
  assert.deepEqual([a,b].map(value),beside?[kept,kept]:[lost,lost]);
});
/** Alice and Bob have written the same cell. `who` is signed in where Alice's session asks. */
async function contested(t:any,wire:(path:string,body:any,actor:string|undefined,who:string)=>Promise<Response>,net:Net) {
  t.after(()=>net.close());
  net.grant("bob","editor");
  const here={who:"alice"}, journal=new MemoryJournal();
  const a=net.join("alice",{journal,lapsed:async()=>"other",request:(path:string,body?:any,_signal?:any,actor?:string)=>wire(path,body,actor,here.who)}), b=net.join("bob");
  await net.settle();
  const target=at(a,"s");
  net.offline(b);
  await net.settle(()=>b.status==="offline");
  b.edit((m:any)=>m.set(target,{"c:0:0":"=1+1"}));
  a.edit((m:any)=>m.set(target,{"c:0:0":"=2+2"}));
  await net.settle(()=>a.status==="saved");
  net.online(b);
  await net.settle(()=>[a,b].every(s=>s.status==="saved" && s.rev===2));
  const [entry]=await a.cellConflicts();
  /** An edit that the room never hears of. */
  const unsent=async()=>{
    a.socketEnd.send=()=>{};
    a.edit((m:any)=>m.set(target,{"c:0:1":"not sent"}));
    await a.writing;
    assert.equal(journal.entries.size,1);
  };
  const stored=()=>JSON.stringify([net.store.row.rev,net.store.entries.length,net.store.versionRows.filter((v:any)=>v.label)]);
  return {a,b,here,journal,unsent,stored,acts:{name:()=>a.nameVersion("Mine"),restore:()=>a.restoreVersion(0,2),keep:()=>a.settle(entry),other:()=>a.settle(entry,true)}};
}
for(const act of ["name","restore","keep","other"] as const) test("to "+act+" is done for the account of the session or not at all",async t=>{
  for(const [who,code] of [["alice",""],["bob","412"],["","401"]]) await t.test(who||"nobody",async t=>{
    const net=await grid();
    const {a,b,here,journal,unsent,stored,acts}=await contested(t,(path,body,actor,who)=>net.http(who,path,body,actor),net);
    if(!code) {
      await acts[act]();
      if(act==="name") assert.deepEqual(net.store.versionRows.filter((v:any)=>v.label).map(({label,subject}:any)=>[label,subject]),[["Mine","alice"]]);
      else assert.deepEqual([net.store.entries.length,net.store.entries.at(-1).subject],[3,"alice"]);
      return;
    }
    // Nothing is restored over an edit that is still on its way, whoever asks.
    if(act!=="restore") await unsent();
    const before=stored();
    here.who=who;
    await assert.rejects(acts[act](),(e:any)=>e.message===code);
    await net.settle(()=>a.events.some((e:any)=>e.kind==="ended"));
    assert.equal(stored(),before);
    assert.equal(journal.entries.size,act==="restore"?0:1);
    assert.equal((await b.cellConflicts()).length,1);
  });
});
for(const older of [false,true]) for(const code of [200,401,412]) for(const act of ["name","keep"] as const)
  test("to "+act+", answered with "+code+" only after the connection is back, on "+(older?"an older":"a current")+" server",async t=>{
  const net=await grid(), asked=Promise.withResolvers<void>(), gate=Promise.withResolvers<void>();
  let armed=false, posts=0;
  const {a,here,stored,acts}=await contested(t,async(path,body,actor,who)=>{
    if(body) posts++;
    const real=async()=>{
      const res=await net.http(who,path,body,older?undefined:actor);
      if(!older || !path.endsWith("/room")) return res;
      const {bound,sole,...info}=await res.json() as any;
      return Response.json(info);
    };
    // An older server is asked who is here first, and answers with somebody else's name.
    if(!armed || !(older?path.endsWith("/room"):body)) return real();
    armed=false;
    const answer=code===200?await real():older && code===412?Response.json({role:"editor",actor:"0".repeat(12)}):Response.json({},{status:code});
    asked.resolve();
    await gate.promise;
    return answer;
  },net);
  assert.equal(!!a.bound,!older);
  const done=code===200 && !older;
  const before=stored();
  armed=true;
  const change=acts[act]().then(()=>"done",(e:any)=>e.message);
  await asked.promise;
  const sent=posts;
  net.offline(a);
  await net.settle(()=>!a.synced);
  net.online(a);
  await net.settle(()=>a.synced && a.status==="saved");
  gate.resolve();
  // What was done for the account that is still here is no failure.
  assert.equal(await change,done?"done":"409");
  await net.settle();
  assert.deepEqual([a.status,posts,a.events.some((e:any)=>e.kind==="ended")],["saved",sent,false]);
  assert.equal(stored()===before,!done);
  // The session still works, and a refusal on the connection of now still ends it.
  if(!done) await acts[act]();
  here.who="bob";
  const now=stored();
  await assert.rejects(acts.name(),(e:any)=>e.message==="412");
  await net.settle(()=>a.events.some((e:any)=>e.kind==="ended"));
  assert.deepEqual([a.status,stored()],["revoked",now]);
});
test("what is only read for somebody else is refused, and the session goes on",async t=>{
  const net=await grid();
  const {a,here}=await contested(t,(path,body,actor,who)=>net.http(who,path,body,actor),net);
  here.who="bob";
  for(const read of [()=>a.versions(),()=>a.version(1),()=>a.cellConflicts()]) await assert.rejects(read(),(e:any)=>e.message==="412");
  assert.equal(a.status,"saved");
  here.who="alice";
  assert.equal((await a.cellConflicts()).length,1);
});
test("a server that cannot tell accounts apart is asked who is here before each change",async t=>{
  const net=await grid();
  let older=true, meanwhile:null|(()=>void)=null;
  const posts:(string|undefined)[]=[];
  const {a,here,journal,stored,acts,unsent}=await contested(t,async(path,body,actor,who)=>{
    if(body) posts.push(actor);
    const res=await net.http(who,path,body,older?undefined:actor);
    if(!older || !path.endsWith("/room")) return res;
    const {bound,sole,...info}=await res.json() as any;
    meanwhile?.();
    return Response.json(info);
  },net);
  await acts.name();
  assert.deepEqual(posts,[undefined]);
  // By the time that it has answered there is something to lose.
  let wrote:Promise<void>|undefined;
  meanwhile=()=>{ wrote=unsent(); };
  const before=stored();
  await assert.rejects(acts.restore(),(e:any)=>e.message==="409");
  await wrote;
  meanwhile=null;
  assert.deepEqual([posts.length,stored()],[1,before]);
  // It can tell by now, and is told whom this is meant for.
  older=false;
  await acts.name();
  assert.match(posts.at(-1)!,/^[0-9a-f]{12}$/);
  older=true;
  const sent=posts.length, now=stored();
  here.who="bob";
  await assert.rejects(acts.keep(),(e:any)=>e.message==="412");
  await net.settle(()=>a.events.some((e:any)=>e.kind==="ended"));
  assert.deepEqual([posts.length,stored(),journal.entries.size],[sent,now,1]);
});
const until=4102444800000;
/** Everything that the side panel and the window for access can change. */
const sharing:Record<string,(s:any,still?:()=>void)=>Promise<any>>={
  invite:(s,still)=>s.ask("invite",{subject:"carol",role:"viewer",expires:until},still),
  link:(s,still)=>s.ask("link",{expires:until},still),
  "revoke access":(s,still)=>s.ask("revoke",{subject:"carol"},still),
  "revoke a link":(s,still)=>s.ask("revoke",{link:"given"},still),
  "change access":(s,still)=>s.ask("access",{history:true},still),
  stop:(s,still)=>s.ask("stop",{savedRev:s.rev},still),
};
const given=(net:Net)=>JSON.stringify([net.store.row.policy,net.store.events,net.store.trash]);
for(const [act,share] of Object.entries(sharing)) test("to "+act+" is done for the owner who opened the document or not at all",async t=>{
  for(const [who,code] of [["alice",""],["bob","412"],["","401"]]) await t.test(who||"nobody",async t=>{
    const net=await grid();
    const {a,b,here,journal,unsent}=await contested(t,(path,body,actor,who)=>net.http(who,path,body,actor),net);
    net.store.row.policy.links.given={expires:until};
    net.grant("carol","commenter");
    if(!code) {
      // To be the right account gives nobody a right that they do not have.
      const before=given(net);
      await assert.rejects(share(b),(e:any)=>e.message==="403");
      assert.equal(given(net),before);
      assert.equal(b.status,"saved");
      await share(a);
      const {grants,links,history,stopped}=net.store.row.policy;
      assert.equal(net.store.events.at(-1).actor,"alice");
      if(act==="invite") assert.equal(grants.carol.role,"viewer");
      if(act==="link") assert.equal(Object.keys(links).length,2);
      if(act==="revoke access") assert.equal(grants.carol,undefined);
      if(act==="revoke a link") assert.deepEqual(links,{});
      if(act==="change access") assert.equal(history,true);
      if(act==="stop") assert.deepEqual([stopped,net.store.trash],[true,true]);
      return;
    }
    await unsent();
    const before=given(net);
    here.who=who;
    await assert.rejects(share(a),(e:any)=>e.message===code);
    await net.settle(()=>a.events.some((e:any)=>e.kind==="ended"));
    assert.equal(given(net),before);
    assert.equal(journal.entries.size,1);
  });
});
test("sharing on a server that cannot tell accounts apart is changed only after it was asked who is here",async t=>{
  for(const [act,share] of Object.entries(sharing)) await t.test(act,async t=>{
    const net=await grid(), posts:(string|undefined)[]=[];
    let older=true;
    const {a,here,journal,unsent}=await contested(t,async(path,body,actor,who)=>{
      if(body) posts.push(actor);
      const res=await net.http(who,path,body,older?undefined:actor);
      if(!older || !path.endsWith("/room")) return res;
      const {bound,sole,...info}=await res.json() as any;
      return Response.json(info);
    },net);
    net.store.row.policy.links.given={expires:until};
    net.grant("carol","commenter");
    const before=given(net);
    // Not wanted any more by the time that the server has said who is here.
    await assert.rejects(share(a,()=>{ throw Error("409"); }),(e:any)=>e.message==="409");
    assert.deepEqual([posts.length,given(net),a.status],[0,before,"saved"]);
    if(act!=="stop") {
      await share(a);
      assert.deepEqual(posts,[undefined]);
      older=false;
      await share(a);
      assert.match(posts.at(-1)!,/^[0-9a-f]{12}$/);
      older=true;
    }
    await unsent();
    const sent=posts.length, now=given(net);
    here.who="bob";
    await assert.rejects(share(a),(e:any)=>e.message==="412");
    await net.settle(()=>a.events.some((e:any)=>e.kind==="ended"));
    assert.deepEqual([posts.length,given(net),journal.entries.size],[sent,now,1]);
  });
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
