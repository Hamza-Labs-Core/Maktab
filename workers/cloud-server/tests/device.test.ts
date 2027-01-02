// What was dismissed, over the journal of a device as it is in a browser: see `device.ts`.
import test from "node:test";
import assert from "node:assert/strict";
import { Net } from "./harness.ts";
import { fresh, visit } from "./device.ts";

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
/** The room has `=1` of Bob in one cell. Then his first tab writes `=2` there and in `others`, and sends it. The
    network holds that: `deliver` brings it to the room, also if that tab is gone by then. A second tab of his
    knows by now that the room has refused the value of the first cell. */
async function underway(t:any,others=[B]) {
  const store=fresh(), net:any=await Net.create("jadawel",[{ref:"s1",kind:"sheet",attrs:{name:"Sales","c:0:0":"10"}}]);
  t.after(()=>net.close());
  net.grant("bob","editor");
  const first=net.join("bob",{journal:await visit(net)});
  await net.settle(()=>calm(first));
  const target=at(first,"s1").id, id=crypto.randomUUID(), again=crypto.randomUUID();
  const claim=(value:string,over:string[])=>({id,undo:crypto.randomUUID(),target,cell:A,value,over,again:crypto.randomUUID(),grant:crypto.randomUUID()});
  const older={...claim("=1",[id]),again}, newest=claim("=2",[id,again]);
  const write=(value:string,cells:string[],over:any)=>{ for(const op of first.edit((m:any)=>m.set(target,Object.fromEntries(cells.map(cell=>[cell,value]))))) op.over=[over]; };
  write("=1",[A],older);
  await net.settle(()=>calm(first) && net.store.row.rev===1);
  const second=net.join("bob",{journal:await visit(net)});
  await net.settle(()=>calm(second) && second.claims.size===1);
  const end=first.socketEnd, send=end.send.bind(end), held:Uint8Array[]=[];
  end.send=(data:Uint8Array)=>{ held.push(data); };
  write("=2",[A,...others],newest);
  await net.settle(()=>held.length===2 && !first.unsaved);
  assert.equal((await second.newer(id)).again,newest.again);
  await second.refuse(id,"size");
  return {net,store,first,second,target,newest,
    dismiss:()=>second.dismiss(newest.again),
    /** That tab ends, and what it has sent is still on its way. */
    shut(){ end.close=()=>{}; first.stop(); },
    /** From here on the network holds nothing of it any more. */
    deliver(){ end.send=send; for(const data of held.splice(0)) send(data); }};
}
/** A tab that gets everything of the room, and of which the room hears nothing after its HELLO. */
const unheard=(net:any,journal:any)=>net.join("bob",{journal,open:(path:string,protocol:string)=>{
  const end=net.open("bob",path,protocol), send=end.send.bind(end);
  let greeted=false;
  end.send=(data:Uint8Array)=>{ if(!greeted) send(data); greeted=true; };
  return end;
}});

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
  const unnoted=async(tab:any)=>(await tab.journal.list()).filter(({value}:any)=>!value.arrived).length;
  assert.equal(await unnoted(first),1);
  store.full=false;
  first.edit((m:any)=>m.set(target,{"c:9:0":"on"}));
  await net.settle(()=>calm(first) && net.store.row.rev===3);
  assert.equal(await unnoted(first),1);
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
