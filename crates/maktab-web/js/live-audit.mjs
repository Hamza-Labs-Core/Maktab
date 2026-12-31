// The audit log of an organization: every record holds the hash of the one before it, so whoever
// changes, drops or adds one has to change all that follow. The browser counts again by itself.
// The bytes are those of `entry_bytes` in crates/maktab-crypto/src/audit.rs.
const encoder=new TextEncoder();
const DOMAIN="maktab.audit.v1", GENESIS="0".repeat(64);
export const EVENTS=["login","login_denied","step_up","binding","membership","revocation","acl_change","upload_published","upload_rejected",
  "upload_expired","access","access_denied","audit_read","key_rotation","recovery","export","sign_handoff"];
export const OUTCOMES=["success","denied","failed"];
const hexOf=bytes=>Array.from(bytes,b=>b.toString(16).padStart(2,"0")).join("");

function head(major,n) {
  if(!Number.isSafeInteger(n) || n<0) throw Error("record");
  if(n<24) return [major<<5|n];
  const size=n<256?1:n<65536?2:n<2**32?4:8, out=[major<<5|{1:24,2:25,4:26,8:27}[size]];
  for(let i=size-1;i>=0;i--) out.push(Math.floor(n/2**(8*i))%256);
  return out;
}
const text=value=>{ if(typeof value!=="string") throw Error("record"); const bytes=encoder.encode(value); return [...head(3,bytes.length),...bytes]; };
const raw=(value,size)=>{
  const digits=String(value).replaceAll("-","");
  if(!/^[0-9a-f]*$/.test(digits) || digits.length!==size*2) throw Error("record");
  return [...head(2,size),...digits.match(/../g).map(pair=>parseInt(pair,16))];
};
/** `chain` is {region, tenant}. Ids are UUIDs, hashes are hexadecimal. */
export async function recordHash({region,tenant},{seq,prev,time_ms,actor,event,target,outcome,policy,op}) {
  const bytes=[...head(4,12),...text(DOMAIN),...text(region),...raw(tenant,16),...head(0,seq),...raw(prev,32),...head(0,time_ms),
    ...raw(actor,16),...text(event),...raw(target,16),...text(outcome),...head(0,policy),...raw(op,16)];
  return hexOf(new Uint8Array(await crypto.subtle.digest("SHA-256",Uint8Array.from(bytes))));
}
/** The next record of a chain, from the one that is last now. */
export async function follow(chain,last,entry) {
  const record={...entry,seq:(last?.seq??0)+1,prev:last?.hash??GENESIS};
  return {...record,hash:await recordHash(chain,record)};
}
/** The whole chain from its first record on. `seq` is where it stops being what was written. */
export async function verify({region,tenant,head:end,records}) {
  let prev=GENESIS, seq=0;
  for(const record of records) {
    seq++;
    if(record.seq!==seq || record.prev!==prev || await recordHash({region,tenant},record).catch(()=>null)!==record.hash) return {ok:false,seq};
    prev=record.hash;
  }
  // Without a last record there is no log, so there must be nothing in it either.
  if(!end) return {ok:!seq,seq};
  // Records can also be cut off at the end: then the head names one that is not there.
  if(end.seq!==seq) return {ok:false,seq:Math.min(end.seq,seq)+1};
  return seq && end.hash!==prev?{ok:false,seq}:{ok:true,seq};
}
const COLUMNS=["seq","time","event","outcome","actor","target","policy","op","prev","hash"];
const plain=record=>({...record,time:new Date(record.time_ms).toISOString()});
/** A cell that begins like a formula would run in a spreadsheet, also after a space or a new line. */
const cell=value=>{ const words=String(value), safe=/^[\t\r\n ]*[=+\-@]|^[\t\r\n]/.test(words)?"'"+words:words; return /[",\r\n]/.test(safe)?'"'+safe.replaceAll('"','""')+'"':safe; };
export const csv=records=>[COLUMNS.join(","),...records.map(record=>{ const row=plain(record); return COLUMNS.map(key=>cell(row[key])).join(","); })].join("\r\n")+"\r\n";
export const jsonExport=({region,tenant,head,records})=>JSON.stringify({format:DOMAIN,region,tenant,head,records},null,1);
