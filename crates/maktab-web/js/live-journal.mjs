// IndexedDB holds a non-exportable device key. The other input to the document
// key is available only to the current writer, for the lifetime of their grant.
const encoder=new TextEncoder(), DAYS=30*864e5;
const done=request=>new Promise((ok,fail)=>{ request.onsuccess=()=>ok(request.result); request.onerror=()=>fail(request.error); });
const kept=transaction=>new Promise((ok,fail)=>{ transaction.oncomplete=()=>ok(); transaction.onabort=transaction.onerror=()=>fail(transaction.error); });
const digest=async bytes=>Array.from(new Uint8Array(await crypto.subtle.digest("SHA-256",bytes)),b=>b.toString(16).padStart(2,"0")).join("");
async function database() {
  const opening=indexedDB.open("maktab-live",4);
  opening.onupgradeneeded=()=>{
    const db=opening.result;
    if(!db.objectStoreNames.contains("edits")) db.createObjectStore("edits",{autoIncrement:true}).createIndex("name","name");
    for(const store of ["branches","meta"]) if(!db.objectStoreNames.contains(store))
      db.createObjectStore(store,{keyPath:["name","branchId"]}).createIndex("name","name");
    if(!db.objectStoreNames.contains("devices")) db.createObjectStore("devices");
  };
  const db=await done(opening);
  db.onversionchange=()=>db.close();
  return db;
}
async function device(db) {
  const key=await crypto.subtle.importKey("raw",crypto.getRandomValues(new Uint8Array(32)),"HKDF",false,["deriveKey"]);
  // The read and insert share one transaction, so two tabs starting together agree.
  const tx=db.transaction("devices","readwrite"), store=tx.objectStore("devices"), request=store.get("device");
  const candidate={key,id:crypto.randomUUID()};
  request.onsuccess=()=>{ if(!request.result) store.add(candidate,"device"); };
  await kept(tx);
  return request.result??candidate;
}

// A tab can count or purge its own rows after a refused room request. This
// opaque index name is not sufficient to decrypt them.
export async function previous(room) {
  const name=sessionStorage.getItem("maktab-live-index-"+room);
  if(name) return local(await database(),room,name);
  const old=sessionStorage.getItem("maktab-live-"+room);
  if(old) return journal(room,new Uint8Array(JSON.parse(old)));
}
export async function journal(room,secret) {
  const key=await crypto.subtle.importKey("raw",secret,"AES-GCM",false,["encrypt","decrypt"]);
  return local(await database(),room,await digest(new Uint8Array([...secret,...encoder.encode(room)])),key);
}

function local(db,room,name,key) {
  const additionalData=encoder.encode(room);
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
    return {name,iv,bytes,version:4,branchId};
  }
  async function decrypt({iv,bytes,version,branchId},kind) {
    // Only v2 edits used the room alone as authenticated data.
    const data=version===undefined && kind==="edit"?additionalData:aad(kind,branchId);
    return unpack(new Uint8Array(await crypto.subtle.decrypt({name:"AES-GCM",iv,additionalData:data},key,bytes)));
  }
  return {
    encrypt,decrypt,
    close:()=>db.close(),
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
    async sealBranch(branch,restoring=false) {
      const {branchId,entries,createdAt}=branch, turn=generation;
      const row=await encrypt(branch,"branch",branchId);
      if(turn!==generation) return;
      // No async work between opening the transaction and queuing all its requests.
      const tx=db.transaction(stores,"readwrite");
      try {
        tx.objectStore("branches").add(row);
        tx.objectStore("meta").add({name,branchId,reviewAt:createdAt+DAYS});
        if(!restoring) for(const {key} of entries) if(key!==undefined) tx.objectStore("edits").delete(key);
      } catch(error) { tx.abort(); throw error; }
      await kept(tx);
      return row;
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

const identity=item=>item.op?.op_id??item.note?.id;
const indexName=room=>"maktab-live-index-"+room;
const options={credentials:"same-origin",cache:"no-store",redirect:"error"};
// Whose rows a tab left behind, as a digest. Another account that is refused must not purge them.
const ownerName=room=>"maktab-live-owner-"+room;
const ownerMark=(room,subject)=>digest(encoder.encode(JSON.stringify([room,subject])));
export async function own(room,subject) {
  try {
    if(subject) sessionStorage.setItem(ownerName(room),await ownerMark(room,subject));
    else sessionStorage.removeItem(ownerName(room));
  } catch { /* Without the mark the rows stay, encrypted. */ }
}
export async function owns(room,subject) {
  try { return sessionStorage.getItem(ownerName(room))===await ownerMark(room,subject); } catch { return false; }
}

// A v3 tab may still hold its old seed. Re-encrypt matching rows before
// retiring the seed. An unbound or different writer's row is never replayed.
async function migrate(room,actor,store) {
  const field="maktab-live-"+room;
  let raw;
  try { raw=sessionStorage.getItem(field); } catch { return; }
  if(!raw) return;
  const old=await journal(room,new Uint8Array(JSON.parse(raw)));
  try {
    const ids=new Set((await store.list()).map(({value})=>identity(value)));
    const sealed=new Set((await store.listBranches()).map(b=>b.branchId));
    for(const {key,value} of await old.list()) if(value.actor===actor) {
      if(!ids.has(identity(value))) await store.add(value);
      await old.remove(key);
    }
    for(const branch of await old.listBranches()) if(branch.actor===actor) {
      if(!sealed.has(branch.branchId)) await store.sealBranch(branch,true);
      await old.deleteBranch(branch.branchId);
    }
    if(!await old.hasPending()) sessionStorage.removeItem(field);
  } finally { old.close(); }
}

/** One authenticated account on one device. Neither input alone opens a draft. */
export async function provision(room,actor,current) {
  const path="/v1/live/"+room+"/recovery";
  const response=await fetch(path+"/key",{...options,method:"POST",signal:AbortSignal.timeout(20000)});
  if(!response.ok) throw Error(String(response.status));
  const envelope=await response.json();
  if(envelope.actor!==actor) throw Error("403");
  const {generation,material}=envelope;
  if(current?.generation) {
    if(current.generation!==generation) throw Error("403");
    current.schedule();
    return current;
  }
  const db=await database(), root=await device(db);
  const info=encoder.encode(JSON.stringify(["maktab-live-v4",room,actor,generation,root.id]));
  const key=await crypto.subtle.deriveKey({name:"HKDF",hash:"SHA-256",salt:encoder.encode(material),info},
    root.key,{name:"AES-GCM",length:256},false,["encrypt","decrypt"]);
  const name=await digest(info), store=local(db,room,name,key);
  await migrate(room,actor,store);
  try { sessionStorage.setItem(indexName(room),name); } catch { /* Optional sign-in hint only. */ }
  return checkpoints(store,path,generation,name,actor);
}

// Projections have no right to the writer's key. Comments can queue in the
// open page, without leaving a readable copy for another account.
export function projectionJournal() {
  const pending=new Map();
  return {
    async list(){ return []; },
    async add(value){ const id=identity(value); pending.set(id,value); return id; },
    async remove(id){ pending.delete(id); },
    async clear(){ pending.clear(); },
    async deleteBranch(){ pending.clear(); },
  };
}

async function checkpoints(store,path,generation,name,actor) {
  const headers={"recovery-generation":generation,"content-type":"application/octet-stream"};
  const remote=async(method,id,body)=>{
    const response=await fetch(path+(id?"/"+id:""),{...options,method,headers,body,signal:AbortSignal.timeout(10000)});
    if(!response.ok) throw Error(String(response.status));
    return response;
  };
  // One pending checkpoint per device, even with several tabs. Opaque device
  // tags let another device skip ciphertext it cannot open.
  const tag=encoder.encode(name);
  const queue=[name.slice(0,8),name.slice(8,12),"4"+name.slice(13,16),"8"+name.slice(17,20),name.slice(20,32)].join("-");
  const upload=(id,row)=>{
    const body=new Blob([new Uint8Array([1]),tag,row.iv,row.bytes]);
    if(body.size>6000000) throw Error("413");
    return remote("PUT",id,body);
  };
  const read=async id=>{
    const bytes=new Uint8Array(await (await remote("GET",id)).arrayBuffer());
    if(bytes[0]!==1 || !tag.every((b,i)=>bytes[i+1]===b)) return;
    return store.decrypt({version:4,branchId:id,iv:bytes.slice(65,77),bytes:bytes.slice(77)},id===queue?"queue":"branch");
  };
  let timer, stopped=false, chain=Promise.resolve();
  const lock=fn=>{
    const next=chain.then(()=>navigator.locks?navigator.locks.request("live-"+name,fn):fn());
    chain=next.catch(()=>{});
    return next;
  };
  let uploaded=false;
  async function syncQueue(retiring) {
    if(stopped) return;
    const removed=new Set(retiring?.map(identity));
    const items=(await store.list()).map(row=>row.value).filter(item=>!removed.has(identity(item)));
    if(items.length) {
      await upload(queue,await store.encrypt(items,"queue",queue));
      uploaded=true;
    } else if(uploaded || retiring) {
      await remote("DELETE",queue);
      uploaded=false;
    }
  }
  // Never put the network on the path from typing to the local commit.
  function schedule() {
    if(!timer && !stopped) timer=setTimeout(()=>{
      timer=null;
      lock(()=>syncQueue()).catch(()=>{ /* The local queue survives an outage. */ });
    },350);
  }

  async function restore() {
    const branches=await store.listBranches();
    const localIds=new Set(branches.map(b=>b.branchId));
    const {branches:ids}=await (await remote("GET")).json();
    uploaded=ids.includes(queue);
    for(const id of ids) {
      if(id===queue || localIds.has(id)) continue;
      const branch=await read(id);
      if(branch?.branchId===id && branch.actor===actor) {
        await store.sealBranch(branch,true);
        branches.push(branch);
      }
    }
    // A seal may have committed locally just as the connection went away.
    // Never replay entries already set aside in a conflict copy.
    const seen=new Set(branches.flatMap(b=>b.entries.map(identity)));
    for(const {key,value} of await store.list()) {
      if(seen.has(identity(value))) await store.remove(key);
      else seen.add(identity(value));
    }
    if(uploaded) {
      for(const value of await read(queue)??[]) {
        if(value.actor===actor && !seen.has(identity(value))) {
          await store.add(value);
          seen.add(identity(value));
        }
      }
      schedule();
    }
    for(const branch of branches) if(!ids.includes(branch.branchId))
      await upload(branch.branchId,await store.encrypt(branch,"branch",branch.branchId));
  }
  try { await lock(restore); }
  catch(error) {
    if(["401","403"].includes(error.message)) throw error;
    // A missing checkpoint service must not strand verified local rows.
  }
  return {
    ...store,generation,schedule,
    async add(value){ const id=await store.add(value); schedule(); return id; },
    async remove(id){ await store.remove(id); schedule(); },
    async sealBranch(branch) {
      const row=await store.sealBranch(branch);
      if(!row || stopped) return;
      try {
        await lock(async()=>{
          if(stopped) return;
          await upload(branch.branchId,row);
          await syncQueue(branch.entries);
        });
      } catch { branch.localOnly=true; }
    },
    async deleteBranch(id,unsealed) {
      await lock(async()=>{
        // A PUT may have reached the server just before an offline seal.
        // Retire its pending copy first so discard cannot replay it on reload.
        await syncQueue(unsealed??[]);
        await remote("DELETE",id);
        await store.deleteBranch(id,unsealed);
      });
    },
    async clear(options) {
      stopped=true;
      clearTimeout(timer);
      await store.clear(options);
    },
  };
}
