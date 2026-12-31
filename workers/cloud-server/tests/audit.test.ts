import test from "node:test";
import assert from "node:assert/strict";
import { csv, follow, jsonExport, recordHash, verify } from "../../../crates/maktab-web/js/live-audit.mjs";
import { whole } from "../../../crates/maktab-web/js/live-company.mjs";

const id=(byte:string)=>"00000000-0000-0000-0000-0000000000"+byte, nil=id("00");
const region="me-ksa", tenant=id("11");
// The same two records, counted by an encoder that is not ours. `maktab-crypto` gives the same.
const first={seq:1,prev:"00".repeat(32),time_ms:1800000000000,actor:id("22"),event:"upload_published",target:id("33"),outcome:"success",policy:1,op:id("44"),
  hash:"7011c8d24e5c2f0a21558d7550a97dff21dc56bac028d545881729a7b552ffb4"};
const second={seq:2,prev:first.hash,time_ms:1800000000250,actor:nil,event:"access_denied",target:id("33"),outcome:"denied",policy:1,op:id("45"),
  hash:"01ace37da0d48d6a64ba402df9ff7e26dd9c156295f62252329ff0930c99b0e4"};
async function chain(count:number) {
  const records:any[]=[];
  for(let i=0;i<count;i++) records.push(await follow({region,tenant},records.at(-1),{time_ms:1800000000000+i,actor:id("22"),event:"login",target:nil,outcome:"success",policy:1,op:id("44")}));
  return {region,tenant,head:{seq:count,hash:records.at(-1).hash},records};
}

test("a record has the hash that the servers give it",async()=>{
  for(const record of [first,second]) assert.equal(await recordHash({region,tenant},record),record.hash);
  assert.deepEqual(await verify({region,tenant,head:{seq:2,hash:second.hash},records:[first,second]}),{ok:true,seq:2});
});
test("whatever is changed, moved, dropped or added is found, at its number",async()=>{
  const good=await chain(6);
  assert.deepEqual(await verify(good),{ok:true,seq:6});
  const spoil=async(change:(log:any)=>void)=>{ const log=structuredClone(good); change(log); return verify(log); };
  for(const [key,value] of Object.entries({time_ms:1,actor:nil,event:"logout",target:id("55"),outcome:"denied",policy:2,op:id("46"),hash:"ab".repeat(32),prev:"cd".repeat(32)}))
    assert.deepEqual(await spoil(log=>{ log.records[2][key]=value; }),{ok:false,seq:3},key);
  assert.deepEqual(await spoil(log=>{ log.records.splice(1,1); }),{ok:false,seq:2});
  assert.deepEqual(await spoil(log=>{ [log.records[3],log.records[4]]=[log.records[4],log.records[3]]; }),{ok:false,seq:4});
  assert.deepEqual(await spoil(log=>{ log.records.pop(); }),{ok:false,seq:6});
  assert.deepEqual(await spoil(log=>{ log.records.length=0; }),{ok:false,seq:1});
  assert.deepEqual(await spoil(log=>{ log.head={seq:5,hash:log.records[4].hash}; }),{ok:false,seq:6});
  assert.deepEqual(await spoil(log=>{ log.head.hash="ef".repeat(32); }),{ok:false,seq:6});
  // The log of another organization or region is not this one.
  assert.deepEqual(await spoil(log=>{ log.tenant=id("12"); }),{ok:false,seq:1});
  assert.deepEqual(await spoil(log=>{ log.region="eu"; }),{ok:false,seq:1});
  assert.deepEqual(await spoil(log=>{ log.records[0].seq="1"; }),{ok:false,seq:1});
  assert.deepEqual(await spoil(log=>{ log.records[1].actor="?"; }),{ok:false,seq:2});
});
test("whoever changes a record has to change every one after it",async()=>{
  const log=await chain(4);
  log.records[1].outcome="denied";
  log.records[1].hash=await recordHash(log,log.records[1]);
  assert.deepEqual(await verify(log),{ok:false,seq:3});
});
test("the files have every record, and no cell that a spreadsheet would run",async()=>{
  const log=await chain(3), lines=csv(log.records).split("\r\n");
  assert.equal(lines[0],"seq,time,event,outcome,actor,target,policy,op,prev,hash");
  assert.equal(lines.length,5);
  assert.match(lines[1],/^1,2027-01-15T08:00:00\.000Z,login,success,/);
  assert.match(csv([{...log.records[0],event:'=HYPERLINK("x")',outcome:"a,b"}]),/,"'=HYPERLINK\(""x""\)","a,b",/);
  const again=JSON.parse(jsonExport(log));
  assert.deepEqual([again.format,await verify(again)],["maktab.audit.v1",{ok:true,seq:3}]);
});
test("a log without a last record has nothing in it",async()=>{
  assert.deepEqual(await verify({region,tenant,head:null,records:[]}),{ok:true,seq:0});
  assert.deepEqual(await verify({region,tenant,head:null,records:[first]}),{ok:false,seq:1});
});
test("no cell runs as a formula, whatever stands before the sign",async()=>{
  const [record]=(await chain(1)).records, event=(words:string)=>csv([{...record,event:words}]).split("\r\n").slice(1).join("\r\n");
  for(const start of ["=","+","-","@"," =","  @","\t=","\n=","\r=","\r\n +","\t","\n","\r"]) assert.ok(/,"?'/.test(event(start+"1+1")),JSON.stringify(start));
  for(const words of ["login","a=b"," plain","1-1"]) assert.ok(!event(words).includes("'"),words);
});
/** A server that has `count` records, gives `size` at a time and writes one for each time it is asked. */
async function server(count:number,size:number) {
  const all=(await chain(count)).records, asked:number[]=[];
  return {all,asked,get:async(after:number)=>{
    asked.push(after);
    all.push(await follow({region,tenant},all.at(-1),{time_ms:1800000001000,actor:id("22"),event:"audit_read",target:nil,outcome:"success",policy:1,op:id("44")}));
    return structuredClone({region,tenant,head:{seq:all.length,hash:all.at(-1).hash},records:all.filter(r=>r.seq>after).slice(0,size)});
  }};
}
test("the whole chain is read, page by page, while it grows",async()=>{
  const {all,asked,get}=await server(25,10), log=await whole(get);
  assert.deepEqual(asked,[0,10,20]);
  assert.equal(log.records.length,28);
  assert.deepEqual(await verify(log),{ok:true,seq:28});
  assert.equal(all.length,28);
});
test("a server that repeats itself or never ends is not asked for ever",async()=>{
  // The same page again: what it says is there is not what it gives, and the check finds that.
  const good=await chain(5), stuck={...good,head:{seq:9,hash:good.head.hash}};
  let asked=0;
  const log=await whole(async()=>{ asked++; return structuredClone(stuck); });
  assert.equal(asked,2);
  assert.equal((await verify(log)).ok,false);
  const [record]=good.records;
  await assert.rejects(whole(async(after:number)=>({region,tenant,head:{seq:after+2,hash:record.hash},records:[{...record,seq:after+1}]})),{message:"long"});
  assert.deepEqual((await whole(async()=>({region,tenant,head:null,records:[]}))).records,[]);
});
