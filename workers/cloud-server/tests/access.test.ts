import test from "node:test";
import assert from "node:assert/strict";
import { Net, origin } from "./harness.ts";
import { authorize, granted, tenantOf } from "../src/live.ts";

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
  assert.deepEqual(net.store.row.policy.joined??{},{});
  assert.equal((await enter(net,made.url,"bob")).status,200);
  assert.deepEqual([net.store.row.policy.grants,net.store.row.policy.joined],[{},{bob:[made.link]}]);
  const bob=net.join("bob");
  await net.settle();
  bob.edit((m:any)=>m.edit(m.list()[0].id,"By Bob"));
  await net.settle();
  // Without the link, there is no invitation either.
  await ask(net,"alice","revoke",{link:made.link});
  await net.settle(()=>bob.status==="revoked");
  assert.deepEqual(net.store.row.policy.joined,{});
  assert.equal((await enter(net,made.url,"bob")).status,403);
});
test("a link never takes a role away, and only the password opens one that has it",async t=>{
  const net=await paper(); t.after(()=>net.close());
  net.grant("bob","editor");
  const made=await link(net,{role:"commenter",password:"open sesame"});
  assert.equal((await enter(net,made.url,"carol",{password:"wrong"})).status,403);
  assert.equal(net.store.row.policy.joined?.carol,undefined);
  for(const who of ["alice","bob","carol"]) assert.equal((await enter(net,made.url,who,{password:"open sesame"})).status,200);
  const {grants,joined}=net.store.row.policy;
  // Who has a link and an invitation has both, and the owner needs neither.
  assert.deepEqual([Object.keys(grants),joined],[["bob"],{bob:[made.link],carol:[made.link]}]);
  assert.equal((await ask(net,"bob","room")).role,"editor");
  assert.deepEqual((await ask(net,"alice","access")).people.map((p:any)=>[p.subject,p.role,p.link??null]),
    [["bob","editor",null],["carol","commenter",made.link]]);
  // An invitation of her own outlives the link.
  await ask(net,"alice","invite",{subject:"carol",role:"commenter",expires:soon()});
  await ask(net,"alice","revoke",{link:made.link});
  assert.equal((await ask(net,"carol","projection")).role,"commenter");
  for(const role of ["owner","admin",7]) assert.equal((await link(net,{role})).status,403);
  assert.equal((await ask(net,"alice","link",{role:"viewer",expires:Date.now()-1})).status,403);
});
for(const [how,direct] of [["revoked","viewer"],["over","commenter"]] as const) test("a link that lets somebody edit gives back what they had before when it is "+how,async t=>{
  const net=await paper(); t.after(()=>net.close());
  await ask(net,"alice","invite",{subject:"bob",role:direct,expires:soon()});
  const wide=await link(net,{role:"editor"}), narrow=await link(net,{role:"viewer"});
  assert.equal((await enter(net,wide.url,"bob")).status,200);
  assert.equal((await enter(net,wide.url,"bob")).status,200);
  const bob=net.join("bob");
  await net.settle();
  assert.equal(bob.role,"editor");
  assert.equal(net.store.row.policy.grants.bob.role,direct);
  assert.equal(net.store.row.policy.joined.bob.length,1);
  if(how==="revoked") await ask(net,"alice","revoke",{link:wide.link});
  else {
    net.store.row.policy.links[wide.link].expires=Date.now()-1;
    // The next thing that anybody does shows it.
    await ask(net,"alice","access",{history:false});
  }
  await net.settle(()=>bob.role===direct && bob.status==="saved");
  assert.throws(()=>bob.edit((m:any)=>m.edit(m.list()[0].id,"no")));
  // To take the invitation back as well leaves nothing, whatever other links there are.
  await ask(net,"alice","revoke",{subject:"bob"});
  await net.settle(()=>bob.status==="revoked");
  assert.ok(Object.hasOwn(net.store.row.policy.links,narrow.link));
});
test("the role that counts is the highest of those that have not ended",()=>{
  const now=1000, one="1".repeat(64), two="2".repeat(64);
  const meta=(more:any)=>({owner:"alice",grants:{bob:{role:"commenter" as const,expires:2000}},joined:{bob:[one,two]},
    links:{[one]:{role:"viewer" as const,expires:3000},[two]:{role:"editor" as const,expires:1500}},...more});
  const role=(m:any,at=now)=>authorize(m,{sub:"bob"},at);
  assert.deepEqual([role(meta({})),role(meta({}),1500),role(meta({}),2000),role(meta({}),3000)],["editor","commenter","viewer",null]);
  assert.deepEqual(granted(meta({}),"bob",now),{role:"editor",expires:1500,link:two});
  assert.equal(role(meta({links:{}})),"commenter");
  assert.equal(role(meta({grants:{},links:{}})),null);
  assert.equal(role(meta({stopped:true})),null);
  // A name that every object has is nobody.
  for(const sub of ["constructor","__proto__","toString"]) assert.equal(authorize(meta({}),{sub},now),null);
});
test("a reader who is here learns at once whether earlier versions are for them",async t=>{
  const net=await paper(); t.after(()=>net.close());
  net.grant("vera","viewer"); net.grant("bob","editor");
  const v=net.join("vera"), bob=net.join("bob");
  await net.settle();
  assert.deepEqual([v.history,bob.history],[false,true]);
  const open=net.sockets.length, told=()=>net.sent("vera").filter(m=>m.includes('"policy"')).map(m=>JSON.parse(m));
  await ask(net,"alice","access",{history:true});
  await net.settle(()=>v.history===true);
  assert.equal((await ask(net,"vera","versions")).status,200);
  await ask(net,"alice","access",{history:false});
  await net.settle(()=>v.history===false);
  assert.equal((await ask(net,"vera","versions")).status,403);
  assert.deepEqual(told().map(({kind,history}:any)=>[kind,history]),[["policy",true],["policy",false]]);
  // Nobody had to connect again, and what changed nothing for her was not told.
  await ask(net,"alice","invite",{subject:"erin",role:"viewer",expires:soon()});
  await net.settle();
  assert.deepEqual([net.sockets.length,told().length],[open,2]);
  assert.ok(v.events.some((e:any)=>e.kind==="policy"));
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
  assert.deepEqual([Object.keys(net.store.row.policy.grants),net.store.row.policy.joined],[[a+"peer"],undefined]);
});
test("a link of an organization opens nothing for anybody outside it",async t=>{
  const net=await paper(); t.after(()=>net.close());
  net.store.row.policy.owner=a+"owner";
  for(const role of ["viewer","editor"]) {
    const made=await ask(net,a+"owner","link",{role,expires:soon()});
    // Not without an account, not from another organization, not with an account of Maktab itself.
    for(const who of ["",b+"peer","carol"]) assert.deepEqual(await enter(net,made.url,who),{status:403,cookie:undefined,error:"denied"},role+" "+who);
    assert.equal([...net.storage.keys()].filter(key=>key.startsWith("ticket/")).length,0);
    const {status,cookie}=await enter(net,made.url,a+role);
    assert.deepEqual([status,cookie],[200,undefined]);
    assert.equal((await ask(net,a+role,"projection")).role,role);
    // A ticket from before the document was one of an organization is worth nothing either.
    assert.equal(authorize(net.store.row.policy,{link:made.link},Date.now()),null);
    assert.equal(authorize({...net.store.row.policy,owner:"alice"},{link:made.link},Date.now()),"viewer");
  }
  assert.equal((await enter(net,origin+"/s/"+"0".repeat(96),a+"x")).status,403);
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
