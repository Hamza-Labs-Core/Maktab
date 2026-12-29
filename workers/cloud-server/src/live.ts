import { merge } from "../../../crates/maktab-web/js/live-model.mjs";

export type Role = "viewer"|"commenter"|"editor"|"owner";
type Grant = {role: Exclude<Role,"owner">, expires:number};
export type Identity = {sub?:string,link?:string,expires?:number};
export type Meta = {owner:string, grants:Record<string,Grant>, links:Record<string,{expires:number,pass?:string}>, stopped?:boolean};
type Anchor = {target:string,start:number,end:number};
type Thread = {id:string, text:string,actor:string,anchor:Anchor, detached:boolean, resolved:boolean,
  replies:{text:string,actor:string}[]};
type Field = {text:string, ids:string[]};
export type State = {app:string,rev:number,fields:Record<string,Field>,comments:Thread[]};
export type Change = {id:string, kind:string, target?:string,anchor?:Anchor, text?:string, thread?:string,
  resolved?:boolean, insert?:string, after?:string|null, remove?:string[]};

export const protocol = "maktab.live.v1";
export const validateUpgrade = (headers:Headers,origin:string) => headers.get("origin") === origin &&
  headers.get("upgrade")?.toLowerCase() === "websocket" && headers.get("sec-websocket-protocol") === protocol;

export async function identify(value:string) {
  const digest = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(value));
  return Array.from(new Uint8Array(digest), b=>b.toString(16).padStart(2,"0")).join("");
}

export function authorize(meta:Meta, user:Identity, now:number):Role|null {
  if (meta.stopped || (user.expires !== undefined && user.expires <= now)) return null;
  if (user.sub && user.sub === meta.owner) return "owner";
  const grant = user.sub && Object.hasOwn(meta.grants,user.sub) && meta.grants[user.sub];
  if (grant && grant.expires > now) return grant.role;
  if (user.link && meta.links[user.link]?.expires > now) return "viewer";
  return null;
}

export function seat(role:Role,occupied:number):Role {
  return role==="editor" && occupied>=100?"viewer":role;
}

export function can(role:Role,kind:string) {
  if (kind === "presence") return true;
  if (["comment","reply","resolve"].includes(kind)) return role !== "viewer";
  if (kind === "edit") return role === "owner" || role === "editor";
  return role === "owner" && ["invite","link","stop","revoke"].includes(kind);
}

function requireValid(ok:unknown): asserts ok {
  if (!ok) throw Error("invalid");
}
const targetName = /^[A-Za-z0-9][A-Za-z0-9._:-]{0,100}$/;
const uuid = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;
const only = (o:object,names:string[]) => Object.keys(o).every(k=>names.includes(k));
export function initial(app:string,values:Record<string,string>):State {
  requireValid(["nosos","jadawel","shara2e7","rosoom","wathaeq"].includes(app));
  const fields:Record<string,Field> = Object.create(null);
  let total=0;
  for (const [target,text] of Object.entries(values)) {
    requireValid(targetName.test(target) && typeof text==="string" && (total+=text.length)<=200000);
    fields[target]={text,ids:Array.from(text,(_,i)=>i.toString(36))};
  }
  requireValid(Object.keys(fields).length>0 && Object.keys(fields).length<=10000);
  return {app,fields,rev:0,comments:[]};
}

function anchor(doc:State,a?:Anchor & {first?:string,last?:string,left?:string}) {
  requireValid(a && typeof a.target==="string" && only(a,["target","start","end","first","last","left"]) &&
    Object.hasOwn(doc.fields,a.target) && Number.isInteger(a.start) && Number.isInteger(a.end) &&
    a.start>=0 && a.start<=a.end);
  const {target}=a;
  const ids=doc.fields[target].ids;
  if(a.left!==undefined) {
    const start=ids.indexOf(a.left)+1;
    requireValid(start>0 && a.start===a.end);
    return {target,start,end:start};
  }
  if(a.first!==undefined || a.last!==undefined) {
    requireValid(typeof a.first==="string" && typeof a.last==="string");
    const start=ids.indexOf(a.first), end=ids.indexOf(a.last)+1;
    requireValid(start>=0 && start<end);
    return {target,start,end};
  }
  requireValid(a.end<=ids.length);
  return {target,start:a.start,end:a.end};
}

export function apply(doc:State,e:Change,actor:string,role:Role) {
  requireValid(can(role,e.kind) && typeof e.id==="string" && uuid.test(e.id));
  const exact = (...fields:string[]) => requireValid(only(e,["id","kind","actor",...fields]));
  if (e.kind==="presence") {
    exact("anchor");
    return {kind:"presence",actor,anchor:anchor(doc,e.anchor)};
  }
  if (e.kind==="edit") {
    exact("target","after","remove","insert");
    requireValid(typeof e.target==="string" && Object.hasOwn(doc.fields,e.target)
      && (e.after===null || typeof e.after==="string") && typeof e.insert==="string"
      && e.insert.length<=16384 && Array.isArray(e.remove) && e.remove.every(v=>typeof v==="string"));
    const old=doc.fields[e.target];
    const next=merge(old,e);
    requireValid(next.ids.length<=200000 && new Set(next.ids).size===next.ids.length);
    const positions=new Map(next.ids.map((id,i)=>[id,i]));
    for (const c of doc.comments) {
      if (c.detached || c.anchor.target!==e.target) continue;
      const {start,end}=c.anchor;
      if (start===end && !start) continue; // whole object
      if(start===end){
        const left=positions.get(old.ids[start-1]);
        if(left===undefined) c.detached=true;
        else c.anchor.start=c.anchor.end=left+1;
        continue;
      }
      let lo=start,hi=end-1;
      while(lo<=hi && !positions.has(old.ids[lo])) lo++;
      while(hi>=lo && !positions.has(old.ids[hi])) hi--;
      if(lo>hi) c.detached=true;
      else Object.assign(c.anchor,{start:positions.get(old.ids[lo]),end:positions.get(old.ids[hi])!+1});
    }
    doc.fields[e.target]=next;
  } else {
    if (e.kind!=="resolve") requireValid(typeof e.text==="string" && e.text.trim() && e.text.length<=4000);
    if (e.kind==="comment") {
      exact("anchor","text");
      doc.comments.push({id:e.id,actor,text:e.text!,anchor:anchor(doc,e.anchor),detached:false,resolved:false,replies:[]});
    } else {
      const thread=doc.comments.find(c=>c.id===e.thread);
      requireValid(thread);
      if (e.kind==="reply") {
        exact("thread","text");
        thread.replies.push({actor,text:e.text!});
      } else {
        exact("thread","resolved");
        requireValid(e.kind==="resolve" && typeof e.resolved==="boolean");
        thread.resolved=e.resolved;
      }
    }
  }
  doc.rev++;
}

// Never spread the stored record. Exclude grants, originals, deleted characters,
// event bodies, pending operations, passcode hashes and history at every send.
export function project(doc:State,role:Role) {
  return {app:doc.app,rev:doc.rev,role,
    fields:Object.fromEntries(Object.entries(doc.fields).map(([key,f])=>[key,{text:f.text,ids:f.ids}])),
    comments:doc.comments.map(({id,actor,text,anchor,detached,resolved,replies})=>
      ({id,actor,text,anchor,detached,resolved,replies:replies.map(({actor,text})=>({actor,text}))}))};
}
