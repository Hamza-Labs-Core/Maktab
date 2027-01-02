import test from "node:test";
import assert from "node:assert/strict";
import * as loro from "loro-crdt";
import { Model, Outline } from "../../../crates/maktab-web/js/live-document.mjs";

const id="af81117a-bc7c-411e-b777-12f9af801171";
type Peers={room:any,peers:any[],sync:()=>void,find:(ref:string)=>string};
// What each application puts in a shared document. `ref` is the engine's own name for it.
const sources:Record<string,any>={
  nosos:{app:"nosos",nodes:[
    {ref:"p0",kind:"paragraph",attrs:{dir:"rtl"},text:"بسم الله"},
    {ref:"p1",kind:"paragraph",text:"First paragraph"},
    {ref:"p2",kind:"paragraph",text:"Second paragraph"},
    {ref:"t3",kind:"table"},
    {ref:"t3.0.0",parent:"t3",kind:"cell",attrs:{row:"0",col:"0"},text:"cell"}]},
  jadawel:{app:"jadawel",nodes:[
    {ref:"s1",kind:"sheet",attrs:{name:"Budget","c:0:0":"10","c:0:1":"20","c:1:0":"=A1+B1"}},
    {ref:"s2",kind:"sheet",attrs:{name:"الملخص",dir:"rtl","c:0:0":"=Budget!A2"}}]},
  shara2e7:{app:"shara2e7",nodes:[
    {ref:"s1",kind:"slide",attrs:{name:"Opening"}},
    {ref:"s1.7",parent:"s1",kind:"shape",attrs:{at:"10,20",size:"300,80",angle:"0"},text:"Title"},
    {ref:"s1.8",parent:"s1",kind:"shape",attrs:{at:"10,120",size:"300,200"},text:"Body"},
    {ref:"s2",kind:"slide",attrs:{name:"الخاتمة",dir:"rtl"}},
    {ref:"s2.7",parent:"s2",kind:"shape",attrs:{at:"40,40",size:"200,60"},text:"شكرًا"}]},
  rosoom:{app:"rosoom",nodes:[
    {ref:"g0",kind:"page",attrs:{name:"Flow"}},
    {ref:"n1",parent:"g0",kind:"node",attrs:{at:"0,0",size:"120,60",fill:"#ffffff"},text:"Start"},
    {ref:"n2",parent:"g0",kind:"node",attrs:{at:"300,0",size:"120,60"},text:"النهاية"},
    {ref:"e3",parent:"g0",kind:"connector",attrs:{from:"n1",to:"n2",stroke:"#112233"},text:"then"},
    {ref:"g1",kind:"page",attrs:{name:"Detail"}}]},
  wathaeq:{app:"wathaeq",revision:"9f".repeat(32),nodes:[
    {ref:"a0",kind:"page",attrs:{name:"1"}},
    {ref:"b1",kind:"page",attrs:{name:"2"}}]},
};
test("a screen that shows one version can go on with another one",async()=>{
  for(const app of Object.keys(sources)) {
    const room=await Model.create(loro,id,sources[app]), model=new Model(loro,{id,peer:100,bytes:room.snapshot()}), [first,second]=model.list();
    if(app==="jadawel") {
      model.set(first.id,{"c:0:0":"11","c:0:1":null,"c:5:5":"new"});
      model.create("sheet",{attrs:{name:"Extra"}});
      model.remove(second.id);
    } else if(app==="nosos") {
      model.edit(first.id,"other words");
      model.format(second.id,0,5,"bold",true);
      model.move(second.id,{after:null});
      model.create("paragraph",{after:first.id,text:"between"});
    } else if(app!=="wathaeq") { model.edit(model.list()[1].id,"other words"); model.remove(model.list().at(-1)!.id); }
    for(const [from,to] of [[room,model],[model,room]]) {
      const shown=new Outline(app,undefined);
      shown.apply(from.outline.whole());
      shown.apply(to.outline.since(from.outline));
      assert.deepEqual(shown.whole().upserts.map((n:any)=>({...n,parent:n.parent??null})),to.outline.whole().upserts.map((n:any)=>({...n,parent:n.parent??null})),app);
    }
  }
});
for(const what of ["settled","brought back"]) for(const order of ["first","last"]) test("what the room has "+what+" stands over what was made right behind the value before it, if that comes "+order,async()=>{
  const room=await Model.create(loro,id,sources.jadawel), {id:sheet}=room.list()[0], before=room.doc.frontiers(), start=room.snapshot();
  const bob=new Model(loro,{id,peer:2**50,bytes:start}), cell="c:0:0";
  for(const {update} of bob.set(sheet,{[cell]:"=2"})) room.take(update);
  // Another number could not be closer: the room has the lowest one, and this is the highest.
  const other=new Model(loro,{id,peer:Number.MAX_SAFE_INTEGER,bytes:room.snapshot()}), [{update:right}]=other.set(sheet,{[cell]:"=7"});
  const {update:newer}=what==="settled"?room.settle(crypto.randomUUID(),{target:sheet,cell,value:"=8"}):room.back(before);
  const wanted=what==="settled"?"=8":"10";
  for(const update of order==="first"?[right]:[newer,right]) bob.take(update);
  if(order==="first") bob.take(newer);
  room.take(right);
  assert.deepEqual([bob.get(sheet).attrs[cell],room.get(sheet).attrs[cell]],[wanted,wanted]);
});
for(const value of ["=9",null]) test((value?"an edit":"an emptied cell")+" from before the numbers were divided is listed if it loses to what puts a value right at the same time",async()=>{
  const room=await Model.create(loro,id,sources.jadawel), {id:sheet}=room.list()[0], cell="c:0:0";
  const bob=new Model(loro,{id,peer:2**50,bytes:room.snapshot()});
  for(const {update} of bob.set(sheet,{[cell]:"=2"})) room.take(update);
  const bytes=room.snapshot(), [right]=new Model(loro,{id,peer:2**40-1,bytes}).set(sheet,{[cell]:"10"}), [old]=new Model(loro,{id,peer:100,bytes}).set(sheet,{[cell]:value});
  for(const [one,two] of [[{...right,peer:2**40-1},{...old,peer:100}],[{...old,peer:100},{...right,peer:2**40-1}]]) {
    const there=new Model(loro,{id,peer:1,bytes});
    for(const {update,peer,counter} of [one,two]) there.admit(update,peer,counter);
    // It had seen the value, and nobody can say which of them is newer. So whoever is asked can put it back.
    assert.deepEqual([there.get(sheet).attrs[cell],there.conflicts],["10",[{target:sheet,cell,lost:value??"",kept:"10"}]]);
  }
});
test("an emptied cell that loses to a later edit of somebody with a number of today is no conflict",async()=>{
  const room=await Model.create(loro,id,sources.jadawel), {id:sheet}=room.list()[0], cell="c:0:0", bytes=room.snapshot();
  const [clear]=new Model(loro,{id,peer:2**50,bytes}).set(sheet,{[cell]:null}), [edit]=new Model(loro,{id,peer:2**50+2,bytes}).set(sheet,{[cell]:"=9"});
  for(const order of [[[clear,2**50],[edit,2**50+2]],[[edit,2**50+2],[clear,2**50]]] as [any,number][][]) {
    const there=new Model(loro,{id,peer:1,bytes});
    for(const [{update,counter},peer] of order) there.admit(update,peer,counter);
    assert.deepEqual([there.get(sheet).attrs[cell],there.conflicts],["=9",[]]);
  }
});
async function open(app:string,count=3):Promise<Peers> {
  const room=await Model.create(loro,id,sources[app]);
  const bytes=room.snapshot();
  const peers=Array.from({length:count},(_,i)=>new Model(loro,{id,peer:100+i,bytes}));
  const find=(ref:string)=>room.list().find((n:any)=>n.attrs.ref===ref)!.id;
  for(const p of peers) {
    p.waiting=[];
    p.sent=(ops:any)=>p.waiting.push(...ops);
  }
  // Everybody works on the same version. Then the room takes the changes one by one.
  const sync=()=>{
    for(const [i,p] of peers.entries()) for(const {update} of p.waiting.splice(0)) {
      room.admit(update,100+i);
      for(const other of peers) if(other!==p) other.take(update);
    }
    for(const p of peers) assert.deepEqual(p.list(),room.list());
    // The screen is drawn from patches alone. It has to end up as the document itself.
    for(const p of [room,...peers]) assert.deepEqual(p.list(),new Model(loro,{id,peer:9,bytes:p.snapshot()}).list());
  };
  return {room,peers,sync,find};
}
const refused=async(app:string,change:(doc:any,find:(ref:string)=>any)=>void,code:string)=>{
  const {room}=await open(app,0);
  const writer=new Model(loro,{id,peer:55,bytes:room.snapshot()});
  const before=writer.doc.oplogVersion();
  change(writer.doc,ref=>writer.doc.getTree("nodes").getNodes({withDeleted:false}).find((n:any)=>n.data.get("attr:ref")===ref));
  writer.doc.commit();
  assert.throws(()=>room.admit(writer.doc.export({mode:"update",from:before}),55),{message:code});
};
const text=(m:any,node:string)=>m.get(node).text;

test("Nosos: three people write in different and in the same paragraphs",async()=>{
  const {room,peers:[a,b,c],sync,find}=await open("nosos");
  const [p0,p1,p2]=["p0","p1","p2"].map(find);
  a.sent(a.edit(p1,"First longer paragraph"));
  b.sent(b.edit(p1,"First paragraph!"));
  c.sent(c.edit(p2,"Second paragraph, still here"));
  c.sent(c.edit(p0,"بسم الله الرحمن"));
  sync();
  assert.equal(text(room,p1),"First longer paragraph!");
  assert.equal(text(room,p2),"Second paragraph, still here");
  assert.equal(text(room,p0),"بسم الله الرحمن");
  // One deletes a paragraph while another types in its neighbour and a third adds one between.
  a.sent(a.remove(p1));
  b.sent(b.edit(p2,"2nd paragraph, still here"));
  const {id:fresh,ops}=c.create("paragraph",{after:p1,attrs:{dir:"rtl"},text:"فقرة جديدة"});
  c.sent(ops);
  sync();
  assert.deepEqual(room.list().filter((n:any)=>n.kind==="paragraph").map((n:any)=>n.id),[p0,fresh,p2]);
  assert.equal(text(room,find("t3.0.0")),"cell");
});
test("Nosos: formatting and typing at the same place both stay, and a mark never splits a character",async()=>{
  const {room,peers:[a,b],sync,find}=await open("nosos",2);
  const p1=find("p1");
  a.sent(a.format(p1,6,15,"bold",true));
  b.sent(b.edit(p1,"🙂First para🙂graph"));
  sync();
  assert.deepEqual(room.get(p1).runs,[{text:"🙂First "},{text:"para🙂graph",marks:{bold:"true"}}]);
  a.sent(a.format(p1,7,17,"bold",false));
  sync();
  assert.equal(room.get(p1).runs,undefined);
});
test("Nosos: splitting and joining paragraphs keeps what others typed meanwhile",async()=>{
  const {room,peers:[a,b],sync,find}=await open("nosos",2);
  const p1=find("p1");
  const cut=a.split(p1,5);
  a.sent(cut.ops);
  b.sent(b.edit(p1,"The First paragraph"));
  sync();
  assert.equal(text(room,p1),"The First");
  assert.equal(text(room,cut.id)," paragraph");
  a.sent(a.join(cut.id));
  sync();
  assert.equal(text(room,p1),"The First paragraph");
  assert.equal(room.get(cut.id),undefined);
});
test("Jadawel: values and formulas on several sheets, and one winner per cell",async()=>{
  const {room,peers:[a,b,c],sync,find}=await open("jadawel");
  const [s1,s2]=["s1","s2"].map(find);
  a.sent(a.set(s1,{"c:0:0":"11","c:5:2":"=SUM(A1:B1)"}));
  b.sent(b.set(s1,{"c:0:1":"٢٥"}));
  c.sent(c.set(s2,{"c:0:0":"=Budget!A2*2","c:1:0":"ملاحظة"}));
  sync();
  const one=room.get(s1).attrs, two=room.get(s2).attrs;
  assert.deepEqual([one["c:0:0"],one["c:0:1"],one["c:1:0"],one["c:5:2"]],["11","٢٥","=A1+B1","=SUM(A1:B1)"]);
  assert.deepEqual([two["c:0:0"],two["c:1:0"]],["=Budget!A2*2","ملاحظة"]);
  a.sent(a.set(s1,{"c:0:0":"100"}));
  b.sent(b.set(s1,{"c:0:0":"=B1"}));
  c.sent(c.set(s1,{"c:1:0":null}));
  sync();
  assert.ok(["100","=B1"].includes(room.get(s1).attrs["c:0:0"]));
  assert.equal(room.get(s1).attrs["c:1:0"],undefined);
});
test("Shara2e7: moving, resizing and rewriting shapes on several slides",async()=>{
  const {room,peers:[a,b,c],sync,find}=await open("shara2e7");
  const [title,body,s1,s2,thanks]=["s1.7","s1.8","s1","s2","s2.7"].map(find);
  a.sent(a.set(title,{at:"50,60"}));
  b.sent(b.set(title,{size:"400,90",angle:"15"}));
  b.sent(b.edit(title,"New title"));
  c.sent(c.edit(thanks,"شكرًا لكم"));
  c.sent(c.move(s2,{after:null}));
  sync();
  assert.deepEqual({...room.get(title).attrs,ref:undefined},{at:"50,60",size:"400,90",angle:"15",ref:undefined});
  assert.equal(text(room,title),"New title");
  assert.equal(text(room,thanks),"شكرًا لكم");
  assert.deepEqual(room.list().filter((n:any)=>n.kind==="slide").map((n:any)=>n.id),[s2,s1]);
  // A position is one value: two drags never leave the shape at the x of one and the y of the other.
  a.sent(a.set(body,{at:"1,2"}));
  b.sent(b.set(body,{at:"3,4"}));
  sync();
  assert.ok(["1,2","3,4"].includes(room.get(body).attrs.at));
  a.sent(a.remove(s1));
  b.sent(b.edit(body,"typed on a slide that is gone"));
  sync();
  assert.deepEqual(room.list().map((n:any)=>n.id),[s2,thanks]);
});
test("Rosoom: nodes, connectors and labels on several pages",async()=>{
  const {room,peers:[a,b,c],sync,find}=await open("rosoom");
  const [n1,n2,e3,g1]=["n1","n2","e3","g1"].map(find);
  assert.deepEqual([room.get(e3).attrs.from,room.get(e3).attrs.to],[n1,n2]);
  a.sent(a.set(n1,{at:"20,30"}));
  b.sent(b.set(n1,{fill:"#ffeeaa"}));
  b.sent(b.edit(e3,"and then"));
  const made=c.create("node",{parent:g1,attrs:{at:"5,5",size:"80,40"},text:"تفصيل"});
  c.sent(made.ops);
  c.sent(c.create("connector",{parent:g1,attrs:{from:made.id,to:"200,40"}}).ops);
  sync();
  assert.deepEqual([room.get(n1).attrs.at,room.get(n1).attrs.fill],["20,30","#ffeeaa"]);
  assert.equal(text(room,e3),"and then");
  assert.equal(room.list().filter((n:any)=>n.parent===g1).length,2);
  // The connector stays when its node goes. It ends at nothing that is still there.
  a.sent(a.remove(n2));
  b.sent(b.set(e3,{stroke:"#000000"}));
  sync();
  assert.equal(room.get(room.get(e3).attrs.to),undefined);
  assert.equal(room.get(e3).attrs.stroke,"#000000");
});
test("Wathaeq: notes on several pages leave the signed revision as it is",async()=>{
  const {room,peers:[a,b,c],sync,find}=await open("wathaeq");
  const [p1,p2]=["a0","b1"].map(find);
  a.sent(a.create("highlight",{parent:p1,attrs:{areas:"0.1,0.2,0.5,0.03;0.1,0.24,0.3,0.03",color:"#ffee00"},text:"راجع هذا"}).ops);
  b.sent(b.create("note",{parent:p1,attrs:{at:"0.5,0.5"},text:"Check the total"}).ops);
  c.sent(c.create("comment",{parent:p2,attrs:{at:"0.2,0.9"},text:"ok"}).ops);
  sync();
  const kinds=(page:string)=>room.list().filter((n:any)=>n.parent===page).map((n:any)=>n.kind).sort();
  assert.deepEqual([kinds(p1),kinds(p2)],[["highlight","note"],["comment"]]);
  assert.equal(room.revision,"9f".repeat(32));
  await refused("wathaeq",(_,find)=>find("a0").data.set("attr:name","9"),"protected");
  await refused("wathaeq",doc=>doc.getTree("nodes").move(doc.getTree("nodes").roots()[1].id,undefined,0),"protected");
  await refused("wathaeq",doc=>doc.getTree("nodes").delete(doc.getTree("nodes").roots()[0].id),"protected");
  await refused("wathaeq",doc=>doc.getMap("doc_meta").set("revision","00".repeat(32)),"protected");
});

test("an update that breaks the shape of the document is refused",async()=>{
  await refused("nosos",doc=>doc.getMap("hidden").set("a","b"),"protected");
  await refused("nosos",doc=>doc.getMap("review_threads").set("a","{}"),"protected");
  await refused("nosos",(_,find)=>find("p0").data.set("node_kind","slide"),"protected");
  await refused("nosos",(_,find)=>find("p0").data.set("attr:onclick","x"),"protected");
  await refused("nosos",(_,find)=>find("p0").data.set("attr:dir","sideways"),"protected");
  await refused("nosos",doc=>doc.getTree("nodes").createNode().data.set("entity_id",crypto.randomUUID()),"protected");
  await refused("nosos",doc=>doc.getText("text:"+crypto.randomUUID()).insert(0,"kept out of sight"),"protected");
  await refused("nosos",(doc,find)=>{
    const node=doc.getTree("nodes").createNode();
    node.data.set("entity_id",find("p0").data.get("entity_id"));node.data.set("node_kind","paragraph");
  },"protected");
  await refused("nosos",(doc,find)=>doc.getText("text:"+find("p0").data.get("entity_id"))
    .mark({start:0,end:3},"link","javascript:alert(1)"),"protected");
  await refused("jadawel",(doc,find)=>doc.getText("text:"+find("s1").data.get("entity_id")).insert(0,"x"),"protected");
  await refused("jadawel",(_,find)=>find("s1").data.set("attr:c:0:0","x".repeat(32769)),"protected");
});
test("an update of another writer, a gap and a repeat are refused",async()=>{
  const {room}=await open("nosos",0);
  const w=new Model(loro,{id,peer:55,bytes:room.snapshot()});
  const p=room.list()[0].id;
  const [one]=w.edit(p,"أ"), [two]=w.edit(p,"أب");
  const fresh=()=>new Model(loro,{id,peer:1,bytes:room.snapshot()});
  assert.throws(()=>fresh().admit(one.update,56),{message:"foreign_client_id"});
  assert.throws(()=>fresh().admit(two.update,55),{message:"need_base"});
  room.admit(one.update,55);
  assert.throws(()=>room.admit(one.update,55),{message:"duplicate_conflict"});
});
test("a long paste goes in pieces that each fit one frame",async()=>{
  const {room,peers:[a],sync,find}=await open("nosos",1);
  const long="🙂ب\n".repeat(20000);
  const ops=a.edit(find("p1"),long);
  assert.ok(ops.length>1);
  for(const op of ops) assert.ok(op.intent.length<60000 && op.update.length<2**20);
  a.sent(ops);
  sync();
  assert.equal(text(room,find("p1")),long);
});
test("comments and suggestions stay on their words, for editors and for people who only see the text",async()=>{
  const {room,find}=await open("nosos",0);
  const p1=find("p1");
  const writer=new Model(loro,{id,peer:55,bytes:room.snapshot()});
  const pin=writer.pin({target:p1,start:6,end:15});              // "paragraph"
  const seen=room.doc.frontiers();
  for(const op of writer.edit(p1,"The very First paragraph")) room.admit(op.update,55);
  room.review({kind:"comment",id:"c1",text:"which one?",anchor:pin},"actor-a");
  // The reader saw the text before the edit and has no document of their own.
  room.review({kind:"comment",id:"c2",text:"plural",suggestion:"paragraphs",anchor:room.shift({target:p1,start:6,end:15},seen)},"actor-b");
  const at=(n:number)=>{const {anchor}=room.threads()[n];return [...text(room,p1)].slice(anchor.start,anchor.end).join("");};
  assert.deepEqual([at(0),at(1)],["paragraph","paragraph"]);
  room.review({kind:"reply",id:"r1",thread:"c1",text:"this one"},"actor-b");
  room.review({kind:"resolve",id:"r2",thread:"c1",resolved:true},"actor-a");
  assert.deepEqual(room.threads()[0].replies,[{id:"r1",actor:"actor-b",text:"this one"}]);
  assert.equal(room.threads()[0].resolved,true);
  writer.take(room.doc.export({mode:"update",from:writer.doc.oplogVersion()}));
  assert.deepEqual(writer.threads(),room.threads());
  for(const op of writer.edit(p1,"The very First ")) room.admit(op.update,55);
  assert.deepEqual(room.threads().map((t:any)=>t.detached),[true,true]);
  for(const op of writer.remove(p1)) room.admit(op.update,55);
  assert.deepEqual(room.threads().map((t:any)=>t.detached),[true,true]);
  assert.throws(()=>room.review({kind:"comment",id:"c3",text:"x",anchor:{target:p1,start:0,end:0}},"a"),{message:"invalid"});
});
test("a clean copy has no deleted text, writer or operation in it",async()=>{
  const {room,find}=await open("nosos",0);
  const p1=find("p1");
  const w=new Model(loro,{id,peer:123456789,bytes:room.snapshot()});
  for(const op of [...w.edit(p1,"secret words"),...w.edit(p1,"public")]) room.admit(op.update,123456789);
  const clean=JSON.stringify({...room.outline.whole(),threads:room.threads()});
  assert.ok(clean.includes("public"));
  for(const word of ["secret","First paragraph","123456789","peer","counter"]) assert.ok(!clean.includes(word),word);
  // The patch that readers get after the change has only what is there now.
  const [op,...more]=w.edit(p1,"");
  assert.equal(more.length,0);
  const patch=room.admit(op.update,123456789);
  assert.deepEqual(patch,{upserts:[{id:p1,text:""}],removed:[],threads:false});
  const screen=new Outline("nosos");
  screen.apply(JSON.parse(clean));
  screen.apply(patch);
  assert.deepEqual(screen.list(),room.list());
});
test("pasted lines and a split are one edit, and each new paragraph looks like the first",async()=>{
  const {room,peers:[a,b],sync,find}=await open("nosos",2);
  const first=find("p0"), pasted=a.insert(first,4,8,["🙂 one","two","three "]);
  assert.equal(pasted.ops.length,1);
  a.sent(pasted.ops);
  b.sent(b.edit(find("p1"),"First paragraph, meanwhile"));
  sync();
  for(const peer of [room,a,b]) assert.deepEqual(peer.outline.children.get("").slice(0,4).map((id:string)=>peer.get(id).text),
    ["بسم 🙂 one","two","three ","First paragraph, meanwhile"]);
  assert.equal(b.get(pasted.id).attrs.dir,"rtl");
  assert.equal(b.get(pasted.id).attrs.ref,undefined);
  const split=b.split(find("p2"),6);
  assert.equal(split.ops.length,1);
  b.sent(split.ops);
  sync();
  assert.equal(a.get(split.id).text," paragraph");
});
test("what the room would refuse is refused before it is written",async()=>{
  const {peers:[a]}=await open("jadawel",1), sheet=a.list()[0].id, before=a.stamp().vector;
  for(const attrs of [{"c:0:0":"x".repeat(40000)},{at:"1,2"},{dir:"up"},{"c:0:0":5}]) assert.throws(()=>a.set(sheet,attrs),/invalid/);
  a.cells=100000;
  assert.throws(()=>a.set(sheet,{"c:9:9":"1"}),/budget_exceeded/);
  assert.deepEqual(a.stamp().vector,before);
  // Something in place of what is there needs no room, and neither does taking it away.
  assert.equal(a.set(sheet,{"c:0:0":"11"}).length,1);
  assert.equal(a.set(sheet,{"c:0:0":null}).length,1);
});

/** Two people, from the same version. `room` takes what the first wrote, then the second's. */
const admitted=(room:any,update:Uint8Array,peer:number)=>{ room.admit(update,peer); return room.conflicts; };
async function meet(first:(m:any,s:string)=>any,second:(m:any,s:string)=>any) {
  const {room,peers:[a,b],find}=await open("jadawel",2);
  const sheet=find("s1"), one=first(a,sheet), two=second(b,sheet);
  for(const {update} of one) assert.deepEqual(admitted(room,update,100),[]);
  return {room,sheet,conflicts:two.flatMap(({update}:any)=>admitted(room,update,101))};
}
test("Jadawel: of two formulas for one cell at the same time, the one that lost is told",async()=>{
  const cell="c:1:0";
  const {room,sheet,conflicts:[clash,...more]}=await meet((m,s)=>m.set(s,{[cell]:"=A1*B1"}),(m,s)=>m.set(s,{[cell]:"=SUM(A1:B1)"}));
  assert.equal(more.length,0);
  assert.equal(clash.kept,room.get(sheet).attrs[cell]);
  assert.deepEqual([clash.target,clash.cell],[sheet,cell]);
  assert.deepEqual([clash.lost,clash.kept].sort(),["=A1*B1","=SUM(A1:B1)"]);
  // The later of two edits by one person has a later time, so either of the two can win.
  for(const [x,y] of [[2,1],[1,2]]) {
    const write=(name:string,times:number)=>(m:any,s:string)=>Array.from({length:times},(_,i)=>m.set(s,{[cell]:"="+name+i})).flat();
    const {room,sheet,conflicts}=await meet(write("a",x),write("b",y));
    const now=room.get(sheet).attrs[cell], lost=new Set(conflicts.map(c=>c.lost));
    assert.ok(!lost.has(now));
    assert.ok(lost.has(now[1]==="a"?"=b"+(y-1):"=a"+(x-1)),"the last formula of the other one");
  }
});
test("Jadawel: a formula that somebody deletes at the same time is told as well",async()=>{
  for(const [first,second] of [["=A1*B1",null],[null,"=A1*B1"]]) {
    const {room,sheet,conflicts}=await meet((m,s)=>m.set(s,{"c:1:0":first}),(m,s)=>m.set(s,{"c:1:0":second}));
    const now=room.get(sheet).attrs["c:1:0"];
    // These two have numbers from before they were divided, so an emptied cell that lost is told as well.
    assert.deepEqual(conflicts,[{target:sheet,cell:"c:1:0",...now===undefined?{lost:"=A1*B1",kept:null}:{lost:"",kept:"=A1*B1"}}]);
  }
});
/** What one person does, and what the other one does in the same update after having seen it. */
async function bundle(work:(a:any,b:any,sheet:string)=>void) {
  const {room,peers:[a,b],find}=await open("jadawel",2), sheet=find("s1");
  const from=b.doc.oplogVersion(), pass=(update:Uint8Array)=>{ room.admit(update,100); return update; };
  work({set:(value:string|null)=>a.set(sheet,{"c:1:0":value}).map(({update}:any)=>pass(update))},b,sheet);
  const conflicts=admitted(room,b.doc.export({mode:"update",from}),101);
  return {room,sheet,conflicts};
}
test("Jadawel: a cell that was changed and changed back was written as well",async()=>{
  const cell="c:1:0", {peers:[start]}=await open("jadawel",1), old=start.list()[0].attrs[cell];
  assert.equal(typeof old,"string");
  // Whoever writes three times has the later time, so the one formula of the other one is lost.
  const back=(m:any,s:string)=>["=2","=3",old].flatMap(value=>m.set(s,{[cell]:value}));
  const {conflicts}=await meet(back,(m,s)=>m.set(s,{[cell]:"=SUM(A1)"}));
  assert.deepEqual(conflicts.map(({lost,kept})=>[lost,kept]),[["=SUM(A1)",old]]);
  // An empty cell that got a value and lost it again.
  const none="c:7:7";
  const gone=await meet((m,s)=>["=2",null].flatMap(value=>m.set(s,{[none]:value})),(m,s)=>m.set(s,{[none]:"=SUM(A1)"}));
  assert.deepEqual(gone.conflicts.map(({lost,kept})=>[lost,kept]),[["=SUM(A1)",null]]);
});
test("Jadawel: each change in one update is held to what its writer had seen by then",async()=>{
  // They write somewhere else, get the other formula, and only then replace it: nothing is lost.
  const later=await bundle((a,b,sheet)=>{
    b.set(sheet,{"c:0:1":"5"});
    for(const update of a.set("=A1*2")) b.take(update);
    b.set(sheet,{"c:1:0":"=A1*3"});
  });
  assert.equal(later.room.get(later.sheet).attrs["c:1:0"],"=A1*3");
  assert.deepEqual(later.conflicts,[]);
  // The other way round, the first change did not know.
  const sooner=await bundle((a,b,sheet)=>{
    const [update]=a.set("=A1*2");
    b.set(sheet,{"c:1:0":"=A1*3"});
    b.take(update);
    b.set(sheet,{"c:0:1":"5"});
  });
  assert.equal(sooner.conflicts.length,1);
  assert.deepEqual([sooner.conflicts[0].lost,sooner.conflicts[0].kept].sort(),["=A1*2","=A1*3"]);
});
test("Jadawel: an update that begins inside a change, and a value that had lost before",async()=>{
  const cell="c:1:0", {room,peers:[a,b,c],find}=await open("jadawel",3), sheet=find("s1");
  // Loro joins edits that follow each other into one change, and the second update begins inside it.
  const [one,two]=["=A1*3","=A1*4"].flatMap(value=>b.set(sheet,{[cell]:value}));
  assert.deepEqual(admitted(room,one.update,101),[]);
  for(const {update} of ["=9","=8","=7"].flatMap(value=>a.set(sheet,{[cell]:value}))) room.admit(update,100);
  assert.deepEqual(admitted(room,two.update,101).map(({lost,kept}:any)=>[lost,kept]),[["=A1*4","=7"]]);
  // Somebody replaces what they see. What lost against that before is not lost once more.
  const seen=room.snapshot(), d=new Model(loro,{id,peer:777,bytes:seen});
  assert.deepEqual(admitted(room,c.set(sheet,{[cell]:"=0"})[0].update,102).map((x:any)=>x.lost),["=0"]);
  assert.deepEqual(d.set(sheet,{[cell]:"=B1"}).flatMap(({update}:any)=>admitted(room,update,777)),[]);
  assert.equal(room.get(sheet).attrs[cell],"=B1");
});
test("Jadawel: other cells, equal values, and what somebody had seen are no conflict",async()=>{
  const other=await meet((m,s)=>m.set(s,{"c:0:0":"11"}),(m,s)=>m.set(s,{"c:0:1":"21"}));
  assert.deepEqual(other.conflicts,[]);
  const same=await meet((m,s)=>m.set(s,{"c:0:0":"11"}),(m,s)=>m.set(s,{"c:0:0":"11"}));
  assert.deepEqual(same.conflicts,[]);
  const name=await meet((m,s)=>m.set(s,{name:"Plan"}),(m,s)=>m.set(s,{name:"Actual"}));
  assert.deepEqual(name.conflicts,[]);
  const {room,peers:[a,b],find}=await open("jadawel",2), sheet=find("s1");
  for(const {update} of a.set(sheet,{"c:0:0":"=B1"})){ room.admit(update,100); b.take(update); }
  for(const {update} of b.set(sheet,{"c:0:0":"=B1*2"})) assert.deepEqual(admitted(room,update,101),[]);
  // Somebody who was away writes twice. The second time replaces only their own.
  for(const {update} of a.set(sheet,{"c:1:0":"=B1+1"})) room.admit(update,100);
  const away=[...b.set(sheet,{"c:0:1":"5"}),...b.set(sheet,{"c:0:1":"6"})];
  for(const {update} of away) assert.deepEqual(admitted(room,update,101),[]);
});
