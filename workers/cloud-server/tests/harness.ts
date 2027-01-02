// The real room and the real client session. Only the database, the blob store, sign-in and
// the network between them are replaced, by the ones in this file.
import { Room } from "../src/room.ts";
import { authorize, edits } from "../src/live.ts";
import { Model } from "../../../crates/maktab-web/js/live-document.mjs";
import { Session } from "../../../crates/maktab-web/js/live-session.mjs";
import { decodeFrame } from "../../../crates/maktab-web/js/live-wire.mjs";
import { createRequire } from "node:module";

export const loro=createRequire(import.meta.url)("loro-crdt");
export const origin="https://example.test";

/** What a room asks of its database and blob store. */
export class MemoryStore {
  row:any; entries:any[]=[]; blobs=new Map<number,Uint8Array>(); signedOut=new Set<string>(); fail=""; trash=false;
  original?:Uint8Array;
  versionRows:any[]=[]; events:any[]=[]; mentions:{subject:string,thread:string,comment:string,seen:boolean}[]=[];
  /** Runs right before the next commit: what somebody else does to the database meanwhile. */
  race:(()=>void)|null=null;
  envelopes=new Map<string,{generation:string,material:string,branches:Map<string,Uint8Array>}>();
  async envelope(subject:string,generation:string,material:string){
    if(!this.envelopes.has(subject)) this.envelopes.set(subject,{generation,material,branches:new Map()});
    const row=this.envelopes.get(subject)!;
    return {generation:row.generation,material:row.material};
  }
  async recoveryGeneration(subject:string){ return this.envelopes.get(subject)?.generation??null; }
  async recoveryList(subject:string){ return [...this.envelopes.get(subject)?.branches.keys()??[]]; }
  async recoveryGet(subject:string,branch:string){ return this.envelopes.get(subject)?.branches.get(branch)?.slice()??null; }
  async recoveryWrite(subject:string,generation:string,branch:string,data:Uint8Array|null){
    const row=this.envelopes.get(subject)!;
    if(row.generation!==generation) throw Error("changed");
    if(!data){ row.branches.delete(branch); return; }
    const all=[...this.envelopes.values()].flatMap(e=>[...e.branches.values()]);
    if(!row.branches.has(branch) && (row.branches.size>=8 || all.length>=32)) throw Object.assign(Error("count"),{code:"MK429"});
    if(all.reduce((n,b)=>n+b.length,data.length)-(row.branches.get(branch)?.length??0)>25000000)
      throw Object.assign(Error("size"),{code:"MK413"});
    row.branches.set(branch,data.slice());
  }
  async read(){ this.trip("read"); return this.trash?null:structuredClone(this.row); }
  async signedIn(digests:string[]){ return new Set(digests.filter(d=>!this.signedOut.has(d))); }
  async base(rev:number){ return this.blobs.get(rev)!.slice(); }
  async source(){ return this.original!.slice(); }
  async since(rev:number,limit:number){ return this.entries.filter(e=>e.rev>rev).slice(0,limit); }
  async find(id:string){ const e=this.entries.find(e=>e.id===id); return e?{rev:e.rev,subject:e.subject,kind:e.kind,update:e.update,peer:e.peer,counter:e.counter,putBack:!!e.putBack,undone:!!e.undone}:null; }
  async writer(peer:number){ return this.entries.find(e=>e.peer===peer)?.subject??null; }
  async commit(entry:any){
    this.trip("commit");
    this.race?.(); this.race=null;
    if(this.trash || entry.rev!==this.row.rev+1) return null;
    if(entry.bytes>25000000 && entry.bytes>this.row.bytes) throw Object.assign(Error("size"),{code:"MK413"});
    // `guard_change` and `role_of` of schema.sql.
    const may=(sub:string)=>authorize(this.row.policy,{sub},Date.now()), role=may(entry.subject);
    if(!edits(role) && !(role==="commenter" && entry.kind!=="edit" && !entry.editorOnly))
      throw Object.assign(Error("permission"),{code:"MK401"});
    if(entry.grant!==undefined && this.envelopes.get(entry.subject)?.generation!==entry.grant) throw Object.assign(Error("permission"),{code:"MK401"});
    this.entries.push(structuredClone(entry));
    if(entry.restoredFrom!==undefined) this.versionRows.push({rev:entry.rev,kind:"restore",subject:entry.subject,restoredFrom:entry.restoredFrom,at:Date.now()});
    const mentions=(entry.mentions??[]).filter((sub:string)=>sub!==entry.subject && may(sub));
    for(const subject of mentions) this.mentions.push({subject,thread:entry.thread,comment:entry.id,seen:false});
    Object.assign(this.row,{rev:entry.rev,bytes:entry.bytes});
    this.trip("answer");
    return {policy:structuredClone(this.row.policy),mentions};
  }
  async conflicts(limit:number){
    const back=(rev:number,c:any)=>this.entries.some(e=>e.rev>rev && e.restored?.some((r:any)=>["target","cell","lost"].every(k=>r[k]===c[k])));
    return structuredClone(this.entries.map(({rev,subject,conflicts=[]})=>({rev,subject,conflicts:conflicts.filter((c:any)=>!back(rev,c))}))
      .filter(e=>e.conflicts.length).slice(-limit).reverse());
  }
  async contested(){ return this.entries.flatMap(e=>(e.conflicts??[]).map(({target,cell}:any)=>({target,cell,rev:e.rev}))); }
  async revisions(ops:{peer:number,counter:number}[]){ return ops.map(op=>this.entries
    .filter(e=>e.peer===op.peer && e.counter<=op.counter).reduce((rev,e)=>Math.max(rev,e.rev),0)); }
  async mentioned(subject:string,limit:number,last?:{at:string,comment:string}){ return this.mentions
    .map((m,i)=>({...m,at:String(i+1)})).filter(m=>m.subject===subject && !m.seen && (!last || Number(m.at)<Number(last.at))).reverse().slice(0,limit)
    .map(({thread,comment,at})=>({thread,comment,at})); }
  async seen(subject:string,comment:string){ for(const m of this.mentions) if(m.subject===subject && m.comment===comment) m.seen=true; }
  async checkpoint(mark:any,bytes:Uint8Array){ this.trip("checkpoint"); this.blobs.set(mark.rev,bytes); this.row.checkpoint=mark; }
  async versions(limit:number,before=Infinity){ this.trip("versions"); return structuredClone(this.versionRows.filter(v=>v.rev<before).sort((a,b)=>b.rev-a.rev).slice(0,limit)); }
  async keepVersion({rev,label,subject}:any){
    this.trip("version");
    const prior=this.versionRows.find(v=>v.rev===rev);
    if(prior){ if(label) Object.assign(prior,{label,subject,kind:prior.kind==="restore"?"restore":"named"}); }
    else this.versionRows.push({rev,kind:label?"named":"auto",...label && {label,subject},at:Date.now()});
  }
  async later(rev:number){
    const first=new Map<number,number>();
    for(const {peer,counter} of this.entries.filter(e=>e.rev>rev)) first.set(peer,Math.min(counter,first.get(peer)??Infinity));
    return [...first].map(([peer,counter])=>({peer,counter}));
  }
  async policy(policy:any,rev:number,event?:any){
    if(rev!==this.row.rev) return false;
    this.events.push(event);
    for(const sub of this.envelopes.keys()) if([policy,this.row.policy].some(p=>!edits(authorize(p,{sub},Date.now())))) this.envelopes.delete(sub);
    this.row.policy=structuredClone(policy);
    if(policy.stopped) this.trash=true;
    return true;
  }
  trip(at:string){ if(this.fail===at){ this.fail=""; throw Error("database"); } }
}

class ServerEnd {
  attachment:any; open=true; seen:any[]=[]; client:any;
  send(data:Uint8Array){
    if(!this.open) throw Error("closed");
    const copy=data.slice();
    this.seen.push(copy);
    queueMicrotask(()=>this.client.onmessage?.({data:copy.buffer}));
  }
  close(code=1000){ if(this.open){ this.open=false; this.seen.push(code); queueMicrotask(()=>this.client.end(code)); } }
  serializeAttachment(value:any){ this.attachment=structuredClone(value); if(JSON.stringify(value).length>2000) throw Error("attachment"); }
  deserializeAttachment(){ return structuredClone(this.attachment); }
}
class ClientEnd {
  readyState=0; binaryType=""; onopen:any; onmessage:any; onclose:any;
  net:Net; server:ServerEnd|undefined; who:string; line:any;
  constructor(net:Net,who:string){ this.net=net; this.who=who; }
  send(data:Uint8Array){
    if(this.readyState!==1) return;
    const copy=data.slice().buffer, server=this.server!;
    if(!this.net.admits(this,new Uint8Array(copy))) return server.close(4002);
    this.net.pending(this.net.room.message(server,copy));
  }
  end(code:number){ if(this.readyState===3) return; this.readyState=3; this.onclose?.({code}); }
  close(code=1000){
    const server=this.server;
    if(server?.open){ server.open=false; this.net.pending(this.net.room.left(server)); }
    this.end(code);
  }
}

// `permits` and `route` of crates/maktab-server/src/http/live.rs. CI builds the real one.
export const allows=(role:string,method:string,path:string)=>{
  const leaf=path.split("/")[4];
  if(method==="GET") return leaf==="projection" || leaf==="comments" || leaf==="mentions" && role!=="link" || ["room","conflicts"].includes(leaf) && ["owner","editor"].includes(role)
    || leaf==="versions" && role!=="link" || leaf==="people" && !["viewer","link"].includes(role) || leaf==="access" && role==="owner";
  if(leaf==="comments") return role!=="viewer" && role!=="link";
  if(leaf==="mentions") return role!=="link";
  if(["versions","restore","settle"].includes(leaf)) return ["owner","editor"].includes(role);
  return ["invite","link","stop","revoke","access"].includes(leaf) && role==="owner";
};

export class Net {
  id=crypto.randomUUID(); store=new MemoryStore(); storage=new Map<string,any>();
  /** What the room asked the policy of the server, as role, method and path. */
  asked:string[][]=[];
  /** Each connection of an editor: the writer its HELLO named, and the edits it offered. */
  wire:{who:string,bound:number,offers:string[]}[]=[];
  sockets:ServerEnd[]=[]; room!:Room; busy=new Set<Promise<any>>(); down=new Set<string>(); sessions:any[]=[];
  static async create(app:string,nodes:any[],revision?:string) {
    const net=new Net();
    const model=await Model.create(loro,net.id,{app,nodes,revision});
    const bytes=model.snapshot();
    net.store.blobs.set(0,bytes);
    net.store.row={rev:0,bytes:model.bytes,policy:{owner:"alice",grants:{},links:{}},checkpoint:await Room.mark(model,0,bytes)};
    net.wake();
    return net;
  }
  /** A new object over the same sockets, as after hibernation. */
  wake() {
    const storage:any={get:async(k:string)=>this.storage.get(k),put:async(k:string,v:any)=>{this.storage.set(k,v);},
      delete:async(k:string)=>this.storage.delete(k),getAlarm:async()=>1,setAlarm:async()=>{}};
    this.room=new Room({id:this.id,loro,store:this.store as any,storage,origin,
      allows:(...ask)=>{ this.asked.push(ask); return allows(...ask); },
      sockets:()=>this.sockets.filter(s=>s.open) as any,
      account:async req=>{ const sub=req.headers.get("x-who"); return sub?{sub,digest:"d-"+sub,expires:Date.now()+3600000}:null; },
      upgrade:(attachment)=>{
        const server=new ServerEnd();
        server.serializeAttachment(attachment);
        this.sockets.push(server);
        return {status:101,ok:false,end:server} as any;
      }});
  }
  /** A regional server binds a connection to the writer of its HELLO and refuses the edits of any
      other one, even of the same person (`prepare_offer_pair` of collab/admission.rs). The room
      here takes them, so the tests ask for the stricter of the two. */
  admits(client:ClientEnd,bytes:Uint8Array) {
    let frame:any;
    try { frame=decodeFrame(bytes,this.id); } catch { return true; } // The room judges it.
    if(frame.kind==="hello") this.wire.push(client.line={who:client.who,bound:frame.body.peer,offers:[]});
    if(frame.kind!=="offer") return true;
    client.line?.offers.push(frame.body.op_id);
    return frame.body.peer===client.line?.bound;
  }
  pending(work:Promise<any>){ this.busy.add(work); work.finally(()=>this.busy.delete(work)).catch(()=>{}); return work; }
  grant(sub:string,role:string|null){ if(role) this.store.row.policy.grants[sub]={role,expires:Date.now()+3600000}; else delete this.store.row.policy.grants[sub]; }
  async http(who:string,path:string,body?:any,actor?:string) {
    if(this.down.has(who)) throw TypeError("network");
    return this.arrives(who,path,body,actor);
  }
  /** A request that reaches the room although the session of this person hears nothing, as when only
      the socket is late. */
  async arrives(who:string,path:string,body?:any,actor?:string) {
    return this.room.fetch(new Request(origin+path,{method:body?"POST":"GET",body:body && JSON.stringify(body),
      headers:{"content-type":"application/json",origin,"x-who":who,...actor && {"live-actor":actor}}}));
  }
  open(who:string,path:string,protocol:string) {
    const client=new ClientEnd(this,who);
    this.pending((async()=>{
      await null;
      if(this.down.has(who)) return client.end(1006);
      const res:any=await this.room.fetch(new Request(origin+path,{headers:{origin,upgrade:"websocket","sec-websocket-protocol":protocol,"x-who":who}}));
      if(res.status!==101) return client.end(1006);
      client.server=res.end; res.end.client=client;
      client.readyState=1;
      client.onopen?.({});
      await this.room.ready(res.end);
    })());
    return client;
  }
  join(who:string,{journal=new MemoryJournal(),...rest}:any={}) {
    const events:any[]=[];
    const session:any=new Session({id:this.id,journal,load:async()=>loro,request:(path:string,body?:any,_signal?:any,actor?:string)=>this.http(who,path,body,actor),
      open:(path:string,protocol:string)=>session.socketEnd=this.open(who,path,protocol),
      // The tests do not wait for a heartbeat.
      later:(fn:any,ms:number)=>ms!==30000 && setTimeout(fn,Math.min(ms,4)),emit:(e:any)=>events.push(e),...rest});
    Object.assign(session,{events,journal,who});
    this.sessions.push(session);
    this.pending(session.start());
    return session;
  }
  offline(session:any){ this.down.add(session.who); session.socketEnd?.close(1006); }
  online(session:any){ this.down.delete(session.who); }
  /** What never comes fails here by name, and does not hold up the tests that follow. */
  async within<T>(work:Promise<T>,what:string,ms=8000) {
    let late:any;
    try { return await Promise.race([work,new Promise<never>((_,fail)=>{ late=setTimeout(()=>fail(Error("not settled: "+what)),ms); })]); }
    finally { clearTimeout(late); }
  }
  /** Until nothing is on its way any more. */
  async settle(until:()=>any=()=>this.sessions.every(s=>["saved","revoked","conflict"].includes(s.status))) {
    const start=Date.now();
    for(let quiet=0;Date.now()-start<8000;) {
      await this.within(Promise.allSettled([...this.busy,...this.sessions.flatMap(s=>[s.chain,s.writing])]),
        "still busy, "+this.sessions.map(s=>s.who+" "+s.status+" "+s.rev).join(", "),Math.max(1,8000-(Date.now()-start)));
      await new Promise(resolve=>setTimeout(resolve,0));
      quiet=!this.busy.size && until()?quiet+1:0;
      if(quiet===3) return;
    }
    throw Error("not settled: "+this.sessions.map(s=>s.who+" "+s.status+" "+s.rev).join(", "));
  }
  close(){ for(const s of this.sessions) s.stop(); }
  /** All that ever left the server for one person, as text. */
  sent(who:string){ return this.sockets.filter(s=>s.client?.who===who).flatMap(s=>s.seen).filter(v=>typeof v!=="number").map(b=>Buffer.from(b).toString("latin1")); }
}

export class MemoryJournal {
  entries=new Map<number,any>(); notes=new Map<string,any>(); next=1; fail=false;
  async list(){ return [...this.entries].map(([key,value])=>({key,value:structuredClone(value)})); }
  async add(value:any){ if(this.fail) throw Error("full"); this.entries.set(this.next,structuredClone(value)); return this.next++; }
  async remove(key:number,value?:any){ this.entries.delete(key); if(value?.op && (value.over || value.gone)) this.notes.set(value.op.op_id,{...this.notes.get(value.op.op_id),there:!!value.arrived}); }
  async change(key:number,value:any){ if(this.fail) throw Error("full"); if(this.entries.has(key)) this.entries.set(key,structuredClone(value)); }
  /** As it is at that moment: what two tabs take out of one row is out. */
  async update(key:number,turn:(value:any)=>any) {
    if(!this.entries.has(key)) return;
    const next=turn(structuredClone(this.entries.get(key)));
    await this.change(key,next);
    return next;
  }
  /** Several rows in one step, by what they all say then. If one or a note changes meanwhile, it is asked
      again, also if it changes nothing. `device.ts` has the real one: what holds here is tested there too. */
  async exchange(turn:(rows:any[],notes:Map<string,any>)=>Promise<any[]>) {
    for(;;) {
      const before=new Map(this.entries), noted=new Map(this.notes), changes=await turn(await this.list(),structuredClone(this.notes));
      if([...before].some(([key,value])=>this.entries.get(key)!==value)) continue;
      if(noted.size!==this.notes.size || [...noted].some(([id,note])=>this.notes.get(id)!==note)) continue;
      if(changes.length && this.fail) throw Error("full");
      const added:number[]=[];
      for(const {key,value,id,note} of changes) {
        if(key!==undefined) { if(value) this.entries.set(key,structuredClone(value)); else this.entries.delete(key); }
        else if(value) { this.entries.set(this.next,structuredClone(value)); added.push(this.next++); }
        if(id) this.notes.set(id,structuredClone(note));
      }
      return added;
    }
  }
  async late(){ return new Map([...this.notes].filter(([,{late}])=>late).map(([id,{from}])=>[id,from])); }
  async clear(){ this.entries.clear(); }
}
