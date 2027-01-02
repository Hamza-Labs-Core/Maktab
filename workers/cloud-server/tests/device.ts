// The journal as it is on a device, for tests without a browser: the code of `live-journal.mjs` itself, with its
// transactions, its encryption and the copy that the server keeps. Only the database under it is replaced, by a
// small one in memory, and `fetch` leads to the room of the test. Opening a journal again is another visit:
// nothing of the tab before is left but what is in the database.
import { projectionJournal, provision } from "../../../crates/maktab-web/js/live-journal.mjs";
import { origin, type Net } from "./harness.ts";

const turn=()=>new Promise<void>(next=>{ setImmediate(next); });
const named=(key:any)=>typeof key+JSON.stringify(key);
const order=(a:any,b:any)=>typeof a==="number" && typeof b==="number"?a-b:named(a)<named(b)?-1:1;
// Whether a key survives a clone is a matter of the engine, and no test is about that.
const copied=(store:string,value:any)=>store==="devices"?value:structuredClone(value);

class Table {
  name:string; path:string[]|undefined; counts:boolean; next=1; rows=new Map<string,{key:any,value:any}>();
  constructor(name:string,{keyPath,autoIncrement=false}:any={}){ this.name=name; this.path=keyPath; this.counts=autoIncrement; }
  all(name?:string){ return [...this.rows.values()].filter(({value})=>name===undefined || value.name===name).sort((a,b)=>order(a.key,b.key)); }
}

/** One after the other, in the order in which they were opened. It ends once nothing is asked any more, and
    after an error nothing of it has happened. */
class Transaction {
  oncomplete:any; onabort:any; onerror:any; error:any=null; state="open";
  device:Device; names:string[]; writes:boolean; asked:{request:any,answer:()=>any}[]=[];
  constructor(device:Device,names:string[],mode:string){ this.device=device; this.names=names; this.writes=mode==="readwrite"; }
  objectStore(name:string){ if(!this.names.includes(name)) throw new DOMException(name,"NotFoundError"); return new Store(this,this.device.tables.get(name)!); }
  ask(answer:()=>any,request:any={result:undefined,error:null}) {
    if(this.state!=="open") throw new DOMException("over","TransactionInactiveError");
    this.asked.push({request,answer});
    return request;
  }
  abort(){ if(this.state==="open") this.state="aborted"; }
  async run() {
    const before=this.names.map(name=>this.device.tables.get(name)!).map(table=>({table,rows:new Map(table.rows)}));
    for(;;) {
      await turn();
      const next=this.state==="open"?this.asked.shift():undefined;
      if(!next) break;
      try { next.request.result=next.answer(); }
      catch(error) {
        this.error=next.request.error=error;
        let handled=false;
        next.request.onerror?.({target:next.request,preventDefault(){ handled=true; },stopPropagation(){}});
        // Then the rest of it goes on, as in a browser.
        if(handled) { this.error=null; continue; }
        this.state="aborted";
        break;
      }
      next.request.onsuccess?.({target:next.request});
    }
    if(this.state==="open") { this.state="done"; this.oncomplete?.({}); return; }
    for(const {table,rows} of before) table.rows=rows;
    this.onabort?.({});
  }
}
class Store {
  transaction:Transaction; table:Table;
  constructor(transaction:Transaction,table:Table){ this.transaction=transaction; this.table=table; }
  write(value:any,key:any,fresh:boolean) {
    const {table,transaction}=this, kept=copied(table.name,value);
    if(!transaction.writes) throw new DOMException("read only","ReadOnlyError");
    return transaction.ask(()=>{
      if(transaction.device.full || transaction.device.breaks?.(table.name,kept)) throw new DOMException("full","QuotaExceededError");
      const at=table.path?table.path.map(part=>kept[part]):key??(table.counts?table.next++:undefined), id=named(at);
      if(at===undefined) throw new DOMException("no key","DataError");
      if(fresh && table.rows.has(id)) throw new DOMException("there","ConstraintError");
      table.rows.set(id,{key:at,value:kept});
      return at;
    });
  }
  add(value:any,key?:any){ return this.write(value,key,true); }
  put(value:any,key?:any){ return this.write(value,key,false); }
  get(key:any){ return this.transaction.ask(()=>copied(this.table.name,this.table.rows.get(named(key))?.value)); }
  delete(key:any) {
    if(!this.transaction.writes) throw new DOMException("read only","ReadOnlyError");
    return this.transaction.ask(()=>{
      if(this.transaction.device.keeps===this.table.name) throw new DOMException("kept","UnknownError");
      this.table.rows.delete(named(key));
    });
  }
  clear(){ return this.transaction.ask(()=>this.table.rows.clear()); }
  // All of them have the same index: the name of the journal.
  index(_:string) {
    const {table,transaction}=this;
    return {
      getAll:(name:string)=>transaction.ask(()=>table.all(name).map(({value})=>copied(table.name,value))),
      getAllKeys:(name:string)=>transaction.ask(()=>table.all(name).map(({key})=>key)),
      count:(name:string)=>transaction.ask(()=>table.all(name).length),
      openCursor:(name:string)=>{
        let rows:any[];
        const at=(i:number):any=>i<rows.length?{primaryKey:rows[i].key,value:copied(table.name,rows[i].value),delete:()=>this.delete(rows[i].key),
          continue:()=>{ transaction.ask(()=>at(i+1),request); }}:null;
        const request=transaction.ask(()=>{ rows=table.all(name); return at(0); });
        return request;
      },
    };
  }
}

export class Device {
  tables=new Map<string,Table>(); line:Promise<void>=Promise.resolve(); full=false; made=false;
  /** Which writes the database does not take. Nothing of their transaction happens then. */
  breaks:((store:string,value:any)=>boolean)|null=null;
  /** The store out of which it deletes nothing. Nothing of such a transaction happens either. */
  keeps:string|null=null;
  open(_name:string,_version:number) {
    const request:any={result:undefined,error:null}, device=this;
    const db={
      objectStoreNames:{contains:(name:string)=>device.tables.has(name)},
      createObjectStore(name:string,how?:any){ device.tables.set(name,new Table(name,how)); return {createIndex(){}}; },
      transaction(names:string|string[],mode="readonly") {
        const made=new Transaction(device,[names].flat(),mode);
        device.line=device.line.then(()=>made.run());
        return made;
      },
      close(){},
    };
    device.line=device.line.then(async()=>{
      await turn();
      request.result=db;
      if(!device.made) { device.made=true; request.onupgradeneeded?.({}); }
      request.onsuccess?.({});
    });
    return request;
  }
  /** What is noted of edits that were decided, as it lies there. */
  get notes(){ return [...this.tables.get("meta")?.rows.values()??[]].map(({value})=>value).filter(({gone})=>gone); }
  /** The device loses these, by itself or after a while. */
  forget(){ for(const {name,branchId} of this.notes) this.tables.get("meta")!.rows.delete(named([name,branchId])); }
  /** As if all of them were written that many days ago. */
  age(days:number){ for(const note of this.notes) note.gone-=days*864e5; }
  /** All that somebody finds there who does not have the key. */
  text(){ return [...this.tables.values()].filter(({name})=>name!=="devices").flatMap(table=>table.all()).map(({value})=>Buffer.from(value.bytes??[]).toString("latin1")+JSON.stringify(value)+[value.late,...value.told??[]].map(part=>Buffer.from(part?.bytes??[]).toString("latin1")).join("")).join("\n"); }
}

const nets=new Map<string,Net>(), tab=new Map<string,string>();
let device=new Device();
Object.assign(globalThis,{
  indexedDB:{open:(name:string,version:number)=>device.open(name,version)},
  sessionStorage:{getItem:(key:string)=>tab.get(key)??null,setItem:(key:string,value:string)=>{ tab.set(key,value); },removeItem:(key:string)=>{ tab.delete(key); }},
  fetch:async(path:string,{method="GET",headers={},body}:any={})=>{
    const net=nets.get(path.split("/")[3]);
    if(!net || net.down.has("bob")) throw TypeError("network");
    return net.room.fetch(new Request(origin+path,{method,body,headers:{...headers,origin,"x-who":"bob"}}));
  },
});
/** What a session gets its journal from when his rights are another by now, as in the page. */
export const refresh=(net:Net)=>(info:any,current:any)=>["owner","editor"].includes(info.role) || info.waiting?
  provision(net.id,info,current):projectionJournal(net.id,info,current);
/** A new device of Bob. */
export const fresh=()=>device=new Device();
/** He opens the document there in one more tab, or once more. */
export async function visit(net:Net):Promise<any> {
  nets.set(net.id,net);
  return provision(net.id,await (await net.http("bob","/v1/live/"+net.id+"/room")).json());
}
