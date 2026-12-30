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
  const opening=indexedDB.open("maktab-live",3);
  opening.onupgradeneeded=()=>{
    const db=opening.result;
    if(!db.objectStoreNames.contains("edits")) db.createObjectStore("edits",{autoIncrement:true}).createIndex("name","name");
    for(const store of ["branches","meta"]) if(!db.objectStoreNames.contains(store))
      db.createObjectStore(store,{keyPath:["name","branchId"]}).createIndex("name","name");
  };
  const db=await done(opening);
  db.onversionchange=()=>db.close();
  const edits=mode=>db.transaction("edits",mode).objectStore("edits");
  const stores=["edits","branches","meta"];
  // Invalidate seals still encrypting when access ends, before they can open a transaction.
  let generation=0;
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
  const aad=(kind,branchId)=>encoder.encode(JSON.stringify([room,kind,branchId]));
  async function encrypt(value,kind,branchId="") {
    const iv=crypto.getRandomValues(new Uint8Array(12));
    const bytes=await crypto.subtle.encrypt({name:"AES-GCM",iv,additionalData:aad(kind,branchId)},key,pack(value));
    return {name,iv,bytes,version:3,branchId};
  }
  async function decrypt({iv,bytes,version,branchId},kind) {
    // Only v2 edits used the room alone as authenticated data.
    const data=version===undefined && kind==="edit"?additionalData:aad(kind,branchId);
    return unpack(new Uint8Array(await crypto.subtle.decrypt({name:"AES-GCM",iv,additionalData:data},key,bytes)));
  }
  return {
    // At the sign-in prompt only check for rows. Leave their contents encrypted.
    async hasPending() {
      const tx=db.transaction(["edits","branches"]);
      const count=store=>done(tx.objectStore(store).index("name").count(name));
      const [active,sealed]=await Promise.all([count("edits"),count("branches")]);
      return active+sealed>0;
    },
    async list() {
      const index=edits("readonly").index("name"), [keys,values]=await Promise.all([done(index.getAllKeys(name)),done(index.getAll(name))]);
      return Promise.all(values.map(async(row,i)=>({key:keys[i],value:await decrypt(row,"edit")})));
    },
    async add(value) {
      const row=await encrypt(value,"edit"), store=edits("readwrite");
      const [at]=await Promise.all([done(store.add(row)),kept(store.transaction)]);
      return at;
    },
    async remove(at) { const store=edits("readwrite"); store.delete(at); await kept(store.transaction); },
    async sealBranch(branch) {
      const {branchId,entries,createdAt}=branch, turn=generation;
      const row=await encrypt(branch,"branch",branchId);
      if(turn!==generation) return;
      // No async work between opening the transaction and queuing all its requests.
      const tx=db.transaction(stores,"readwrite");
      try {
        tx.objectStore("branches").add(row);
        tx.objectStore("meta").add({name,branchId,reviewAt:createdAt+DAYS});
        for(const {key} of entries) if(key!==undefined) tx.objectStore("edits").delete(key);
      } catch(error) { tx.abort(); throw error; }
      await kept(tx);
    },
    async listBranches() {
      const tx=db.transaction(["branches","meta"]);
      const rows=store=>done(tx.objectStore(store).index("name").getAll(name));
      const [branches,meta]=await Promise.all([rows("branches"),rows("meta")]);
      const review=new Map(meta.map(row=>[row.branchId,row.reviewAt]));
      return Promise.all(branches.map(async row=>({...await decrypt(row,"branch"),due:review.get(row.branchId)<=Date.now()})));
    },
    async deleteBranch(branchId,unsealed=[]) {
      const tx=db.transaction(stores,"readwrite");
      tx.objectStore("branches").delete([name,branchId]);
      tx.objectStore("meta").delete([name,branchId]);
      for(const {key} of unsealed) if(key!==undefined) tx.objectStore("edits").delete(key);
      await kept(tx);
    },
    async clear({activeOnly=false}={}) {
      generation++;
      const scope=activeOnly?["edits"]:stores, tx=db.transaction(scope,"readwrite");
      for(const store of scope) {
        const index=tx.objectStore(store).index("name");
        index.openCursor(name).onsuccess=({target:{result:cursor}})=>{ if(cursor){ cursor.delete(); cursor.continue(); } };
      }
      await kept(tx);
    },
  };
}
