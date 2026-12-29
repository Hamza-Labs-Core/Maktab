import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { Inbound, Outbound, decodeFrame, encodeFrame, entityId, opId, sha256 } from "../../../crates/maktab-web/js/live-wire.mjs";

const uuid=(n:number)=>n.toString(16).padStart(32,"0").replace(/^(.{8})(.{4})(.{4})(.{4})(.{12})$/,"$1-$2-$3-$4-$5");
const fill=(n:number)=>new Uint8Array(32).fill(n);
const doc=uuid(1), op=uuid(0xaa01), session=uuid(0xcc03), checkpoint=uuid(0xdd04);
const raw=new Uint8Array([10,20,30,40]);
const stamp={codec:"loro_v1",schema:1,epoch:2,vector:new Uint8Array([1,2,3]),frontier:new Uint8Array([4,5])};
const hash=new Uint8Array(32);
raw.forEach((b,i)=>{hash[i]=(b+i)&255;});
// The same twelve frames, in the same order, as `sample_frames` in the Rust test
// crates/maktab-protocol/tests/wire_vectors.rs. Both read this one file.
const samples:[number,string,any][]=[
  [0,"hello",{codec:"loro_v1",schema:1,peer:42,vector:new Uint8Array([1,2]),frontier:new Uint8Array([3,4]),last_lsn:17,generation:9,capabilities:3}],
  [2,"welcome",{session,codec:"loro_v1",schema:1,head_lsn:20,floor_lsn:5,vector:new Uint8Array([9,8,7]),generation:9,
    limits:{max_control_bytes:65536,max_presence_bytes:4096,max_update_bytes:1048576,max_cbor_depth:32,max_expanded_ops:4096},heartbeat_ms:10000}],
  [2,"offer",{op_id:op,peer:42,base:stamp,intent:new TextEncoder().encode('{"kind":"set_metadata","key":"k","value":"v"}'),
    bytes:4,sha256:hash,lsn:21,actor:uuid(0xbb02),policy_rev:3}],
  [2,"update",raw],
  [2,"ack",{op_id:op,lsn:21,sha256:hash,vector:new Uint8Array([9,8,7,6])}],
  [2,"need",{after_lsn:17,vector:new Uint8Array([1,2]),reason:"missing_tail"}],
  [2,"snapshot",{checkpoint_id:checkpoint,at_lsn:20,stamp,digest:fill(0x11),size:4096,manifest:fill(0x22),pending_digest:fill(0x33)}],
  [3,"reset",{reason:"shallow_compaction",current_epoch:3,checkpoint_id:checkpoint,floor_lsn:20}],
  [2,"error",{op_id:op,code:"foreign_client_id",retryable:false,policy_rev:4}],
  [2,"presence",{session,tick:55,focus:"block:1",selection:new Uint8Array([1,2,3]),viewport:new Uint8Array([4,5]),following:uuid(0xee05)}],
  [2,"ping",{nonce:0x12345678}],
  [2,"pong",{nonce:0x12345678}],
];
const golden=()=>readFileSync("tests/fixtures/collab/frames.txt","utf8").trim().split("\n").map(line=>line.trim().split(" "));

test("all twelve frames match the vectors that the Rust codec is held to",()=>{
  const lines=golden();
  assert.equal(lines.length,samples.length);
  for(const [i,[epoch,kind,body]] of samples.entries()) {
    const bytes=encodeFrame(doc,epoch,i+1,kind,body);
    assert.deepEqual([kind,Buffer.from(bytes).toString("hex")],lines[i]);
    assert.deepEqual(decodeFrame(bytes,doc),{doc,epoch,seq:i+1,kind,body});
  }
  // The 36 bytes that wire_vectors.rs has had from the start.
  assert.equal(Buffer.from(encodeFrame(doc,2,3,"update",new Uint8Array([0xde,0xad,0xbe,0xef]))).toString("hex"),
    "4d4b0104000000240000000000000000000000000000000100000002000000030000000 4deadbeef".replace(" ",""));
});

test("operation and entity ids are those the Rust engine mints",async()=>{
  // RFC 4122 version 5 over "maktab:op:v1:" + peer + counter, and over the source digest.
  const {createHash}=await import("node:crypto");
  const v5=(...parts:Uint8Array[])=>{
    const h=createHash("sha1").update(Buffer.from(doc.replaceAll("-",""),"hex"));
    for(const p of parts) h.update(p);
    const b=h.digest().subarray(0,16);
    b[6]=b[6]&15|80; b[8]=b[8]&63|128;
    return b.toString("hex").replace(/^(.{8})(.{4})(.{4})(.{4})(.{12})$/,"$1-$2-$3-$4-$5");
  };
  const numbers=Buffer.alloc(16);
  numbers.writeBigUInt64BE(2n**53n-1n,0); numbers.writeBigUInt64BE(7n,8);
  assert.equal(await opId(doc,2**53-1,7),v5(Buffer.from("maktab:op:v1:"),numbers));
  assert.equal(await entityId(doc,fill(9),"sheet:1"),v5(Buffer.from("maktab:entity:v1:"),fill(9),Buffer.from(":sheet:1")));
});

test("malformed, oversized and non-canonical frames are refused",()=>{
  const good=encodeFrame(doc,2,1,"ping",{nonce:5});
  const bad=(change:(b:Uint8Array)=>void)=>{const b=good.slice();change(b);return b;};
  const payload=(kind:number,bytes:number[])=>{
    const out=new Uint8Array(36+bytes.length);
    out.set(good.subarray(0,36));out[3]=kind;
    new DataView(out.buffer).setUint32(32,bytes.length);
    out.set(bytes,36);
    return out;
  };
  const cases:Record<string,Uint8Array>={
    magic:bad(b=>{b[0]=0;}),version:bad(b=>{b[2]=2;}),kind:bad(b=>{b[3]=13;}),flags:bad(b=>{b[5]=1;}),
    header:bad(b=>{b[7]=35;}),length:bad(b=>{b[35]++;}),short:good.subarray(0,20),
    // {nonce:1,nonce:1}, 5 written in two bytes, an indefinite map, an unknown key, a tail
    duplicate:payload(11,[0xa2,0x65,...Buffer.from("nonce"),1,0x65,...Buffer.from("nonce"),1]),
    wide:payload(11,[0xa1,0x65,...Buffer.from("nonce"),0x18,5]),
    indefinite:payload(11,[0xbf,0x65,...Buffer.from("nonce"),1,0xff]),
    unknown:payload(11,[0xa2,0x63,...Buffer.from("url"),1,0x65,...Buffer.from("nonce"),1]),
    tail:payload(11,[0xa1,0x65,...Buffer.from("nonce"),1,0]),
    missing:payload(11,[0xa0]),
    negative:payload(11,[0xa1,0x65,...Buffer.from("nonce"),0x20]),
    deep:payload(11,Array(40).fill(0x81)),
    zero:bad(b=>{b[31]=0;}),
  };
  for(const [name,bytes] of Object.entries(cases)) assert.throws(()=>decodeFrame(bytes,doc),{message:"invalid_frame"},name);
  assert.throws(()=>decodeFrame(good,uuid(2)),{message:"invalid_frame"});
  assert.throws(()=>encodeFrame(doc,2,1,"presence",{session,tick:1,focus:"x".repeat(5000)}),{message:"budget_exceeded"});
  assert.throws(()=>encodeFrame(doc,2,1,"update",new Uint8Array(2**20+1)),{message:"budget_exceeded"});
  assert.throws(()=>encodeFrame(doc,2,1,"ping",{nonce:-1}),{message:"invalid_frame"});
  assert.throws(()=>encodeFrame(doc,0,1,"ping",{nonce:1}),{message:"invalid_frame"});
});

test("an offer and its update stay together and in order",async()=>{
  const out=new Outbound(doc,2);
  const meta={op_id:op,peer:42,base:stamp,intent:new Uint8Array([1]),policy_rev:0};
  const [offer,update]=await out.offer(meta,raw);
  const ping=out.frame("ping",{nonce:1});
  assert.deepEqual([offer,update,ping].map(b=>decodeFrame(b,doc).seq),[1,2,3]);
  const take=new Inbound(doc);
  assert.equal(await take.next(offer),null);
  const event=await take.next(update);
  assert.deepEqual(event!.update,raw);
  assert.equal(event!.body.op_id,op);
  assert.deepEqual(event!.body.sha256,await sha256(raw));
  assert.equal((await take.next(ping))!.kind,"ping");
  const refused=async(...frames:Uint8Array[])=>{
    const fresh=new Inbound(doc);
    await assert.rejects(async()=>{for(const f of frames) await fresh.next(f);},{message:"invalid_frame"});
  };
  await refused(update);            // an update that nothing announced
  await refused(offer,ping);        // something in between
  await refused(offer,offer);
  const other=encodeFrame(doc,2,2,"update",new Uint8Array([10,20,30,41]));
  await refused(offer,other);       // not the announced bytes
});
