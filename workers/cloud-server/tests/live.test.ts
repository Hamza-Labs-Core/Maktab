import test from "node:test";
import assert from "node:assert/strict";
import { apply, initial, project, authorize, can, identify, validateUpgrade } from "../src/live.ts";
import { edit } from "../../../crates/maktab-web/js/live-model.mjs";

for (const app of ["nosos", "jadawel", "shara2e7", "rosoom", "wathaeq"]) {
  test(app + " concurrent inserts, deleted content, cursor and comments", () => {
    const doc = initial(app, {"1":"removed"});
    const range = {target:"1",start:0,end:1};
    const commit = (event, actor="one", role="editor") => apply(doc, {id:crypto.randomUUID(),...event},actor,role);
    commit({kind:"comment",anchor:range,text:"reply here",actor:"other"});
    const base = project(doc,"editor").fields["1"];
    commit(edit("1",base,""));
    const clean = project(doc,"viewer");
    assert.equal(clean.fields["1"].text,"");
    assert.equal(clean.comments[0].actor,"one");
    assert.equal(clean.comments[0].detached,true);
    const a = edit("1",clean.fields["1"],"ب");
    const b = edit("1",clean.fields["1"],"ت");
    commit(a); commit(b);
    for (const role of ["viewer","commenter"]) {
      const data = project(doc,role);
      assert.ok(!JSON.stringify(data).includes("removed"));
      assert.equal([...data.fields["1"].text].length,2);
      assert.throws(()=>commit(a,"other",role));
    }
    const reply = {kind:"reply",thread:clean.comments[0].id,text:"ok"};
    commit(reply,"two","commenter");
    assert.throws(()=>commit(reply,"three","viewer"));
    assert.throws(()=>commit({...reply,delta:"hidden edit"},"two","commenter"));
    const rev=doc.rev;
    assert.throws(()=>commit({kind:"presence",anchor:{...range,target:["1"]}}));
    commit({kind:"presence",anchor:{...range,end:0}});
    assert.equal(doc.rev,rev);
    assert.throws(()=>commit({kind:"presence",anchor:{...range,target:"missing"}}));
    commit({kind:"resolve",thread:clean.comments[0].id,resolved:true});
    assert.equal(doc.comments[0].resolved,true);
  });
}
test("expired links, stopped rooms, downgraded users, wrong origin and protocol fail closed", async () => {
  const meta={owner:"owner", grants:{two:{role:"commenter",expires:200}}, links:{test:{expires:120}}};
  assert.equal(authorize(meta,{sub:"two"},100),"commenter");
  assert.equal(authorize(meta,{sub:"two"},200),null);
  assert.equal(authorize(meta,{link:"test"},119),"viewer");
  assert.equal(authorize(meta,{link:"test"},120),null);
  assert.equal(authorize({...meta,stopped:true},{sub:"owner"},100),null);
  assert.equal(can("viewer","edit"),false);
  assert.equal(can("commenter","invite"),false);
  const headers = {origin:"https://example.org",upgrade:"websocket","sec-websocket-protocol":"maktab.live.v1"};
  assert.ok(validateUpgrade(new Headers(headers),headers.origin));
  assert.ok(!validateUpgrade(new Headers(headers),"https://invalid.example"));
  assert.ok(!validateUpgrade(new Headers({...headers,"sec-websocket-protocol":"other"}),headers.origin));
  assert.notEqual(await identify("secret"), "secret");
});

test("a delayed comment and cursor still point at the selected words after a remote prefix",async()=>{
  const {pin}=await import("../../../crates/maktab-web/js/live-model.mjs");
  const doc=initial("nosos",{body:"بسم الله"});
  const anchor=pin(doc.fields.body,{target:"body",start:4,end:8});
  apply(doc,edit("body",doc.fields.body,"🙂 بسم الله"),"two","editor");
  const at={target:"body",start:6,end:10};
  apply(doc,{kind:"comment",id:crypto.randomUUID(),text:"ok",anchor},"one","commenter");
  assert.deepEqual(doc.comments[0].anchor,at);
  assert.deepEqual(apply(doc,{kind:"presence",id:crypto.randomUUID(),anchor},"one","commenter").anchor,at);
  apply(doc,edit("body",doc.fields.body,"🙂 بسم الل"),"two","editor");
  assert.equal(doc.comments[0].detached,false);
  assert.equal(doc.comments[0].anchor.end,9);
});
test("an overflow editor watches until an editor slot becomes available",async()=>{
  const {seat}=await import("../src/live.ts");
  assert.equal(seat("editor",99),"editor");
  assert.equal(seat("editor",100),"viewer");
  assert.equal(seat("viewer",0),"viewer");
  assert.equal(seat("commenter",100),"commenter");
});
