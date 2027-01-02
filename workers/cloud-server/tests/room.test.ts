import test from "node:test";
import assert from "node:assert/strict";
import { Net, MemoryJournal, loro, origin } from "./harness.ts";
import { Room } from "../src/room.ts";
import { LIMITS, Model } from "../../../crates/maktab-web/js/live-document.mjs";
import { Outbound, PROTOCOL, decodeFrame, opId, sha256 } from "../../../crates/maktab-web/js/live-wire.mjs";

const docs:Record<string,any[]>={
  nosos:[{ref:"p0",kind:"paragraph",text:"العنوان",attrs:{align:"center"}},{ref:"p1",kind:"paragraph",text:"First paragraph"},
    {ref:"p2",kind:"paragraph",text:"Second paragraph"},{ref:"t",kind:"table"},{ref:"t1",parent:"t",kind:"cell",attrs:{row:"0",col:"0"},text:"cell"}],
  jadawel:[{ref:"s1",kind:"sheet",attrs:{name:"Sales","c:0:0":"10","c:1:0":"20"}},{ref:"s2",kind:"sheet",attrs:{name:"Costs"}}],
  shara2e7:[{ref:"a",kind:"slide"},{ref:"a1",parent:"a",kind:"shape",attrs:{at:"10,10",size:"200,40"},text:"Title"},
    {ref:"b",kind:"slide"},{ref:"b1",parent:"b",kind:"shape",attrs:{at:"5,5",size:"90,90"},text:"Body"}],
  rosoom:[{ref:"g",kind:"page"},{ref:"n1",parent:"g",kind:"node",attrs:{shape:"rect",at:"0,0",size:"80,40"},text:"Start"},
    {ref:"n2",parent:"g",kind:"node",attrs:{shape:"rect",at:"200,0",size:"80,40"},text:"End"},
    {ref:"c1",parent:"g",kind:"connector",attrs:{from:"n1",to:"n2"},text:"next"},{ref:"h",kind:"page"}],
  wathaeq:[{ref:"1",kind:"page",attrs:{name:"1",size:"595,842"}},{ref:"2",kind:"page",attrs:{name:"2",size:"595,842"}},
    {ref:"n",parent:"1",kind:"note",attrs:{at:"30,40"},text:"Check this"}],
};
const revision="ab".repeat(32);
const open=(app:string)=>Net.create(app,docs[app],app==="wathaeq"?revision:undefined);
const at=(s:any,ref:string)=>s.view.list().find((n:any)=>n.attrs.ref===ref);
const clean=(net:Net)=>net.http("alice","/v1/live/"+net.id+"/projection").then(r=>r.json());
/** Everybody has what the room has, and a new object reads the same from the store. */
async function converged(net:Net,...people:any[]) {
  await net.settle(()=>people.every(s=>s.status==="saved" && s.rev===net.store.row.rev));
  const [first,...rest]=people;
  for(const s of rest) assert.deepEqual(s.view.list(),first.view.list(),s.who+" and "+first.who);
  net.wake();
  const now=await clean(net);
  assert.deepEqual(now.nodes.map(({after,...n}:any)=>n),first.view.list().map((n:any)=>({...n,parent:n.parent??null})));
}

// What each of three people does: the first two at the same time, the third without a connection.
const work:Record<string,((m:any,at:(ref:string)=>string)=>any)[][]>={
  nosos:[[(m,at)=>m.edit(at("p1"),"The first paragraph"),(m,at)=>m.split(at("p2"),6).ops,(m,at)=>m.edit(at("t1"),"خلية")],
    [(m,at)=>m.edit(at("p1"),"First paragraph, extended"),(m,at)=>m.set(at("p2"),{align:"end"})],
    [(m,at)=>m.edit(at("p2"),"Second paragraph 🙂"),(m,at)=>m.create("paragraph",{after:at("p0"),text:"written offline"}).ops,(m,at)=>m.format(at("p0"),0,3,"bold",true)]],
  jadawel:[[(m,at)=>m.set(at("s1"),{"c:0:0":"11","c:2:0":"=SUM(A1:A2)"})],[(m,at)=>m.set(at("s2"),{"c:0:0":"7"}),(m,at)=>m.set(at("s1"),{"c:1:0":"21"})],
    [(m,at)=>m.set(at("s1"),{"c:0:1":"بدون اتصال"}),m=>m.create("sheet",{attrs:{name:"Offline","c:5:5":"=Sales!A1"}}).ops]],
  shara2e7:[[(m,at)=>m.edit(at("a1"),"New title"),(m,at)=>m.set(at("a1"),{at:"50,60"})],[(m,at)=>m.set(at("a1"),{size:"300,80"}),(m,at)=>m.edit(at("b1"),"نص")],
    [(m,at)=>m.edit(at("a1"),"Title!"),(m,at)=>m.create("shape",{parent:at("b"),attrs:{at:"1,1",size:"9,9"},text:"offline"}).ops]],
  rosoom:[[(m,at)=>m.set(at("n1"),{at:"40,40"}),(m,at)=>m.edit(at("c1"),"then")],[(m,at)=>m.edit(at("n1"),"البداية"),(m,at)=>m.set(at("n1"),{fill:"#ff0000"})],
    [(m,at)=>{const n=m.create("node",{parent:at("h"),attrs:{at:"0,0",size:"10,10"},text:"x"});return [...n.ops,...m.create("connector",{parent:at("g"),attrs:{from:at("n2"),to:n.id}}).ops];}]],
  wathaeq:[[(m,at)=>m.edit(at("n"),"Check this again"),(m,at)=>m.create("highlight",{parent:at("2"),attrs:{areas:"1,2,3,4",color:"#ffff00"}}).ops],
    [(m,at)=>m.create("comment",{parent:at("1"),attrs:{at:"7,8"},text:"تعليق"}).ops],[(m,at)=>m.edit(at("n"),"Please check this"),(m,at)=>m.set(at("n"),{at:"60,60"})]],
};
for(const app of Object.keys(docs)) test(app+": three people work on the whole document, one of them offline",async t=>{
  const net=await open(app);
  t.after(()=>net.close());
  net.grant("bob","editor"); net.grant("carol","editor");
  const [a,b,c]=["alice","bob","carol"].map(who=>net.join(who));
  await net.settle();
  net.offline(c);
  await net.settle(()=>c.status==="offline");
  for(const [i,s] of [a,b,c].entries()) for(const step of work[app][i]) s.edit((m:any)=>step(m,ref=>at(s,ref).id));
  await net.settle(()=>[a,b].every(s=>s.status==="saved") && c.journal.entries.size>0);
  assert.equal(c.status,"offline");
  net.online(c);
  await converged(net,a,b,c);
  assert.equal(c.journal.entries.size,0);
  const all=JSON.stringify(a.view.list());
  const expected:Record<string,string[]>={nosos:["The first paragraph, extended","Second 🙂","written offline","خلية",'"bold":"true"'],
    jadawel:['"11"',"=SUM(A1:A2)",'"7"','"21"',"بدون اتصال","=Sales!A1"],
    shara2e7:["50,60","300,80","New title!","نص","offline"],rosoom:["40,40","then","البداية","#ff0000"],
    wathaeq:["Please check this again","1,2,3,4","تعليق","60,60"]};
  for(const word of expected[app]) assert.ok(all.includes(word),word);
  if(app==="wathaeq") assert.equal(a.view.revision,revision);
  // Somebody who comes later gets the same from the checkpoint and the rows after it.
  net.grant("dave","editor");
  await converged(net,a,net.join("dave"));
});

test("viewers and commenters follow live, and nothing that was deleted ever reaches them",async t=>{
  const net=await open("nosos");
  t.after(()=>net.close());
  net.grant("vera","viewer"); net.grant("carl","commenter");
  const a=net.join("alice"), v=net.join("vera"), c=net.join("carl");
  await net.settle();
  assert.deepEqual([a.role,v.role,c.role],["owner","viewer","commenter"]);
  a.edit((m:any)=>m.edit(at(a,"p1").id,"TOPSECRET draft"));
  a.edit((m:any)=>m.edit(at(a,"p1").id,"public"));
  await converged(net,a,v,c);
  const late=net.join("vera");
  await converged(net,a,late);
  assert.equal(at(late,"p1").text,"public");
  const readers=[...net.sent("vera"),...net.sent("carl")];
  assert.ok(readers.length>4);
  // The first version of the paragraph was public to those who were there. Nobody gets frames.
  assert.ok(readers.every(text=>text.startsWith("{")));
  assert.ok(!JSON.stringify(await (await net.http("vera","/v1/live/"+net.id+"/projection")).json()).includes("TOPSECRET"));
  for(const who of ["vera","carl"]) {
    assert.equal((await net.http(who,"/v1/live/"+net.id+"/checkpoint")).status,403);
    const denied=net.open(who,"/v1/live/"+net.id+"/room",PROTOCOL);
    await net.settle(()=>denied.readyState===3);
  }
  assert.throws(()=>v.edit((m:any)=>m.edit(at(v,"p1").id,"no")));
});

test("a comment and a suggestion of a commenter land on the words that were seen, and an editor accepts",async t=>{
  const net=await open("nosos");
  t.after(()=>net.close());
  net.grant("carl","commenter"); net.grant("cora","commenter"); net.grant("vera","viewer"); net.grant("bob","editor");
  const a=net.join("alice"), b=net.join("bob"), c=net.join("carl"), v=net.join("vera"), other=net.join("cora");
  await net.settle();
  const target=at(c,"p1").id, seen=c.rev;
  // Alice writes in front of the words while Carl still looks at the old version.
  a.edit((m:any)=>m.edit(target,"🙂 The First paragraph"));
  await net.settle();
  const old=await net.http("carl","/v1/live/"+net.id+"/comments",{id:crypto.randomUUID(),kind:"comment",
    anchor:{target,start:6,end:15,rev:seen},text:"نص أفضل؟",suggestion:"line"});
  assert.equal(old.status,200);
  await net.settle(()=>[a,b,c,v].every(s=>s.threads.length===1));
  const words=(s:any,t=s.threads[0])=>[...at(s,"p1").text].slice(t.anchor.start,t.anchor.end).join("");
  for(const s of [a,b,c,v]) assert.equal(words(s),"paragraph",s.who);
  const [thread]=c.threads;
  await c.note({kind:"reply",thread:thread.id,text:"see above"});
  await net.settle(()=>v.threads[0].replies.length===1);
  // Somebody else's thread is not for a commenter to close, and accepting is for editors.
  assert.equal((await net.http("cora","/v1/live/"+net.id+"/comments",{id:crypto.randomUUID(),kind:"resolve",thread:thread.id,resolved:true})).status,403);
  assert.equal((await net.http("carl","/v1/live/"+net.id+"/comments",{id:crypto.randomUUID(),kind:"resolve",thread:thread.id,resolved:true,accepted:true})).status,403);
  assert.equal((await net.http("vera","/v1/live/"+net.id+"/comments",{id:crypto.randomUUID(),kind:"reply",thread:thread.id,text:"x"})).status,403);
  b.accept(b.threads[0]);
  await converged(net,a,b,c,v,other);
  assert.equal(at(v,"p1").text,"🙂 The First line");
  assert.deepEqual([c.threads[0].resolved,c.threads[0].accepted],[true,true]);
  assert.deepEqual(a.threads,c.threads);
});

test("an update in another name, with another id or of another shape is refused",async t=>{
  const net=await open("nosos");
  t.after(()=>net.close());
  net.grant("mallory","editor");
  const a=net.join("alice");
  await net.settle();
  a.edit((m:any)=>m.edit(at(a,"p1").id,"mine"));
  await net.settle();
  const before=net.store.row.rev;
  /** A person with their own client, who can send any frame. */
  async function forge(make:(model:any)=>any,{peer=a.model.peer+1,change=(o:any)=>o,hello={}}:any={}) {
    const client:any=net.open("mallory","/v1/live/"+net.id+"/room",PROTOCOL), seen:any[]=[];
    client.onmessage=({data}:any)=>seen.push(Buffer.from(data));
    let code=0; client.onclose=(e:any)=>{code=e.code;};
    await net.settle(()=>client.readyState===1);
    const model=new Model(loro,{id:net.id,peer,bytes:a.model.snapshot()}), out=new Outbound(net.id);
    const stamp=model.stamp();
    client.send(out.frame("hello",{codec:stamp.codec,schema:1,peer,vector:stamp.vector,frontier:stamp.frontier,last_lsn:before,generation:0,capabilities:0,...hello}));
    await net.settle(()=>seen.length>0 || code>0);
    if(!code) {
      const {base,intent,update,counter}=make(model);
      const [offer,bytes]=await out.offer(change({op_id:await opId(net.id,peer,counter),peer,counter,base,intent,policy_rev:0}),update);
      client.send(offer); client.send(bytes);
      await net.settle(()=>code>0);
    }
    client.close();
    return code;
  }
  const typed=(m:any)=>m.edit(m.list()[1].id,"forged")[0];
  assert.equal(await forge(typed,{peer:a.model.peer}),4002,"Alice's writer");
  assert.equal(await forge(typed,{peer:1}),4002,"the writer of the room");
  assert.equal(await forge(typed,{change:(o:any)=>({...o,op_id:crypto.randomUUID()})}),4002,"made-up id");
  assert.equal(await forge(m=>{ m.doc.getMap("review_threads").set("x","{}"); const before=m.doc.oplogVersion(); const op=typed(m);
    return {...op,counter:0,update:m.doc.export({mode:"update",from:new loro.VersionVector(null)})}; }),4002,"comments");
  assert.equal(await forge(m=>({...typed(m),update:new Uint8Array([1,2,3])})),4002,"rubbish");
  assert.equal(await forge(typed,{hello:{codec:"other"}}),4002,"another codec");
  assert.equal(await forge(typed,{hello:{peer:a.model.peer+2}}),4002,"a writer that the connection is not bound to");
  assert.equal(net.store.row.rev,before);
  await net.settle();
  assert.equal(at(a,"p1").text,"mine");
  // The same person may write as themselves.
  const client=net.join("mallory");
  await net.settle();
  client.edit((m:any)=>m.edit(at(client,"p1").id,"ours"));
  await converged(net,a,client);
});

test("an acknowledgment that was lost, a reload and a second tab never write twice",async t=>{
  const net=await open("nosos");
  t.after(()=>net.close());
  const journal=new MemoryJournal();
  const first=net.join("alice",{journal});
  await net.settle();
  const target=at(first,"p1").id;
  // The room commits and the connection is gone before its answer arrives.
  first.socketEnd.onmessage=()=>{};
  first.edit((m:any)=>m.edit(target,"First paragraph once"));
  await net.settle(()=>net.store.row.rev===1);
  assert.equal(journal.entries.size,1);
  net.offline(first);
  first.edit((m:any)=>m.edit(target,"First paragraph once, offline"));
  await net.settle(()=>journal.entries.size===2);
  // The page is loaded again, twice, with the same journal.
  first.stop();
  net.online(first);
  const again=net.join("alice",{journal}), twin=net.join("alice",{journal});
  net.sessions.shift();
  await converged(net,again,twin);
  assert.equal(at(again,"p1").text,"First paragraph once, offline");
  assert.equal(net.store.row.rev,2);
  assert.equal(journal.entries.size,0);
});

for(const reconnect of [false,true]) test("an early acknowledgment leaves earlier edits to receive "+
  (reconnect?"after reconnecting":"on the same connection"),async t=>{
  const net=await open("nosos");
  t.after(()=>net.close());
  net.grant("bob","editor");
  const a=net.join("alice"), b=net.join("bob");
  await net.settle();
  // Start at a nonzero cursor so a reconnect requests the tail, not a new snapshot.
  a.edit((m:any)=>m.edit(at(a,"p1").id,"Before"));
  await net.settle(()=>a.rev===1 && b.rev===1);
  const pending:any[]=[];
  b.socketEnd.onmessage=({data}:any)=>pending.push(decodeFrame(new Uint8Array(data),net.id));
  a.edit((m:any)=>m.edit(at(a,"p1").id,"Another writer"));
  await net.settle(()=>a.rev===2);
  b.edit((m:any)=>m.edit(at(b,"p2").id,"My edit"));
  await net.settle(()=>a.rev===3 && pending.some(frame=>frame.kind==="ack"));
  const ack=pending.find(frame=>frame.kind==="ack");
  assert.equal(ack.body.lsn,3);
  // The regional server replies immediately and broadcasts committed pairs, including
  // the writer's own, on a later tick. The frames themselves are numbered in send order.
  const wire=new Outbound(net.id,ack.epoch,b.inbound.seq);
  await b.receive(wire.frame("ack",ack.body));
  assert.equal(b.journal.entries.size,0);
  assert.equal(b.rev,1,"revision 2 is still in the server queue");
  if(reconnect) b.rebind();
  else for(const {offer,update} of net.store.entries.slice(1)) {
    await b.receive(wire.frame("offer",decodeFrame(offer,net.id).body));
    await b.receive(wire.frame("update",update));
  }
  await converged(net,a,b);
  assert.equal(net.store.row.rev,3);
  assert.deepEqual([at(b,"p1").text,at(b,"p2").text],["Another writer","My edit"]);
});

/** Two tabs of one person, which share a journal and write in turns without a connection. Gives
    what they left behind, in its order, after both are gone. */
async function twoWriters(net:Net,who:string,journal:MemoryJournal) {
  const tabs=[net.join(who,{journal}),net.join(who,{journal})], [one,two]=tabs;
  await net.settle();
  for(const tab of tabs) net.offline(tab);
  await net.settle(()=>tabs.every(tab=>tab.status==="offline"));
  const write=(tab:any,ref:string,text:string)=>{ tab.edit((m:any)=>m.edit(at(tab,ref).id,text)); return tab.writing; };
  await write(one,"p1","First paragraph, one");
  await write(two,"p2","Second paragraph, two");
  await one.note({kind:"comment",anchor:{target:at(one,"p0").id,start:0,end:3},text:"between"});
  await write(one,"p1","First paragraph, one, three");
  const left=(await journal.list()).map(({value})=>value), writers=tabs.map(tab=>tab.model.peer);
  assert.deepEqual(left.map(({op})=>op?.peer),[writers[0],writers[1],undefined,writers[0]]);
  for(const tab of tabs) tab.stop();
  net.sessions=net.sessions.filter(s=>!tabs.includes(s));
  net.online(one);
  net.wire.length=0;
  return {left,writers};
}

test("a fresh tab sends the edits of earlier tabs as their writers, in order, and then writes as itself",async t=>{
  const net=await open("nosos");
  t.after(()=>net.close());
  net.grant("bob","editor");
  const a=net.join("alice"), journal=new MemoryJournal(), {left,writers}=await twoWriters(net,"bob",journal);
  const fresh=net.join("bob",{journal});
  await converged(net,a,fresh);
  const own=fresh.model.peer, ops=left.flatMap(({op})=>op?[op]:[]);
  assert.ok(!writers.includes(own));
  const edits=()=>net.store.entries.filter(e=>e.kind==="edit");
  assert.deepEqual(net.store.entries.map(e=>e.kind),["edit","edit","comment","edit"]);
  assert.deepEqual(edits().map(e=>[e.id,e.peer,e.counter]),ops.map(op=>[op.op_id,op.peer,op.counter]));
  const lines=()=>net.wire.filter(({who})=>who==="bob").map(({bound,offers})=>[bound,offers]);
  const replayed=[...ops.map(op=>[op.peer,[op.op_id]]),[own,[]]];
  assert.deepEqual(lines(),replayed);
  assert.deepEqual([at(a,"p1").text,at(a,"p2").text],["First paragraph, one, three","Second paragraph, two"]);
  assert.equal(journal.entries.size,0);
  // Its own edits need no other connection.
  fresh.edit((m:any)=>m.edit(at(fresh,"p1").id,"By the fresh tab"));
  await converged(net,a,fresh);
  const last=edits().at(-1);
  assert.equal(last.peer,own);
  replayed.at(-1)![1]=[last.id];
  assert.deepEqual(lines(),replayed);
});

test("an edit of a checkpoint whose acknowledgment was lost is offered once more by its writer, and not written",async t=>{
  const net=await open("nosos");
  t.after(()=>net.close());
  const journal=new MemoryJournal(), first=net.join("alice",{journal});
  await net.settle();
  first.socketEnd.onmessage=()=>{};
  first.edit((m:any)=>m.edit(at(first,"p1").id,"Written once"));
  await net.settle(()=>net.store.row.rev===1);
  const writer=first.model.peer, [{value:{op}}]=await journal.list();
  first.stop();
  net.sessions.length=0;
  // The room makes a checkpoint of its own when the last one leaves. It must not come between the two below.
  await net.settle();
  // The edit is part of the checkpoint by now, so no offer of the room tells that it arrived.
  const model=new Model(loro,{id:net.id,peer:7,bytes:net.store.blobs.get(0)!});
  model.take(net.store.entries[0].update);
  const bytes=model.snapshot();
  net.store.blobs.set(1,bytes);
  net.store.row.checkpoint=await Room.mark(model,1,bytes);
  net.wake();
  net.wire.length=0;
  const again=net.join("alice",{journal});
  await converged(net,again);
  assert.equal(net.store.row.rev,1);
  assert.equal(at(again,"p1").text,"Written once");
  assert.deepEqual(net.wire.map(({bound,offers})=>[bound,offers]),[[writer,[op.op_id]],[again.model.peer,[]]]);
  assert.notEqual(again.model.peer,writer);
  assert.equal(journal.entries.size,0);
});

test("what is typed while earlier edits are still on their way is written by the tab itself",async t=>{
  const net=await open("nosos");
  t.after(()=>net.close());
  const journal=new MemoryJournal(), first=net.join("alice",{journal});
  await net.settle();
  net.offline(first);
  await net.settle(()=>first.status==="offline");
  first.edit((m:any)=>m.edit(at(first,"p1").id,"From the earlier tab"));
  await first.writing;
  const writer=first.model.peer, [{value:{op}}]=await journal.list();
  first.stop();
  net.sessions.length=0;
  net.online(first);
  net.wire.length=0;
  let typed=false;
  // The page is there, and nothing was sent yet.
  const fresh:any=net.join("alice",{journal,emit:(e:any)=>{
    if(e.kind!=="view" || typed) return;
    typed=true;
    fresh.edit((m:any)=>m.edit(at(fresh,"p2").id,"Typed at once"));
  }});
  await converged(net,fresh);
  const own=fresh.model.peer, entries=net.store.entries;
  assert.notEqual(own,writer);
  assert.deepEqual(entries.map(e=>e.peer),[writer,own]);
  assert.equal(entries[0].id,op.op_id);
  assert.deepEqual(net.wire.map(({bound,offers})=>[bound,offers]),[[writer,[op.op_id]],[own,[entries[1].id]]]);
  assert.deepEqual([at(fresh,"p1").text,at(fresh,"p2").text],["From the earlier tab","Typed at once"]);
  assert.equal(journal.entries.size,0);
});

test("the right to edit is asked for again before the edits of the next writer go out",async t=>{
  const net=await open("nosos");
  t.after(()=>net.close());
  net.grant("bob","editor");
  const journal=new MemoryJournal(), {left}=await twoWriters(net,"bob",journal);
  const commit=net.store.commit.bind(net.store);
  net.store.commit=async(entry:any)=>{ const done=await commit(entry); net.grant("bob",null); return done; };
  const fresh=net.join("bob",{journal});
  await net.settle(()=>fresh.status==="revoked");
  assert.deepEqual(net.store.entries.map(e=>e.id),[left[0].op.op_id]);
  assert.equal(fresh.view,null);
  assert.equal(journal.entries.size,0);
});

test("without room in the journal nothing is sent and nothing counts as saved",async t=>{
  const net=await open("nosos");
  t.after(()=>net.close());
  const a=net.join("alice");
  await net.settle();
  a.journal.fail=true;
  a.edit((m:any)=>m.edit(at(a,"p1").id,"lost"));
  await net.settle(()=>a.status==="conflict");
  assert.equal(net.store.row.rev,0);
  assert.ok(!a.events.slice(-1).some((e:any)=>["saved","local"].includes(e.value)));
});

test("a revoked person is out at once, and a new role starts over with what it may see",async t=>{
  const net=await open("nosos");
  t.after(()=>net.close());
  const share=(leaf:string,body:any)=>net.http("alice","/v1/live/"+net.id+"/"+leaf,body);
  const expires=Date.now()+3600000;
  for(const subject of ["bob","carol"]) assert.equal((await share("invite",{subject,role:"editor",expires})).status,200);
  const a=net.join("alice"), b=net.join("bob"), c=net.join("carol");
  await net.settle();
  b.edit((m:any)=>m.edit(at(b,"p1").id,"HISTORY"));
  b.edit((m:any)=>m.edit(at(b,"p1").id,"now"));
  await net.settle();
  assert.equal((await share("revoke",{subject:"carol"})).status,200);
  assert.equal((await share("invite",{subject:"bob",role:"viewer",expires})).status,200);
  await net.settle(()=>c.status==="revoked" && b.role==="viewer" && b.status==="saved");
  assert.equal(b.model,null);
  assert.equal(at(b,"p1").text,"now");
  assert.equal(c.view,null);
  const after=net.sent("carol").length;
  a.edit((m:any)=>m.edit(at(a,"p1").id,"later"));
  await converged(net,a,b);
  assert.equal(net.sent("carol").length,after);
  assert.equal((await net.http("carol","/v1/live/"+net.id+"/room")).status,403);
  // Signing out counts from the next message on.
  net.store.signedOut.add("d-bob");
  a.edit((m:any)=>m.edit(at(a,"p1").id,"private again"));
  await net.settle(()=>net.sockets.every(s=>!s.open || s.client.who==="alice"));
  assert.ok(!net.sent("bob").join().includes("private again"));
});

test("a link opens a view, can have a passcode, and ends when it is revoked",async t=>{
  const net=await open("rosoom");
  t.after(()=>net.close());
  const share=(leaf:string,body:any)=>net.http("alice","/v1/live/"+net.id+"/"+leaf,body);
  const made:any=await (await share("link",{expires:Date.now()+3600000,password:"سر"})).json();
  const path=new URL(made.url).pathname;
  const enter=(password:string)=>net.room.fetch(new Request(origin+path,{method:"POST",body:JSON.stringify({password}),headers:{"content-type":"application/json",origin}}));
  assert.equal((await enter("wrong")).status,403);
  const res=await enter("سر");
  assert.equal(res.status,200);
  const cookie=res.headers.get("set-cookie")!.split(";")[0];
  const look=(leaf:string)=>net.room.fetch(new Request(origin+"/v1/live/"+net.id+"/"+leaf,{headers:{cookie}}));
  const info:any=await (await look("room")).json();
  assert.deepEqual([info.role,info.app],["viewer","rosoom"]);
  assert.equal((await look("checkpoint")).status,403);
  assert.equal((await share("revoke",{link:made.link})).status,200);
  assert.equal((await look("projection")).status,403);
});

async function fillSeats(net:Net,count:number) {
  for(let i=0;i<count;i++) net.grant("e"+i,"editor");
  const sockets=Array.from({length:count},(_,i)=>net.open("e"+i,"/v1/live/"+net.id+"/room",PROTOCOL));
  await net.settle(()=>sockets.every(s=>s.readyState===1));
  return sockets;
}

test("a full room pauses offline edits and commits each once when a seat opens",async t=>{
  const net=await open("nosos");
  t.after(()=>net.close());
  net.grant("bob","editor");
  const a=net.join("alice"), b=net.join("bob");
  await net.settle();
  net.offline(b);
  await net.settle(()=>b.status==="offline");
  const target=at(b,"p1").id;
  b.edit((m:any)=>m.edit(target,"First paragraph once"));
  b.edit((m:any)=>m.edit(target,"First paragraph once, twice"));
  await b.writing;
  const queued=await b.journal.list();
  assert.equal(queued.length,2);
  const clear=t.mock.method(b.journal,"clear"), frame=t.mock.method(b,"frame");
  const [seat]=await fillSeats(net,99); // The owner has the other seat.
  net.online(b);
  await net.settle(()=>b.waiting && b.synced);
  assert.equal(clear.mock.callCount(),0);
  assert.deepEqual([b.role,b.status,b.model],["viewer","local",null]);
  assert.throws(()=>b.edit(()=>[]),/denied/);
  a.edit((m:any)=>m.edit(at(a,"p2").id,"Changed while waiting"));
  await net.settle(()=>b.rev===1);
  assert.equal(at(b,"p2").text,"Changed while waiting");
  assert.equal(at(b,"p1").text,"First paragraph");
  assert.equal(clear.mock.callCount(),0);
  assert.deepEqual(await b.journal.list(),queued);
  assert.deepEqual(b.outbox.map(({key}:any)=>key),queued.map(({key}:any)=>key));
  assert.equal(frame.mock.callCount(),0);
  assert.ok(!b.events.some((event:any)=>event.kind==="unsent"));

  seat.close();
  await converged(net,a,b);
  assert.deepEqual([b.role,b.waiting],["editor",false]);
  assert.equal(at(a,"p1").text,"First paragraph once, twice");
  assert.deepEqual(net.store.entries.slice(1).map(e=>e.id),queued.map(({value}:any)=>value.op.op_id));
  assert.equal(frame.mock.calls.filter(({arguments:args})=>args[0]==="offer").length,2);
  assert.equal(clear.mock.callCount(),0);
  assert.equal(b.journal.entries.size,0);
  assert.equal(b.outbox.length,0);
});

test("a reload in a full room defers both a comment and an edit until promotion",async t=>{
  const net=await open("nosos");
  t.after(()=>net.close());
  net.grant("bob","editor");
  const journal=new MemoryJournal(), first=net.join("bob",{journal});
  await net.settle();
  net.offline(first);
  await net.settle(()=>first.status==="offline");
  const target=at(first,"p1").id;
  await first.note({kind:"comment",anchor:{target,start:0,end:5},text:"offline"});
  first.edit((m:any)=>m.edit(target,"First paragraph again"));
  await first.writing;
  first.stop();
  const [seat]=await fillSeats(net,100);
  net.online(first);
  const b=net.join("bob",{journal}), post=t.mock.method(b,"post");
  await net.settle(()=>b.waiting && b.synced);
  assert.equal(post.mock.callCount(),0);
  assert.equal(net.store.row.rev,0);
  seat.close();
  await net.settle(()=>b.role==="editor" && b.status==="saved");
  assert.deepEqual(net.store.entries.map(e=>e.kind),["comment","edit"]);
  assert.equal(b.threads.length,1);
  assert.equal(at(b,"p1").text,"First paragraph again");
  assert.equal(journal.entries.size,0);
});

/** What the panel notes with an edit over an undoing. */
const claimed=(value:string|null,id=crypto.randomUUID())=>({id,undo:crypto.randomUUID(),target:"t",cell:"c:0:0",value,over:[id],again:crypto.randomUUID(),grant:crypto.randomUUID()});

test("an edit over an undoing stays in the journal until that is settled, also through a reload and a full room",async t=>{
  const net=await open("nosos");
  t.after(()=>net.close());
  net.grant("bob","editor");
  const journal=new MemoryJournal(), first=net.join("bob",{journal}), claim=claimed(null);
  await net.settle();
  const write=(s:any,text:string,over?:any[])=>{ for(const op of s.edit((m:any)=>m.edit(at(s,"p1").id,text))) if(over) op.over=over; };
  write(first,"Not over anything");
  write(first,"Over the undoing",[{...claim,value:"older"}]);
  write(first,"Over the undoing again",[claim]);
  // That is not settled, so the document is not "saved" either.
  await net.settle(()=>first.status==="local" && !first.outbox.length && net.store.row.rev===3);
  // The room has all of them, and the journal the two that are about it.
  assert.deepEqual([...journal.entries.values()].map(({arrived,actor})=>[arrived,actor]),[[true,first.actor],[true,first.actor]]);
  assert.equal(first.outbox.length,0);
  first.stop();

  // Whoever loads the page again in a full room hears of it once, and sends nothing twice.
  const seats=await fillSeats(net,100), b=net.join("bob",{journal});
  await net.settle(()=>b.waiting && b.synced);
  assert.deepEqual([...b.claims.values()],[claim]);
  assert.equal(journal.entries.size,2);
  seats[0].close();
  await net.settle(()=>b.role==="editor" && b.synced && b.status==="local");
  assert.ok(b.events.some((event:any)=>event.kind==="claims"));
  assert.deepEqual([[...b.claims.values()],journal.entries.size,net.store.row.rev],[[claim],2,3]);

  // What is still being written is in the journal before the others leave it.
  const write2=delayWrite(journal);
  write(b,"On top");
  await write2.started;
  const released=b.settleClaim(claim.id);
  await new Promise(resolve=>setTimeout(resolve,20));
  assert.equal(journal.entries.size,2);
  write2.finish();
  await released;
  await net.settle(()=>b.status==="saved" && net.store.row.rev===4);
  assert.deepEqual([journal.entries.size,b.claims.size,b.owed.length],[0,0,0]);

  // It ends with the right to edit, like all that is kept.
  write(b,"Over another one",[claimed(null)]);
  await net.settle(()=>b.status==="local" && !b.outbox.length && net.store.row.rev===5);
  assert.equal(journal.entries.size,1);
  b.revoke();
  await net.settle(()=>b.status==="revoked" && !journal.entries.size);
  assert.deepEqual([b.claims.size,b.owed.length],[0,0]);
});

for(const first of ["alice","bob"]) test("a cell that an older page emptied can be emptied again if only its number lost, and "+first+" was faster",async t=>{
  const net=await open("jadawel"), cell="c:0:0", bytes=net.store.blobs.get(0);
  t.after(()=>net.close());
  net.grant("bob","editor");
  const old=(peer:number):any=>new Model(loro,{id:net.id,peer,bytes}), target=at({view:old(2)},"s1").id;
  // What such a page has left in the journal still goes out under the number that it had.
  const left:Record<string,[number,string|null]>={alice:[200,"=9"],bob:[100,null]}, tabs:any[]=[];
  for(const who of [first,first==="alice"?"bob":"alice"]) {
    const journal=new MemoryJournal(), [number,value]=left[who], [{counter,base,intent,update}]=old(number).set(target,{[cell]:value});
    await journal.add({op:{peer:number,counter,base,intent,update}});
    const tab=net.join(who,{journal});
    tabs.push(tab);
    await net.settle(()=>net.store.row.rev===tabs.length && tabs.every(one=>one.status==="saved" && one.rev===tabs.length));
  }
  const now=()=>tabs.map(tab=>tab.view.get(target).attrs[cell]);
  assert.deepEqual(now(),["=9","=9"]);
  net.wake();
  const [entry,...more]=await tabs[0].cellConflicts();
  assert.deepEqual([entry.cell,entry.lost,entry.kept,entry.replaced,more.length],[cell,"","=9",false,0]);
  await tabs[0].settle(entry,true);
  await net.settle(()=>tabs.every(tab=>tab.status==="saved" && tab.rev===3));
  assert.deepEqual([now(),await tabs[1].cellConflicts()],[[undefined,undefined],[]]);
  // That is settled, also when the cell changes again.
  tabs[1].edit((m:any)=>m.set(target,{[cell]:"5"}));
  await net.settle(()=>tabs.every(tab=>tab.status==="saved" && tab.rev===4));
  assert.deepEqual([now(),await tabs[0].cellConflicts()],[["5","5"],[]]);
});

for(const how of ["an answer got lost","the journal could not note the answer"]) test("the last value written over an undoing counts, also when "+how,async t=>{
  const net=await open("nosos");
  t.after(()=>net.close());
  net.grant("bob","editor");
  const journal=new MemoryJournal(), first=net.join("bob",{journal}), older=claimed(null), newer={...claimed("=1+1",older.id),undo:older.undo};
  await net.settle();
  const exchange=journal.exchange.bind(journal);
  let lost=0;
  // It is noted in one step with all that follows from it. So none of that is written either.
  if(how.startsWith("the journal")) journal.exchange=turn=>exchange(async(rows,notes)=>{
    const changes=await turn(rows,notes);
    if(changes.some(({key,value})=>key===1 && value?.arrived)) { lost++; throw Error("full"); }
    return changes;
  });
  for(const [text,claim] of [["Emptied",older],["Written again",newer]] as [string,any][])
    for(const op of first.edit((m:any)=>m.edit(at(first,"p1").id,text))) op.over=[claim];
  await net.settle(()=>first.status==="local" && !first.outbox.length && net.store.row.rev===2);
  journal.exchange=exchange;
  first.stop();
  assert.equal(lost,how.startsWith("the journal")?1:0);
  if(how.startsWith("an answer")) { const {arrived:_,...row}=journal.entries.get(1); journal.entries.set(1,row); }
  assert.deepEqual([...journal.entries].map(([key,{arrived}])=>[key,!!arrived]),[[1,false],[2,true]]);

  // Nobody has an answer to the first one yet, and the page is loaded once more.
  net.down.add("bob");
  const away=net.join("bob",{journal});
  await net.settle(()=>away.status==="offline");
  away.stop();
  net.down.delete("bob");
  for(let turn=0;turn<2;turn++) {
    const b=net.join("bob",{journal});
    await net.settle(()=>b.synced && !b.outbox.length);
    assert.deepEqual([[...b.claims.values()],b.status,b.owing(newer.id)],[[newer],"local",false]);
    assert.deepEqual([journal.entries.size,net.store.row.rev],[2,2]);
    if(turn) await b.settleClaim(newer.id);
    if(turn) assert.deepEqual([journal.entries.size,b.status],[0,"saved"]);
    b.stop();
  }
});

test("what was written over an undoing ends with the right to edit, and not with the wait for a place",async t=>{
  const net=await open("nosos");
  t.after(()=>net.close());
  net.grant("bob","editor");
  const journal=new MemoryJournal(), first=net.join("bob",{journal}), claim=claimed(null);
  await net.settle();
  for(const op of first.edit((m:any)=>m.edit(at(first,"p1").id,"Over the undoing"))) op.over=[claim];
  await net.settle(()=>first.status==="local" && !first.outbox.length && net.store.row.rev===1);
  first.stop();
  const [seat]=await fillSeats(net,100), b=net.join("bob",{journal});
  await net.settle(()=>b.waiting && b.synced);
  // Nothing is queued: all that is left is what the room has already.
  assert.deepEqual([b.outbox.length,b.owed.length,b.claims.size,journal.entries.size,b.status],[0,1,1,1,"local"]);
  const invite=async(role:string)=>assert.equal((await net.http("alice",b.path+"invite",{subject:"bob",role,expires:Date.now()+3600000})).status,200);
  await invite("viewer");
  await net.settle(()=>b.synced && b.role==="viewer" && !b.waiting);
  assert.deepEqual([b.owed.length,b.claims.size,journal.entries.size],[0,0,0]);
  // Another grant begins with nothing.
  const heard=b.events.length;
  await invite("editor");
  seat.close();
  await net.settle(()=>b.role==="editor" && b.status==="saved");
  assert.deepEqual([b.owed.length,b.claims.size,journal.entries.size,net.store.row.rev],[0,0,0,1]);
  assert.ok(!b.events.slice(heard).some((event:any)=>event.kind==="claims"));
});

test("what the room refuses for good stays with its writer until they decide, and the document is not saved",async t=>{
  const net=await open("nosos");
  t.after(()=>net.close());
  net.grant("bob","editor");
  const journal=new MemoryJournal(), older={...claimed("=1")}, claim={...claimed(null,older.id),over:[older.id,older.again]}, other=claimed("=2");
  let b=net.join("bob",{journal});
  const write=(text:string,over:any[])=>{ for(const op of b.edit((m:any)=>m.edit(at(b,"p1").id,text))) op.over=over; };
  const again=async()=>{ b.stop(); b=net.join("bob",{journal}); await net.settle(()=>b.synced && !b.outbox.length); };
  const now=()=>[b.status,[...b.claims.keys()],[...b.refused.keys()],[...journal.entries.values()].map(({over})=>over.map((one:any)=>one.again+(one.refused??"")))];
  await net.settle();
  write("One",[older]);
  write("Two",[claim,other]);
  await net.settle(()=>b.status==="local" && !b.outbox.length && net.store.row.rev===2);
  await b.refuse(claim.id,"changed");
  // What it replaced has gone. An edit of two cells stays for both.
  const kept=["local",[other.id],[claim.again],[[claim.again+"changed",other.again]]];
  assert.deepEqual(now(),kept);
  await again();
  assert.deepEqual(now(),kept);
  assert.equal(b.refused.get(claim.again).value,null);
  assert.ok(b.events.some((event:any)=>event.kind==="claims"));
  // The other one is settled, and does not come back.
  await b.settleClaim(other.id);
  await again();
  assert.deepEqual(now(),["local",[],[claim.again],[[claim.again+"changed"]]]);
  // It is asked for once more under its number, and refused for another reason.
  await b.askAgain(claim.again);
  assert.deepEqual(now(),["local",[claim.id],[],[[claim.again]]]);
  await b.refuse(claim.id,"size");
  assert.deepEqual(now(),["local",[],[claim.again],[[claim.again+"size"]]]);
  // If the device does not let go of it, nobody is told that it has gone.
  const remove=journal.remove.bind(journal);
  journal.remove=async()=>{ throw Error("full"); };
  await assert.rejects(b.dismiss(claim.again),/full/);
  assert.deepEqual([b.status,b.refused.size],["local",1]);
  journal.remove=remove;
  await b.dismiss(claim.again);
  assert.deepEqual(now(),["saved",[],[],[]]);
  await again();
  assert.deepEqual(now(),["saved",[],[],[]]);

  // It ends with the grant that it was written under.
  write("Three",[claimed("=3")]);
  await net.settle(()=>b.status==="local" && !b.outbox.length);
  await b.refuse([...b.claims.keys()][0],"changed");
  assert.equal(journal.entries.size,1);
  await net.http("alice",b.path+"invite",{subject:"bob",role:"viewer",expires:Date.now()+3600000});
  await net.settle(()=>b.synced && b.role==="viewer");
  assert.deepEqual([b.refused.size,b.owed.length,journal.entries.size],[0,0,0]);
});

for(const what of ["refused","confirmed","both","all"]) for(const end of ["downgrade","reduced","gone","unknown"])
test("whoever may not edit any more hears of each edit once, "+what+" and "+end,async t=>{
  const net=await open("nosos");
  t.after(()=>net.close());
  net.grant("bob","editor");
  const journal=new MemoryJournal(), lapsed=async()=>end==="gone"?"":end, b=net.join("bob",{journal,...end!=="downgrade" && {lapsed}});
  const write=(text:string,over?:any[])=>{ for(const op of b.edit((m:any)=>m.edit(at(b,"p1").id,text))) if(over) op.over=over; };
  const [one,two,three,four]=["=1","=2","=3","=4"].map(value=>claimed(value));
  await net.settle();
  // One edit of two cells is one edit, also if the room refuses one of them and the other is open.
  write("One",what==="both" || what==="all"?[one,two]:[one]);
  await net.settle(()=>b.status==="local" && !b.outbox.length);
  if(what!=="confirmed") await b.refuse(one.id,"changed");
  if(what==="all") {
    // The same person wrote something newer there. Only that can still be lost.
    write("Two",[three]);
    write("Three",[{...claimed(null,three.id),over:[three.id,three.again]}]);
    await net.settle(()=>b.status==="local" && !b.outbox.length);
  }
  net.offline(b);
  await net.settle(()=>b.status==="offline");
  if(what==="all") { write("Four",[four]); write("Five"); }
  await b.note({kind:"comment",text:"still allowed",anchor:{target:at(b,"p1").id,start:0,end:1}});
  await b.writing;
  const rows=journal.entries.size, lost=what==="all"?4:1;
  const words=(items:any[]=[])=>items.map(({note})=>note.text);
  if(end==="downgrade") {
    net.grant("bob","commenter");
    net.online(b);
    await b.wake();
    await net.settle(()=>b.synced && b.role==="commenter");
    const all=b.events.filter((e:any)=>e.kind==="unsent");
    assert.deepEqual(all.map(({count,open,notes}:any)=>[count,open,words(notes)]),[[lost,true,["still allowed"]]]);
  } else {
    b.revoke();
    assert.equal(b.unsent,true);
    await net.settle(()=>b.events.some((e:any)=>e.kind==="ended"));
    const {lost:count,open,notes}=b.events.find((e:any)=>e.kind==="ended");
    // Without the right to comment the comment ends too. If nobody can tell, nothing does.
    assert.deepEqual([count,open,words(notes)],end==="unknown"?[0,undefined,[]]:end==="reduced"?[lost,true,["still allowed"]]:[lost+1,true,[]]);
  }
  assert.deepEqual([b.claims.size,b.refused.size,b.owed.length,journal.entries.size],[0,0,0,end==="unknown"?rows:0]);
});

test("the room is not asked again for what the same person has dismissed in another tab",async t=>{
  const net=await open("nosos");
  t.after(()=>net.close());
  net.grant("bob","editor");
  const journal=new MemoryJournal(), claim=claimed("=1"), first=net.join("bob",{journal});
  await net.settle();
  for(const op of first.edit((m:any)=>m.edit(at(first,"p1").id,"One"))) op.over=[claim];
  await net.settle(()=>first.status==="local" && !first.outbox.length);
  await first.refuse(claim.id,"size");
  const second=net.join("bob",{journal});
  await net.settle(()=>second.synced && second.refused.size===1);
  await second.dismiss(claim.again);
  const list=journal.list.bind(journal);
  // Nobody knows what was decided while the device does not answer. It stays as it is.
  journal.list=async()=>{ throw Error("away"); };
  await assert.rejects(first.askAgain(claim.again),/journal/);
  assert.deepEqual([first.refused.size,first.claims.size],[1,0]);
  journal.list=list;
  await first.askAgain(claim.again);
  assert.deepEqual([first.status,first.refused.size,first.claims.size,first.owed.length,journal.entries.size],["saved",0,0,0,0]);
});

for(const how of ["was settled","has something newer","knows nothing"]) test("a refusal is only told if no other tab "+how,async t=>{
  const net=await open("nosos");
  t.after(()=>net.close());
  net.grant("bob","editor");
  const journal=new MemoryJournal(), claim=claimed("=1"), first=net.join("bob",{journal});
  const write=(s:any,text:string,over:any[])=>{ for(const op of s.edit((m:any)=>m.edit(at(s,"p1").id,text))) op.over=over; };
  await net.settle();
  write(first,"One",[claim]);
  await net.settle(()=>first.status==="local" && !first.outbox.length);
  const second=net.join("bob",{journal});
  await net.settle(()=>second.synced && first.synced && second.claims.size===1);
  if(how==="was settled") await first.settleClaim(claim.id);
  const newer={...claimed(null,claim.id),over:[claim.id,claim.again]};
  if(how==="has something newer") { write(first,"Two",[newer]); await net.settle(()=>!first.outbox.length && first.claims.get(claim.id)===newer); }
  await second.refuse(claim.id,"changed");
  assert.deepEqual([second.status,second.claims.size,second.refused.size],how==="knows nothing"?["local",0,1]:["saved",0,0]);
  // What the first tab still waits for is left to it.
  assert.deepEqual([...journal.entries.values()].map(({over})=>over[0].again),how==="was settled"?[]:how==="knows nothing"?[claim.again]:[newer.again]);
});

test("a tab goes on with the newest value of another tab that names its own",async t=>{
  const net=await open("nosos");
  t.after(()=>net.close());
  net.grant("bob","editor");
  const journal=new MemoryJournal(), older=claimed("=1"), {id}=older, first=net.join("bob",{journal});
  const write=async(text:string,claim:any)=>{
    for(const op of first.edit((m:any)=>m.edit(at(first,"p1").id,text))) op.over=[claim];
    await net.settle(()=>first.status==="local" && !first.outbox.length);
  };
  const names=(...before:any[])=>({...claimed(null,id),over:[id,...before.map(({again})=>again)]});
  await net.settle();
  await write("One",older);
  const second=net.join("bob",{journal});
  await net.settle(()=>second.synced && second.claims.size===1);
  assert.equal(await second.newer(id),undefined);
  // One that does not know of it says nothing about the order.
  const apart=claimed("=4",id);
  await write("Apart",apart);
  assert.equal(await second.newer(id),undefined);
  const next=names(older), newest=names(older,next);
  await write("Two",next);
  await write("Three",newest);
  first.stop();
  assert.equal((await second.newer(id)).again,newest.again);
  assert.deepEqual([second.claims.get(id).again,second.status],[newest.again,"local"]);
  assert.equal(await second.newer(id),undefined);
  // All that the newest one names is settled with it, and nothing else.
  await second.settleClaim(id);
  assert.equal(second.status,"saved");
  assert.deepEqual([...journal.entries.values()].map(({over})=>over[0].again),[apart.again]);
});

test("an older value is not asked for any more after a newer one of another tab was refused",async t=>{
  const net=await open("nosos");
  t.after(()=>net.close());
  net.grant("bob","editor");
  const journal=new MemoryJournal(), older=claimed("=1"), newest={...claimed(null,older.id),over:[older.id,older.again]}, first=net.join("bob",{journal});
  const write=(text:string,claim:any)=>{ for(const op of first.edit((m:any)=>m.edit(at(first,"p1").id,text))) op.over=[claim]; };
  await net.settle();
  write("One",older);
  await net.settle(()=>first.status==="local" && !first.outbox.length);
  const second=net.join("bob",{journal});
  await net.settle(()=>second.synced && second.claims.size===1);
  write("Two",newest);
  await net.settle(()=>!first.outbox.length && first.claims.get(older.id)===newest);
  await first.refuse(older.id,"size");
  assert.equal(await second.newer(older.id),undefined);
  assert.deepEqual([second.claims.size,second.refused.size,second.status],[0,0,"saved"]);
  // The first tab still has it, and so has the journal.
  assert.deepEqual([...first.refused.keys()],[newest.again]);
  assert.deepEqual([...journal.entries.values()].map(({over})=>over[0].again),[newest.again]);
});

/** Bob writes `=1` in a cell over an undoing, and the room has it. A second tab opens. Then he writes `=2`
    there, which names the first one, and his first tab is gone before it hears of that. `sent` if the room
    has it. The second tab goes on with it. */
async function adopted(t:any,{sent,cells=["c:5:0"],after=false,open:still=false,was}:{sent:boolean,cells?:string[],after?:boolean,open?:boolean,was?:string}) {
  const [sheet,...others]=docs.jadawel, net=await Net.create("jadawel",[{...sheet,attrs:{...sheet.attrs,...was && {"c:5:0":was}}},...others]);
  t.after(()=>net.close());
  net.grant("bob","editor");
  const journal=new MemoryJournal(), first=net.join("bob",{journal});
  await net.settle();
  const target=at(first,"s1").id, older={...claimed("=1"),target,cell:"c:5:0"}, {id}=older, newest={...claimed("=2",id),target,cell:"c:5:0",over:[id,older.again]};
  const write=(value:string,over:any[]|undefined,cells:string[])=>{ for(const op of first.edit((m:any)=>m.set(target,Object.fromEntries(cells.map(cell=>[cell,value]))))) if(over) op.over=over; };
  write("=1",[older],["c:5:0"]);
  await net.settle(()=>first.status==="local" && !first.outbox.length && net.store.row.rev===1);
  const second=net.join("bob",{journal});
  await net.settle(()=>second.synced && second.claims.size===1);
  if(!sent) first.socketEnd.send=()=>{};
  write("=2",[newest],cells);
  if(after) write("after",undefined,["c:6:0"]);
  await first.writing;
  if(sent) await net.settle(()=>!first.outbox.length && second.rev===2);
  if(!still) first.stop();
  // The answer was lost with the tab.
  if(sent) { const {arrived:_,...row}=journal.entries.get(2); journal.entries.set(2,row); }
  // What a copy of the journal has from before anything was decided.
  const copy=structuredClone([...journal.entries.values()]);
  assert.equal((await second.newer(id)).again,newest.again);
  await second.refuse(id,"size");
  assert.deepEqual([[...second.refused.keys()],journal.entries.get(2).over.map((one:any)=>[one.again,one.refused])],[[newest.again],[[newest.again,"size"]]]);
  const reopen=async()=>{
    second.stop();
    const b=net.join("bob",{journal});
    await net.settle(()=>b.synced && !b.outbox.length);
    return b;
  };
  return {net,journal,first,second,target,id,older,newest,copy,reopen};
}
/** A tab that gets everything of the room, and of which the room hears nothing after its HELLO. */
function unheard(net:any,journal:any) {
  return net.join("bob",{journal,open:(path:string,protocol:string)=>{
    const end=net.open("bob",path,protocol), send=end.send.bind(end);
    let greeted=false;
    end.send=(data:Uint8Array)=>{ if(!greeted) send(data); greeted=true; };
    return end;
  }});
}
/** What the room itself has in these cells, and not only one of the tabs. */
const stands=async(net:any,target:string,...cells:string[])=>{
  const reader=net.join("alice");
  await net.settle(()=>reader.synced && reader.rev===net.store.row.rev);
  const {attrs}=reader.view.get(target);
  reader.stop();
  return cells.map(cell=>attrs[cell]);
};
/** Alice follows all the time. Gives what tells whether she ever got a value for a cell, however short: on
    her screen, or in the history that came with an edit. */
async function watched(net:any) {
  const alice=net.join("alice");
  await net.settle(()=>alice.synced);
  return {alice,got:(cell:string)=>{
    const screen=alice.events.filter((e:any)=>e.kind==="patch").flatMap((e:any)=>e.upserts).map(({attrs}:any)=>attrs?.[cell]);
    const history=[...alice.model.doc.oplogVersion().toJSON()].flatMap(([peer,length]:any)=>alice.model.doc.exportJsonInIdSpan({peer,counter:0,length}))
      .flatMap(({ops}:any)=>ops).filter(({content}:any)=>content.key==="attr:"+cell).map(({content}:any)=>content.value);
    return [...new Set([...screen,...history].filter(value=>typeof value==="string"))].sort();
  }};
}
/** All that a cell was in any revision of the room, and what its conflicts tell about it, in their order. */
async function everywhere(net:any,target:string,cell:string) {
  const model:any=new Model(loro,{id:net.id,peer:2,bytes:net.store.blobs.get(0)}), then:any[]=[];
  for(const {update} of net.store.entries) if(update) { model.take(new Uint8Array(update)); then.push(model.get(target).attrs[cell]); }
  const answer=await net.http("alice","/v1/live/"+net.id+"/conflicts");
  assert.equal(answer.status,200);
  const told=(await answer.json()).cellConflicts.filter((one:any)=>one.target===target && one.cell===cell).map(({lost,kept}:any)=>[lost,kept]);
  return {then,told};
}
/** The first tab has sent `=2`, and the second one dismisses it before the room has it. `deliver` brings it
    there. `was` is what the cell had before all of it. */
async function underway(t:any,was?:string) {
  const all=await adopted(t,{sent:false,open:true,was}), {net,first,newest,second}=all, held:Uint8Array[]=[];
  const normal=(path:string,protocol:string)=>first.socketEnd=net.open("bob",path,protocol);
  let end:any, send:any;
  first.open=(path:string,protocol:string)=>{
    end=normal(path,protocol);
    send=end.send.bind(end);
    let greeted=false;
    end.send=(data:Uint8Array)=>{ if(greeted) held.push(data); else send(data); greeted=true; };
    return end;
  };
  first.socketEnd.close(1006);
  await net.settle(()=>held.length>1);
  first.open=normal;
  await second.dismiss(newest.again);
  return {...all,normal,deliver:()=>{ end.send=send; for(const data of held) send(data); }};
}
const nothing=(b:any)=>assert.deepEqual([b.status,b.claims.size,b.refused.size,b.owed.length,b.outbox.length,b.journal.entries.size],["saved",0,0,0,0,0]);

for(const sent of [true,false]) test("what was dismissed does not come back from a tab that was closed before it heard, "+(sent?"after":"before")+" the room had it",async t=>{
  const {net,journal,second,newest,reopen}=await adopted(t,{sent}), {rev}=net.store.row;
  // If the device cannot note it, it is not decided.
  const change=journal.change.bind(journal), remove=journal.remove.bind(journal);
  journal.change=journal.remove=async()=>{ throw Error("full"); };
  await assert.rejects(second.dismiss(newest.again),/full/);
  assert.deepEqual([second.status,second.refused.size,journal.entries.size],["local",1,1]);
  Object.assign(journal,{change,remove});
  await second.dismiss(newest.again);
  assert.deepEqual([second.status,second.refused.size,second.claims.size],["saved",0,0]);
  // That tab may still be there and build on what it wrote, so until the next visit the row says what it is.
  assert.deepEqual([...journal.entries.values()].map(({over,gone})=>[over.length,gone.length]),sent?[]:[[0,1]]);
  const b=await reopen();
  nothing(b);
  assert.ok(!b.events.some((event:any)=>event.kind==="claims"));
  assert.deepEqual([rev,net.store.row.rev],[sent?2:1,sent?2:1]);
});

test("a refusal of what another tab wrote is still one after a reload, and can be asked for again",async t=>{
  const {newest,id,journal,reopen}=await adopted(t,{sent:true});
  const b=await reopen();
  assert.deepEqual([b.status,b.claims.size,[...b.refused.keys()]],["local",0,[newest.again]]);
  await b.askAgain(newest.again);
  assert.deepEqual([b.claims.get(id).again,[...journal.entries.values()].map(({over})=>over[0].refused)],[newest.again,[undefined]]);
});

test("an older value is not asked for instead of one that was refused",async t=>{
  const net=await open("jadawel");
  t.after(()=>net.close());
  net.grant("bob","editor");
  const journal=new MemoryJournal(), first=net.join("bob",{journal}), older=claimed("=1"), {id}=older;
  const middle={...claimed("=2",id),over:[id,older.again]}, newest={...claimed("=3",id),over:[id,middle.again]};
  await net.settle();
  const target=at(first,"s1").id;
  for(const claim of [older,middle,newest]) for(const op of first.edit((m:any)=>m.set(target,{"c:5:0":claim.value}))) op.over=[Object.assign(claim,{target,cell:"c:5:0"})];
  await net.settle(()=>first.status==="local" && !first.outbox.length);
  first.stop();
  const row=journal.entries.get(3);
  journal.entries.set(3,{...row,over:[{...newest,refused:"size"}]});
  const b=net.join("bob",{journal});
  await net.settle(()=>b.synced && !b.outbox.length);
  assert.deepEqual([b.claims.size,[...b.refused.keys()]],[0,[newest.again]]);
  await b.dismiss(newest.again);
  nothing(b);
});

test("to dismiss a value takes out what it names, and nothing that is newer, apart or of somebody else",async t=>{
  const {journal,second,target,id,older,newest}=await adopted(t,{sent:true}), cell="c:5:0";
  const row=(counter:number,over:any[],cells=[cell],more:any={})=>({actor:second.actor,over,...more,
    op:{op_id:crypto.randomUUID(),peer:901,counter,intent:new TextEncoder().encode(JSON.stringify({kind:"compound",intents:cells.map(key=>({kind:"set_attr",id:target,key,value:"="}))}))}});
  const like=(over:string[])=>({...claimed("=5",id),target,cell,over:[id,...over]}), other={...claimed("=6"),target,cell:"c:7:0"};
  const before=like([]), stays=[row(3,[like([newest.again])]),row(4,[like([])]),row(5,[other],["c:7:0"]),row(6,[{...newest}],[cell],{actor:"somebody"})];
  // The newest names only the last ones itself. What these name is older as well.
  const chain=row(1,[before]), named=row(2,[{...older,over:[id,before.again]}]), both=row(7,[{...newest},other],[cell,"c:7:0"]), wider=row(8,[{...newest}],[cell,"c:8:0"]);
  for(const one of [chain,named,...stays,both,wider]) await journal.add(one);
  await second.dismiss(newest.again);
  const now=[...journal.entries.values()], gone=[JSON.stringify([target,cell])];
  assert.deepEqual(now,[{...chain,over:[],gone},{...named,over:[],gone},...stays,{...both,over:[other],gone},{...wider,over:[],gone}]);
  assert.deepEqual([second.refused.size,second.claims.size],[0,0]);
});

test("an edit of other cells still goes out after one of them was dismissed",async t=>{
  const {net,second,target,newest,reopen}=await adopted(t,{sent:false,cells:["c:5:0","c:7:0"]});
  const {got}=await watched(net);
  await second.dismiss(newest.again);
  const b=await reopen();
  nothing(b);
  // Only the rest of it. Nobody has ever got what was dismissed.
  assert.equal(net.store.row.rev,2);
  assert.deepEqual(await stands(net,target,"c:5:0","c:7:0"),["=1","=2"]);
  assert.deepEqual([got("c:5:0"),got("c:7:0")],[["=1"],["=2"]]);
  // Nothing of it is left to do with the next visit.
  const again=await reopen();
  nothing(again);
  assert.equal(net.store.row.rev,2);
});

test("what somebody else wrote since stays when the rest of an edit goes out, and is listed as before",async t=>{
  const {net,second,target,newest,reopen}=await adopted(t,{sent:false,cells:["c:5:0","c:7:0"]}), {alice,got}=await watched(net);
  for(const value of ["=8","=9"]) alice.edit((m:any)=>m.set(target,{"c:7:0":value}));
  await net.settle(()=>alice.status==="saved" && net.store.row.rev===3);
  await second.dismiss(newest.again);
  nothing(await reopen());
  // Hers was later. It is a conflict like any other, and not something that was written over her value.
  assert.equal(net.store.row.rev,4);
  assert.deepEqual(await stands(net,target,"c:5:0","c:7:0"),["=1","=9"]);
  assert.deepEqual(net.store.entries.at(-1).conflicts.map(({cell,lost,kept}:any)=>[cell,lost,kept]),[["c:7:0","=2","=9"]]);
  assert.deepEqual(got("c:5:0"),["=1"]);
});

test("what was written after a dismissed edit, and builds on it, is not lost",async t=>{
  const {net,second,target,newest,reopen}=await adopted(t,{sent:false,after:true}), {got}=await watched(net);
  await second.dismiss(newest.again);
  const b=await reopen();
  nothing(b);
  assert.equal(net.store.row.rev,2);
  assert.deepEqual(await stands(net,target,"c:5:0","c:6:0"),["=1","after"]);
  assert.deepEqual([got("c:5:0"),got("c:6:0")],[["=1"],["after"]]);
});

for(const tried of [false,true]) test("a new sheet that was added on top of a dismissed edit "+(tried?"is kept as a copy if nobody knows whether it was sent":"goes out without that edit"),async t=>{
  const {net,journal,first,second,target,newest,reopen}=await adopted(t,{sent:false,open:true}), {alice,got}=await watched(net), {rev}=net.store.row;
  first.edit((m:any)=>m.create("sheet",{attrs:{name:"Extra"}}).ops);
  await first.writing;
  first.stop();
  // Without a connection none of it would have been on its way.
  if(!tried) for(const [key,{tried:_,...row}] of journal.entries) journal.entries.set(key,row);
  await second.dismiss(newest.again);
  if(!tried) {
    nothing(await reopen());
    assert.deepEqual([net.store.row.rev,alice.view.list().map((n:any)=>n.attrs.name)],[rev+1,["Sales","Costs","Extra"]]);
  } else {
    second.stop();
    const b=net.join("bob",{journal});
    await net.settle(()=>b.status==="conflict");
    // Sent once more it could be there twice. So nothing goes out, and the copy has all of it.
    assert.deepEqual([b.reason,b.branch.entries.length,net.store.row.rev,alice.view.list().length],["dismissed",2,rev,2]);
  }
  assert.deepEqual([got("c:5:0"),await stands(net,target,"c:5:0")],[["=1"],["=1"]]);
});

test("what a third tab wrote with a queued edit in its copy is not lost when that edit is dismissed",async t=>{
  const {net,journal,second,target,newest,reopen}=await adopted(t,{sent:false}), third=unheard(net,journal);
  await net.settle(()=>third.synced && third.outbox.length===1 && third.outbox[0].fresh);
  third.edit((m:any)=>m.set(target,{"c:9:0":"aside"}));
  await third.writing;
  third.stop();
  const [dismissed,aside]=[...journal.entries.values()].slice(-2).map(({op})=>op.peer);
  assert.notEqual(dismissed,aside);
  const {got}=await watched(net);
  await second.dismiss(newest.again);
  const b=await reopen();
  nothing(b);
  assert.notEqual(b.status,"conflict");
  assert.deepEqual(await stands(net,target,"c:5:0","c:9:0"),["=1","aside"]);
  assert.deepEqual([got("c:5:0"),got("c:9:0")],[["=1"],["aside"]]);
});

for(const wrote of [false,true]) test("what was dismissed stays so after a visit that could send nothing"+(wrote?", and what somebody else wrote there meanwhile stays too":""),async t=>{
  const {net,journal,second,target,newest}=await adopted(t,{sent:false,cells:["c:5:0","c:7:0"],after:true}), {got}=await watched(net);
  await second.dismiss(newest.again);
  second.stop();
  const cells=["c:5:0","c:6:0","c:7:0"], {rev}=net.store.row;
  // The journal has only the rest of it before anything goes out.
  const b=unheard(net,journal), rest=()=>[...journal.entries.values()];
  await net.settle(()=>b.synced && rest().length===2 && rest().every(({was})=>was) && b.view.get(target).attrs["c:5:0"]==="=1");
  assert.ok(rest().every(({op})=>!new TextDecoder().decode(op.intent).includes("c:5:0")));
  assert.deepEqual(cells.map(cell=>b.view.get(target).attrs[cell]),["=1","after","=2"]);
  b.stop();
  const rows=journal.entries.size;
  assert.deepEqual([net.store.row.rev,await stands(net,target,...cells)],[rev,["=1",undefined,undefined]]);
  if(wrote) {
    const alice=net.join("alice");
    await net.settle(()=>alice.synced);
    alice.edit((m:any)=>m.set(target,{"c:5:0":"=9"}));
    await net.settle(()=>alice.status==="saved" && net.store.row.rev===rev+1);
    alice.stop();
  }
  const c=net.join("bob",{journal});
  await net.settle(()=>c.synced && !c.outbox.length && !c.unsaved && !journal.entries.size);
  nothing(c);
  if(!wrote) assert.equal(net.store.row.rev,rev+rows);
  assert.deepEqual(await stands(net,target,...cells),[wrote?"=9":"=1","after","=2"]);
  assert.deepEqual(got("c:5:0"),wrote?["=1","=9"]:["=1"]);
});

for(const when of ["before","after"]) test("nobody gets what was dismissed if the right to edit ends "+when+" the rest of the edit is ready",async t=>{
  const {net,journal,second,target,newest}=await adopted(t,{sent:false,cells:["c:5:0","c:7:0"],after:true}), {got}=await watched(net), {rev}=net.store.row;
  await second.dismiss(newest.again);
  second.stop();
  if(when==="after") {
    const b=unheard(net,journal);
    await net.settle(()=>b.synced && [...journal.entries.values()].every(({was})=>was));
    b.stop();
  }
  net.grant("bob","viewer");
  const c=net.join("bob",{journal});
  await net.settle(()=>c.synced && !journal.entries.size);
  assert.deepEqual([c.role,net.store.row.rev,await stands(net,target,"c:5:0","c:6:0","c:7:0")],["viewer",rev,["=1",undefined,undefined]]);
  assert.deepEqual([got("c:5:0"),got("c:6:0"),got("c:7:0")],[["=1"],[],[]]);
});

test("a dismissal counts only once the device can keep what is left",async t=>{
  const {net,journal,second,target,newest}=await adopted(t,{sent:false,cells:["c:5:0","c:7:0"]}), {rev}=net.store.row;
  await second.dismiss(newest.again);
  second.stop();
  journal.exchange=async()=>{ throw Error("full"); };
  const {got}=await watched(net), b=net.join("bob",{journal});
  await net.settle(()=>b.status==="conflict");
  // Nothing went out, and the copy has all of it.
  assert.deepEqual([b.reason,net.store.row.rev,b.branch.entries.length],["journal",rev,1]);
  // And it says which of that was dismissed. None of it is in the document there, so a saved copy lists it.
  const [{op,gone,fresh}]=b.branch.entries, said=JSON.parse(new TextDecoder().decode(op.intent));
  assert.deepEqual([(said.intents??[said]).map(({key,value}:any)=>[key,value]).sort(),gone,fresh],[[["c:5:0","=2"],["c:7:0","=2"]],[JSON.stringify([target,"c:5:0"])],false]);
  assert.deepEqual([got("c:5:0"),got("c:7:0")],[["=1"],[]]);
  assert.deepEqual(await stands(net,target,"c:5:0","c:7:0"),["=1",undefined]);
});

for(const cleaned of [false,true]) test("a tab that is still waiting does not bring back what was dismissed in another one"+(cleaned?", also once the journal has let go of it":""),async t=>{
  const {net,first,target,id,newest,journal,second,reopen}=await adopted(t,{sent:false,open:true}), {got}=await watched(net);
  await second.dismiss(newest.again);
  if(cleaned) { nothing(await reopen()); assert.equal(journal.entries.size,0); }
  assert.equal(first.outbox.length,1);
  first.socketEnd.close(1006);
  await net.settle(()=>first.synced && !first.outbox.length && !first.unsaved);
  assert.equal(net.store.row.rev,1);
  assert.deepEqual([await stands(net,target,"c:5:0"),first.view.get(target).attrs["c:5:0"],got("c:5:0")],[["=1"],"=1",["=1"]]);
  assert.equal(journal.entries.size,0);
  assert.equal(first.claims.size,1);
  assert.equal(await first.newer(id),undefined);
  nothing(first);
  // What it writes from here on has nothing of it either.
  first.edit((m:any)=>m.set(target,{"c:8:0":"later"}));
  await net.settle(()=>first.status==="saved" && net.store.row.rev===2);
  assert.deepEqual(got("c:5:0"),["=1"]);
});

test("a tab that goes on writing on top of what another one has replaced meanwhile loses nothing, and brings nothing back",async t=>{
  const {net,first,target,id,newest,journal,second,reopen}=await adopted(t,{sent:false,cells:["c:5:0","c:7:0"],after:true,open:true}), {got}=await watched(net);
  await second.dismiss(newest.again);
  nothing(await reopen());
  assert.deepEqual([net.store.row.rev,first.outbox.length],[3,2]);
  // It still has all of it, and writes over some. That is newer than what the other tab has sent.
  first.edit((m:any)=>m.set(target,{"c:6:0":"later","c:7:0":"=3"}));
  await first.writing;
  first.socketEnd.close(1006);
  await net.settle(()=>first.synced && !first.outbox.length && !first.unsaved && net.store.row.rev===4);
  await first.newer(id);
  nothing(first);
  const cells=["c:5:0","c:6:0","c:7:0"];
  assert.deepEqual([await stands(net,target,...cells),cells.map(cell=>first.view.get(target).attrs[cell])],[["=1","later","=3"],["=1","later","=3"]]);
  assert.deepEqual(got("c:5:0"),["=1"]);
});

test("a tab does not send an edit that could have been dismissed if nobody knows what became of it",async t=>{
  const {net,first,second,journal}=await adopted(t,{sent:false,open:true}), {got}=await watched(net), {rev}=net.store.row;
  second.stop();
  // The device has lost its rows, and its notes with them.
  await journal.clear();
  first.socketEnd.close(1006);
  await net.settle(()=>first.status==="conflict");
  assert.deepEqual([first.reason,first.branch.entries.length,net.store.row.rev,got("c:5:0")],["dismissed",1,rev,["=1"]]);
});

test("what was on its way already when it was dismissed is put right",async t=>{
  const {net,first,target,id,journal,deliver}=await underway(t);
  deliver();
  await net.settle(()=>first.synced && !first.outbox.length && !first.unsaved && net.store.row.rev===3);
  assert.deepEqual(await stands(net,target,"c:5:0"),["=1"]);
  await first.newer(id);
  nothing(first);
  assert.equal(journal.entries.size,0);
  assert.deepEqual(await everywhere(net,target,"c:5:0"),{then:["=1","=2","=1"],told:[]});
});

/** What puts a value right gets the highest numbers that it can, and editors get some right above these. Of two writes with the
    same time the one of the higher number stands. */
function closest(t:any) {
  const real=crypto.getRandomValues.bind(crypto);
  let n=0n;
  t.mock.method(crypto,"getRandomValues",(array:any)=>{
    if(!(array instanceof BigUint64Array)) return real(array);
    array[0]=(2n<<40n)-++n;
    return array;
  });
}
test("no editor gets a number that is for what puts a value right",async t=>{
  const real=crypto.getRandomValues.bind(crypto), low=[2n,1n<<20n,(1n<<40n)-1n,1n<<53n];
  t.mock.method(crypto,"getRandomValues",(array:any)=>{
    if(!(array instanceof BigUint64Array)) return real(array);
    array[0]=low.shift()??1n<<40n;
    return array;
  });
  const net=await open("jadawel"), alice=net.join("alice");
  t.after(()=>net.close());
  await net.settle(()=>alice.synced);
  assert.deepEqual([low.length,alice.model.peer],[0,2**40]);
});
for(const tried of [false,true]) for(const value of ["=9",null]) test("what puts a dismissed value right never goes over what somebody wrote since, if it "+(tried?"may have been":"was not")+" sent before"+(value===null?", also if they emptied the cell":""),async t=>{
  closest(t);
  const {net,first,target,id,journal,normal,deliver}=await underway(t), {alice}=await watched(net);
  // It is made as soon as the room has the dismissed value, and does not get there.
  first.open=(path:string,protocol:string)=>{
    if(!tried) net.down.add("bob");
    const end=normal(path,protocol), send=end.send.bind(end);
    let greeted=false;
    end.send=(data:Uint8Array)=>{ if(!greeted) send(data); greeted=true; };
    return end;
  };
  deliver();
  const waits=()=>[...journal.entries.values()].filter(({mends,arrived})=>mends && !arrived);
  await net.settle(()=>alice.rev===2 && waits().length===1 && !!waits()[0].tried===tried);
  assert.equal(net.store.row.rev,2);
  // Hers has the very time of the correction.
  alice.edit((m:any)=>m.set(target,{"c:5:0":value}));
  await net.settle(()=>alice.status==="saved" && net.store.row.rev===3);
  const time=(model:any,{peer,counter}:any)=>model.doc.exportJsonInIdSpan({peer:String(peer),counter,length:1})[0].lamport;
  const mine=waits()[0].op, hers=net.store.entries.at(-1);
  assert.deepEqual([time(alice.model,hers),hers.peer>mine.peer],[time(first.model,mine),true]);
  first.open=normal;
  net.online(first);
  first.socketEnd?.close(1006);
  await net.settle(()=>first.synced && !first.outbox.length && !first.unsaved && !waits().length);
  await first.newer(id);
  nothing(first);
  // Not for one revision. One that was sent before can still arrive, and the room does not take it.
  const {then,told}=await everywhere(net,target,"c:5:0");
  const now=value??undefined;
  assert.deepEqual(then,["=1","=2",now]);
  assert.deepEqual(told,[]);
  assert.deepEqual([first.view.get(target).attrs["c:5:0"],alice.view.get(target).attrs["c:5:0"]],[now,now]);
});

/** From here on the numbers for what puts a value right begin with `first`, unless that is taken already. */
function dice(t:any,first:bigint) {
  const real=crypto.getRandomValues.bind(crypto);
  let n=0n, again=false;
  t.mock.method(crypto,"getRandomValues",(array:any)=>{
    if(!(array instanceof BigUint64Array)) return real(array);
    array[0]=(++n<<40n)+(again?1000n+n:first);
    again=true;
    queueMicrotask(()=>{ again=false; });
    return array;
  });
}
/** What puts the value right is made, and the network holds it until `release`. */
async function correcting(all:any) {
  const {net,first,journal,normal,deliver}=all;
  first.open=(path:string,protocol:string)=>{
    const end=normal(path,protocol), send=end.send.bind(end);
    let greeted=false;
    end.send=(data:Uint8Array)=>{ if(!greeted) send(data); greeted=true; };
    return end;
  };
  deliver();
  const waits=()=>[...journal.entries.values()].filter(({mends,arrived})=>mends && !arrived);
  await net.settle(()=>net.store.row.rev===2 && waits().length===1 && waits()[0].tried);
  return {...all,correction:waits()[0].op,release:async()=>{
    first.open=normal;
    first.socketEnd.close(1006);
    await net.settle(()=>first.synced && !first.outbox.length && !first.unsaved && !waits().length);
  }};
}
for(const value of ["=9",null]) for(const sooner of [true,false]) test("what an older writer with a lower number "+(value?"wrote":"emptied")+" at the very time of a correction "+(sooner?"stays if it is there first":"is listed if it comes later"),async t=>{
  const all=await underway(t);
  dice(t,3n);
  const {net,first,target,id,correction,release}=await correcting(all), journal=new MemoryJournal();
  // Everything that page had seen is what the correction is made behind as well.
  const old:any=new Model(loro,{id:net.id,peer:2,bytes:net.store.blobs.get(0)});
  for(const {update} of net.store.entries) old.take(new Uint8Array(update));
  const [{counter,base,intent,update}]=old.set(target,{"c:5:0":value});
  await journal.add({op:{peer:2,counter,base,intent,update}});
  const time=(model:any,{peer,counter}:any)=>model.doc.exportJsonInIdSpan({peer:String(peer),counter,length:1})[0].lamport;
  assert.deepEqual([correction.peer,time(first.model,correction)],[3,time(old,{peer:2,counter})]);
  const write=async()=>{
    const alice=net.join("alice",{journal});
    await net.settle(()=>alice.status==="saved" && alice.rev===net.store.row.rev && !journal.entries.size);
  };
  for(const step of sooner?[write,release]:[release,write]) await step();
  await first.newer(id);
  nothing(first);
  const now=value??undefined;
  // The room decides, and nothing of this is ever lost without a word.
  assert.deepEqual(await everywhere(net,target,"c:5:0"),sooner?{then:["=1","=2",now],told:[]}:{then:["=1","=2","=1","=1"],told:[[value??"","=1"]]});
  for(const tab of net.sessions.filter((one:any)=>one.synced)) assert.equal(tab.view.get(target).attrs["c:5:0"],sooner?now:"=1");
});

for(const was of [undefined,"10"]) test("a version that is brought back stays while a correction from before is on its way, "+(was?"also if the cell had something else":"and the cell is empty as it was"),async t=>{
  const {net,first,target,id,second,release}=await correcting(await underway(t,was));
  second.stop();
  // That cell is all that differs. The room itself has the lowest number of all.
  const answer=await net.http("alice","/v1/live/"+net.id+"/restore",{id:crypto.randomUUID(),rev:0,expected:2});
  assert.deepEqual([answer.status,(await answer.json()).rev,net.store.entries.at(-1).peer],[200,3,1]);
  await release();
  await first.newer(id);
  nothing(first);
  assert.deepEqual(await everywhere(net,target,"c:5:0"),{then:["=1","=2",was],told:[]});
  assert.deepEqual([first.view.get(target).attrs["c:5:0"],await stands(net,target,"c:5:0")],[was,[was]]);
});

/** Two devices of one account each have to put a cell right, and take the same number for it. The `second` one has made
    its correction, `held`, and the network holds that. The first one comes with the first of the `journals`. */
async function colliding(t:any) {
  const net=await open("jadawel"), cells=["c:5:0","c:6:0"];
  t.after(()=>net.close());
  net.grant("bob","editor");
  const writer=net.join("bob");
  await net.settle(()=>writer.synced);
  const target=at(writer,"s1").id;
  for(const value of ["=1","=2"]) for(const cell of cells) {
    writer.edit((m:any)=>m.set(target,{[cell]:value}));
    await net.settle(()=>writer.status==="saved");
  }
  assert.equal(net.store.row.rev,4);
  // Each device knows of one of the last two that it was dismissed while it was on its way there.
  const journals=cells.map((cell,i)=>{
    const {id,peer,counter,update,offer}=net.store.entries[2+i], journal=new MemoryJournal();
    const from=writer.span({peer,counter,update:new Uint8Array(update)});
    journal.notes.set(id,{from,into:null,open:true,late:{base:decodeFrame(offer).body.base.vector,gone:[JSON.stringify([target,cell])],mends:[]}});
    return journal;
  });
  writer.stop();
  dice(t,5n);
  // This one has made its correction, and the network holds that.
  const second=unheard(net,journals[1]);
  await net.settle(()=>second.synced && second.outbox[0]?.sent);
  const held=second.outbox[0].op;
  assert.deepEqual([held.peer,net.store.row.rev,second.view.get(target).attrs[cells[1]]],[5,4,"=1"]);
  return {net,cells,target,journals,second,held};
}
/** As a version has left it that did not note yet what an edit is on top of, nor in a correction what it is about. */
function aged(journal:any) {
  for(const [key,{on:_,...row}] of [...journal.entries] as any) {
    const {mends,...intent}=JSON.parse(new TextDecoder().decode(row.op.intent));
    journal.entries.set(key,mends?{...row,op:{...row.op,intent:new TextEncoder().encode(JSON.stringify(intent))}}:row);
  }
}

for(const [later,closed,older] of [[null,false],[null,true],["=7",false],["=7",true],["=7",true,true]] as [string|null,boolean,boolean?][]) test("two devices of one account that take the same number put both cells right, "+(closed?"also if one of them was closed meanwhile":"while both are there")+(later?", and what was written on top goes on top of its own":"")+(older?", also if an older version has left it":""),async t=>{
  const {net,cells,target,journals,second,held}=await colliding(t);
  if(later) {
    second.edit((m:any)=>m.set(target,{[cells[1]]:later}));
    await net.settle(()=>!second.unsaved && second.outbox.length===2);
  }
  const revs=later?7:6;
  if(closed) second.stop();
  if(older) {
    assert.deepEqual([...journals[1].entries.values()].map(({on}:any)=>on),[undefined,["5:"+held.counter]]);
    aged(journals[1]);
  }
  second.open=(path:string,protocol:string)=>second.socketEnd=net.open("bob",path,protocol);
  const first=net.join("bob",{journal:journals[0]});
  await net.settle(()=>first.synced && !first.outbox.length && net.store.row.rev>=5);
  // The very same number, for the other cell.
  const sent=net.store.entries[4];
  assert.deepEqual([sent.id,sent.peer,sent.counter],[held.op_id,5,held.counter]);
  assert.notDeepEqual(new Uint8Array(sent.update),held.update);
  const last=closed?net.join("bob",{journal:journals[1]}):second;
  await net.settle(()=>net.store.row.rev===revs && [first,last].every(tab=>tab.status==="saved" && tab.rev===revs));
  for(const tab of [first,last]) {
    nothing(tab);
    assert.deepEqual(cells.map(cell=>tab.view.get(target).attrs[cell]),["=1",later??"=1"]);
  }
  const mine=net.store.entries[5];
  assert.notEqual(mine.peer,5);
  if(later) {
    // Its history names the correction that was written anew, and not what the other device has under that number.
    const base=new Map<string,number>(last.vectorOf(decodeFrame(net.store.entries[6].offer).body.base.vector));
    assert.deepEqual([base.get(String(mine.peer))!>mine.counter,base.has("5")],[true,false]);
  }
  assert.deepEqual(await stands(net,target,...cells),["=1",later??"=1"]);
  assert.deepEqual(await everywhere(net,target,cells[1]),{then:[undefined,"=1","=1","=2","=2","=1",...later?[later]:[]],told:[]});
  // And only once.
  last.stop();
  const next=net.join("bob",{journal:journals[1]});
  await net.settle(()=>next.status==="saved" && next.rev===revs);
  nothing(next);
  assert.equal(net.store.row.rev,revs);
});

for(const between of [false,true]) test("an edit of an older version that was written after the correction of the other device stays on top of that one"+(between?", also if the tab that found that out is gone before it goes out":""),async t=>{
  const {net,cells,target,journals,second}=await colliding(t), writer=2**41+9;
  second.stop();
  const first=net.join("bob",{journal:journals[0]});
  await net.settle(()=>first.status==="saved" && net.store.row.rev===5);
  // Another tab of the second device had read the document by then. Both wait in one journal.
  const tab:any=new Model(loro,{id:net.id,peer:writer,bytes:net.store.blobs.get(0)});
  for(const {update} of net.store.entries) tab.take(new Uint8Array(update));
  const [{counter,base,intent,update}]=tab.set(target,{[cells[1]]:"=7"});
  await journals[1].add({op:{peer:writer,counter,base,intent,update}});
  aged(journals[1]);
  if(between) {
    const found=unheard(net,journals[1]);
    await net.settle(()=>found.synced && found.outbox[0]?.sent);
    found.stop();
    // The correction has another number by now, so nothing else shows any more whose the other one was.
    const rows=[...journals[1].entries.values()] as any[], [put,kept]=[rows.find(({mends})=>mends),rows.find(({mends})=>!mends)];
    assert.notEqual(put.op.peer,5);
    assert.deepEqual([kept.on,kept.sure,new Uint8Array(kept.op.update)],[undefined,{on:[],off:["5:"+net.store.entries[4].counter]},update]);
  }
  const last=net.join("bob",{journal:journals[1]});
  await net.settle(()=>net.store.row.rev===7 && [first,last].every(tab=>tab.status==="saved" && tab.rev===7));
  nothing(last);
  const sent=net.store.entries.find((one:any)=>one.peer===writer);
  assert.deepEqual(new Uint8Array(sent.update),update);
  assert.ok(last.vectorOf(decodeFrame(sent.offer).body.base.vector).has("5"));
  assert.deepEqual(await stands(net,target,...cells),["=1","=7"]);
});

test("an edit of an older version stays as a copy if nothing shows whose correction it was written on top of",async t=>{
  const {net,cells,target,journals,second,held}=await colliding(t), alice=net.join("alice");
  await net.settle(()=>alice.synced);
  // That is next to either correction, and the edit is then on top of both it and the number 5.
  alice.edit((m:any)=>m.set(target,{"c:8:0":"other"}));
  await net.settle(()=>alice.status==="saved" && net.store.row.rev===5 && second.rev===5);
  alice.stop();
  second.edit((m:any)=>m.set(target,{[cells[1]]:"=7"}));
  await net.settle(()=>!second.unsaved && second.outbox.length===2);
  const mine=second.outbox[1].op.update;
  second.stop();
  aged(journals[1]);
  const first=net.join("bob",{journal:journals[0]});
  await net.settle(()=>first.status==="saved" && net.store.row.rev===6);
  const {peer,counter}=net.store.entries[5];
  assert.deepEqual([peer,counter],[5,held.counter]);
  const last=net.join("bob",{journal:journals[1]});
  await net.settle(()=>last.status==="conflict");
  // Nothing of it went out, and the copy has the edit as it was written.
  assert.deepEqual([last.reason,net.store.row.rev],["dismissed",6]);
  assert.ok(last.branch.entries.some(({op}:any)=>op && Buffer.from(op.update).equals(Buffer.from(mine))));
  assert.deepEqual(await stands(net,target,...cells),["=1","=2"]);
});

/** Somebody writes that on top of all that the room has, by a writer with this number. A number belongs to one account:
    what another device has taken of this one is of the same person. */
async function taking(net:any,who:string,peer:number,target:string,cell:string) {
  const model:any=new Model(loro,{id:net.id,peer,bytes:net.store.blobs.get(0)}), journal=new MemoryJournal(), rev=net.store.row.rev+1;
  for(const {update} of net.store.entries) model.take(new Uint8Array(update));
  const [{counter,base,intent,update}]=model.set(target,{[cell]:"other"});
  await journal.add({op:{peer,counter,base,intent,update}});
  const tab=net.join(who,{journal});
  await net.settle(()=>tab.status==="saved" && tab.rev===rev && !journal.entries.size);
  tab.stop();
  return counter;
}

test("an edit of an older version stays as a copy if something that it was written on top of is missing",async t=>{
  const {net,cells,target,journals,second,held}=await colliding(t), writer=2**41+9, [,journal]=journals;
  second.stop();
  const first=net.join("bob",{journal:journals[0]});
  await net.settle(()=>first.status==="saved" && net.store.row.rev===5);
  const tab:any=new Model(loro,{id:net.id,peer:writer,bytes:net.store.blobs.get(0)});
  for(const {update} of net.store.entries) tab.take(new Uint8Array(update));
  const [before]=tab.set(target,{"c:8:0":"gone"}), [{counter,base,intent,update}]=tab.set(target,{[cells[1]]:"=7"});
  // The correction of this device has another number by now, and is done. What came before the edit was dismissed.
  journal.entries.clear();
  const {peer,counter:at,update:put}=net.store.entries[3];
  journal.notes.set(held.op_id,{from:second.span(held),into:second.span({peer,counter:at,update:new Uint8Array(put)}),twin:true});
  journal.notes.set(await opId(net.id,writer,before.counter),{from:second.span({peer:writer,counter:before.counter,update:before.update}),into:null});
  await journal.add({op:{peer:writer,counter,base,intent,update}});
  const last=net.join("bob",{journal});
  await net.settle(()=>last.status==="conflict");
  // That it does not fit to what is here does not make it an edit on top of our own correction.
  assert.deepEqual([last.reason,net.store.row.rev],["dismissed",5]);
  assert.ok(last.branch.entries.some(({op}:any)=>op && Buffer.from(op.update).equals(Buffer.from(update))));
  assert.ok(!net.store.entries.some((one:any)=>one.peer===writer));
  assert.deepEqual(await stands(net,target,...cells),["=1","=2"]);
});

for(const left of ["older","between","this"]) test("an edit stays on top of two own corrections whose numbers are taken one after the other, "+({older:"also if an older version has left it",between:"also if a version in between has noted only the first one",this:"and its row goes on naming all of them"} as any)[left],async t=>{
  const net=await open("jadawel"), cells=["c:5:0","c:6:0"], edit="c:7:0", journal=new MemoryJournal();
  t.after(()=>net.close());
  net.grant("bob","editor");
  const writer=net.join("bob");
  await net.settle(()=>writer.synced);
  const target=at(writer,"s1").id;
  for(const value of ["=1","=2"]) for(const cell of cells) {
    writer.edit((m:any)=>m.set(target,{[cell]:value}));
    await net.settle(()=>writer.status==="saved");
  }
  writer.stop();
  for(const [i,cell] of cells.entries()) {
    const {id,peer,counter,update,offer}=net.store.entries[2+i], from=writer.span({peer,counter,update:new Uint8Array(update)});
    journal.notes.set(id,{from,into:null,open:true,late:{base:decodeFrame(offer).body.base.vector,gone:[JSON.stringify([target,cell])],mends:[]}});
  }
  const second=unheard(net,journal);
  await net.settle(()=>second.synced && second.outbox.length===2 && second.outbox[0].sent);
  const own=second.outbox.map(({op}:any)=>op);
  second.edit((m:any)=>m.set(target,{[edit]:"=7"}));
  await net.settle(()=>!second.unsaved && second.outbox.length===3);
  second.stop();
  const all=left==="this", names=own.map(({peer,counter}:any)=>peer+":"+counter);
  if(!all) aged(journal);
  const written=()=>([...journal.entries.values()] as any[]).find(({mends})=>!mends);
  assert.deepEqual(written().on,all?names:undefined);
  // First the number of one of them is taken. It goes by what the edit itself shows, and nothing goes out yet.
  await taking(net,"alice",2**41+21,target,"c:8:0");
  assert.equal(await taking(net,"bob",own[0].peer,target,"c:9:0"),own[0].counter);
  const found=unheard(net,journal);
  await net.settle(()=>found.status==="conflict" || found.synced && found.outbox.length===3 && found.outbox[0].sent);
  // Each on a line of its own, for a report names only the line.
  assert.notEqual(found.reason,"foreign_client_id");
  assert.notEqual(found.reason,"dismissed");
  assert.notEqual(found.status,"conflict");
  const anew=found.outbox[0].op;
  found.stop();
  assert.notEqual(anew.peer,own[0].peer);
  // Only this one was asked about, so nothing is said about the other one, unless the edit has named both from the start.
  const now=anew.peer+":"+anew.counter, {on,sure,whole,was}=written();
  assert.deepEqual([on,sure,whole,was.length],all?[[names[1],now],undefined,true,1]:[undefined,{on:[now],off:[]},undefined,1]);
  // That version has put it where otherwise all of them are named.
  if(left==="between") for(const [key,{sure,...row}] of [...journal.entries] as any) if(sure) journal.entries.set(key,{...row,on:sure.on});
  // Then that of the other one.
  assert.equal(await taking(net,"bob",own[1].peer,target,"c:9:1"),own[1].counter);
  const last=net.join("bob",{journal});
  await net.settle(()=>last.status==="conflict" || last.status==="saved" && net.store.row.rev===10 && last.rev===10);
  assert.notEqual(last.status,"conflict");
  nothing(last);
  const base=new Map<string,number>(last.vectorOf(decodeFrame(net.store.entries[9].offer).body.base.vector));
  assert.deepEqual([base.has(String(anew.peer)),...own.map(({peer}:any)=>base.has(String(peer)))],[true,false,false]);
  assert.deepEqual(await stands(net,target,...cells,edit,"c:9:0","c:9:1"),["=1","=1","=7","other","other"]);
});

test("only what says that it was written on top of our own correction leaves what another device has under its number",async t=>{
  const net=await open("jadawel"), cell="c:5:0", journal=new MemoryJournal();
  t.after(()=>net.close());
  net.grant("bob","editor");
  const writer=net.join("bob");
  await net.settle(()=>writer.synced);
  const target=at(writer,"s1").id;
  writer.edit((m:any)=>m.set(target,{[cell]:"=1"}));
  await net.settle(()=>writer.status==="saved");
  const {id,peer,counter,update}=net.store.entries[0], from=writer.span({peer,counter,update:new Uint8Array(update)});
  // This device had taken the same number once, and that was written anew.
  journal.notes.set(id,{from,into:null,twin:true});
  const b=unheard(net,journal);
  await net.settle(()=>b.synced);
  b.edit((m:any)=>m.set(target,{[cell]:"=2"}));
  await net.settle(()=>b.outbox[0]?.sent);
  const [item]=b.outbox;
  Object.assign(item,{sent:false,tried:false});
  for(const on of [undefined,[peer+":"+counter]]) {
    if(on) item.on=on;
    const {sealed,wait,changes,turned}=await b.replan(await journal.list(),journal.notes), {op}=turned.get(item);
    assert.deepEqual([sealed,wait,changes.length,op===item.op],[null,false,on?1:0,!on]);
    assert.equal(b.vectorOf(op.base.vector).has(String(peer)),!on);
  }
});

for(const since of [null,"=9"]) test("a correction that an older version has left on the device names whose writes it is about before it goes out, "+(since?"and is not taken over what was written since":"and is taken once"),async t=>{
  const {net,first,target,journal,second}=await correcting(await underway(t)), {alice}=await watched(net);
  first.stop(); second.stop();
  const [[key,row]]=[...journal.entries].filter(([,{mends,arrived}]:any)=>mends && !arrived) as any;
  const read=(intent:any)=>JSON.parse(new TextDecoder().decode(intent)), {mends,...before}=read(row.op.intent);
  assert.deepEqual(mends,row.mends);
  journal.entries.set(key,{...row,op:{...row.op,intent:new TextEncoder().encode(JSON.stringify(before))}});
  if(since) {
    await net.settle(()=>alice.synced && alice.rev===2);
    alice.edit((m:any)=>m.set(target,{"c:5:0":since}));
    await net.settle(()=>alice.status==="saved" && net.store.row.rev===3);
  }
  const b=net.join("bob",{journal}), asked:any[]=[], open=b.open;
  b.open=(path:string,protocol:string)=>{
    const end=open(path,protocol), send=end.send.bind(end);
    end.send=(data:Uint8Array)=>{ const frame:any=decodeFrame(data); if(frame.kind==="offer") asked.push(read(frame.body.intent)); send(data); };
    return end;
  };
  await net.settle(()=>b.status==="saved" && !b.outbox.length && !b.unsaved && net.store.row.rev===3);
  nothing(b);
  for(const one of asked) assert.deepEqual(one,{...before,mends});
  if(!since) assert.deepEqual([net.store.entries[2].id,read(decodeFrame(net.store.entries[2].offer).body.intent)],[row.op.op_id,{...before,mends}]);
  assert.deepEqual(await stands(net,target,"c:5:0"),[since??"=1"]);
  assert.deepEqual(await everywhere(net,target,"c:5:0"),{then:["=1","=2",since??"=1"],told:[]});
});

for(const refused of [true,false]) test("of 32 values one after the other none but the last one counts, "+(refused?"also if it was refused, ":"")+"whatever order the journal has them in",async t=>{
  const net=await open("jadawel"), cell="c:5:0", id=crypto.randomUUID(), journal=new MemoryJournal();
  t.after(()=>net.close());
  net.grant("bob","editor");
  const {got}=await watched(net), first=unheard(net,journal), claims:any[]=[];
  await net.settle(()=>first.synced);
  const target=at(first,"s1").id;
  // As the page writes them: each names the undoing and the 15 before it.
  for(let n=1;n<=32;n++) {
    const claim={...claimed("="+n,id),target,cell,over:[id,...claims.slice(-15).map(({again})=>again)]};
    claims.push(claim);
    for(const op of first.edit((m:any)=>m.set(target,{[cell]:"="+n}))) op.over=[claim];
  }
  await first.writing;
  first.stop();
  const rows=[...journal.entries.values()].map(row=>structuredClone(row)), newest=claims[31];
  assert.equal(rows.length,32);
  assert.ok(!newest.over.includes(claims[0].again));
  if(refused) rows[31].over=[{...newest,refused:"size"}];
  // This device has the last ones, and the others came back from the server's copy behind them.
  const split=()=>new Map([...rows.slice(16),...rows.slice(0,16)].map((row,i)=>[17+i,structuredClone(row)]));
  // A tab that knows only of the first one goes on with the last one, or has nothing left to ask for.
  const alone=new MemoryJournal();
  alone.entries.set(1,structuredClone(rows[0]));
  const other=unheard(net,alone);
  await net.settle(()=>other.synced && other.claims.size===1 && !other.asking);
  alone.entries=split();
  const found=await other.newer(id);
  assert.deepEqual([found?.again,other.claims.size],refused?[undefined,0]:[newest.again,1]);
  other.stop();

  journal.entries=split();
  const b=unheard(net,journal);
  await net.settle(()=>b.synced && !b.asking && b.outbox.length===32);
  assert.deepEqual([[...b.claims.values()].map(({again}:any)=>again),[...b.refused.keys()]],refused?[[],[newest.again]]:[[newest.again],[]]);
  if(!refused) await b.refuse(id,"size");
  assert.deepEqual([b.claims.size,[...b.refused.keys()]],[0,[newest.again]]);
  await b.dismiss(newest.again);
  b.stop();
  for(let visit=0;visit<2;visit++) {
    const next=net.join("bob",{journal});
    await net.settle(()=>next.synced && !next.outbox.length && !next.unsaved);
    nothing(next);
    assert.ok(!next.events.some((event:any)=>event.kind==="claims"));
    next.stop();
  }
  // None of them ever left the device.
  assert.deepEqual([net.store.row.rev,got(cell),await stands(net,target,cell)],[0,[],[undefined]]);
});

test("what puts a dismissed value right is over once the room has it, also if the server's copy of the journal cannot be changed",async t=>{
  const {net,first,target,id,journal,second,deliver}=await underway(t);
  let away=true;
  Object.assign(journal,{erase:async(key:number,value:any)=>{ if(away) throw Error("503"); await journal.remove(key,value); }});
  deliver();
  await net.settle(()=>first.synced && !first.outbox.length && !first.unsaved && net.store.row.rev===3);
  await first.newer(id);
  // The rows stay until the copy has let go of them, and say that nothing waits in them.
  const rows=[...journal.entries.values()];
  assert.ok(rows.some(({mends})=>mends) && rows.every(({arrived,over})=>arrived && over.length===0));
  first.stop(); second.stop();
  away=false;
  const b=net.join("bob",{journal});
  await net.settle(()=>b.synced && !journal.entries.size);
  nothing(b);
  assert.equal(net.store.row.rev,3);
  assert.deepEqual((await everywhere(net,target,"c:5:0")).then,["=1","=2","=1"]);
});

test("what a tab writes on top of an edit that was dismissed and cleaned up goes out without it, also if that tab is closed first",async t=>{
  const {net,first,target,newest,journal,second,reopen}=await adopted(t,{sent:false,open:true}), {got}=await watched(net), {rev}=net.store.row;
  await second.dismiss(newest.again);
  nothing(await reopen());
  assert.equal(journal.entries.size,0);
  // This one is offline and has heard of none of that.
  net.offline(first);
  await net.settle(()=>!first.synced);
  first.edit((m:any)=>m.set(target,{"c:9:0":"on top"}));
  await first.writing;
  first.stop();
  net.online(first);
  assert.equal(journal.entries.size,1);
  const b=net.join("bob",{journal});
  await net.settle(()=>b.synced && !b.outbox.length && !journal.entries.size);
  nothing(b);
  assert.deepEqual([net.store.row.rev,await stands(net,target,"c:5:0","c:9:0")],[rev+1,["=1","on top"]]);
  assert.deepEqual([got("c:5:0"),await everywhere(net,target,"c:5:0")],[["=1"],{then:["=1","=1"],told:[]}]);
});

test("edits of two tabs that came back in another order go out in the one in which they were written",async t=>{
  const net=await open("jadawel");
  t.after(()=>net.close());
  net.grant("bob","editor");
  const journal=new MemoryJournal(), first=unheard(net,journal);
  await net.settle(()=>first.synced);
  const target=at(first,"s1").id, cells=["c:5:0","c:6:0","c:7:0"];
  for(const cell of cells.slice(0,2)) first.edit((m:any)=>m.set(target,{[cell]:"first"}));
  await first.writing;
  const second=unheard(net,journal);
  await net.settle(()=>second.synced && second.outbox.length===2 && second.outbox.every(({fresh}:any)=>fresh));
  second.edit((m:any)=>m.set(target,{"c:5:0":"second","c:7:0":"second"}));
  await second.writing;
  first.stop(); second.stop();
  // As if only the last one was left here, and the server's copy had the others.
  const [one,two,three]=journal.entries.values();
  assert.notEqual(one.op.peer,three.op.peer);
  journal.entries=new Map([[3,three],[4,two],[5,one]]);
  const b=net.join("bob",{journal});
  await net.settle(()=>b.status==="conflict" || b.synced && !b.outbox.length && net.store.row.rev===3);
  nothing(b);
  assert.deepEqual(net.store.entries.map(({id})=>id),[one,two,three].map(({op})=>op.op_id));
  assert.deepEqual(await stands(net,target,...cells),["second","first","second"]);
  assert.deepEqual(await everywhere(net,target,"c:5:0"),{then:["first","first","second"],told:[]});
});

test("an older value that came back behind a newer one is not asked for instead of it",async t=>{
  const {net,journal,second,older,id,newest,copy:[one,two]}=await adopted(t,{sent:true});
  second.stop();
  // To refuse the newer one has settled the older one here. This device lost its rows before it noted that, and
  // the server's copy had both, as they were.
  assert.deepEqual([...journal.entries.keys()],[2]);
  assert.deepEqual([one,two].map(({over})=>over.map((claim:any)=>[claim.again,claim.refused])),[[[older.again,undefined]],[[newest.again,undefined]]]);
  journal.entries=new Map([[2,two],[3,one]]);
  const b=net.join("bob",{journal});
  await net.settle(()=>b.synced && !b.outbox.length);
  assert.deepEqual([b.claims.get(id).again,b.claims.size,b.refused.size],[newest.again,1,0]);
});

test("a copy of the journal on the server does not bring back what was dismissed",async t=>{
  const {journal,second,newest,reopen}=await adopted(t,{sent:true}), asked:string[]=[];
  let away=true;
  Object.assign(journal,{erase:async(key:number,{op}:any)=>{ asked.push(op.op_id); if(away) throw Error("503"); await journal.remove(key); }});
  const {op:{op_id}}=journal.entries.get(2);
  // The server does not answer. The row stays, says that it is over, and keeps the copy from being used.
  await second.dismiss(newest.again);
  assert.deepEqual([second.status,[...journal.entries.values()].map(({arrived,over,gone})=>[arrived,over.length,gone.length])],["saved",[[true,0,1]]]);
  away=false;
  const b=await reopen();
  // The page does not wait for that.
  await new Promise(resolve=>setTimeout(resolve,20));
  nothing(b);
  assert.deepEqual(asked,[op_id,op_id]);
});

for(const how of ["one after the other","at once"]) test("what two tabs dismiss of one edit is out, "+how,async t=>{
  const net=await open("jadawel");
  t.after(()=>net.close());
  net.grant("bob","editor");
  const journal=new MemoryJournal(), first=net.join("bob",{journal});
  await net.settle();
  const target=at(first,"s1").id, [one,two,three]=["c:5:0","c:7:0","c:8:0"].map(cell=>({...claimed("=1"),target,cell}));
  for(const op of first.edit((m:any)=>m.set(target,{"c:5:0":"=1","c:7:0":"=1","c:8:0":"=1"}))) op.over=[one,two,three];
  await net.settle(()=>first.status==="local" && !first.outbox.length);
  for(const {id} of [one,two,three]) await first.refuse(id,"changed");
  const second=net.join("bob",{journal}), names=()=>[...journal.entries.values()].map(({over})=>over.map((item:any)=>item.again));
  await net.settle(()=>second.synced && second.refused.size===3);
  // The second one goes by what the journal said before the first one wrote.
  if(how==="at once") {
    const list=journal.list.bind(journal), before=await list();
    await first.dismiss(one.again);
    journal.list=async()=>before;
    await second.dismiss(two.again);
    journal.list=list;
  } else {
    await first.dismiss(one.again);
    await second.dismiss(two.again);
  }
  assert.deepEqual(names(),[[three.again]]);
  // The second tab still shows the one that the first has dismissed. To ask for it again changes nothing else.
  await second.askAgain(one.again);
  assert.deepEqual([second.claims.size,[...second.refused.keys()],second.owed.map(({over}:any)=>over.map((item:any)=>item.again)),names()],[0,[three.again],[[three.again]],[[three.again]]]);
  await first.dismiss(three.again);
  assert.deepEqual(names(),[]);
  first.stop(); second.stop();
  const b=net.join("bob",{journal});
  await net.settle(()=>b.synced);
  nothing(b);
});

test("what one tab decides about a part of an edit does not undo what another one has decided about the rest",async t=>{
  const net=await open("jadawel");
  t.after(()=>net.close());
  net.grant("bob","editor");
  const journal=new MemoryJournal(), first=net.join("bob",{journal});
  await net.settle();
  const target=at(first,"s1").id, [one,two,three]=["c:5:0","c:7:0","c:8:0"].map(cell=>({...claimed("=1"),target,cell}));
  for(const op of first.edit((m:any)=>m.set(target,{"c:5:0":"=1","c:7:0":"=1","c:8:0":"=1"}))) op.over=[one,two,three];
  await net.settle(()=>first.status==="local" && !first.outbox.length);
  for(const {id} of [one,two]) await first.refuse(id,"size");
  const second=net.join("bob",{journal}), says=()=>[...journal.entries.values()].map(({over})=>over.map((item:any)=>[item.again,item.refused]));
  await net.settle(()=>second.synced && second.refused.size===2);
  // The first one asks again, and the room does not answer. The second one still has it as refused.
  await first.askAgain(one.again);
  await second.dismiss(two.again);
  assert.deepEqual(says(),[[[one.again,undefined],[three.again,undefined]]]);
  // Nor does the first one know what the second one hears of the last one.
  await second.refuse(three.id,"changed");
  await first.settleClaim(one.id);
  assert.deepEqual(says(),[[[three.again,"changed"]]]);
  first.stop(); second.stop();
  const b=net.join("bob",{journal});
  await net.settle(()=>b.synced);
  assert.deepEqual([b.claims.size,[...b.refused.keys()]],[0,[three.again]]);
});

test("a tab that only now hears that the room has its edit keeps what another one has noted of it",async t=>{
  const {net,first,newest,journal}=await adopted(t,{sent:false,open:true});
  first.socketEnd.close(1006);
  const noted=()=>[...journal.entries.values()].find(({arrived,over})=>arrived && over?.some((one:any)=>one.again===newest.again));
  await net.settle(()=>first.synced && !first.outbox.length && !first.unsaved && net.store.row.rev===2 && !!noted());
  const row=noted();
  assert.deepEqual([row.arrived,row.over.map((one:any)=>[one.again,one.refused])],[true,[[newest.again,"size"]]]);
});

for(const end of ["downgrade","reduced","gone"]) test("what another tab has left is counted and handed over when the right ends, "+end,async t=>{
  const net=await open("nosos");
  t.after(()=>net.close());
  net.grant("bob","editor");
  const journal=new MemoryJournal(), lapsed=async()=>end==="gone"?"":end, first=net.join("bob",{journal,...end!=="downgrade" && {lapsed}});
  await net.settle(()=>first.status==="saved");
  // The first tab knows nothing of what the second one does, and that one is closed by now.
  const second=net.join("bob",{journal}), claim=claimed("=1"), write=(text:string,over?:any[])=>{ for(const op of second.edit((m:any)=>m.edit(at(second,"p1").id,text))) if(over) op.over=over; };
  await net.settle(()=>second.synced);
  write("One",[claim]);
  await net.settle(()=>second.status==="local" && !second.outbox.length);
  await second.refuse(claim.id,"changed");
  net.offline(second);
  await net.settle(()=>second.status==="offline");
  write("Two");
  await second.note({kind:"comment",text:"still allowed",anchor:{target:at(second,"p1").id,start:0,end:1}});
  await second.writing;
  second.stop();
  net.online(second);
  assert.deepEqual([first.outbox.length,first.refused.size,journal.entries.size],[0,0,3]);
  // What somebody else has left there is not counted as theirs.
  await journal.add({actor:"somebody",note:{id:crypto.randomUUID(),text:"not hers"}});
  if(end==="downgrade") {
    net.grant("bob","commenter");
    first.socketEnd.close(4001);
    await net.settle(()=>first.synced && first.role==="commenter");
  } else {
    first.revoke();
    await net.settle(()=>first.events.some((e:any)=>e.kind==="ended"));
  }
  const all=first.events.filter((e:any)=>e.kind===(end==="downgrade"?"unsent":"ended"));
  assert.deepEqual(all.map(({count,lost,open,notes}:any)=>[count??lost,open,notes.map(({note}:any)=>note.text)]),[end==="gone"?[3,true,[]]:[2,true,["still allowed"]]]);
  assert.equal(journal.entries.size,0);
});

function delayWrite(journal:MemoryJournal) {
  const started=Promise.withResolvers<void>(), release=Promise.withResolvers<void>();
  const add=journal.add.bind(journal);
  journal.add=async item=>{ started.resolve(); await release.promise; return add(item); };
  return {started:started.promise,finish:release.resolve};
}

test("a second wake promotes an editor while the full room reconnect is still saving",async t=>{
  const net=await open("nosos");
  t.after(()=>net.close());
  net.grant("bob","editor");
  const a=net.join("alice"), b=net.join("bob",{later:()=>{}}); // Drive both retries with wake.
  await net.settle();
  net.offline(b);
  await net.settle(()=>b.status==="offline");
  const [seat]=await fillSeats(net,99);
  b.edit((m:any)=>m.edit(at(b,"p1").id,"Already queued"));
  await b.writing;
  const write=delayWrite(b.journal);
  b.edit((m:any)=>m.edit(at(b,"p2").id,"Still saving"));
  await write.started;
  net.online(b);
  const waiting=b.wake();
  await t.waitFor(()=>assert.ok(b.waiting && !b.model));
  seat.close();
  await b.wake();
  await t.waitFor(()=>assert.ok(b.synced && b.role==="editor"));
  write.finish();
  await waiting;
  await converged(net,a,b);
  assert.equal(at(b,"p1").text,"Already queued");
  assert.equal(at(b,"p2").text,"Still saving");
  assert.equal(net.store.row.rev,2);
  assert.equal(b.journal.entries.size,0);
});

class RecoveryJournal extends MemoryJournal {
  branches=new Map<string,any>();
  async sealBranch(branch:any) {
    if(this.fail) throw Error("full");
    this.branches.set(branch.branchId,structuredClone(branch));
    for(const {key} of branch.entries) this.entries.delete(key);
  }
  async listBranches(){ return [...this.branches.values()]; }
  async deleteBranch(id:string){ this.branches.delete(id); }
}

for(const how of ["queued","writing","reset"]) test("conflict isolates pending edits: "+how,async t=>{
  const net=await open("nosos");
  t.after(()=>net.close());
  const journal=new RecoveryJournal(), a=net.join("alice",{journal,later:()=>{}});
  await net.settle();
  // Hold offers on the device. The socket can still deliver a reset.
  a.synced=false;
  a.edit((m:any)=>m.edit(at(a,"p1").id,"Already kept"));
  await a.writing;
  const write=delayWrite(journal);
  a.edit((m:any)=>m.edit(at(a,"p2").id,"In flight"));
  if(how!=="queued") await write.started;
  const server=new Outbound(net.id,undefined,a.inbound.seq);
  const reason=how==="reset"?"reset":"need_base";
  const sealing=how==="reset"?a.receive(server.frame("reset",{reason,current_epoch:1,checkpoint_id:crypto.randomUUID(),floor_lsn:0})):a.sealConflict(reason);
  await t.waitFor(()=>assert.equal(a.status,"conflict"));
  assert.equal(a.over,false);
  assert.throws(()=>a.edit(()=>[]),/denied/);
  await assert.rejects(a.note({kind:"reply",text:"too late"}),/denied/);
  write.finish();
  await sealing;
  assert.equal(a.over,true);
  assert.equal(journal.entries.size,0);
  assert.equal(a.outbox.length,0);
  const [branch]=await journal.listBranches();
  assert.deepEqual(a.events.at(-1),{kind:"status",value:"conflict",reason,branch});
  assert.equal(branch.baseRev,0);
  assert.deepEqual(branch.baseDigest,await sha256(net.store.blobs.get(0)!));
  assert.equal(branch.entries.length,2);
  const copy=new Model(loro,{id:net.id,peer:7,bytes:branch.snapshotBytes});
  assert.equal(at({view:copy.outline},"p1").text,"Already kept");
  assert.equal(at({view:copy.outline},"p2").text,"In flight");
  if(how==="reset") assert.equal(a.model,null);
  const again=net.join("alice",{journal});
  await net.settle();
  assert.equal(again.events.at(-1).branch.branchId,branch.branchId);
  assert.equal(net.store.row.rev,0);
  await again.clearBranch(branch.branchId);
  assert.deepEqual(await journal.listBranches(),[]);
});

for(const sealed of [false,true]) test("a different editor cannot recover or publish another actor's "+(sealed?"branch":"outbox"),async t=>{
  const net=await open("nosos");
  t.after(()=>net.close());
  net.grant("bob","editor");
  const journal=new RecoveryJournal(), a=net.join("alice",{journal,later:()=>{}});
  await net.settle();
  net.offline(a);
  await net.settle(()=>a.status==="offline");
  a.edit((m:any)=>m.edit(at(a,"p1").id,"Private draft"));
  await a.writing;
  if(sealed) await a.sealConflict("need_base");
  a.stop();
  const b=net.join("bob",{journal});
  await net.settle(()=>b.status==="saved" || b.status==="conflict");
  assert.equal(b.status,"saved");
  assert.equal(at(b,"p1").text,"First paragraph");
  assert.equal(net.store.row.rev,0);
  assert.equal(sealed?journal.branches.size:journal.entries.size,1);
  net.online(a);
  const again=net.join("alice",{journal});
  await net.settle(()=>again.status===(sealed?"conflict":"saved"));
  if(sealed) again.openBranch();
  assert.equal(at(again,"p1").text,"Private draft");
});

test("a failed seal retains the last committed edit and freezes the unsaved copy",async t=>{
  const net=await open("nosos");
  t.after(()=>net.close());
  const journal=new RecoveryJournal(), a=net.join("alice",{journal});
  await net.settle();
  net.offline(a);
  await net.settle(()=>a.status==="offline");
  a.edit((m:any)=>m.edit(at(a,"p1").id,"Durable"));
  await a.writing;
  const before=await journal.list();
  journal.fail=true;
  a.edit((m:any)=>m.edit(at(a,"p2").id,"Still visible"));
  await net.settle(()=>a.over);
  assert.deepEqual(await journal.list(),before);
  assert.equal(a.events.at(-1).reason,"journal");
  assert.equal(at(a,"p2").text,"Still visible");
  assert.throws(()=>a.edit(()=>[]),/denied/);
  assert.equal(net.store.row.rev,0);
});

test("revocation wins even while a conflict is waiting on a journal write",async t=>{
  const net=await open("nosos");
  t.after(()=>net.close());
  const journal=new RecoveryJournal(), a=net.join("alice",{journal});
  await net.settle();
  const write=delayWrite(journal);
  a.edit((m:any)=>m.edit(at(a,"p1").id,"In flight"));
  await write.started;
  const sealing=a.sealConflict("need_base");
  a.revoke();
  write.finish();
  await sealing;
  await a.writing;
  assert.equal(a.status,"revoked");
  assert.equal(journal.entries.size,0);
  assert.equal(journal.branches.size,0);
  assert.equal(a.view,null);
  assert.equal(net.store.row.rev,0);
});

test("a seat opening during upgrade promotes immediately even when the server closes with 1000",async t=>{
  const net=await open("nosos");
  t.after(()=>net.close());
  net.grant("bob","editor");
  const [seat]=await fillSeats(net,100);
  const b=net.join("bob",{open:(path:string,protocol:string)=>{
    seat.close();
    const socket=net.open("bob",path,protocol), close=socket.close.bind(socket);
    socket.close=()=>close(1000); // CloseEvent reports the server's code.
    return socket;
  }});
  const retry=t.mock.method(b,"retry");
  await net.settle();
  assert.deepEqual([b.role,b.waiting],["editor",false]);
  assert.equal(retry.mock.callCount(),0);
  assert.ok(!b.events.some((e:any)=>e.value==="offline"));
});

for(const action of ["invite","revoke"]) test("a waiting editor loses queued edits on "+action,async t=>{
  const net=await open("nosos");
  t.after(()=>net.close());
  net.grant("bob","editor");
  const b=net.join("bob");
  await net.settle();
  net.offline(b);
  await net.settle(()=>b.status==="offline");
  b.edit((m:any)=>m.edit(at(b,"p1").id,"offline"));
  await b.writing;
  await fillSeats(net,100);
  net.online(b);
  await net.settle(()=>b.waiting && b.synced);
  const clear=t.mock.method(b.journal,"clear");
  assert.equal(b.journal.entries.size,1);
  const socket=b.socketEnd;
  const res=await net.http("alice",b.path+action,action==="revoke"?{subject:"bob"}:
    {subject:"bob",role:"viewer",expires:Date.now()+3600000});
  assert.equal(res.status,200);
  await net.settle();
  if(action==="revoke") {
    assert.equal(socket.server.seen.at(-1),4003);
    assert.equal(b.status,"revoked");
  } else {
    assert.deepEqual([b.role,b.waiting,b.model],["viewer",false,null]);
    assert.deepEqual(b.events.findLast((e:any)=>e.kind==="role" || e.kind==="unsent"),{kind:"unsent",count:1});
  }
  assert.equal(clear.mock.callCount(),1);
  assert.equal(b.journal.entries.size,0);
  assert.equal(b.outbox.length,0);
  assert.equal(net.store.row.rev,0);
});

test("revoking access during offline editing clears the journal and outbox",async t=>{
  const net=await open("nosos");
  t.after(()=>net.close());
  net.grant("bob","editor");
  const b=net.join("bob");
  await net.settle();
  net.offline(b);
  await net.settle(()=>b.status==="offline");
  b.edit((m:any)=>m.edit(at(b,"p1").id,"offline"));
  await b.writing;
  assert.equal(b.journal.entries.size,1);
  net.grant("bob",null);
  net.online(b);
  await net.settle(()=>b.status==="revoked");
  assert.equal(b.journal.entries.size,0);
  assert.equal(b.outbox.length,0);
  assert.equal(net.store.row.rev,0);
});

test("the hundred and first editor watches, and moves up when a place is free",async t=>{
  const net=await open("jadawel");
  t.after(()=>net.close());
  net.grant("late","editor");
  const sockets=await fillSeats(net,100);
  const late=net.join("late"), a=net.join("alice");
  await net.settle();
  assert.deepEqual([late.role,late.waiting,a.role],["viewer",true,"owner"]);
  // The owner has a place as well, so one that leaves is not enough.
  sockets[7].close();
  await net.settle();
  assert.equal(late.role,"viewer");
  sockets[8].close();
  await net.settle(()=>late.role==="editor" && late.status==="saved");
  assert.equal(late.waiting,false);
});

test("cursors stay on their characters, show who is there, and go with their owner",async t=>{
  const net=await open("nosos");
  t.after(()=>net.close());
  net.grant("bob","editor"); net.grant("vera","viewer");
  const a=net.join("alice"), b=net.join("bob"), v=net.join("vera");
  await net.settle();
  const target=at(a,"p1").id;
  a.look({target,start:6,end:15});
  await net.settle(()=>b.people().length===1 && v.people().length===1);
  assert.deepEqual(b.people()[0].anchor,{target,start:6,end:15});
  b.edit((m:any)=>m.edit(target,"The First paragraph"));
  await net.settle();
  assert.deepEqual(b.people()[0].anchor,{target,start:10,end:19});
  v.look({target,start:0,end:0});
  await net.settle(()=>a.people().length===1);
  const actor=b.people()[0].actor;
  // Somebody who comes later sees who is there already, also after the object slept.
  net.wake();
  const late=net.join("bob");
  await net.settle(()=>late.people().length===2);
  assert.ok(late.people().some((p:any)=>p.actor===actor));
  a.look({target:"nowhere",start:-1,end:"x"});
  net.offline(a);
  await net.settle(()=>b.people().length===1);
  assert.ok(!b.people().some((p:any)=>p.actor===actor));
});

test("a word that is being composed is not disturbed, and deletes nothing that arrived meanwhile",async t=>{
  const net=await open("nosos");
  t.after(()=>net.close());
  net.grant("bob","editor");
  const a=net.join("alice"), b=net.join("bob");
  await net.settle();
  const target=at(a,"p1").id;
  // A change of Bob is already being read when the word begins, and a key goes down and up in it.
  let word:any;
  const {inbound}=a, next=inbound.next.bind(inbound);
  inbound.next=async(bytes:Uint8Array)=>{ const frame=await next(bytes); if(frame?.kind==="offer") word??=a.hold(); return frame; };
  b.edit((m:any)=>m.edit(target,"First paragraph of Bob"));
  // Alice's chain waits on purpose, so this looks at Bob alone.
  for(let i=0;i<400 && b.status!=="saved";i++) await new Promise(resolve=>setTimeout(resolve,5));
  assert.equal(b.status,"saved");
  a.hold()();
  await new Promise(resolve=>setTimeout(resolve,20));
  assert.equal(at(a,"p1").text,"First paragraph");
  a.edit((m:any)=>m.edit(target,"أول First paragraph"));
  word();
  word();
  await converged(net,a,b);
  assert.equal(at(a,"p1").text,"أول First paragraph of Bob");
});

test("a database that fails gives no acknowledgment, and the edit arrives later, once",async t=>{
  for(const fail of ["commit","answer"]) {
    const net=await open("jadawel");
    t.after(()=>net.close());
    net.grant("bob","editor");
    const a=net.join("alice"), b=net.join("bob");
    await net.settle();
    net.store.fail=fail;
    a.edit((m:any)=>m.set(at(a,"s1").id,{"c:9:9":"kept"}));
    await converged(net,a,b);
    assert.equal(net.store.row.rev,1);
    assert.equal(at(b,"s1").attrs["c:9:9"],"kept");
  }
});

test("a checkpoint follows long work, and one that fails stops nobody",async t=>{
  const net=await open("jadawel");
  t.after(()=>net.close());
  const a=net.join("alice");
  await net.settle();
  net.store.fail="checkpoint";
  for(let i=0;i<230;i++) a.edit((m:any)=>m.set(at(a,"s1").id,{["c:"+i+":3"]:String(i)}));
  await net.settle();
  assert.equal(net.store.row.rev,230);
  assert.ok(net.store.row.checkpoint.rev>=200);
  net.grant("bob","editor");
  const b=net.join("bob");
  await converged(net,a,b);
  assert.equal(at(b,"s1").attrs["c:229:3"],"229");
});

test("a document that got too large is refused, and the text stays on the screen",async t=>{
  const net=await open("nosos");
  const {bytes}=LIMITS;
  t.after(()=>{net.close();LIMITS.bytes=bytes;});
  net.grant("bob","editor");
  const a=net.join("alice"), b=net.join("bob");
  await net.settle();
  LIMITS.bytes=a.model.bytes+500;
  assert.throws(()=>a.edit((m:any)=>m.edit(at(a,"p1").id,"x".repeat(600))),/budget_exceeded/);
  // Each of them stays below the limit, both together do not.
  net.offline(a);
  await net.settle(()=>a.status==="offline");
  a.edit((m:any)=>m.edit(at(a,"p1").id,"x".repeat(400)));
  b.edit((m:any)=>m.create("paragraph",{text:"y".repeat(400)}).ops);
  await net.settle(()=>b.status==="saved");
  net.online(a);
  await net.settle(()=>a.status==="conflict");
  assert.equal(a.reason,"budget_exceeded");
  assert.equal(at(a,"p1").text.length,400);
  assert.equal(net.store.row.rev,1);
  assert.equal(b.status,"saved");
});

test("sharing stops only for the version that was saved",async t=>{
  const net=await open("shara2e7");
  t.after(()=>net.close());
  const a=net.join("alice"), stop=(savedRev:number)=>net.http("alice","/v1/live/"+net.id+"/stop",{savedRev});
  await net.settle();
  a.edit((m:any)=>m.edit(at(a,"a1").id,"changed"));
  await net.settle();
  assert.equal((await stop(0)).status,409);
  assert.equal((await stop(1)).status,200);
  await net.settle(()=>a.status==="revoked");
  assert.equal((await net.http("alice","/v1/live/"+net.id+"/room")).status,403);
});

test("an answer names its account, and a request for another one does nothing",async t=>{
  const net=await open("nosos");
  t.after(()=>net.close());
  net.grant("carl","commenter"); net.grant("cora","commenter"); net.grant("bob","editor");
  const path="/v1/live/"+net.id+"/", name=async(who:string)=>(await sha256(new TextEncoder().encode(net.id+who))).slice(0,6).reduce((s:string,b:number)=>s+b.toString(16).padStart(2,"0"),"");
  const carl=await name("carl"), cora=await name("cora"), target=(await clean(net)).nodes[1].id;
  const told=async(who:string,leaf:string,actor?:string,body?:any)=>{ const res=await net.http(who,path+leaf,body,actor); return [res.status,res.headers.get("live-actor")]; };
  const info=await (await net.http("carl",path+"room")).json();
  assert.deepEqual([info.actor,info.bound,info.sole],[carl,carl,true]);
  assert.deepEqual(await told("carl","room"),[200,carl]);
  assert.deepEqual(await told("carl","room",carl),[200,carl]);
  assert.deepEqual(await told("mallory","room"),[403,await name("mallory")]);
  // Nobody is signed in: refused like somebody without access, but in nobody's name.
  assert.deepEqual(await told("","room"),[403,null]);
  assert.deepEqual(await told("","room",carl),[401,null]);
  const note=()=>({id:crypto.randomUUID(),kind:"comment",text:"for one writer",anchor:{target,start:0,end:3,rev:0}});
  assert.deepEqual(await told("cora","comments",carl,note()),[412,cora]);
  assert.deepEqual(await told("","comments",carl,note()),[401,null]);
  assert.equal(net.store.entries.length,0);
  assert.deepEqual(await told("carl","comments",carl,note()),[200,carl]);
  // A socket cannot have the header.
  const line=net.open("cora",path+"room?actor="+carl,"maktab.live.v1");
  await net.settle(()=>line.readyState===3);
  assert.equal(line.server,undefined);
  net.grant("carl",null);
  assert.deepEqual(await told("carl","room",carl),[403,carl]);
});

test("a queued comment stays with its writer when the account changes or the server cannot tell",async t=>{
  const net=await open("nosos");
  t.after(()=>net.close());
  net.grant("carl","commenter"); net.grant("cora","commenter");
  const target=(await clean(net)).nodes[1].id, queued=async(text:string)=>{
    const journal=new MemoryJournal();
    await journal.add({note:{id:crypto.randomUUID(),kind:"comment",text,anchor:{target,start:0,end:3,rev:0}}});
    return journal;
  };
  // Between the room's answer and the comment somebody else signs in.
  const journal=await queued("not in another name");
  const moved=net.join("carl",{journal,lapsed:async()=>"other",
    request:(path:string,body?:any,_signal?:any,actor?:string)=>net.http(body?"cora":"carl",path,body,actor)});
  await net.settle(()=>moved.events.some((e:any)=>e.kind==="ended"));
  assert.equal(net.store.entries.length,0);
  assert.equal(journal.entries.size,1);

  // A server that does not know of it. Nothing goes out without somebody's word, and without the key
  // of an editor nobody can give it.
  net.grant("carl","editor");
  const older=Object.assign(await queued("somebody looked at it"),{generation:"of carl"});
  const c=net.join("carl",{journal:older,request:async(path:string,body?:any)=>{
    const res=await net.http("carl",path,body);
    if(!path.endsWith("/room")) return res;
    const {bound,sole,...info}=await res.json();
    return Response.json(info);
  }});
  await net.settle(()=>c.status==="saved" && c.withheld.length===1);
  assert.equal(net.store.entries.length,0);
  assert.equal(older.entries.size,1);
  c.release();
  await net.settle(()=>c.status==="saved" && net.store.entries.length===1);
  assert.equal(older.entries.size,0);
  assert.equal(c.withheld.length,0);
});

test("a server that cannot tell accounts apart gets a comment again only on somebody's word",async t=>{
  const net=await open("nosos");
  t.after(()=>net.close());
  net.grant("carl","editor");
  const target=(await clean(net)).nodes[1].id, journal=Object.assign(new MemoryJournal(),{generation:"of carl"});
  let older=true, who="carl", fate:""|"refused"|"lost"="";
  const posts:{who:string,id:string,actor?:string}[]=[];
  const c=net.join("carl",{journal,lapsed:async()=>"unknown",request:async(path:string,body?:any,_signal?:any,actor?:string)=>{
    if(body) posts.push({who,id:body.id,actor});
    if(body && fate==="refused") {
      // Long enough for the next one to wait behind it.
      await new Promise(resolve=>setTimeout(resolve,20));
      return Response.json({},{status:503});
    }
    const res=await net.http(body?who:"carl",path,body,older?undefined:actor);
    if(body && fate==="lost") throw TypeError("network");
    if(!older || !path.endsWith("/room")) return res;
    const {bound,sole,...info}=await res.json();
    return Response.json(info);
  }});
  const say=(text:string)=>c.note({kind:"comment",text,anchor:{target,start:0,end:3}}), waits=(n:number)=>net.settle(()=>c.status==="saved" && c.withheld.length===n);
  // The timers of these tests are short: a retry would be long done by the end of this.
  const quiet=()=>new Promise(resolve=>setTimeout(resolve,60));
  await net.settle();

  // A new one and what waits behind it. Neither goes out by itself after the first has failed.
  fate="refused";
  say("first"); say("second");
  await waits(2);
  assert.equal(posts.length,1);
  // Somebody else signs in while the connection stays. Nothing is written in that name.
  net.grant("cora","commenter");
  who="cora"; fate="";
  await quiet();
  assert.equal(posts.length,1);
  assert.equal(journal.entries.size,2);
  // Somebody's word is for one attempt.
  who="carl"; fate="refused";
  c.release();
  await waits(2);
  await quiet();
  assert.equal(posts.length,2);
  // A new connection is no word either.
  net.offline(c);
  await net.settle(()=>c.status==="offline");
  net.online(c);
  fate="";
  await waits(2);
  await quiet();
  assert.equal(posts.length,2);
  assert.equal(net.store.entries.length,0);
  c.release();
  await waits(0);
  assert.deepEqual(net.store.entries.map(({subject}:any)=>subject),["carl","carl"]);
  assert.equal(journal.entries.size,0);

  // It was written and the answer got lost. The room has it, so nobody is asked and nothing is repeated.
  fate="lost";
  say("third");
  await net.settle(()=>net.store.entries.length===3 && c.status==="saved" && !c.withheld.length);
  await quiet();
  assert.equal(net.store.entries.length,3);
  assert.equal(journal.entries.size,0);

  // Somebody gave their word for this one, and nobody knows what became of it.
  fate="refused";
  say("fourth");
  await waits(1);
  c.release();
  await waits(1);
  // The server learns to tell accounts apart. What was written or tried before that still waits,
  // however often the connection comes back, and after a reload as well.
  const before=posts.length, reconnect=async()=>{
    net.offline(c);
    await net.settle(()=>c.status==="offline");
  };
  await reconnect();
  await say("fifth");
  older=false;
  fate="";
  for(let i=0;i<3;i++) {
    if(i) await reconnect();
    net.online(c);
    await waits(2);
    await quiet();
    assert.ok(c.bound);
    assert.deepEqual([posts.length,net.store.entries.length],[before,3]);
  }
  assert.deepEqual([...journal.entries.values()].map(({unsure})=>unsure),[true,true]);
  c.release();
  await waits(0);
  assert.equal(net.store.entries.length,5);
  assert.deepEqual(posts.slice(before).map(({actor})=>actor),[c.bound,c.bound]);
  assert.equal(new Set(net.store.entries.map(({id}:any)=>id)).size,5);
  assert.equal(journal.entries.size,0);
});

/** A server that cannot tell accounts apart while `older` is true. It counts the comments it gets. */
function telling(net:Net,who:string) {
  const here={older:true,refuse:false,posts:0,request:async(path:string,body?:any,_signal?:any,actor?:string)=>{
    if(body) { here.posts++; if(here.refuse) return Response.json({},{status:503}); }
    const res=await net.http(who,path,body,here.older?undefined:actor);
    if(!here.older || !path.endsWith("/room")) return res;
    const {bound,sole,...info}=await res.json() as any;
    return Response.json(info);
  }};
  return here;
}
/** The journal of an editor from before comments were marked, with one that was not sent. */
async function unmarked(net:Net) {
  const journal=Object.assign(new MemoryJournal(),{generation:"of bob"}), {nodes}=await clean(net), {actor}=await (await net.http("bob","/v1/live/"+net.id+"/room")).json() as any;
  const note={id:crypto.randomUUID(),kind:"comment",text:"from before",anchor:{target:nodes[1].id,start:0,end:3,rev:0}};
  await journal.add({note,actor});
  return {journal,note,actor};
}
const quiet=()=>new Promise(resolve=>setTimeout(resolve,60));

for(const tried of [false,true]) test("a comment from an older journal waits for a word in every new session"+(tried?", also after an attempt that failed":""),async t=>{
  const net=await open("nosos");
  t.after(()=>net.close());
  net.grant("bob","editor");
  const {journal,note,actor}=await unmarked(net), here=telling(net,"bob");
  const first=net.join("bob",{journal,request:here.request});
  await net.settle(()=>first.synced && first.withheld.length===1);
  assert.deepEqual([...journal.entries.values()],[{note,actor,unsure:true}]);
  if(tried) {
    here.refuse=true;
    await first.release();
    await net.settle(()=>here.posts===1 && first.withheld.length===1);
  }
  first.stop();
  // Only what was written is there after a reload, and the server can tell accounts apart by now.
  const stored=Object.assign(new MemoryJournal(),{generation:"of bob"});
  stored.entries=structuredClone(journal.entries);
  stored.next=journal.next;
  Object.assign(here,{older:false,refuse:false});
  const posts=here.posts, second=net.join("bob",{journal:stored,request:here.request});
  await net.settle(()=>second.synced && second.withheld.length===1);
  await quiet();
  assert.ok(second.bound);
  assert.deepEqual([here.posts,net.store.entries.length,stored.entries.size],[posts,0,1]);
  await second.release();
  await net.settle(()=>second.status==="saved" && !stored.entries.size);
  assert.deepEqual([here.posts,net.store.entries.length],[posts+1,1]);
});
test("nothing is sent on somebody's word before the journal knows that it is uncertain",async t=>{
  const net=await open("nosos");
  t.after(()=>net.close());
  net.grant("bob","editor");
  const {journal}=await unmarked(net), here=telling(net,"bob"), change=journal.change.bind(journal);
  let full=true;
  const gate=Promise.withResolvers<void>();
  journal.change=async(key:number,value:any)=>{ if(full) throw Error("full"); await gate.promise; return change(key,value); };
  const b=net.join("bob",{journal,request:here.request});
  await net.settle(()=>b.synced && b.withheld.length===1);
  await assert.rejects(b.release(),(e:any)=>e.message==="journal");
  assert.deepEqual([here.posts,b.withheld.length,b.outbox.length],[0,1,0]);
  full=false;
  const sending=b.release();
  await quiet();
  assert.deepEqual([here.posts,b.withheld.length],[0,1]);
  gate.resolve();
  await sending;
  await net.settle(()=>b.status==="saved" && !journal.entries.size);
  assert.deepEqual([here.posts,net.store.entries.length],[1,1]);
});
for(const during of ["deletion","writing"]) for(const tells of [true,false]) test("a second wake during the "+during+" of a downgrade keeps each comment once, on "+(tells?"a current":"an older")+" server",async t=>{
  const net=await open("nosos");
  t.after(()=>net.close());
  net.grant("bob","editor");
  const here=telling(net,"bob");
  here.older=!tells;
  const b=net.join("bob",{later:()=>{},request:here.request}), journal=b.journal as MemoryJournal; // Driven with wake.
  await net.settle();
  net.offline(b);
  await net.settle(()=>b.status==="offline");
  const target=at(b,"p1").id, comment=(text:string)=>b.note({kind:"comment",text,anchor:{target,start:0,end:5}});
  await comment("one");
  const started=Promise.withResolvers<void>(), gate=Promise.withResolvers<void>();
  let clears=0;
  if(during==="deletion") {
    b.edit((m:any)=>m.edit(target,"not allowed any more"));
    await comment("two");
    const clear=journal.clear.bind(journal);
    journal.clear=async()=>{ clears++; started.resolve(); await gate.promise; return clear(); };
  } else {
    const add=journal.add.bind(journal);
    journal.add=async(item:any)=>{ started.resolve(); await gate.promise; return add(item); };
    void comment("two");
  }
  net.grant("bob","commenter");
  net.online(b);
  const first=b.wake();
  await started.promise;
  await t.waitFor(()=>assert.ok(b.role==="commenter" && !b.model));
  const second=b.wake();
  await quiet();
  gate.resolve();
  await Promise.all([first,second]);
  await net.settle(()=>b.synced);
  const unsent=b.events.filter((e:any)=>e.kind==="unsent");
  assert.deepEqual(unsent.flatMap(({notes=[]}:any)=>notes.map(({note}:any)=>note.text)),["one","two"]);
  assert.equal(unsent.reduce((n:number,{count}:any)=>n+count,0),during==="deletion"?1:0);
  if(during==="deletion") assert.equal(clears,1);
  assert.deepEqual([b.role,b.outbox.length,b.withheld.length,journal.entries.size,here.posts,net.store.entries.length],["commenter",0,0,0,0,0]);
});
for(const how of ["list","clear"]) for(const ends of ["role","access"]) test("a simple journal whose "+how+" fails keeps what it has when "+ends+" ends, and the comments are handed over",async t=>{
  const net=await open("nosos");
  t.after(()=>net.close());
  net.grant("bob","editor");
  const b=net.join("bob",{later:()=>{}}), journal=b.journal as MemoryJournal; // Driven with wake.
  await net.settle();
  net.offline(b);
  await net.settle(()=>b.status==="offline");
  const target=at(b,"p1").id;
  b.edit((m:any)=>m.edit(target,"not allowed any more"));
  await b.note({kind:"comment",text:"one",anchor:{target,start:0,end:5}});
  await b.writing;
  assert.equal(journal.entries.size,2);
  journal[how as "list"|"clear"]=async()=>{ throw new DOMException("aborted","AbortError"); };
  net.grant("bob","commenter");
  if(ends==="role") {
    net.online(b);
    await b.wake();
    await net.settle(()=>b.synced);
  } else {
    b.lapsed=async()=>"reduced";
    b.revoke();
    await net.settle(()=>b.events.some((e:any)=>e.kind==="ended"));
  }
  const [told,...more]=b.events.filter((e:any)=>["unsent","ended"].includes(e.kind));
  assert.deepEqual([more.length,told.count??told.lost,told.failed??told.why,told.notes.map(({note}:any)=>note.text)],[0,0,ends==="role"?true:"failed",["one"]]);
  assert.deepEqual([journal.entries.size,net.store.entries.length],[2,0]);
});

/** Bob edits, and his journal takes what he writes from now on only when `open` is called. */
async function slowly(net:Net,older:boolean) {
  net.grant("bob","editor");
  const here=telling(net,"bob"), journal=Object.assign(new MemoryJournal(),{generation:"of bob"}), add=journal.add.bind(journal), gate=Promise.withResolvers<void>();
  here.older=older;
  const b=net.join("bob",{journal,request:here.request});
  await net.settle();
  journal.add=async(item:any)=>{ await gate.promise; return add(item); };
  const target=at(b,"p1").id;
  return {b,here,journal,open:gate.resolve,say:(text:string)=>void b.note({kind:"comment",text,anchor:{target,start:0,end:5}})};
}
/** Without waiting for the journal, which the test holds. */
const until=async(t:any,ready:()=>boolean)=>{ await t.waitFor(()=>assert.ok(ready())); await quiet(); };
for(const later of ["the same older server","a server that was upgraded","a current server"]) test("comments that the journal takes only after the connection is back, on "+later,async t=>{
  const net=await open("nosos");
  t.after(()=>net.close());
  const current=later==="a current server", {b,here,journal,open:release,say}=await slowly(net,!current);
  net.offline(b);
  await until(t,()=>b.status!=="saved" && !b.synced);
  // The journal only begins with the second one when the server can tell already.
  say("one"); say("two");
  if(later!=="the same older server") here.older=false;
  net.online(b);
  await until(t,()=>b.synced);
  assert.equal(!!b.bound,later!=="the same older server");
  assert.deepEqual([here.posts,b.withheld.length,journal.entries.size],[0,0,0]);
  release();
  if(!current) {
    await net.settle(()=>b.withheld.length===2 && b.status==="saved");
    await quiet();
    assert.deepEqual([here.posts,net.store.entries.length],[0,0]);
    assert.deepEqual([...journal.entries.values()].map(({unsure})=>unsure),[true,true]);
    await b.release();
  }
  // Whoever is known, or has said so, gets each of them written once.
  await net.settle(()=>b.status==="saved" && net.store.entries.length===2);
  await quiet();
  assert.deepEqual([here.posts,net.store.entries.length,b.withheld.length,journal.entries.size],[2,2,0,0]);
});
test("on an older server a comment goes out at once only for the connection that it was written on",async t=>{
  const net=await open("nosos");
  t.after(()=>net.close());
  const {b,here,journal,open:release,say}=await slowly(net,true);
  // The connection stays, so a slow journal changes nothing.
  say("one");
  await quiet();
  assert.equal(here.posts,0);
  release();
  await net.settle(()=>b.status==="saved" && net.store.entries.length===1);
  assert.deepEqual([here.posts,b.withheld.length],[1,0]);
  // One fails while the journal still takes the next. That one waits as well.
  const add=journal.add.bind(journal), gate=Promise.withResolvers<void>();
  let writes=0;
  journal.add=async(item:any)=>{ if(++writes===2) await gate.promise; return add(item); };
  here.refuse=true;
  say("two"); say("three");
  await until(t,()=>b.withheld.length===1);
  here.refuse=false;
  gate.resolve();
  await net.settle(()=>b.withheld.length===2 && b.status==="saved");
  await quiet();
  assert.deepEqual([here.posts,net.store.entries.length],[2,1]);
  await b.release();
  await net.settle(()=>b.status==="saved" && net.store.entries.length===3);
  assert.deepEqual([here.posts,journal.entries.size],[4,0]);
});
for(const older of [true,false]) test("somebody's word is not for the next connection, on "+(older?"the same older server":"a server that was upgraded"),async t=>{
  const net=await open("nosos");
  t.after(()=>net.close());
  net.grant("bob","editor");
  const {journal}=await unmarked(net), here=telling(net,"bob"), change=journal.change.bind(journal), gate=Promise.withResolvers<void>();
  journal.change=async(key:number,value:any)=>{ await gate.promise; return change(key,value); };
  const b=net.join("bob",{journal,request:here.request});
  await until(t,()=>b.synced && b.withheld.length===1);
  const sending=assert.rejects(b.release(),(e:any)=>e.message==="409");
  net.offline(b);
  await until(t,()=>!b.synced);
  here.older=older;
  net.online(b);
  await until(t,()=>b.synced);
  gate.resolve();
  await sending;
  await quiet();
  assert.deepEqual([here.posts,net.store.entries.length,b.withheld.length,journal.entries.size],[0,0,1,1]);
  await b.release();
  await net.settle(()=>b.status==="saved" && !journal.entries.size);
  assert.deepEqual([here.posts,net.store.entries.length],[1,1]);
});

test("somebody's word is for what waited and for the connection when it was given",async t=>{
  const net=await open("nosos");
  t.after(()=>net.close());
  net.grant("bob","editor");
  const {journal}=await unmarked(net), here=telling(net,"bob"), b=net.join("bob",{journal,request:here.request});
  await net.settle(()=>b.synced && b.withheld.length===1);
  const word=b.offer();
  assert.equal(word.items.length,1);
  net.offline(b);
  await net.settle(()=>!b.synced);
  await b.note({kind:"comment",text:"added since",anchor:{target:at(b,"p1").id,start:0,end:3}});
  assert.throws(()=>b.offer(),/409/);
  net.online(b);
  await net.settle(()=>b.synced && b.withheld.length===2);
  await assert.rejects(b.release(word),(e:any)=>e.message==="409");
  await quiet();
  assert.deepEqual([here.posts,b.withheld.length,journal.entries.size],[0,2,2]);
  await b.release();
  await net.settle(()=>b.status==="saved" && !journal.entries.size);
  assert.deepEqual([here.posts,net.store.entries.length],[2,2]);
});
test("without a key a comment is sent on a word only over the connection that it was written on",async t=>{
  const net=await open("nosos");
  t.after(()=>net.close());
  net.grant("carl","commenter");
  const here=telling(net,"carl"), c=net.join("carl",{request:here.request}), target=(await clean(net)).nodes[1].id;
  const say=(text:string)=>c.note({kind:"comment",text,anchor:{target,start:0,end:3}}), again=async()=>{
    net.offline(c);
    await net.settle(()=>!c.synced);
    net.online(c);
    await net.settle(()=>c.synced);
  };
  await net.settle();
  here.refuse=true;
  say("one");
  await net.settle(()=>c.withheld.length===1);
  here.refuse=false;
  await c.release();
  await net.settle(()=>c.status==="saved" && net.store.entries.length===1);
  here.refuse=true;
  say("two");
  await net.settle(()=>c.withheld.length===1);
  here.refuse=false;
  await again();
  // Somebody else may have come back with the connection.
  const posts=here.posts;
  assert.throws(()=>c.offer(),/unproven/);
  await assert.rejects(c.release(),(e:any)=>e.message==="unproven");
  await quiet();
  assert.deepEqual([here.posts,c.withheld.length,c.journal.entries.size,net.store.entries.length],[posts,1,1,1]);
  here.older=false;
  await again();
  assert.deepEqual([c.known,here.posts],[true,posts]);
  await c.release();
  await net.settle(()=>c.status==="saved" && net.store.entries.length===2);
  assert.equal(c.journal.entries.size,0);
});
test("the panel hears of a connection that changes what may be sent",async t=>{
  const net=await open("nosos");
  t.after(()=>net.close());
  net.grant("carl","commenter");
  const here=telling(net,"carl"), told:number[]=[];
  const c=net.join("carl",{request:here.request,emit:(e:any)=>{ if(e.kind==="withheld") told.push(c.sendable().length); }}), target=(await clean(net)).nodes[1].id;
  await net.settle();
  here.refuse=true;
  c.note({kind:"comment",text:"one",anchor:{target,start:0,end:3}});
  await net.settle(()=>c.withheld.length===1);
  assert.equal(told.at(-1),1);
  // Nothing new is withheld, and it reads "saved" before and after.
  told.length=0;
  c.socketEnd.close(4001);
  await net.settle(()=>c.synced && c.status==="saved" && told.length>0);
  assert.deepEqual([told.at(-1),c.withheld.length],[0,1]);
});
for(const full of [false,true]) test("what is left behind stays for its writer, "+(full?"also what the device could not take":"in the journal"),async t=>{
  const net=await open("nosos");
  t.after(()=>net.close());
  net.grant("carl","commenter");
  const held:any[]=[], journal=Object.assign(new MemoryJournal(),{hold:(items:any[])=>held.push(...items)});
  const c=net.join("carl",{journal}), target=(await clean(net)).nodes[1].id;
  await net.settle();
  net.offline(c);
  await net.settle(()=>!c.synced);
  journal.fail=full;
  await c.note({kind:"comment",text:"left",anchor:{target,start:0,end:3}});
  if(full) await net.settle(()=>!!c.branch);
  await c.leaveBehind();
  net.online(c);
  await quiet();
  assert.deepEqual([c.over,c.branch,c.outbox.length,net.store.entries.length],[true,null,0,0]);
  assert.deepEqual([journal.entries.size,held.map(({note})=>note.text)],full?[0,["left"]]:[1,[]]);
});
for(const how of ["left","refused","saved"]) test("an edit that could not be prepared for sending is not lost: "+how,async t=>{
  const net=await open("nosos");
  t.after(()=>net.close());
  net.grant("bob","editor");
  const held:any[]=[], journal=Object.assign(new MemoryJournal(),{hold:(items:any[])=>held.push(...items)});
  const b=net.join("bob",{journal,lapsed:async()=>"unknown"});
  await net.settle();
  const target=at(b,"p1").id, before=(await clean(net)).nodes[1].text;
  // The browser refuses to compute what the room knows the edit by.
  const proto=Object.getPrototypeOf(crypto.subtle), digest=proto.digest;
  proto.digest=async()=>{ throw new DOMException("refused","OperationError"); };
  try {
    b.edit((m:any)=>m.edit(target,"First paragraph, kept"));
    assert.equal(b.unsaved,1);
    if(how==="left") await b.leaveBehind();
    if(how==="refused") b.revoke();
    await b.writing;
  } finally { proto.digest=digest; }
  await quiet();
  assert.equal((await clean(net)).nodes[1].text,before);
  assert.equal(journal.entries.size,0);
  if(how==="saved") {
    // Still open: it is offered as a copy, with what was written.
    await net.settle(()=>!!b.branch);
    assert.deepEqual([b.branch.entries.length,b.branch.preview,b.unsaved],[1,"First paragraph, kept",0]);
    return;
  }
  assert.deepEqual([held.length,held[0].op.op_id,held[0].op.peer],[1,undefined,b.model?.peer??held[0].op.peer]);
  if(how==="refused") assert.equal(b.unsent,true);
  // Its writer comes back, and it goes out once, as the edit that it was.
  const {key:_,fresh:__,sent:___,...value}=held[0], rest=new MemoryJournal();
  await rest.add(value);
  net.sessions=net.sessions.filter(s=>s!==b);
  const again=net.join("bob",{journal:rest});
  await converged(net,again);
  assert.deepEqual([at(again,"p1").text,net.store.entries.length,rest.entries.size],["First paragraph, kept",1,0]);
  assert.equal(net.store.entries[0].id,await opId(net.id,value.op.peer,value.op.counter));
});
for(const what of ["the edit","the engine"]) for(const next of ["nobody","somebody else","the writer"]) test("an edit that is held stays its writer's while "+what+" cannot be prepared again, and then "+next+" is here",async t=>{
  const net=await open("nosos");
  t.after(()=>net.close());
  for(const name of ["bob","carl"]) net.grant(name,"editor");
  const held:any[]=[], b=net.join("bob",{journal:Object.assign(new MemoryJournal(),{hold:(items:any[])=>held.push(...items)}),lapsed:async()=>"unknown"});
  await net.settle();
  const proto=Object.getPrototypeOf(crypto.subtle), digest=proto.digest;
  t.after(()=>{ proto.digest=digest; });
  proto.digest=async()=>{ throw new DOMException("refused","OperationError"); };
  b.edit((m:any)=>m.edit(at(b,"p1").id,"First paragraph, kept"));
  await b.leaveBehind();
  net.sessions=net.sessions.filter(s=>s!==b);
  const {key:_,fresh:__,sent:___,...value}=held[0], rest=new MemoryJournal();
  assert.deepEqual([held.length,value.op.op_id,value.actor],[1,undefined,undefined]);
  await rest.add(value);

  // It fails when the document is opened again, and once more when that is tried again.
  let broken=true, failed=0, who:string|null="bob";
  const fail=()=>{ failed++; throw new DOMException("refused","OperationError"); };
  proto.digest=async function(kind:any,data:any) {
    const bytes=ArrayBuffer.isView(data)?new Uint8Array(data.buffer,data.byteOffset,data.byteLength):new Uint8Array(data);
    if(broken && what==="the edit" && Buffer.compare(bytes,value.op.update)===0) fail();
    return digest.call(this,kind,data);
  };
  const again:any=net.join("bob",{journal:rest,load:async()=>{ if(broken && what==="the engine") fail(); return loro; },
    request:async(path:string,body?:any,_signal?:any,actor?:string)=>{
      // Nothing fails any more once it is asked for somebody else. Bob's last try still does.
      if(who==="carl") broken=false;
      return who?net.http(who,path,body,actor):Response.json({error:"login"},{status:401});
    },
    // Like the panel: whoever has no account has nothing here that they could lose.
    lapsed:async()=>!again.account?"":who?"other":"out"});
  await until(t,()=>failed>1);
  assert.equal(again.actor,b.actor);
  who=next==="nobody"?null:next==="the writer"?"bob":"carl";
  if(next==="the writer") {
    broken=false;
    await converged(net,again);
    assert.deepEqual([at(again,"p1").text,net.store.entries.map(({subject}:any)=>subject),rest.entries.size],["First paragraph, kept",["bob"],0]);
    return;
  }
  await until(t,()=>again.events.some((e:any)=>e.kind==="ended"));
  const {why,lost}=again.events.find((e:any)=>e.kind==="ended");
  assert.deepEqual([why,lost,again.actor],[next==="nobody"?"out":"other",0,b.actor]);
  assert.deepEqual([rest.entries.size,net.store.entries.length],[1,0]);
});
/** The answer to the first comment of `who` comes when the test says so. */
function late(net:Net,who:string,older:boolean,status:number) {
  const here=telling(net,who), {request}=here, asked=Promise.withResolvers<void>(), gate=Promise.withResolvers<void>();
  let first=true;
  here.older=older;
  return {here,asked:asked.promise,answer:gate.resolve,request:async(path:string,body?:any,signal?:any,actor?:string)=>{
    if(!body || !first) return request(path,body,signal,actor);
    first=false;
    const answer=status===200?await request(path,body,signal,actor):Response.json({},{status});
    asked.resolve();
    await gate.promise;
    return answer;
  }};
}
for(const older of [true,false]) for(const status of [200,403,409,412,503]) test("an answer "+status+" from an earlier connection has no effect on the next, on "+(older?"an older":"a current")+" server",async t=>{
  const net=await open("nosos");
  t.after(()=>net.close());
  net.grant("carl","commenter");
  const {here,asked,answer,request}=late(net,"carl",older,status), c=net.join("carl",{request,lapsed:async()=>"unknown"}), target=(await clean(net)).nodes[1].id;
  await net.settle();
  void c.note({kind:"comment",text:"once",anchor:{target,start:0,end:3}});
  await asked;
  net.offline(c);
  await until(t,()=>!c.synced);
  net.online(c);
  await until(t,()=>c.synced);
  // One that was written is found in the document. Otherwise a known account sends it again by
  // itself, and where nobody can tell it waits.
  const waits=older && status!==200;
  await until(t,()=>c.withheld.length===(waits?1:0) && net.store.entries.length===(waits?0:1) && c.status==="saved");
  const posts=here.posts;
  answer();
  await quiet();
  assert.deepEqual(c.events.filter((e:any)=>["refused","ended","unsent"].includes(e.kind)),[]);
  assert.deepEqual([c.synced,c.withheld.length,c.outbox.length,c.journal.entries.size,net.store.entries.length,here.posts],[true,waits?1:0,0,waits?1:0,waits?0:1,posts]);
});
for(const older of [true,false]) for(const status of [200,409]) test("an answer "+status+" for a comment that a lost role has put away shows nothing, on "+(older?"an older":"a current")+" server",async t=>{
  const net=await open("nosos");
  t.after(()=>net.close());
  net.grant("carl","commenter");
  const {asked,answer,request}=late(net,"carl",older,status), c=net.join("carl",{request}), target=(await clean(net)).nodes[1].id;
  await net.settle();
  void c.note({kind:"comment",text:"put away",anchor:{target,start:0,end:3}});
  await asked;
  const id=c.outbox[0].note.id;
  for(const role of ["viewer","commenter"]) {
    net.offline(c);
    await until(t,()=>!c.synced);
    net.grant("carl",role);
    net.online(c);
    await until(t,()=>c.synced && c.role===role);
  }
  answer();
  await quiet();
  assert.deepEqual(c.events.filter((e:any)=>e.kind==="unsent").flatMap((e:any)=>e.notes.map(({note}:any)=>note.id)),[id]);
  assert.ok(!c.events.some((e:any)=>["refused","ended"].includes(e.kind)));
  // That it was written after all is worth knowing: then nobody writes it again.
  assert.deepEqual(c.events.filter((e:any)=>e.kind==="written").map((e:any)=>e.id),status===200?[id]:[]);
  assert.deepEqual([c.outbox.length,c.withheld.length,net.store.entries.length],[0,0,status===200?1:0]);
});

test("a role that ends on a server that cannot tell accounts apart deletes and hands over nothing",async t=>{
  const net=await open("nosos");
  t.after(()=>net.close());
  net.grant("bob","editor");
  // The next one of that name is no editor. It may be another account.
  const here=telling(net,"bob"), held:any[]=[];
  const journal=Object.assign(new MemoryJournal(),{generation:"of one editor",hasPending:async()=>true,hold:(items:any[])=>{ held.push(...items); }});
  const b=net.join("bob",{journal,later:()=>{},request:here.request,refresh:(_info:any,current:any)=>current,lapsed:async()=>"unproven"});
  await net.settle();
  net.offline(b);
  await net.settle(()=>b.status==="offline");
  const target=at(b,"p1").id;
  b.edit((m:any)=>m.edit(target,"not sent"));
  await b.note({kind:"comment",text:"queued",anchor:{target,start:0,end:3}});
  net.grant("bob","commenter");
  net.online(b);
  await b.wake();
  await net.settle(()=>b.events.some((e:any)=>e.kind==="ended"));
  assert.deepEqual(b.events.findLast((e:any)=>e.kind==="ended"),{kind:"ended",why:"unproven",kept:true,lost:0,notes:[]});
  assert.ok(!b.events.some((e:any)=>e.kind==="unsent"));
  assert.deepEqual([b.view,journal.entries.size,here.posts],[null,2,0]);
  assert.deepEqual(held.map(({note})=>note?.text),["queued"]);
});

test("two accounts that share the older name are not taken for each other",async t=>{
  const net=await open("nosos");
  t.after(()=>net.close());
  net.grant("carl","commenter");
  const target=(await clean(net)).nodes[1].id, journal=new MemoryJournal(), asked:(string|null)[]=[];
  let bound="a".repeat(12), posts=0;
  const c=net.join("carl",{journal,lapsed:async()=>"other",request:async(path:string,body?:any)=>{
    if(body) posts++;
    const res=await net.http("carl",path,body);
    return path.endsWith("/room")?Response.json({...await res.json(),actor:"c".repeat(12),bound}):res;
  },open:(path:string,protocol:string)=>{
    const {pathname,searchParams}=new URL(origin+path);
    asked.push(searchParams.get("actor"));
    return c.socketEnd=net.open("carl",pathname,protocol);
  }});
  await net.settle();
  assert.deepEqual([c.name,asked],[bound,[bound]]);
  net.offline(c);
  await net.settle(()=>c.status==="offline");
  await c.note({kind:"comment",text:"of the first",anchor:{target,start:0,end:3}});
  bound="b".repeat(12);
  net.online(c);
  await net.settle(()=>c.events.some((e:any)=>e.kind==="ended"));
  assert.deepEqual([posts,journal.entries.size,net.store.entries.length],[0,1,0]);
});

test("a session goes on over a change of the server only for an account that is certainly the same",async t=>{
  type Tells={bound?:boolean,sole?:boolean};
  const cases:[string,Tells,Tells,boolean][]=[["nobody else has the name",{},{bound:true,sole:true},true],["somebody else has it",{},{bound:true,sole:false},false],
    ["the server does not say",{},{bound:true},false],["an older server comes back",{bound:true,sole:true},{},false]];
  for(const [name,from,to,same] of cases) await t.test(name,async t=>{
    const net=await open("nosos");
    t.after(()=>net.close());
    net.grant("carl","commenter");
    const target=(await clean(net)).nodes[1].id, journal=new MemoryJournal();
    let tells=from, posts=0;
    const c=net.join("carl",{journal,lapsed:async()=>"unproven",request:async(path:string,body?:any,_signal?:any,actor?:string)=>{
      if(body) posts++;
      const res=await net.http("carl",path,body,actor);
      if(!path.endsWith("/room")) return res;
      const {bound,sole,...info}=await res.json();
      return Response.json({...info,...tells.bound && {bound},sole:tells.sole});
    }});
    await net.settle();
    net.offline(c);
    await net.settle(()=>c.status==="offline");
    await c.note({kind:"comment",text:"written before",anchor:{target,start:0,end:3}});
    tells=to;
    net.online(c);
    if(same) {
      await net.settle(()=>c.status==="saved" && c.withheld.length===1);
      assert.equal(c.events.filter((e:any)=>e.kind==="bound").length,1);
      assert.equal(posts,0);
      c.release();
      await net.settle(()=>c.status==="saved" && !c.withheld.length);
      assert.deepEqual([posts,journal.entries.size,net.store.entries.length],[1,0,1]);
    } else {
      await net.settle(()=>c.events.some((e:any)=>e.kind==="ended"));
      assert.deepEqual([c.view,c.threads,posts,journal.entries.size,net.store.entries.length],[null,[],0,1,0]);
    }
  });
});

test("private recovery checkpoints are scoped to a writer and grant, outside the room history",async t=>{
  const net=await open("nosos");
  t.after(()=>net.close());
  const path="/v1/live/"+net.id+"/", branch=crypto.randomUUID(), bytes=crypto.getRandomValues(new Uint8Array(96));
  bytes[0]=1;
  const send=(who:string,method:string,leaf="",generation="",body?:Uint8Array,from=origin)=>net.room.fetch(
    new Request(origin+path+"recovery"+(leaf?"/"+leaf:""),{method,body,headers:{origin:from,"x-who":who,
      "recovery-generation":generation,"content-type":"application/octet-stream"}}));
  const key=async(who:string)=>{
    const res=await send(who,"POST","key");
    assert.equal(res.status,200);
    return (await res.json()).generation;
  };
  const grant=(role:string)=>net.http("alice",path+"invite",{subject:"bob",role,expires:Date.now()+60000});
  await grant("editor");
  const generation=await key("bob"), owner=await key("alice");
  assert.equal((await send("bob","PUT",branch,generation,bytes,"https://wrong.test")).status,403);
  assert.equal((await send("bob","PUT",branch,generation,new Uint8Array(3))).status,400);
  assert.equal((await send("bob","PUT",branch,generation,bytes)).status,200);
  assert.equal((await send("bob","PUT",branch,generation,bytes)).status,200);
  assert.equal(net.store.row.rev,0);
  assert.equal(net.store.entries.length,0);
  net.wake();
  assert.deepEqual(await (await send("alice","GET")).json(),{branches:[]});
  assert.equal((await send("alice","GET",branch)).status,404);
  assert.equal((await send("alice","DELETE",branch,owner)).status,200);
  assert.deepEqual(await (await send("bob","GET")).json(),{branches:[branch]});
  const copy=await send("bob","GET",branch);
  assert.equal(copy.headers.get("cache-control"),"no-store");
  assert.deepEqual(new Uint8Array(await copy.arrayBuffer()),bytes);
  assert.equal((await send("bob","DELETE",branch,generation)).status,200);
  assert.equal((await send("bob","GET",branch)).status,404);
  for(let i=0;i<8;i++) assert.equal((await send("bob","PUT",crypto.randomUUID(),generation,bytes)).status,200);
  assert.equal((await send("bob","PUT",branch,generation,bytes)).status,429);
  await grant("viewer");
  for(const method of ["GET","PUT","DELETE"]) assert.equal((await send("bob",method,branch,generation)).status,403);
  assert.equal((await send("bob","POST","key")).status,403);
  await grant("editor");
  assert.notEqual(await key("bob"),generation);
  assert.deepEqual(await (await send("bob","GET")).json(),{branches:[]});
  assert.equal((await send("bob","PUT",branch,generation,bytes)).status,403);
  await net.http("alice",path+"revoke",{subject:"bob"});
  assert.equal((await send("bob","GET")).status,403);
  assert.equal((await send("alice","PUT",branch,owner,bytes)).status,200);
  await net.http("alice",path+"stop",{savedRev:0});
  assert.equal((await send("alice","GET",branch)).status,403);
});
