// One person in a shared document: the connection, the copy on this device, and the edits that
// the room has not confirmed yet. It touches no page. The network, the journal and the clock
// are handed in, so the tests run it as it is against the real room.
import { CODEC, GENESIS_PEER, Inbound, Outbound, PROTOCOL as COLLAB, SCHEMA_VERSION, handles, opId, same, sha256 } from "./live-wire.mjs";
import { MODEST, Model, Outline } from "./live-document.mjs";
import { finished, history, spent, spot } from "./live-journal.mjs";

const LIVE="maktab.live.v1";
/** How long an undoing waits for its answer, in milliseconds. */
const PATIENCE=20000;
/** How often the room can turn down what puts a cell right before it is set aside as a copy. */
const TURNS=5;
const encoder=new TextEncoder(), decoder=new TextDecoder("utf-8",{fatal:true});
export const edits=role=>role==="owner" || role==="editor";
/** Whether an answer of the room may be about the account of `one`, so that an open document goes on.
    A server that cannot tell accounts apart gives no `bound`. What comes from there has only the older
    name, and on a server that can tell this proves something only if it is `sole`: of no other
    account. Without `bound` it proves nothing: see `proves` in the panel for who gets kept work. */
export const isOf=({actor,bound,sole},one)=>one.bound?bound===one.bound:actor===one.actor && (!bound || sole===true);
const numbered=({op,note})=>op?op.peer+":"+op.counter:note.id;
/** The same with all that it had been before a tab replaced it: see `replan`. Two tabs can have the same edit, each
    from another moment. What puts a cell right is an edit of its own, and has nothing of the one that it is about. */
const lineage=item=>[numbered(item),...item.was??[]];
/** How many edits end with the right to edit: each of them once, whatever it is waiting for, and also
    if it is about several cells. `items` were not sent, and the room has those that are `owed`. Of
    these only what is still open counts: in `claims`, or refused. `open` if there is something the
    room has. Of a claim that no edit here has, all that is known is its own number. */
function losing(items,owed,claims) {
  const unsent=new Set(items.filter(({op})=>op).map(numbered)), waits=new Set(claims.filter(({settled})=>!settled).map(({again})=>again));
  const sent=new Set(owed.filter(({op,over})=>op && over?.some(({again})=>waits.has(again))).map(numbered).filter(id=>!unsent.has(id)));
  for(const {over} of [...items,...owed]) for(const {again} of over??[]) waits.delete(again);
  return {lost:unsent.size+sent.size+waits.size,...sent.size+waits.size>0 && {open:true}};
}
/** Gives what tells the numbers of all that this person wrote there before a claim. It names only the last few
    itself, and these name the ones before them. So it follows the names through all `rows`, whatever order they
    have: what came back from the server's copy is behind the others, also if it is older. */
function ancestry(rows) {
  const names=new Map(), key=(id,again)=>id+" "+again;
  for(const {over} of rows) for(const one of over??[]) if(one.again) {
    const at=key(one.id,one.again);
    names.set(at,[...names.get(at)??[],...one.over??[]]);
  }
  return claim=>{
    const found=new Set(), left=[...claim.over??[]];
    while(left.length) {
      const again=left.pop();
      if(again===claim.again || found.has(again)) continue;
      found.add(again);
      left.push(...names.get(key(claim.id,again))??[]);
    }
    return found;
  };
}
/** Whether a row of the journal still has this claim. Older rows do not have its own number. */
const among=(claim,over)=>!!over?.some(one=>one.id===claim.id && (one.again??claim.again)===claim.again);
/** Whether these operations of a writer, which begin at a number, are in a version: a Map of writers. */
const within=(version,[peer,counter])=>(version.get(String(peer))??0)>counter;
/** Each of these operations once. */
const apart=(...spans)=>[...new Map(spans.map(one=>[numbers(one),one])).values()];
const numbers=([peer,counter])=>peer+":"+counter;
/** Whether a version has anything by a writer with a small number: see `modest`. */
const modestIn=version=>[...version.keys()].some(peer=>Number(peer)>GENESIS_PEER && Number(peer)<MODEST);
/** Whether `on` of a row names all own corrections that its edit is on top of, so that what it does not name is not
    ours. It does as the edit was written. An older version that wrote an edit anew put there only what it had found
    out until then, and that looks the same. So for one that `was` something else this has to be said, in `whole`.
    Otherwise what `on` names is ours all the same, and of the rest nothing is known. */
const entire=({on,was,whole})=>!!on && (!!whole || !was?.length);
/** What puts a cell right says so: `mends` has whose writes it is about. The room takes it only while the cell
    has its value from one of these, and looks at that when it writes. */
const mending=(op,mends)=>({...op,intent:encoder.encode(JSON.stringify({...JSON.parse(decoder.decode(op.intent)),mends}))});
/** An older version kept that only beside the edit, and not in it. Nothing else of the edit is different then. */
const guarded=({op,mends})=>mends && !JSON.parse(decoder.decode(op.intent)).mends?mending(op,mends):op;
/** What an edit says that it does, one by one. */
const intentsOf=op=>{ const all=JSON.parse(decoder.decode(op.intent)); return all.intents??[all]; };
/** Whether it is an edit that somebody would miss. What they have dismissed is none, nor what puts that right. */
const missed=item=>!!item.op && !item.mends && !spent(item);
/** What is still open of these rows. What another one names, itself or through those between them, is older than
    that, and not asked for any more, also if the newer one was refused. Of those that do not name each other the
    last one counts. An answer can get lost, or the journal may not have noted it, so what the room has
    confirmed says nothing about the order. */
function standing(rows) {
  const claims=new Map(), refused=new Map();
  const all=rows.flatMap(({over})=>over??[]), old=new Set();
  for(const claim of all) claim.again??=crypto.randomUUID();
  const before=ancestry(rows);
  for(const claim of all) for(const again of before(claim)) old.add(claim.id+" "+again);
  for(const claim of all) if(!old.has(claim.id+" "+claim.again)) {
    if(claim.refused) refused.set(claim.again,claim); else claims.set(claim.id,claim);
  }
  return {claims,refused};
}
/** What ends with a right, each edit and each comment once. `rows` are all that the device had, also from
    other tabs. The rest is what this tab knows: `items` that were not sent, those that the room has, and
    the claims. In `was` a row has what it had been before another tab replaced it: see `replan`. Either side can have
    the newer one, for a tab can set aside what it has after another one has replaced that. Then the newer one counts,
    without what was dismissed of either. */
export function remains(rows,{items,owed,claims}) {
  const name=item=>item.op || item.note?numbered(item):undefined, there=new Set(owed.map(name)), known=new Set(rows.map(name));
  const found=[...rows,...[...owed,...items].filter(item=>!known.has(name(item)))], replaced=new Set(found.flatMap(({was})=>was??[])), dismissed=new Set();
  const all=found.filter(item=>!replaced.has(name(item))).map(item=>{
    const gone=item.op && !item.mends?found.filter(one=>item.was?.includes(name(one))).flatMap(({gone})=>gone??[]):[];
    if(!gone.length) return item;
    const over=item.over?.filter(one=>!gone.includes(spot(one)) || void dismissed.add(one.again));
    return {...item,gone:[...new Set([...item.gone??[],...gone])],...over && {over}};
  }), has=item=>item.arrived || there.has(name(item));
  const settled=new Set([...dismissed,...claims.filter(one=>one.settled).map(({again})=>again)]), now=standing(all);
  const open=[...now.claims.values(),...now.refused.values()].filter(({again})=>!settled.has(again));
  for(const one of claims) if(!settled.has(one.again) && !open.some(({id})=>id===one.id)) open.push(one);
  const notes=new Map();
  for(const item of [...items,...rows]) if(item.note && !item.arrived && !notes.has(item.note.id)) notes.set(item.note.id,item);
  return {...losing(all.filter(item=>!has(item) && missed(item)),all.filter(item=>item.op && has(item)),open),notes:[...notes.values()]};
}
/** What the journal is before the room is asked about a right, where it can tell. */
const observe=journal=>journal.observe?.().catch(()=>({unread:true,rows:new Set()}));
/** Takes everything out of a journal, and gives its `rows`. What cannot be read is not known. If it `stays` there
    are none. That says why: "elsewhere" if another tab has opened the document, or something was written since
    `seen`, see `observe`, "failed" if the device did not do it and still has work, and "unread" if it does not even
    say whether it has any. Then nothing is known to be gone, nor to be there in the last case, and it is not
    tried again here: the right can be back by then. Whoever opens the document next asks the room first, see
    `clearEnded` and `clearRevoked`. */
async function emptied(journal,actor,options) {
  const own=rows=>({rows:rows.filter(row=>row.actor===undefined || row.actor===actor)}), elsewhere={stays:"elsewhere"};
  try {
    // Without that nobody can tell what has come since.
    if(options.seen?.unread) throw Error("journal");
    if(journal.drain) {
      const rows=await journal.drain(options);
      return rows?own(rows):elsewhere;
    }
    const rows=(await journal.list()).map(({value})=>value), done=await journal.clear(options);
    return done?.stays?elsewhere:own(rows);
  } catch {
    const there=journal.hasPending?await journal.hasPending().catch(()=>undefined):true;
    console.debug(there===undefined?"live.journal.unread":"live.journal.kept");
    if(there!==false) return {stays:there?"failed":"unread"};
    // There was nothing to delete but what only this page has.
    journal.page?.pending.clear();
    return own([]);
  }
}
/** Numbers of writers are never used again, so a tab that was copied is no danger. What another
    tab left in the journal still goes out under the number of that tab: see `rebind`. */
function writer() {
  const raw=crypto.getRandomValues(new BigUint64Array(1))[0];
  const peer=Number(BigInt.asUintN(53,raw));
  return peer>=MODEST?peer:writer();
}
/** One with a small number, for what puts a cell right: see `corrections`. Of two writes with the same time the one
    of the higher number stands, and no `writer` has a lower one, nor has a regional server: see
    `MIN_MINTED_PEER_ID` in identity.rs. What the room itself writes in a cell has a later time: see `settle` and
    `back` in the document. Versions from before that could take any number. If one of these loses to this, both
    have been written without knowing of each other, and the room lists it as a conflict. If this one is the later to
    arrive, the room does not take it at all: see `mending`. Never one that is
    `taken`, see there: then that is taken as well. */
function modest(taken) {
  const peer=Number(BigInt.asUintN(40,crypto.getRandomValues(new BigUint64Array(1))[0]));
  if(peer<=GENESIS_PEER || taken.has(String(peer))) return modest(taken);
  taken.add(String(peer));
  return peer;
}

export class Session {
  /** `load` gives the Loro module. Only somebody who edits needs it. `lapsed` asks the server what a
      refusal meant: nothing if the access is gone, "reduced" if only the right to edit is, and
      any other word if that is not certain. Without it every refusal is a revocation. The fourth
      argument of `request` is whom it is meant for. `bound` is the name of the account on a server
      that refuses anybody else. `actor` is the older one that what was kept here goes by. */
  constructor({id,journal,refresh,load,request,open,emit,lapsed,later=setTimeout}) {
    Object.assign(this,{id,journal,refresh,load,request,open,emit,lapsed,later,path:"/v1/live/"+id+"/",status:"pending",reason:null,
      role:null,waiting:false,app:null,actor:null,rev:-1,head:0,model:null,outline:null,notes:[],outbox:[],withheld:[],owed:[],claims:new Map(),refused:new Map(),bound:undefined,unsaved:0,
      others:new Map(),socket:null,own:null,peer:null,synced:false,lost:false,frozen:false,over:false,attempt:0,turn:0,at:null,
      chain:Promise.resolve(),writing:Promise.resolve(),had:new Map(),voided:new Map(),due:false,checking:null,tainted:false,stale:false,blocked:null,asking:null,marks:new WeakMap(),astray:new WeakSet(),inCopy:null,line:null,lines:new WeakMap(),link:null,links:new WeakMap(),waited:new WeakSet(),shed:false,parting:false,unsent:false,outdated:false,gate:null,holds:new Set(),told:new Set(),named:null,beside:[],gathering:0});
  }
  /** Gives an edit what the room knows it by. It is the same each time, so an edit that had to be kept
      without it is no other one later. */
  async complete(item) {
    const {op}=item;
    if(!op || op.op_id) return;
    const op_id=await opId(this.id,op.peer,op.counter), hash=await sha256(op.update);
    item.op={op_id,...op,sha256:hash};
  }
  /** Puts each edit of the queue behind those that it was written on top of. The journal can have them in
      another order if some came back from the server's copy. All else stays where it is. */
  arrange() {
    const lists=new Map(), at=new Map(), out=[];
    try {
      for(const item of this.outbox) if(item.op) {
        const peer=String(item.op.peer);
        if(!lists.has(peer)) lists.set(peer,[]);
        lists.get(peer).push(item);
      }
      for(const list of lists.values()) list.sort((a,b)=>a.op.counter-b.op.counter);
      const take=(peer,end)=>{
        const list=lists.get(peer)??[];
        for(let i;(i=at.get(peer)??0)<list.length && list[i].op.counter<end;) {
          at.set(peer,i+1);
          for(const [on,until] of this.vectorOf(list[i].op.base.vector)) take(on,until);
          out.push(list[i]);
        }
      };
      for(const item of this.outbox) if(item.op) take(String(item.op.peer),item.op.counter+1); else out.push(item);
    } catch { return; } // What cannot be read is judged when it is to go out.
    this.outbox=out;
  }
  /** What the others call this person. */
  get name(){ return this.bound??this.actor; }
  /** Whether the server has shown that whoever is here wrote what was left in this session. By its name
      alone, somebody else may have come back with the connection. */
  get known(){ return !!this.bound || !!this.journal.generation && !this.journal.page?.doubt; }
  get view(){ return this.model?.outline??this.outline; }
  /** Whether the document here can show an edit that the room has not confirmed, whatever became of it: one that was
      dismissed stays in the copy until `cleanModel`. This is about who may see it, and `missed` about what is lost. */
  get displayed(){ return this.tainted || [...this.outbox,...this.withheld].some(({op})=>op); }
  /** A regional server keeps the threads `beside` the document, and not in it. */
  get threads(){ return this.model?[...this.model.threads(),...this.beside]:this.notes; }
  /** A queued edit is fresh only in the model that already contains it. */
  replaceModel(model) {
    this.model=model;
    // What comes from the room has nothing in it that did not get there.
    this.tainted=false;
    // A pending journal write can call flush before the socket finishes closing.
    this.synced=false;
    this.rev=-1;
    for(const item of this.outbox) item.fresh=false;
  }
  /** Who else is here, and where they are now. */
  people() {
    const out=[];
    for(const [session,{pin,anchor}] of this.others) {
      const place=pin && this.model?this.model.locate(pin):anchor;
      out.push({session,actor:session.replaceAll("-","").slice(0,12),anchor:{target:place.target,start:place.start,end:place.end}});
    }
    return out;
  }

  // ---- Connection ----
  async start(info) {
    // What the room has already is there only for what it may still have to go on top of: see `claims`.
    // `began` has all of it in the order in which it was written, whatever the room has confirmed since.
    try {
      for(const {key,value} of await this.journal.list()) {
        if(finished(value)) {
          void this.drop({...value,key}).catch(()=>{});
          continue;
        }
        const item={...value,key,fresh:false};
        (value.arrived?this.owed:this.outbox).push(item);
        (this.began??=[]).push(item);
      }
    } catch { return this.sealConflict("journal"); }
    return this.connect(info);
  }
  /** `again` if the room has already said that the right to edit is gone, and is asked once more. */
  async connect(info,again=false) {
    if(this.frozen) return;
    const turn=++this.turn, current=()=>!this.frozen && turn===this.turn;
    let seen;
    try {
      if(!info) {
        // The answer can end a right, and then another tab may have it back already.
        const look=observe(this.journal);
        if(look) { seen=await look; if(!current()) return; }
        const res=await this.request(this.path+"room");
        if(!current()) return;
        if([401,403,404].includes(res.status)) return this.revoke();
        if(!res.ok) throw Error("unavailable");
        info=await res.json();
        if(!current()) return;
        if(this.actor && !isOf(info,this)) return this.revoke();
        // Only the key of an editor shows whose work this is where a server cannot tell accounts
        // apart. Somebody who gets none may be another one of that name: nothing is deleted or shown.
        if(this.actor && !info.bound && this.journal.generation && !edits(info.role) && !info.waiting) {
          this.parting=true;
          return this.revoke();
        }
        // The same account may have lost and regained its grant while offline.
        // Never replay an old generation into that new grant.
        if(this.refresh && this.actor===info.actor && (edits(info.role) || info.waiting)) {
          const journal=await this.refresh(info,this.journal);
          if(!current()) return;
          this.journal=journal;
        }
      }
      // Whose work this is counts before anything here can fail, and however often it is tried again.
      // Until then a refusal would be one of somebody without an account, who has nothing to lose,
      // and the next one who signs in would be taken for the writer.
      if(!this.actor) {
        // A tab can change accounts while signed out. Only replay the returning writer's queue.
        // Older journal rows predate actor tags and retain their original tab scope.
        const own=item=>item.actor===undefined || item.actor===info.actor;
        this.outbox=this.outbox.filter(own);
        this.owed=this.owed.filter(own);
        const {claims,refused}=standing((this.began??[]).filter(own));
        for(const [id,claim] of claims) this.claims.set(id,claim);
        for(const [again,claim] of refused) this.refused.set(again,claim);
        this.began=null;
        Object.assign(this,{actor:info.actor,bound:info.bound||undefined,account:info.account??info.role!=="viewer"});
      }
      if(edits(info.role)) this.loro??=await this.load();
      for(const item of this.outbox) await this.complete(item);
      if(edits(info.role)) this.arrange();
    } catch(error) {
      if(!current()) return;
      if(["401","403","404"].includes(error.message)) return this.revoke();
      return this.retry();
    }
    if(!current()) return;
    // The server has learned to tell accounts apart, and this is still the same one.
    if(!this.bound && info.bound) this.emit({kind:"bound",info});
    this.bound=info.bound||undefined;
    const collab=edits(info.role), waiting=info.role==="viewer" && info.waiting===true;
    const wasWaiting=this.waiting;
    let parting;
    Object.assign(this,{role:info.role,waiting,app:info.app,actor:info.actor,policy:info.policy_rev,history:info.history,
      account:info.account??info.role!=="viewer"});
    if(!waiting && info.role!=="viewer" && this.journal.listBranches) {
      // Recheck rights before exposing a local copy. A projection must never open a writer's history.
      let branches;
      try { branches=await this.journal.listBranches(); }
      catch { if(current()) return this.sealConflict("journal"); return; }
      if(!current()) return;
      // Another tab can have set a copy aside meanwhile. A document that is open here goes on, unless the copy has
      // something that still waits in this tab.
      const branch=branches.find(b=>b.actor===this.actor && (!this.model || this.shares(b)) && (collab || !b.snapshotBytes && !b.entries.some(item=>item.op)));
      if(branch) return this.giveWay(branch);
    }
    if(collab) {
      // A projection's revision says nothing about the new model's checkpoint.
      if(!this.model) this.rev=-1;
      this.outline=null;
      this.shed=false;
      if(wasWaiting) console.debug("live.outbox.resume",{queued:this.outbox.length});
    } else {
      // Watch the projection only. Finish saving edits made just before the role changed.
      const hadModel=!!this.model;
      // The page goes on showing all that is in the copy from before, until the room's own document is here. Also
      // what was dismissed: nobody misses it, so it is not counted, and still it is only for its writer. A page
      // that had the room's own document already shows nothing of that.
      if(hadModel) {
        this.outdated||=this.unsaved>0 || this.displayed || this.owed.length>0 || this.claims.size>0 || this.refused.size>0;
        this.replaceModel(null);
      }
      // If another turn takes over while this one waits, it has to know.
      if(!waiting) this.shed||=hadModel;
      await this.writing;
      if(!current()) return;
      if(waiting) {
        console.debug("live.outbox.pause",{queued:this.outbox.length});
      } else if(this.journal.generation!==undefined || this.shed || this.owed.length || this.claims.size || this.refused.size || [...this.outbox,...this.withheld].some(item=>item.op || info.role==="viewer")) {
        if(seen && !again) {
          // That answer may have been on its way for long. This tab could be edited all the time, and the same
          // right can hold again. Nothing can be written here any more, so the room is asked about what there
          // is now. Nothing of it goes before that. If the right does hold, all of it goes out.
          console.debug("live.outbox.recheck",{queued:this.outbox.length+this.withheld.length});
          this.emit({kind:"role"});
          return this.connect(undefined,true);
        }
        // What the room has and is not settled ends here too. Another grant does not bring it back.
        const mine={items:[...this.outbox,...this.withheld],owed:this.owed,claims:[...this.claims.values(),...this.refused.values()]};
        console.debug("live.outbox.discard",{reason:"downgrade",queued:this.outbox.length+this.withheld.length});
        Object.assign(this,{outbox:[],withheld:[],owed:[],claims:new Map(),refused:new Map(),shed:false});
        // Another tab that is closed by now may have left something here as well. It is counted and handed
        // over like the rest. A turn that comes meanwhile finds empty queues, so this one says it in any
        // case. The journal first lets go of what the page has.
        // If that has gone on elsewhere, or the device did not do it, what the device has is neither deleted nor
        // lost. Only what this tab has alone ends, and its comments are handed over all the same.
        const {page}=this.journal, left=mine.items.filter(({key,note})=>note || key===undefined || page?.pending.has(key));
        parting=emptied(this.journal,this.actor,{activeOnly:!this.journal.generation,seen}).then(({rows,stays})=>{
          if(rows) return remains(rows,mine);
          page?.pending.clear();
          return {...remains([],{items:left,owed:[],claims:[]}),failed:stays==="failed",unread:stays==="unread"};
        });
      }
    }
    if(!collab && !waiting && this.journal.generation) {
      this.journal=this.refresh(info,this.journal);
    }
    this.emit({kind:"role"});
    if(this.claims.size || this.refused.size) this.emit({kind:"claims"});
    if(parting) {
      const {lost,open,notes,failed,unread}=await parting;
      if(lost || notes.length || failed || unread) this.emit({kind:"unsent",count:lost,...open && {open},...notes.length && {notes},...failed && {failed},...unread && {unread}});
      if(!current()) return;
    }
    const socket=this.socket=this.open(this.path+"room"+(this.bound?"?actor="+this.bound:""),collab?COLLAB:LIVE);
    socket.binaryType="arraybuffer";
    this.inbound=new Inbound(this.id);
    this.outbound=new Outbound(this.id);
    if(collab) socket.onopen=()=>{
      if(socket!==this.socket) return;
      // A new model always gets a new number, also when one of before waits in the queue.
      this.own=this.model?.peer??writer();
      const peer=this.peer=this.outbox.find(({op})=>op)?.op.peer??this.own, stamp=this.stale?undefined:this.model?.stamp();
      this.frame("hello",{codec:CODEC,schema:SCHEMA_VERSION,peer,vector:stamp?.vector??new Uint8Array(1),frontier:stamp?.frontier??new Uint8Array(1),
        last_lsn:this.model && !this.stale?Math.max(this.rev,0):0,generation:0,capabilities:0});
    };
    socket.onmessage=({data})=>{
      this.chain=this.chain.then(async()=>{
        if(socket===this.socket) await (typeof data==="string"?this.hear(JSON.parse(data)):collab?this.receive(new Uint8Array(data)):this.read(JSON.parse(decoder.decode(data))));
      }).catch(()=>{ if(socket===this.socket) socket.close(); });
    };
    // Revocation takes effect even while the message chain is waiting for a seal.
    socket.onclose=({code})=>{
      if(code===4003 && (socket===this.socket || this.status==="conflict")) return this.revoke();
      this.chain=this.chain.then(()=>this.closed(socket,code));
    };
  }
  closed(socket,code) {
    if(socket!==this.socket) return;
    this.socket=this.link=null;
    this.synced=false;
    this.others.clear();
    for(const item of this.outbox) item.sent=false;
    this.emit({kind:"people"});
    if(this.over) return;
    if(code===4003) return this.revoke();
    if(code===4002) return this.sealConflict(this.reason??"refused");
    if(code===4001) return void this.connect();
    this.retry();
  }
  retry() {
    this.lost=true;
    this.tell();
    const turn=this.turn;
    this.later(()=>{ if(turn===this.turn && !this.frozen) this.connect(); },Math.min(30000,500*2**this.attempt++)+Math.random()*300);
  }
  /** The browser is online again: do not wait for the next try. */
  wake(){ if(!this.frozen && !this.socket && this.lost){ this.attempt=0; return this.connect(); } }
  stopTransport() {
    this.frozen=true;
    this.synced=false;
    this.turn++;
    const socket=this.socket;
    this.socket=null;
    socket?.close(1000);
  }
  dispose() {
    this.stopTransport();
    this.over=true;
  }
  stop(){ this.dispose(); }
  revoke(){
    // A late answer to somebody who has left already says nothing about their rights.
    if(this.lapsed && (this.status==="revoked" || this.over && this.status!=="conflict")) return;
    const {journal,owed}=this, outbox=[...this.outbox,...this.withheld], sealed=this.branch?.entries??[], claims=[...this.claims.values(),...this.refused.values()];
    // The page goes on showing it, and only its writer may see it there.
    this.unsent=this.unsaved>0 || this.outdated || claims.length>0 || this.displayed || sealed.some(({op})=>op);
    if(!this.lapsed) console.debug("live.outbox.discard",{reason:"revoked",queued:outbox.length});
    this.dispose();
    Object.assign(this,{status:"revoked",model:null,outline:null,notes:[],beside:[],outbox:[],withheld:[],owed:[],claims:new Map(),refused:new Map(),branch:null});
    if(!this.lapsed) journal.clear().catch(()=>{});
    this.emit({kind:"status",value:"revoked"});
    if(this.lapsed) void this.retire(journal,outbox,{sealed,owed,claims});
  }
  /** The document is closed already. What was not sent goes only if the right to send it is gone.
      Otherwise it stays, encrypted, for when the same account is back: another tab may have
      written it, and the refusal may have been meant for an older sign-in. */
  async retire(journal,outbox,{sealed,owed,claims}) {
    await this.writing;
    const seen=await observe(journal);
    let why=await this.lapsed().catch(()=>"unknown");
    console.debug("live.outbox.retire",{why:why||"revoked",queued:outbox.length+this.outbox.length});
    const items=[...outbox,...this.outbox];
    const reduced=why==="reduced", {rows,stays}=!why || reduced?await emptied(journal,this.actor,{seen}):{};
    // Another tab has the document open again, or wrote there meanwhile: that is not this tab's to end. Or the
    // device did not delete it. Then nothing is said to be gone.
    if(stays) why=stays;
    const over=!!rows, failed=why==="failed", unread=why==="unread";
    // What was set aside as a copy goes with the journal as well, and so does what other tabs have left.
    const {lost,open,notes}=over?remains(rows,{items:[...items,...sealed],owed:[...owed,...this.owed],
      claims:[...claims,...this.claims.values(),...this.refused.values()]}):
      // No other tab sends these, also if they are in a copy that was set aside before.
      {lost:0,notes:(failed || unread) && reduced?remains([],{items:[...items,...sealed].filter(({note})=>note),owed:[],claims:[]}).notes:[]};
    // What the device could not store stays in this page. So do the comments of somebody
    // who may not open the journal again.
    if(!over) journal.hold?.(items.filter(({key,note})=>key===undefined || note && this.parting));
    // Null if nobody can tell.
    const kept=unread?null:failed || !over && !!journal.generation && await journal.hasPending().catch(()=>null);
    // Whoever may still comment keeps their comments. Of anybody else these end too.
    this.emit({kind:"ended",why,kept,lost:lost+(over && !reduced?notes.length:0),...open && {open},notes:reduced?notes:[]});
  }
  /** Ends here without a decision about what was not sent. It stays where only its writer gets it: on
      the device, encrypted, or in the page if the device does not have it. */
  async leaveBehind() {
    this.dispose();
    await this.writing;
    this.journal.hold?.([...this.outbox,...this.withheld].filter(({key})=>key===undefined));
    Object.assign(this,{branch:null,outbox:[],withheld:[],owed:[],claims:new Map(),refused:new Map()});
  }
  /** After a revocation nothing more is written. After a sign-out what was typed before it is. */
  get dropped(){ return this.status==="revoked" && !this.lapsed; }
  /** Freeze the transport now, but let every edit already accepted reach the journal. */
  async sealConflict(reason) {
    if(this.frozen) return;
    this.status="conflict";
    this.reason=reason;
    this.stopTransport();
    this.emit({kind:"freeze"});
    await this.writing;
    if(this.over) return;
    if(!this.outbox.length && !this.unsaved) return this.presentBranch(null);
    const branch={branchId:crypto.randomUUID(),reason:this.reason,createdAt:Date.now(),actor:this.actor,
      baseRev:this.rev,checkpointRev:this.checkpointRev,baseDigest:this.baseDigest,entries:this.outbox};
    try {
      branch.preview=this.preview();
      if(this.model) branch.snapshotBytes=this.model.snapshot();
      else if(this.outline) branch.projection={revision:this.outline.revision,patch:this.outline.whole(),threads:this.notes};
      await this.journal.sealBranch(branch,async(rows,notes)=>{
        const late=await this.leftover(branch.entries,rows,notes,true);
        // By now it is known what of it was dismissed in another tab.
        branch.preview=this.preview();
        return late;
      });
      if(this.over) return;
      this.outbox=[];
    } catch {
      // Even if the disk is full, the previous rows are intact and this tab can export the copy.
      branch.unsealed=true;
    }
    if(!this.over) this.presentBranch(branch);
  }
  /** What it takes to put right what was dismissed of these `entries`, which do not go out any more: see `late` in
      the journal. One that was sent before can still get to the room, whatever becomes of the copy that has it
      now. And what was to put a cell right is not sent either. So what that was about is noted as it was
      before: the room has that already. Nothing else that is in the copy is ever written by this. Another tab can have
      taken the row out already, and this one has not heard of it. Then the note says what was dismissed, and
      what became of the rest stays as it is there. That can be settled by now, also for some of the cells only. Then
      the copy only says so, and that is never opened again. Fails if the row or a note of one of these cannot be
      read: then nobody knows what was dismissed of it, and nothing goes. What else cannot be read does not matter. */
  async leftover(entries,rows,notes,sealed=false) {
    const found=new Map(), said=id=>found.get(id)??notes.get(id);
    for(const item of entries) {
      const {op}=item, at=op && rows.find(({key})=>key===item.key), row=at?.value, mine=!!row?.op && numbered(row)===numbered(item);
      if(at && !row || op?.op_id && notes.get(op.op_id)?.unread) throw Error("unread");
      if(mine && row.gone) item.gone=[...new Set([...item.gone??[],...row.gone])];
      const old=op?.op_id && said(op.op_id), known=old?.late?.gone??[];
      const {open:waits,settled}=op?this.heard(op,rows,notes):{open:[],settled:[]}, heard=[...known,...waits,...settled];
      if(heard.length) item.gone=[...new Set([...item.gone??[],...heard])];
      // Without a number it was never sent. What the room has is put right in the step that notes that.
      if(!op?.op_id || !item.gone?.length || mine && row.arrived) continue;
      if((old?.from || old?.there) && !old.late) continue;
      // What another tab has decided stays decided. If the room has the edit, only what the note still names is open.
      const decided=!!old?.from && !old.sealed && !item.mends;
      this.loro??=await this.load();
      const former=this.former(mine?row:item,notes), still=[...known,...waits,...mine?row.gone??[]:[]];
      if([...notes.values()].some(({from,unread})=>unread && former.includes(from))) throw Error("unread");
      let own;
      // The room cannot read it either.
      try { own=item.mends?.[0]??this.span(op); } catch { continue; }
      const open=!!item.mends || !!item.tried || !!item.sent || mine && !!row.tried || !!old?.open;
      // If the room has the edit, only what its note still names is open, also if another copy has it already.
      const there=!!old?.there, gone=there && !item.mends?known:item.gone.filter(one=>still.includes(one) || !settled.includes(one));
      if(!gone.length) continue;
      found.set(op.op_id,{from:own,into:decided || there?old.into??null:null,...(item.mends || there) && {there:true},...open && {open},...sealed && !decided && {sealed},...old?.told && {told:old.told},
        late:{base:op.base.vector,gone,mends:apart(...old?.late?.mends??[],...item.mends?.slice(1)??[],...former)}});
      for(const [id,{late,from}] of notes) if(late && former.includes(from)) {
        const {late:now,...one}=said(id);
        found.set(id,{...one,late:{...now,gone:[...new Set([...now.gone,...gone.filter(cell=>!one.told?.gone.includes(cell))])],mends:apart(...now.mends,...former,own)}});
      }
    }
    return [...found].map(([id,note])=>({...note,id}));
  }
  /** Which cells of an edit were dismissed, by all that the journal says. That can be settled already, and the
      edit can have become another one before, which then has what was dismissed after that. What is `settled` needs
      nothing any more, unless it is `open` as well. */
  heard(op,rows,notes) {
    const own=op.peer+":"+op.counter, open=new Set(rows.filter(({value})=>value?.op && value.gone && value.was?.includes(own)).flatMap(({value})=>value.gone)), settled=new Set();
    for(const [id,{late,told,there}] of notes) {
      // Without `there` nobody knows whether it can still arrive.
      if(told && (id===op.op_id || told.was.includes(own))) for(const one of told.gone) (there?settled:open).add(one);
      if(late?.mends?.some(from=>numbers(from)===own)) for(const one of late.gone) open.add(one);
    }
    const cells=intentsOf(op).filter(({kind})=>kind==="set_attr").map(({id,key})=>spot({target:id,cell:key}));
    return {open:cells.filter(one=>open.has(one)),settled:cells.filter(one=>settled.has(one))};
  }
  /** Include the surrounding words when one insertion spans several operations. */
  preview() {
    for(const {op,note,gone} of this.outbox) {
      if(note?.text) return note.text.slice(0,180);
      if(!op) continue;
      for(const change of intentsOf(op)) {
        if(gone?.includes(spot({target:change.id,cell:change.key}))) continue;
        const text=change.text || change.value;
        if(typeof text!=="string" || !text) continue;
        const line=change.target && this.view?.get(change.target)?.text;
        if(!line || line.length>180) return text.slice(0,180);
        return line;
      }
    }
  }
  presentBranch(branch) {
    this.over=true;
    this.status="conflict";
    this.branch=branch;
    this.reason=branch?.reason??this.reason;
    // A copy has its own card. Without one, this is what the page still shows of its writer alone.
    if(!branch) this.unsent=this.outdated || this.displayed || this.claims.size>0 || this.refused.size>0;
    this.emit({kind:"status",value:this.status,reason:this.reason,branch});
  }
  /** Whether a copy has something that still waits in this tab: that must not go out as well. Either of the two can
      be what another tab has made of the other since. */
  shares({entries}) {
    const waits=new Set([...this.outbox,...this.withheld].flatMap(lineage));
    return entries.some(item=>lineage(item).some(one=>waits.has(one)));
  }
  /** Another tab has set a copy aside. What is open here is another document than that, and can lack something that
      the copy has. So it ends, and only the copy itself is shown and saved. */
  giveWay(branch) {
    this.stopTransport();
    this.letGo();
    this.emit({kind:"role"});
    this.presentBranch(branch);
  }
  /** The document that was open here is not shown or saved any more. */
  letGo() {
    if(this.model) this.replaceModel(null);
    Object.assign(this,{outline:null,notes:[],beside:[],inCopy:null});
  }
  /** Whether the document here has this edit of a copy. If not, whoever saves the copy has to get it apart. */
  shows({op,fresh}) {
    const version=this.model?.doc.oplogVersion().toJSON()??this.inCopy;
    return !!op && !!fresh && !!version && within(version,[op.peer,op.counter]);
  }
  /** The recovery view is read-only. Never feed its updates back to the live room. */
  openBranch() {
    const {snapshotBytes,projection}=this.branch;
    if(snapshotBytes) {
      const copy=new Model(this.loro,{id:this.id,peer:writer(),bytes:snapshotBytes});
      this.letGo();
      this.outline=copy.outline;
      this.notes=copy.threads();
      this.inCopy=copy.doc.oplogVersion().toJSON();
    } else if(projection) {
      this.letGo();
      this.outline=new Outline(this.app,projection.revision);
      this.outline.apply(projection.patch);
      this.notes=projection.threads;
    }
    if(this.view) this.emit({kind:"view"});
  }
  async clearBranch(branchId) {
    if(!this.branch || this.branch.branchId!==branchId) throw Error("changed");
    const {unsealed,entries}=this.branch;
    await this.journal.deleteBranch(branchId,unsealed?entries:[],unsealed?(rows,notes)=>this.leftover(entries,rows,notes):undefined);
    this.branch=null;
    // The document still had what was in the copy.
    this.letGo();
  }
  tell() {
    if(this.frozen) return;
    const status=!this.synced?(this.lost?"offline":"pending"):this.unsaved?"pending":this.outbox.length || this.claims.size || this.refused.size?"local":"saved";
    if(status===this.status) return;
    this.status=status;
    this.emit({kind:"status",value:status});
  }
  /** A connection belongs to the writer that its HELLO names, and carries the edits of no other
      one. So the queue goes out in its order, each run of one writer over a connection of its
      own, and the last connection is that of this tab. The room checks the right to edit anew
      for each. */
  rebind() {
    const {socket}=this;
    console.debug("live.writer.rebind",{queued:this.outbox.length});
    socket.close(1000);
    this.closed(socket,4001);
  }
  /** An answer of the room has said that the right which this session goes by is not what it was, and
      nothing of that has come over the connection yet. So it asks for itself, and does what follows. */
  renew() {
    if(this.frozen || this.over) return;
    const {socket}=this;
    if(!socket) return void this.connect();
    socket.close(1000);
    this.closed(socket,4001);
  }
  /** Somebody has written in the cell that this was to put right, or a version was brought back. So the room has
      not taken it. Once all of that is here, `replan` sees that it is not needed any more. */
  outrun(item) {
    if((item.turns=(item.turns??0)+1)>TURNS) return this.sealConflict("protected");
    console.debug("live.dismissed.outrun");
    item.tried=false;
    this.renew();
  }
  /** Two devices of one account can take the same number, each for something else that it puts right. The room
      keeps what came first, and the other device cannot read that: in its copy the number is taken. So it reads
      the document anew, and `replan` gives its own one another number. An edit that puts nothing right is
      not written again on a guess, and is kept as a copy. */
  renumber(item) {
    if(!item.mends || (item.turns=(item.turns??0)+1)>TURNS) return this.sealConflict("duplicate_conflict");
    console.debug("live.dismissed.renumber");
    this.stale=true;
    this.rev=-1;
    this.renew();
  }
  /** Everything up to the room's version is here. Now what is still in the journal goes out. */
  arrive() {
    if(this.synced || !this.view || this.rev<this.head) return;
    // `line` is what was written or agreed to for this connection: see `withhold`. A failure ends it.
    // `link` is the connection itself.
    Object.assign(this,{synced:true,lost:false,attempt:0,line:{},link:{}});
    // What another tab has sent can still be in the server's copy of the journal. It is not work of anybody any more.
    this.journal.trust?.(value=>this.done(value));
    if(this.model) this.listen();
    this.withhold();
    this.recognize();
    this.flush();
    this.overdue();
    // What may be sent goes by the connection, also if nothing else about it has changed.
    if(this.withheld.length) this.emit({kind:"withheld",count:this.withheld.length});
    this.look(this.at,true);
    this.tell();
  }
  /** A server that cannot tell whom a comment is meant for would write it in the name of whoever is
      signed in by then. So what was queued before this connection, or was not confirmed when it
      was sent, waits for somebody's word. It stays in the journal. On a server that can tell this
      is for what was written or tried on one that could not, however often that failed. Asked before
      anything goes out: the journal may have taken a comment only after the next connection. */
  withhold() {
    if(this.waiting) return;
    const waits=item=>item.note && (!this.bound || item.unsure) && this.lines.get(item)!==this.line, notes=this.outbox.filter(waits);
    if(notes.length) {
      this.outbox=this.outbox.filter(item=>!waits(item));
      for(const item of notes) {
        // One from before there was such a mark, or from a tab that was to send it at once.
        if(!item.unsure) this.marks.set(item,this.mark(item));
        Object.assign(item,{sent:false,unsure:true});
        this.waited.add(item);
      }
      this.withheld.push(...notes);
      this.emit({kind:"withheld",count:this.withheld.length});
      this.recognize();
    }
  }
  /** The journal knows that it waits for somebody's word, also after a reload. False if it does not. */
  async mark({key,fresh,sent,...value}) {
    if(key===undefined) return true;
    try { await this.journal.change(key,{...value,unsure:true}); return true; } catch { return false; }
  }
  /** A comment whose answer was lost may be in the room all the same. Then nobody is asked. */
  recognize() {
    if(!this.withheld.length) return;
    for(const {note} of [...this.withheld]) if(note.kind!=="resolve" && this.roomHas(note)) void this.confirm(note.id,{seen:true});
  }
  /** What whoever is here may send on their word. Where nobody can tell whose work it is, only what
      was written on this very connection: with another one somebody else may have come. */
  sendable(){ return this.withheld.filter(item=>this.known || this.link && this.links.get(item)===this.link); }
  /** The word of somebody, for what waits at this moment and for this connection. It has to be taken
      before anything is waited for. */
  offer() {
    if(this.frozen || !this.synced || this.waiting) throw Error("409");
    const items=this.sendable();
    if(this.withheld.length && !items.length) throw Error("unproven");
    return {line:this.line,items};
  }
  /** Somebody has looked at it and wants it sent. That settles in whose name only if the server
      can tell. Otherwise it is for this one attempt, on this connection. Nothing goes out before
      the journal knows that somebody has to be asked again if nobody hears what became of it. */
  async release({line,items:asked}=this.offer()) {
    const ready=()=>{ if(this.frozen || !this.synced || this.waiting || this.line!==line) throw Error("409"); };
    ready();
    for(const item of asked) if(this.marks.has(item) && !await this.marks.get(item)) {
      const again=this.mark(item);
      this.marks.set(item,again);
      if(!await again) throw Error("journal");
    }
    ready();
    const items=this.withheld.filter(item=>asked.includes(item));
    this.withheld=this.withheld.filter(item=>!items.includes(item));
    for(const item of items) {
      item.unsure=!this.bound;
      this.lines.set(item,line);
    }
    this.outbox.push(...items);
    this.flush();
    this.tell();
  }
  /** Somebody has a copy of these, or does not want them. */
  async forget(items) {
    const gone=this.withheld.filter(item=>items.includes(item));
    this.withheld=this.withheld.filter(item=>!gone.includes(item));
    for(const {key,note} of gone) await this.journal.remove(key,{note}).catch(()=>{});
  }
  beat(ms) {
    const {socket}=this;
    this.quiet=false;
    const next=()=>this.later(()=>{
      if(socket!==this.socket || this.over) return;
      // Not a word since the last time, not even an answer: the connection is dead.
      if(this.quiet) return socket.close();
      this.quiet=true;
      if(edits(this.role)) this.frame("ping",{nonce:Date.now()%2**32}); else socket.send(encoder.encode('{"kind":"ping"}'));
      next();
    },ms);
    next();
  }
  frame(kind,body){ this.socket.send(this.outbound.frame(kind,body)); }

  // ---- What arrives ----
  async receive(bytes) {
    const {socket}=this;
    this.quiet=false;
    const frame=await this.inbound.next(bytes);
    if(!frame || this.frozen) return;
    const {kind,body}=frame;
    // Right before something is changed: it can close again while anything else is waited for.
    while(this.gate) await this.gate;
    if(this.frozen) return;
    if(kind==="welcome"){ this.head=body.head_lsn; this.session=body.session; this.beat(body.heartbeat_ms); this.arrive(); }
    else if(kind==="snapshot") {
      const res=await this.request(this.path+"checkpoint");
      if([401,403,404].includes(res.status)) return this.revoke();
      if(!res.ok) throw Error("unavailable");
      const copy=new Uint8Array(await res.arrayBuffer());
      if(copy.length!==body.size || !same(await sha256(copy),body.digest)) throw Error("changed");
      while(this.gate) await this.gate;
      if(this.frozen) return;
      this.baseDigest=body.digest;
      this.checkpointRev=body.at_lsn;
      // A copy here that has something under a number of its own does not take what the room has under that one.
      if(this.model && !this.stale && !this.outbox.some(({mends,fresh})=>mends && fresh)) {
        this.show(this.model.take(copy));
        this.heed(copy);
      } else {
        // The numbers that it has used are not given to anything else.
        if(this.model) this.own=writer();
        this.stale=this.outdated=false;
        this.replaceModel(new Model(this.loro,{id:this.id,peer:this.own,bytes:copy}));
        this.had=new Map(this.model.doc.oplogVersion().toJSON());
        this.emit({kind:"view"});
      }
      this.rev=Math.max(this.rev,body.at_lsn);
      this.arrive();
    } else if(kind==="offer") {
      if(body.lsn<=this.rev) return;
      if(!this.model || body.lsn!==this.rev+1) throw Error("gap");
      const twin=this.outbox.find(({op})=>op?.op_id===body.op_id);
      // The number of one of ours does not say that it is ours: see `renumber`.
      const other=!!twin && !same(twin.op.update,frame.update);
      if(other && (twin.fresh || !twin.mends)) return this.renumber(twin);
      const patch=this.model.take(frame.update);
      this.heed(frame.update);
      this.show(patch);
      this.rev=body.lsn;
      this.emit({kind:"arrived",id:body.op_id,peer:body.peer});
      // Not waited for: what arrives next does not depend on it.
      if(patch.threads && this.synced) this.listen();
      // Our own: it was written, but the answer got lost.
      if(!other) await this.confirm(body.op_id,{seen:true});
      // That may have been the last one of its writer, and the end of this connection.
      if(socket===this.socket) this.arrive();
      // It may be what something in the queue has to go on top of.
      if(this.blocked) this.flush();
    } else if(kind==="ack"){
      // A receipt confirms just this edit. The regional server can still have earlier
      // edits by others queued for its next broadcast, followed by our own. Keep the
      // last contiguous revision for both that broadcast and any HELLO in the meantime.
      if(body.lsn===this.rev+1) this.rev=body.lsn;
      await this.confirm(body.op_id);
    } else if(kind==="presence") this.meet(body.session,body.focus?JSON.parse(decoder.decode(body.selection)):null);
    else if(kind==="error") {
      const item=this.outbox.find(({op,mends})=>mends && op?.op_id===body.op_id);
      if(item && body.code==="protected" && body.retryable) return this.outrun(item);
      if(item && body.code==="duplicate_conflict") return this.renumber(item);
      if(!body.retryable) return this.sealConflict(body.code);
    }
    else if(kind==="reset"){
      if(this.outbox.length || this.unsaved) {
        await this.sealConflict("reset");
        if(this.branch?.snapshotBytes) {
          this.outline=this.model.outline;
          this.notes=this.model.threads();
          this.inCopy=this.model.doc.oplogVersion().toJSON();
          this.replaceModel(null);
        }
        return;
      }
      this.replaceModel(null);
      this.had.clear();
      throw Error("reset");
    }
  }
  /** What a regional server says to those who edit, between the frames of the document. */
  async hear(message) {
    this.quiet=false;
    if(this.frozen) return;
    const {kind}=message;
    if(kind==="comments") void this.gather();
    else if(kind==="mention") this.mention(message);
    else if(kind==="conflicts") this.emit({kind});
  }
  /** The threads that are kept beside the document. Not waited for by what arrives next. */
  async gather() {
    const {socket}=this, turn=++this.gathering, current=()=>!this.frozen && socket===this.socket && turn===this.gathering;
    try {
      const res=await this.request(this.path+"comments");
      if(!current()) return;
      if([401,403,404].includes(res.status)) return this.revoke();
      if(!res.ok) throw Error("unavailable");
      const {threads}=await res.json();
      if(!current()) return;
      this.beside=threads.map(thread=>({...thread,beside:true}));
      this.recognize();
    } catch {
      console.debug("live.comments.missed");
      this.later(()=>{ if(current()) this.gather(); },2000);
      return;
    }
    if(this.model) this.show({upserts:[],removed:[],threads:true});
    if(this.synced) this.listen();
  }
  async read(message) {
    this.quiet=false;
    const {kind,rev}=message;
    if(kind==="ready") {
      // A seat or grant may have changed between the room request and the upgrade.
      if(message.waiting!==undefined && message.waiting!==this.waiting) {
        // The server may answer with a normal close. Start the role change immediately.
        const socket=this.socket;
        console.debug("live.seat.recheck",{waiting:this.waiting});
        socket.close(1000);
        return this.closed(socket,4001);
      }
      this.session=message.session;
      this.head=rev;
      if(!this.outline || rev!==this.rev) {
        const res=await this.request(this.path+"projection");
        if([401,403,404].includes(res.status)) return this.revoke();
        if(!res.ok) throw Error("unavailable");
        const now=await res.json();
        while(this.gate) await this.gate;
        if(this.frozen) return;
        this.outline=new Outline(now.app,now.revision);
        this.outline.apply({upserts:now.nodes,removed:[]});
        Object.assign(this,{rev:now.rev,notes:now.threads,outdated:false});
        this.emit({kind:"view"});
      }
      this.beat(30000);
      this.arrive();
    } else if(kind==="patch") {
      while(this.gate) await this.gate;
      if(this.frozen || rev<=this.rev) return;
      if(!this.outline || rev!==this.rev+1) throw Error("gap");
      this.outline.apply(message);
      const news=new Map(message.threads.map(thread=>[thread.id,thread]));
      this.notes=[...this.notes.map(thread=>news.get(thread.id)??thread),...message.threads.filter(({id})=>!this.notes.some(t=>t.id===id))];
      this.rev=rev;
      this.recognize();
      this.show({...message,threads:news.size>0});
    } else if(kind==="mention") this.mention(message);
    else if(kind==="conflicts") this.emit({kind});
    else if(kind==="policy") {
      // What the owner changed for this person, whose role is the same.
      Object.assign(this,{policy:message.policy_rev,history:message.history});
      this.emit({kind:"policy"});
    }
    else if(kind==="presence" || kind==="leave") this.meet(message.session,message.anchor);
  }
  show(patch){ this.emit({kind:"patch",...patch}); }
  /** Notes what the room has by this. */
  heed(update) {
    for(const [peer,end] of this.loro.decodeImportBlobMeta(update,false).partialEndVersionVector.toJSON()) this.had.set(peer,Math.max(end,this.had.get(peer)??0));
  }
  /** Whether the room is known to have an edit. Its copy of the document can have it before any answer. */
  there({peer,counter}){ return within(this.had,[peer,counter]); }
  /** Whether nothing of a row of the journal is left to do: the room has the comment, or the edit, and nothing of that
      is open. */
  done({op,note,over,gone,mends}) {
    try { return note?!!this.roomHas(note):!!op && !over?.length && !gone?.length && this.there(op) && (!mends || !!op.update && this.proven(op)); }
    catch { return false; }
  }
  /** Whether the room has just what this says, and not only its number. False if it has something else under that number,
      nothing if it does not have that at all, and null if that cannot be told. A thread does not say which decision has settled it, so a decision
      counts as done if the thread is as it wants it. */
  roomHas({id,kind,text,suggestion,anchor,thread,resolved,accepted}) {
    const {threads}=this;
    if(kind==="resolve") {
      const about=threads.find(one=>one.id===thread);
      return about && !!about.resolved===resolved && !!about.accepted===!!accepted;
    }
    const own=threads.find(one=>one.id===id);
    if(own) return kind==="comment" && own.text===text && (own.suggestion??undefined)===suggestion && this.placed(anchor,own);
    const under=threads.find(({replies})=>replies.some(reply=>reply.id===id));
    return under && kind==="reply" && under.id===thread && under.replies.some(reply=>reply.id===id && reply.text===text);
  }
  /** Whether a thread is where this anchor leads to by now. The place that somebody saw in an older version can have
      moved with the words. So if it is at another one now, nobody can tell here whether it is the same, and this is
      null. A cell does not move, nor does what is kept beside the document. */
  placed(anchor,{anchor:its,beside}) {
    if(!anchor || !its || its.target!==anchor.target) return false;
    const exact=beside || anchor.cell!==undefined || this.app==="jadawel", follows=!exact && !!this.model && !("rev" in anchor);
    try {
      const {start,end}=follows?this.model.locate(anchor):anchor.cell!==undefined?{start:anchor.cell,end:anchor.cell}:anchor;
      return its.start===start && its.end===end || (exact || follows?false:null);
    } catch { return null; }
  }
  /** Whether what the document has under the number of this edit is this edit. Another device could have taken the
      same one for something else: see `renumber`. */
  proven(op) {
    const {doc}=this.model, [peer,counter,end]=this.span(op);
    try {
      const then=doc.forkAt(doc.vvToFrontiers(new this.loro.VersionVector(this.vectorOf(op.base.vector))));
      then.import(op.update);
      const [mine,theirs]=[then,doc].map(one=>JSON.stringify(one.exportJsonInIdSpan({peer:String(peer),counter,length:end-counter}).map(({lamport,deps,ops})=>[lamport,deps,ops])));
      return mine===theirs;
    } catch { return false; }
  }
  /** An older version has not noted whose edit an edit here was written on top of, if another device took the same
      number `from`. But the edit says what the last edits of its document were. So that document is made again, once
      with what the room has under that number and once with `own`, the edit of this device. True if only the own one
      can have been there, false if only the other one, and null if that cannot be told. That one of them does not fit
      says nothing about the other one: something else can be missing here. So without `own` nothing is ever told.
      `waits` are the edits of the queue, for it can be on top of those as well. */
  whose(op,from,own,waits) {
    if(!own) return null;
    const {doc}=this.model, base=this.vectorOf(op.base.vector), [peer]=from.map(String), all=doc.oplogVersion().toJSON();
    const heads=list=>list.map(({peer,counter})=>numbers([peer,counter])).sort().join(), size=[...base].filter(([,end])=>end>0).length;
    const fits=mine=>{
      const version=new Map([...base].map(([by,end])=>[by,mine && by===peer?0:Math.min(end,all.get(by)??0)]).filter(([,end])=>end>0));
      const made=doc.forkAt(doc.vvToFrontiers(new this.loro.VersionVector(version)));
      // Something else in there is on top of what the room has.
      if(mine && within(made.oplogVersion().toJSON(),from)) return false;
      if(mine) made.import(mine);
      for(const one of waits) if(within(base,this.span(one))) made.import(one.update);
      const now=made.oplogVersion().toJSON();
      return now.size===size && [...now].every(([by,end])=>base.get(by)===end) && heads(made.oplogFrontiers())===then;
    };
    let then;
    try {
      then=heads(this.loro.decodeFrontiers(op.base.frontier));
      const other=fits(null), ours=fits(own.update);
      return other===ours?null:ours;
    } catch { return null; }
  }
  meet(session,anchor) {
    if(session===this.session) return;
    if(!anchor) this.others.delete(session);
    else {
      let pin;
      try { pin=this.model?.pin(anchor); } catch { return; }
      this.others.set(session,{pin,anchor});
    }
    this.emit({kind:"people"});
  }

  // ---- What goes out ----
  /** Change the document. It shows at once, is kept on this device, and then goes to the room.
      Whoever calls this may still say at once what one of the changes is `over`. */
  edit(change) {
    if(this.frozen || !this.model) throw Error("denied");
    const ops=change(this.model);
    if(!ops.length) return ops;
    const {peer}=this.model;
    for(const {changes} of ops) this.emit({kind:"patch",local:true,...changes});
    // Another device can take the number of a correction that waits here. `on` says that this is on top of ours, and
    // is there but empty if it is on top of corrections that came from the room. Rows from before do not say it.
    const ours=this.outbox.filter(({op,mends,fresh})=>op && mends && fresh).map(({op})=>op);
    this.keep(()=>ops.map(({base,intent,update,counter,over})=>{
      const seen=this.vectorOf(base.vector), on=ours.filter(({peer,counter})=>within(seen,[peer,counter])).map(({peer,counter})=>numbers([peer,counter]));
      return {op:{peer,counter,base,intent,update},...over && {over},...(on.length || modestIn(seen)) && {on}};
    }));
    return ops;
  }
  /** Say something about the document: a comment, a reply, or that a thread is settled. */
  async note({anchor,...note}) {
    if(this.frozen || !this.view || this.role==="viewer") throw Error("denied");
    const place=anchor && (this.model?{...this.model.pin(anchor),start:anchor.start,end:anchor.end}:{target:anchor.target,start:anchor.start,end:anchor.end,rev:this.rev});
    const said={note:{id:crypto.randomUUID(),...note,...place && {anchor:place}}};
    return this.keep(()=>[said]);
  }
  /** What the room keeps beside the document, for this person. A refusal has its number, and in
      `reason` the word that the room gives for it. It is asked for the account of this session, and
      a change is made in no other name: if somebody else is here by now, the session ends as it does
      for a comment, and what was not sent stays. `still` throws if a change is not wanted any more.
      What arrives after the connection has changed says nothing about who is here now: no refusal,
      and no answer either unless it was given to the account that is known to be here. */
  async ask(leaf,body,still,signal) {
    const moved=this.moving();
    let name=this.bound;
    if(body && !name && this.account) {
      try {
        name=await this.recheck();
        if(this.frozen) throw Error("409");
        still?.();
      } catch(error) { throw Object.assign(error,{unsent:true}); }
    }
    const res=await this.request(this.path+leaf,body,signal,name);
    if(!res.ok) {
      // A refusal from before says nothing about who is here, but it still says that nothing was done.
      const late=moved();
      if(!late && body && name && [401,412].includes(res.status) && !this.over) this.revoke();
      const {error:reason,rev}=await res.json().catch(()=>null)??{}, refusal=res.status===409?reason:undefined;
      throw Object.assign(Error(late?"409":String(res.status)),late?{refusal}:{reason,rev,refusal});
    }
    const answer=await res.json();
    if(moved() && !(name && name===this.bound)) throw Error("409");
    return answer;
  }
  /** Tells whether another connection was begun since. */
  moving() {
    const {link,turn}=this;
    return ()=>link!==this.link || turn!==this.turn;
  }
  /** A server that cannot tell whom a change is meant for would make it in the name of whoever is
      signed in. So it is asked who that is right before. Gives the name to use if it can tell by now. */
  async recheck() {
    const moved=this.moving(), res=await this.request(this.path+"room"), info=res.ok && await res.json();
    if(moved()) throw Error("409");
    if(!res.ok) throw Error(String(res.status));
    if(isOf(info,this)) return info.bound||undefined;
    if(!this.over) this.revoke();
    throw Error("412");
  }
  /** The formulas and values that lost to another one written at the same time, newest first. */
  async cellConflicts(){ return (await this.ask("conflicts")).cellConflicts; }
  /** Keep what stands there now, which is `kept` and came with the change `written`, or put the
      other one back. Nobody is asked about this one again. The room does it, and refuses when
      somebody was faster or wrote there since. */
  settle({target,cell,lost,kept,written},restore=false){ return this.ask("settle",{id:crypto.randomUUID(),target,cell,lost,kept,written,restore}); }
  /** Take back the value that the change `undo` put into this cell, as the answer to it named it. The
      room looks whether that is still what the cell has from, and refuses if anybody wrote there since.
      An answer that does not come is given up. Asked again under the same number, it is done once. */
  undoSettled({target,cell},undo,id){ return this.ask("settle",{id,undo,target,cell},undefined,AbortSignal.timeout(PATIENCE)); }
  /** Put what a claim has on top of the undoing that it lost to. The room decides, when it writes: only
      if the cell still has its value from one of the changes in `over`, and only under the grant that it
      was written under. Otherwise it refuses with "changed". Done once, as its number is its own. */
  recover({again:id,over,target,cell,value,grant}){ return this.ask("settle",{id,over,target,cell,value,grant},undefined,AbortSignal.timeout(PATIENCE)); }
  /** Whether the room may not have all that was written over this undoing. Until then nobody can say
      what has to go on top. */
  owing(id){ return !this.synced || this.unsaved>0 || this.outbox.some(({over})=>over?.some(claim=>claim.id===id)); }

  // ---- Earlier versions ----
  versions(before){ return this.ask("versions"+(before==null?"":"?before="+before)); }
  /** What was on the page then, to read. `head` is where the document was at that moment. This session
      may not have all of that yet: what is on the screen is at `rev`. */
  async version(rev) {
    const then=await this.ask("versions?rev="+rev), outline=new Outline(then.app,then.revision);
    outline.apply({upserts:then.nodes,removed:[]});
    return {outline,head:then.head};
  }
  nameVersion(label){ return this.ask("versions",{label,...this.rev>0 && {rev:this.rev}}); }
  /** Bring a version back, as a new change on top of the document that it was compared with: `seen` is
      the `rev` that this session had then. What others wrote since has not been seen, whether it is
      here by now or only in the room. */
  async restoreVersion(rev,seen) {
    const still=()=>{
      // What only this device has would come after it, and look as if it had not been put away.
      if(this.frozen || !this.synced || this.unsaved || this.outbox.length) throw Error("409");
      if(this.rev!==seen) throw Object.assign(Error("409"),{reason:"changed"});
    };
    still();
    return this.ask("restore",{id:crypto.randomUUID(),rev,expected:seen},still);
  }

  /** The comments that name this person and that they have not seen yet, newest first. `nextCursor`
      gives the page after this one, and is null on the last. */
  mentionPage(cursor){ return this.ask("mentions"+(cursor?"?cursor="+encodeURIComponent(cursor):"")); }
  async mentions(){ return (await this.mentionPage()).mentions; }
  async seen(comment){ await this.ask("mentions",{comment}); }
  mention({thread,comment}) {
    if(this.told.has(comment)) return;
    this.told.add(comment);
    this.emit({kind:"mention",thread,comment});
  }
  /** Editors get a comment as a change of the document, which says nothing about whom it names.
      So a name in a new one is a reason to ask. */
  async listen() {
    try {
      const named=this.threads.flatMap(({text,replies})=>[text,...replies.map(reply=>reply.text)]).filter(text=>handles(text).length).length;
      const news=this.named!==null && named>this.named;
      if(news) for(const mention of (await this.mentions()).reverse()) if(!this.over) this.mention(mention);
      // Only now: if the answer never came, the name is still news the next time.
      this.named=named;
    } catch {
      console.debug("live.mention.missed");
      const {socket}=this;
      this.later(()=>{ if(this.synced && socket===this.socket) this.listen(); },60000);
    }
  }
  /** Take what somebody suggested into the text. */
  accept({id,anchor,detached,suggestion,beside}) {
    // The place of a thread beside the document does not move with the words.
    if(detached || beside || suggestion===undefined) throw Error("stale");
    const text=[...this.view.get(anchor.target).text];
    text.splice(anchor.start,anchor.end-anchor.start,suggestion);
    this.edit(model=>model.edit(anchor.target,text.join("")));
    return this.note({kind:"resolve",thread:id,resolved:true,accepted:true});
  }
  /** First on this device, then to the room. What cannot be kept is never sent. It still is in the
      queue as it was written, whatever fails, so that it can be saved or left to its writer. */
  keep(written) {
    if(this.frozen) throw Error("denied");
    // Whom it is meant for is known when it is written, not when the journal has it.
    const {model,bound}=this, {line,link}=this.synced?this:{};
    this.unsaved++;
    this.tell();
    return this.writing=this.writing.then(async()=>{
      if(this.dropped) return;
      const young=new Set();
      for(const made of written()) {
        if(this.dropped) return;
        // Until it is confirmed nobody knows in whose name it goes out. The journal knows that too.
        const item=made.note && !bound?{...made,unsure:true}:made;
        for(const claim of item.over??[]) this.claims.set(claim.id,claim);
        let key;
        try {
          await this.complete(item);
          key=await this.journal.add({...item,actor:this.actor});
        }
        catch {
          if(this.dropped) return;
          this.reason="journal";
          // Do not await a seal here: it must wait for this write and those queued after it.
          this.sealConflict("journal");
        }
        if(this.dropped) return key!==undefined?this.journal.remove(key):undefined;
        const queued={...item,key,fresh:!!model && this.model===model};
        if(line) this.lines.set(queued,line);
        if(link) this.links.set(queued,link);
        this.outbox.push(queued);
        young.add(queued);
      }
      this.unsaved--;
      this.flush(false,young);
      this.tell();
    }).catch(()=>{ if(!this.frozen) this.sealConflict("journal"); });
  }
  /** `cleared` right after the journal was asked whether what waits may go out as it is: see `settleQueue`. `there`
      are those that it has at this moment: just written, or just looked at. Anything else can have been set aside or
      discarded in another tab since it was read, and then it must not go out. */
  flush(cleared=false,there) {
    if(!this.synced || this.frozen || this.waiting) return;
    this.withhold();
    if(this.gate) return void this.gate.then(()=>this.flush());
    if(this.asking) return;
    try {
      if(!cleared && this.unclear()) return void this.settleQueue();
      if(this.tainted) {
        // What is being kept was written in the copy from before. `keep` comes back here.
        if(this.unsaved) return;
        this.cleanModel();
      }
      // All of it shows at once, also what has to wait for another connection.
      for(const item of this.outbox) if(item.op && !item.fresh) {
        const patch=this.model.take(item.op.update);
        item.fresh=true;
        this.show(patch);
      }
      for(const item of this.outbox) {
        if(item.sent) continue;
        // A comment waits until the words it is about have arrived.
        const stands=item.key===undefined || !this.model || !this.journal.listBranches || there?.has(item);
        if(item.note) {
          if(item===this.outbox[0]) { if(stands) this.post(item); else this.settleQueue(); }
          return;
        }
        const {update,...op}=guarded(item);
        // Everything before it has to be confirmed first: it may build on that.
        if(op.peer!==this.peer){ if(item===this.outbox[0]) this.rebind(); return; }
        // One that can be dismissed goes out only right after the journal has said that it was not.
        if(!stands || (item.over || item.gone) && !(cleared && item.tried)) return void this.settleQueue();
        this.frame("offer",{...op,bytes:update.length,policy_rev:this.policy});
        this.frame("update",update);
        Object.assign(item,{sent:true,tried:true});
      }
      // Nothing of anybody else is left. From here on this tab writes as itself.
      if(this.model && !this.outbox.length && this.peer!==this.own) this.rebind();
    } catch { this.sealConflict("need_base"); }
  }
  vectorOf(bytes){ return this.loro.VersionVector.decode(bytes).toJSON(); }
  /** The operations of an edit: its writer, the number of the first one and that after the last one. */
  span({peer,counter,update}) {
    return [peer,counter,this.loro.decodeImportBlobMeta(update,false).partialEndVersionVector.get(String(peer))];
  }
  /** Notes what does not go out any more, and with what it was replaced, if with anything. `twin` if the room has
      something of another device under its number. */
  lose(lost,from,into=null,twin=false){ lost.set(numbers(from),{from,into,...twin && {twin}}); }
  /** Whether the journal has to be asked before anything is sent or shown: something in the queue can have
      been dismissed in any tab, or was written on top of what does not go out. */
  unclear() {
    if(!this.model) return false;
    const waits=this.outbox.filter(({op,sent})=>op && !sent);
    if(waits.some(({over,gone,on,sure})=>over || gone || on?.length || sure?.on?.length)) return true;
    // Another device can have the number of what it is on top of. Only the journal may still know that.
    if(waits.some(({op,mends,fresh,...row})=>!fresh && !entire(row) && !mends && modestIn(this.vectorOf(op.base.vector)))) return true;
    const fresh=waits.filter(item=>!item.fresh);
    if(!this.tainted && !fresh.length) return false;
    const seen=this.model.doc.oplogVersion().toJSON(), lost=[...this.voided.values()].filter(({from:[peer,counter]})=>!this.there({peer,counter}));
    for(const {op,fresh} of waits) {
      const base=this.vectorOf(op.base.vector);
      if(lost.some(({from})=>within(base,from))) return true;
      if(fresh) continue;
      if([...base].some(([peer,end])=>end>(seen.get(peer)??0))) return true;
      seen.set(String(op.peer),this.span(op)[2]);
    }
    return false;
  }
  /** Nobody else ever gets a value that this person has dismissed, not even for a moment: what would put it
      right could fail, or come after the right to edit has ended. So right before an edit goes out that can
      have been dismissed, the journal is asked what every tab has decided by now. In the same step it notes
      that the edit is on its way, and takes in what the queue becomes instead: see `replan`. If two tabs do
      that at once, the second one goes by what the first one has made of it. It is done in the order of what
      is written, so nothing of this tab comes in between. */
  settleQueue() {
    const turn=this.asking={}, there=new Set();
    let plan, broken=false, absent=[], over=new Set();
    const settled=this.writing=this.writing.then(async()=>{
      if(this.frozen || !this.synced || !this.model) return;
      try {
        await this.journal.exchange(async(rows,notes)=>{
          broken=false;
          const keys=new Set(rows.map(({key})=>key)), lacks=item=>item.key!==undefined && !keys.has(item.key);
          const waits=this.outbox.filter(({sent})=>!sent);
          // A copy can have it. Nothing is changed before that is known.
          absent=this.journal.listBranches?waits.filter(item=>lacks(item) && !this.astray.has(item)):[];
          if(absent.length) { plan=null; return []; }
          there.clear();
          for(const item of waits) there.add(item);
          // The copy that had this comment is gone by now, and its writer has decided about all of it.
          over=new Set(waits.filter(item=>item.note && lacks(item) && notes.get(item.note.id)?.aside));
          try { plan=await this.replan(rows,notes); return plan.changes; } catch { broken=true; return []; }
        });
      } catch { plan=null; absent=[]; }
      if(absent.length && !broken) {
        let copies;
        try { copies=await this.journal.listBranches(); }
        catch { if(!this.frozen) this.sealConflict("journal"); return; }
        if(this.frozen) return;
        const copy=copies.find(one=>one.actor===this.actor && this.shares(one));
        if(copy) {
          console.debug("live.branch.elsewhere",{queued:this.outbox.length});
          return this.giveWay(copy);
        }
        // Another tab has sent or discarded it. The notes say which, with the next look.
        for(const item of absent) this.astray.add(item);
        return;
      }
      if(!plan || broken) {
        plan=null;
        // What the device cannot note is not decided, so nothing goes out.
        if(!this.frozen) this.sealConflict(broken?"need_base":"journal");
        return;
      }
      if(this.over) return void (plan=null);
      if(plan.sealed) {
        for(const [item,gone] of plan.gone) if(gone) item.gone=gone;
        // The copy shows all of it, as far as it can be read.
        for(const item of this.outbox) if(item.op && !item.fresh) try { this.model.take(item.op.update); item.fresh=true; } catch { /* It is in the copy all the same. */ }
        console.debug("live.dismissed.seal",{queued:this.outbox.length});
        if(!this.frozen) this.sealConflict(plan.sealed);
        return;
      }
      for(const [item,next] of plan.turned) {
        const anew=next.op!==item.op;
        Object.assign(item,next,anew && {fresh:false,sent:false});
        for(const key of ["over","gone","tried","mends","was","on","sure","whole"]) if(next[key]===undefined) delete item[key];
      }
      this.outbox=this.outbox.filter(item=>!plan.out.has(item) && !over.has(item));
      this.voided=plan.lost;
      if(plan.changes.some(({note})=>note)) console.debug("live.dismissed.out",{out:plan.out.size,queued:this.outbox.length});
      const seen=this.model?.doc.oplogVersion().toJSON();
      this.tainted=!!seen && [...this.voided.values()].some(({from})=>within(seen,from) && !within(this.had,from));
    });
    void settled.then(async()=>{
      if(this.asking===turn) this.asking=null;
      if(this.frozen) return;
      // The connection was gone by then. There may be another one already.
      if(!plan) return this.flush();
      for(const id of plan.arrived) await this.confirm(id);
      if(plan.wait) {
        // The room has what this goes on top of, and it is on its way here. If not, a new connection shows that.
        if(this.blocked!==this.link) {
          const link=this.blocked=this.link;
          this.later(()=>{ if(link && this.blocked===link && this.link===link) this.renew(); },PATIENCE);
        }
        return this.tell();
      }
      this.blocked=null;
      this.flush(!plan.arrived.length,there);
      this.tell();
    }).catch(()=>{ if(!this.frozen) this.sealConflict("need_base"); });
  }
  /** What becomes of the queue, by what the journal says at this moment. Changes nothing itself: it can be
      asked more than once. `rows` are all rows, and `notes` what was decided about those that are gone.
      An edit of which something was dismissed is written anew without that, and so is whatever was written
      on top of it, as its history names it. Each is made where it was made before, and not on top of what
      others have written since: that stays, and a cell that two wrote at once is a conflict as it would
      have been. If nothing is left of an edit, it goes. What the room has already stays as it is.
      `sealed` has the reason if that cannot be done without a guess. Then nothing goes out, and all of it is
      kept as a copy. `wait` if what it goes on top of is not here yet. */
  async replan(rows,notes) {
    const {loro,model}=this, key=({peer,counter})=>peer+":"+counter;
    const none=()=>({changes:[],turned:new Map(),out:new Set(),arrived:[],lost:this.voided,sealed:null,wait:false});
    const plan={...none(),lost:new Map(this.voided)}, taken=this.taken(rows,notes), {lost}=plan, waits=[], twins=new Set(), coming=new Map(this.had), sent=new Set();
    const arrives=op=>{ const [peer,,end]=this.span(op); coming.set(String(peer),Math.max(end,coming.get(String(peer))??0)); plan.arrived.push(op.op_id); };
    const stop=sealed=>({...none(),sealed,gone:waits.map(({item,next})=>[item,next.gone])});
    for(const {from,into,there,twin} of notes.values()) if(from && !there) this.lose(lost,from,into,twin);
    for(const item of this.outbox) {
      const {op}=item;
      if(!op) continue;
      if(item.sent) { sent.add(key(op)); continue; }
      // What is there under its number can be of another device.
      if(this.there(op)) { if(!item.mends || this.proven(op)) { arrives(op); continue; } twins.add(item); }
      const row=rows.find(one=>one.key===item.key)?.value, note=notes.get(op.op_id);
      // A copy with what this had been before is gone by now, and its writer has decided about that.
      if(!row && !note && await this.discarded(item,notes)) {
        this.lose(lost,this.span(op),null,twins.delete(item));
        plan.out.add(item);
      } else if(row?.op && key(row.op)===key(op)) {
        if(row.arrived) { arrives(op); continue; }
        const next={...item,over:row.over,gone:row.gone,sure:row.sure??item.sure,tried:!twins.has(item) && (item.tried??row.tried)};
        waits.push({item,next,row});
      } else if(row?.op || note && !note.sealed) {
        const twin=twins.delete(item);
        // Another tab has dealt with it. The room can have what it became, and then that comes from there.
        if(note?.there) { arrives(op); continue; }
        // The note of that may be gone by now. What the row has become since then still says it.
        if(!note?.from) this.lose(lost,this.span(op),row?.op && row.was?.includes(key(op))?this.span(row.op):note?.into,twin);
        if(row?.op && !row.arrived) {
          plan.turned.set(item,row);
          waits.push({item,next:{...row,fresh:false},row});
        } else plan.out.add(item);
      } else if(item.key!==undefined && (item.over || item.gone)) return stop("dismissed"); // Nobody knows what was decided about it.
      else waits.push({item,next:item});
    }
    const seen=new Map(model.doc.oplogVersion().toJSON()), made=new Map();
    const out=({from:[peer,counter]})=>!within(this.had,[peer,counter]) && !sent.has(key({peer,counter}));
    // What the room does not have: nobody else sees it.
    const aside=[...waits.filter(({item})=>!twins.has(item)).flatMap(({item,next})=>[this.span(item.op),this.span(next.op)]),...[...lost.values()].filter(out).map(({from})=>from)];
    // What the room has under the number of a twin is not ours, but what was written here on top of ours still is.
    const tops=[], own=new Map([...twins].map(({op})=>[numbers(this.span(op)),op]));
    const under=(base,on,one)=>within(base,one.from) && (out(one) || one.twin && on.has(numbers(one.from)));
    let doc, tried=this.outbox.some(item=>item.tried && !item.sent && !twins.has(item)) || waits.some(({next})=>next.tried);
    for(const wait of waits) {
      const {item,next,row}=wait, {op}=next, base=this.vectorOf(op.base.vector), hits=new Set();
      // `on` names all own corrections that an edit is on top of: see `entire`. In `sure` is only what was found out later: the
      // own ones in its `on`, and in `off` the numbers under which it has what the room has. About any other nothing
      // is known. Whoever finds that out notes it, for what shows it can be gone with the next look.
      const whole=entire(next), on=new Set([...next.on??[],...!whole && next.sure?.on || []]), off=new Set(!whole && next.sure?.off || []);
      const gone=!next.mends && next.gone || [], all=intentsOf(op);
      let left=all.filter(({kind,id,key})=>kind!=="set_attr" || !gone.includes(spot({target:id,cell:key}))), anew=false;
      // What is to put a cell right goes by what stands there now. If somebody has written there since, it is not
      // needed any more. One that may be on its way stays as it is: it loses to all that is newer, see `corrections`.
      if(next.mends && !next.tried && (seen.get(String(next.mends[0][0]))??0)>=next.mends[0][2]) {
        const [write]=all, now=model.without({target:write.id,cell:write.key},next.mends,aside);
        if(!now) left=[];
        else if(now.value!==write.value || twins.has(item)) { left=[{...write,value:now.value}]; anew=true; }
      }
      // Two edits under one number are never in one document. So what is on top of an edit here is on top of the same
      // one. Where nothing shows which one that is, all of it is kept as a copy, and nothing goes out.
      let learned=false;
      if(!next.mends) for(const {from,twin} of lost.values()) if(twin && from[0]<MODEST && within(base,from)) {
        const name=numbers(from), known=tops.find(one=>one.name===name && one.spans.some(span=>within(base,span)));
        const others=[...lost.values()].some(one=>one.twin && one.from!==from && !off.has(numbers(one.from)) && within(base,one.from));
        const ours=whole || on.has(name)?on.has(name):off.has(name)?false:known?known.ours:others?null:this.whose(op,from,own.get(name),waits.filter(one=>!twins.has(one.item) && one.item!==item).map(({item})=>item.op));
        if(ours===null) { console.debug("live.dismissed.unclear"); return stop("dismissed"); }
        if(!whole && !on.has(name) && !off.has(name)) { (ours?on:off).add(name); learned=true; }
        tops.push({name,ours,spans:[this.span(item.op),this.span(op)]});
      }
      for(let more=true;more;) {
        const found=[...lost.values()].filter(one=>!hits.has(one) && under(base,on,one));
        for(const one of found) {
          hits.add(one);
          if(on.delete(numbers(one.from)) && one.into) on.add(numbers(one.into));
        }
        for(const {from:[peer,counter]} of found) if(within(base,[peer,counter])) { if(counter>0) base.set(String(peer),counter); else base.delete(String(peer)); }
        for(const {into} of found) if(into) base.set(String(into[0]),Math.max(into[2],base.get(String(into[0]))??0));
        more=found.length>0;
      }
      const missing=left.length?[...base].filter(([peer,end])=>end>(seen.get(peer)??0)):[];
      if(missing.length) {
        if(!hits.size && !plan.turned.has(item) && missing.some(([peer,end])=>end>(coming.get(peer)??0))) return stop("need_base");
        // All of the room is here right after a connection. Then it does not come any more.
        if(this.blocked && this.blocked!==this.link) return stop("dismissed");
        return {...none(),wait:true};
      }
      const from=this.span(op), [peer,,end]=from;
      const whose=()=>whole?{on:[...on],whole}:on.size || off.size?{sure:{on:[...on],off:[...off]}}:{};
      if(left.length===all.length && !hits.size && !anew) {
        // It stays as it is, and its row says from now on what was found out.
        if(learned) {
          Object.assign(wait,whose());
          if(row) {
            wait.row={...row,...whose()};
            plan.changes.push(wait.change={key:item.key,value:wait.row});
            if(plan.turned.has(item)) plan.turned.set(item,wait.row);
          }
        }
        seen.set(String(peer),Math.max(end,seen.get(String(peer))??0));
        continue;
      }
      // If it gets there all the same, from a connection of before, its value is put right, by whatever tab is
      // there then. So the journal notes what that takes in the same step. What it had been before can arrive
      // as well, and has what is dismissed now too.
      const former=this.former(row,notes), chain=[...former,from];
      const note=into=>({from,into,...twins.has(item) && {twin:true},...next.gone?.length && !twins.has(item) && {...next.tried && {open:true},late:{base:op.base.vector,gone:next.gone,mends:[...next.mends??[],...former]}}});
      if(gone.length) for(const [id,{late,...one}] of notes) if(late && former.includes(one.from))
        plan.changes.push({id,note:{...one,late:{...late,gone:[...new Set([...late.gone,...gone])],mends:apart(...late.mends,...chain)}}});
      const drop=()=>{
        this.lose(lost,from,null,twins.has(item));
        plan.turned.delete(item);
        plan.out.add(item);
        if(row) plan.changes.push({key:item.key,id:op.op_id,note:note(null)});
      };
      if(!left.length) { drop(); continue; }
      // What the device does not have cannot be changed there in one step with the rest.
      if(!row) return stop("dismissed");
      if(!doc) {
        doc=model.doc.fork();
        // Loro refuses an edit whose number is there already for something else, and nothing goes on top of that one.
        for(const {item,next} of waits) if(!next.fresh && !twins.has(item)) doc.import(next.op.update);
      }
      let fresh;
      try {
        const where=version=>doc.forkAt(doc.vvToFrontiers(new loro.VersionVector(version)));
        const writes=next.mends?modest(taken):made.get(op.peer)??made.set(op.peer,writer()).get(op.peer);
        const then=new Model(loro,{id:this.id,peer:writes,doc:where(base)}), places=left.filter(({kind})=>kind!=="set_attr");
        if(places.length) {
          // This names places in the document by their number. They have to be the same as when it was written, and
          // it must not be there twice if an older connection still delivers it.
          const before=this.vectorOf(op.base.vector), all=doc.oplogVersion().toJSON();
          if(tried || [...before].some(([peer,end])=>end>(all.get(peer)??0))) return stop("dismissed");
          if(new Model(loro,{id:this.id,peer:GENESIS_PEER,doc:where(before)}).shape()!==then.shape()) return stop("dismissed");
        }
        // To write the same words twice would give it a later time than what it must not go over.
        const ops=next.mends?then.set(left[0].id,{[left[0].key]:left[0].value}):then.again(left);
        if(next.mends && !ops.length) { drop(); continue; }
        if(ops.length!==1) return stop("dismissed");
        const {base:stamp,intent,update,counter}=ops[0];
        fresh={op:{peer:writes,counter,base:stamp,intent,update}};
        if(next.mends) fresh.op=mending(fresh.op,next.mends);
      } catch { return stop("dismissed"); }
      await this.complete(fresh);
      const into=this.span(fresh.op), {tried:_,gone:dismissed,arrived:__,on:___,sure:____,whole:_____,...rest}=row;
      const value={...rest,op:fresh.op,...next.mends && {gone:dismissed},...rest.over && {over:rest.over.filter(one=>!gone.includes(spot(one)))},...whose(),was:[...row.was??[],key(op)]};
      doc.import(fresh.op.update);
      seen.set(String(into[0]),into[2]);
      this.lose(lost,from,into,twins.has(item));
      plan.turned.set(item,value);
      plan.changes.push({key:item.key,value,id:op.op_id,note:note(into)});
    }
    // What goes out now. From here on another tab that dismisses it knows that it may be on its way.
    for(const {item,next,row,change} of waits) {
      if(plan.out.has(item)) continue;
      if(this.outbox.slice(0,this.outbox.indexOf(item)).some(({note})=>note) || (plan.turned.get(item)?.op??next.op).peer!==this.peer) break;
      if(!row || plan.turned.has(item) || !row.over && !row.gone) continue;
      next.tried=true;
      if(change) change.value={...row,tried:true};
      else if(!row.tried) plan.changes.push({key:item.key,value:{...row,tried:true}});
    }
    for(const {item,next,sure=next.sure} of waits) if(!plan.out.has(item) && !plan.turned.has(item)) plan.turned.set(item,{over:next.over,gone:next.gone,tried:next.tried,op:item.op,mends:item.mends,was:item.was,on:item.on,sure,whole:item.whole});
    return plan;
  }
  /** Whether what an edit had been before was in a copy that is saved or discarded by now. */
  async discarded({was=[]},notes) {
    for(const one of was) {
      const [peer,counter]=one.split(":");
      if(notes.get(await opId(this.id,Number(peer),Number(counter)))?.aside) return true;
    }
    return false;
  }
  /** Goes on with a copy of the document that never had what does not go out. So nothing that is written
      from here on can build on it. The screen changes only where that shows. */
  cleanModel() {
    const old=this.model, seen=old.doc.oplogVersion().toJSON(), own=String(old.peer), end=seen.get(own);
    for(const {from} of this.voided.values()) if(!within(this.had,from) && within(seen,from)) { if(from[1]>0) seen.set(String(from[0]),from[1]); else seen.delete(String(from[0])); }
    // The numbers that it has used are not given to anything else.
    const model=new Model(this.loro,{id:this.id,peer:seen.get(own)===end?old.peer:writer(),doc:old.doc.forkAt(old.doc.vvToFrontiers(new this.loro.VersionVector(seen)))});
    for(const item of this.outbox) if(item.op) {
      if(!within(seen,[item.op.peer,item.op.counter])) model.take(item.op.update);
      item.fresh=true;
    }
    this.model=model;
    this.own=model.peer;
    this.tainted=false;
    this.show(model.outline.since(old.outline));
  }
  /** The room has an edit of which something was dismissed only once it was on its way. What was dismissed is
      not to stay there. So where that is what stands in a cell, the cell gets what it would have without it,
      by an edit of its own. What anybody else wrote there stays. That edit has in `mends` whose writes it is
      about: if it arrives behind something that nobody here knew, that is put back in turn. It is made right
      behind the edit that it is about, each cell by a writer of its own. So it never has a later time than what
      somebody writes who has seen that edit, and never stands over it, however long it was on its way.
      Changes nothing itself. `left` are the cells where something stands over it that the room does not have
      yet, and may never get: about these nobody knows yet. `taken` are the numbers that none of them gets.
      Several values of one cell can have been dismissed, each in an edit of its own. None of them is what the
      cell had before another one. So `past` gives all of a cell that the room has, they go together, and the cell is
      put right once, behind the one that stands there: `done` has those for which that was made. `waits` are
      edits of which the journal does not say yet whether the room has them, so neither whether they stay. */
  corrections(own,{base,gone,mends=[]},taken,{past=()=>[],waits=[],done=new Set()}={}) {
    const {model}=this, rows=[], left=[], then=this.vectorOf(base).set(String(own[0]),own[2]);
    const aside=[...this.voided.values()].map(({from})=>from).filter(from=>!within(this.had,from));
    const only=[...model.doc.oplogVersion().toJSON()].filter(([peer,end])=>end>(this.had.get(peer)??0)).map(([peer,end])=>[peer,this.had.get(peer)??0,end]);
    for(const one of gone) {
      const [target,cell]=JSON.parse(one), writes=apart(own,...mends,...past(one)), now=model.without({target,cell},writes,aside);
      if(!now) {
        const known=new Set(writes.map(numbers)), open=waits.filter(one=>!known.has(numbers(one)));
        if(model.without({target,cell},writes,[...only,...open])) left.push(one);
        continue;
      }
      if(done.has(one)) continue;
      done.add(one);
      const {doc}=model, [by,at]=now.by, last=writes.find(([peer,from,to])=>String(peer)===by && at>=from && at<to);
      const where=numbers(last)===numbers(own)?doc.vvToFrontiers(new this.loro.VersionVector(then)):[{peer:by,counter:Math.min(last[2],doc.oplogVersion().get(by))-1}];
      const made=new Model(this.loro,{id:this.id,peer:modest(taken),doc:doc.forkAt(where)});
      for(const {base,intent,update,counter} of made.set(target,{[cell]:now.value}))
        rows.push({op:mending({peer:made.peer,counter,base,intent,update},writes),gone:[one],mends:writes});
    }
    return {rows,left};
  }
  /** The numbers of all writers that the room, the document and the journal name. Two of these made on top of
      the same edit begin at the same place. With the same number they would be one and the same for
      everybody: the room would have the first one, and the second would never go out. So none is used twice,
      also not one that another tab has just written into the journal. */
  taken(rows,notes) {
    const spans=[...notes.values()].flatMap(({from,into,late})=>[from,into,...late?.mends??[]]);
    return new Set([...this.had.keys(),...this.model.doc.oplogVersion().toJSON().keys(),...spans.filter(Boolean).map(([peer])=>peer),
      ...[...rows.map(({value})=>value),...this.outbox,...this.owed].flatMap(({op,was=[],mends=[]})=>[...op?[op.peer]:[],...was.map(one=>one.split(":")[0]),...mends.map(([peer])=>peer)])].map(String));
  }
  /** What the edit of a row had been before it was replaced, as far as the notes still say. */
  former(row,notes){ return [...notes.values()].filter(({from})=>from && row?.was?.includes(from[0]+":"+from[1])).map(({from})=>from); }
  /** Keeps what puts right all that the room has by now although it was dismissed: see `corrections`. The
      journal says what that is, whichever tab it was and whether it is still there. It takes in the
      corrections in the same step in which it notes that this is done. So it is done once, and not lost if
      this tab is closed right then. `item` is one that the room has just confirmed. In that step its row says
      so: until then another tab can dismiss something of it. False if none of this was done. Then it is known
      that nothing of that one has to be put right, or the document does not go on: if the journal cannot be
      read, nobody knows, and its row stays as it is for the next visit. */
  async repair(item) {
    const op=item?.op;
    let rows=[], failed=null, done=false, looked=false;
    this.unsaved++;
    await (this.writing=this.writing.then(async()=>{
      if(this.frozen || !this.model) return;
      let keys;
      const turn=async(all,notes)=>{
        const changes=[], due=[];
        rows=[]; failed=null;
        try {
          const taken=this.taken(all,notes);
          if(op) {
            const row=all.find(({key})=>key===item.key)?.value, mine=!!row?.op && numbered(row)===numbered(item), note=notes.get(op.op_id);
            if(mine && !row.arrived) changes.push({key:item.key,value:{...row,over:row.over??[],arrived:true}});
            // If its row is gone, another tab has dealt with it, and the note says how.
            const gone=mine?!row.arrived && row.gone:!row && !note && item.gone;
            if(gone) due.push([op.op_id,{into:null,...note,from:this.span(op)},{base:op.base.vector,gone,mends:[...item.mends??[],...this.former(row,notes)]},true]);
          }
          for(const [id,{late,...note}] of notes) if(late && within(this.had,note.from) && !due.some(([other])=>other===id)) due.push([id,note,late]);
          // All that was dismissed and is not put right yet, and which cells of it: a note says so, or still the row.
          const open=all.filter(({key,value})=>key!==item?.key && value.op && !value.arrived).map(({value})=>value), spans=op=>{ try { return [this.span(op)]; } catch { return []; } };
          const out=[...due.map(([,{from},{gone,mends}])=>({gone,spans:[from,...mends]})),
            ...[...notes.values()].filter(({late})=>late).map(({from,late:{gone,mends}})=>({gone,spans:[from,...mends]})),
            ...open.filter(({gone})=>gone).map(value=>({gone:value.gone,spans:value.mends??[...spans(value.op),...this.former(value,notes)]}))];
          const past=one=>apart(...out.filter(({gone})=>gone.includes(one)).flatMap(({spans})=>spans)).filter(from=>within(this.had,from));
          const waits=open.filter(({mends})=>!mends).flatMap(({op})=>spans(op)), cells=new Set();
          for(const [id,{open:_,...note},late,fresh] of due) {
            const made=this.corrections(note.from,late,taken,{past,waits,done:cells}), {left}=made;
            rows.push(...made.rows);
            // What is settled stays apart from what is not: see `told` in the journal.
            const over=late.gone.filter(one=>!left.includes(one)), told=over.length && history(...note.told?[note.told]:[],{gone:over,was:(late.mends??[]).map(numbers)});
            if(fresh?left.length>0:left.length<late.gone.length)
              changes.push({id,note:{...note,there:true,...told && {told},...left.length && {open:true,late:{...late,gone:left}}}});
          }
          for(const row of rows) await this.complete(row);
        } catch { failed="need_base"; rows=[]; return []; }
        finally { looked=true; }
        return [...changes,...rows.map(row=>({value:{...row,actor:this.actor}}))];
      };
      for(let tries=1;;tries++) {
        try { keys=await this.journal.exchange(turn); break; }
        catch { failed="journal"; }
        // It was read, and only the note is missing. Otherwise this may have been a bad moment.
        if(looked || tries===3 || this.frozen) break;
        await new Promise(next=>this.later(next,100*tries));
      }
      if(failed) return;
      done=true;
      if(this.dropped) for(const key of keys) await this.journal.remove(key).catch(()=>{});
      // Otherwise they go out with the next visit.
      if(this.frozen) return;
      for(const [i,row] of rows.entries()) {
        if(this.model) this.show(this.model.take(row.op.update));
        this.outbox.push({...row,key:keys[i],fresh:!!this.model});
      }
    }));
    this.unsaved--;
    // If there is nothing to put right, only the note is missing. Then the next visit hears it again.
    if(failed==="need_base" || failed && (rows.length || op && !looked)) void this.sealConflict(failed);
    if(done && rows.length) console.debug("live.dismissed.mend",{cells:rows.length});
    return done;
  }
  /** Something has arrived, or this tab has only just come. It may be what was still on its way when it was
      dismissed, here or in a tab that is closed by now. Not waited for by what arrives next. */
  overdue() {
    if(!this.synced || !this.model || !this.journal.late) return;
    this.due=true;
    this.checking??=(async()=>{
      try {
        while(this.due && !this.frozen && this.synced && this.model) {
          this.due=false;
          if(![...(await this.journal.late()).values()].some(from=>within(this.had,from))) continue;
          if(!await this.repair()) return;
          this.flush();
          this.tell();
        }
      } catch { console.debug("live.dismissed.unread"); }
      finally { this.checking=null; }
    })();
  }
  async post(item) {
    item.sent=true;
    const {link}=this;
    const before=this.rev;
    let status=0, told={};
    try {
      const res=await this.request(this.path+"comments",item.note,undefined,this.bound);
      status=res.status;
      if(status===200) {
        const {same,rev}=await res.json().catch(()=>null)??{};
        // A server that does not say whether it has just this can still show that the number was there already.
        told=same===undefined?{seen:Number.isSafeInteger(rev) && rev<=before}:{same};
      }
    } catch {}
    const queued=this.outbox.includes(item) || this.withheld.includes(item);
    if(status===200 && !queued) return this.clashes(item,told)?undefined:this.emit({kind:"written",id:item.note.id});
    // A refusal over an earlier connection says nothing about who is here now. That one goes by the
    // rules for what was queued before it, and the room is asked again who this is.
    if(status!==200 && (!queued || link!==this.link || !this.synced && !this.frozen)) return;
    // 412: somebody else is signed in by now. Nothing was written, and it is kept for its writer.
    if([401,403,404,412].includes(status)) return this.revoke();
    if(this.frozen) return;
    if(status>=400 && status<500 && status!==429) this.emit({kind:"refused",note:item.note,status,waited:this.waited.has(item)});
    else if(status!==200) {
      item.sent=false;
      // Nobody knows whether it arrived, nor who would be signed in the next time.
      // This also holds for those behind it, and for one that the journal is still taking.
      if(!this.bound) { if(this.outbox.includes(item)) this.line={}; this.flush(); this.tell(); }
      else this.later(()=>this.flush(),2000);
      return;
    }
    await this.confirm(item.note.id,told);
  }
  /** Whether the room has something else under the number of this comment, or nobody can tell. It says yes to that
      number, whatever comes with it. `same` is what it says about that itself. Others can have decided about a thread
      since, so how it stands tells of a decision only if it was `seen` here that the room has that number. */
  clashes({note},{same,seen}={}) {
    if(!note) return false;
    if(same!==undefined) return same!==true;
    const has=this.roomHas(note);
    return has===false && (note.kind!=="resolve" || !!seen) || has===null;
  }
  /** An edit may be `over` something that this person did not see when they wrote: the undoing of a
      formula, which they had asked for. It names it with the cell and what they wrote. If the room
      puts the undoing later, the edit loses only by the clock. So the journal keeps it, encrypted
      like the others and for the same grant, until that is settled: also when the room has it, and
      also if the page is loaded again or waits for a place among those who edit. `claims` has each
      undoing with the last of these values, and `owed` the edits that the room has. Until then the
      document is not "saved". This one is settled: the room has put it on top. */
  async settleClaim(id) {
    const claim=this.claims.get(id);
    if(!claim) return;
    claim.settled=true;
    await this.writing;
    // Something newer may have been written over it meanwhile. That is not settled.
    if(this.frozen || this.claims.get(id)!==claim) return;
    this.claims.delete(id);
    this.tell();
    await this.sweep(one=>one.id===id && !this.refused.has(one.again)).catch(()=>{});
  }
  /** What this person wrote over that in another tab since, if its value says so. That one counts from now
      on, and is asked for under its own number: the other tab may ask as well, and it is done once. So an
      older value never stays on top of a newer one only because the other tab was closed. If the newer one
      was refused, they decide about that, and the older one is settled. A tab that has not confirmed it
      keeps its row, and whoever opens the document next sends it again. If the journal does not have it
      any more, it was settled or dismissed in another tab, and is not asked for here either. */
  async newer(id) {
    const claim=this.claims.get(id), rows=claim && await this.journal.list().catch(()=>null);
    if(!rows || this.frozen || this.claims.get(id)!==claim) return;
    const mine=rows.filter(({value})=>value.actor===this.actor);
    const before=ancestry(mine.map(({value})=>value));
    let last=claim;
    for(const {value} of mine) for(const next of value.over??[]) if(next.id===id && before(next).has(last.again)) last=next;
    if(last===claim && mine.some(({value:{over}})=>among(last,over))) return;
    if(last===claim || last.refused) return void await this.settleClaim(id);
    this.claims.set(id,last);
    // What it replaced is settled with it.
    const old=before(last);
    for(const {key,value} of mine) if(value.arrived && !this.owed.some(item=>item.key===key) &&
      value.over?.some(one=>one===last || one.id===id && old.has(one.again))) this.owed.push({...value,key,fresh:false});
    return last;
  }
  /** The room has refused for good to put it on top. Nothing goes over what stands there, and what
      this person wrote is not lost either: it stays in the journal, for them and this grant alone,
      until they have decided about it. `refused` has these by their own number, and `why` is for the
      words. Meanwhile the document is not "saved". Another tab may have settled it, or this person
      wrote something newer there that says so: then there is nothing to decide. */
  async refuse(id,why) {
    const claim=this.claims.get(id);
    if(!claim) return;
    await this.writing;
    const rows=await this.journal.list().catch(()=>null);
    if(this.frozen || this.claims.get(id)!==claim) return;
    const has=test=>rows.some(({value:{over}})=>over?.some(test)), before=rows && ancestry(rows.map(({value})=>value));
    if(rows && (!has(one=>one.again===claim.again) || has(one=>one.id===id && before(one).has(claim.again)))) return this.settleClaim(id);
    claim.refused=why;
    this.claims.delete(id);
    this.refused.set(claim.again,claim);
    this.tell();
    // If the device cannot note it, the room is asked again after a reload, and refuses again.
    await this.sweep(one=>one.id===id && (one.again===claim.again || !this.refused.has(one.again)),
      (one,{again})=>again===claim.again?{...one,again,refused:why}:undefined).catch(()=>{});
    if(rows) await this.amend(rows,one=>one.again===claim.again,one=>({...one,refused:why})).catch(()=>{});
  }
  /** The room is asked once more, under the same number. It looks again itself what it may go over.
      Not if this person has decided about it in another tab: then the journal does not have it. */
  async askAgain(again) {
    const claim=this.refused.get(again);
    if(!claim || this.frozen) return;
    const rows=await this.journal.list().catch(()=>{ throw Error("journal"); });
    if(this.frozen || this.refused.get(again)!==claim) return;
    this.refused.delete(again);
    if(!rows.some(({value:{over}})=>over?.some(one=>one.again===again))) {
      // What else the same edit is over is still open.
      for(const item of this.owed) item.over=item.over?.filter(one=>one.again!==again);
      this.owed=this.owed.filter(({over})=>over?.length);
      return this.tell();
    }
    delete claim.refused;
    this.claims.set(claim.id,claim);
    this.tell();
    this.emit({kind:"claims"});
    await this.sweep(one=>one.again===again,({refused,...one})=>({...one,again})).catch(()=>{});
    await this.amend(rows,one=>one.again===again,({refused,...one})=>one).catch(()=>{});
  }
  /** This person has decided, or has written there anew. What it went on top of goes as well, also from
      what another tab wrote and has not heard of: nobody asks for it after a reload. What is newer, or
      does not name it, stays. Unless the device has let go of all that, it is not decided. */
  async dismiss(again) {
    const claim=this.refused.get(again);
    if(!claim) return;
    const rows=await this.journal.list().catch(()=>{ throw Error("journal"); });
    if(this.refused.get(again)!==claim) return;
    const old=ancestry(rows.filter(({value})=>value.actor===this.actor).map(({value})=>value))(claim);
    await this.sweep(one=>one.again===again || one.id===claim.id && !this.claims.has(one.id) && !this.refused.has(one.again),undefined,true);
    await this.amend(rows,one=>one.again===again || one.id===claim.id && old.has(one.again),()=>null);
    this.refused.delete(again);
    this.flush();
    this.tell();
  }
  /** The same for what this tab does not know to be in the room: what another tab wrote that was closed
      before it heard, or that still waits, and what is queued here. `turn` gives what becomes of such a
      claim, or nothing if it goes. That tab may still have the edit and build on it, so if the room does not
      have it the row only says what was dismissed. Whoever would send it takes that out: see `replan`. */
  async amend(rows,about,turn) {
    let failed;
    for(const {key,value} of rows) {
      const {actor,arrived,op,over}=value;
      if(actor!==this.actor || !op || !over?.some(about) || this.owed.some(item=>item.key===key)) continue;
      const queued=this.outbox.find(item=>item.key===key);
      const there=arrived || !queued && this.there(op);
      try {
        const left=await this.revise({key},one=>about(one)?turn(one):one,{arrived:there,decided:true});
        if(queued && left) Object.assign(queued,{over:queued.over?.filter(one=>among(one,left.over))},left.gone && {gone:left.gone});
      } catch(error) { failed=error; }
    }
    if(failed) throw failed;
  }
  /** Changes the claims `about` which something is decided in the journal. `turn` gives what such a one
      says from now on, by what its row says at that moment, or nothing if it goes. All others of the row
      stay as they are there, whatever this tab knew of them: another one may have decided about them.
      `decided` if this person has dismissed what goes. */
  async sweep(about,turn=()=>undefined,decided=false) {
    let failed;
    for(const item of this.owed.filter(({over})=>over?.some(about))) {
      try {
        // Its row does not say yet that the room has it. What another tab has dismissed of it since is put
        // right in the step that says so, and not passed over.
        if(item.unnoted) {
          if(!await this.repair(item)) throw Error("journal");
          delete item.unnoted;
          this.flush();
          this.tell();
        }
        const left=await this.revise(item,one=>{
          // This tab may know more of it: older rows do not have its own number, and what is new is not there yet.
          const mine=item.over.find(it=>among(it,[one]))??one;
          return about(mine)?turn(one,mine):one;
        },{arrived:true,decided});
        this.keepOwing(item,left);
      } catch(error) { failed=error; }
    }
    if(failed) throw failed;
  }
  /** What this tab goes on waiting for, after its row says what is `left`. */
  keepOwing(item,left) {
    item.over=item.over.filter(one=>among(one,left?.over));
    if(left?.gone) item.gone=left.gone;
    if(!item.over.length) this.owed=this.owed.filter(other=>other!==item);
  }
  /** Goes through a row by what it says at that moment: other tabs take claims out of it as well. `turn`
      gives what a claim says from now on, or nothing if it goes. So what is out never comes back in, and
      what somebody has not decided about stays. `arrived` if the room has the edit. `decided` if this
      person has dismissed what goes: then the row says in `gone` which cells that were. Gives what it says
      then, or nothing if there is no row any more. If another tab has replaced the edit `op`, its row is not
      about that one any more, and stays as it is. */
  async revise({key,op},turn,{arrived=false,decided=false}={}) {
    const left=await this.journal.update(key,value=>{
      if(op && value.op && numbered(value)!==numbered({op})) return value;
      const over=[], gone=new Set(value.gone);
      for(const one of value.over??[]) {
        const now=turn(one);
        if(now) over.push(now); else if(decided) gone.add(spot(one));
      }
      return {...value,over,...arrived && {arrived},...gone.size && {gone:[...gone]}};
    });
    if(left && finished(left)) await this.drop({...left,key},decided);
    return left;
  }
  /** Takes a row out of the journal. What was over something must not come back from a copy that the
      server keeps of the journal: with the next visit it would be asked for once more. So that row says
      already that it is over, and stays until the server has let go of it as well. Nobody waits for that
      unless they have `decided` it. */
  async drop({key,fresh,sent,tried,...value},decided=false) {
    const {journal}=this;
    if(!value.over && !value.gone || !journal.erase) return journal.remove(key,value);
    const going=journal.erase(key,value).catch(()=>{});
    if(decided) await going;
  }
  /** Another tab may have decided about some of its claims while this one waited. These do not come back. */
  async noteConfirmed(item) {
    this.keepOwing(item,await this.revise(item,one=>one,{arrived:true}));
  }
  owes({over}){ return !!over?.some(({id,again})=>this.claims.has(id) || this.refused.has(again)); }
  /** `told` is what shows that the room has it: see `clashes`. */
  async confirm(id,told) {
    // What the queue becomes is being decided. Then it may be another edit that waits in its place.
    while(this.asking) await this.writing;
    if(this.frozen) return;
    const is=({op,note})=>(op?.op_id??note.id)===id, list=[this.outbox,this.withheld].find(items=>items.some(is));
    if(!list) {
      // It may have been on its way from a connection of before when it was replaced or dropped.
      return this.overdue();
    }
    const [item]=list.splice(list.findIndex(is),1);
    if(this.clashes(item,told)) {
      // These words are nowhere else, and the room does not take them under this number. So they wait here for their
      // writer, who can save or discard them.
      Object.assign(item,{sent:false,unsure:true});
      this.marks.set(item,this.mark(item));
      this.waited.add(item);
      this.withheld.push(item);
      this.emit({kind:"withheld",count:this.withheld.length});
      this.flush();
      return this.tell();
    }
    if(item.op) this.heed(item.op.update);
    if(list===this.withheld) this.emit({kind:"withheld",count:list.length});
    // Something of it may have been dismissed in another tab while it was on its way.
    // If this fails it is sent once more after a reload, and the room knows it by its id. Until then its row
    // does not say that the room has it: something in it may still have to be put right.
    const noted=!item.op || !item.over && !item.gone || await this.repair(item);
    if(!noted && this.frozen) return;
    if(this.owes(item)) {
      if(!noted) item.unnoted=true;
      this.owed.push(item);
      if(noted) await this.noteConfirmed(item).catch(()=>{});
    } else if(!item.op || !item.over && !item.gone) await this.drop({...item,...item.op && {arrived:true}}).catch(()=>{});
    else if(!noted || !await this.noteOver(item)) this.noteLater(item);
    if(this.frozen) return;
    this.flush();
    this.tell();
    // It may have been what stood over something that is to be put right.
    if(item.op) this.overdue();
  }
  /** Its row says from now on that the room has it, and that nothing of it is open. False if the device cannot
      note that. */
  async noteOver(item){ return this.revise(item,()=>undefined,{arrived:true}).then(()=>true,()=>false); }
  /** The device could not note it. Until it has, the row counts as an edit that waits, here and for whoever asks
      whether something does. So that is tried again, and not only with the next visit. */
  noteLater(item,wait=250) {
    this.later(async()=>{
      if(this.frozen) return;
      const noted=await this.repair(item) && await this.noteOver(item);
      if(this.frozen) return;
      this.flush();
      this.tell();
      if(!noted) this.noteLater(item,Math.min(wait*2,30000));
    },wait);
  }
  /** Where this person is. At most about eight times a second. */
  look(anchor,again=false) {
    this.at=anchor;
    if(this.looking || !anchor) return;
    this.looking=true;
    this.later(()=>{
      this.looking=false;
      if(!this.synced || !this.at) return;
      const now=JSON.stringify(this.at);
      if(now===this.lastAnchor && !again) return;
      this.lastAnchor=now;
      const {target,start,end}=this.at;
      if(!this.model) this.socket.send(encoder.encode(JSON.stringify({kind:"presence",anchor:{target,start,end}})));
      else this.frame("presence",{session:this.session,tick:Date.now(),focus:this.app,selection:encoder.encode(JSON.stringify({surface:this.app,target,start,end}))});
    },120);
  }
  /** While somebody composes a word or a key goes down, what others write waits: the text under
      it must not move. Gives what ends the wait. */
  hold() {
    const mine={};
    this.holds.add(mine);
    this.gate??=new Promise(open=>{ this.ungate=open; });
    return ()=>{
      if(!this.holds.delete(mine) || this.holds.size) return;
      this.gate=null;
      this.ungate();
    };
  }
}
