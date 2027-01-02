// What was dismissed, over the journal of a device as it is in a browser: see `device.ts`.
import test from "node:test";
import assert from "node:assert/strict";
import { Net } from "./harness.ts";
import { clearEnded } from "../../../crates/maktab-web/js/live-journal.mjs";
import { remains } from "../../../crates/maktab-web/js/live-session.mjs";
import { fresh, refresh, visit } from "./device.ts";

const at=(s:any,ref:string)=>s.view.list().find((n:any)=>n.attrs.ref===ref), A="c:5:0", B="c:7:0";
const calm=(s:any)=>s.synced && !s.outbox.length && !s.unsaved && !s.checking && !s.asking;
/** What the room itself has in these cells. */
async function stands(net:any,target:string,...cells:string[]) {
  const reader=net.join("alice");
  await net.settle(()=>reader.synced && reader.rev===net.store.row.rev);
  const {attrs}=reader.view.get(target);
  reader.stop();
  return cells.map(cell=>attrs[cell]);
}
const listed=async(net:any)=>(await (await net.http("alice","/v1/live/"+net.id+"/conflicts")).json()).cellConflicts;
/** The room has `=1` of Bob in one cell. Then his first tab writes `=2` there and in `others`, or one after the other
    all `values`, and sends that. The network holds it: `deliver` brings it to the room, also if that tab is gone by
    then. A second tab of his knows by now that the room has refused the last value of the first cell. */
async function underway(t:any,others=[B],values=["=2"]) {
  const store=fresh(), net:any=await Net.create("jadawel",[{ref:"s1",kind:"sheet",attrs:{name:"Sales","c:0:0":"10"}}]);
  t.after(()=>net.close());
  net.grant("bob","editor");
  const first=net.join("bob",{journal:await visit(net)});
  await net.settle(()=>calm(first));
  const target=at(first,"s1").id, id=crypto.randomUUID(), again=crypto.randomUUID();
  const claim=(value:string,over:string[])=>({id,undo:crypto.randomUUID(),target,cell:A,value,over,again:crypto.randomUUID(),grant:crypto.randomUUID()});
  const older={...claim("=1",[id]),again}, later:any[]=[];
  // Each names only the one before it.
  for(const value of values) later.push(claim(value,[id,later.at(-1)?.again??again]));
  const newest=later.at(-1);
  const write=(value:string,cells:string[],over:any)=>{ for(const op of first.edit((m:any)=>m.set(target,Object.fromEntries(cells.map(cell=>[cell,value]))))) op.over=[over]; };
  write("=1",[A],older);
  await net.settle(()=>calm(first) && net.store.row.rev===1);
  const second=net.join("bob",{journal:await visit(net)});
  await net.settle(()=>calm(second) && second.claims.size===1);
  const end=first.socketEnd, send=end.send.bind(end), held:Uint8Array[]=[];
  end.send=(data:Uint8Array)=>{ held.push(data); };
  for(const one of later) write(one.value,[A,...others],one);
  await net.settle(()=>held.length===2*values.length && !first.unsaved);
  assert.equal((await second.newer(id)).again,newest.again);
  await second.refuse(id,"size");
  return {net,store,first,second,target,newest,held,
    dismiss:()=>second.dismiss(newest.again),
    /** That tab ends, and what it has sent is still on its way. */
    shut(){ end.close=()=>{}; first.stop(); },
    /** The network goes on with what it holds, also once that tab has closed its connection. */
    linger(){ end.close=()=>{}; },
    /** From here on the network holds nothing of it any more, or only what comes after so many edits. */
    deliver(edits=Infinity){ end.send=send; for(const data of held.splice(0,2*edits)) send(data); }};
}
/** A tab that gets everything of the room, and of which the room hears nothing after its HELLO. */
const unheard=(net:any,journal:any)=>{
  const tab=net.join("bob",{journal,open:(path:string,protocol:string)=>{
    const end=tab.socketEnd=net.open("bob",path,protocol), send=end.send.bind(end);
    let greeted=false;
    end.send=(data:Uint8Array)=>{ if(!greeted) send(data); greeted=true; };
    return end;
  }});
  return tab;
};

for(const rest of [true,false]) for(const when of ["while another tab is there","while nobody is there"])
test("a dismissed value that arrives after its tab and the one that replaced it were closed is put right, "+when+(rest?", with a rest":""),async t=>{
  const {net,store,second,target,dismiss,shut,deliver}=await underway(t,rest?[B]:[]);
  shut();
  await dismiss();
  second.stop();
  // This one replaces it in the journal, or drops it, and is closed before anything else happens.
  const third=net.join("bob",{journal:await visit(net)});
  await net.settle(()=>calm(third) && net.store.row.rev===(rest?2:1));
  third.stop();
  // What is left of it says what is still to be done, and nobody can read there which cell that is about.
  assert.deepEqual(store.notes.filter(({open})=>open).map(({late,into})=>[!!late.bytes,!!into]),[[true,rest]]);
  for(const word of [target,A]) assert.ok(!store.text().includes(word));
  // However long that takes.
  store.age(40);
  const during=when==="while another tab is there";
  let last=during?net.join("bob",{journal:await visit(net)}):null;
  if(last) await net.settle(()=>calm(last));
  const {rev}=net.store.row;
  deliver();
  await net.settle(()=>net.store.row.rev>rev);
  last??=net.join("bob",{journal:await visit(net)});
  await net.settle(()=>calm(last) && net.store.row.rev===rev+2);
  assert.deepEqual(await stands(net,target,A,B),["=1",rest?"=2":undefined]);
  assert.deepEqual([last.view.get(target).attrs[A],await listed(net)],["=1",[]]);
  // It is done once.
  await t.waitFor(async()=>assert.deepEqual([(await last.journal.list()).length,store.notes.filter(({late})=>late).length],[0,0]));
  last.stop();
  const next=net.join("bob",{journal:await visit(net)});
  await net.settle(()=>calm(next));
  assert.equal(net.store.row.rev,rev+2);
});

for(const how of ["both at once","one after the other","both at once, with a rest"]) test("of two dismissed values of one cell that arrive while nobody is there neither stays, "+how,async t=>{
  const rest=how.endsWith("rest"), {net,store,second,target,dismiss,shut,deliver}=await underway(t,rest?[B]:[],["=2","=3"]);
  shut();
  await dismiss();
  second.stop();
  /** What a new tab shows once the room is at that revision. */
  const visits=async(rev:number)=>{
    const tab=net.join("bob",{journal:await visit(net)});
    await net.settle(()=>calm(tab) && net.store.row.rev===rev);
    const shown=tab.view.get(target).attrs[A];
    tab.stop();
    return shown;
  };
  // This one takes both out of the journal, and is closed before either of them has arrived.
  const before=net.store.row.rev+(rest?2:0);
  assert.equal(await visits(before),"=1");
  assert.deepEqual(store.notes.filter(({open})=>open).map(({late})=>!!late.bytes),[true,true]);
  if(how==="one after the other") {
    deliver(1);
    await net.settle(()=>net.store.row.rev===before+1);
    assert.equal(await visits(before+2),"=1");
    assert.deepEqual(await stands(net,target,A),["=1"]);
  }
  const {rev}=net.store.row, left=how==="one after the other"?1:2;
  deliver();
  await net.settle(()=>net.store.row.rev===rev+left);
  // The value before the last one was dismissed as well. So it is not what the cell gets, and once is enough.
  assert.equal(await visits(rev+left+1),"=1");
  assert.deepEqual(await stands(net,target,A,B),["=1",rest?"=3":undefined]);
  assert.equal(await visits(rev+left+1),"=1");
  await t.waitFor(()=>assert.equal(store.notes.filter(({late})=>late).length,0));
});

for(const how of ["before","after"]) for(const copy of ["the device has the copy","the device could not take the copy","only the server has the copy"])
test("a dismissed value that arrives "+how+" the recovery copy with it is gone is put right, and "+copy,async t=>{
  const {net,store,first,second,target,dismiss,shut,held,deliver}=await underway(t,[]);
  // A new sheet on top of it. Nobody knows whether that was sent, so all of it is set aside.
  first.edit((m:any)=>m.create("sheet",{attrs:{name:"Extra"}}).ops);
  await net.settle(()=>held.length===4 && !first.unsaved);
  shut();
  await dismiss();
  second.stop();
  const journal=await visit(net);
  if(copy==="the device could not take the copy") store.full=true;
  let tab=net.join("bob",{journal});
  await net.settle(()=>!!tab.branch);
  store.full=false;
  assert.deepEqual([tab.reason,!!tab.branch.unsealed,tab.branch.entries.length,net.store.row.rev],["dismissed",copy==="the device could not take the copy",2,1]);
  const {branchId}=tab.branch, [item]=tab.branch.entries;
  assert.deepEqual(item.gone,[JSON.stringify([target,A])]);
  if(!tab.branch.unsealed) {
    // What is still to be done is noted beside the copy, and nobody can read there which cell that is about.
    assert.equal((await journal.list()).length,0);
    assert.deepEqual(store.notes.filter(({open})=>open).map(({late})=>!!late.bytes),[true]);
    for(const word of [target,A]) assert.ok(!store.text().includes(word));
  }
  if(copy==="only the server has the copy") {
    tab.stop();
    for(const name of ["branches","meta"]) store.tables.get(name)!.rows.clear();
    tab=net.join("bob",{journal:await visit(net)});
    await net.settle(()=>!!tab.branch);
    assert.equal(tab.branch.branchId,branchId);
  }
  // Only the edit that was dismissed gets there. The new sheet is lost on its way.
  const arrive=async()=>{ deliver(1); await net.settle(()=>net.store.row.rev===2); };
  if(how==="before") await arrive();
  // Whoever has saved the copy, or does not want it, lets go of it here.
  await tab.clearBranch(branchId);
  tab.stop();
  store.age(40);
  if(how==="after") {
    const between=net.join("bob",{journal:await visit(net)});
    await net.settle(()=>calm(between));
    assert.equal(between.branch??null,null);
    between.stop();
    assert.equal(net.store.row.rev,1);
    await arrive();
  }
  const last=net.join("bob",{journal:await visit(net)});
  await net.settle(()=>calm(last) && net.store.row.rev===3);
  assert.deepEqual([await stands(net,target,A),await listed(net)],[["=1"],[]]);
  // Nothing else of the copy is written.
  assert.deepEqual(last.view.list().map((n:any)=>n.attrs.name),["Sales"]);
  await t.waitFor(async()=>assert.deepEqual([(await last.journal.list()).length,store.notes.filter(({late})=>late).length],[0,0]));
  last.stop();
  const next=net.join("bob",{journal:await visit(net)});
  await net.settle(()=>calm(next));
  assert.equal(net.store.row.rev,3);
});

test("a tab that is open when the recovery copy is made puts right what arrives, and the copy stays as it is",async t=>{
  const {net,store,first,second,target,dismiss,shut,held,deliver}=await underway(t,[]);
  first.edit((m:any)=>m.create("sheet",{attrs:{name:"Extra"}}).ops);
  await net.settle(()=>held.length===4 && !first.unsaved);
  shut();
  await dismiss();
  const tab=net.join("bob",{journal:await visit(net)});
  await net.settle(()=>!!tab.branch);
  deliver(1);
  await net.settle(()=>calm(second) && net.store.row.rev===3);
  assert.deepEqual([second.frozen,await stands(net,target,A)],[false,["=1"]]);
  const [branch]=await tab.journal.listBranches();
  assert.deepEqual([branch.branchId,branch.entries.length],[tab.branch.branchId,2]);
  // Nor does a new connection end the document there.
  second.socketEnd.close(1006);
  await net.settle(()=>calm(second));
  assert.deepEqual([second.frozen,second.branch??null,net.store.row.rev],[false,null,3]);
  await tab.clearBranch(branch.branchId);
  await t.waitFor(()=>assert.equal(store.notes.filter(({late})=>late).length,0));
});

test("a tab that is open does not send what another tab has set aside in a recovery copy",async t=>{
  fresh();
  const net:any=await Net.create("jadawel",[{ref:"s1",kind:"sheet",attrs:{name:"Sales"}}]);
  t.after(()=>net.close());
  net.grant("bob","editor");
  const first=net.join("bob",{journal:await visit(net)});
  await net.settle(()=>calm(first));
  const end=first.socketEnd, target=at(first,"s1").id;
  end.send=()=>{};
  first.edit((m:any)=>m.set(target,{[A]:"=2"}));
  await net.settle(()=>!first.unsaved && first.outbox.length===1);
  const second=unheard(net,await visit(net));
  await net.settle(()=>second.synced && second.outbox.length===1);
  await second.sealConflict("aside");
  assert.equal(second.branch.entries.length,1);
  end.close(1006);
  await net.settle(()=>!!first.branch);
  assert.deepEqual([first.branch.branchId,first.frozen,net.store.row.rev],[second.branch.branchId,true,0]);
});

/** A new tab that has looked for copies and said hello, and for which the answer of the room waits until `go`. */
async function greeting(t:any,net:any) {
  const tab=net.join("bob",{journal:await visit(net)}), go=tab.hold(), posted:string[]=[], request=tab.request;
  tab.request=(path:string,body:any,...rest:any[])=>{ if(body && path.endsWith("comments")) posted.push(body.id); return request(path,body,...rest); };
  await t.waitFor(()=>assert.ok(tab.peer && tab.head===0 && !tab.synced));
  return {tab,go,posted};
}
for(const what of ["an edit","a comment","what an edit was replaced with"]) for(const then of ["is there","is gone again"])
test(what+" does not go out if its copy is made right after a tab has looked for copies, and that "+then,async t=>{
  const replaced=what.startsWith("what"), {net,first,second,target,dismiss,linger}=await underway(t);
  linger();
  if(replaced) {
    await dismiss();
    // Another tab replaces it, and is closed before the room hears of that.
    const third=unheard(net,await visit(net));
    await net.settle(()=>third.synced && !third.asking && !!third.outbox[0]?.was);
    third.stop();
  } else {
    if(what==="a comment") {
      const request=first.request;
      first.request=(path:string,body:any,...rest:any[])=>body && path.endsWith("comments")?new Promise(()=>{}):request(path,body,...rest);
      void first.note({kind:"comment",text:"only in the copy",anchor:{target,start:0,end:0}});
      await net.settle(()=>!first.unsaved && first.outbox.length===2);
    }
  }
  second.stop();
  const {tab,go,posted}=await greeting(t,net);
  assert.equal(tab.outbox.length,what==="a comment"?2:1);
  if(replaced) assert.deepEqual([!!tab.outbox[0].was,tab.outbox[0].gone],[true,undefined]);
  // The first tab has what it wrote itself, whatever that is by now.
  await first.sealConflict("aside");
  assert.equal(!!first.branch.unsealed,false);
  const {branchId,entries}=first.branch;
  assert.equal(entries.length,what==="a comment"?2:1);
  if(then==="is gone again") await first.clearBranch(branchId);
  go();
  if(then==="is there") {
    await net.settle(()=>!!tab.branch);
    assert.deepEqual([tab.branch.branchId,tab.frozen,tab.view??null],[branchId,true,null]);
  } else {
    await net.settle(()=>calm(tab));
    assert.deepEqual([tab.branch??null,tab.frozen,tab.view.get(target).attrs[B]],[null,false,undefined]);
  }
  assert.deepEqual([net.store.row.rev,posted,await stands(net,target,A,B)],[1,[],["=1",undefined]]);
});

test("a tab with edits that nobody has set aside sends them once, and what is written then does not wait for the journal",async t=>{
  fresh();
  const net:any=await Net.create("jadawel",[{ref:"s1",kind:"sheet",attrs:{name:"Sales"}}]);
  t.after(()=>net.close());
  net.grant("bob","editor");
  const first=net.join("bob",{journal:await visit(net)});
  await net.settle(()=>calm(first));
  const target=at(first,"s1").id;
  first.socketEnd.send=()=>{};
  for(const cell of [A,B]) first.edit((m:any)=>m.set(target,{[cell]:"=2"}));
  await net.settle(()=>!first.unsaved && first.outbox.length===2);
  first.stop();
  const {tab,go}=await greeting(t,net);
  go();
  await net.settle(()=>calm(tab) && net.store.row.rev===2);
  const real=tab.journal.exchange;
  let asked=0;
  tab.journal.exchange=(turn:any)=>{ asked++; return real(turn); };
  tab.edit((m:any)=>m.set(target,{"c:9:0":"on"}));
  await net.settle(()=>calm(tab) && net.store.row.rev===3);
  assert.deepEqual([asked,await stands(net,target,A,B,"c:9:0")],[0,["=2","=2","on"]]);
});

test("a tab that is open shows the copy of another one as that is, with what it never had itself",async t=>{
  fresh();
  const net:any=await Net.create("jadawel",[{ref:"s1",kind:"sheet",attrs:{name:"Sales"}}]);
  t.after(()=>net.close());
  net.grant("bob","editor");
  const first=net.join("bob",{journal:await visit(net)});
  await net.settle(()=>calm(first));
  const end=first.socketEnd, target=at(first,"s1").id, write=async(cell:string)=>{ first.edit((m:any)=>m.set(target,{[cell]:"=2"})); await first.writing; };
  end.send=()=>{};
  await write(A);
  const second=unheard(net,await visit(net));
  await net.settle(()=>second.synced && second.outbox.length===1);
  // That tab hears nothing of this one.
  await write(B);
  await first.sealConflict("aside");
  assert.equal(first.branch.entries.length,2);
  second.socketEnd.close(1006);
  await net.settle(()=>!!second.branch);
  assert.deepEqual([second.branch.branchId,second.view??null],[first.branch.branchId,null]);
  assert.deepEqual(second.branch.entries.map((item:any)=>second.shows(item)),[false,false]);
  second.openBranch();
  const {attrs}=second.view.get(target);
  assert.deepEqual([attrs[A],attrs[B]],["=2","=2"]);
  assert.deepEqual(second.branch.entries.map((item:any)=>second.shows(item)),[true,true]);
  // What was in the copy is not shown any more once that is gone.
  await second.clearBranch(second.branch.branchId);
  assert.deepEqual([second.view??null,net.store.row.rev],[null,0]);
});

test("an edit that one tab has set aside and another one has replaced is lost once",async t=>{
  const {net,first,second,dismiss,linger}=await underway(t);
  await dismiss();
  second.stop();
  let end:any;
  const tab=net.join("bob",{journal:await visit(net),refresh:refresh(net),open:(path:string,protocol:string)=>{
    end=net.open("bob",path,protocol);
    const send=end.send.bind(end);
    let greeted=false;
    end.send=(data:Uint8Array)=>{ if(!greeted) send(data); greeted=true; };
    return end;
  }});
  await net.settle(()=>tab.synced && !tab.asking && !!tab.outbox[0]?.was);
  linger();
  await first.sealConflict("aside");
  assert.equal(first.branch.entries[0].was,undefined);
  net.grant("bob","viewer");
  end.close(1006);
  await net.settle(()=>tab.role==="viewer" && tab.synced);
  assert.deepEqual(tab.events.filter((e:any)=>e.kind==="unsent").map(({count}:any)=>count),[1]);
});

test("of one edit in two forms only the newer one counts, whichever side has it, and what is another edit counts for itself",()=>{
  const spots=[A,B].map(cell=>JSON.stringify(["s",cell])), claim=(again:string,cell:string)=>({id:"u",target:"s",cell,again,over:[]});
  const row=(counter:number,cells:string[],more:any={})=>({op:{peer:7,counter,intent:new TextEncoder().encode(JSON.stringify({intents:cells.map(key=>({kind:"set_attr",id:"s",key,value:"=2"}))}))},...more});
  const lost=(rows:any[],items:any[],{owed=[],claims=[]}:any={})=>{ const {lost,open}=remains(rows,{items,owed,claims}); return [lost,!!open]; };
  const old=()=>row(0,[A,B],{gone:[spots[0]]}), next=(more:any={})=>row(5,[B],{was:["7:0"],...more});
  for(const [rows,items] of [[[old()],[next()]],[[next()],[old()]],[[old(),next()],[]],[[],[old(),next()]]]) assert.deepEqual(lost(rows,items),[1,false]);
  // Through all that was between them.
  assert.deepEqual(lost([old()],[row(9,[B],{was:["7:0","7:5"]}),next()]),[1,false]);
  // The older form can say that the rest was dismissed as well, and the tab with the newer one has not heard of it.
  const known=claim("a",B);
  assert.deepEqual(lost([row(0,[A,B],{gone:spots})],[next({over:[known]})],{claims:[known]}),[0,false]);
  // The room has the newer one.
  assert.deepEqual(lost([old()],[],{owed:[next()]}),[0,false]);
  // Another edit is no form of it, also if it is about the same cell. And what puts a cell right is nobody's loss.
  assert.deepEqual(lost([old()],[next(),row(20,[B])]),[2,false]);
  const mends=row(0,[A],{op:{...row(0,[A]).op,peer:3},gone:[spots[0]],mends:[[7,0,1]]});
  assert.deepEqual(lost([old(),mends],[next()]),[1,false]);
  assert.deepEqual(lost([mends],[]),[0,false]);
});

for(const sealer of ["the tab that wrote it","the tab that replaced it"])
test("an edit that was replaced in one tab and set aside in another one is only in the copy, made by "+sealer,async t=>{
  const {net,first,second,target,dismiss,linger}=await underway(t,[]);
  first.edit((m:any)=>m.set(target,{[B]:"kept"}));
  await net.settle(()=>!first.unsaved && first.outbox.length===2);
  await dismiss();
  second.stop();
  // This one drops the first edit, and writes the second one anew. The room hears nothing of that.
  let end:any, hears=false;
  const third=net.join("bob",{journal:await visit(net),open:(path:string,protocol:string)=>{
    end=net.open("bob",path,protocol);
    if(hears) return end;
    const send=end.send.bind(end);
    let greeted=false;
    end.send=(data:Uint8Array)=>{ if(!greeted) send(data); greeted=true; };
    return end;
  }});
  await net.settle(()=>third.synced && third.outbox.length===1 && !!third.outbox[0].was && third.peer===third.outbox[0].op.peer);
  const number=({op}:any)=>op.peer+":"+op.counter, [,old]=first.outbox, [anew]=third.outbox;
  assert.notEqual(number(anew),number(old));
  assert.deepEqual([anew.was,anew.over,anew.gone],[[number(old)],undefined,undefined]);
  const [maker,other]=sealer==="the tab that wrote it"?[first,third]:[third,first];
  if(maker===first) linger();
  await maker.sealConflict("aside");
  assert.ok(maker.branch.entries.some((item:any)=>number(item)===number(maker===first?old:anew)));
  // The other one comes back with what it has in its memory, and nothing holds it up any more.
  hears=true;
  (other===first?first.socketEnd:end).close(1006);
  await net.settle(()=>!!other.branch || net.store.row.rev>1);
  assert.deepEqual([other.branch?.branchId,other.frozen,net.store.row.rev],[maker.branch.branchId,true,1]);
  assert.deepEqual(await stands(net,target,A,B),["=1",undefined]);
});

for(const how of ["becomes a viewer","is refused"]) for(const left of ["nothing else","an edit that is missed"])
test("what was dismissed on its way is still only for its writer when the right ends, who "+how+" and has "+left,async t=>{
  const {net,second,target,newest,shut}=await underway(t,[]);
  shut();
  second.stop();
  let end:any;
  const tab=net.join("bob",{journal:await visit(net),refresh:refresh(net),open:(path:string,protocol:string)=>{
    end=net.open("bob",path,protocol);
    const send=end.send.bind(end);
    let greeted=false;
    end.send=(data:Uint8Array)=>{ if(!greeted) send(data); greeted=true; };
    return end;
  }});
  await net.settle(()=>tab.synced && tab.refused.size===1 && !!tab.outbox[0]?.sent);
  await tab.dismiss(newest.again);
  // It is on its way, so it stays on the screen. Nothing else says that anything is open.
  assert.deepEqual([tab.outbox.length,tab.owed.length,tab.claims.size,tab.refused.size,tab.view.get(target).attrs[A]],[1,0,0,0,"=2"]);
  const more=left!=="nothing else";
  if(more) { tab.edit((m:any)=>m.set(target,{[B]:"missed"})); await net.settle(()=>!tab.unsaved && tab.outbox.length===2); }
  if(how==="is refused") {
    tab.revoke();
    assert.equal(tab.unsent,true);
    return;
  }
  // The room's own document takes a while.
  const gate=Promise.withResolvers<void>(), asked=Promise.withResolvers<void>(), request=tab.request;
  tab.request=async(path:string,...rest:any[])=>{ if(path.endsWith("projection")) { asked.resolve(); await gate.promise; } return request(path,...rest); };
  net.grant("bob","viewer");
  end.close(1006);
  await net.within(asked.promise,"nobody asked for the projection");
  assert.deepEqual([tab.role,tab.outbox.length,tab.outdated],["viewer",0,true]);
  // Nobody misses what they have dismissed.
  assert.deepEqual(tab.events.filter((e:any)=>e.kind==="unsent").map(({count}:any)=>count),more?[1]:[]);
  gate.resolve();
  await net.settle(()=>tab.synced);
  assert.deepEqual([tab.outdated,tab.view.get(target).attrs[A],tab.view.get(target).attrs[B],net.store.row.rev],[false,"=1",undefined,1]);
});

for(const copy of ["the device has the copy","only the server has the copy"])
test("a tab that has not heard what others dismissed and took out says so in its recovery copy, and "+copy,async t=>{
  const {net,store,first,second,target,dismiss,linger,deliver}=await underway(t,[],["=2","=3"]), gone=[JSON.stringify([target,A])];
  await dismiss();
  second.stop();
  const third=net.join("bob",{journal:await visit(net)});
  await net.settle(()=>calm(third) && net.store.row.rev===1);
  third.stop();
  // Both rows are gone. Only the notes say what was dismissed, and the first tab has not read them.
  const own=new Set(first.outbox.map(({key}:any)=>key));
  assert.equal((await first.journal.list()).filter(({key}:any)=>own.has(key)).length,0);
  assert.deepEqual(first.outbox.map(({gone}:any)=>gone),[undefined,undefined]);
  const open=()=>store.notes.filter(({open})=>open).map(({late,sealed})=>[!!late?.bytes,!!sealed]);
  assert.deepEqual(open(),[[true,false],[true,false]]);
  linger();
  await first.sealConflict("aside");
  let tab=first;
  const {branchId}=first.branch, told=()=>{
    assert.deepEqual([!!tab.branch.unsealed,tab.branch.entries.map(({gone}:any)=>gone),tab.branch.preview],[false,[gone,gone],undefined]);
  };
  told();
  if(copy==="only the server has the copy") {
    tab.stop();
    for(const name of ["branches","meta"]) store.tables.get(name)!.rows.clear();
    tab=net.join("bob",{journal:await visit(net)});
    await net.settle(()=>!!tab.branch);
    assert.equal(tab.branch.branchId,branchId);
    told();
  }
  assert.deepEqual(open(),[[true,false],[true,false]]);
  await tab.clearBranch(branchId);
  tab.stop();
  store.age(40);
  assert.deepEqual(open(),[[true,false],[true,false]]);
  deliver();
  await net.settle(()=>net.store.row.rev===3);
  const last=net.join("bob",{journal:await visit(net)});
  await net.settle(()=>calm(last) && net.store.row.rev===4);
  assert.deepEqual([await stands(net,target,A),await listed(net)],[["=1"],[]]);
  await t.waitFor(()=>assert.equal(store.notes.filter(({late})=>late).length,0));
  last.stop();
  // That is settled, and nothing brings it back.
  const next=net.join("bob",{journal:await visit(net)});
  await net.settle(()=>calm(next));
  assert.equal(net.store.row.rev,4);
});

/** From here on that tab hears nothing of the room, which still gets what it sends. */
const deaf=(tab:any)=>{ tab.socketEnd.onmessage=()=>{}; };
for(const when of ["before it arrived","after it had arrived"]) for(const copy of ["the device has the copy","only the server has the copy"])
test("a tab that heard nothing says what was dismissed although that is settled already, taken out "+when+", and "+copy,async t=>{
  const {net,store,first,second,target,dismiss,linger,deliver}=await underway(t,[]), gone=[JSON.stringify([target,A])];
  deaf(first);
  await dismiss();
  second.stop();
  const late=when==="after it had arrived";
  if(late) { deliver(); await net.settle(()=>net.store.row.rev===2); }
  const third=net.join("bob",{journal:await visit(net)});
  await net.settle(()=>calm(third) && net.store.row.rev===(late?3:1));
  if(!late) deliver();
  // That tab puts it right, and nothing is left to be done.
  await net.settle(()=>calm(third) && net.store.row.rev===3);
  await t.waitFor(async()=>assert.deepEqual([(await third.journal.list()).length,store.notes.filter(({late,open})=>late || open).length],[0,0]));
  third.stop();
  assert.deepEqual([first.outbox.length,first.outbox[0].gone],[1,undefined]);
  assert.equal(store.notes.filter(({told})=>told).length,1);
  linger();
  await first.sealConflict("aside");
  let tab=first;
  const {branchId}=first.branch, told=()=>{
    assert.deepEqual([!!tab.branch.unsealed,tab.branch.entries.map(({gone}:any)=>gone),tab.branch.preview],[false,[gone],undefined]);
  };
  told();
  for(const word of [target,A]) assert.ok(!store.text().includes(word));
  // The copy does not open it again.
  assert.equal(store.notes.filter(({late,open})=>late || open).length,0);
  if(copy==="only the server has the copy") {
    tab.stop();
    for(const name of ["branches","meta"]) store.tables.get(name)!.rows.clear();
    tab=net.join("bob",{journal:await visit(net)});
    await net.settle(()=>!!tab.branch);
    assert.equal(tab.branch.branchId,branchId);
    told();
  }
  await tab.clearBranch(branchId);
  tab.stop();
  const last=net.join("bob",{journal:await visit(net)});
  await net.settle(()=>calm(last));
  assert.deepEqual([last.branch??null,net.store.row.rev,await stands(net,target,A),await listed(net)],[null,3,["=1"],[]]);
  last.stop();
  // What is settled goes with the other notes, and with the journal.
  store.age(40);
  const next=net.join("bob",{journal:await visit(net)});
  await net.settle(()=>calm(next));
  assert.equal(store.notes.filter(({told})=>told).length,0);
});

for(const again of [false,true]) test("a copy says what is settled of one edit and what is not, and only the rest is put right later"+(again?", also if another copy has it already":""),async t=>{
  const {net,store,first,second,target,dismiss,linger,deliver}=await underway(t,[B]), spots=[A,B].map(cell=>JSON.stringify([target,cell]));
  deaf(first);
  await dismiss();
  second.stop();
  const third=net.join("bob",{journal:await visit(net)});
  await net.settle(()=>calm(third) && net.store.row.rev===2);
  // As if the other cell had been dismissed as well, and was put right before.
  const id=first.outbox[0].op.op_id;
  await third.journal.exchange(async(_:any,notes:any)=>[{id,note:{...notes.get(id),there:true,open:true,...again && {sealed:true},told:{gone:[spots[1]],was:[]}}}]);
  third.stop();
  linger();
  await first.sealConflict("aside");
  assert.deepEqual([...first.branch.entries[0].gone].sort(),spots);
  assert.equal(first.branch.preview,undefined);
  let now:any;
  await first.journal.exchange(async(_:any,notes:any)=>{ now=notes.get(id); return []; });
  assert.deepEqual([now.late.gone,now.told.gone,!!now.into,!!now.open],[[spots[0]],[spots[1]],true,true]);
  assert.deepEqual([now.there,!!now.sealed],[true,again]);
  await first.clearBranch(first.branch.branchId);
  deliver();
  await net.settle(()=>net.store.row.rev===3);
  const last=net.join("bob",{journal:await visit(net)});
  await net.settle(()=>calm(last) && net.store.row.rev===4);
  assert.deepEqual([await stands(net,target,A,B),await listed(net)],[["=1","=2"],[]]);
  await last.journal.exchange(async(_:any,notes:any)=>{ now=notes.get(id); return []; });
  assert.deepEqual([now.late,now.open,[...now.told.gone].sort()],[undefined,undefined,spots]);
});

test("a copy of an edit whose row still says what was dismissed leaves that to be put right once",async t=>{
  const {net,store,first,second,target,dismiss,linger,deliver}=await underway(t,[]);
  deaf(first);
  await dismiss();
  second.stop();
  deliver();
  await net.settle(()=>net.store.row.rev===2);
  linger();
  await first.sealConflict("aside");
  assert.deepEqual([first.branch.entries[0].gone,first.branch.preview],[[JSON.stringify([target,A])],undefined]);
  assert.deepEqual(store.notes.filter(({late})=>late).map(({open})=>!!open),[true]);
  await first.clearBranch(first.branch.branchId);
  for(let i=0;i<2;i++) {
    const tab=net.join("bob",{journal:await visit(net)});
    await net.settle(()=>calm(tab) && net.store.row.rev===3);
    await t.waitFor(()=>assert.equal(store.notes.filter(({late})=>late).length,0));
    tab.stop();
  }
  assert.deepEqual(await stands(net,target,A),["=1"]);
});

test("an ended journal keeps nothing of what was dismissed, also if a row was just going",async t=>{
  const {net,store,first,second,target,dismiss}=await underway(t,[]);
  await dismiss();
  second.stop();
  const [{key,value}]=(await first.journal.list()).filter(({value}:any)=>value.gone);
  assert.deepEqual(value.gone,[JSON.stringify([target,A])]);
  await Promise.all([first.journal.remove(key,{...value,arrived:true}),first.journal.clear()]);
  assert.deepEqual([(await first.journal.list()).length,store.notes.length],[0,0]);
});

/** Two tabs, and the row of an edit that is about to go: the first tab is to note what was dismissed of it. */
async function going(t:any) {
  const {net,store,first,second,target,dismiss}=await underway(t,[]);
  await dismiss();
  second.stop();
  first.stop();
  const [{key,value}]=(await first.journal.list()).filter(({value}:any)=>value.gone);
  let open=()=>{}, held=0;
  const gate=new Promise<void>(go=>{ open=go; });
  return {net,store,first:first.journal,second:second.journal,key,value:{...value,over:[],arrived:true},target,
    open,held:()=>held,wait(){ held++; return gate; },
    /** Of that edit, and all notes. Other work can come back from the server's copy, which did not end here. */
    left:async()=>[(await first.journal.list()).filter((row:any)=>row.value.op?.op_id===value.op.op_id).length,store.notes.length]};
}
test("a journal that another tab has ended stays empty although a removal was just encrypting what it notes",async t=>{
  const {store,first,second,key,value,target,open,held,wait,left}=await going(t), real=crypto.subtle.encrypt;
  t.mock.method(crypto.subtle,"encrypt",async(how:any,...rest:any[])=>{
    if(new TextDecoder().decode(how.additionalData).includes('"told"')) await wait();
    return (real as any).call(crypto.subtle,how,...rest);
  });
  const removal=first.remove(key,value);
  await t.waitFor(()=>assert.equal(held(),1));
  await second.clear();
  open();
  await removal;
  assert.deepEqual(await left(),[0,0]);
  assert.ok(!store.text().includes(target));
  // Nor if the tab only begins with it now, and for the next work nothing is different.
  await first.remove(key,value);
  assert.deepEqual(await left(),[0,0]);
  const next=await first.add({...value,op:{...value.op,op_id:crypto.randomUUID()}});
  assert.ok(next>key);
  await first.remove(next,value);
  assert.deepEqual(await left(),[0,1]);
  // An ordinary edit, of which nothing was dismissed, goes as well, and nothing is noted about it.
  const {over:_,gone:__,arrived:___,...rest}=value, plain={...rest,op:{...value.op,op_id:crypto.randomUUID()}};
  const at=await first.add(plain), there=async()=>(await first.list()).some((row:any)=>row.key===at);
  assert.equal(await there(),true);
  await first.remove(at,plain);
  assert.deepEqual([await there(),store.notes.length],[false,1]);
});
test("a journal that another tab has ended stays empty although the server was just letting go of its copy",async t=>{
  const {first,second,key,value,open,held,wait,left}=await going(t), real=globalThis.fetch;
  t.mock.method(globalThis,"fetch",async(path:any,init:any={})=>{
    const answer=await real(path,init);
    if(String(path).includes("/recovery") && (init.method??"GET")!=="GET") await wait();
    return answer;
  });
  await first.change(key,value);
  await t.waitFor(()=>assert.ok(held()>0),{timeout:5000});
  await second.clear();
  open();
  // That waits until the upload before it is over, and what was to follow it.
  await first.erase(-1,{actor:value.actor,op:{...value.op,op_id:crypto.randomUUID()}});
  const [rows,notes]=await left();
  assert.equal(rows,0);
  assert.equal(notes,0);
});
test("what an upload of before has still brought to the server does not come back in a tab whose journal another one has ended",async t=>{
  const {net,first,second,value,left}=await going(t), {arrived:_,...open}=value;
  const id=await leave(net,first,[{...open,over:undefined}]);
  await second.clear();
  await first.erase(-1,{actor:value.actor,op:{...value.op,op_id:crypto.randomUUID()}});
  assert.deepEqual([await left(),kept(net).has(id)],[[0,0],false]);
  first.schedule();
  await quiet();
  assert.deepEqual(await left(),[0,0]);
});
test("a recovery copy is not written into a journal that another tab has ended meanwhile",async t=>{
  const {store,first,second,value,open,held,wait,left}=await going(t), real=crypto.subtle.encrypt;
  t.mock.method(crypto.subtle,"encrypt",async(how:any,...rest:any[])=>{
    if(new TextDecoder().decode(how.additionalData).includes('"branch"')) await wait();
    return (real as any).call(crypto.subtle,how,...rest);
  });
  const sealing=first.sealBranch({branchId:crypto.randomUUID(),createdAt:Date.now(),actor:value.actor,entries:[]},()=>[]);
  await t.waitFor(()=>assert.equal(held(),1));
  await second.clear();
  open();
  await sealing;
  assert.deepEqual([...await left(),store.tables.get("branches")!.rows.size],[0,0,0]);
});
test("a device without room for a mark still deletes a journal that has ended",async t=>{
  const {store,second,left}=await going(t);
  store.full=true;
  await second.clear();
  store.full=false;
  assert.deepEqual(await left(),[0,0]);
});

const spoil=(value:any)=>{ value.bytes=new Uint8Array(40); };
test("a row that nobody can read does not keep a tab from saying in its copy what others dismissed",async t=>{
  const {net,store,first,second,target,dismiss,linger}=await underway(t,[]);
  deaf(first);
  await dismiss();
  second.stop();
  const third=net.join("bob",{journal:await visit(net)});
  await net.settle(()=>calm(third) && net.store.row.rev===1);
  third.stop();
  assert.deepEqual([first.outbox.length,first.outbox[0].gone],[1,undefined]);
  // It is of another edit, and nothing is known of it.
  const edits=store.tables.get("edits")!, key=edits.next++, value={name:store.notes[0].name,iv:new Uint8Array(12),version:4,branchId:"",bytes:null};
  spoil(value);
  edits.rows.set("number"+key,{key,value});
  linger();
  await first.sealConflict("aside");
  const {unsealed,entries,preview}=first.branch;
  assert.deepEqual([!!unsealed,entries.map(({gone}:any)=>gone),preview],[false,[[JSON.stringify([target,A])]],undefined]);
  assert.deepEqual([store.tables.get("branches")!.rows.size,edits.rows.has("number"+key)],[1,true]);
  assert.deepEqual(store.notes.filter(({late})=>late).map(({open})=>!!open),[true]);
});
for(const what of ["the row","the note"])
test(what+" of an edit itself that nobody can read keeps all of it where it is when a copy is made",async t=>{
  const {net,store,first,second,dismiss,linger}=await underway(t,[]);
  deaf(first);
  await dismiss();
  second.stop();
  if(what==="the note") {
    const third=net.join("bob",{journal:await visit(net)});
    await net.settle(()=>calm(third) && net.store.row.rev===1);
    third.stop();
  }
  const edits=store.tables.get("edits")!, {key,op}=first.outbox[0], id="number"+key;
  const bad=what==="the row"?edits.rows.get(id)!.value:store.notes.find(({branchId})=>branchId==="gone:"+op.op_id).late;
  spoil(bad);
  linger();
  await first.sealConflict("aside");
  // The page still has the copy and can save it, but the device does not take it for the whole.
  assert.deepEqual([first.branch.unsealed,first.branch.entries.length,store.tables.get("branches")!.rows.size],[true,1,0]);
  assert.equal(what==="the row"?edits.rows.get(id)?.value===bad:store.notes.some(({late})=>late===bad),true);
});

test("what puts a dismissed value right is done by one tab only, and is not lost if that tab is closed right then",async t=>{
  const {net,second,target,dismiss,shut,deliver}=await underway(t);
  shut();
  await dismiss();
  second.stop();
  const third=net.join("bob",{journal:await visit(net)});
  await net.settle(()=>calm(third) && net.store.row.rev===2);
  // The first of them has noted it, and ends before anything of that goes out.
  const real=third.journal.exchange, fourth=net.join("bob",{journal:await visit(net)});
  await net.settle(()=>calm(fourth));
  let closed=false;
  third.journal.exchange=async(turn:any)=>{ const keys=await real(turn); if(keys.length) { closed=true; third.stop(); } return keys; };
  const other=fourth.journal.exchange;
  fourth.journal.exchange=async(turn:any)=>{ while(!closed) await new Promise(go=>setTimeout(go,1)); return other(turn); };
  deliver();
  await net.settle(()=>closed && calm(fourth) && net.store.row.rev===3);
  assert.equal((await fourth.journal.list()).filter(({value}:any)=>value.mends).length,1);
  const last=net.join("bob",{journal:await visit(net)});
  await net.settle(()=>calm(last) && net.store.row.rev===4);
  assert.deepEqual(await stands(net,target,A,B),["=1","=2"]);
});

test("an edit that was tried before does not go out if it is dismissed while the journal is read",async t=>{
  const {net,first,target,dismiss}=await underway(t,[]), real=first.journal.exchange, sizes:number[]=[];
  // It changes nothing itself: the row says already that it may be on its way.
  first.journal.exchange=(turn:any)=>real(async(rows:any,notes:any)=>{
    const changes=await turn(rows,notes);
    sizes.push(changes.length);
    if(sizes.length===1) await dismiss();
    return changes;
  });
  first.socketEnd.close(1006);
  await net.settle(()=>calm(first) && sizes.length>1);
  assert.equal(sizes[0],0);
  assert.deepEqual([net.store.row.rev,first.view.get(target).attrs[A],await stands(net,target,A)],[1,"=1",["=1"]]);
});

for(const how of ["are lost","are old"]) test("a later edit follows what the one before it was replaced with, also if the notes "+how,async t=>{
  const {net,store,first,second,target,dismiss}=await underway(t);
  await dismiss();
  second.stop();
  // Another tab replaces it, and cannot send what is left. So that waits in the journal.
  const third=unheard(net,await visit(net));
  await net.settle(()=>third.synced && !third.asking && third.outbox.length===1 && third.outbox[0].was);
  third.stop();
  const rows=async()=>(await first.journal.list()).filter(({value}:any)=>value.was);
  assert.equal((await rows()).length,1);
  // The server's copy does not name it either.
  net.store.envelopes.get("bob").branches.clear();
  if(how==="are lost") store.forget();
  else {
    // Also if it was never on its way.
    for(const note of store.notes) delete note.open;
    store.age(2);
    const journal=await visit(net);
    assert.ok([...(await journal.buried()).values()].some(({from}:any)=>from));
  }
  // The first tab has heard of none of that, and goes on from its own value.
  first.edit((m:any)=>m.set(target,{[B]:"=3"}));
  await first.writing;
  first.socketEnd.close(1006);
  await net.settle(()=>calm(first) && net.store.row.rev===3);
  // It is behind the other one, and not beside it: nothing has lost to anything.
  assert.deepEqual([await stands(net,target,A,B),await listed(net)],[["=1","=3"],[]]);
  assert.deepEqual([first.view.get(target).attrs[A],first.view.get(target).attrs[B]],["=1","=3"]);
});

test("a device that cannot note that the room has an edit does not stop the document, and hears of it with the next visit",async t=>{
  const {net,store,first,target,deliver}=await underway(t);
  store.full=true;
  deliver();
  await net.settle(()=>calm(first) && net.store.row.rev===2);
  assert.deepEqual([first.frozen,first.branch??null],[false,null]);
  const open=async(tab:any)=>(await tab.journal.list()).filter(({value}:any)=>!value.arrived), unnoted=async(tab:any)=>(await open(tab)).length;
  assert.equal(await unnoted(first),1);
  const before=(await open(first)).map(({value}:any)=>value.op.op_id);
  assert.equal(typeof before[0],"string");
  store.full=false;
  first.edit((m:any)=>m.set(target,{"c:9:0":"on"}));
  // This also waits for what the session still does with its journal, and not only for the room.
  await net.settle(()=>calm(first) && net.store.row.rev===3);
  const left=await open(first);
  // It is the very same edit that is left, and no other.
  assert.deepEqual(left.map(({value}:any)=>value.op.op_id),before);
  // The new edit is done with.
  assert.equal(left.filter(({value}:any)=>!value.over).length,0);
  // The one from before is not.
  assert.equal(left.filter(({value}:any)=>value.over).length,1);
  first.stop();
  const next=net.join("bob",{journal:await visit(net)});
  await net.settle(()=>calm(next));
  assert.deepEqual([net.store.row.rev,await unnoted(next)],[3,0]);
  assert.deepEqual(await stands(net,target,A,B,"c:9:0"),["=2","=2","on"]);
});

for(const again of [true,false]) test("what was dismissed is put right although the journal could not be read when the room had it, "+(again?"with the next try":"with the next visit"),async t=>{
  const {net,store,first,second,target,newest,dismiss,deliver}=await underway(t);
  await dismiss();
  second.stop();
  const real=first.journal.exchange;
  let failed=0;
  // It is not even asked what is to become of it.
  first.journal.exchange=async(turn:any)=>{ if(!again || !failed){ failed++; throw Error("closed"); } return real(turn); };
  deliver();
  await net.settle(()=>again?calm(first) && net.store.row.rev===3:first.status==="conflict");
  assert.equal(failed,again?1:3);
  let last=first;
  if(!again) {
    // Nobody here says that the edit is done with. So it is known what is missing.
    assert.deepEqual([net.store.row.rev,first.reason],[2,"journal"]);
    first.journal.exchange=real;
    await first.newer(newest.id);
    const rows=(await first.journal.list()).filter(({value}:any)=>!value.arrived);
    assert.deepEqual(rows.map(({value}:any)=>value.gone),[[JSON.stringify([target,A])]]);
    last=net.join("bob",{journal:await visit(net)});
    await net.settle(()=>calm(last) && net.store.row.rev===3);
  } else await first.newer(newest.id);
  assert.deepEqual([last.view.get(target).attrs[A],await stands(net,target,A,B)],["=1",["=1","=2"]]);
  last.stop();
  const next=net.join("bob",{journal:await visit(net)});
  await net.settle(()=>calm(next));
  assert.deepEqual([net.store.row.rev,await stands(net,target,A,B)],[3,["=1","=2"]]);
  await t.waitFor(()=>assert.equal(store.notes.filter(({late})=>late).length,0));
});

test("a correction that the room has does not count as waiting once the device can note that, without a new visit",async t=>{
  const {net,first,second,target,newest,dismiss,deliver}=await underway(t,[]), real=first.journal.exchange;
  await dismiss();
  second.stop();
  let full=true, failed=0;
  first.journal.exchange=(turn:any)=>real(async(rows:any,notes:any)=>{
    const changes=await turn(rows,notes);
    if(full && changes.some(({value}:any)=>value?.mends && value.arrived)) { failed++; throw Error("full"); }
    return changes;
  });
  deliver();
  await net.settle(()=>failed>1 && net.store.row.rev===3);
  const waits=async()=>(await first.journal.list()).filter(({value}:any)=>value.mends && !value.arrived).length;
  assert.deepEqual([first.frozen,await waits(),await first.journal.hasPending()],[false,1,true]);
  full=false;
  await first.newer(newest.id);
  await t.waitFor(async()=>assert.deepEqual([await waits(),await first.journal.hasPending(),first.status],[0,false,"saved"]));
  assert.deepEqual([net.store.row.rev,first.view.get(target).attrs[A],await stands(net,target,A)],[3,"=1",["=1"]]);
  assert.deepEqual(await listed(net),[]);
});

test("two cells that are put right at once never get the same writer, whatever the dice say",async t=>{
  fresh();
  const net:any=await Net.create("jadawel",[{ref:"s1",kind:"sheet",attrs:{name:"Sales"}}]);
  t.after(()=>net.close());
  net.grant("bob","editor");
  const tab=net.join("bob",{journal:await visit(net)});
  await net.settle(()=>calm(tab));
  const target=at(tab,"s1").id, [op]=tab.edit((m:any)=>m.set(target,{[A]:"=2",[B]:"=2"})), own=tab.span({...op,peer:tab.model.peer});
  await net.settle(()=>calm(tab) && net.store.row.rev===1);
  const about={base:op.base.vector,gone:[A,B].map(cell=>JSON.stringify([target,cell]))}, real=crypto.getRandomValues.bind(crypto);
  const throws=(...dice:bigint[])=>t.mock.method(crypto,"getRandomValues",(into:any)=>{ if(!dice.length || !(into instanceof BigUint64Array)) return real(into as any); into[0]=dice.shift()!; return into; });
  const mocked=throws(5n,5n,6n), {rows}=tab.corrections(own,about,tab.taken([],new Map()));
  mocked.mock.restore();
  assert.deepEqual(rows.map(({op}:any)=>op.peer),[5,6]);
  // Nor one that another tab has written into the journal, or that is only in a note there.
  const journal=rows.map((value:any,key:number)=>({key,value})), notes=new Map([["one",{from:[7,0,1],into:[8,0,1]}]]);
  const other=throws(5n,6n,7n,8n,9n,9n,10n), more=tab.corrections(own,about,tab.taken(journal,notes)).rows;
  other.mock.restore();
  assert.deepEqual(more.map(({op}:any)=>op.peer),[9,10]);
});

test("a correction that is kept in its older form goes out with the very bytes of that, and whose writes it is about behind them",async t=>{
  fresh();
  const net:any=await Net.create("jadawel",[{ref:"s1",kind:"sheet",attrs:{name:"Sales"}}]);
  t.after(()=>net.close());
  net.grant("bob","editor");
  const tab=net.join("bob",{journal:await visit(net)});
  await net.settle(()=>calm(tab));
  // The room knows a receipt of the older form only by its bytes: see `without_mends` there.
  const target=at(tab,"s1").id, [op]=tab.edit((m:any)=>m.set(target,{[A]:'="\u0645 \\"\u{1F4C8}\\" /"'})), older=new TextDecoder().decode(op.intent);
  await net.settle(()=>calm(tab) && net.store.row.rev===1);
  const mends=[tab.span({...op,peer:tab.model.peer})], sent:[string,any][]=[];
  tab.frame=(kind:string,body:any)=>{ sent.push([kind,body]); };
  tab.outbox.push({op:{...op,peer:tab.peer},mends,fresh:true});
  tab.flush();
  assert.deepEqual(sent.map(([kind])=>kind),["offer","update"]);
  assert.equal(new TextDecoder().decode(sent[0][1].intent),older.slice(0,-1)+',"mends":'+JSON.stringify(mends)+"}");
});

test("if the device cannot note what is left of an edit, the copy has all of it and says what was dismissed",async t=>{
  const {net,store,second,target,dismiss,shut}=await underway(t);
  shut();
  await dismiss();
  second.stop();
  const journal=await visit(net);
  store.full=true;
  const third=net.join("bob",{journal});
  await net.settle(()=>!!third.branch);
  assert.deepEqual([third.status,third.reason,third.branch.unsealed,net.store.row.rev],["conflict","journal",true,1]);
  const [item,...more]=third.branch.entries, said=JSON.parse(new TextDecoder().decode(item.op.intent));
  assert.deepEqual([more.length,item.fresh,item.gone],[0,false,[JSON.stringify([target,A])]]);
  assert.deepEqual((said.intents??[said]).map(({key,value}:any)=>[key,value]).sort(),[[A,"=2"],[B,"=2"]]);
  // And the device still has what it had.
  store.full=false;
  const [row]=(await journal.list()).filter(({value}:any)=>value.gone);
  assert.deepEqual([row.value.op.op_id,row.value.gone],[item.op.op_id,item.gone]);
});

/** A document that Bob may edit, and one tab of his as a page has it. The answers to those of its questions about his
    rights that `hold` has the numbers of wait until the test takes them out of `held`. While it is `mute` the room
    hears nothing of it after the HELLO. */
async function attended(t:any,locks:boolean,app="jadawel") {
  if(locks) {
    const lines=new Map<string,Promise<any>>();
    Object.defineProperty(navigator,"locks",{configurable:true,value:{request(name:string,fn:()=>any){
      const next=(lines.get(name)??Promise.resolve()).then(()=>fn());
      lines.set(name,next.catch(()=>{}));
      return next;
    }}});
    t.after(()=>{ delete (navigator as any).locks; });
  }
  const store=fresh(), net:any=await Net.create(app,[app==="nosos"?{ref:"p1",kind:"paragraph",text:"First paragraph"}:{ref:"s1",kind:"sheet",attrs:{name:"Sales"}}]);
  t.after(()=>net.close());
  net.grant("bob","editor");
  const own:any={store,net,hold:[],held:[],asked:0,opened:0,mute:false,
    /** What waits on the device, as it lies there. */
    rows:()=>store.tables.get("edits")!.all().filter(({value})=>!value.idle).length};
  own.tab=net.join("bob",{journal:await visit(net),refresh:refresh(net),
    request:async(path:string,body?:any,_signal?:any,actor?:string)=>{
      const answer=await net.http("bob",path,body,actor);
      if(path.endsWith("/room") && own.hold.includes(++own.asked)) await new Promise<void>(go=>{ own.held.push(go); });
      return answer;
    },
    open:(path:string,protocol:string)=>{
      const end=own.end=net.open("bob",path,protocol), send=end.send.bind(end);
      let greeted=false;
      own.opened++;
      end.send=(data:Uint8Array)=>{ if(!own.mute || !greeted) send(data); greeted=true; };
      return end;
    }});
  await net.settle(()=>calm(own.tab));
  assert.deepEqual([own.asked,own.opened],[1,1]);
  return Object.assign(own,{target:at(own.tab,app==="nosos"?"p1":"s1").id});
}
const unsent=(tab:any)=>tab.events.filter(({kind}:any)=>kind==="unsent").map(({count}:any)=>count);

for(const locks of [true,false]) for(const then of ["it goes later","the right is back"])
test("edits that the device does not delete when the right ends are not said to be gone, and "+then+", "+(locks?"with":"without")+" locks",async t=>{
  const own=await attended(t,locks), {store,net,tab,target}=own, {bound}=tab;
  assert.ok(bound);
  own.mute=true;
  tab.edit((m:any)=>m.set(target,{[B]:"=5"}));
  await tab.writing;
  const row=()=>store.tables.get("edits").all().map(({value}:any)=>value.iv.join()), before=row();
  assert.equal(own.rows(),1);
  store.keeps="edits";
  net.grant("bob","commenter");
  own.end.close(1006);
  await net.settle(()=>tab.synced && own.opened===2);
  assert.deepEqual(tab.events.filter(({kind}:any)=>kind==="unsent"),[{kind:"unsent",count:0,failed:true}]);
  assert.deepEqual([tab.role,tab.outbox.length,row(),net.store.row.rev],["commenter",0,before,0]);
  store.keeps=null;
  tab.stop();
  // It is not tried again by itself.
  await new Promise(next=>setTimeout(next,450));
  assert.deepEqual(row(),before);
  if(then==="it goes later") {
    // Only once the room has said anew that it is over, and only for this account.
    assert.equal(await clearEnded(net.id,bound,async()=>false),false);
    assert.equal(await clearEnded(net.id,bound,async()=>{ throw Error("unavailable"); }),false);
    assert.equal(await clearEnded(net.id,"somebody else",async()=>true),false);
    assert.deepEqual(row(),before);
    // Another tab opens the document while that answer is on its way.
    assert.equal(await clearEnded(net.id,bound,async()=>{ net.grant("bob","editor"); await visit(net); return true; }),false);
    assert.equal(own.rows(),1);
    net.grant("bob","commenter");
    assert.equal(await clearEnded(net.id,bound,async()=>true),true);
    assert.deepEqual([own.rows(),net.store.row.rev],[0,0]);
    return;
  }
  net.grant("bob","editor");
  const next=net.join("bob",{journal:await visit(net)});
  await net.settle(()=>calm(next) && net.store.row.rev===1);
  assert.deepEqual(await stands(net,target,B),["=5"]);
});

for(const why of ["","reduced"]) for(const how of ["fails","reads nothing","was visited"])
test("a tab that is closed by a refusal ("+(why||"revoked")+") tells a deletion that "+how+" from one that worked",async t=>{
  const own=await attended(t,true), {store,net,tab,target}=own;
  own.mute=true;
  tab.edit((m:any)=>m.set(target,{[B]:"=5"}));
  await tab.writing;
  const {journal}=tab, observe=journal.observe;
  if(how==="fails") store.keeps="edits";
  if(how==="reads nothing") journal.observe=async()=>{ throw new DOMException("broken","UnknownError"); };
  tab.lapsed=async()=>{ if(how==="was visited") await visit(net); return why; };
  tab.revoke();
  await net.settle(()=>tab.events.some(({kind}:any)=>kind==="ended"));
  assert.deepEqual(tab.events.filter(({kind}:any)=>kind==="ended"),[{kind:"ended",why:how==="was visited"?"elsewhere":"failed",kept:true,lost:0,notes:[]}]);
  assert.equal(own.rows(),1);
  store.keeps=null;
  journal.observe=observe;
  const next=net.join("bob",{journal:await visit(net)});
  await net.settle(()=>calm(next) && net.store.row.rev===1);
  assert.deepEqual(await stands(net,target,B),["=5"]);
});

/** Bob is offline, and has a comment and an edit that were not sent. The comment is about words that the room has. */
async function offlineWithUnsentWork(t:any) {
  const own=await attended(t,true,"nosos"), {net,tab,target}=own;
  net.offline(tab);
  own.end.close(1006);
  await net.settle(()=>tab.status==="offline");
  await tab.note({kind:"comment",text:"one",anchor:{target,start:0,end:3}});
  tab.edit((m:any)=>m.edit(target,"Not sent"));
  await tab.writing;
  assert.equal(own.rows(),2);
  return own;
}
const endings=(tab:any)=>tab.events.filter(({kind}:any)=>["ended","unsent"].includes(kind));

for(const copy of ["the device has the copy","the device could not take the copy"]) for(const why of ["reduced","","other"])
test("a comment that was set aside in a recovery copy goes once to who may still comment if the device does not delete it, "+(why||"revoked")+", and "+copy,async t=>{
  const own=await offlineWithUnsentWork(t), {store,net,tab}=own, {bound}=tab, sealed=copy==="the device has the copy";
  const there=()=>[own.rows(),store.tables.get("branches").all().length];
  store.full=!sealed;
  await tab.sealConflict("aside");
  store.full=false;
  assert.deepEqual([tab.status,tab.outbox.length,tab.branch.entries.length,there()],["conflict",sealed?0:2,2,sealed?[0,1]:[2,0]]);
  // The refusal arrives while the copy is on the screen.
  net.grant("bob",why==="reduced"?"commenter":null);
  store.keeps=sealed?"branches":"edits";
  tab.lapsed=async()=>why;
  tab.revoke();
  await net.settle(()=>endings(tab).length);
  const [{notes,...told},...more]=endings(tab);
  assert.deepEqual([told,more],[{kind:"ended",why:why==="other"?why:"failed",kept:true,lost:0},[]]);
  assert.deepEqual(notes.map(({note}:any)=>note.text),why==="reduced"?["one"]:[]);
  assert.deepEqual(there(),sealed?[0,1]:[2,0]);
  if(why!=="reduced") return;

  // As in the panel. The device deletes it with the next visit, and what was handed over goes out all the same.
  const {page}=tab.journal;
  for(const {note,actor,unsure} of notes) page.pending.set(note.id,{note,actor,unsure});
  store.keeps=null;
  net.online(tab);
  assert.equal(await clearEnded(net.id,bound,async()=>true),true);
  assert.deepEqual(there(),[0,0]);
  let posts=0;
  const visits=async()=>{
    const info=await (await net.http("bob","/v1/live/"+net.id+"/room")).json(), journal=refresh(net)(info,undefined);
    assert.equal(journal.page,page);
    const next=net.join("bob",{journal,request:(path:string,body?:any,_signal?:any,actor?:string)=>{ if(body && path.endsWith("/comments")) posts++; return net.http("bob",path,body,actor); }});
    await net.settle(()=>calm(next) && !page.pending.size);
    next.stop();
  };
  await visits();
  await visits();
  const reader=net.join("alice");
  await net.settle(()=>reader.synced);
  assert.deepEqual([posts,reader.threads.map(({text}:any)=>text),at(reader,"p1").text],[1,["one"],"First paragraph"]);
});

for(const left of ["an edit and a comment","nothing"]) for(const ends of ["live","reduced",""])
test("a device that does not say whether it has anything left is not said to have it, nor to have deleted it, "+(ends||"revoked")+" with "+left,async t=>{
  const some=left!=="nothing", own=await (some?offlineWithUnsentWork(t):attended(t,true,"nosos")), {store,net,tab}=own, {bound,journal}=tab, rows=own.rows();
  const broken=async()=>{ throw new DOMException("broken","UnknownError"); };
  Object.assign(journal,{observe:broken,hasPending:broken});
  net.grant("bob",ends?"commenter":null);
  if(ends==="live") {
    net.online(tab);
    if(!some) own.end.close(1006);
    await net.settle(()=>tab.synced && endings(tab).length);
  } else {
    tab.lapsed=async()=>ends;
    tab.revoke();
    await net.settle(()=>endings(tab).length);
  }
  const [{notes=[],...told},...more]=endings(tab);
  assert.deepEqual([told,more],[ends==="live"?{kind:"unsent",count:0,unread:true}:{kind:"ended",why:"unread",kept:null,lost:0},[]]);
  assert.deepEqual(notes.map(({note}:any)=>note.text),some && ends?["one"]:[]);
  assert.deepEqual([own.rows(),rows],[rows,some?2:0]);
  tab.stop();
  // It goes only once the room has said anew that the right is over. Then it is known whether there was anything.
  assert.equal(await clearEnded(net.id,bound,async()=>false),false);
  assert.equal(own.rows(),rows);
  assert.equal(await clearEnded(net.id,bound,async()=>true),some);
  assert.deepEqual([own.rows(),net.store.row.rev],[0,0]);
});

test("a check that failed says that nobody knows what the device has",async t=>{
  const own=await offlineWithUnsentWork(t), {net,tab}=own;
  tab.journal.hasPending=async()=>{ throw new DOMException("broken","UnknownError"); };
  tab.lapsed=async()=>"unknown";
  tab.revoke();
  await net.settle(()=>endings(tab).length);
  assert.deepEqual([endings(tab),own.rows()],[[{kind:"ended",why:"unknown",kept:null,lost:0,notes:[]}],2]);
});

for(const act of ["drain","clear"]) test("a journal that could not "+act+" goes on as before, with its copy on the server",async t=>{
  const own=await attended(t,true), {store,net,tab,target}=own, {branches}=net.store.envelopes.get("bob");
  own.mute=true;
  tab.edit((m:any)=>m.set(target,{[B]:"=5"}));
  await tab.writing;
  store.keeps="edits";
  await assert.rejects(tab.journal[act]({}));
  assert.equal(own.rows(),1);
  await t.waitFor(()=>assert.equal(branches.size,1),{timeout:5000});
  // Once it works, nothing of it comes back.
  store.keeps=null;
  assert.ok(await tab.journal[act]({}));
  await new Promise(next=>setTimeout(next,450));
  assert.equal(own.rows(),0);
});

for(const locks of [true,false]) for(const holds of [true,false])
test("an edit that is written while a late answer says that the right is gone "+(holds?"stays if the right is back":"ends with the right")+", "+(locks?"with":"without")+" locks",async t=>{
  const own=await attended(t,locks), {net,tab,target}=own;
  own.hold=[2];
  net.grant("bob","commenter");
  own.end.close(1006);
  await net.settle(()=>own.held.length===1);
  if(holds) net.grant("bob","editor");
  // The same tab, and only its device has this.
  own.mute=true;
  tab.edit((m:any)=>m.set(target,{[B]:"=5"}));
  await tab.writing;
  assert.equal(own.rows(),1);
  own.held.shift()();
  await net.settle(()=>tab.synced && own.opened===2);
  // The room was asked once more, and not for ever.
  assert.equal(own.asked,3);
  if(!holds) {
    assert.deepEqual([tab.role,own.rows(),unsent(tab),net.store.row.rev],["commenter",0,[1],0]);
    return;
  }
  assert.deepEqual([tab.role,own.rows(),unsent(tab),tab.view.get(target).attrs[B]],["editor",1,[],"=5"]);
  // It is closed before any of that got to the room.
  tab.stop();
  assert.equal(net.store.row.rev,0);
  const next=net.join("bob",{journal:await visit(net)});
  await net.settle(()=>calm(next) && net.store.row.rev===1);
  assert.deepEqual(await stands(net,target,B),["=5"]);
});

for(const locks of [true,false]) for(const fails of ["once","always"])
test("what a tab opens is not deleted by an older answer of another one although the visit could not be noted "+fails+", "+(locks?"with":"without")+" locks",async t=>{
  const own=await attended(t,locks), {store,net,tab,target}=own;
  own.mute=true;
  tab.edit((m:any)=>m.set(target,{[B]:"=5"}));
  await tab.writing;
  assert.equal(own.rows(),1);
  // The room has said it twice, and the second time is still on its way.
  own.hold=[3];
  net.grant("bob","commenter");
  own.end.close(1006);
  await net.settle(()=>own.held.length===1);
  net.grant("bob","editor");
  let tries=0;
  store.breaks=(_:string,value:any)=>value?.branchId==="open" && (++tries===1 || fails==="always");
  if(fails==="once") assert.equal((await (await visit(net)).list()).length,1);
  else await assert.rejects(visit(net),/^Error: journal$/);
  assert.equal(tries,fails==="once"?2:3);
  own.held.shift()();
  await net.settle(()=>own.opened>=2);
  assert.equal(own.rows(),1);
  tab.stop();
  store.breaks=null;
  assert.equal(net.store.row.rev,0);
  const next=net.join("bob",{journal:await visit(net)});
  await net.settle(()=>calm(next) && net.store.row.rev===1);
  assert.deepEqual(await stands(net,target,B),["=5"]);
});

/** The server's copy of the journal takes nothing, so only the device has what was not sent. `gate` holds the answer
    with the key, and `later` is how far the clock has gone on. */
function cutoff(t:any) {
  const real=globalThis.fetch, now=Date.now.bind(Date), own:any={gate:null,later:0,uploads:0};
  t.mock.method(Date,"now",()=>now()+own.later);
  t.mock.method(globalThis,"fetch",async(path:any,init:any={})=>{
    if(init.method==="PUT") { own.uploads++; throw TypeError("network"); }
    const answer=await real(path,init);
    if(String(path).endsWith("/recovery/key")) await own.gate;
    return answer;
  });
  return own;
}
const reserved=(store:any)=>store.tables.get("meta").all().filter(({value}:any)=>value.until>Date.now()).length;

for(const locks of [true,false]) for(const when of ["after","before"])
test("an answer that comes after a visit has expired deletes nothing, if that began "+when+" the question, "+(locks?"with":"without")+" locks",async t=>{
  const own=await attended(t,locks), {store,net,tab,target}=own, line=cutoff(t);
  own.mute=true;
  tab.edit((m:any)=>m.set(target,{[B]:"=5"}));
  await tab.writing;
  assert.equal(own.rows(),1);
  const open=()=>assert.rejects(visit(net),/^Error: journal$/);
  let other:any, go=()=>{};
  if(when==="before") {
    line.gate=new Promise<void>(done=>{ go=done; });
    other=open();
    await net.settle(()=>reserved(store)===1);
  }
  own.hold=[3];
  net.grant("bob","commenter");
  own.end.close(1006);
  await net.settle(()=>own.held.length===1);
  // The same right holds again. The other tab gets its key, and cannot note the visit in the journal.
  net.grant("bob","editor");
  store.breaks=(_:string,value:any)=>value?.branchId==="open" || when==="before" && !!value?.branchId?.startsWith("open:");
  other??=open();
  go();
  await other;
  // So long that nobody waits for that tab any more.
  assert.equal(reserved(store),1);
  line.later=31000;
  assert.equal(reserved(store),0);
  own.held.shift()();
  await net.settle(()=>own.opened>=2);
  assert.equal(own.rows(),1);
  tab.stop();
  store.breaks=null;
  assert.equal(net.store.row.rev,0);
  const next=net.join("bob",{journal:await visit(net)});
  await net.settle(()=>calm(next) && net.store.row.rev===1);
  assert.deepEqual(await stands(net,target,B),["=5"]);
});

for(const locks of [true,false])
test("a visit that was given up before does not keep what ends with the right, however late the answer, "+(locks?"with":"without")+" locks",async t=>{
  const own=await attended(t,locks), {store,net,tab,target}=own, line=cutoff(t);
  own.mute=true;
  tab.edit((m:any)=>m.set(target,{[B]:"=5"}));
  await tab.writing;
  store.breaks=(_:string,value:any)=>value?.branchId==="open";
  await assert.rejects(visit(net),/^Error: journal$/);
  store.breaks=null;
  line.later=31000;
  assert.deepEqual([own.rows(),reserved(store)],[1,0]);
  own.hold=[3];
  net.grant("bob","commenter");
  own.end.close(1006);
  await net.settle(()=>own.held.length===1);
  line.later=62000;
  own.held.shift()();
  await net.settle(()=>tab.synced && own.opened===2);
  assert.deepEqual([tab.role,own.rows(),unsent(tab),net.store.row.rev],["commenter",0,[1],0]);
});

test("no right to a journal is asked for before the other tabs can know of the visit",async t=>{
  const own=await attended(t,false), {store,net,tab,target}=own, key=net.store.envelopes.get("bob");
  net.store.envelopes.delete("bob");
  let tries=0;
  store.breaks=(_:string,value:any)=>!!value?.branchId?.startsWith("open:") && ++tries>0;
  await assert.rejects(visit(net),/^Error: journal$/);
  assert.deepEqual([tries,net.store.envelopes.has("bob")],[3,false]);
  net.store.envelopes.set("bob",key);
  // A tab that comes back keeps what it has until the device can note it.
  own.mute=true;
  tab.edit((m:any)=>m.set(target,{[B]:"=5"}));
  await tab.writing;
  own.mute=false;
  own.end.close(1006);
  await net.settle(()=>tries>=6);
  assert.deepEqual([tab.synced,own.opened,own.rows(),tab.view.get(target).attrs[B]],[false,1,1,"=5"]);
  store.breaks=null;
  await net.settle(()=>calm(tab) && net.store.row.rev===1);
  assert.deepEqual(await stands(net,target,B),["=5"]);
});

/** What the server keeps of Bob's devices. */
const kept=(net:any):Map<string,Uint8Array>=>net.store.envelopes.get("bob").branches;
/** Only the server has this in its copy of the journal. It is encrypted with the right key, whatever it says. */
async function leave(net:any,journal:any,value:any) {
  const {name}=journal, id=[name.slice(0,8),name.slice(8,12),"4"+name.slice(13,16),"8"+name.slice(17,20),name.slice(20,32)].join("-");
  const {iv,bytes}=await journal.encrypt(value,"queue",id);
  kept(net).set(id,new Uint8Array([1,...new TextEncoder().encode(name),...iv,...new Uint8Array(bytes)]));
  return id;
}
/** A comment as a tab writes it. The room takes none that does not say what it is about. */
const about={target:"s",cell:0,start:0,end:0};
const comment=(journal:any,text:string)=>({actor:journal.actor,note:{id:crypto.randomUUID(),kind:"comment",text,anchor:about}});
/** Longer than what is written waits before it goes to the server. */
const quiet=()=>new Promise(next=>setTimeout(next,700));
const texts=async(journal:any)=>(await journal.list()).map(({value}:any)=>value.note.text).sort();
async function until(there:()=>any) {
  for(const end=Date.now()+8000;!await there();) { assert.ok(Date.now()<end,"not in time"); await new Promise(next=>setTimeout(next,20)); }
}
async function alone(t:any) {
  fresh();
  const net:any=await Net.create("jadawel",[{ref:"s1",kind:"sheet",attrs:{name:"Sales"}}]);
  t.after(()=>net.close());
  net.grant("bob","editor");
  return net;
}
/** What no tab ever writes there. */
const spoiled:Record<string,(actor:string)=>any>={
  "a row without a number":()=>({op:{}}),
  "a row without a number that names its writer":actor=>({actor,op:{}}),
  "a row without its writer":()=>({note:{id:crypto.randomUUID(),kind:"comment",text:"whose?",anchor:about}}),
  "a comment without a number":actor=>({actor,note:{kind:"comment",text:"which?",anchor:about}}),
  "a comment of which only the number is left":actor=>({actor,note:{id:crypto.randomUUID()}}),
  "a comment without a word":actor=>({actor,note:{id:crypto.randomUUID(),kind:"comment",text:" ",anchor:about}}),
  "a comment about nothing":actor=>({actor,note:{id:crypto.randomUUID(),kind:"comment",text:"where?"}}),
  "a comment that does not name what it is about":actor=>({actor,note:{id:crypto.randomUUID(),kind:"comment",text:"where?",anchor:{start:0,end:0}}}),
  "a comment in a cell that there cannot be":actor=>({actor,note:{id:crypto.randomUUID(),kind:"comment",text:"where?",anchor:{...about,cell:"0"}}}),
  "a note of a kind that nobody knows":actor=>({actor,note:{id:crypto.randomUUID(),kind:"praise",text:"good"}}),
  "a reply to nothing":actor=>({actor,note:{id:crypto.randomUUID(),kind:"reply",text:"yes"}}),
  "a decision that decides nothing":actor=>({actor,note:{id:crypto.randomUUID(),kind:"resolve",thread:crypto.randomUUID()}}),
  "an edit without what it does":actor=>({actor,op:{op_id:crypto.randomUUID(),peer:7,counter:0}}),
  "an edit that says in a word that the room does not have it":actor=>edit({actor},{arrived:"false",over:[]}),
  "a number that says in a word that the room has it":actor=>({...number(edit({actor})),arrived:"true"}),
  "an edit that the room has and that is over something without a name":actor=>edit({actor},{arrived:true,over:[{}]}),
  "an edit that the room has and that is over nothing of the kind":actor=>edit({actor},{arrived:true,over:{length:0}}),
  "an edit of which something without a name was dismissed":actor=>edit({actor},{gone:[null]}),
  "an edit of which something that is no cell was dismissed":actor=>edit({actor},{gone:["A1"]}),
  "an edit of which half is known that it is on top of":actor=>edit({actor},{sure:{}}),
  "a correction that is about nothing":actor=>edit({actor},{mends:[[]]}),
  "a correction without anything that it is about":actor=>edit({actor},{mends:[]}),
  "nothing in place of a row":()=>null,
};
/** The list of copies has one without a name, for as long as this is on. */
function unnamed(t:any) {
  const real=globalThis.fetch, own={on:true};
  t.mock.method(globalThis,"fetch",async(path:any,init:any={})=>{
    const answer=await real(path,init);
    if(!own.on || (init.method??"GET")!=="GET" || !String(path).endsWith("/recovery")) return answer;
    return Response.json({branches:["",...(await answer.json()).branches]});
  });
  return own;
}

for(const what of [...Object.keys(spoiled),"a copy without a name in the list"])
test("nothing of the server's copy is passed over or written over while there is "+what,async t=>{
  const net=await alone(t), first=await visit(net), good=comment(first,"only on the server"), bad=spoiled[what];
  const id=await leave(net,first,bad?[good,bad(first.actor)]:[good]), copy=kept(net).get(id), list=bad?null:unnamed(t);
  first.close();
  const journal=await visit(net);
  await quiet();
  assert.deepEqual(await texts(journal),[]);
  // What is written here meanwhile stays here.
  await journal.add(comment(journal,"only here"));
  await quiet();
  assert.deepEqual([await texts(journal),kept(net).get(id)===copy],[["only here"],true]);
  // It can be read again. Then nothing is missing.
  if(list) list.on=false; else await leave(net,journal,[good]);
  journal.schedule();
  await until(async()=>(await journal.list()).length===2);
  assert.deepEqual(await texts(journal),["only here","only on the server"]);
  journal.close();
});

/** What is asked with GET fails, for as long as this is on: the list of copies, or a copy itself. */
function away(t:any,what:string) {
  const real=globalThis.fetch, own={on:false,asked:0};
  t.mock.method(globalThis,"fetch",async(path:any,init:any={})=>{
    if(!own.on || (init.method??"GET")!=="GET" || String(path).endsWith("/recovery")!==(what==="the list") || !String(path).includes("/recovery")) return real(path,init);
    own.asked++;
    return Response.json({},{status:503});
  });
  return own;
}
for(const what of ["the list","the copy"])
test("a reconnect writes nothing over the server's copy once "+what+" could not be read, although it could be before",async t=>{
  const net=await alone(t), line=away(t,what), journal=await visit(net);
  await journal.reconcile();
  // Another tab has left something there since, and the device has lost it.
  const id=await leave(net,journal,[comment(journal,"only on the server")]), copy=kept(net).get(id);
  line.on=true;
  await assert.rejects(journal.reconcile(),/^Error: 503$/);
  const info=await (await net.http("bob","/v1/live/"+net.id+"/room")).json(), again=()=>refresh(net)(info,journal);
  const {asked}=line;
  assert.equal(await again(),journal);
  await until(()=>line.asked>asked);
  await quiet();
  assert.deepEqual([kept(net).get(id)===copy,await texts(journal)],[true,[]]);
  // Once it can be read, what was there is on the device before anything goes over it.
  line.on=false;
  await again();
  await until(async()=>(await journal.list()).length===1);
  await quiet();
  assert.deepEqual([kept(net).has(id),await texts(journal)],[true,["only on the server"]]);
  await journal.reconcile();
  assert.equal(await journal.hasPending(),true);
  journal.close();
});

for(const what of [...Object.keys(spoiled),"a copy without a name in the list"])
test("sharing cannot end while the server's copy has "+what+", and can once it is in order",async t=>{
  const net=await alone(t), journal=await visit(net), list=unnamed(t), bad=spoiled[what];
  list.on=false;
  await journal.reconcile();
  const id=await leave(net,journal,bad?[bad(journal.actor)]:[]), copy=kept(net).get(id);
  list.on=!bad;
  for(let turn=0;turn<2;turn++) {
    await assert.rejects(journal.reconcile(),/^Error: unread$/);
    journal.schedule();
    await quiet();
    assert.equal(kept(net).get(id)===copy,true);
  }
  // There is nothing in it any more, and nothing waits here either.
  list.on=false;
  if(bad) await leave(net,journal,[]);
  await journal.reconcile();
  assert.equal(await journal.hasPending(),false);
  await until(()=>!kept(net).size);
  journal.close();
});

/** Puts this on the server as it is, whoever wrote it. */
const put=(net:any,id:string,{version=1,tag="ab".repeat(32),sealed=22}={})=>{
  const copy=new Uint8Array([version,...new TextEncoder().encode(tag),...crypto.getRandomValues(new Uint8Array(12+sealed))]);
  kept(net).set(id,copy);
  return copy;
};
const envelopes:Record<string,any>={
  "a name that is no digest":{tag:"zz".repeat(32)},
  "a name in another spelling":{tag:"AB".repeat(32)},
  "no whole content":{sealed:21},
  "nothing behind the nonce":{sealed:0},
  "another version":{version:2},
};
for(const [what,how] of Object.entries(envelopes))
test("a copy on the server with "+what+" is not taken for one of another device, and a whole one of another device is",async t=>{
  const net=await alone(t), first=await visit(net), other=crypto.randomUUID();
  const id=await leave(net,first,[comment(first,"only on the server")]), copy=kept(net).get(id), odd=put(net,other,how);
  first.close();
  const journal=await visit(net);
  await journal.add(comment(journal,"only here"));
  await quiet();
  assert.deepEqual([await texts(journal),kept(net).get(id)===copy,kept(net).get(other)===odd],[["only here"],true,true]);
  // That of another device is passed over, and stays as it is.
  const foreign=put(net,other);
  journal.schedule();
  await until(async()=>(await journal.list()).length===2);
  await until(()=>kept(net).get(id)!==copy);
  assert.deepEqual([await texts(journal),kept(net).get(other)===foreign],[["only here","only on the server"],true]);
  assert.equal((await journal.listBranches()).length,0);
  journal.close();
});

const edit=(journal:any,more:any={})=>({actor:journal.actor,op:{op_id:crypto.randomUUID(),peer:7,counter:0,
  base:{vector:new Uint8Array([1])},intent:new TextEncoder().encode("{}"),update:new Uint8Array([1,2,3])},...more});
/** Of an edit that the room has only the number can be left. */
const number=({actor,op:{op_id,peer,counter}}:any)=>({actor,op:{op_id,peer,counter},arrived:true});
for(const turned of [false,true])
test("an edit that the server's copy has whole and as a number comes back whole, "+(turned?"the number first":"the number last"),async t=>{
  const net=await alone(t), first=await visit(net), whole=edit(first), list=[whole,number(whole)];
  await leave(net,first,turned?list.reverse():list);
  first.close();
  const journal=await visit(net), rows=await journal.list();
  assert.deepEqual([rows.length,[...rows[0].value.op.update]],[1,[1,2,3]]);
  journal.close();
});

/** What is in this copy of the journal on the server, as the device that wrote it reads it. */
const inside=(net:any,journal:any,id:string)=>{
  const copy=kept(net).get(id)!;
  return journal.decrypt({version:4,branchId:id,iv:copy.slice(65,77),bytes:copy.slice(77)},"queue");
};
for(const where of ["the device","the server"]) for(const gone of [undefined,[JSON.stringify(["s",A])]])
test("an edit of which "+where+" has only the number stays whole in both places"+(gone?", and so does what was dismissed of it":""),async t=>{
  const net=await alone(t), first=await visit(net), whole=edit(first), only={...number(whole),...gone && {gone}};
  const [here,there]=where==="the device"?[only,whole]:[whole,only];
  await first.add(here);
  await until(()=>kept(net).size===1);
  await quiet();
  const id=await leave(net,first,[there]), copy=kept(net).get(id);
  first.close();
  const journal=await visit(net), rows=(await journal.list()).map(({value}:any)=>value);
  // That the room has it is known only from a number. So it is sent once more, and nothing is lost if that was wrong.
  const expected={...whole,...gone && {gone}};
  assert.deepEqual(rows,[expected]);
  journal.schedule();
  await until(()=>kept(net).get(id)!==copy);
  await quiet();
  assert.deepEqual(await inside(net,journal,id),[expected]);
  assert.deepEqual((await journal.list()).map(({value}:any)=>value),[expected]);
  journal.close();
});

/** Something that this edit is over and that is still open. */
const claimed=(value:string)=>({id:crypto.randomUUID(),again:crypto.randomUUID(),target:"s",cell:A,value});
for(const what of ["the device has only its number","the server has only its number","both have the edit"])
test("what an edit is over stays open if only one of the two places still knows of it, and "+what,async t=>{
  const net=await alone(t), first=await visit(net), whole=edit(first), one=claimed("=1"), two=claimed("=2"), bare={...number(whole),over:[one,two]};
  const [here,there]=what.startsWith("the device")?[bare,whole]:what.startsWith("the server")?[{...whole},bare]:[whole,{...whole,over:[one,two]}];
  await first.add(here);
  await until(()=>kept(net).size===1);
  await quiet();
  const id=await leave(net,first,[there]), copy=kept(net).get(id);
  first.close();
  const journal=await visit(net), expected={...whole,over:[one,two]};
  assert.deepEqual((await journal.list()).map(({value}:any)=>value),[expected]);
  journal.schedule();
  await until(()=>kept(net).get(id)!==copy);
  await quiet();
  assert.deepEqual(await inside(net,journal,id),[expected]);
  // What is settled on the device does not come back from an older copy.
  const [{key}]=await journal.list();
  await journal.change(key,{...whole,over:[]});
  await quiet();
  await leave(net,journal,[there.over?there:bare]);
  await journal.reconcile();
  assert.deepEqual((await journal.list()).map(({value}:any)=>value),[{...whole,over:[]}]);
  journal.close();
});

for(const lost of ["intent","base","update"])
test("an edit that has lost its "+lost+" on the device gets it back from the server, and does not take it away there",async t=>{
  const net=await alone(t), first=await visit(net), whole=edit(first), {[lost]:_,...rest}=whole.op;
  await first.add({...whole,op:rest,gone:[JSON.stringify(["s",A])]});
  await quiet();
  const id=await leave(net,first,[whole]), copy=kept(net).get(id);
  first.close();
  const journal=await visit(net), expected={...whole,gone:[JSON.stringify(["s",A])]};
  assert.deepEqual((await journal.list()).map(({value}:any)=>value),[expected]);
  journal.schedule();
  await until(()=>kept(net).get(id)!==copy);
  await quiet();
  assert.deepEqual(await inside(net,journal,id),[expected]);
  journal.close();
});
for(const how of ["says something else","does not say what is open"])
test("an edit on the device that is not whole and "+how+" leaves the one on the server as it is",async t=>{
  const net=await alone(t), first=await visit(net), whole=edit(first), {intent:_,...rest}=whole.op;
  const broken=how==="says something else"?{...whole,op:{...rest,update:new Uint8Array([9])}}:{...whole,op:rest,over:[{}]};
  await first.add(broken);
  await quiet();
  const id=await leave(net,first,[whole]), copy=kept(net).get(id);
  first.close();
  const journal=await visit(net);
  journal.schedule();
  await quiet();
  assert.deepEqual([(await journal.list()).map(({value}:any)=>value),kept(net).get(id)===copy],[[broken],true]);
  journal.close();
});

test("of a comment that was discarded with its copy only the same words stay away, and the device keeps none of them",async t=>{
  const net=await alone(t), journal=await visit(net), gone=comment(journal,"thrown away"), other={...gone,note:{...gone.note,text:"something else"}};
  const branchId=crypto.randomUUID();
  await journal.sealBranch({branchId,createdAt:Date.now(),actor:journal.actor,entries:[gone]},()=>[]);
  await journal.deleteBranch(branchId);
  const notes=await journal.buried();
  assert.equal(notes.get(gone.note.id).words.length,1);
  assert.ok(!JSON.stringify([...notes]).includes("thrown away"));
  await leave(net,journal,[gone]);
  await journal.reconcile();
  assert.deepEqual(await journal.list(),[]);
  await quiet();
  // It may not go out either before its writer has seen it.
  await leave(net,journal,[other]);
  await journal.reconcile();
  assert.deepEqual((await journal.list()).map(({value}:any)=>value),[{...other,unsure:true}]);
  journal.close();
});

test("what the server's copy could not be read with stays on the device and keeps nothing else from going there",async t=>{
  const net=await alone(t), journal=await visit(net), old={actor:journal.actor,note:{id:crypto.randomUUID(),kind:"comment",text:"from before"}};
  await journal.add(old);
  await journal.add(comment(journal,"new"));
  await until(()=>kept(net).size===1);
  await quiet();
  const [id]=kept(net).keys();
  assert.deepEqual((await inside(net,journal,id)).map(({note}:any)=>note.text),["new"]);
  await journal.reconcile();
  assert.deepEqual([await texts(journal),await journal.hasPending()],[["from before","new"],true]);
  journal.close();
});

test("a server's copy that says two things under one number, or another one than this device, goes over nothing",async t=>{
  const net=await alone(t), first=await visit(net), mine=comment(first,"mine"), theirs={...mine,note:{...mine.note,text:"theirs"}};
  await first.add(mine);
  await until(()=>kept(net).size===1);
  await quiet();
  for(const there of [[mine,theirs],[theirs,mine],[theirs]]) {
    const id=await leave(net,first,there), copy=kept(net).get(id), journal=await visit(net);
    journal.schedule();
    await quiet();
    assert.deepEqual([await texts(journal),kept(net).get(id)===copy],[["mine"],true]);
    journal.close();
  }
  first.close();
});

test("a recovery copy takes the place only of what it has itself",async t=>{
  const net=await alone(t), first=await visit(net), mine=comment(first,"mine"), pending=edit(first);
  const branch=async(entries:any[])=>{
    const branchId=crypto.randomUUID(), {iv,bytes}=await first.encrypt({branchId,actor:first.actor,createdAt:Date.now(),entries},"branch",branchId);
    kept(net).set(branchId,new Uint8Array([1,...new TextEncoder().encode(first.name),...iv,...new Uint8Array(bytes)]));
    return branchId;
  };
  await first.add(mine);
  await first.add(pending);
  await until(()=>kept(net).size===1);
  await quiet();
  const left=async(copies:number)=>{
    const journal=await visit(net), rows=await journal.list();
    assert.equal((await journal.listBranches()).length,copies);
    journal.close();
    return rows.map(({value}:any)=>value.note?.text??[...value.op.update].join()).sort();
  };
  // It cannot be read, so it is not taken, and nothing of this device goes for it.
  const broken=await branch([{actor:first.actor,note:{id:mine.note.id}}]);
  assert.deepEqual(await left(0),["1,2,3","mine"]);
  kept(net).delete(broken);
  // It can, but the work in these rows is not in there: it is another one, or nothing but a number.
  await branch([{...mine,note:{...mine.note,text:"theirs"}},number(pending)]);
  assert.deepEqual(await left(1),["1,2,3","mine"]);
  // This one has it.
  await branch([mine,pending]);
  assert.deepEqual(await left(2),[]);
  first.close();
});

/** Two tabs of Bob on one device have both read the server's copy. Then that has something which the device lost, and the
    first tab cannot read it. */
async function apart(t:any,what:string) {
  const net=await alone(t), line=away(t,what), first=await visit(net), second=await visit(net);
  await first.reconcile();
  await second.reconcile();
  const lost=comment(first,"only on the server"), id=await leave(net,first,[lost]), copy=kept(net).get(id);
  line.on=true;
  await assert.rejects(first.reconcile(),/^Error: 503$/);
  const info=await (await net.http("bob","/v1/live/"+net.id+"/room")).json();
  return {net,line,first,second,lost,id,copy,same:()=>kept(net).get(id)===copy,again:()=>refresh(net)(info,second)};
}
for(const what of ["the list","the copy"]) for(const wrote of [false,true])
test("no other tab writes over the server's copy either once one could not read "+what+", "+(wrote?"also if it has something new":"also after a reconnect"),async t=>{
  const {net,line,first,second,id,same,again}=await apart(t,what), {asked}=line;
  assert.equal(await again(),second);
  if(wrote) await second.add(comment(second,"from the second tab"));
  await until(()=>line.asked>asked);
  await quiet();
  const mine=wrote?["from the second tab"]:[];
  assert.deepEqual([same(),await texts(second)],[true,mine]);
  // Nor while it asks for something to be taken out, or the first tab tries once more.
  await assert.rejects(first.reconcile(),/^Error: 503$/);
  await assert.rejects(second.erase(-1,comment(second,"gone")),/^Error: 503$/);
  assert.equal(same(),true);
  // It can be read again, and the tab that was not asked about it reads it first.
  line.on=false;
  await again();
  await until(async()=>(await second.list()).length===1+mine.length);
  await until(()=>!same());
  assert.deepEqual([await texts(second),kept(net).has(id)],[[...mine,"only on the server"].sort(),true]);
  // Nobody has anything to read by now, and each has all of it.
  await first.reconcile();
  const last=kept(net).get(id);
  second.schedule();
  await until(()=>kept(net).get(id)!==last);
  assert.deepEqual(await texts(first),[...mine,"only on the server"].sort());
  first.close(); second.close();
});

test("a tab reads the server's copy once more only after another one could not, or asks anew",async t=>{
  const net=await alone(t), line=away(t,"the list"), real=globalThis.fetch, first=await visit(net), second=await visit(net);
  let lists=0;
  t.mock.method(globalThis,"fetch",async(path:any,init:any={})=>{
    if((init.method??"GET")==="GET" && String(path).endsWith("/recovery")) lists++;
    return real(path,init);
  });
  for(const tab of [first,second,first,second]) { await tab.add(comment(tab,"more")); await quiet(); }
  assert.equal(lists,0);
  line.on=true;
  await assert.rejects(first.reconcile(),/^Error: 503$/);
  line.on=false;
  lists=0;
  for(const tab of [second,first,second,first]) { tab.schedule(); await quiet(); }
  assert.equal(lists,2);
  assert.equal((await second.list()).length,4);
  first.close(); second.close();
});

test("a tab that could read the server's copy does not write over it once another one could not when it opened the document",async t=>{
  const net=await alone(t), line=away(t,"the copy"), first=await visit(net);
  const id=await leave(net,first,[comment(first,"only on the server")]);
  line.on=true;
  const second=await visit(net);
  assert.ok(line.asked>0);
  line.on=false;
  await first.add(comment(first,"new here"));
  const both=["new here","only on the server"];
  await until(async()=>(await first.list()).length===2);
  await quiet();
  assert.deepEqual([await texts(first),await texts(second)],[both,both]);
  assert.deepEqual((await inside(net,first,id)).map(({note}:any)=>note.text).sort(),both);
  first.close(); second.close();
});

/** Bob has written two comments, a reply to the first one and a decision about it, and the room has all of that. `posted`
    is what his tab has sent. Nothing waits in his journal, and the server has no copy of it. `later` is a tab that he
    has opened since, which has sent nothing itself. */
async function spoken(t:any) {
  const own=await attended(t,true,"nosos"), {net,tab,target}=own, posted:any[]=[], ask=tab.request;
  tab.request=(path:string,body?:any,...rest:any[])=>{ if(body && path.endsWith("/comments")) posted.push(structuredClone(body)); return ask(path,body,...rest); };
  const say=async(note:any,there:()=>any)=>{ await tab.note(note); await net.settle(()=>calm(tab) && there()); };
  await say({kind:"comment",text:"one",suggestion:"Last",anchor:{target,start:0,end:5}},()=>tab.threads.length===1);
  await say({kind:"comment",text:"two",anchor:{target,start:6,end:15}},()=>tab.threads.length===2);
  const thread=posted[0].id;
  await say({kind:"reply",thread,text:"yes"},()=>tab.threads[0].replies.length===1);
  await say({kind:"resolve",thread,resolved:true},()=>tab.threads[0].resolved);
  await until(async()=>!await tab.journal.hasPending());
  await until(()=>!kept(net).size);
  await quiet();
  assert.deepEqual([posted.map(({kind})=>kind),kept(net).size],[["comment","comment","reply","resolve"],0]);
  const later=net.join("bob",{journal:await visit(net)});
  await net.settle(()=>calm(later) && later.threads.length===2);
  return {...own,posted,later,row:(note:any)=>({actor:tab.actor,note})};
}
test("only what the room has word for word is no work of anybody when sharing ends",async t=>{
  const {net,later,target,posted:[one,two,reply,settled],row}=await spoken(t), {journal}=later;
  const cases:[string,any,boolean][]=[
    ["the comment itself",one,true],
    ["another comment under its number",{...one,text:"something else"},false],
    ["another suggestion",{...one,suggestion:"Other"},false],
    ["no suggestion",{...two,id:one.id,text:one.text,anchor:one.anchor},false],
    ["other words that it is about",{...one,anchor:two.anchor},false],
    ["the comment as it was seen in a version",{...one,anchor:{target,start:0,end:5,rev:0}},true],
    ["other words that were seen in a version",{...one,anchor:{target,start:6,end:15,rev:0}},false],
    ["a comment that the room does not have",{...one,id:crypto.randomUUID()},false],
    ["the reply itself",reply,true],
    ["another reply under its number",{...reply,text:"no"},false],
    ["the same reply to somebody else",{...reply,thread:two.id},false],
    ["a comment under the number of a reply",{...one,id:reply.id,text:reply.text},false],
    ["the decision itself",settled,true],
    ["the opposite decision",{...settled,resolved:false},false],
    ["a decision that also takes the suggestion",{...settled,accepted:true},false],
    ["the same decision about another comment",{...settled,thread:two.id},false],
  ];
  assert.equal(one.anchor.target,target);
  for(const [what,note,done] of cases) await t.test(what,async()=>{
    await leave(net,journal,[row(note)]);
    // As in the panel, before it asks the room to end it.
    await journal.reconcile((value:any)=>later.done(value));
    const rows=await journal.list();
    assert.deepEqual([rows.map(({value}:any)=>value.note),await journal.hasPending()],[done?[]:[note],!done]);
    for(const {key} of rows) await journal.remove(key);
    await until(()=>!kept(net).size);
  });
});

test("a tab that has to read the server's copy once more asks its own document what the room has",async t=>{
  const {net,tab,later,posted:[one,two,reply],row}=await spoken(t), other={...two,text:"something else"};
  // The one that has sent them itself, and one that only sees them.
  for(const {journal} of [tab,later]) {
    await leave(net,journal,[one,other,reply].map(row));
    await journal.renew();
    journal.schedule();
    await until(async()=>(await journal.list()).length>0);
    await quiet();
    const rows=await journal.list();
    assert.deepEqual(rows.map(({value}:any)=>value.note),[other]);
    await journal.remove(rows[0].key);
    await until(()=>!kept(net).size);
  }
});

test("other words under the number of a comment that the room has wait for their writer, and are not taken for sent",async t=>{
  const {net,tab,later,posted:[,two],row}=await spoken(t), other={...two,text:"something else"};
  await leave(net,tab.journal,[row(other)]);
  tab.stop();
  later.stop();
  const open=async()=>{
    const next=net.join("bob",{journal:await visit(net)});
    await net.settle(()=>next.synced && next.withheld.length===1);
    assert.deepEqual([next.withheld[0].note,next.outbox.length,next.threads.map(({text}:any)=>text)],[other,0,["one","two"]]);
    await until(async()=>(await next.journal.list())[0]?.value.unsure);
    return next;
  };
  (await open()).stop();
  const next=await open();
  // If somebody sends it all the same, it is still not gone.
  await next.release();
  await net.settle(()=>next.withheld.length===1 && !next.outbox.length);
  assert.deepEqual((await next.journal.list()).map(({value}:any)=>value.note),[other]);
  await next.forget([...next.withheld]);
  assert.deepEqual([(await next.journal.list()).length,next.threads.map(({text}:any)=>text)],[0,["one","two"]]);
});

test("the room says whether what comes under a number is what it has written under it",async t=>{
  const {net,target,posted:[one,two,reply,settled]}=await spoken(t), {rev}=net.store.row;
  const cases:[any,boolean][]=[[one,true],[{...one,text:"other"},false],[{...one,suggestion:"Other"},false],[{...one,anchor:two.anchor},false],
    [{...one,anchor:{target,start:6,end:15,rev:0}},false],[reply,true],[{...reply,text:"no"},false],[{...reply,thread:two.id},false],
    [settled,true],[{...settled,resolved:false},false],[{...settled,accepted:true},false],[{...settled,thread:two.id},false],
    [{...one,id:reply.id},false],[{...settled,id:one.id,resolved:false},false]];
  const path="/v1/live/"+net.id+"/comments", said=[];
  for(const [note] of cases) {
    const answer=await net.http("bob",path,note);
    assert.equal(answer.status,200);
    // Null is also no: it cannot be told.
    said.push((await answer.json()).same===true);
  }
  assert.deepEqual(said,cases.map(([,same])=>same));
  assert.equal((await (await net.http("bob",path,{...settled,id:crypto.randomUUID(),resolved:false})).json()).same,true);
  assert.equal(net.store.row.rev,rev+1);
});

for(const server of ["that says whether it has the same","that only says yes"])
test("a decision under the number of another one is not taken for sent by a server "+server,async t=>{
  const {net,tab,later,posted:[,,,settled],row}=await spoken(t), other={...settled,resolved:false};
  tab.stop();
  later.stop();
  const open=async(note:any,waits:number)=>{
    const journal=await visit(net);
    await leave(net,journal,[row(note)]);
    journal.close();
    const next=net.join("bob",{journal:await visit(net),request:async(path:string,body?:any,_signal?:any,actor?:string)=>{
      const answer=await net.http("bob",path,body,actor);
      if(!body || server!=="that only says yes" || !path.endsWith("/comments")) return answer;
      const {same,...rest}=await answer.json();
      return Response.json(rest);
    }});
    await net.settle(()=>next.synced && !next.outbox.length && next.withheld.length===waits);
    return next;
  };
  const next=await open(other,1);
  assert.deepEqual([next.withheld[0].note,next.threads[0].resolved],[other,true]);
  await until(async()=>(await next.journal.list())[0]?.value.unsure);
  // Nor if somebody sends it once more.
  await next.release();
  await net.settle(()=>next.withheld.length===1 && !next.outbox.length);
  assert.deepEqual((await next.journal.list()).map(({value}:any)=>value.note),[other]);
  await next.forget([...next.withheld]);
  await until(()=>!kept(net).size);
  next.stop();
  // The one that the room has is done.
  const last=await open(settled,0);
  await until(async()=>!(await last.journal.list()).length);
});
