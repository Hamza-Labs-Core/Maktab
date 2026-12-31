// maktab.collab.v1: a 36 byte header, then deterministic CBOR (RFC 8949, 4.2.1) or the raw
// bytes of one update. The Rust side is crates/maktab-protocol/src/collab. Both are held to
// tests/fixtures/collab/frames.txt.
export const PROTOCOL="maktab.collab.v1";
export const CODEC="loro_v1";
export const SCHEMA_VERSION=1;
export const EPOCH=1;
/** The server writes as this one. A person's writer number is a random one above it. */
export const GENESIS_PEER=1;
export const LIMITS={max_control_bytes:65536,max_presence_bytes:4096,max_update_bytes:1048576,max_cbor_depth:32,max_expanded_ops:4096};

const HEADER=36, MAX_ITEMS=64;
const KINDS=["","hello","welcome","offer","update","ack","need","snapshot","reset","error","presence","ping","pong"];
const STAMP={codec:"text",schema:"uint",epoch:"uint",vector:"bytes",frontier:"bytes"};
const NONCE={nonce:"uint"};
// "?" marks what may be left out. Any other key is refused, so nothing travels along unseen.
const FIELDS={
  hello:{codec:"text",schema:"uint",peer:"uint",vector:"bytes",frontier:"bytes",last_lsn:"uint",generation:"uint",capabilities:"uint"},
  welcome:{session:"uuid",codec:"text",schema:"uint",head_lsn:"uint",floor_lsn:"uint",vector:"bytes",generation:"uint",
    limits:Object.fromEntries(Object.keys(LIMITS).map(key=>[key,"uint"])),heartbeat_ms:"uint"},
  offer:{op_id:"uuid",peer:"uint",base:STAMP,intent:"bytes",bytes:"uint",sha256:"digest",policy_rev:"uint",
    lsn:"uint?",actor:"uuid?",counter:"uint?"},
  ack:{op_id:"uuid",lsn:"uint",sha256:"digest",vector:"bytes"},
  need:{after_lsn:"uint",vector:"bytes",reason:"text"},
  snapshot:{checkpoint_id:"uuid",at_lsn:"uint",stamp:STAMP,digest:"digest",size:"uint",manifest:"digest",pending_digest:"digest?"},
  reset:{reason:"text",current_epoch:"uint",checkpoint_id:"uuid",floor_lsn:"uint"},
  error:{code:"text",retryable:"bool",op_id:"uuid?",policy_rev:"uint?"},
  presence:{session:"uuid",tick:"uint",focus:"text",selection:"bytes?",ghost:"bytes?",viewport:"bytes?",following:"uuid?"},
  ping:NONCE,pong:NONCE,
};
const encoder=new TextEncoder();
const decoder=new TextDecoder("utf-8",{fatal:true,ignoreBOM:true});
const need=(ok,code="invalid_frame")=>{ if(!ok) throw Error(code); };

// `handles` of crates/maktab-protocol/src/comments.rs. Both are held to tests/fixtures/collab/mentions.json.
const HANDLE=/(?<![\p{Alphabetic}\p{N}_.@:-])@([a-zA-Z0-9_][a-zA-Z0-9_.@:-]*)/gu;
/** Whom a comment names, as it was typed: each once, and at most twenty. An address in the text
    is no name, and neither is the mark at the end of a sentence. */
export function handles(text) {
  const found=new Set();
  for(const [,name] of text.matchAll(HANDLE)) {
    const handle=name.replace(/[.:@-]+$/,"");
    if(handle.length<=200) found.add(handle);
    if(found.size===20) break;
  }
  return [...found];
}

const uuidPattern=/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;
export const isUuid=value=>typeof value==="string" && uuidPattern.test(value);
function uuidBytes(value) {
  need(isUuid(value));
  return Uint8Array.from(value.replaceAll("-","").match(/../g),pair=>parseInt(pair,16));
}
export function uuidText(bytes) {
  const hex=Array.from(bytes,b=>b.toString(16).padStart(2,"0")).join("");
  return [hex.slice(0,8),hex.slice(8,12),hex.slice(12,16),hex.slice(16,20),hex.slice(20,32)].join("-");
}
export const same=(a,b)=>a.length===b.length && a.every((v,i)=>v===b[i]);
export const sha256=async bytes=>new Uint8Array(await crypto.subtle.digest("SHA-256",bytes));

async function v5(doc,...parts) {
  const chunks=[uuidBytes(doc),...parts];
  const all=new Uint8Array(chunks.reduce((n,c)=>n+c.length,0));
  let at=0;
  for(const c of chunks){all.set(c,at);at+=c.length;}
  const out=new Uint8Array(await crypto.subtle.digest("SHA-1",all)).slice(0,16);
  out[6]=out[6]&15|80;
  out[8]=out[8]&63|128;
  return uuidText(out);
}
/** `mint_op_id` of crates/maktab-collab/src/identity.rs. */
export function opId(doc,peer,counter) {
  const numbers=new DataView(new ArrayBuffer(16));
  numbers.setBigUint64(0,BigInt(peer));
  numbers.setBigUint64(8,BigInt(counter));
  return v5(doc,encoder.encode("maktab:op:v1:"),new Uint8Array(numbers.buffer));
}
/** `mint_entity_id` of the same file. */
export const entityId=(doc,digest,ref)=>v5(doc,encoder.encode("maktab:entity:v1:"),digest,encoder.encode(":"+ref));

function head(out,major,value) {
  need(Number.isSafeInteger(value) && value>=0);
  const top=major<<5;
  if(value<24) out.push(top|value);
  else if(value<256) out.push(top|24,value);
  else if(value<65536) out.push(top|25,value>>8,value&255);
  else if(value<2**32) out.push(top|26,value>>>24,value>>>16&255,value>>>8&255,value&255);
  else {
    out.push(top|27);
    for(let shift=56n;shift>=0n;shift-=8n) out.push(Number(BigInt(value)>>shift&255n));
  }
}
function put(out,major,bytes) {
  head(out,major,bytes.length);
  for(const b of bytes) out.push(b);
}
const byKey=([a],[b])=>a.length-b.length || (a<b?-1:1);
function write(out,type,value) {
  if(typeof type==="object") {
    need(value && typeof value==="object" && Object.keys(value).every(key=>Object.hasOwn(type,key)));
    const entries=Object.entries(type).filter(([key,t])=>value[key]!==undefined || !String(t).endsWith("?")).sort(byKey);
    head(out,5,entries.length);
    for(const [key,t] of entries){
      put(out,3,encoder.encode(key));
      write(out,typeof t==="string"?t.replace("?",""):t,value[key]);
    }
  } else if(type==="uint") head(out,0,value);
  else if(type==="bool"){ need(typeof value==="boolean"); out.push(value?0xf5:0xf4); }
  else if(type==="text"){ need(typeof value==="string"); put(out,3,encoder.encode(value)); }
  else if(type==="uuid") put(out,2,uuidBytes(value));
  else {
    need(value instanceof Uint8Array && (type!=="digest" || value.length===32));
    put(out,2,value);
  }
}

class Reader {
  constructor(bytes){ this.bytes=bytes; this.at=0; }
  take(n) {
    need(n<=this.bytes.length-this.at);
    return this.bytes.subarray(this.at,this.at+=n);
  }
  head() {
    const [first]=this.take(1);
    const major=first>>5, info=first&31;
    if(major===7){ need(info===20 || info===21); return [7,info===21]; }
    if(info<24) return [major,info];
    need(info<28);
    const size=1<<info-24;
    let value=0n;
    for(const b of this.take(size)) value=value<<8n|BigInt(b);
    // Only the shortest form is valid. JavaScript is exact up to 2^53.
    need(value>=[24n,256n,65536n,2n**32n][info-24] && value<=BigInt(Number.MAX_SAFE_INTEGER));
    return [major,Number(value)];
  }
  value(depth=0) {
    need(depth<=LIMITS.max_cbor_depth);
    const [major,n]=this.head();
    if(major===0 || major===7) return n;
    if(major===2) return this.take(n).slice();
    if(major===3) return this.text(n);
    need((major===4 || major===5) && n<=MAX_ITEMS);
    if(major===4) return Array.from({length:n},()=>this.value(depth+1));
    const map=new Map();
    let last;
    for(let i=0;i<n;i++) {
      const [kind,length]=this.head();
      need(kind===3);
      const key=this.text(length);
      need(last===undefined || byKey([last],[key])<0 && last!==key);
      map.set(last=key,this.value(depth+1));
    }
    return map;
  }
  text(n) {
    try { return decoder.decode(this.take(n)); } catch { throw Error("invalid_frame"); }
  }
}
function shape(type,value) {
  if(typeof type==="object") {
    need(value instanceof Map);
    const out={};
    for(const [key,t] of Object.entries(type)) {
      if(!value.has(key)){ need(String(t).endsWith("?")); continue; }
      out[key]=shape(typeof t==="string"?t.replace("?",""):t,value.get(key));
      value.delete(key);
    }
    need(!value.size);
    return out;
  }
  if(type==="uint") need(typeof value==="number");
  else if(type==="bool") need(typeof value==="boolean");
  else if(type==="text") need(typeof value==="string");
  else need(value instanceof Uint8Array && (type==="bytes" || value.length===(type==="uuid"?16:32)));
  return type==="uuid"?uuidText(value):value;
}
const most=kind=>kind==="update"?LIMITS.max_update_bytes:kind==="presence"?LIMITS.max_presence_bytes:LIMITS.max_control_bytes;

export function encodeFrame(doc,epoch,seq,kind,body) {
  // Only a HELLO comes before the two sides agreed on an epoch.
  need(KINDS.indexOf(kind)>0 && (epoch===0)===(kind==="hello") && seq>0);
  let payload=body;
  if(kind!=="update") {
    const out=[];
    write(out,FIELDS[kind],body);
    payload=Uint8Array.from(out);
  }
  need(payload.length<=most(kind),"budget_exceeded");
  const out=new Uint8Array(HEADER+payload.length), view=new DataView(out.buffer);
  out.set([0x4d,0x4b,1,KINDS.indexOf(kind)]);
  view.setUint16(6,HEADER);
  out.set(uuidBytes(doc),8);
  view.setUint32(24,epoch);
  view.setUint32(28,seq);
  view.setUint32(32,payload.length);
  out.set(payload,HEADER);
  return out;
}

export function decodeFrame(bytes,doc) {
  need(bytes.length>=HEADER && bytes[0]===0x4d && bytes[1]===0x4b && bytes[2]===1 && bytes[3]>0 && bytes[3]<KINDS.length);
  const view=new DataView(bytes.buffer,bytes.byteOffset,bytes.byteLength);
  const kind=KINDS[bytes[3]], epoch=view.getUint32(24), seq=view.getUint32(28), size=view.getUint32(32);
  const from=uuidText(bytes.subarray(8,24));
  need(view.getUint16(4)===0 && view.getUint16(6)===HEADER && size===bytes.length-HEADER && size<=most(kind) &&
    seq>0 && (epoch===0)===(kind==="hello") && (!doc || from===doc));
  const payload=bytes.slice(HEADER);
  if(kind==="update") return {doc:from,epoch,seq,kind,body:payload};
  const reader=new Reader(payload);
  const value=reader.value();
  need(reader.at===payload.length);
  return {doc:from,epoch,seq,kind,body:shape(FIELDS[kind],value)};
}

/** Numbers the frames of one connection. An offer and its update always go one after the other. */
export class Outbound {
  constructor(doc,epoch=EPOCH,seq=0){ Object.assign(this,{doc,epoch,seq}); }
  frame(kind,body) { return encodeFrame(this.doc,kind==="hello"?0:this.epoch,++this.seq,kind,body); }
  async offer(meta,update) {
    const digest=await sha256(update);
    const seq=this.seq;
    try {
      return [this.frame("offer",{...meta,bytes:update.length,sha256:digest}),this.frame("update",update)];
    } catch(error) { this.seq=seq; throw error; }
  }
}
/** Accepts the frames of one connection in order, and gives an offer out with its update. */
export class Inbound {
  constructor(doc,seq=0){ Object.assign(this,{doc,seq,offer:null}); }
  async next(bytes) {
    const frame=decodeFrame(bytes,this.doc);
    need(frame.seq===this.seq+1 && (frame.kind==="update")===!!this.offer);
    this.seq=frame.seq;
    if(frame.kind==="offer"){ this.offer=frame; return null; }
    if(frame.kind!=="update") return frame;
    const offer=this.offer;
    this.offer=null;
    need(offer.epoch===frame.epoch && offer.body.bytes===frame.body.length && same(offer.body.sha256,await sha256(frame.body)));
    return {...offer,update:frame.body};
  }
}
