// Edits that the room has not confirmed, encrypted in IndexedDB. The key comes from a random
// seed that only this tab has, so two people at one browser do not see each other's.
const encoder=new TextEncoder(), DAYS=30*864e5;
const done=request=>new Promise((ok,fail)=>{ request.onsuccess=()=>ok(request.result); request.onerror=()=>fail(request.error); });
const kept=transaction=>new Promise((ok,fail)=>{ transaction.oncomplete=()=>ok(); transaction.onabort=transaction.onerror=()=>fail(transaction.error); });

/** The seed of this tab for one document. It survives a reload. */
export function seed(room,storage=sessionStorage) {
  const name="maktab-live-"+room;
  if(!storage.getItem(name)) storage.setItem(name,JSON.stringify([...crypto.getRandomValues(new Uint8Array(32))]));
  return new Uint8Array(JSON.parse(storage.getItem(name)));
}
export async function journal(room,secret) {
  const key=await crypto.subtle.importKey("raw",secret,"AES-GCM",false,["encrypt","decrypt"]), additionalData=encoder.encode(room);
  const digest=new Uint8Array(await crypto.subtle.digest("SHA-256",new Uint8Array([...secret,...additionalData])));
  const name=Array.from(digest,b=>b.toString(16).padStart(2,"0")).join("");
  const opening=indexedDB.open("maktab-live",2);
  opening.onupgradeneeded=()=>{
    for(const old of [...opening.result.objectStoreNames]) opening.result.deleteObjectStore(old);
    opening.result.createObjectStore("edits",{autoIncrement:true}).createIndex("name","name");
  };
  const db=await done(opening);
  // Another tab may want to replace the store.
  db.onversionchange=()=>db.close();
  const store=mode=>db.transaction("edits",mode).objectStore("edits");
  // A tab that was closed takes its key along. What it left can be read by nobody.
  const old=store("readwrite");
  old.openCursor().onsuccess=({target:{result:cursor}})=>{ if(!cursor) return; if(cursor.value.at<Date.now()-DAYS) cursor.delete(); cursor.continue(); };
  // Bytes stay bytes: JSON would make them four times as long.
  const pack=value=>{
    const parts=[], head=JSON.stringify(value,(_,v)=>v instanceof Uint8Array?{$:parts.push(v)-1,n:v.length}:v), text=encoder.encode(head);
    const out=new Uint8Array(4+text.length+parts.reduce((n,p)=>n+p.length,0));
    new DataView(out.buffer).setUint32(0,text.length);
    out.set(text,4);
    let at=4+text.length;
    for(const part of parts){ out.set(part,at); at+=part.length; }
    return out;
  };
  const unpack=bytes=>{
    const size=new DataView(bytes.buffer,bytes.byteOffset).getUint32(0);
    let at=4+size;
    return JSON.parse(new TextDecoder().decode(bytes.subarray(4,at)),(_,v)=>v && typeof v==="object" && "$" in v?bytes.slice(at,at+=v.n):v);
  };
  return {
    async list() {
      const index=store("readonly").index("name"), [keys,values]=await Promise.all([done(index.getAllKeys(name)),done(index.getAll(name))]);
      return Promise.all(values.map(async({iv,bytes},i)=>({key:keys[i],value:unpack(new Uint8Array(await crypto.subtle.decrypt({name:"AES-GCM",iv,additionalData},key,bytes)))})));
    },
    async add(value) {
      const iv=crypto.getRandomValues(new Uint8Array(12)), bytes=await crypto.subtle.encrypt({name:"AES-GCM",iv,additionalData},key,pack(value));
      const edits=store("readwrite"), added=done(edits.add({name,at:Date.now(),iv,bytes}));
      // It counts as kept when the transaction is through, not when it was asked for.
      const [at]=await Promise.all([added,kept(edits.transaction)]);
      return at;
    },
    async remove(at) { const edits=store("readwrite"); edits.delete(at); await kept(edits.transaction); },
    async clear() {
      const edits=store("readwrite"), keys=await done(edits.index("name").getAllKeys(name));
      for(const at of keys) edits.delete(at);
      await kept(edits.transaction);
    },
  };
}
