import test from "node:test";
import assert from "node:assert/strict";
import { Replica } from "../../../crates/maktab-web/js/replica.mjs";
import { initial, apply, project } from "../src/live.ts";

test("three writers converge after an offline Arabic edit and an acknowledgment lost on reload", async () => {
  const doc=initial("nosos",{body:"أ"});
  const saved=[],sent=[],statuses=[];
  const replica=new Replica(async queue=>saved.push(structuredClone(queue)),event=>sent.push(event),s=>statuses.push(s));
  await replica.receive(project(doc,"editor"));
  await replica.write("body","أب");
  assert.equal(saved[0][0].id,sent[0].id);
  assert.equal(statuses.at(-1),"local");
  const first=sent.shift();
  apply(doc,first,"one","editor");
  const again=new Replica(async()=>{},e=>sent.push(e),()=>{},saved.at(-1));
  await again.receive(project(doc,"editor"));
  assert.equal(again.fields.body.text,"أب");
  assert.equal(sent.shift().id,first.id);
  const peers=[replica,again,new Replica(async()=>{},e=>sent.push(e),()=>{})];
  for (const p of peers) await p.receive({...project(doc,"editor"),ack:first.id});
  sent.length=0;
  for (const [i,p] of peers.entries()) await p.write("body","أب"+["ج","د","هـ"][i]);
  for (const [i,e] of sent.entries()) apply(doc,e,String(i),"editor");
  for (const [i,p] of peers.entries()) {
    await p.receive({...project(doc,"editor"),ack:sent[i].id});
    assert.equal(p.fields.body.text,doc.fields.body.text);
  }
  assert.equal(statuses.at(-1),"saved");
});
test("a failed journal never sends or claims a save", async()=>{
  const sent=[],status=[];
  const r=new Replica(async()=>{throw Error("full");},e=>sent.push(e),s=>status.push(s));
  await r.receive(project(initial("nosos",{body:"a"}),"editor"));
  status.length=0;
  await assert.rejects(r.write("body","b"));
  assert.deepEqual(sent,[]);
  assert.ok(!status.includes("local") && !status.includes("saved"));
});

test("a delayed paint never deletes a peer's insertion that this writer has not seen",async()=>{
  const doc=initial("nosos",{body:"a"});
  const sent=[];
  const r=new Replica(async()=>{},e=>sent.push(e),()=>{});
  const base=project(doc,"editor");
  await r.receive(base);
  const prior=structuredClone(r.fields.body);
  const other=new Replica(async()=>{},e=>apply(doc,e,"other","editor"),()=>{});
  await other.receive(base);
  await other.write("body","ab");
  await r.receive(project(doc,"editor"));
  const rendered=await r.write("body","ac",prior);
  assert.equal(rendered.text,"ac");
  assert.deepEqual(sent[0].remove,[]);
  apply(doc,sent[0],"one","editor");
  assert.equal(doc.fields.body.text,"acb");
  await r.receive({...project(doc,"editor"),ack:sent[0].id});
  assert.equal(r.fields.body.text,"acb");
});
