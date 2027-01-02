// The shared document. One Loro document holds every block, cell, shape, connector, page and
// note, in the containers of crates/maktab-collab/src/engine/loro.rs, so that an update means
// the same to the web client, to the Durable Object and to a regional room. The Loro module
// is handed in: the page, the Worker and the tests each load it in their own way.
import { CODEC, EPOCH, GENESIS_PEER, LIMITS as WIRE, SCHEMA_VERSION, entityId, isUuid } from "./live-wire.mjs";

/** No writer has a lower number, other than what puts a cell right and the room itself: see `writer` and `modest`
    in the session. Versions from before that could take any number. */
export const MODEST=2**40;
export const LIMITS={nodes:50000,cells:100000,bytes:25000000,note:4000};
const PIECE=8192, INTENT=60000;
const NUMBER="-?\\d{1,7}(\\.\\d{1,4})?";
const PAIR=new RegExp(`^${NUMBER},${NUMBER}$`);
const SHORT={test:value=>value.length<=1000};
const COLOR=/^#[0-9a-f]{6}$/;
const END=new RegExp(`^([0-9a-f-]{36}(:[a-z0-9.,]{1,40})?|${NUMBER},${NUMBER})$`);
const ATTRS={ref:SHORT,name:SHORT,dir:/^(ltr|rtl)$/,align:/^(start|center|end|justify)$/,style:SHORT,list:/^\d$/,
  row:/^\d{1,5}$/,col:/^\d{1,5}$/,hidden:/^true$/,shape:SHORT,line:/^(up|down)$/,route:/^(straight|orthogonal)$/,
  at:PAIR,size:PAIR,angle:new RegExp(`^${NUMBER}$`),fill:COLOR,stroke:COLOR,color:COLOR,from:END,to:END,
  areas:new RegExp(`^${NUMBER}(,${NUMBER}){3}(;${NUMBER}(,${NUMBER}){3}){0,255}$`)};
const CELL=/^c:\d{1,7}:\d{1,5}$/, CELL_BYTES=32768;
/** A cell as one number, for a cursor or a comment on it. It has to fit 32 bits. */
export const cellNumber=(row,col)=>row<2**18?row*2**14+col:0;
export const cellPlace=n=>[Math.floor(n/2**14),n%2**14];
/** The cells that one change of Loro wrote, in order. A value that was taken away is undefined. */
function* cellWrites({id,lamport,ops}) {
  const start=parseInt(id);
  for(const {container:cid,counter,content:{type,key,value}} of ops) if(typeof key==="string" && key.startsWith("attr:") && CELL.test(key.slice(5)))
    yield {name:cid+" "+key,cid,key,counter,value:type==="insert"?value:undefined,lamport:lamport+counter-start};
}
/** What each application may hold: where a kind stands, and what it carries. */
export const KINDS={
  nosos:{paragraph:{in:"",attrs:["dir","align","style","list"],text:true},table:{in:"",attrs:[]},
    cell:{in:"table",attrs:["row","col","dir"],text:true}},
  // A cell is one entry of its sheet, under its row and column. The last writer of a cell wins.
  jadawel:{sheet:{in:"",attrs:["name","dir"],cells:true}},
  shara2e7:{slide:{in:"",attrs:["name","dir","hidden","size"]},
    shape:{in:"slide",attrs:["name","shape","line","dir","at","size","angle","fill","stroke"],text:true}},
  rosoom:{page:{in:"",attrs:["name","size"]},
    node:{in:"page",attrs:["shape","dir","at","size","angle","fill","stroke"],text:true},
    connector:{in:"page",attrs:["from","to","route","dir","stroke"],text:true}},
  // The pages are those of the signed revision. Notes stand beside it and never change it.
  wathaeq:{page:{in:"",attrs:["name","size"],fixed:true},
    highlight:{in:"page",attrs:["areas","color"],text:true},note:{in:"page",attrs:["at","color"],text:true},
    comment:{in:"page",attrs:["at"],text:true}},
};
const STYLES=Object.fromEntries(["font","size","bold","italic","underline","lang","bidi","rtl","cs","csFont","szCs","bCs","iCs","style"]
  .map(key=>[key,{expand:"after"}]).concat([["link",{expand:"none"}],["revision",{expand:"none"}]]));
const MARKS={bold:/^true$/,italic:/^true$/,underline:/^true$/,link:/^(https?:\/\/|mailto:)[^\s]{1,2000}$/};
const TREE="cid:root-nodes:Tree", THREADS="cid:root-review_threads:Map", SETTLED="cid:root-settled_cells:Map", TEXT=/^cid:root-text:([0-9a-f-]{36}):Text$/;
// What is about the document, and not on its pages: an earlier version does not bring it back.
const KEPT=[THREADS,SETTLED,"cid:root-doc_meta:Map"];
const WRITABLE=/^cid:(root-nodes:Tree|root-texts_registry:Map|root-text:[0-9a-f-]{36}:Text|\d+@\d+:Map)$/;

const encoder=new TextEncoder();
const size=text=>encoder.encode(text).length;
const need=(ok,code="invalid")=>{ if(!ok) throw Error(code); };
// Where a node stands among its siblings. The last move decides between two at one place.
const spot=(node,parent)=>{const last=node.getLastMoveId();return [parent?.id,node.fractionalIndex(),last?.counter,last?.peer].join("/");};
const pack=bytes=>btoa(String.fromCharCode(...bytes));
const unpack=text=>Uint8Array.from(atob(text),c=>c.charCodeAt(0));

/** The steps that turn one text into another, in whole characters and from the end to the
    start, so that each position is still true when its turn comes. Text that is in both stays
    untouched: what somebody else does to it meanwhile is kept. */
export function difference(before,after) {
  const a=[...before], b=[...after], most=Math.min(a.length,b.length);
  let pos=0, tail=0;
  while(pos<most && a[pos]===b[pos]) pos++;
  while(tail<most-pos && a[a.length-1-tail]===b[b.length-1-tail]) tail++;
  const from=a.slice(pos,a.length-tail), to=b.slice(pos,b.length-tail);
  if(!from.length && !to.length) return [];
  const whole=[{pos,remove:from.length,insert:to}];
  if(!from.length || !to.length || from.length+to.length>4000) return whole;
  // Myers: how far down each diagonal d steps lead. Texts that differ a lot are replaced.
  const rows=[], reach=new Map([[1,0]]);
  for(let d=0;;d++) {
    if(d>100) return whole;
    rows.push(new Map(reach));
    let end=false;
    for(let k=-d;k<=d && !end;k+=2) {
      let x=k===-d || k!==d && reach.get(k-1)<reach.get(k+1)?reach.get(k+1):reach.get(k-1)+1;
      while(x<from.length && x-k<to.length && from[x]===to[x-k]) x++;
      reach.set(k,x);
      end=x>=from.length && x-k>=to.length;
    }
    if(end) break;
  }
  const steps=[];
  for(let d=rows.length-1,x=from.length,y=to.length;d>0;d--) {
    const row=rows[d], k=x-y, down=k===-d || k!==d && row.get(k-1)<row.get(k+1);
    const px=row.get(down?k+1:k-1), py=px-(down?k+1:k-1);
    const last=steps.at(-1), at=pos+px;
    // Steps that touch are one step.
    const joins=last && at+(down?0:1)===last.pos && (down?py+1:py)===last.y;
    if(joins){ last.pos=at; last.y=py; down?last.insert.unshift(to[py]):last.remove++; }
    else steps.push({pos:at,y:py,remove:down?0:1,insert:down?[to[py]]:[]});
    x=px; y=py;
  }
  return steps.map(({pos,remove,insert})=>({pos,remove,insert}));
}

/** The document as a screen shows it, kept up to date with patches. */
export class Outline {
  constructor(app,revision){ this.app=app; this.revision=revision; this.nodes=new Map(); this.children=new Map([["",[]]]); }
  get(id){ return this.nodes.get(id); }
  list() {
    const out=[];
    const walk=parent=>{for(const id of this.children.get(parent)??[]){out.push(this.nodes.get(id));walk(id);}};
    walk("");
    return out;
  }
  /** Everything, as one patch for a screen that has nothing yet. */
  whole() {
    const last=new Map();
    return {removed:[],upserts:this.list().map(node=>{
      const parent=node.parent??"", after=last.get(parent)??null;
      last.set(parent,node.id);
      return {...node,after};
    })};
  }
  /** What a screen that shows `old` has to change to show this. */
  since(old) {
    const places=new Map(old.whole().upserts.map(node=>[node.id,node])), upserts=[];
    for(const node of this.whole().upserts) {
      const was=places.get(node.id);
      if(!was){ upserts.push(node); continue; }
      const patch={id:node.id}, attrs={};
      if((was.parent??null)!==(node.parent??null) || was.after!==node.after) Object.assign(patch,{parent:node.parent??null,after:node.after});
      if(was.text!==node.text || JSON.stringify(was.runs)!==JSON.stringify(node.runs)) Object.assign(patch,{text:node.text,...node.runs && {runs:node.runs}});
      for(const key of new Set([...Object.keys(was.attrs),...Object.keys(node.attrs)])) if(was.attrs[key]!==node.attrs[key]) attrs[key]=node.attrs[key]??null;
      if(Object.keys(attrs).length) patch.attrs=attrs;
      if(Object.keys(patch).length>1) upserts.push(patch);
    }
    return {upserts,removed:[...places.keys()].filter(id=>!this.nodes.has(id))};
  }
  detach(id) {
    const list=this.children.get(this.nodes.get(id)?.parent??"");
    const at=this.nodes.has(id)?list?.indexOf(id)??-1:-1;
    if(at>=0) list.splice(at,1);
  }
  apply({upserts,removed}) {
    const drop=id=>{for(const child of this.children.get(id)??[]) drop(child);this.children.delete(id);this.nodes.delete(id);};
    for(const id of removed) if(this.nodes.has(id)){this.detach(id);drop(id);}
    // Whatever moved leaves its old place first. Then each goes behind the one before it.
    for(const {id,after} of upserts) if(after!==undefined) this.detach(id);
    for(const {after,attrs,...patch} of upserts) {
      const node={...this.nodes.get(patch.id)??{attrs:{}},...patch};
      if("text" in patch && !patch.runs) delete node.runs;
      // In place: a sheet can have very many cells.
      for(const [key,value] of Object.entries(attrs??{})) if(value===null) delete node.attrs[key]; else node.attrs[key]=value;
      this.nodes.set(node.id,node);
      if(after===undefined) continue;
      const parent=node.parent??"";
      if(!this.children.has(parent)) this.children.set(parent,[]);
      const list=this.children.get(parent);
      if(after && list.at(-1)===after) list.push(node.id); else list.splice(after?list.indexOf(after)+1:0,0,node.id);
    }
  }
}

/** What nodes look like, whatever order their attributes were written in. */
const looks=nodes=>JSON.stringify(nodes.map(({attrs,...node})=>[Object.entries(node).sort(),Object.entries(attrs).sort()]));

export class Model {
  constructor(loro,{id,peer,bytes,doc=new loro.LoroDoc()}) {
    Object.assign(this,{loro,id,peer,known:new Map(),spots:new Map(),places:new Map(),names:new Map(),weights:new Map(),filled:new Map()});
    this.cells=0;
    this.bytes=0;
    this.doc=doc;
    doc.setPeerId(String(peer));
    doc.configTextStyle(STYLES);
    this.tree=doc.getTree("nodes");
    this.tree.enableFractionalIndex(0);
    if(bytes) need(!doc.import(bytes).pending,"corrupt_checkpoint");
    const meta=doc.getMap("doc_meta");
    this.app=meta.get("app");
    this.revision=meta.get("revision");
    this.outline=new Outline(this.app,this.revision);
    // What an edit or an import changed, told right after it.
    this.events=[];
    doc.subscribe(({events})=>this.events.push(...events));
    this.accept(this.all());
  }
  /** The first version of a shared document, from what the application has open. */
  static async create(loro,id,{app,nodes,revision}) {
    need(Object.hasOwn(KINDS,app) && Array.isArray(nodes) && nodes.length>0 && nodes.length<=LIMITS.nodes);
    need(revision===undefined || /^[0-9a-f]{64}$/.test(revision));
    const digest=new Uint8Array(await crypto.subtle.digest("SHA-256",encoder.encode(JSON.stringify({app,nodes,revision}))));
    const ids=new Map();
    for(const node of nodes) {
      need(node && typeof node.ref==="string" && node.ref && !ids.has(node.ref));
      ids.set(node.ref,"");
    }
    for(let i=0;i<nodes.length;i+=1000) await Promise.all(nodes.slice(i,i+1000).map(async({ref})=>{ ids.set(ref,await entityId(id,digest,ref)); }));
    const doc=new loro.LoroDoc();
    doc.setPeerId(String(GENESIS_PEER));
    doc.configTextStyle(STYLES);
    const tree=doc.getTree("nodes"), places=new Map(), registry=doc.getMap("texts_registry");
    tree.enableFractionalIndex(0);
    doc.getMap("doc_meta").set("app",app);
    if(revision) doc.getMap("doc_meta").set("revision",revision);
    for(const {ref,parent,kind,attrs={},text,runs,...rest} of nodes) {
      need(!Object.keys(rest).length && (parent===undefined || places.has(parent)) && attrs && typeof attrs==="object");
      need(text===undefined || typeof text==="string");
      const node=tree.createNode(places.get(parent)), data=node.data;
      places.set(ref,node.id);
      data.set("entity_id",ids.get(ref));
      data.set("node_kind",String(kind));
      for(const [key,value] of Object.entries({...attrs,ref})) {
        need(typeof value==="string");
        data.set("attr:"+key,(key==="from"||key==="to") && ids.get(value) || value);
      }
      if(text) {
        registry.set(ids.get(ref),true);
        const words=doc.getText("text:"+ids.get(ref));
        words.insert(0,text);
        let at=0;
        for(const part of runs??[]) {
          need(part && typeof part.text==="string" && part.marks && typeof part.marks==="object");
          const range={start:at,end:at+=part.text.length};
          need(range.end>range.start && range.end<=text.length);
          for(const [key,value] of Object.entries(part.marks)){ need(Object.hasOwn(MARKS,key)); words.mark(range,key,value); }
        }
      }
      // Loro looks through all that is not committed yet.
      if(places.size%20===0) doc.commit();
    }
    doc.commit();
    const model=new Model(loro,{id,peer:GENESIS_PEER,doc});
    model.check({upserts:model.list().map(node=>({...node,fresh:true,parent:node.parent??null,after:null})),removed:[],texts:[]},true);
    return model;
  }
  /** The names of nodes that are not on the screen as well: nobody may use one again. */
  learn() {
    this.learned=true;
    for(const node of this.tree.getNodes({withDeleted:true})) {
      if(this.names.has(node.id)) continue;
      const id=node.data.get("entity_id");
      if(!this.known.has(id)) this.known.set(id,node.id);
    }
  }
  get(id){ return this.outline.get(id); }
  list(){ return this.outline.list(); }
  snapshot(){ return this.doc.export({mode:"snapshot"}); }
  stamp() {
    return {codec:CODEC,schema:SCHEMA_VERSION,epoch:EPOCH,vector:this.doc.oplogVersion().encode(),
      frontier:this.loro.encodeFrontiers(this.doc.oplogFrontiers())};
  }

  /** Everything there is, for a screen that has nothing. From node to node: to look one up by its
      id Loro goes through all of them, and as JSON the tree takes several times as long. */
  all() {
    const upserts=[], registry=new Set(this.doc.getMap("texts_registry").keys());
    const walk=(nodes,above,parent)=>{
      let after=null;
      for(const node of nodes) {
        const meta=Object.fromEntries(node.data.entries()), children=node.children(), id=meta.entity_id, attrs={};
        for(const [key,value] of Object.entries(meta)) if(key.startsWith("attr:")) attrs[key.slice(5)]=value;
        upserts.push({tid:node.id,place:spot(node,above),fresh:true,id,parent,after,kind:meta.node_kind,attrs});
        after=id;
        if(children) walk(children,node,id);
      }
    };
    walk(this.tree.roots(),null,null);
    // The texts come after all nodes and in the order they are stored in, by name: to go back and
    // forth, Loro unpacks the same blocks again and again.
    for(const node of [...upserts].sort((a,b)=>a.id<b.id?-1:1)) Object.assign(node,registry.has(node.id)?this.words(node.id):{text:""});
    return {upserts,removed:[]};
  }
  /** What is different on the screen since the last time: only what is there now, and nothing
      that was. It follows the events, because to compare two versions Loro reads all of them. */
  changes() {
    const placed=new Set();
    const attrs=new Map(), texts=new Set(), gone=[];
    let threads=false, metadata=false, settled=false;
    for(const {target:cid,diff:{diff,updated}} of this.events.splice(0)) {
      if(cid===TREE) {
        for(const item of diff) item.action==="delete"?gone.push(item.target):placed.add(item.target);
      } else if(cid===THREADS) threads=true;
      else if(cid===SETTLED) settled=true;
      else if(TEXT.test(cid)) texts.add(TEXT.exec(cid)[1]);
      else if(/^cid:\d+@\d+:Map$/.test(cid)) attrs.set(cid.slice(4,-4),{...attrs.get(cid.slice(4,-4)),...updated});
      else if(cid==="cid:root-doc_meta:Map") metadata=true;
    }
    // Where two versions meet, Loro also names nodes that are still where they were. One that
    // went into something deleted is gone as well.
    const removed=[...new Set([...gone,...placed])].filter(tid=>this.tree.isNodeDeleted(tid)).map(tid=>this.names.get(tid)).filter(Boolean);
    const upserts=[], done=new Set();
    // One by one Loro looks each up among all.
    const many=placed.size>30 && new Map(this.tree.getNodes({withDeleted:false}).map(node=>[node.id,node]));
    const node=tid=>many?many.get(tid):this.tree.getNodeByID(tid);
    // Siblings in the order they have now, so that each finds the one before it in place.
    const families=new Map();
    for(const tid of placed) {
      if(this.tree.isNodeDeleted(tid)) continue;
      const parent=node(tid).parent();
      if(this.spots.get(this.names.get(tid))===spot(node(tid),parent)){ placed.delete(tid); continue; }
      if(!families.has(parent?.id)) families.set(parent?.id,{parent,moved:[]});
      families.get(parent?.id).moved.push(node(tid));
    }
    // The others keep their order, so each one that moved can go straight to its number.
    const leaving=new Set([...removed,...[...placed].map(tid=>this.names.get(tid))]);
    const visit=({parent,moved,ordered=false})=>{
      const above=parent?.data.get("entity_id")??null;
      const order=(this.outline.children.get(above??"")??[]).filter(id=>!leaving.has(id));
      // To ask for one number takes Loro longer the more siblings there are.
      const numbers=!ordered && moved.length>8 && new Map((parent?parent.children()??[]:this.tree.roots()).map((child,i)=>[child.id,i]));
      for(const {child,index} of moved.map((child,i)=>({child,index:ordered?i:numbers?numbers.get(child.id):child.index()})).sort((a,b)=>a.index-b.index)) {
        if(done.has(child.id)) continue;
        done.add(child.id);
        const fresh=!this.names.has(child.id), id=this.names.get(child.id)??child.data.get("entity_id");
        order.splice(index,0,id);
        upserts.push({tid:child.id,place:spot(child,parent),fresh,id,parent:above,after:index?order[index-1]:null,
          ...fresh?{kind:child.data.get("node_kind"),...this.look(child),...this.words(id)}:{}});
        if(fresh) { attrs.delete(child.id); texts.delete(id); }
        // What comes back brings along what is in it.
        const inside=fresh?child.children()??[]:families.get(child.id)?.moved;
        families.delete(child.id);
        if(inside) visit({parent:child,moved:inside,ordered:fresh});
      }
    };
    // From the top down: a new slide comes before the shapes on it.
    const depth=({parent})=>{let n=0;for(let p=parent;p;p=p.parent()) n++;return n;};
    for(const family of [...families.values()].sort((a,b)=>depth(a)-depth(b))) visit(family);
    const patches=new Map();
    const patch=id=>patches.get(id)??patches.set(id,{id}).get(id);
    for(const [tid,updated] of attrs) {
      const id=this.names.get(tid);
      if(!id || this.tree.isNodeDeleted(tid)) continue;
      const known=this.get(id), fixed={entity_id:id,node_kind:known.kind};
      for(const [key,value] of Object.entries(updated)) {
        if(!key.startsWith("attr:")) { if(fixed[key]!==value) patch(id).reserved=true; }
        else if((known.attrs[key.slice(5)]??null)!==(value??null)) (patch(id).attrs??={})[key.slice(5)]=value??null;
      }
    }
    for(const id of texts) if(this.places.has(id) && !removed.includes(id)) Object.assign(patch(id),this.words(id));
    const moved=new Map(upserts.map(u=>[u.id,u]));
    for(const [id,entry] of patches) moved.has(id)?Object.assign(moved.get(id),entry):upserts.push(entry);
    return {upserts,removed,threads,metadata,texts,settled};
  }
  look(node) {
    const attrs={};
    for(const [key,value] of node.data.entries()) if(key.startsWith("attr:")) attrs[key.slice(5)]=value;
    return {attrs};
  }
  words(id) {
    const held=this.doc.getText("text:"+id), delta=held.toDelta(); held.free();
    const text=delta.map(part=>part.insert).join("");
    return {text,...delta.some(part=>part.attributes) && {runs:delta.map(({insert,attributes})=>
      ({text:insert,...attributes && Object.keys(attributes).length && {marks:attributes}}))}};
  }

  /** Whether changes keep the document in the shape of its application. */
  check({upserts,removed,threads,metadata,texts},first=false) {
    const kinds=KINDS[this.app];
    const ok=value=>need(value,"protected");
    const fixed=id=>!first && kinds[this.get(id)?.kind]?.fixed;
    ok(!threads && !metadata && !removed.some(fixed));
    // Something added to a slide that was deleted meanwhile is there, but never on a screen.
    if([...texts].some(id=>!this.known.has(id)) || !this.learned && !first && upserts.some(u=>u.fresh)) this.learn();
    for(const id of texts) ok(this.known.has(id));
    const fresh=new Map(upserts.filter(u=>u.fresh).map(u=>[u.id,u]));
    for(const u of upserts) {
      ok(!u.reserved && isUuid(u.id));
      const kind=u.kind??this.get(u.id)?.kind;
      const rule=Object.hasOwn(kinds,kind) && kinds[kind];
      ok(rule && !(fixed(u.id) || !first && u.fresh && rule.fixed));
      // A name stays with its first node. That one can come back: a move may undo a deletion.
      if(u.fresh) ok(first || (this.known.get(u.id)??u.tid)===u.tid);
      if(u.after!==undefined) ok((u.parent===null?"":(fresh.get(u.parent)??this.get(u.parent))?.kind)===rule.in);
      ok(!u.text || rule.text);
      for(const {marks} of u.runs??[]) for(const [key,value] of Object.entries(marks??{}))
        ok(Object.hasOwn(MARKS,key) && typeof value==="string" && MARKS[key].test(value));
      for(const [key,value] of Object.entries(u.attrs??{})) {
        if(value===null) continue;
        ok(typeof value==="string" && (key==="ref" || rule.attrs.includes(key) ? ATTRS[key].test(value)
          : rule.cells && CELL.test(key) && size(value)<=CELL_BYTES));
      }
    }
  }
  /** Take changes in, for the screen and for the limits. */
  accept(changes) {
    for(const id of changes.removed) {
      const forget=id=>{
        for(const child of this.outline.children.get(id)??[]) forget(child);
        this.names.delete(this.places.get(id));
        this.places.delete(id);
        this.spots.delete(id);
        this.bytes-=this.weights.get(id)??0;
        this.cells-=this.filled.get(id)??0;
        this.weights.delete(id);
        this.filled.delete(id);
      };
      forget(id);
    }
    const upserts=changes.upserts.map(({tid,place,fresh,reserved,...patch})=>{
      if(fresh){ this.places.set(patch.id,tid); this.names.set(tid,patch.id); this.known.set(patch.id,tid); }
      if(tid) this.spots.set(patch.id,place);
      return patch;
    });
    for(const {id,text,attrs} of upserts) {
      const was=this.weights.has(id)?this.get(id):{text:"",attrs:{}};
      let more=text===undefined?0:size(text)-size(was.text), cells=0;
      for(const [key,value] of Object.entries(attrs??{})) {
        const old=was.attrs[key];
        more+=size(value??"")-size(old??"");
        if(CELL.test(key)) cells+=(value===null?0:1)-(old===undefined?0:1);
      }
      this.bytes+=more;
      this.cells+=cells;
      this.weights.set(id,(this.weights.get(id)??0)+more);
      this.filled.set(id,(this.filled.get(id)??0)+cells);
    }
    this.outline.apply({upserts,removed:changes.removed});
    return {upserts,removed:changes.removed,threads:changes.threads,...changes.settled && {settled:true}};
  }
  /** An update that the room has accepted already. */
  take(update) {
    need(!this.doc.import(update).pending,"need_base");
    return this.accept(this.changes());
  }
  /** An update of a person, before anybody else gets it. After a refusal this model is spoiled:
      Loro cannot take an import back, so the room reads the document again. `conflicts` tells
      which cells somebody else wrote at the same time, with the value that is not there now. It
      is not in the patch, because readers get that. */
  admit(update,peer,counter) {
    const before=this.doc.frontiers();
    const {success,pending}=this.doc.import(update);
    need(!pending,"need_base");
    need(success.size>0,"duplicate_conflict");
    need(success.size===1 && success.has(String(peer)),"foreign_client_id");
    const {start,end}=success.get(String(peer));
    need(counter===undefined || start===counter,"duplicate_conflict");
    for(const cid of this.doc.getChangedContainersIn({peer:String(peer),counter:start},end-start)) need(WRITABLE.test(cid),"protected");
    const changes=this.changes();
    this.check(changes);
    this.conflicts=this.overwritten(before,String(peer),start,end-start);
    const out=this.accept(changes);
    need(!this.full,"budget_exceeded");
    return out;
  }
  /** A cell has one writer at a time: Loro keeps the value with the later time, and the other one
      leaves no trace on any screen. Asked between an import and `accept`, while the outline still
      has the values from before. */
  overwritten(before,peer,start,length) {
    if(!this.grid) return [];
    // One update can hold several changes, and each says what its writer had seen by then: `deps`,
    // which is their own last operation where the update begins inside a change. Only the last
    // write of a cell counts, because the writer replaced the others.
    const mine=new Map();
    for(const change of this.doc.exportJsonInIdSpan({peer,counter:start,length})) {
      const seen=change.deps.map(id=>{ const [counter,peer]=id.split("@"); return {peer,counter:Number(counter)}; });
      for(const write of cellWrites(change)) mine.set(write.name,{...write,seen});
    }
    const cids=new Set([...mine.values()].map(({cid})=>cid)), conflicts=[];
    for(const {name,cid,key,value,lamport,seen} of mine.values()) {
      const theirs=this.meanwhile(seen,before,cids).get(name);
      const tid=cid.slice(4,-4), target=this.names.get(tid), cell=key.slice(5);
      if(!theirs || !target || this.tree.isNodeDeleted(tid)) continue;
      const was=this.get(target).attrs[cell], now=this.tree.getNodeByID(tid).data.get(key);
      // What stood there can also be something that the writer had seen and replaced.
      if(now===value && theirs.value!==was) continue;
      const lost=now!==value?value:was;
      // Somebody who emptied a cell hears of it only if nothing but the numbers of two writers from before
      // `MODEST` decided, one of which may be what puts a value right. Then `lost` is empty.
      const chance=theirs.lamport===lamport && Number(peer)<MODEST && Number(theirs.peer)<MODEST;
      if(lost!==now && (typeof lost==="string" || chance)) conflicts.push({target,cell,lost:lost??"",kept:now??null});
    }
    return conflicts;
  }
  /** The last write of each cell between what somebody had seen and `before`. It follows the
      operations and not the values: a cell that was changed and changed back was written as well.
      Somebody who was away sends one update after the other, all with the same answer. */
  meanwhile(seen,before,cids) {
    const key=JSON.stringify([seen,before,[...cids]]);
    if(this.asked?.key===key) return this.asked.writes;
    const spans=this.doc.findIdSpansBetween(seen,before).forward;
    const same=JSON.stringify([spans,[...cids]]);
    if(this.asked?.same===same) return this.asked.writes;
    const writes=new Map();
    for(const {peer,counter,length} of spans) {
      if(!this.doc.getChangedContainersIn({peer,counter},length).some(cid=>cids.has(cid))) continue;
      for(const change of this.doc.exportJsonInIdSpan({peer,counter,length})) for(const write of cellWrites(change)) {
        // The order of Loro: the later time, and of two equal ones the higher number of the writer.
        const old=writes.get(write.name), later=old && (write.lamport-old.lamport || (BigInt(peer)>BigInt(old.peer)?1:-1));
        if(!old || later>0) writes.set(write.name,{...write,peer});
      }
    }
    this.asked={key,same,writes};
    return writes;
  }
  /** For each of these cells, the operation that what stands there came with, also when that
      emptied it. A formula that was changed and changed back came with the last change. */
  wrote(cells) {
    const wanted=new Map(), found=new Map(), names=[];
    for(const {target,cell} of cells) {
      const {data}=this.tree.getNodeByID(this.places.get(target)), peer=data.getLastEditor("attr:"+cell);
      names.push(data.id+" attr:"+cell);
      if(peer===undefined) continue;
      if(!wanted.has(peer)) wanted.set(peer,new Set());
      wanted.get(peer).add(names.at(-1));
    }
    // Somebody's last write of a cell is what stands there if they are the last who wrote it.
    for(const [peer,left] of wanted) for(let end=this.doc.oplogVersion().get(peer);end>0 && left.size;) {
      const counter=Math.max(0,end-1024), last=new Map();
      for(const change of this.doc.exportJsonInIdSpan({peer,counter,length:end-counter})) for(const write of cellWrites(change))
        if(left.has(write.name)) last.set(write.name,Math.max(write.counter,last.get(write.name)??0));
      for(const [name,counter] of last){ left.delete(name); found.set(name,{peer:Number(peer),counter}); }
      end=counter;
    }
    return names.map(name=>found.get(name)??null);
  }
  /** If a cell has its value from one of these operations, what would stand there without them: `value` is
      null if nothing would, and `by` is the operation that it has its value from now. Nothing if somebody else's write stands there, or there is no such cell any
      more. Each of `spans` is a writer, the number of the first operation and that after the last one. What is in
      `aside` counts as if it was never written. */
  without({target,cell},spans,aside=[]) {
    const tid=this.places.get(target);
    if(!tid) return;
    const cid=this.tree.getNodeByID(tid).data.id, name=cid+" attr:"+cell;
    const later=(one,other)=>!other || (one.lamport-other.lamport || (BigInt(one.peer)>BigInt(other.peer)?1:-1))>0;
    let last, rest;
    const among=(list,peer,{counter})=>list.some(([by,from,to])=>String(by)===peer && counter>=from && counter<to);
    for(const [peer,end] of this.doc.oplogVersion().toJSON()) for(let counter=0;counter<end;counter+=1024) {
      const length=Math.min(1024,end-counter);
      if(!this.doc.getChangedContainersIn({peer,counter},length).includes(cid)) continue;
      for(const change of this.doc.exportJsonInIdSpan({peer,counter,length})) for(const write of cellWrites(change)) {
        if(write.name!==name || among(aside,peer,write)) continue;
        const one={...write,peer,out:among(spans,peer,write)};
        if(later(one,last)) last=one;
        if(!one.out && later(one,rest)) rest=one;
      }
    }
    if(last?.out) return {value:rest?.value??null,by:[last.peer,last.counter]};
  }
  /** Whether anybody wrote this cell after that place in the history, also if it does not show. */
  rewritten(from,{target,cell}) {
    const cid=this.tree.getNodeByID(this.places.get(target)).data.id;
    return this.meanwhile(from,this.doc.frontiers(),new Set([cid])).has(cid+" attr:"+cell);
  }
  /** Whether it has cells, which several people can write at once. */
  get grid(){ return Object.values(KINDS[this.app]).some(rule=>rule.cells); }
  get full(){ return this.places.size>LIMITS.nodes || this.cells>LIMITS.cells || this.bytes>LIMITS.bytes; }

  /** The room refuses what is too much or has a wrong value, and this copy could not take it
      back. So it is refused here, before it is written. */
  allow(intents) {
    const kinds=KINDS[this.app], made=new Map();
    let nodes=0, cells=0, bytes=0;
    const value=(kind,key,text)=>need(typeof text==="string" && (key==="ref" || kinds[kind]?.attrs.includes(key)?ATTRS[key].test(text)
      :kinds[kind]?.cells && CELL.test(key) && size(text)<=CELL_BYTES));
    for(const {kind,id,key,node_kind,attrs,text,...i} of intents) {
      if(kind==="create_node") {
        need(Object.hasOwn(kinds,node_kind) && !kinds[node_kind].fixed);
        made.set(id,node_kind);
        nodes++;
        for(const [name,words] of Object.entries(attrs)){ value(node_kind,name,words); bytes+=size(words); }
      } else if(kind==="set_attr" && i.value!==null) {
        value(this.get(id)?.kind??made.get(id),key,i.value);
        // What is there already takes no more room when it is written once more: see `set`.
        if(this.get(id)?.attrs[key]!==i.value) bytes+=size(i.value);
        if(CELL.test(key) && this.get(id)?.attrs[key]===undefined) cells++;
      } else if(kind==="text_insert") bytes+=size(text);
    }
    need((!nodes || this.places.size+nodes<=LIMITS.nodes) && (!cells || this.cells+cells<=LIMITS.cells) && (!bytes || this.bytes+bytes<=LIMITS.bytes),"budget_exceeded");
  }
  /** Write intents, in as many operations as they need to fit their frames. */
  run(intents) {
    this.allow(intents);
    const groups=[];
    let room=0;
    for(const intent of intents) {
      const cost=size(JSON.stringify(intent))+1;
      if(!groups.length || room<cost || groups.at(-1).length>=WIRE.max_expanded_ops){ groups.push([]); room=INTENT-64; }
      groups.at(-1).push(intent);
      room-=cost;
    }
    return groups.flatMap(group=>{
      const base=this.stamp(), before=this.doc.oplogVersion();
      for(const intent of group) this.write(intent);
      this.doc.commit();
      // A move to where it is already changes nothing, and nothing is sent.
      if(before.compare(this.doc.oplogVersion())===0) return [];
      const changes=this.accept(this.changes());
      return {base,counter:before.get(String(this.peer))??0,intent:encoder.encode(JSON.stringify(group.length===1?group[0]:{kind:"compound",intents:group})),
        update:this.doc.export({mode:"update",from:before}),changes};
    });
  }
  /** The same intents once more, in a document that lacks something of the one they were written in. Loro
      leaves out a value that is there already. Here it counts that somebody wrote it: see `set`. */
  again(intents) {
    const now=new Map();
    return this.run(intents.flatMap(intent=>{
      const {kind,id,key,value}=intent;
      if(kind!=="set_attr") return [intent];
      const name=id+" "+key, had=now.has(name)?now.get(name):this.get(id)?.attrs[key]??null;
      now.set(name,value);
      return value!==null && had===value?[{...intent,value:null},intent]:[intent];
    }));
  }
  /** Everything but the attributes: where the nodes stand, and their words. A change of these names places. */
  shape(){ return JSON.stringify(this.outline.whole().upserts.map(({attrs,...node})=>Object.entries(node).sort())); }
  // `apply_intent` of the Rust engine. A position counts characters, never halves of one.
  write(i) {
    const node=id=>{ const tid=this.places.get(id)??this.made?.get(id); need(tid); return tid; };
    const text=()=>this.doc.getText("text:"+i.target);
    const at=pos=>{ const units=text().convertPos(pos,"unicode","utf16"); need(units!==undefined); return units; };
    if(i.kind==="create_node") {
      const made=this.tree.createNode(i.parent?node(i.parent):undefined,i.index??undefined);
      (this.made??=new Map()).set(i.id,made.id);
      made.data.set("entity_id",i.id);
      made.data.set("node_kind",i.node_kind);
      for(const [key,value] of Object.entries(i.attrs)) made.data.set("attr:"+key,value);
    } else if(i.kind==="move_node") this.tree.move(node(i.id),i.new_parent?node(i.new_parent):undefined,i.index??undefined);
    else if(i.kind==="delete_node") this.tree.delete(node(i.id));
    else if(i.kind==="set_attr") {
      const data=this.tree.getNodeByID(node(i.id)).data;
      i.value===null?data.delete("attr:"+i.key):data.set("attr:"+i.key,i.value);
    } else if(i.kind==="text_insert") {
      const registry=this.doc.getMap("texts_registry");
      if(!registry.get(i.target)) registry.set(i.target,true);
      text().insert(at(i.pos),i.text);
    } else if(i.kind==="text_delete"){ const start=at(i.pos); text().delete(start,at(i.pos+i.len)-start); }
    else if(i.kind==="text_mark") text().mark({start:at(i.start),end:at(i.end)},i.key,i.value);
    else if(i.kind==="text_unmark") text().unmark({start:at(i.start),end:at(i.end)},i.key);
    else need(false);
  }
  typed(target,steps) {
    return steps.flatMap(({pos,remove,insert})=>{
      const out=remove?[{kind:"text_delete",target,pos,len:remove}]:[];
      for(let i=0;i<insert.length;i+=PIECE) out.push({kind:"text_insert",target,pos:pos+i,text:insert.slice(i,i+PIECE).join("")});
      return out;
    });
  }
  edit(id,value) {
    const node=this.get(id);
    need(node && KINDS[this.app][node.kind].text);
    return this.run(this.typed(id,difference(node.text,value)));
  }
  format(id,start,end,key,value) {
    need(this.get(id) && start<end && Object.hasOwn(MARKS,key));
    return this.run([value===false?{kind:"text_unmark",target:id,start,end,key}
      :{kind:"text_mark",target:id,start,end,key,value:String(value)}]);
  }
  /** With `anew` also what stands there already is written, so that the cell has it from this change
      and not from the one before. Loro leaves out a value that is there, but never an emptying. */
  set(id,attrs,anew=false) {
    const now=this.get(id)?.attrs;
    need(now);
    return this.run(Object.entries(attrs).flatMap(([key,value])=>{
      const write={kind:"set_attr",id,key,value};
      if((now[key]??null)!==value) return [write];
      return !anew?[]:value===null?[write]:[{...write,value:null},write];
    }));
  }
  place(parent,after) {
    const list=this.outline.children.get(parent??"")??[];
    // Behind one that is gone by now: at the end.
    return after===null?0:after===undefined || !list.includes(after)?list.length:list.indexOf(after)+1;
  }
  create(kind,{parent,after,attrs={},text="",id=crypto.randomUUID()}={}) {
    parent??=after?this.get(after)?.parent:null;
    const ops=this.run([{kind:"create_node",id,parent:parent??null,index:this.place(parent,after),node_kind:kind,attrs},
      ...this.typed(id,difference("",text))]);
    return {id,ops};
  }
  move(id,{after}) {
    const node=this.get(id), index=this.place(node.parent,after);
    const now=this.outline.children.get(node.parent??"").indexOf(id);
    return this.run([{kind:"move_node",id,new_parent:node.parent,index:index>now?index-1:index}]);
  }
  remove(id){ return this.get(id)?this.run([{kind:"delete_node",id}]):[]; }
  /** Put lines where a selection is. Each after the first begins a paragraph of its own, that
      looks like this one. */
  insert(id,start,end,lines) {
    const {kind,parent,attrs:{ref,...attrs},text}=this.get(id), value=[...text], at=this.place(parent,id), rest=value.slice(end).join("");
    const made=lines.slice(1).map(()=>crypto.randomUUID()), last=lines.length-1;
    return {id:made.at(-1)??id,ops:this.run([
      ...this.typed(id,difference(text,value.slice(0,start).join("")+lines[0]+(last?"":rest))),
      ...made.flatMap((id,i)=>[{kind:"create_node",id,parent:parent??null,index:at+i,node_kind:kind,attrs},
        ...this.typed(id,difference("",lines[i+1]+(i+1===last?rest:"")))])])};
  }
  split(id,pos){ return this.insert(id,pos,pos,["",""]); }
  /** Put the text of a paragraph at the end of the one before it. */
  join(id) {
    const node=this.get(id), list=this.outline.children.get(node.parent??""), before=this.get(list[list.indexOf(id)-1]);
    if(!before || before.kind!==node.kind) return [];
    return [...this.run(this.typed(before.id,[{pos:[...before.text].length,remove:0,insert:[...node.text]}])),...this.remove(id)];
  }

  // A place in a text is kept as the characters at its two ends, so it stays on its words.
  pin({target,start,end}) {
    const node=this.get(target);
    need(node && Number.isInteger(start) && Number.isInteger(end) && start>=0 && start<=end);
    if(KINDS[this.app][node.kind].cells){ need(start===end); return {target,cell:start}; }
    const text=this.doc.getText("text:"+target), last=[...node.text??""].length;
    need(end<=last);
    const cursor=(pos,side)=>pack(text.getCursor(text.convertPos(pos,"unicode","utf16"),side).encode());
    if(start===end) return {target,...start && {left:cursor(start-1,0)}};
    return {target,first:cursor(start,0),last:cursor(end-1,0)};
  }
  locate({target,left,first,last,cell}) {
    const node=this.get(target);
    if(!node) return {target,start:0,end:0,detached:true};
    if(cell!==undefined) return {target,start:cell,end:cell,detached:false};
    const text=this.doc.getText("text:"+target);
    const find=packed=>{
      const cursor=this.loro.Cursor.decode(unpack(packed));
      need(cursor.containerId()==="cid:root-text:"+target+":Text");
      const found=this.doc.getCursorPos(cursor);
      need(found);
      return {pos:text.convertPos(found.offset,"utf16","unicode"),gone:!!found.update};
    };
    if(left){ const {pos,gone}=find(left); return {target,start:gone?pos:pos+1,end:gone?pos:pos+1,detached:gone}; }
    if(!first) return {target,start:0,end:0,detached:false};
    const a=find(first), b=find(last);
    const start=a.pos, end=b.gone?b.pos:b.pos+1;
    return {target,start,end:Math.max(start,end),detached:end<=start};
  }
  /** The pin of a place that somebody saw in an earlier version of the text. */
  shift({target,start,end},from) {
    need(this.get(target) && Number.isInteger(start) && Number.isInteger(end) && start>=0 && start<=end);
    if(KINDS[this.app][this.get(target).kind].cells) return this.pin({target,start,end});
    const [,change]=this.doc.diff(from,this.doc.frontiers(),true).find(([cid])=>cid==="cid:root-text:"+target+":Text")??[];
    // Which characters of now were there then, by their old number.
    const text=[...this.get(target).text??""], old=new Map();
    let now=0, then=0;
    for(const {retain,insert,delete:cut} of change?.diff??[]) {
      if(insert!==undefined) now+=[...insert].length;
      else if(cut!==undefined) then+=this.scalars(from,target,then,cut);
      else for(let units=0;units<retain;now++,then++){ old.set(then,now); units+=text[now].length; }
    }
    for(;now<text.length;now++,then++) old.set(then,now);
    need(end<=then,"stale");
    const kept=[];
    for(let i=start;i<Math.max(end,start+1);i++) if(old.has(i)) kept.push(old.get(i));
    if(start===end) {
      if(!start) return this.pin({target,start:0,end:0});
      need(old.has(start-1),"stale");
      return this.pin({target,start:old.get(start-1)+1,end:old.get(start-1)+1});
    }
    need(kept.length,"stale");
    return this.pin({target,start:kept[0],end:kept.at(-1)+1});
  }
  scalars(from,target,then,units) {
    const text=this.doc.forkAt(from).getText("text:"+target).toString();
    let count=0;
    for(const c of [...text].slice(then)){ if(units<=0) break; units-=c.length; count++; }
    return count;
  }

  // ---- Earlier versions ----
  /** The place in the history before each of `later`: a writer, and the number of their first
      operation that is not to be there. */
  past(later) {
    const seen=this.doc.oplogVersion().toJSON();
    for(const {peer,counter} of later) if(counter<(seen.get(String(peer))??0)) counter>0?seen.set(String(peer),counter):seen.delete(String(peer));
    return this.doc.vvToFrontiers(new this.loro.VersionVector(seen));
  }
  /** What was on the page at such a place. This copy stays where it is. */
  at(frontiers) {
    const then=new Model(this.loro,{id:this.id,peer:GENESIS_PEER,doc:this.doc.forkAt(frontiers)});
    return then.outline.whole().upserts;
  }
  /** Make the page look as it did, with new operations. Comments stay, and so does the history. */
  back(frontiers) {
    // The same words can come from other operations. Then there is nothing to bring back.
    if(looks(this.at(frontiers))===looks(this.outline.whole().upserts)) return null;
    const before=this.doc.oplogVersion(), diff=this.doc.diff(this.doc.frontiers(),frontiers,false).filter(([cid])=>!KEPT.includes(cid));
    // The room has the lowest number of all. So at the same time as anybody else it would lose. This takes
    // the first moment: what follows is later than all that was made right behind what is here now.
    this.doc.getMap("settled_cells").set("",before.get(String(GENESIS_PEER))??0);
    this.doc.commit();
    this.changes();
    this.doc.applyDiff(diff);
    this.doc.commit();
    const patch=this.accept(this.changes());
    return {patch,update:this.doc.export({mode:"update",from:before})};
  }
  /** That somebody looked at a conflict and kept the cell as it is, only so that everybody hears.
      With a `value`, that is what stands in the cell now, and it has it from this change. */
  settle(id,{target,cell,value}) {
    const before=this.doc.oplogVersion();
    // First, so that the cell is later than all that was made right behind what is here now: see `back`.
    this.doc.getMap("settled_cells").set(target+" "+cell,id);
    this.doc.commit();
    this.changes();
    const upserts=value===undefined?[]:this.set(target,{[cell]:value},true).flatMap(op=>op.changes.upserts);
    return {patch:{upserts,removed:[]},update:this.doc.export({mode:"update",from:before})};
  }

  /** Comments are written by the room alone, in the name of whoever is signed in. */
  review({kind,id,text,anchor,suggestion,thread,resolved,accepted},actor) {
    const map=this.doc.getMap("review_threads");
    const words=value=>typeof value==="string" && !!value.trim() && value.length<=LIMITS.note;
    let entry;
    if(kind==="comment") {
      need(words(text) && anchor && (suggestion===undefined || typeof suggestion==="string" && suggestion.length<=LIMITS.note));
      need(!this.locate(anchor).detached && !map.get(id) && map.size<LIMITS.nodes);
      entry={id,n:map.size,actor,text,anchor,suggestion,resolved:false,replies:[]};
    } else {
      const raw=map.get(String(thread));
      need(raw);
      entry=JSON.parse(raw);
      if(kind==="reply"){ need(words(text) && entry.replies.length<500); entry.replies.push({id,actor,text}); }
      else {
        need(kind==="resolve" && typeof resolved==="boolean" && (accepted===undefined || accepted===true));
        entry.resolved=resolved;
        if(accepted) entry.accepted=true; else delete entry.accepted;
      }
    }
    const before=this.doc.oplogVersion();
    map.set(entry.id,JSON.stringify(entry));
    this.doc.commit();
    this.changes();
    return this.doc.export({mode:"update",from:before});
  }
  /** The thread as the room wrote it with this operation of its own. Nothing if that was something else. */
  reviewed(counter) {
    for(const {ops} of this.doc.exportJsonInIdSpan({peer:String(GENESIS_PEER),counter,length:1}))
      for(const {container,content} of ops) if(container===THREADS && typeof content.value==="string") return JSON.parse(content.value);
  }
  thread(id){ const raw=this.doc.getMap("review_threads").get(String(id)); return raw && JSON.parse(raw); }
  threads() {
    const map=this.doc.getMap("review_threads");
    return map.values().map(raw=>{
      const {anchor,...thread}=JSON.parse(raw);
      const {detached,...place}=this.locate(anchor);
      return {...thread,anchor:place,detached};
    }).sort((a,b)=>a.n-b.n);
  }
}
