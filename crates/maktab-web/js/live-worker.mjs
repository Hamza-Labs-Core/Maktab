import { pin } from "./live-model.mjs";
import { Replica } from "./replica.mjs";

const encoder = new TextEncoder();
const post = (kind,value)=>self.postMessage({kind,value,version});
const views=new Map();
let render=0;
let socket,replica,stopped=false,attempt=0,room,version=0;
let serial=Promise.resolve();
function ordered(fn){
  serial=serial.then(fn).catch(()=>{
    stopped=true;
    socket?.close();
    post("status","conflict");
  });
}
function send(event) {
  if(socket?.readyState!==WebSocket.OPEN) return false;
  socket.send(encoder.encode(JSON.stringify(event)));
  return true;
}
function connect() {
  if(stopped) return;
  const url=new URL("/v1/live/"+room+"/room",self.location.origin);
  url.protocol=url.protocol==="https:"?"wss:":"ws:";
  socket=new WebSocket(url,"maktab.live.v1");
  socket.binaryType="arraybuffer";
  socket.onmessage=({data})=>ordered(async()=>{
    const msg=JSON.parse(new TextDecoder().decode(data));
    if(msg.kind==="snapshot") {
      attempt=0;
      await replica.receive(msg);
      views.set(++render,{...replica.fields});
      post("snapshot",{...msg,fields:replica.fields,version,render});
    } else post(msg.kind,msg);
  });
  socket.onclose=({code})=>{
    if(stopped) return;
    replica.sent=null;
    if(code===4003){stopped=true;post("status","revoked");return;}
    post("status","offline");
    setTimeout(connect,Math.min(30000,500*2**attempt++)+Math.random()*300);
  };
}

// A non-extractable key from the page's tab-scoped random seed separates
// offline queues for two people using the same browser.
async function journal(seed) {
  const key=await crypto.subtle.importKey("raw",seed,"AES-GCM",false,["encrypt","decrypt"]);
  const request=indexedDB.open("maktab-live",1);
  request.onupgradeneeded=()=>request.result.createObjectStore("pending");
  const db=await new Promise((ok,fail)=>{request.onsuccess=()=>ok(request.result);request.onerror=fail;});
  const name=room+"."+Array.from(new Uint8Array(await crypto.subtle.digest("SHA-256",seed))).join("-");
  const record=await new Promise((ok,fail)=>{
    const r=db.transaction("pending").objectStore("pending").get(name);
    r.onsuccess=()=>ok(r.result);r.onerror=fail;
  });
  const additionalData=encoder.encode(room);
  const queue=record ? JSON.parse(new TextDecoder().decode(await crypto.subtle.decrypt(
    {name:"AES-GCM",iv:record.iv,additionalData},key,record.bytes))) : [];
  async function store(next) {
    const iv=crypto.getRandomValues(new Uint8Array(12));
    const bytes=await crypto.subtle.encrypt({name:"AES-GCM",iv,additionalData},key,encoder.encode(JSON.stringify(next)));
    await new Promise((ok,fail)=>{
      const tx=db.transaction("pending","readwrite"), records=tx.objectStore("pending");
      if(next.length) records.put({iv,bytes},name); else records.delete(name);
      tx.oncomplete=ok; tx.onabort=fail;
    });
  }
  return new Replica(store,send,status=>post("status",socket?.readyState===WebSocket.OPEN?status:"offline"),queue);
}

self.onmessage=({data})=>ordered(async()=>{
  if(stopped) return;
  if(data.anchor) {
    const field=views.get(data.render)?.[data.anchor.target];
    if(!field) return;
    data.anchor=pin(field,data.anchor);
    delete data.render;
  }
  if(data.kind==="join" && !room) {
    room=data.room;
    replica=await journal(data.seed);
    connect();
  } else if(data.kind==="paint") {
    for(const key of views.keys()) if(key!==data.render && key<=data.seen) views.delete(key);
  } else if(data.kind==="edit") {
    version=data.version;
    const view=views.get(data.render);
    if(!view) throw Error("stale");
    view[data.target]=await replica.write(data.target,data.text,view[data.target]);
  }
  else if(data.kind==="presence") send({...data,id:crypto.randomUUID()});
  else if(["comment","resolve","reply"].includes(data.kind)) await replica.push({...data,id:crypto.randomUUID()});
});
