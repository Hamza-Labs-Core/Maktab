// One shared document: its live copy, the people in it, and the order of everything. It asks
// a store for what has to last. The Durable Object gives it Neon and R2, the tests give it memory.
import { CODEC, EPOCH, GENESIS_PEER, Inbound, LIMITS, Outbound, PROTOCOL as COLLAB, SCHEMA_VERSION, decodeFrame, handles, isUuid, opId, same, sha256 }
  from "../../../crates/maktab-web/js/live-wire.mjs";
import { Model } from "../../../crates/maktab-web/js/live-document.mjs";
import { GIVEN, PROTOCOL as LIVE, authorize, edits, granted, identify, members, seat, tenantOf, validateUpgrade } from "./live.ts";
import type { Identity, Meta, Role } from "./live.ts";

/** A snapshot in the blob store, and what a client needs to know to trust it. */
export type Mark = {rev:number,id:string,size:number,digest:string,vector:string,frontier:string};
export type Source = {format:string,sha256:string,manifest:string};
export type Row = {rev:number,policy:Meta,checkpoint:Mark,source?:Source};
export type Entry = {rev:number,id:string,offer:Uint8Array,update:Uint8Array};
/** A value that a cell does not have, because another one was written at the same time. */
export type Conflict = {target:string,cell:string,lost:string,kept:string|null};
/** A conflict as it is decided. `written` is the change that wrote to its cell last, and what a
    decision names: after another write it is about a cell that nobody has looked at. `replaced`
    says that what stands there now came after the two. */
type Open = Conflict & {rev:number,actor:string,written:number,replaced:boolean};
/** A value that lost before and stands in its cell again. */
export type Restored = Omit<Conflict,"kept">;
/** `at` is when it was written, in microseconds. With the comment it is a place in the list. */
export type Mention = {thread:string,comment:string,at:string};
/** A version that the history shows. The first one has no row: every document has it. */
export type Version = {rev:number,kind:"original"|"auto"|"named"|"restore",label?:string,subject?:string,restoredFrom?:number,at?:number};
/** `editorOnly` is a decision that a commenter may not make. `restoredFrom` makes it a version. */
export type Commit = Entry & {subject:string,digest?:string,kind:string,peer:number,counter:number,bytes:number,
  conflicts?:Conflict[],restored?:Restored[],thread?:string,mentions?:string[],editorOnly?:boolean,restoredFrom?:number,
  /** It put the other value of a conflict back into its cell. Only such a change can be undone by its number. */
  putBack?:boolean,
  /** It undid such a change, or went on top of that. Only on top of these a recovered value may go. */
  undone?:boolean,
  /** The recovery generation that it was written under. Without it nothing is written. */
  grant?:string};
export interface Store {
  read():Promise<Row|null>;
  envelope(subject:string,generation:string,material:string):Promise<{generation:string,material:string}>;
  recoveryGeneration(subject:string):Promise<string|null>;
  recoveryList(subject:string):Promise<string[]>;
  recoveryGet(subject:string,branch:string):Promise<Uint8Array|null>;
  recoveryWrite(subject:string,generation:string,branch:string,data:Uint8Array|null):Promise<void>;
  signedIn(digests:string[]):Promise<Set<string>>;
  source():Promise<Uint8Array>;
  base(rev:number):Promise<Uint8Array>;
  since(rev:number,limit:number):Promise<Entry[]>;
  find(id:string):Promise<{rev:number,subject:string,kind:string,update:Uint8Array,peer:number,counter:number,putBack:boolean,undone:boolean}|null>;
  writer(peer:number):Promise<string|null>;
  /** Refuses with MK401 when this person may no longer write this. Gives the policy of the moment
      of writing and who of `mentions` could read then, or null if nothing was written. */
  commit(entry:Commit):Promise<{policy:Meta,mentions:string[]}|null>;
  /** Newest first, one for each change that has any. One that was put back later is left out for good. */
  conflicts(limit:number):Promise<{rev:number,subject:string,conflicts:Conflict[]}[]>;
  /** Every cell that ever had a conflict, with the last change that wrote one there. */
  contested():Promise<{target:string,cell:string,rev:number}[]>;
  /** The change that each of these operations came with, and 0 for one of the document as it began. */
  revisions(ops:{peer:number,counter:number}[]):Promise<number[]>;
  /** What names this person and was not seen yet, newest first, from after `last` on. */
  mentioned(subject:string,limit:number,last?:Pick<Mention,"at"|"comment">):Promise<Mention[]>;
  seen(subject:string,comment:string):Promise<void>;
  checkpoint(mark:Mark,bytes:Uint8Array,previous:number):Promise<void>;
  /** `event` goes into the audit log of the organization that the document belongs to, if any. */
  policy(policy:Meta,rev:number,event?:{event:"acl_change"|"revocation",actor?:string}):Promise<boolean>;
  /** Newest first, from before `before` on. */
  versions(limit:number,before?:number):Promise<Version[]>;
  keepVersion(version:Pick<Version,"rev"|"label"|"subject">):Promise<void>;
  /** Each writer of a change after `rev`, with the number of their first operation in those. */
  later(rev:number):Promise<{peer:number,counter:number}[]>;
}
export interface Socket {
  send(data:Uint8Array):void;
  close(code?:number,reason?:string):void;
  serializeAttachment(value:unknown):void;
  deserializeAttachment():any;
}
export interface Storage {
  get<T>(key:string):Promise<T|undefined>;
  put(key:string,value:unknown):Promise<void>;
  delete(key:string):Promise<unknown>;
  getAlarm():Promise<number|null>;
  setAlarm(time:number):Promise<void>;
}
// What a socket carries through hibernation. `heard` and `said` count its frames, `at` is its cursor.
type Peer = Identity & {room:string,session:string,actor:string,mode:"collab"|"live",role:Role,joined:number,waiting:boolean,history?:boolean,
  heard:number,said:number,open:boolean,at?:string};
type Person = Identity & {actor:string};
type Options = {id:string,loro:any,store:Store,storage:Storage,origin:string,sockets:()=>Socket[],
  allows:(role:string,method:string,path:string)=>boolean,account:(req:Request)=>Promise<Identity|null>,
  upgrade:(peer:unknown,protocol:string)=>Response};

// What one change may leave behind of what it replaced. The history of the document has the rest.
const CONFLICTS=1000, CONFLICT_BYTES=1000000, SHOWN=100;
const LABEL=120;
/** In a request, whom it is meant for. In an answer, the account that it was given to. So a browser
    whose account changes meanwhile writes nothing in another name, and knows whom a refusal was
    about. A browser cannot give a socket the header, so there it is `?actor=`. */
const ACTOR="live-actor";
const TAIL=500, CHECKPOINT=200, REMEMBERED=1000, LIGHT=5000;
/** The changes that a recovered value may go on top of: an undoing, and what went on top of it. */
const OVER=16;
const ROLE=4001, REFUSED=4002, REVOKED=4003;
const encoder=new TextEncoder(), strict=new TextDecoder("utf-8",{fatal:true,ignoreBOM:false});
const json=(value:unknown)=>encoder.encode(JSON.stringify(value));
export const hex=(bytes:Uint8Array)=>Array.from(bytes,b=>b.toString(16).padStart(2,"0")).join("");
export const bytesOf=(text:string)=>Uint8Array.from(text.match(/../g)??[],pair=>parseInt(pair,16));
export const respond=(payload:unknown,status=200)=>Response.json(payload,{status,headers:{
  "cache-control":"no-store","referrer-policy":"no-referrer","x-content-type-options":"nosniff"}});
export const denied=()=>respond({error:"denied"},403);
export const fault=(error:any)=>{
  if(error?.code==="MK413" || error?.code==="MK429") return respond({error:"limit"},error.code==="MK413"?413:429);
  if(error?.message==="body") return respond({error:"invalid"},400);
  console.warn("live.request.failed");
  return respond({error:"unavailable"},503);
};
export async function bounded(req:Request,max:number) {
  const reader=req.body?.getReader();
  if(!reader) throw Error("body");
  const chunks:Uint8Array[]=[];
  for(let size=0;;) {
    const {done,value}=await reader.read();
    if(done) break;
    size+=value.byteLength;
    if(size>max){ await reader.cancel(); throw Object.assign(Error("size"),{code:"MK413"}); }
    chunks.push(value);
  }
  return new Blob(chunks);
}
export async function payload(req:Request,max=65536):Promise<any> {
  if(req.headers.get("content-type")!=="application/json") throw Error("body");
  const body=await bounded(req,max);
  try {
    const value=JSON.parse(await body.text());
    if(value && typeof value==="object" && !Array.isArray(value)) return value;
  } catch {}
  throw Error("body");
}
async function passcode(value:string,salt:string) {
  const key=await crypto.subtle.importKey("raw",encoder.encode(value),"PBKDF2",false,["deriveBits"]);
  const bits=await crypto.subtle.deriveBits({name:"PBKDF2",hash:"SHA-256",salt:encoder.encode(salt),iterations:100000},key,256);
  return btoa(String.fromCharCode(...new Uint8Array(bits)));
}
const decodeOffer=(bytes:Uint8Array)=>decodeFrame(bytes).body;
/** Whether somebody may see earlier versions. A link is no account, whatever it lets them read. */
const remembers=(policy:Meta,{sub}:Identity,role:Role)=>!!sub && (edits(role) || !!policy.history);
const spot=({target,cell}:{target:string,cell:string})=>target+" "+cell;
const only=(value:object,...keys:string[])=>Object.keys(value).every(key=>keys.includes(key));
const uuid=(s:string)=>[s.slice(0,8),s.slice(8,12),s.slice(12,16),s.slice(16,20),s.slice(20)].join("-");
const ROUTE=/^\/v1\/live\/([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})\/(room|checkpoint|source|projection|comments|mentions|conflicts|versions|restore|settle|people|access|invite|link|stop|revoke|recovery(?:\/(key|[0-9a-f-]{36}))?)$/;
export const TOKEN=/^\/s\/([0-9a-f]{32})([0-9a-f]{64})$/;
/** The room that a path is about. */
export const roomOf=(path:string)=>{ const token=TOKEN.exec(path); return token?uuid(token[1]):ROUTE.exec(path)?.[1]; };

export class Room {
  private model:any=null;
  private rev=-1;
  private row:{value:Row,at:number}|null=null;
  // The version that somebody had on the screen when they put a comment on some words.
  private versions=new Map<number,any>();
  private shown=new Map<string,string>();
  private writers=new Map<number,string>();
  // The cells that had a conflict: only there can a value be one that was put back.
  private contested=new Map<string,number>();
  private inbound=new Map<string,Inbound>();
  private unsure=false;
  private tail:Promise<unknown>=Promise.resolve();
  private o:Options;
  constructor(options:Options){ this.o=options; }

  static async mark(model:any,rev:number,bytes:Uint8Array):Promise<Mark> {
    const {vector,frontier}=model.stamp();
    return {rev,id:crypto.randomUUID(),size:bytes.length,digest:hex(await sha256(bytes)),vector:hex(vector),frontier:hex(frontier)};
  }
  /** Requests and messages go one after the other, also while the store is asked. */
  private ordered<T>(fn:()=>Promise<T>):Promise<T> {
    const next=this.tail.then(fn);
    this.tail=next.then(()=>{},()=>{});
    return next;
  }
  private async read(age=0) {
    if(!this.row || Date.now()-this.row.at>=age) {
      const value=await this.o.store.read();
      this.row=value && {value,at:Date.now()};
    }
    return this.row?.value??null;
  }
  /** The live copy at the version of the row. */
  private async load(row:Row) {
    if(this.model && this.rev===row.rev) return this.model;
    this.model=null;
    const {store,loro,id}=this.o;
    const model=new Model(loro,{id,peer:GENESIS_PEER,bytes:await store.base(row.checkpoint.rev)});
    this.versions.clear();
    for(let rev=row.checkpoint.rev;;) {
      this.versions.set(rev,model.doc.frontiers());
      if(rev===row.rev) break;
      const entries=await store.since(rev,TAIL);
      if(!entries.length) throw Error("missing");
      for(const entry of entries){ model.take(entry.update); this.versions.set(rev=entry.rev,model.doc.frontiers()); }
    }
    this.contested=new Map(model.grid?(await store.contested()).map(c=>[spot(c),c.rev]):[]);
    this.shown=new Map(model.threads().map((t:any)=>[t.id,JSON.stringify(t)]));
    this.rev=row.rev;
    console.info("live.room.loaded");
    return this.model=model;
  }

  // ---- People ----
  private peers() {
    return this.o.sockets().map(socket=>({socket,peer:socket.deserializeAttachment() as Peer})).filter(({peer})=>peer.open)
      .sort((a,b)=>a.peer.joined-b.peer.joined);
  }
  private note(socket:Socket,change:Partial<Peer>) {
    const peer:Peer={...socket.deserializeAttachment(),...change};
    socket.serializeAttachment(peer);
    return peer;
  }
  private drop(socket:Socket,code:number,reason:string) {
    const {session,at}=socket.deserializeAttachment() as Peer;
    this.note(socket,{open:false,at:undefined});
    this.inbound.delete(session);
    try { socket.close(code,reason); } catch {}
    if(at) this.everyone(undefined,...this.presence({session}));
  }
  /** Whoever lost their access leaves, and whoever has another one starts again with it. The
      others hear what else the owner has changed for them. */
  private async review(row:Row) {
    const people=this.peers();
    const digests=[...new Set(people.map(({peer})=>peer.digest).filter(d=>d!==undefined))];
    const signed=digests.length?await this.o.store.signedIn(digests):new Set<string>();
    let editing=0;
    const others=[];
    for(const {socket,peer} of people) {
      const role=peer.digest!==undefined && !signed.has(peer.digest)?null:authorize(row.policy,peer,Date.now());
      if(!role) this.drop(socket,REVOKED,"revoked");
      else if(peer.mode==="live") others.push({socket,peer,role});
      else if(edits(role)) editing++;
      else this.drop(socket,ROLE,"role");
    }
    for(const {socket,peer,role} of others) {
      const next=seat(role,editing), waiting=next!==role;
      if(edits(next)) editing++;
      // A waiting editor and a permanent viewer have the same projected role.
      if(next!==peer.role || waiting!==peer.waiting) {
        if(waiting!==peer.waiting) console.info("live.seat.changed",{waiting,editing:edits(next)});
        this.drop(socket,ROLE,"role");
        continue;
      }
      const history=remembers(row.policy,peer,role);
      if(history!==peer.history) {
        this.note(socket,{history});
        this.tell(socket,{kind:"policy",policy_rev:row.policy.rev??0,history});
      }
    }
  }
  private say(socket:Socket,kind:string,body:any,update?:Uint8Array) {
    const out=new Outbound(this.o.id,EPOCH,socket.deserializeAttachment().said);
    try {
      socket.send(out.frame(kind,body));
      if(update) socket.send(out.frame("update",update));
      this.note(socket,{said:out.seq});
    } catch { this.drop(socket,1011,"closed"); }
  }
  private tell(socket:Socket,value:unknown) {
    try { socket.send(json(value)); } catch { this.drop(socket,1011,"closed"); }
  }
  /** One thing for everybody else: a frame for those who edit, JSON for those who read. */
  private everyone(source:Socket|undefined,frame:[string,any,Uint8Array?]|null,value:unknown) {
    const policy=this.row?.value.policy, now=Date.now();
    for(const {socket,peer} of this.peers()) {
      if(peer.session===source?.deserializeAttachment().session) continue;
      // Whose time ran out may not have said anything since.
      if(policy && !authorize(policy,peer,now)){ this.drop(socket,REVOKED,"revoked"); continue; }
      if(peer.mode==="live") this.tell(socket,value);
      else if(frame && peer.heard>0) this.say(socket,...frame);
    }
  }
  private presence({session,at}:{session:string,at?:string},tick=Date.now()):[[string,any],unknown] {
    const {surface="",...anchor}=at?JSON.parse(at):{};
    return [["presence",{session,tick,focus:surface,...at && {selection:encoder.encode(at)}}],
      at?{kind:"presence",session,anchor}:{kind:"leave",session}];
  }
  private async look(socket:Socket,peer:Peer,row:Row,value:any) {
    let at:string|undefined;
    if(value) {
      const model=await this.load(row), {surface=model.app,target,start,end}=value;
      // A cursor on something that was just deleted is no reason to throw anybody out.
      if(!only(value,"surface","target","start","end") || surface!==model.app || !model.get(target) ||
        ![start,end].every(n=>Number.isInteger(n) && n>=0 && n<2**32) || start>end) return;
      at=JSON.stringify({surface,target,start,end});
    }
    this.note(socket,{at});
    this.everyone(socket,...this.presence({session:peer.session,at}));
  }

  // ---- Edits ----
  /** Write one change down, and only then tell anybody. */
  private async commit(row:Row,person:Person,change:Omit<Commit,"rev"|"offer"|"subject"|"digest"|"bytes">,offer:any,patch:any,source?:Socket) {
    const rev=row.rev+1;
    const body={...offer,lsn:rev,policy_rev:row.policy.rev??0};
    const entry:Commit={...change,rev,subject:person.sub!,digest:person.digest,bytes:this.model.bytes,
      offer:new Outbound(this.o.id).frame("offer",body)};
    this.unsure=true;
    let committed;
    try {
      committed=await this.o.store.commit(entry);
      if(!committed) throw Error("lost");
    } catch(error:any) {
      // A limit or a right that is gone is a definite answer: nothing was written.
      if(error?.code==="MK413" || error?.code==="MK401") this.unsure=false;
      throw error;
    }
    this.unsure=false;
    row.rev=this.rev=rev;
    // Somebody else's grant may have gone since the row was read. This change is not for them.
    row.policy=committed.policy;
    this.row={value:row,at:Date.now()};
    this.versions.set(rev,this.model.doc.frontiers());
    this.versions.delete(rev-REMEMBERED);
    console.info("live.commit.ok");
    if(source) this.say(source,"ack",{op_id:change.id,lsn:rev,sha256:body.sha256,vector:this.model.stamp().vector});
    await this.review(row);
    const threads=this.model.threads().filter((t:any)=>{
      const now=JSON.stringify(t), news=this.shown.get(t.id)!==now;
      this.shown.set(t.id,now);
      return news;
    });
    this.everyone(source,["offer",body,change.update],{kind:"patch",rev,upserts:patch.upserts,removed:patch.removed,threads});
    const {thread,conflicts=[]}=change, {mentions}=committed;
    for(const clash of conflicts) this.contested.set(spot(clash),rev);
    if(conflicts.length) console.info("live.cell.conflict",{count:conflicts.length});
    if(mentions.length) {
      console.info("live.mention.recorded",{count:mentions.length});
      // Editors speak frames, which have no room for this. They ask when a comment has a name in it.
      for(const {socket,peer} of this.peers()) if(peer.mode==="live" && peer.sub && mentions.includes(peer.sub))
        this.tell(socket,{kind:"mention",thread,comment:change.id});
    }
    if(rev-row.checkpoint.rev>=CHECKPOINT) await this.save(row);
    return rev;
  }
  /** The database saw a grant that is no longer there. Everybody gets what they may have now. */
  private async withdrawn() {
    this.model=null; this.row=null;
    console.info("live.access.withdrawn");
    const row=await this.read();
    if(row) await this.review(row);
    else for(const {socket} of this.peers()) this.drop(socket,REVOKED,"revoked");
  }
  /** Whom a comment names, of those who may read this document now. Nobody learns that somebody
      else was named in vain: whoever wrote it could find out who has an account. */
  private async named(text:unknown,author:string,policy:Meta) {
    const names=typeof text==="string"?handles(text):[];
    if(!names.length) return [];
    const now=Date.now(), found:string[]=[];
    for(const sub of [policy.owner,...members(policy)]) {
      if(sub===author || !authorize(policy,{sub},now)) continue;
      // By the account id, or by the name that the panel shows for somebody.
      if(names.includes(sub) || names.includes((await identify(this.o.id+sub)).slice(0,12))) found.push(sub);
    }
    return found;
  }
  private async save(row:Row) {
    try {
      const bytes=this.model.snapshot(), mark=await Room.mark(this.model,row.rev,bytes);
      await this.o.store.checkpoint(mark,bytes,row.checkpoint.rev);
      row.checkpoint=mark;
      console.info("live.checkpoint.ok");
    } catch { return console.warn("live.checkpoint.failed"); }
    await this.milestone(row.rev);
  }
  /** The history also shows versions that nobody named. Without one the document is as whole. */
  private async milestone(rev:number) {
    if(!rev) return;
    try { await this.o.store.keepVersion({rev}); console.info("live.version.kept"); }
    catch { console.warn("live.version.failed"); }
  }
  /** The store failed. Whether a change was written may not be known: then all connect again,
      and get what they miss by its number. */
  private broken() {
    this.model=null; this.row=null;
    if(this.unsure) for(const {socket} of this.peers()) this.drop(socket,1011,"unavailable");
    this.unsure=false;
  }
  private refuse(socket:Socket,code:string,op_id?:string) {
    this.say(socket,"error",{code,retryable:false,...op_id && {op_id}});
    this.drop(socket,REFUSED,code);
    console.info("live.refused");
  }
  /** Whether a writer number is free, or already belongs to this person. */
  private async owns(peer:number,sub:string) {
    if(peer<=GENESIS_PEER) return false;
    const owner=this.writers.get(peer)??await this.o.store.writer(peer);
    if(owner) this.writers.set(peer,owner);
    return !owner || owner===sub;
  }
  /** What puts a cell right after somebody dismissed a value names in `mends` whose writes it is about, each by
      its writer, the number of the first operation and that after the last one. It is taken only while the cell
      has its value from one of these, and only for the one who made that. If anything else stands there by now,
      also from a version that was brought back or by a writer with a lower number, nobody gets this one. Any
      other edit is none of that. */
  private async mendable(model:any,intent:Uint8Array,sub:string) {
    let asked:any;
    try { asked=JSON.parse(new TextDecoder().decode(intent)); } catch { return true; }
    if(asked?.mends===undefined) return true;
    const {kind,id:target,key:cell,mends}=asked;
    if(!Array.isArray(mends) || kind!=="set_attr" || typeof target!=="string" || typeof cell!=="string" || !model.get(target)) return false;
    const [last]=model.wrote([{target,cell}]);
    return !!last && mends.some((one:any)=>Array.isArray(one) && one[0]===last.peer && one[1]<=last.counter && last.counter<one[2]) && await this.owns(last.peer,sub);
  }
  private async offer(socket:Socket,peer:Peer,row:Row,{epoch,body,update}:any) {
    const {op_id,base,intent,counter}=body, writer=body.peer;
    const refuse=(code:string)=>this.refuse(socket,code,op_id);
    if(epoch!==EPOCH || base.epoch!==EPOCH) return refuse("stale_epoch");
    if(!await this.owns(writer,peer.sub!)) return refuse("foreign_client_id");
    if(op_id!==await opId(this.o.id,writer,counter??-1).catch(()=>null)) return refuse("invalid_frame");
    const prior=await this.o.store.find(op_id);
    if(prior) {
      if(prior.subject!==peer.sub || !same(prior.update,update)) return refuse("duplicate_conflict");
      return this.say(socket,"ack",{op_id,lsn:prior.rev,sha256:body.sha256,vector:(await this.load(row)).stamp().vector});
    }
    const model=await this.load(row);
    // Nothing comes in between: all that reaches the room goes one after the other.
    if(!await this.mendable(model,intent,peer.sub!)) {
      this.say(socket,"error",{code:"protected",retryable:true,op_id});
      console.info("live.mend.outrun");
      return this.drop(socket,ROLE,"outrun");
    }
    let patch;
    try { patch=model.admit(update,writer,counter); }
    catch(error:any) {
      this.model=null;
      return refuse(/^(need_base|duplicate_conflict|foreign_client_id|protected|budget_exceeded)$/.test(error?.message)?error.message:"invalid_frame");
    }
    this.writers.set(writer,peer.sub!);
    const {bytes,sha256}=body;
    const conflicts:Conflict[]=[];
    let kept=0;
    for(const clash of model.conflicts) {
      kept+=clash.lost.length+(clash.kept?.length??0);
      if(conflicts.length===CONFLICTS || kept>CONFLICT_BYTES){ console.warn("live.cell.conflict.limit"); break; }
      conflicts.push(clash);
    }
    const restored=this.revived(patch);
    try {
      await this.commit(row,peer,{id:op_id,kind:"edit",peer:writer,counter,update,conflicts,restored},
        {op_id,peer:writer,counter,base,intent,bytes,sha256},patch,socket);
    } catch(error:any) {
      if(error?.code==="MK401") {
        await this.withdrawn();
        // The clocks disagree by a moment. To connect again asks anew.
        if(socket.deserializeAttachment().open) this.drop(socket,ROLE,"role");
        return;
      }
      // The database may allow less than the model does. To send it again would not help.
      if(error?.code!=="MK413") throw error;
      this.model=null;
      refuse("budget_exceeded");
    }
  }
  /** The values of a change that lost somewhere before and stand in their cells again. */
  private revived(patch:any) {
    const restored:Restored[]=[];
    if(this.contested.size) for(const {id:target,attrs} of patch.upserts) for(const [cell,lost] of Object.entries(attrs??{}))
      if((lost===null || typeof lost==="string") && this.contested.has(spot({target,cell}))) restored.push({target,cell,lost:lost??""});
    return restored;
  }
  /** What came after `rev`, or the checkpoint and what came after that. */
  private async catchUp(socket:Socket,row:Row,rev:number|null) {
    let entries=rev===null?[]:await this.o.store.since(rev,TAIL+1);
    if(rev===null || entries.length>TAIL) {
      const {rev:at_lsn,id,size,digest,vector,frontier}=row.checkpoint;
      this.say(socket,"snapshot",{checkpoint_id:id,at_lsn,size,digest:bytesOf(digest),manifest:bytesOf(digest),
        stamp:{codec:CODEC,schema:SCHEMA_VERSION,epoch:EPOCH,vector:bytesOf(vector),frontier:bytesOf(frontier)}});
      entries=await this.o.store.since(at_lsn,row.rev-at_lsn);
    }
    for(const entry of entries) this.say(socket,"offer",decodeOffer(entry.offer),entry.update);
  }
  private async hello(socket:Socket,peer:Peer,row:Row,{codec,schema,peer:writer,last_lsn}:any) {
    if(codec!==CODEC || schema!==SCHEMA_VERSION) return this.refuse(socket,"codec_mismatch");
    if(!await this.owns(writer,peer.sub!)) return this.refuse(socket,"foreign_client_id");
    this.say(socket,"welcome",{session:peer.session,codec,schema,head_lsn:row.rev,floor_lsn:row.checkpoint.rev,
      vector:(await this.load(row)).stamp().vector,generation:row.policy.rev??0,limits:LIMITS,heartbeat_ms:30000});
    // Zero is also a client with nothing. It cannot have more than there is.
    await this.catchUp(socket,row,last_lsn>0 && last_lsn<=row.rev?last_lsn:null);
    this.greet(socket,peer);
  }
  private greet(socket:Socket,{session,mode}:Peer) {
    for(const {peer} of this.peers()) if(peer.at && peer.session!==session) {
      const [[kind,body],value]=this.presence(peer);
      mode==="live"?this.tell(socket,value):this.say(socket,kind,body);
    }
  }

  // ---- Sockets ----
  /** A new connection. Editors begin with a HELLO, the others are told where the document is. */
  async ready(socket:Socket) {
    return this.ordered(async()=>{
      const peer:Peer=socket.deserializeAttachment(), row=await this.read(LIGHT);
      if(!peer.open || peer.mode!=="live" || !row) return;
      this.tell(socket,{kind:"ready",rev:row.rev,session:peer.session,waiting:peer.waiting});
      this.greet(socket,peer);
    }).catch(()=>this.drop(socket,1011,"unavailable"));
  }
  async message(socket:Socket,data:ArrayBuffer|string) {
    return this.ordered(async()=>{
      let peer:Peer=socket.deserializeAttachment();
      if(!peer.open) return;
      if(typeof data==="string") return this.drop(socket,1003,"invalid");
      let frame:any;
      try {
        if(peer.mode==="live") {
          if(data.byteLength>LIMITS.max_presence_bytes) throw Error("size");
          frame=JSON.parse(strict.decode(data));
          if(!["presence","ping"].includes(frame?.kind) || !only(frame,"kind","anchor")) throw Error("kind");
        } else {
          const inbound=this.inbound.get(peer.session)??new Inbound(this.o.id,peer.heard);
          this.inbound.set(peer.session,inbound);
          frame=await inbound.next(new Uint8Array(data));
          peer=this.note(socket,{heard:inbound.seq});
          if(!frame) return;
          if((frame.kind==="hello")!==(frame.seq===1)) throw Error("order");
          if(frame.kind==="presence") frame.anchor=frame.body.focus && frame.body.selection &&
            JSON.parse(strict.decode(frame.body.selection));
        }
      } catch { return peer.mode==="live"?this.drop(socket,REFUSED,"invalid_frame"):this.refuse(socket,"invalid_frame"); }
      // A cursor or a ping changes nothing that lasts. For the rest, access is asked for again.
      const light=["presence","ping"].includes(frame.kind);
      const row=await this.read(light?LIGHT:0);
      const signed=light || peer.digest===undefined || (await this.o.store.signedIn([peer.digest])).has(peer.digest);
      const role=row && signed && authorize(row.policy,peer,Date.now());
      if(!row || !role) return this.drop(socket,REVOKED,"revoked");
      // Who waits for a seat is shown as a viewer, and is an editor.
      if(peer.mode==="collab"?!edits(role):role!==(peer.waiting?"editor":peer.role)) return this.drop(socket,ROLE,"role");
      if(frame.kind==="ping") peer.mode==="live"?this.tell(socket,{kind:"pong"}):this.say(socket,"pong",frame.body);
      else if(frame.kind==="presence") await this.look(socket,peer,row,frame.anchor);
      else if(frame.kind==="hello") await this.hello(socket,peer,row,frame.body);
      else if(frame.kind==="offer") await this.offer(socket,peer,row,frame);
      else if(frame.kind==="need") await this.catchUp(socket,row,Math.min(frame.body.after_lsn,row.rev));
      else if(frame.kind!=="pong") this.refuse(socket,"invalid_frame");
    }).catch(()=>{
      this.broken();
      console.warn("live.message.failed");
      this.drop(socket,1011,"unavailable");
    });
  }
  async left(socket:Socket) {
    return this.ordered(async()=>{
      const peer:Peer=socket.deserializeAttachment();
      this.note(socket,{open:false});
      this.inbound.delete(peer.session);
      this.everyone(socket,...this.presence({session:peer.session}));
      const row=await this.read();
      if(!row) return;
      await this.review(row);
      if(!this.peers().length && this.model && this.rev===row.rev && row.rev>row.checkpoint.rev) await this.save(row);
    }).catch(()=>console.warn("live.leave.failed"));
  }

  // ---- Requests ----
  /** A comment, a reply or a decision. The room writes it, in the name of who is signed in. */
  private async remark(person:Person,role:Role,row:Row,body:any) {
    const {id,kind,anchor,thread,accepted,resolved,text,suggestion}=body;
    if(!isUuid(id) || !only(body,...{comment:["id","kind","anchor","text","suggestion"],reply:["id","kind","thread","text"],
      resolve:["id","kind","thread","resolved","accepted"]}[kind as "comment"]??[])) return respond({error:"invalid"},400);
    const prior=await this.o.store.find(id);
    if(prior && prior.subject!==person.sub) return denied();
    const model=await this.load(row);
    // Nothing is written twice under one number. Whether it says the same, whoever asks has to know: otherwise their
    // words would count as written, and are nowhere.
    if(prior) return respond({rev:prior.rev,same:this.repeats(model,prior,body)});
    // The database asks again: an editor may have become a commenter by the time this is written.
    const editorOnly=kind==="resolve" && (Boolean(accepted) || model.thread(thread)?.actor!==person.actor);
    if(editorOnly && !edits(role)) return denied();
    let place;
    if(kind==="comment") try {
      // An editor names the characters themselves, the others the version they were looking at.
      if(!anchor || typeof anchor!=="object" || !model.get(anchor.target)) throw Error("stale");
      if("rev" in anchor) {
        const version=this.versions.get(anchor.rev);
        if(!version) throw Error("stale");
        place=model.shift(anchor,version);
      } else {
        const {target,left,first,last,cell}=anchor;
        if(cell!==undefined && !(Number.isInteger(cell) && cell>=0 && cell<2**32)) throw Error("stale");
        place=JSON.parse(JSON.stringify({target,left,first,last,cell}));
        if(model.locate(place).detached) throw Error("stale");
      }
    } catch { return respond({error:"stale"},409); }
    const before=this.stand();
    let update:Uint8Array;
    try { update=model.review({id,kind,anchor:place,thread,accepted,resolved,text,suggestion},person.actor); }
    catch { this.model=null; return respond({error:"invalid"},400); }
    const mentions=await this.named(text,person.sub!,row.policy);
    const rev=await this.write(row,person,before,{id,kind,update,thread:thread??id,mentions,editorOnly},{kind:"review",id});
    return respond({rev,same:true});
  }
  /** Whether a remark says what was written under its number. Null if that cannot be told. */
  private repeats(model:any,prior:{kind:string,counter:number},{id,kind,anchor,thread,accepted,resolved,text,suggestion}:any) {
    if(prior.kind!==kind) return false;
    try {
      const was=model.reviewed(prior.counter);
      if(!was) return null;
      if(kind==="resolve") return was.id===thread && was.resolved===resolved && !!was.accepted===!!accepted;
      if(kind==="reply") return was.id===thread && was.replies.some((reply:any)=>reply.id===id && reply.text===text);
      if(was.id!==id || was.text!==text || was.suggestion!==suggestion || was.anchor.target!==anchor?.target) return false;
      const place=({target,left,first,last,cell}:any)=>JSON.stringify({target,left,first,last,cell}), shown="rev" in anchor;
      if(!shown && place(anchor)===place(was.anchor)) return true;
      const version=shown?this.versions.get(anchor.rev):null;
      if(shown && !version) return null;
      const [asked,there]=[shown?model.shift(anchor,version):anchor,was.anchor].map(one=>model.locate(one));
      if(asked.detached || there.detached) return null;
      if(asked.start===there.start && asked.end===there.end) return true;
      // Words that were written at its edge since can have moved one of them and not the other.
      return shown && was.anchor.cell===undefined?null:false;
    } catch { return null; }
  }
  /** Where the document is before the room itself writes something. */
  private stand() {
    const {vector,...base}=this.model.stamp();
    return {base:{...base,vector},counter:this.model.doc.oplogVersion().get(String(GENESIS_PEER))??0};
  }
  /** A change that the room made, in the name of somebody who asked for it. */
  private async write(row:Row,person:Person,{base,counter}:{base:any,counter:number},change:Omit<Commit,"rev"|"offer"|"subject"|"digest"|"bytes"|"peer"|"counter">,
    intent:unknown,patch:any={upserts:[],removed:[]}) {
    const {id,update}=change;
    return this.commit(row,person,{...change,peer:GENESIS_PEER,counter},{op_id:id,peer:GENESIS_PEER,counter,base,intent:json(intent),
      bytes:update.length,sha256:await sha256(update)},patch);
  }

  // ---- Versions ----
  /** Where the document was at a version, as a place in its history. */
  private async then(row:Row,rev:number) {
    const model=await this.load(row);
    return rev===row.rev?model.doc.frontiers():model.past(await this.o.store.later(rev));
  }
  private async history(req:Request,row:Row,person:Person,role:Role) {
    const {store,id}=this.o;
    if(req.method==="POST") {
      const {label,rev,...rest}=await payload(req,2048), name=typeof label==="string"?label.trim():"";
      if(Object.keys(rest).length || !name || [...name].length>LABEL || /\p{Cc}/u.test(name)) return respond({error:"invalid"},400);
      if(rev!==undefined && !(Number.isSafeInteger(rev) && rev>0 && rev<=row.rev)) return respond({error:"invalid"},400);
      // The first version has a place of its own in the list.
      if(!row.rev) return respond({error:"unchanged"},409);
      await store.keepVersion({rev:rev??row.rev,label:name,subject:person.sub});
      console.info("live.version.named");
      return respond({rev:rev??row.rev});
    }
    // Readers get what is there now. Earlier words are theirs only if the owner says so.
    if(!edits(role) && !row.policy.history) return denied();
    const query=new URL(req.url).searchParams, asked=query.get("rev"), cursor=query.get("before");
    if([asked,cursor].some(n=>n!==null && !/^\d{1,15}$/.test(n)) || Number(asked)>row.rev) return respond({error:"invalid"},400);
    if(asked!==null) {
      const model=await this.load(row), nodes=model.at(await this.then(row,Number(asked)));
      console.info("live.version.shown");
      return respond({rev:Number(asked),head:row.rev,app:model.app,revision:model.revision,nodes});
    }
    const found=await store.versions(SHOWN+1,cursor===null?undefined:Number(cursor)), page=found.slice(0,SHOWN), more=found.length>SHOWN;
    const versions=await Promise.all(page.map(async({subject,...version})=>({...version,...subject && {actor:(await identify(id+subject)).slice(0,12)}})));
    return respond({head:row.rev,versions:more?versions:[...versions,{rev:0,kind:"original"}],before:more?page.at(-1)!.rev:null});
  }
  /** What a version looked like becomes the newest change. All that came between stays in the
      history, and so do the comments: they are about the document and not a part of it. */
  private async restore(req:Request,row:Row,person:Person) {
    const {id,rev,expected,...rest}=await payload(req,1024);
    if(!isUuid(id) || Object.keys(rest).length || !Number.isSafeInteger(rev) || rev<0 || rev>row.rev || !Number.isSafeInteger(expected)) return respond({error:"invalid"},400);
    const prior=await this.o.store.find(id);
    if(prior) return prior.subject===person.sub?respond({rev:prior.rev}):denied();
    // Somebody wrote since this person looked. They should see that before it is put away.
    if(expected!==row.rev) return respond({error:"changed",head:row.rev},409);
    const model=await this.load(row), before=this.stand(), target=await this.then(row,rev);
    let made;
    try { made=model.back(target); } catch(error) { this.model=null; throw error; }
    if(!made) return respond({error:"unchanged"},409);
    if(made.update.length>LIMITS.max_update_bytes){ this.model=null; return respond({error:"limit"},413); }
    await this.milestone(row.rev);
    const next=await this.write(row,person,before,{id,kind:"restore",update:made.update,restored:this.revived(made.patch),editorOnly:true,restoredFrom:rev},
      {kind:"restore",rev},made.patch);
    console.info("live.version.restored");
    return respond({rev:next});
  }
  /** Whoever settles a conflict keeps what stands in the cell, or with `restore` puts the other
      value there. Then nobody is asked again. `kept` is what the cell had on their screen, and
      `written` the change that this came with. */
  private async settle(req:Request,row:Row,person:Person) {
    const body=await payload(req,200000);
    if("undo" in body) return this.unsettle(row,person,body);
    if("over" in body) return this.recover(row,person,body);
    const {id,target,cell,lost,kept,written,restore=false,...rest}=body;
    // What was put back can be undone by this number.
    const done=(rev:number)=>respond({rev,...restore && {undo:id}});
    if(!isUuid(id) || Object.keys(rest).length || ![target,cell,lost].every(value=>typeof value==="string") || typeof restore!=="boolean" ||
      !Number.isSafeInteger(written) || !(kept===null || typeof kept==="string" || kept===undefined && !restore)) return respond({error:"invalid"},400);
    const prior=await this.o.store.find(id);
    if(prior) return prior.subject===person.sub?done(prior.rev):denied();
    const clash=(await this.open(row)).find(c=>c.target===target && c.cell===cell && c.lost===lost);
    if(!clash) return respond({error:"settled"},409);
    const model=await this.load(row), now=model.get(target).attrs[cell]??null;
    // Somebody wrote there since the conflict, or since this person looked. That is not theirs to
    // put away unseen, not even if the cell reads as it did before. All requests go one after the
    // other, so nothing comes in between.
    if(written!==clash.written || restore && clash.replaced || kept!==undefined && kept!==now || restore && clash.kept!==now) return respond({error:"changed"},409);
    const before=this.stand();
    let made;
    try { made=restore?model.settle(id,{target,cell,value:lost || null}):model.settle(id,{target,cell}); }
    catch(error:any) {
      this.model=null;
      if(error?.message==="budget_exceeded") throw Object.assign(Error("size"),{code:"MK413"});
      throw error;
    }
    const rev=await this.write(row,person,before,{id,kind:"settle",update:made.update,restored:[{target,cell,lost}],editorOnly:true,putBack:restore},{kind:"settle",id},made.patch);
    console.info("live.cell.settled",{restored:restore});
    return done(rev);
  }
  /** Take back what the change `undo` put into a cell, for the one who made it, and only while that is
      what the cell has from. Anybody's later write keeps it, even one of the same words and one that
      lost to it. What the cell had before comes from the history and not from the request. All
      requests and edits go one after the other, so nothing comes in between. `by` in the answer is the
      write itself: whoever wrote in the cell without knowing of it can tell by that what stands there. */
  private async unsettle(row:Row,person:Person,{id,undo,target,cell,...rest}:any) {
    if(!isUuid(id) || !isUuid(undo) || Object.keys(rest).length || typeof target!=="string" || typeof cell!=="string") return respond({error:"invalid"},400);
    const {store}=this.o, prior=await store.find(id);
    if(prior) return prior.subject===person.sub?respond({rev:prior.rev,by:{peer:prior.peer,counter:prior.counter}}):denied();
    const made=await store.find(undo), changed=()=>respond({error:"changed"},409);
    if(!made) return changed();
    if(made.subject!==person.sub) return denied();
    // An edit, a version that was brought back and another undoing have numbers as well.
    if(!made.putBack) return changed();
    const model=await this.load(row), [op]=model.get(target)?model.wrote([{target,cell}]):[];
    if(!op || (await store.revisions([op]))[0]!==made.rev || model.rewritten(await this.then(row,made.rev),{target,cell})) return changed();
    const was=model.at(await this.then(row,made.rev-1)).find((node:any)=>node.id===target)?.attrs?.[cell]??null, before=this.stand();
    let back;
    try { back=model.settle(id,{target,cell,value:was}); }
    catch(error:any) {
      this.model=null;
      if(error?.message==="budget_exceeded") throw Object.assign(Error("size"),{code:"MK413"});
      throw error;
    }
    const rev=await this.write(row,person,before,{id,kind:"settle",update:back.update,restored:this.revived(back.patch),editorOnly:true,undone:true},{kind:"settle",id},back.patch);
    console.info("live.cell.undone");
    return respond({rev,by:{peer:GENESIS_PEER,counter:before.counter}});
  }
  /** Put on top of an undoing what the same person wrote in that cell without having seen it, and what
      lost to it only by the clock. `over` names the changes that it may go on top of: the undoing, and
      what went on top of it in this way. The cell has to have its value from one of them, which this
      person asked for. What else `over` names counts for nothing. Anybody's later write keeps it, also
      one of the same words: it is another change. So if the cell reads like that already and has it from
      one of these, it is written all the same: an older request of this person that is still on its way
      would go on top of it otherwise. If it has it from anybody else, there is nothing to do. `grant`
      is the recovery generation that it was written under. All requests and edits go one after the
      other, and the database looks at the grant once more when it writes. A refusal names the revision that it is about: once that is there, its
      writer sees what was kept. */
  private async recover(row:Row,person:Person,{id,over,target,cell,value,grant,...rest}:any) {
    if(!isUuid(id) || !isUuid(grant) || Object.keys(rest).length || !Array.isArray(over) || !over.length || over.length>OVER || !over.every(one=>isUuid(one)) ||
      typeof target!=="string" || typeof cell!=="string" || !cell.startsWith("c:") || value!==null && typeof value!=="string") return respond({error:"invalid"},400);
    const {store}=this.o, prior=await store.find(id), changed=()=>respond({error:"changed"},409);
    if(prior) return prior.subject===person.sub?respond({rev:prior.rev}):denied();
    if(grant!==await store.recoveryGeneration(person.sub!)) return changed();
    const model=await this.load(row), refused=(status:number,error:string)=>respond({error,rev:row.rev},status);
    // Nothing goes over what another change put there. If it reads like that already, all is well.
    const kept=()=>(model.get(target)?.attrs[cell]??null)===value?respond({rev:row.rev}):refused(409,"changed");
    const [op]=model.get(target)?model.wrote([{target,cell}]):[];
    if(op?.peer!==GENESIS_PEER) return kept();
    const [now]=await store.revisions([op]), made=await Promise.all(over.map((one:string)=>store.find(one)));
    // The number of an undoing that failed can be that of another change by now.
    if(!made.some(one=>one?.undone && one.subject===person.sub && one.rev===now)) return kept();
    const before=this.stand();
    let put;
    try { put=model.settle(id,{target,cell,value}); }
    catch(error:any) {
      this.model=null;
      if(error?.message==="budget_exceeded") return refused(413,"limit");
      if(error?.message==="invalid") return respond({error:"invalid"},400);
      throw error;
    }
    const rev=await this.write(row,person,before,{id,kind:"settle",update:put.update,restored:this.revived(put.patch),editorOnly:true,undone:true,grant},{kind:"settle",id},put.patch);
    console.info("live.cell.recovered");
    return respond({rev});
  }
  /** Who may be here, by the names that a comment can call them with. */
  private async people(row:Row,sub:string|undefined) {
    const now=Date.now(), here=new Set(this.peers().map(({peer})=>peer.actor)), people=[];
    for(const who of [row.policy.owner,...members(row.policy)]) {
      const role=authorize(row.policy,{sub:who},now);
      if(!role || people.length===SHOWN*5) continue;
      const handle=(await identify(this.o.id+who)).slice(0,12);
      people.push({handle,role,you:who===sub,online:here.has(handle)});
    }
    return respond({people});
  }
  /** Everything that the owner has given away. A link is its hash: the secret is not kept. With
      somebody it says that their role comes from it, and goes when it goes. */
  private access({policy}:Row) {
    const now=Date.now(), {links}=policy;
    return respond({history:!!policy.history,
      people:members(policy).flatMap(subject=>{ const grant=granted(policy,subject,now); return grant?[{subject,...grant}]:[]; }),
      links:Object.entries(links).filter(([,l])=>l.expires>now).map(([link,{role="viewer",expires,pass}])=>({link,role,expires,pass:!!pass}))});
  }
  /** The formulas that lost to another one, without those that were put back or settled. */
  private async open(row:Row) {
    const model=await this.load(row), {store,id}=this.o, seen=new Set<string>(), found:Omit<Open,"written"|"replaced">[]=[];
    for(const {rev,subject,conflicts} of await store.conflicts(SHOWN)) {
      const actor=(await identify(id+subject)).slice(0,12);
      for(const {target,cell,lost,kept} of conflicts) {
        const now=model.get(target)?.attrs, key=JSON.stringify([target,cell,lost]);
        // An emptied cell that lost is listed as an empty value.
        if(!now || (now[cell]??"")===lost || seen.has(key)) continue;
        seen.add(key);
        found.push({rev,actor,target,cell,lost,kept});
      }
    }
    // One question for all, and a cell may have several.
    const cells=[...new Map(found.map(clash=>[spot(clash),clash])).values()], ops=model.wrote(cells), asked=ops.filter((op:unknown)=>op);
    const revs=asked.length?await store.revisions(asked):[], came=new Map<string,number>();
    cells.forEach((clash,i)=>came.set(spot(clash),ops[i]?revs.shift()!:0));
    // A value that lost was written there as well, though it never showed.
    return found.map((clash):Open=>{ const now=came.get(spot(clash))!; return {...clash,
      written:Math.max(now,this.contested.get(spot(clash))??0,clash.rev),replaced:now>clash.rev}; });
  }
  private async noticed(req:Request,sub:string|undefined) {
    const {store}=this.o;
    if(!sub) return denied();
    if(req.method==="GET") {
      const cursor=new URL(req.url).searchParams.get("cursor"), [,at,after]=/^(\d{1,16})_([0-9a-f-]{36})$/.exec(cursor??"")??[];
      if(cursor!==null && !isUuid(after)) return respond({error:"invalid"},400);
      const found=await store.mentioned(sub,SHOWN+1,cursor===null?undefined:{at,comment:after}), page=found.slice(0,SHOWN), last=page.at(-1);
      return respond({mentions:page.map(({thread,comment})=>({thread,comment})),
        nextCursor:found.length>SHOWN && last?last.at+"_"+last.comment:null});
    }
    const {comment,...rest}=await payload(req,1024);
    if(!isUuid(comment) || Object.keys(rest).length) return respond({error:"invalid"},400);
    await store.seen(sub,comment);
    return respond({ok:true});
  }
  private async manage(action:string,row:Row,person:Identity,body:any) {
    const policy=structuredClone(row.policy), {expires}=body;
    let result={};
    if(action==="stop") {
      if(body.savedRev!==row.rev) return respond({error:"changed"},409);
      Object.assign(policy,{stopped:true,links:{},grants:{},joined:{}});
    } else if(action==="revoke") {
      if(typeof body.subject==="string"){ delete policy.grants[body.subject]; delete policy.joined?.[body.subject]; }
      if(typeof body.link==="string") {
        delete policy.links[body.link];
        // Whoever came with it keeps what they have from the owner or from another link.
        for(const [subject,came] of Object.entries(policy.joined??{})) {
          const left=came.filter(link=>link!==body.link);
          if(left.length) policy.joined![subject]=left; else delete policy.joined![subject];
        }
      }
    } else if(action==="access") {
      if(typeof body.history!=="boolean" || !only(body,"history")) return respond({error:"invalid"},400);
      policy.history=body.history;
    } else {
      if(!Number.isSafeInteger(expires) || expires<=Date.now()) return denied();
      if(action==="invite") {
        if(typeof body.subject!=="string" || !GIVEN.includes(body.role) || !/^[a-zA-Z0-9_.@:-]{1,200}$/.test(body.subject)
          || Object.hasOwn(Object.prototype,body.subject)) return denied();
        if(tenantOf(body.subject)!==tenantOf(policy.owner)) return respond({error:"organization"},422);
        policy.grants[body.subject]={role:body.role,expires};
        result={url:this.o.origin+"/#live/"+this.o.id};
      } else {
        const {password,role="viewer"}=body;
        if(!GIVEN.includes(role)) return denied();
        if(password!==undefined && (typeof password!=="string" || encoder.encode(password).length>512)) return denied();
        const secret=this.o.id.replaceAll("-","")+hex(crypto.getRandomValues(new Uint8Array(32)));
        const digest=await identify(secret);
        policy.links[digest]={expires,pass:password?await passcode(password,digest):undefined,...role!=="viewer" && {role}};
        result={url:this.o.origin+"/s/"+secret,link:digest};
      }
    }
    if(!await this.rule(row,policy,person,action==="stop" || action==="revoke"?"revocation":"acl_change")) return respond({error:"changed"},409);
    return respond(result);
  }
  /** A new policy counts for everybody who is here, from now on. */
  private async rule(row:Row,policy:Meta,person:Identity,event:"acl_change"|"revocation") {
    policy.rev=(policy.rev??0)+1;
    if(!await this.o.store.policy(policy,row.rev,{event,actor:person.sub})) return false;
    row.policy=policy;
    await this.review(row);
    console.info("live.policy.ok",{event});
    return true;
  }
  /** Open a share link: a passcode if it has one, then a ticket for this browser. */
  private async enter(token:string,row:Row,req:Request) {
    const {storage,id}=this.o;
    const digest=await identify(token), link=Object.hasOwn(row.policy.links,digest) && row.policy.links[digest];
    if(!link || link.expires<=Date.now()) return denied();
    // A document of an organization stays in it: a link leads only its own accounts there.
    const tenant=tenantOf(row.policy.owner), known=await this.o.account(req);
    if(tenant && tenantOf(known?.sub)!==tenant) return denied();
    const {password}=await payload(req,1024);
    if(link.pass) {
      const bucket="fail/"+digest, prior=await storage.get<{expires:number,count:number}>(bucket);
      const failures=prior && prior.expires>Date.now()?prior:{expires:Date.now()+300000,count:0};
      if(failures.count>=5) return respond({error:"limit"},429);
      if(typeof password!=="string" || !password || await passcode(password,digest)!==link.pass) {
        await this.remember(bucket,{...failures,count:failures.count+1});
        return denied();
      }
      await storage.delete(bucket);
    }
    // To write takes an account, so that every change has somebody's name. For one, a link that
    // lets people comment or edit is an invitation. It never takes away what they have already.
    const {role:offered="viewer"}=link, who=offered==="viewer" && !tenant?null:known;
    if(who?.sub && who.sub!==row.policy.owner && tenantOf(who.sub)===tenant) {
      const policy=structuredClone(row.policy), {joined={}}=policy, came=(Object.hasOwn(joined,who.sub)?joined[who.sub]:[]).filter(link=>Object.hasOwn(policy.links,link));
      if(!came.includes(digest)) {
        policy.joined={...joined,[who.sub]:[...came,digest]};
        if(!await this.rule(row,policy,who,"acl_change")) return respond({error:"changed"},409);
      }
    }
    if(tenant) return respond({id});
    const ticket=crypto.randomUUID();
    await this.remember("ticket/"+await identify(ticket),{link:digest,expires:Math.min(link.expires,Date.now()+3600000)});
    return new Response(JSON.stringify({id,...offered!=="viewer" && !who && {offered}}),{headers:{"content-type":"application/json","cache-control":"no-store",
      "set-cookie":"__Host-live_"+id+"="+ticket+"; Path=/; Secure; HttpOnly; SameSite=Strict; Max-Age=3600"}});
  }
  private async remember(key:string,value:{expires:number,link?:string,count?:number}) {
    if(!await this.o.storage.getAlarm()) await this.o.storage.setAlarm(Date.now()+60000);
    await this.o.storage.put(key,value);
  }
  /** These bytes never enter the document model, event log or a socket. */
  private async recovery(req:Request,row:Row,who:Identity|null,leaf?:string) {
    const {store,origin,id}=this.o, {method}=req;
    if(req.headers.has("upgrade") || method!=="GET" && req.headers.get("origin")!==origin) return denied();
    if(!who?.sub || !who.digest) return respond({error:"login"},401);
    const {sub:subject,digest}=who;
    const active=async()=>edits(authorize(row.policy,who,Date.now())) && (await store.signedIn([digest])).has(digest);
    if(!await active()) return denied();
    if(leaf==="key" && method==="POST") {
      const envelope=await store.envelope(subject,crypto.randomUUID(),hex(crypto.getRandomValues(new Uint8Array(32))));
      return respond({...envelope,actor:(await identify(id+subject)).slice(0,12),sole:true});
    }
    if(!leaf && method==="GET") return respond({branches:await store.recoveryList(subject)});
    if(!leaf || !isUuid(leaf)) return denied();
    if(method==="GET") {
      const data=await store.recoveryGet(subject,leaf);
      if(!data) return respond({error:"missing"},404);
      if(!await active()) return denied();
      return new Response(data as BodyInit,{headers:{"cache-control":"no-store","content-type":"application/octet-stream",
        "x-content-type-options":"nosniff"}});
    }
    if(method!=="PUT" && method!=="DELETE") return denied();
    const generation=req.headers.get("recovery-generation");
    if(!generation || !isUuid(generation)) return denied();
    let data=null;
    if(method==="PUT") {
      if(req.headers.get("content-type")!=="application/octet-stream") throw Error("body");
      data=new Uint8Array(await (await bounded(req,6000000)).arrayBuffer());
      if(data.length<29 || data[0]!==1) throw Error("body");
    }
    if(!await active()) return denied();
    if(generation!==await store.recoveryGeneration(subject)) return denied();
    await store.recoveryWrite(subject,generation,leaf,data);
    return respond({ok:true});
  }
  async fetch(req:Request):Promise<Response> {
    const {id,account}=this.o;
    return this.ordered(async()=>{
      const path=new URL(req.url).pathname, token=TOKEN.exec(path);
      const row=await this.read();
      if(roomOf(path)!==id) return denied();
      if(token) return row && req.method==="POST"?this.enter(token[1]+token[2],row,req):denied();
      // Looked up once: the same account is compared, answered and written for.
      const who=await account(req), name=who?.sub?(await identify(id+who.sub)).slice(0,12):null;
      const meant=req.headers.get(ACTOR) ?? (req.headers.has("upgrade")?new URL(req.url).searchParams.get("actor"):null);
      if(meant!==null && name===null) return respond({error:"login"},401);
      const answer=meant!==null && meant!==name?respond({error:"actor"},412):await this.answer(req,row,who,path,meant!==null);
      // A session that ran out meanwhile is refused as well, and that says nothing about the account.
      const over=who?.expires!==undefined && who.expires<=Date.now();
      if(name!==null && !over && !req.headers.has("upgrade")) answer.headers.set(ACTOR,name);
      return answer;
    }).catch(error=>{ this.broken(); return fault(error); });
  }
  /** `bound` if it is for that account only, and not for a link that the browser has as well. */
  private async answer(req:Request,row:Row|null,who:Identity|null,path:string,bound:boolean):Promise<Response> {
    const {id,store,storage,origin,allows}=this.o, route=ROUTE.exec(path), action=route?.[2];
    if(!row) return denied();
    const ticket=bound?undefined:req.headers.get("cookie")?.split(";").map(v=>v.trim()).find(s=>s.startsWith("__Host-live_"+id+"="))?.split("=")[1];
    if(action?.startsWith("recovery")) return this.recovery(req,row,who,route?.[3]);
    const link=ticket && await storage.get<Identity>("ticket/"+await identify(ticket));
    const identity=who && authorize(row.policy,who,Date.now())?who:link;
    const role=identity && authorize(row.policy,identity,Date.now());
    // The content routes are those of the Rust policy: a whole copy with its history is for
    // whoever may be in the room, what is on the page now is for all.
    const upgrade=req.headers.has("upgrade") && validateUpgrade(req.headers,origin,[COLLAB,LIVE]);
    const leaf=action==="source" || action==="checkpoint" || action==="room" && upgrade===COLLAB?"room":action==="room"?"projection":action;
    // A link is no account, whatever it lets somebody read.
    if(!identity || !role || !allows(identity.sub?role:"link",req.method,"/v1/live/"+id+"/"+leaf)) return denied();
    if(action==="source") {
      // A link ticket can never authorize access to the original.
      if(req.method!=="GET" || !who?.sub || identity!==who || !edits(role)) return denied();
      if(!row.source) return respond({error:"missing"},404);
      const bytes=await store.source();
      if(hex(await sha256(bytes))!==row.source.sha256) return respond({error:"integrity"},503);
      if(!edits(authorize(row.policy,who,Date.now()))) return denied();
      return new Response(bytes as BodyInit,{headers:{"content-type":"application/octet-stream",
        "source-format":row.source.format,"source-sha256":row.source.sha256,"manifest-digest":row.source.manifest,
        "import-profile":"native-review","cache-control":"no-store","x-content-type-options":"nosniff"}});
    }
    const actor=(await identify(id+("sub" in identity?identity.sub:ticket))).slice(0,12);
    if(action==="room") {
      const place=seat(role,this.peers().filter(({peer})=>peer.mode==="collab").length), waiting=place!==role;
      if(!req.headers.has("upgrade")) return respond({role:place,waiting,rev:row.rev,app:(await this.load(row)).app,
        ...edits(place) && row.source && {sourceFormat:row.source.format},policy_rev:row.policy.rev??0,actor,
        history:remembers(row.policy,identity,role),account:!!identity.sub,
        // A subject here names its tenant as well, so no two accounts have the same name.
        ...identity.sub && {bound:actor,sole:true}});
      if(!upgrade || upgrade===COLLAB && !edits(place)) return denied();
      const session=uuid(actor+hex(crypto.getRandomValues(new Uint8Array(10))));
      const {sub,link,expires,digest}=identity;
      const peer:Peer={room:id,sub,link,expires,digest,session,actor,role:place,waiting,history:remembers(row.policy,identity,role),mode:upgrade===COLLAB?"collab":"live",joined:Date.now(),
        heard:0,said:0,open:true};
      return this.o.upgrade(peer,upgrade);
    }
    if(action==="checkpoint") return new Response(await store.base(row.checkpoint.rev) as BodyInit,{headers:{"content-type":"application/octet-stream",
      "cache-control":"no-store","x-content-type-options":"nosniff"}});
    if(action==="conflicts") return respond({cellConflicts:await this.open(row)});
    if(action==="mentions") return this.noticed(req,identity.sub);
    if(action==="people") return this.people(row,identity.sub);
    if(action==="access" && req.method==="GET") return role==="owner"?this.access(row):denied();
    const person={...identity,actor};
    // The right to write may be gone by the time that it is written.
    const asked=(work:Promise<Response>)=>work.catch(async error=>{
      if(error?.code!=="MK401") throw error;
      await this.withdrawn();
      return denied();
    });
    if(action==="versions") return this.history(req,row,person,role);
    if(action==="restore") return asked(this.restore(req,row,person));
    if(action==="settle") return asked(this.settle(req,row,person));
    if(req.method==="GET") {
      const model=await this.load(row);
      return respond({rev:row.rev,role,app:model.app,revision:model.revision,nodes:model.outline.whole().upserts,threads:model.threads()});
    }
    const body=await payload(req);
    if(action==="comments") return asked(this.remark(person,role,row,body));
    return role==="owner"?this.manage(action!,row,identity,body):denied();
  }
}
