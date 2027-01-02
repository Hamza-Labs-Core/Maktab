// IndexedDB holds a non-exportable device key. The other input to the document
// key is available only to the current writer, for the lifetime of their grant.
const encoder=new TextEncoder(), DAYS=30*864e5, GONE="gone:", OPEN="open", VISITS="visits", READ="read", ENDED="ended", OPENING=30000, TRIES=3;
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

// Who opens a document says so to the other tabs of this browser, in the database: nothing else is there in
// every browser, and the step that deletes can read it at that very moment.
const waiting=async room=>"opening-"+await digest(encoder.encode(room));
const soon=until=>until>Date.now() && until<=Date.now()+OPENING;
/** `come` is for before the server is asked for the right to a journal. Until `enter` or `leave` no other tab
    deletes one of this document: the answer may be on its way. `enter` notes the visit in the journal itself.
    `come` also leaves a mark that outlasts the visit, in the same step: a tab that gave up, or took too long, may
    have been given the right all the same, and an older answer of another tab must not pass over that.
    Each gives false if the database has not taken that, and `enter` also if this took so long that the others
    did not wait any more. Then nobody knows of this visit, so nothing of the journal may be used, and all of it
    has to be asked for again. */
async function arriving(room) {
  const visit=crypto.randomUUID(), branchId=OPEN+":"+visit, name=await waiting(room);
  const write=async fn=>{
    const db=await database();
    try { const tx=db.transaction("meta","readwrite"); fn(tx.objectStore("meta")); await kept(tx); } finally { db.close(); }
  };
  let noted=false, failed=false;
  return {
    branchId,
    /** With `seen`, which was observed right before, this visit itself does not count as one of another tab. */
    async come(seen=[]) {
      try {
        const mark=crypto.randomUUID();
        let before;
        await write(store=>{
          const last=store.get([name,VISITS]);
          last.onsuccess=()=>{ before=last.result?.mark; store.put({name,branchId:VISITS,mark}); };
          // What a tab has left that was closed in between.
          store.index("name").openCursor(name).onsuccess=({target:{result:cursor}})=>{ if(cursor){ if(cursor.value.branchId!==VISITS && !soon(cursor.value.until)) cursor.delete(); cursor.continue(); } };
          store.put({name,branchId,until:Date.now()+OPENING});
        });
        for(const one of seen) if(one.mark===before) one.mark=mark;
        return noted=true;
      } catch { console.debug("live.journal.visit"); return false; }
    },
    async enter(journal) {
      let intime=false;
      try {
        await write(store=>{
          const mine=store.get([name,branchId]);
          mine.onsuccess=()=>{
            if(!soon(mine.result?.until)) return;
            intime=true;
            store.put({name:journal,branchId:OPEN,visit});
            store.delete([name,branchId]);
          };
        });
        if(intime) noted=failed=false;
        return intime;
      } catch { console.debug("live.journal.visit"); failed=true; return false; }
    },
    /** If the server has given the right and the journal could not take the visit, the others still wait as long
        as they do for a tab that was closed: an older answer must not delete what this one was to open. */
    async leave(){ if(noted && !failed) await write(store=>store.delete([name,branchId])).catch(()=>{}); },
  };
}

// A tab can count or purge its own rows after a refused room request. This
// opaque index name is not sufficient to decrypt them.
export async function previous(room) {
  const index=indexed(room);
  if(index) return local(await database(),room,index.name);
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
  /** Up to which number the rows were taken out with the whole journal, whichever tab did that. No number is given
      twice, so this tells also later, and in every tab, that a row which is gone went like that. Undefined if never. */
  const ended=tx=>{ const mark=tx.objectStore("meta").get([name,ENDED]); return {mark,upTo:()=>mark.result?.upTo}; };
  const end=tx=>{
    const rows=tx.objectStore("edits");
    let last;
    try { last=rows.add({name:""}); } catch { return; }
    last.onsuccess=()=>{
      rows.delete(last.result).onerror=pass;
      tx.objectStore("meta").put({name,branchId:ENDED,upTo:last.result}).onerror=pass;
    };
    last.onerror=pass;
  };
  // If there is no room for that on the device, the journal goes all the same.
  const pass=event=>{ event.preventDefault(); event.stopPropagation(); };
  /** What a journal is at this moment: who has opened it last, who has begun to open the document last, whether
      anybody but `own` is about to, and all work in it. A finished row is none. Each time that a row is written
      it gets another number. */
  const sight=(tx,tag,own)=>{
    const at=store=>tx.objectStore(store).index("name"), rows=[at("edits").getAll(name),at("branches").getAll(name)];
    const mark=tx.objectStore("meta").get([name,OPEN]), last=at("meta").getAll(tag);
    // They are answered in their order, so with `last` all are there.
    return {last,read:()=>({visit:mark.result?.visit,opening:last.result.some(({branchId,until})=>branchId!==own && soon(until)),
      mark:last.result.find(({branchId})=>branchId===VISITS)?.mark,
      rows:new Set(rows.flatMap(({result})=>result).filter(({idle})=>!idle).map(({iv})=>iv.join()))})};
  };
  /** Takes everything out. With `seen`, which `observe` has given, only if it is still that: no tab has opened it
      since, has begun to or was about to then, and there is nothing but what was there then. It does not count
      how long ago that began: a tab that gave up does not wait any more, but the right that it was given holds.
      What this tab itself has written since is no exception: the answer that this goes by can be older. That is
      looked at in the very step that deletes, so nothing can come in between, with or without locks. Otherwise
      all of it stays as it is, and `stays` says so. */
  // What the tabs share about the server's copy stays (`READ`): each of them has read that, and what was taken out here
  // is not to come back from there, where an upload of before can still have brought it.
  async function empty({activeOnly=false,seen}={}) {
    const tag=seen && await waiting(room);
    generation++;
    const scope=activeOnly?["edits"]:stores, tx=db.transaction(seen?stores:[...new Set([...scope,"meta"])],"readwrite"), at=store=>tx.objectStore(store).index("name");
    const found=scope.filter(store=>store!=="meta").map(store=>at(store).getAll(name));
    const go=()=>{
      for(const store of scope) at(store).openCursor(name).onsuccess=({target:{result:cursor}})=>{ if(cursor){ if(![ENDED,READ].includes(cursor.value.branchId)) cursor.delete(); cursor.continue(); } };
      end(tx);
    };
    let stays=false;
    if(seen) {
      const now=sight(tx,tag);
      now.last.onsuccess=()=>{
        const {visit,opening,mark,rows}=now.read();
        stays=opening || seen.opening || mark!==seen.mark || visit!==undefined && visit!==seen.visit || [...rows].some(iv=>!seen.rows.has(iv));
        if(!stays) go();
      };
    } else go();
    await kept(tx);
    return {stays,found};
  }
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
    // That nothing waits in a row can be seen without the key. What it was about cannot.
    return {name,iv,bytes,version:4,branchId,...kind==="edit" && spent(value) && {idle:true}};
  }
  async function decrypt({iv,bytes,version,branchId},kind) {
    // Only v2 edits used the room alone as authenticated data.
    const data=version===undefined && kind==="edit"?additionalData:aad(kind,branchId);
    return unpack(new Uint8Array(await crypto.subtle.decrypt({name:"AES-GCM",iv,additionalData:data},key,bytes)));
  }
  /** Notes that this has been decided, in the same step that takes it out. A copy of the journal that was on
      its way to the server meanwhile can get there last and have it still, also from a tab that is closed by
      then. Locks between the tabs prevent that, and not every browser has them. What these notes say
      without the key is nothing but numbers, and they go once no copy can be on its way any more. A tab that
      still has the edit itself goes by them as well: `there` if the room has it. If not, `from` is what it
      was, and `into` what it was replaced with, if with anything. Each is a writer, the number of the first
      operation and that after the last one. `twin` if the room has something else under that number. `late` is
      what it takes to put right what was dismissed of it if it gets to the room all the same. That names cells, so it is encrypted. `open` if it may be on its way:
      then the note stays until that is done, also if no tab is there when it arrives. What does not know
      `from` adds to what the note says already. `sealed` if the edit itself is in a recovery copy: see
      `sealBranch`. That ends with the copy. `told` has what was dismissed of it and is settled, encrypted as well: a tab
      that has heard nothing of that can still set the edit aside in a copy, and has to say there what that was.
      Nothing is ever put right by it, and it goes with the note. `aside` if it was in a copy that its writer has saved
      or discarded: a tab that still has it, or what it has become since, does not send that any more. `words` has a
      digest of each comment that went like that, encrypted as well: other words under its number are not decided. */
  const bury=(tx,ids)=>{
    // Whoever has nothing to note may not have asked for that store.
    if(!ids.length) return;
    const store=tx.objectStore("meta");
    for(const one of ids) {
      const {id,...note}=typeof one==="string"?{id:one}:one, put=old=>{
        const told=[...old?.told??[],...note.told??[]], words=[...old?.words??[],...note.words??[]];
        store.put({...old,...note,...told.length && {told},...words.length && {words},sealed:note.from?note.sealed:undefined,name,branchId:GONE+id,gone:Date.now()});
      };
      if(note.from) { put(); continue; }
      const before=store.get([name,GONE+id]);
      before.onsuccess=()=>put(before.result);
    }
  };
  /** Another text if anything in one of the notes has changed. */
  const said=marks=>JSON.stringify(marks.filter(({gone})=>gone).map(({branchId,gone,from,into,there,twin,open,sealed,late,told})=>[branchId,gone,from,into,there,twin,open,sealed,late?.iv.join(),told?.map(({iv})=>iv.join())]));
  /** The same notes as they are stored: the cells that they are about cannot be read there. */
  const covered=notes=>Promise.all(notes.map(async({late,told,words,...note})=>{
    const sealed=async(value,kind)=>{ const {iv,bytes}=await encrypt(value,kind,note.id); return {iv,bytes}; };
    return {...note,...late && {late:await sealed(late,"late")},...told && {told:[await sealed(told,"told")]},...words && {words:[await sealed(words,"words")]}};
  }));
  /** What `exchange` does. `act` adds to the same step, which then covers `scope`. Nothing is done any more, and
      nothing given, once it does not hold (`holds`). What cannot be read ends it, unless it is only `asked`: a copy
      can be set aside and go also if something else there is broken. Then a row that cannot be read has no value, and
      a note is `unread`: whoever needs just these has to stop. With `before`, which `ended` has given, nothing is
      done either once the journal has ended since, in any tab. */
  async function decide(turn,{act,scope=["edits","meta"],holds=()=>true,asked=false,before}={}) {
    const open=(row,kind)=>decrypt(row,kind).catch(error=>{ if(!asked) throw error; });
    for(;;) {
      const tx=db.transaction(["edits","meta"]), index=store=>tx.objectStore(store).index("name");
      const [keys,raw,marks]=await Promise.all([done(index("edits").getAllKeys(name)),done(index("edits").getAll(name)),done(index("meta").getAll(name))]);
      const rows=await Promise.all(raw.map(async(row,i)=>({key:keys[i],value:await open(row,"edit")})));
      const notes=new Map(await Promise.all(marks.filter(({gone})=>gone).map(async({name:_,branchId,gone:__,late,told,words:___,...note})=>{
        const id=branchId.slice(GONE.length), parts=(await Promise.all((told??[]).map(part=>open({...part,version:4,branchId:id},"told")))).filter(Boolean);
        const puts=late && await open({...late,version:4,branchId:id},"late"), unread=!!late && !puts || parts.length<(told?.length??0);
        return [id,{...note,...late && {late:puts},...parts.length && {told:history(...parts)},...unread && {unread}}];
      })));
      const made=await Promise.all((await turn(rows,notes)).map(async({key,value,id,note})=>({key,id,row:value && await encrypt(value,"edit"),note:id && (await covered([{...note,id}]))[0]})));
      if(!holds()) return;
      const write=db.transaction(scope,"readwrite"), store=write.objectStore("edits");
      const ids=store.index("name").getAllKeys(name), now=store.index("name").getAll(name), noted=write.objectStore("meta").index("name").getAll(name), added=[];
      let same=false, over=false;
      // They are answered in their order, so with the last one all are there.
      noted.onsuccess=()=>{
        over=!!before && noted.result.find(({branchId})=>branchId===ENDED)?.upTo!==before.upTo();
        if(over) return;
        const by=new Map(ids.result.map((key,i)=>[key,now.result[i].iv.join()]));
        // A row that another tab has added since does not matter here.
        same=raw.every(({iv},i)=>by.get(keys[i])===iv.join()) && said(noted.result)===said(marks);
        if(!same) return;
        for(const {key,row,id,note} of made) {
          if(key!==undefined) { if(row) store.put(row,key); else store.delete(key); } else if(row) added.push(store.add(row));
          if(id) bury(write,[note]);
        }
        act?.(write,new Set(made.map(({id})=>id)));
      };
      await kept(write);
      if(over) return;
      if(same) return added.map(({result})=>result);
    }
  }
  return {
    encrypt,decrypt,
    close:()=>db.close(),
    // At the sign-in prompt only check for rows. Leave their contents encrypted. One of which nothing
    // is left is no work of anybody: see `spent`.
    async hasPending() {
      const tx=db.transaction(["edits","branches"]), index=store=>tx.objectStore(store).index("name");
      const [active,sealed]=await Promise.all([done(index("edits").getAll(name)),done(index("branches").count(name))]);
      return sealed>0 || active.some(({idle})=>!idle);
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
    /** `gone` are the numbers of what must not come back from a copy on the server: see `bury`. */
    async remove(at,gone=[]) {
      const turn=generation, notes=gone.some(({told,words})=>told || words)?await covered(gone):gone;
      const tx=db.transaction(gone.length?["edits","meta"]:["edits"],"readwrite"), store=tx.objectStore("edits");
      if(gone.length) {
        // All of it may have gone while that was encrypted or before, in this tab or in another one. Then nothing is
        // noted about it any more. They are answered in their order, so with the last one both are there.
        const there=store.get(at), {mark,upTo}=ended(tx);
        mark.onsuccess=()=>{ if(there.result || turn===generation && !(at<=upTo())) bury(tx,notes); };
      }
      store.delete(at);
      await kept(tx);
    },
    async erase(at){ await this.remove(at); },
    /** Another tab may have sent or removed it by now. Then it does not come back. */
    async change(at,value) {
      const row=await encrypt(value,"edit"), store=edits("readwrite"), request=store.get(at);
      request.onsuccess=()=>{ if(request.result) store.put(row,at); };
      await kept(store.transaction);
    },
    /** Changes a row by what it says at that moment. `turn` gets that and gives what it says from now on.
        If another tab was faster, it is asked again about what the row says by then. So two tabs that take
        something out of one row both do. Gives what the row says now, or nothing if it is gone. */
    async update(at,turn) {
      for(;;) {
        const row=await done(edits("readonly").get(at));
        if(!row) return;
        const next=turn(await decrypt(row,"edit")), made=await encrypt(next,"edit");
        const store=edits("readwrite"), request=store.get(at);
        let same=false;
        request.onsuccess=()=>{
          // Each time that a row is written it gets another number of this kind.
          same=!!request.result && request.result.iv.every((byte,i)=>byte===row.iv[i]);
          if(same) store.put(made,at);
        };
        await kept(store.transaction);
        if(same) return next;
      }
    },
    /** Changes several rows in one step, by what all of them say at that moment. `turn` gets the rows and the
        notes of what was decided, by its number, and gives the changes: for a `key` the `value` that the row
        has from now on, or none if it goes, for an `id` the `note` that stays of it, and a `value` alone for a
        new row. If another tab has changed or taken out any of the rows meanwhile, or noted anything, it is
        asked again. That also holds if it changes nothing: whoever asks goes by what it was told. Gives the
        keys of the new rows, in their order. */
    exchange:turn=>decide(turn),
    /** What was dismissed and may still have to be put right, by its number: see `bury`. */
    async late() {
      const marks=await done(db.transaction("meta").objectStore("meta").index("name").getAll(name));
      return new Map(marks.filter(({late})=>late).map(({branchId,from})=>[branchId.slice(GONE.length),from]));
    },
    /** Adds what the server's copy has, but for what was decided here, also if that was just now. It comes in
        as a whole or not at all: an edit must not be here without the one that it was written on top of.
        `other` are comments with other words than those that were decided, each with the `seal` that shows it. */
    async revive(values,other=new Map()) {
      if(!values.length) return;
      const rows=await Promise.all(values.map(value=>encrypt(value,"edit"))), tx=db.transaction(["edits","meta"],"readwrite");
      const notes=values.map(value=>tx.objectStore("meta").get([name,GONE+identity(value)]));
      // They are answered in their order, so with the last one all are there.
      notes.at(-1).onsuccess=()=>{ for(const [i,row] of rows.entries()) if(!notes[i].result || notes[i].result.words && other.get(identity(values[i]))===sealOf(notes[i].result)) tx.objectStore("edits").add(row); };
      await kept(tx);
    },
    /** What was decided here, by its number, and when. `from` if something here can still be on top of it,
        and `open` if it may still arrive. `words` are the digests of the comments that it was. */
    async buried() {
      const rows=await done(db.transaction("meta").objectStore("meta").index("name").getAll(name));
      return new Map(await Promise.all(rows.filter(({gone})=>gone).map(async row=>{
        const {branchId,gone,from,open}=row, id=branchId.slice(GONE.length);
        const words=(await Promise.all((row.words??[]).map(part=>decrypt({...part,version:4,branchId:id},"words").catch(()=>null)))).filter(Boolean);
        return [id,{gone,from,open,...words.length && {words,seal:sealOf(row)}}];
      })));
    },
    async forget(ids) {
      const tx=db.transaction("meta","readwrite");
      for(const id of ids) tx.objectStore("meta").delete([name,GONE+id]);
      await kept(tx);
    },
    /** A mark that all tabs of this device share. What a tab has read of the server's copy holds only as long as this
        is what it was then: see `ensure`. */
    async mark(){ return (await done(db.transaction("meta").objectStore("meta").get([name,READ])))?.mark; },
    /** From here on every tab has to read that copy again. */
    async renew() {
      const mark=crypto.randomUUID(), tx=db.transaction("meta","readwrite");
      tx.objectStore("meta").put({name,branchId:READ,mark});
      await kept(tx);
      return mark;
    },
    /** Another text each time that something in the rows has changed. */
    async stamp() {
      const index=edits("readonly").index("name"), [keys,rows]=await Promise.all([done(index.getAllKeys(name)),done(index.getAll(name))]);
      return rows.map(({iv},i)=>keys[i]+":"+iv).join();
    },
    /** Sets a whole queue aside. Something in it that was dismissed can be on its way all the same, and its row goes
        here. So `owing` says what it takes to put that right, by what the rows and the notes say at that moment.
        That is noted in the same step, apart from the copy: it stays when the copy is saved or discarded. The copy
        names it as well, in `late`, for a device that has only the server's. Then it is `restoring`. */
    async sealBranch(branch,{owing=()=>[],restoring=false}={}) {
      const {branchId,entries,createdAt}=branch, turn=generation, holds=()=>turn===generation, asking=db.transaction("meta"), before=ended(asking);
      await kept(asking);
      let row, over=false;
      const put=tx=>{
        tx.objectStore("branches").add(row);
        tx.objectStore("meta").add({name,branchId,reviewAt:createdAt+DAYS});
      };
      if(!restoring) {
        const made=await decide(async(rows,notes)=>{
          branch.late=await owing(rows,notes);
          row=await encrypt(branch,"branch",branchId);
          return branch.late.map(({id,...note})=>({id,note}));
        },{scope:stores,holds,before,asked:true,act(tx){ put(tx); for(const {key} of entries) if(key!==undefined) tx.objectStore("edits").delete(key); }});
        return made && row;
      }
      row=await encrypt(branch,"branch",branchId);
      const late=await covered(branch.late??[]);
      if(!holds()) return;
      // No async work between opening the transaction and queuing all its requests.
      const tx=db.transaction(stores,"readwrite");
      try {
        const now=ended(tx);
        now.mark.onsuccess=()=>{
          over=now.upTo()!==before.upTo();
          if(over) return;
          put(tx);
          // What this device has noted itself is newer.
          for(const note of late) {
            const before=tx.objectStore("meta").get([name,GONE+note.id]);
            before.onsuccess=()=>{ if(!before.result) bury(tx,[note]); };
          }
        };
      } catch(error) { tx.abort(); throw error; }
      await kept(tx);
      return over?undefined:row;
    },
    async listBranches() {
      const tx=db.transaction(["branches","meta"]);
      const rows=store=>done(tx.objectStore(store).index("name").getAll(name));
      const [branches,meta]=await Promise.all([rows("branches"),rows("meta")]);
      const review=new Map(meta.map(row=>[row.branchId,row.reviewAt]));
      return Promise.all(branches.map(async row=>({...await decrypt(row,"branch"),due:review.get(row.branchId)<=Date.now()})));
    },
    /** `unsealed` are the rows of a copy that the device could not take. Then `owing` says here what `sealBranch`
        could not note. `gone` are the entries of it, by their number and with their `words`: see `bury`. */
    async deleteBranch(branchId,unsealed=[],gone=[],owing=()=>[]) {
      const marks=await covered(gone.map(one=>({...one,aside:true})));
      await decide(async(rows,notes)=>(await owing(rows,notes)).map(({id,...note})=>({id,note:{...note,aside:true}})),{scope:stores,asked:true,act(tx,told) {
        tx.objectStore("branches").delete([name,branchId]);
        tx.objectStore("meta").delete([name,branchId]);
        for(const {key} of unsealed) if(key!==undefined) tx.objectStore("edits").delete(key);
        bury(tx,marks.filter(({id})=>!told.has(id)));
      }});
    },
    /** What is here before the server is asked whether it may go: see `empty`. */
    async observe(own) {
      const tag=await waiting(room), tx=db.transaction(stores), now=sight(tx,tag,own);
      await kept(tx);
      return now.read();
    },
    /** `pending` if there was work in it. */
    async clear(options) {
      const {stays,found}=await empty(options);
      return {stays,pending:found.some(({result},i)=>result.some(({idle})=>i>0 || !idle))};
    },
    /** The same, and gives what was there, also from other tabs. Nothing if it stays. */
    async drain(options) {
      const {stays,found}=await empty(options);
      if(stays) return null;
      const read=(rows,kind)=>Promise.all((rows?.result??[]).map(row=>decrypt(row,kind).catch(()=>null)));
      const [active,sealed]=[await read(found[0],"edit"),await read(found[1],"branch")];
      return [...active,...sealed.flatMap(branch=>branch?.entries??[])].filter(Boolean);
    },
  };
}

/** Whether a row waits for nothing any more: the room has the edit, and nothing that it is over is open. It
    only stays until the server's copy of the journal has let go of it. */
export const finished=({op,arrived,over})=>!!op && arrived===true && Array.isArray(over) && !over.length;
export const spot=({target,cell})=>JSON.stringify([target,cell]);
/** Whether nothing of a row is left: it is finished, or its writer has dismissed all of it and it writes
    nothing else. `gone` has the cells that were dismissed. What puts right an edit that was on its way
    already has `mends`, and is needed as long as the room does not have it: see `corrections` in the session. */
export function spent(value) {
  const {op,over,gone,mends}=value;
  if(finished(value)) return true;
  if(!op || over?.length || !gone || mends || !isBytes(op.intent)) return false;
  const all=JSON.parse(new TextDecoder().decode(op.intent));
  return (all.intents??[all]).every(({kind,id,key})=>kind==="set_attr" && gone.includes(spot({target:id,cell:key})));
}
// An edit that the device could not take may not have its number yet. It is of one place all the same.
const identity=({op,note})=>op?op.op_id??op.peer+":"+op.counter:note?.id;
const isBytes=value=>value instanceof Uint8Array;
const sealOf=({words=[]})=>words.map(({iv})=>iv.join()).join(";");
/** What tells whether two comments say the same, without saying it. */
const print=note=>digest(encoder.encode(JSON.stringify(note,(_,value)=>value && typeof value==="object" && !Array.isArray(value)?
  Object.fromEntries(Object.entries(value).sort(([a],[b])=>a<b?-1:1)):value)));
const isText=value=>typeof value==="string" && !!value.trim();
const isMaybe=(value,is)=>value===undefined || is(value);
const isFlag=value=>isMaybe(value,one=>typeof one==="boolean");
const isList=(value,is)=>isMaybe(value,all=>Array.isArray(all) && all.every(is));
const isCount=value=>Number.isSafeInteger(value) && value>=0;
/** The number of an edit as a text, the operations of one, and a cell: see `numbers` in the session, and `spot`. */
const isNumber=value=>typeof value==="string" && /^\d+:\d+$/.test(value);
const isSpan=value=>Array.isArray(value) && value.length===3 && /^\d+$/.test(value[0]) && isCount(value[1]) && isCount(value[2]) && value[2]>value[1];
const isSpot=value=>{ try { const at=JSON.parse(value); return Array.isArray(at) && at.length===2 && at.every(isText); } catch { return false; } };
/** Whether a comment, a reply or a decision says all that the room needs of it. The place of a comment has had more than
    one form: the version in which somebody saw it, a cell, or the characters at its ends. All of them name the part of
    the document that it is in, and without that the room takes none. Whether it is still there only the room can tell. */
function says({kind,text,thread,resolved,accepted,anchor,suggestion}) {
  if(kind==="comment") return isText(text) && !!anchor && typeof anchor==="object" && isText(anchor.target) &&
    [anchor.start,anchor.end,anchor.cell].every(at=>isMaybe(at,isCount)) && isMaybe(anchor.rev,Number.isSafeInteger) &&
    isMaybe(suggestion,one=>typeof one==="string");
  return isText(thread) && (kind==="reply"?isText(text):kind==="resolve" && typeof resolved==="boolean" && isFlag(accepted));
}
/** Whether what is known of a row by now has the form that a tab gives it. What to do with the row goes by this, so if it
    has another one nobody knows whether something is left to do. */
const isKnown=({arrived,over,gone,was,mends,on,sure,whole})=>isFlag(arrived) && isFlag(whole) && isList(gone,isSpot) && isList(was,isText) &&
  isList(mends,isSpan) && mends?.length!==0 && isList(on,isNumber) &&
  isMaybe(sure,one=>!!one && [one.on,one.off].every(all=>Array.isArray(all) && all.every(isNumber))) &&
  isList(over,one=>!!one && [one.id,one.target,one.cell].every(isText) && isMaybe(one.again,isText) && isList(one.over,isText));
/** Whether a row of the server's copy is one that a tab has written, so that nothing in it is passed over without
    a word. What the room has already is not sent again, and needs no more than its number. */
function legible(value) {
  const {op,note,arrived}=value??{}, id=value && identity(value);
  if(typeof id!=="string" || !id || !isKnown(value)) return false;
  if(!op) return note.id===id && says(note);
  return /^\d+$/.test(op.peer) && isCount(op.counter) &&
    (arrived===true || [op.update,op.intent,op.base?.vector].every(part=>isBytes(part) && part.length>0));
}
/** Whether only the number is left of an edit, which the room has. */
const bare=({op,arrived})=>!!op && arrived===true && !isBytes(op.update);
function alike(a,b) {
  if(isBytes(a) || isBytes(b)) return isBytes(a) && isBytes(b) && a.length===b.length && a.every((byte,i)=>byte===b[i]);
  if(!a || !b || typeof a!=="object" || typeof b!=="object") return a===b;
  return [...new Set([...Object.keys(a),...Object.keys(b)])].every(key=>alike(a[key],b[key]));
}
/** Whether two rows with one number are the same work, whatever else is known of it by now. */
const agree=(a,b)=>bare(a) || bare(b) || (a.op && b.op?alike(a.op.update,b.op.update):!a.op && !b.op && alike(a.note,b.note));
/** Whether `one` also has all that is still open of `value`, and all that was dismissed of it. */
const minds=(one,value)=>["over","gone"].every(part=>(value[part]??[]).every(left=>one[part]?.some(its=>alike(its,left))));
/** Whether nothing of `value` is lost if only `one` stays, which has the same number. */
const covers=(one,value)=>bare(value)?minds(one,value):!bare(one) && agree(one,value) && parts(value).every((part,i)=>!isBytes(part) || isBytes(parts(one)[i]));
const parts=({op})=>[op?.update,op?.intent,op?.base?.vector];
/** Whether all that is left of this says the same in the whole of it. */
const partOf=(left,whole)=>left===undefined || (!left || !whole || typeof left!=="object" || typeof whole!=="object" || isBytes(left) || isBytes(whole)?alike(left,whole):
  Object.keys(left).every(key=>partOf(left[key],whole[key])));
/** What the server's row still says is open, for a row of this device. If that says itself that nothing is, it is newer. */
const beside=(mine,{over,...value})=>mine.over && !mine.over.length?value:{...value,...over && {over}};
/** Whether the server's row knows of something open or dismissed that the one of this device has lost. */
const lacks=(mine,value)=>bare(value)?!minds(mine,beside(mine,value)):!mine.over && !!value.over?.length;
/** The work of one edit, and what another row that has only its number knows of it. That the room has it is only what that
    row says. Without that it is sent once more, and the room knows it by its number. */
function complete({arrived:_,...number},whole) {
  const gone=[...new Set([...number.gone??[],...whole.gone??[]])], open=[...whole.over??[]];
  for(const one of number.over??[]) if(!open.some(its=>alike(its,one))) open.push(one);
  return {...number,...whole,...(number.over || whole.over) && {over:open.filter(one=>!gone.includes(spot(one)))},...gone.length && {gone}};
}
/** These rows by their number, each once. Of two the one that has the work stays. If they say different things
    nobody knows which one counts, so the copy that they are from cannot be read. */
function once(values) {
  const found=new Map();
  for(const value of values) {
    const id=identity(value), before=found.get(id);
    if(before && !(bare(before)!==bare(value) || alike(before,value))) throw Error("unread");
    if(!before) found.set(id,value);
    else if(bare(before)!==bare(value)) found.set(id,bare(before)?complete(before,value):complete(value,before));
  }
  return found;
}
const isBranch=id=>typeof id==="string" && /^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$/.test(id);
/** What was dismissed of one edit, from several notes. `was` are the edits that it had been before. */
export const history=(...parts)=>({gone:[...new Set(parts.flatMap(({gone})=>gone))],was:[...new Set(parts.flatMap(({was=[]})=>was))]});
/** As `decided`, and of a comment also which one it was. */
const settled=async value=>({...decided(value),...value.note && {words:await print(value.note)}});
const decided=value=>({id:identity(value),there:!!value.arrived,...value.gone?.length && !value.mends && {told:history(value)}});
const indexName=room=>"maktab-live-index-"+room;
const options={credentials:"same-origin",cache:"no-store",redirect:"error"};
// Which rows this tab wrote last, and as whom: one entry, so that the two cannot come apart. A
// server that cannot tell accounts apart gives no name, and then no refusal purges these rows.
function indexed(room) {
  const raw=sessionStorage.getItem(indexName(room));
  if(!raw) return null;
  try { const index=JSON.parse(raw); if(typeof index?.name==="string") return index; } catch { /* Older tabs kept the name alone. */ }
  return {name:raw};
}
// An editor's entry also has the `generation` that the rows were kept under. Behind it, in `older`, are
// those of other accounts and grants that this tab wrote for before, until it is known what they are.
const entriesOf=index=>index?[index,...index.older??[]].filter(({name,actor})=>name && actor):[];
const pointers=index=>entriesOf(index).filter(({generation})=>generation).map(({name,actor,generation})=>({name,actor,generation}));
function point(room,list) {
  const [first,...older]=list, now=first && JSON.stringify({...first,...older.length && {older:older.slice(0,8)}});
  if(!first) sessionStorage.removeItem(indexName(room)); else if(now!==sessionStorage.getItem(indexName(room))) sessionStorage.setItem(indexName(room),now);
}
// The journals that this page has opened, by name, each with its place in the order. A server's answer can be
// old by the time it comes: what was opened after it was asked for is not what it is about.
const opened=new Map();
let opens=0;
/** What this tab has noted of a document before the server is asked about it. */
export function noted(room) {
  const at=opens;
  try { return {at,entries:entriesOf(indexed(room))}; } catch { return {at,entries:[]}; }
}
/** What the journals of these entries are before the server is asked about them, by their names. `own` is the
    visit of this tab, if it has one. */
async function observed(room,entries,own) {
  const seen=new Map();
  if(entries.length) try {
    const db=await database();
    try { for(const {name} of entries) seen.set(name,await local(db,room,name).observe(own)); } finally { db.close(); }
  } catch { console.debug("live.journal.stale"); }
  return seen;
}
/** Deletes what `old` rights have left on this device. Nobody can open it any more: the server gives
    the other half of a key only for the grant that holds. True if there was something. What cannot be
    deleted now keeps its entry, for the next time. So does what was opened again after `at`, which is
    when these were read: the same grant can hold again. Another tab can do that as well, until the very
    moment that it is deleted, so only what is still as it was `seen` goes: see `empty`. */
async function clearAfter(room,old,at,seen) {
  let found=false;
  const again=name=>opened.get(name)>at;
  old=old.filter(({name})=>seen.has(name) && !again(name));
  if(!old.length) return found;
  const gone=new Set();
  try {
    const db=await database();
    try {
      for(const {name} of old) {
        const store=local(db,room,name);
        const {stays,pending}=await store.clear({seen:seen.get(name)});
        if(stays) { console.debug("live.journal.reopened"); continue; }
        if(pending) found=true;
        gone.add(name);
      }
    } finally { db.close(); }
  } catch { console.debug("live.journal.stale"); }
  try {
    const index=indexed(room), older=pointers(index).filter(({name})=>!gone.has(name));
    // One that names no account or no grant proves nothing, and stays as it is.
    if(index && !(index.actor && index.generation)) sessionStorage.setItem(indexName(room),JSON.stringify({...index,older}));
    else point(room,older);
  } catch { /* It is looked at again the next time. */ }
  return found;
}
/** The same for somebody who may not edit any more. `ended` asks the server anew, and is true only if it
    names this very account and says so. That is asked after the entries were read, so none of them can
    be from a grant that is newer than the answer. Otherwise everything stays. */
export async function clearEnded(room,bound,ended) {
  const {at,entries}=noted(room), old=pointers({older:entries}).filter(({actor})=>!!bound && actor===bound);
  if(!old.length) return false;
  const seen=await observed(room,old);
  return await ended().catch(()=>false) && clearAfter(room,old,at,seen);
}
/** The same when the room has refused this very account by its name: then all its grants have ended, also
    those from before somebody else used this tab. `actor` is who the refusal names. `seen` is what was
    `noted` before the room was asked. What came since is from a newer grant and stays. That answer may
    have been on its way for long, and another tab may have opened the document meanwhile. So `still` asks
    the room anew, and is true only if it refuses the same account again. */
export async function clearRevoked(room,actor,{at,entries},still) {
  const old=entries.filter(one=>!!actor && one.actor===actor && !(opened.get(one.name)>at));
  if(!old.length) return false;
  const seen=await observed(room,old);
  return await still().catch(()=>false) && clearAfter(room,old,at,seen);
}

// What only this page has, for each writer of each document: comments of people who may not edit,
// and what the device could not store. It outlives a session, so that the same writer can send it
// later. Nobody else is shown it. `refused` and `drafts` are never sent on their own.
// Work from a server that cannot tell accounts apart has only the older name, and somebody else may
// have that as well. `generation` is of one account, so it proves whose the work of an editor is.
// `doubt` if some of it was there before that proof.
const pages=new Set();
/** What this account has in this page. `page` is that of the session that goes on. Without `bound`
    only the same `generation` leads back to what was left here, and somebody who has none starts with
    nothing. Work under the older name becomes the account's own once the server says that no other
    one has that name. Until then it stays where it is. */
export function held(room,{actor,bound:account,sole},{page,generation}={}) {
  const bound=account||undefined, found=holds().filter(hold=>hold.room===room && (bound?
    hold.bound===bound || sole===true && !hold.bound && hold.actor===actor:
    hold===page || generation!==undefined && !hold.bound && !hold.doubt && hold.actor===actor && hold.generation===generation));
  let mine=found.includes(page)?page:found.find(hold=>!hold.bound)??found[0];
  if(!mine) pages.add(mine={room,actor,bound,generation:undefined,doubt:false,pending:new Map(),refused:new Map(),drafts:[]});
  if(!bound) {
    if(generation!==undefined && mine===page && page.generation===undefined) mine.doubt=true;
    return mine;
  }
  // Somebody may have tried to send these already.
  for(const hold of found) if(!hold.bound) for(const value of hold.pending.values()) if(value.note) value.unsure=true;
  Object.assign(mine,{bound,doubt:false});
  for(const hold of found) if(hold!==mine) {
    const ended=mine.generation!==undefined && hold.generation!==undefined && mine.generation!==hold.generation;
    for(const [from,to] of [[hold.pending,ended?mine.refused:mine.pending],[hold.refused,mine.refused]])
      for(const [id,value] of from) if(!to.has(id)) to.set(id,value);
    mine.generation??=hold.generation;
    mine.drafts.push(...hold.drafts);
    pages.delete(hold);
  }
  return mine;
}
export const holds=()=>[...pages];
export const holding=()=>holds().some(({pending,refused,drafts})=>pending.size || refused.size || drafts.length);
/** An edit builds on those that the same writer made before it. */
function place(rows,item) {
  const {op}=item.value, at=op?rows.findIndex(({value})=>value.op?.peer===op.peer && value.op.counter>op.counter):-1;
  rows.splice(at<0?rows.length:at,0,item);
}
/** The journal on this device, together with what it could not take. */
async function together(store,hold) {
  if(hold.generation!==undefined && hold.generation!==store.generation) {
    // Written under a right that has ended since. It is not replayed into the new one.
    for(const [id,value] of hold.pending) hold.refused.set(id,value);
    hold.pending.clear();
  }
  hold.generation=store.generation;
  if(hold.pending.size) {
    const known=[...(await store.list()).map(({value})=>value),...(await store.listBranches()).flatMap(({entries})=>entries)];
    for(const value of known) {
      const id=identity(value), mine=hold.pending.get(id);
      if(mine && covers(value,mine)) hold.pending.delete(id);
    }
  }
  return {
    ...store,page:hold,
    async change(key,value){ if(hold.pending.has(key)) hold.pending.set(key,value); else await store.change(key,value); },
    async update(key,turn) {
      if(!hold.pending.has(key)) return store.update(key,turn);
      const next=turn(hold.pending.get(key));
      hold.pending.set(key,next);
      return next;
    },
    async exchange(turn) {
      let here=[];
      const added=await store.exchange(async(rows,notes)=>{
        for(const [key,value] of hold.pending) place(rows,{key,value});
        const changes=await turn(rows,notes);
        here=changes.filter(({key})=>hold.pending.has(key));
        return [...changes.filter(change=>!here.includes(change)),...here.filter(({id})=>id).map(({id,note})=>({id,note}))];
      });
      for(const {key,value} of here) if(value) hold.pending.set(key,value); else hold.pending.delete(key);
      return added;
    },
    async list() {
      const rows=await store.list();
      for(const [key,value] of hold.pending) place(rows,{key,value});
      return rows;
    },
    hold(items){ for(const {key,fresh,sent,...value} of items) hold.pending.set(identity(value),value); },
    async remove(key,value){ if(!hold.pending.delete(key)) await store.remove(key,value); },
    async erase(key,value){ if(!hold.pending.delete(key)) await store.erase(key,value); },
    async sealBranch(branch,owing) {
      await store.sealBranch(branch,owing);
      for(const {key} of branch.entries) hold.pending.delete(key);
    },
    async deleteBranch(id,entries=[],owing) {
      await store.deleteBranch(id,entries,owing);
      for(const {key} of entries) hold.pending.delete(key);
    },
    async clear(options) {
      const done=await store.clear(options);
      if(!done.stays) hold.pending.clear();
      return done;
    },
    async drain(options) {
      const there=await store.drain(options);
      if(!there) return null;
      const here=[...hold.pending.values()];
      hold.pending.clear();
      return [...there,...here];
    },
  };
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
      if(!sealed.has(branch.branchId)) await store.sealBranch(branch,{restoring:true});
      await old.deleteBranch(branch.branchId);
    }
    if(!await old.hasPending()) sessionStorage.removeItem(field);
  } finally { old.close(); }
}

const meant=bound=>bound?{"live-actor":bound}:{};
/** That somebody else is signed in by now is no more than a refusal here. */
const refusal=({status})=>Error(String(status===412?403:status));
/** What the server gives whoever may edit now. `actor` is the name that rows are kept under. Two
    accounts may share it, but not the key. `bound` is the account itself, where the server tells. */
async function envelopeOf(room,actor,bound) {
  const response=await fetch("/v1/live/"+room+"/recovery/key",{...options,method:"POST",headers:meant(bound),signal:AbortSignal.timeout(20000)});
  if(!response.ok) throw refusal(response);
  const envelope=await response.json();
  if(envelope.actor!==actor) throw Error("403");
  return envelope;
}
/** The number of the grant that this account has now. Another one is another right. */
export const generationOf=async(room,actor,bound)=>(await envelopeOf(room,actor,bound)).generation;
/** One authenticated account on one device. Neither input alone opens a draft. The other tabs have to know of the
    visit before anything of the journal is used. If the database does not take that, there is no journal. */
export async function provision(room,info,current) {
  const visit=await arriving(room);
  try {
    for(let turn=0;turn<TRIES;turn++) {
      const made=await opening(room,info,current,visit);
      if(made) return made;
    }
  } finally { await visit.leave(); }
  throw Error("journal");
}
/** Nothing if it has to be asked for again. */
async function opening(room,info,current,visit) {
  const {actor}=info, bound=info.bound||undefined;
  // Read before the server is asked. If its answer has another number, the grant of these has ended.
  // The name of the rows alone says nothing: it is also another one on another device.
  const {at,entries}=noted(room), before=pointers({older:entries}).filter(one=>!!bound && one.actor===bound);
  const seen=await observed(room,current?.generation?[]:before,visit.branchId);
  if(!await visit.come(seen.values())) return;
  const path="/v1/live/"+room+"/recovery", envelope=await envelopeOf(room,actor,bound);
  const {generation,material}=envelope;
  if(current?.generation) {
    if(current.generation!==generation) throw Error("403");
    if(!await visit.enter(current.name)) return;
    current.schedule();
    return current;
  }
  const db=await database(), root=await device(db);
  const label=encoder.encode(JSON.stringify(["maktab-live-v4",room,actor,generation,root.id]));
  const key=await crypto.subtle.deriveKey({name:"HKDF",hash:"SHA-256",salt:encoder.encode(material),info:label},
    root.key,{name:"AES-GCM",length:256},false,["encrypt","decrypt"]);
  const name=await digest(label), store=local(db,room,name,key);
  if(!await visit.enter(name)) { db.close(); return; }
  opened.set(name,++opens);
  // Those rows know their writer only by a name. Unless the server says that nobody else has it,
  // they stay where they are.
  if(envelope.sole===true) await migrate(room,actor,store);
  try {
    const last=indexed(room);
    if(bound) point(room,[{name,actor:bound,generation},...pointers(last).filter(one=>one.name!==name)]);
    else if(last?.name!==name || last.actor) sessionStorage.setItem(indexName(room),JSON.stringify({name,...last && {older:pointers(last)}}));
  } catch { /* Optional sign-in hint only. */ }
  const made=await together(await checkpoints(store,path,generation,name,actor,bound),held(room,info,{page:current?.page,generation}));
  // Nothing of it goes into this grant. Whoever opens the document has to hear of it.
  made.stale=await clearAfter(room,before.filter(one=>one.generation!==generation),at,seen);
  return made;
}

// Projections have no right to the writer's key. Comments can queue in the
// open page, without leaving a readable copy for another account.
export function projectionJournal(room,info,current) {
  const page=held(room,info,{page:current?.page}), {pending}=page;
  return {
    page,
    async change(id,value){ if(pending.has(id)) pending.set(id,value); },
    async list(){ return [...pending].map(([key,value])=>({key,value})); },
    async add(value){ const id=identity(value); pending.set(id,value); return id; },
    async remove(id){ pending.delete(id); },
    async clear(){ pending.clear(); },
    async deleteBranch(_,entries=[]){ for(const {key} of entries) pending.delete(key); },
  };
}

/** The least that a copy on the server has: a version, the name of the device, a nonce, and sealed with its tag a
    length and an empty list. */
const SEALED=1+64+12+16+4+2;
async function checkpoints(store,path,generation,name,actor,bound) {
  const headers={...meant(bound),"recovery-generation":generation,"content-type":"application/octet-stream"};
  const remote=async(method,id,body)=>{
    const response=await fetch(path+(id?"/"+id:""),{...options,method,headers,body,signal:AbortSignal.timeout(10000)});
    if(!response.ok) throw refusal(response);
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
    // What is not as a device writes it says nothing about whose it is, so it is not passed over. A device has the
    // digest of its name there, and the least that is sealed is an empty list.
    if(bytes[0]!==1 || bytes.length<SEALED || !/^[0-9a-f]{64}$/.test(new TextDecoder("latin1").decode(bytes.subarray(1,65)))) throw Error("unread");
    if(!tag.every((b,i)=>bytes[i+1]===b)) return;
    return store.decrypt({version:4,branchId:id,iv:bytes.slice(65,77),bytes:bytes.slice(77)},id===queue?"queue":"branch");
  };
  let timer, stopped=false, chain=Promise.resolve();
  const lock=fn=>{
    const next=chain.then(()=>navigator.locks?navigator.locks.request("live-"+name,fn):fn());
    chain=next.catch(()=>{});
    return next;
  };
  // `restored` once everything of the server's copy is here as well. Until then nothing goes over it: it may
  // have something that this device has lost. `dealt` are the edits that this tab took out meanwhile, and the comments
  // with what they say: other words under the same number are not dealt with. `known` tells what the room has and nobody
  // has to do anything about: another tab may have taken that out.
  let uploaded=false, restored=null, reading=0, known=()=>false;
  const dealt=new Map(), dealtWith=(id,{note})=>dealt.has(id) && (!note || alike(dealt.get(id),note));
  /** That this tab has read the copy says nothing any more once another one could not. So `restored` has the mark that
      all tabs share, as it was before this one began to read. Whoever fails changes that, and then each tab reads
      anew before it writes. It also does if the device has lost the mark, for then it can have lost more. */
  async function ensure() {
    let mark=await store.mark();
    if(restored && restored===mark) return;
    restored=null;
    try {
      mark??=await store.renew();
      await restore(known);
      restored=mark;
    } catch(error) {
      if(!stopped) await store.renew().catch(()=>{});
      throw error;
    }
  }
  /** Reads the server's copy once more, however often that was done: a tab that is closed by now may have left
      something there that this device has lost since. `known` tells of a row whether the room has it and nothing
      of it is open. A tab that has just heard that does not have its copy changed at once, so what only the
      server has gets a moment. What is still there then is on the device afterwards. Fails if the copy, or any
      of it that is of this device, cannot be read. That it could be read before says nothing any more then: until
      it can be again, nothing goes over it, also not after a reconnect. */
  async function reconcile(known) {
    let mark;
    reading++;
    try {
      for(let tries=1;;tries++) {
        // In one step: between two of these another upload can have read all of it itself.
        await lock(async()=>{
          if(stopped) throw Error("stopped");
          restored=null;
          // No other tab goes by what it has read before, from the first look until this has worked, or if it fails.
          mark??=await store.renew();
          if(await restore(known,tries<4)) restored=mark;
        });
        if(restored) break;
        await new Promise(next=>setTimeout(next,400));
      }
    } finally { reading--; }
  }
  async function syncQueue(retiring) {
    if(stopped) return;
    // Another comment under the same number stays.
    const going=value=>!!retiring?.some(one=>identity(one)===identity(value) && (!one.note || !value.note || alike(one.note,value.note)));
    let before, over, items, row;
    do {
      await ensure();
      before=await store.stamp();
      const rows=await store.list();
      over=rows.filter(({value})=>finished(value));
      // What nobody could read there stays here alone. It would keep all the others from being read as well.
      items=rows.filter(({value})=>!finished(value) && !going(value) && legible(value)).map(row=>row.value);
      row=items.length?await store.encrypt(items,"queue",queue):null;
      // Without locks another tab may have failed to read the copy meanwhile.
    } while(await store.mark()!==restored);
    if(row) {
      // Also if no answer comes: it may have got there.
      uploaded=true;
      await upload(queue,row);
    } else if(uploaded || retiring || over.length) {
      await remote("DELETE",queue);
      uploaded=false;
    }
    // Without locks another tab may have changed the rows meanwhile, and this copy got there after its own.
    const moved=await store.stamp()!==before;
    // The server's copy has let go of these, so nothing can bring them back.
    for(const {key,value} of over) await store.remove(key,[decided(value)]);
    if(moved) schedule();
  }
  // Never put the network on the path from typing to the local commit.
  function schedule() {
    if(!timer && !stopped) timer=setTimeout(()=>{
      timer=null;
      // Nothing goes over that copy while it is not known what is in it.
      if(reading) return schedule();
      lock(()=>syncQueue()).catch(()=>{ /* The local queue survives an outage. */ });
    },350);
  }

  // Nothing of it may come back while it goes. If it stays, its copy on the server does as well.
  const halt=()=>{ stopped=true; clearTimeout(timer); timer=null; }, goOn=()=>{ stopped=false; schedule(); };
  /** `gone` tells of the answer whether it went. If the device failed, all of it is still there as well. */
  async function leaving(fn,gone) {
    let over=false;
    halt();
    try {
      const answer=await fn();
      over=gone(answer);
      return answer;
    } finally { if(!over) goOn(); }
  }
  /** False if only the server has something, and it is `early` to take that over. */
  async function restore(known=()=>false,early=false) {
    const branches=await store.listBranches();
    const localIds=new Set(branches.map(b=>b.branchId));
    const {branches:ids}=await (await remote("GET")).json()??{};
    if(!Array.isArray(ids) || !ids.every(isBranch)) throw Error("unread");
    uploaded=ids.includes(queue);
    const past=new Set(ids), gone=await store.buried(), other=new Map();
    // One from before these notes had the words goes by its number alone: what was discarded must not come back.
    const retired=async(id,{note})=>{
      const one=gone.get(id);
      if(!one || !note || !one.words || one.words.includes(await print(note))) return !!one;
      other.set(id,one.seal);
      return false;
    };
    for(const id of ids) {
      if(id===queue || localIds.has(id)) continue;
      if(gone.has(id)) { await remote("DELETE",id); continue; }
      const branch=await read(id);
      // Another device has that one.
      if(branch===undefined) continue;
      if(branch?.branchId!==id || branch.actor!==actor || !Array.isArray(branch.entries) || !branch.entries.every(legible)) throw Error("unread");
      once(branch.entries);
      // Without locks another tab can have taken it over just now.
      try { await store.sealBranch(branch,{restoring:true}); }
      catch(error) { if(!(await store.listBranches()).some(one=>one.branchId===id)) throw error; }
      branches.push(branch);
    }
    // A seal may have committed locally just as the connection went away.
    // Never replay entries already set aside in a conflict copy.
    // That goes by what a copy says and not only by the number, so nothing goes that the copy does not have.
    const aside=branches.flatMap(b=>b.entries), here=new Map();
    for(const {key,value} of await store.list()) {
      const id=identity(value), before=here.get(id);
      if([...aside.filter(one=>identity(one)===id),...before?[before.value]:[]].some(one=>covers(one,value))) { await store.remove(key); continue; }
      if(before && bare(before.value) && covers(value,before.value)) await store.remove(before.key);
      here.set(id,{key,value});
    }
    if(uploaded) {
      const back=new Map(), whole=[];
      // It has the name of this device. If it is anything else than its rows, nobody knows what was in it.
      const there=await read(queue);
      if(!Array.isArray(there) || !there.every(value=>legible(value) && value.actor===actor)) throw Error("unread");
      for(const [id,value] of once(there)) {
        past.add(id);
        if(dealtWith(id,value) || await retired(id,value) || finished(value) || known(value)) continue;
        const mine=here.get(id);
        // What this device has says more of it by now. But if that is other work, neither may go over the other.
        if(mine) {
          // Something is missing in this one, and it would not go to the server any more. That has all of it. But what
          // contradicts that, or says nothing that anybody can read about what is open, is not decided here.
          if(!legible(mine.value) && !bare(value) && !finished(mine.value)) {
            if(!isKnown(mine.value) || !partOf(mine.value.op,value.op) || !partOf(mine.value.note,value.note)) throw Error("unread");
            whole.push([mine.key,now=>legible(now)?now:complete(now,beside(now,value))]);
            continue;
          }
          if(!agree(mine.value,value)) throw Error("unread");
          // This device has only the number of it. The next upload would leave nothing else on the server either.
          if(bare(mine.value) && !bare(value) && !finished(mine.value)) whole.push([mine.key,now=>bare(now)?complete(now,value):now]);
          // The other way around that one can still say what was dismissed of it, and what is open.
          else if(!bare(mine.value) && lacks(mine.value,value))
            whole.push([mine.key,now=>bare(now)?now:complete(beside(now,value),now)]);
          continue;
        }
        if(!aside.some(one=>identity(one)===id && covers(one,value))) back.set(id,other.has(id)?{...value,unsure:true}:value);
      }
      if(early && back.size+whole.length) return false;
      for(const [key,turn] of whole) await store.update(key,turn);
      await store.revive([...back.values()],other);
      schedule();
    }
    // What an edit here was written on top of says what becomes of that one, for as long as it waits. So does
    // what a row was before, for as long as that row is here. What may still arrive stays until it was put right.
    const rows=await store.list(), waits=rows.some(({value})=>value.op && !value.arrived), was=new Set(rows.flatMap(({value})=>value.was??[]));
    const old=[...gone].filter(([id,{gone:when,from,open}])=>when<Date.now()-864e5 && !past.has(id) && !open &&
      !(from && (waits || was.has(from[0]+":"+from[1])))).map(([id])=>id);
    if(old.length) await store.forget(old);
    for(const branch of branches) if(!ids.includes(branch.branchId))
      await upload(branch.branchId,await store.encrypt(branch,"branch",branch.branchId));
    return true;
  }
  try { await lock(ensure); }
  catch(error) {
    if(["401","403"].includes(error.message)) throw error;
    // A missing checkpoint service must not strand verified local rows.
  }
  return {
    ...store,generation,schedule,name,actor,
    /** Until everything of the server's copy is here as well. What is pending on this device is not known before
        that. What another device keeps there has a key of its own, and is passed over. */
    reconcile,
    /** `done` tells of a row whether the room has it and nothing of it is open. */
    trust(done){ known=done; },
    async add(value){ const id=await store.add(value); schedule(); return id; },
    async remove(id,value) {
      await store.remove(id,value?.over || value?.gone?[decided(value)]:[]);
      if(value) dealt.set(identity(value),value.note);
      schedule();
    },
    /** Takes out what must not come back. The server's copy goes first: a visit before the next upload, or
        after one that failed, would bring it back from there. */
    async erase(id,value) {
      await lock(async()=>{
        if(stopped) return;
        await syncQueue([value]);
        await store.remove(id,[await settled(value)]);
      });
    },
    async change(id,value){ await store.change(id,value); schedule(); },
    async update(id,turn){ const now=await store.update(id,turn); schedule(); return now; },
    async exchange(turn) {
      let ids=[];
      const added=await store.exchange(async(rows,notes)=>{
        const changes=await turn(rows,notes);
        ids=changes.map(({id})=>id).filter(Boolean);
        return changes;
      });
      for(const id of ids) dealt.set(id);
      schedule();
      return added;
    },
    async sealBranch(branch,owing) {
      const row=await store.sealBranch(branch,{owing});
      if(!row || stopped) return;
      try {
        await lock(async()=>{
          if(stopped) return;
          await upload(branch.branchId,row);
          await syncQueue(branch.entries);
        });
      } catch { branch.localOnly=true; }
    },
    async deleteBranch(id,unsealed,owing) {
      await lock(async()=>{
        // A PUT may have reached the server just before an offline seal.
        // Retire its pending copy first so discard cannot replay it on reload.
        await syncQueue(unsealed??[]);
        await remote("DELETE",id);
        const sealed=(await store.listBranches().catch(()=>[])).find(({branchId})=>branchId===id)?.entries??[];
        await store.deleteBranch(id,unsealed,[{id},...(await Promise.all([...sealed,...unsealed??[]].map(async value=>({id:identity(value),...value.note && {words:await print(value.note)}})))).filter(({id})=>id)],owing);
      });
    },
    clear:options=>leaving(()=>store.clear(options),({stays})=>!stays),
    drain:options=>leaving(()=>store.drain(options),rows=>!!rows),
  };
}
