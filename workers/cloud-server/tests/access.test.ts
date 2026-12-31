import test from "node:test";
import assert from "node:assert/strict";
import { Net, origin } from "./harness.ts";
import { authorize, tenantOf } from "../src/live.ts";

const soon=()=>Date.now()+3600000;
const paper=()=>Net.create("nosos",[{ref:"a",kind:"paragraph",text:"First"}]);
const ask=async(net:Net,who:string,leaf:string,body?:any)=>{ const res=await net.http(who,"/v1/live/"+net.id+"/"+leaf,body); return {status:res.status,...await res.json() as any}; };
/** Open a link, signed in as somebody or not at all. */
const enter=async(net:Net,url:string,who="",body:any={})=>{
  const res=await net.room.fetch(new Request(origin+new URL(url).pathname,{method:"POST",body:JSON.stringify(body),
    headers:{"content-type":"application/json",origin,...who && {"x-who":who}}}));
  return {status:res.status,cookie:res.headers.get("set-cookie")?.split(";")[0],...await res.json() as any};
};
const link=(net:Net,body:any)=>ask(net,"alice","link",{expires:soon(),...body});
const a="o."+"a".repeat(32)+".", b="o."+"b".repeat(32)+".";

test("whoever may comment gets the names to call people by, without their account ids",async t=>{
  const net=await paper(); t.after(()=>net.close());
  net.grant("bob","editor"); net.grant("carol","commenter"); net.grant("vera","viewer");
  net.store.row.policy.grants.gone={role:"editor",expires:Date.now()-1};
  net.join("bob");
  await net.settle();
  const {people}=await ask(net,"carol","people");
  assert.deepEqual(people.map(({role,you,online}:any)=>[role,you,online]),[["owner",false,false],["editor",false,true],["commenter",true,false],["viewer",false,false]]);
  for(const {handle} of people) assert.match(handle,/^[0-9a-f]{12}$/);
  assert.doesNotMatch(JSON.stringify(people),/alice|bob|carol|vera|gone/);
  assert.equal((await ask(net,"vera","people")).status,403);
  // The name reaches the person that it is of.
  const c=net.join("carol");
  await net.settle();
  await c.note({kind:"comment",anchor:{target:c.view.list()[0].id,start:0,end:5},text:"@"+people[1].handle+" please look"});
  await net.settle();
  assert.equal((await ask(net,"bob","mentions")).mentions.length,1);
});
test("the owner sees all that was given away, and nobody else does",async t=>{
  const net=await paper(); t.after(()=>net.close());
  await ask(net,"alice","invite",{subject:"bob",role:"editor",expires:soon()});
  const made=await link(net,{role:"commenter",password:"secret words"});
  const all=await ask(net,"alice","access");
  assert.deepEqual(all.people.map(({subject,role}:any)=>[subject,role]),[["bob","editor"]]);
  assert.deepEqual(all.links.map(({link,role,pass}:any)=>[link,role,pass]),[[made.link,"commenter",true]]);
  assert.equal(all.history,false);
  assert.ok(!JSON.stringify(all).includes(new URL(made.url).pathname.slice(3)),"the secret of a link was given back");
  for(const who of ["bob","mallory"]) assert.equal((await ask(net,who,"access")).status,403);
});
test("another role counts at once, for somebody who is in the room",async t=>{
  const net=await paper(); t.after(()=>net.close());
  await ask(net,"alice","invite",{subject:"bob",role:"editor",expires:soon()});
  const bob=net.join("bob");
  await net.settle();
  assert.equal(bob.role,"editor");
  await ask(net,"alice","invite",{subject:"bob",role:"viewer",expires:soon()});
  await net.settle(()=>bob.role==="viewer" && bob.status==="saved");
  assert.throws(()=>bob.edit((m:any)=>m.edit(m.list()[0].id,"no")));
  await ask(net,"alice","revoke",{subject:"bob"});
  await net.settle(()=>bob.status==="revoked");
});
test("a link that lets people edit asks for an account, and everybody else reads",async t=>{
  const net=await paper(); t.after(()=>net.close());
  const made=await link(net,{role:"editor"});
  const guest=await enter(net,made.url);
  assert.deepEqual([guest.status,guest.offered],[200,"editor"]);
  const read=(leaf:string,init:any={})=>net.room.fetch(new Request(origin+"/v1/live/"+net.id+"/"+leaf,{...init,headers:{cookie:guest.cookie!,origin,"content-type":"application/json"}}));
  assert.equal((await (await read("projection")).json() as any).role,"viewer");
  for(const leaf of ["checkpoint","versions","people","access"]) assert.equal((await read(leaf)).status,403,leaf);
  assert.equal((await read("restore",{method:"POST",body:"{}"})).status,403);
  assert.deepEqual(net.store.row.policy.grants,{});
  assert.deepEqual([(await enter(net,made.url,"bob")).status,net.store.row.policy.grants.bob.role],[200,"editor"]);
  const bob=net.join("bob");
  await net.settle();
  bob.edit((m:any)=>m.edit(m.list()[0].id,"By Bob"));
  await net.settle();
  // Without the link, there is no invitation either.
  await ask(net,"alice","revoke",{link:made.link});
  await net.settle(()=>bob.status==="revoked");
  assert.deepEqual(net.store.row.policy.grants,{});
  assert.equal((await enter(net,made.url,"bob")).status,403);
});
test("a link never takes a role away, and only the password opens one that has it",async t=>{
  const net=await paper(); t.after(()=>net.close());
  net.grant("bob","editor");
  const made=await link(net,{role:"commenter",password:"open sesame"});
  assert.equal((await enter(net,made.url,"carol",{password:"wrong"})).status,403);
  assert.equal(net.store.row.policy.grants.carol,undefined);
  for(const who of ["alice","bob","carol"]) assert.equal((await enter(net,made.url,who,{password:"open sesame"})).status,200);
  const {grants}=net.store.row.policy;
  assert.deepEqual([grants.bob.role,grants.bob.link,grants.carol.role,grants.alice],["editor",undefined,"commenter",undefined]);
  assert.ok(grants.carol.expires<=net.store.row.policy.links[made.link].expires);
  // An invitation of her own outlives the link.
  await ask(net,"alice","invite",{subject:"carol",role:"commenter",expires:soon()});
  await ask(net,"alice","revoke",{link:made.link});
  assert.equal(net.store.row.policy.grants.carol.role,"commenter");
  for(const role of ["owner","admin",7]) assert.equal((await link(net,{role})).status,403);
  assert.equal((await ask(net,"alice","link",{role:"viewer",expires:Date.now()-1})).status,403);
});
test("an organization shares among its own accounts only",async t=>{
  assert.deepEqual([tenantOf(a+"x"),tenantOf("alice"),tenantOf("o.short.x"),tenantOf(undefined)],["a".repeat(32),null,null,null]);
  const net=await paper(); t.after(()=>net.close());
  net.store.row.policy.owner=a+"owner";
  const invite=(subject:string)=>ask(net,a+"owner","invite",{subject,role:"editor",expires:soon()});
  assert.equal((await invite(a+"peer")).status,200);
  for(const outside of [b+"peer","carol"]) assert.equal((await invite(outside)).status,422);
  // Even a policy that says otherwise gives nothing to another organization.
  const policy={owner:a+"owner",grants:{[b+"peer"]:{role:"editor" as const,expires:soon()},carol:{role:"viewer" as const,expires:soon()}},links:{}};
  assert.equal(authorize(policy,{sub:b+"peer"},Date.now()),null);
  assert.equal(authorize(policy,{sub:"carol"},Date.now()),null);
  assert.equal(authorize({...policy,owner:"alice"},{sub:"carol"},Date.now()),"viewer");
  const made=await ask(net,a+"owner","link",{role:"editor",expires:soon()});
  assert.equal((await enter(net,made.url,b+"peer")).status,200);
  assert.deepEqual(Object.keys(net.store.row.policy.grants),[a+"peer"]);
});
test("every change of access names who made it, for the audit log",async t=>{
  const net=await paper(); t.after(()=>net.close());
  await ask(net,"alice","invite",{subject:"bob",role:"viewer",expires:soon()});
  const made=await link(net,{role:"commenter"});
  await enter(net,made.url,"carol");
  await ask(net,"alice","access",{history:true});
  await ask(net,"alice","revoke",{subject:"bob"});
  assert.deepEqual(net.store.events,[{event:"acl_change",actor:"alice"},{event:"acl_change",actor:"alice"},{event:"acl_change",actor:"carol"},
    {event:"acl_change",actor:"alice"},{event:"revocation",actor:"alice"}]);
});
