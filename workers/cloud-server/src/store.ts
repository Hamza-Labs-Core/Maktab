// What lasts of a room: rows in Neon, whole copies in R2.
import { neon } from "@neondatabase/serverless";
import { logged, organizationOf } from "./audit.ts";
import { bytesOf, hex } from "./room.ts";
import type { Mark, Row, Source, Store } from "./room.ts";

export type Sql=(parts:TemplateStringsArray,...values:any[])=>Promise<any[]>;
export type Blobs=Pick<R2Bucket,"get"|"put"|"delete"|"list">;
/** The first version has a place of its own and stays. Each checkpoint takes that of the one before. */
export const blob=(room:string,rev:number)=>rev?"checkpoint/"+room+"/"+rev:"initial/"+room;
/** A statement in parts, for one that needs a table only sometimes. */
const part=(text:TemplateStringsArray,...values:any[])=>({text,values});
const join=(sql:Sql,...parts:ReturnType<typeof part>[])=>{
  const text=[""], values=[];
  for(const p of parts){ text.push(text.pop()+p.text[0],...p.text.slice(1)); values.push(...p.values); }
  return sql(Object.assign(text,{raw:text}),...values);
};
export const connect=(url:string)=>neon(url) as unknown as Sql;

export function database(sql:Sql,blobs:Blobs,room:string):Store {
  return {
    async read() {
      const [row]=await sql`SELECT rev,policy,checkpoint,source_format,source_sha256,manifest_digest,import_profile FROM maktab_live.rooms
        WHERE id=${room} AND purge_after IS NULL AND checkpoint IS NOT NULL`;
      return row?{rev:Number(row.rev),policy:row.policy,checkpoint:row.checkpoint,
        ...row.import_profile==="native-review" && {source:{format:row.source_format,sha256:row.source_sha256,manifest:row.manifest_digest}}} as Row:null;
    },
    async envelope(subject,generation,material) {
      const [row]=await sql`INSERT INTO maktab_live.recovery_envelopes(room,subject,generation,material)
        VALUES(${room},${subject},${generation},decode(${material},'hex'))
        ON CONFLICT(room,subject) DO UPDATE SET subject=EXCLUDED.subject
        RETURNING generation,encode(material,'hex') AS material`;
      return row;
    },
    async recoveryGeneration(subject) {
      const [row]=await sql`SELECT generation FROM maktab_live.recovery_envelopes WHERE room=${room} AND subject=${subject}`;
      return row?.generation??null;
    },
    async recoveryList(subject) {
      const rows=await sql`SELECT branch FROM maktab_live.recovery_branches WHERE room=${room} AND subject=${subject} ORDER BY branch`;
      return rows.map(row=>row.branch);
    },
    async recoveryGet(subject,branch) {
      const [row]=await sql`SELECT encode(ciphertext,'base64') AS data FROM maktab_live.recovery_branches
        WHERE room=${room} AND subject=${subject} AND branch=${branch}`;
      if(!row) return null;
      const raw=atob(row.data), bytes=new Uint8Array(raw.length);
      for(let i=0;i<bytes.length;i++) bytes[i]=raw.charCodeAt(i);
      return bytes;
    },
    async recoveryWrite(subject,generation,branch,data) {
      if(!data) {
        await sql`DELETE FROM maktab_live.recovery_branches WHERE room=${room} AND subject=${subject}
          AND generation=${generation} AND branch=${branch}`;
        return;
      }
      // Bound the encoded statement as well as the binary checkpoint.
      const parts=[];
      for(let at=0;at<data.length;at+=24576) parts.push(btoa(String.fromCharCode(...data.subarray(at,at+24576))));
      await sql`INSERT INTO maktab_live.recovery_branches(room,subject,generation,branch,ciphertext)
        VALUES(${room},${subject},${generation},${branch},decode(${parts.join("")},'base64'))
        ON CONFLICT(room,subject,branch) DO UPDATE SET ciphertext=EXCLUDED.ciphertext`;
    },
    async signedIn(digests) {
      const rows=await sql`SELECT digest FROM maktab_live.sessions
        WHERE digest IN (SELECT jsonb_array_elements_text(${JSON.stringify(digests)}::jsonb)) AND expires>now()
        AND (tenant IS NULL OR EXISTS(SELECT 1 FROM maktab_live.organizations o WHERE o.id=tenant AND o.enabled))`;
      return new Set(rows.map(row=>row.digest));
    },
    async source() {
      const found=await blobs.get("source/"+room);
      if(!found || found.size>25000000) throw Error("missing");
      return new Uint8Array(await found.arrayBuffer());
    },
    async base(rev) {
      const found=await blobs.get(blob(room,rev));
      if(!found) throw Error("missing");
      return new Uint8Array(await found.arrayBuffer());
    },
    async since(rev,limit) {
      const rows=await sql`SELECT rev,id,encode(offer,'hex') AS offer,encode(data,'hex') AS data FROM maktab_live.changes
        WHERE room=${room} AND rev>${rev} ORDER BY rev LIMIT ${limit}`;
      return rows.map(row=>({rev:Number(row.rev),id:row.id,offer:bytesOf(row.offer),update:bytesOf(row.data)}));
    },
    async find(id) {
      const [row]=await sql`SELECT rev,subject,peer,counter,event->>'kind' AS kind,event->'put_back' IS NOT NULL AS put_back,event->'undone' IS NOT NULL AS undone,encode(data,'hex') AS data
        FROM maktab_live.changes WHERE room=${room} AND id=${id}`;
      return row?{rev:Number(row.rev),subject:row.subject,kind:row.kind,update:bytesOf(row.data),peer:Number(row.peer),counter:Number(row.counter),putBack:row.put_back,undone:row.undone}:null;
    },
    async writer(peer) {
      const [row]=await sql`SELECT subject FROM maktab_live.changes WHERE room=${room} AND peer=${peer} LIMIT 1`;
      return row?.subject??null;
    },
    /** One statement: the row of the change and the new number of the room, or neither. `written`
        has the policy as it is under the lock of the row, whatever the room read before. The table
        of mentions is only in the statement when somebody is named. */
    async commit({rev,id,subject,digest,kind,peer,counter,offer,update,bytes,conflicts=[],restored=[],thread=id,mentions=[],editorOnly,restoredFrom,putBack,undone,grant}) {
      // The database takes no zero character in JSON.
      const clean=(value:string|null)=>value && value.replaceAll("\0","\ufffd");
      const event={kind,...conflicts.length && {conflicts:conflicts.map(c=>({...c,lost:clean(c.lost),kept:clean(c.kept)}))},
        ...restored.length && {restored:restored.map(r=>({...r,lost:clean(r.lost)}))},...editorOnly && {editor_only:true},...putBack && {put_back:true},...undone && {undone:true},...grant && {grant}};
      const change=part`WITH written AS (
          UPDATE maktab_live.rooms SET rev=rev+1,bytes=${bytes}
          WHERE id=${room} AND rev=${rev-1} AND purge_after IS NULL
          AND EXISTS(SELECT 1 FROM maktab_live.sessions s WHERE s.digest=${digest??""} AND s.expires>now()
            AND (s.tenant IS NULL OR EXISTS(SELECT 1 FROM maktab_live.organizations o WHERE o.id=s.tenant AND o.enabled)))
          RETURNING rev,policy),
        change AS (
          INSERT INTO maktab_live.changes(room,rev,id,subject,event,peer,counter,offer,data)
          SELECT ${room}::uuid,rev,${id}::uuid,${subject}::text,${JSON.stringify(event)}::jsonb,${peer}::bigint,${counter}::bigint,
            decode(${hex(offer)},'hex'),decode(${hex(update)},'hex') FROM written RETURNING room,id,rev)`;
      const [row]=await (mentions.length?join(sql,change,part`,
        named AS (
          INSERT INTO maktab_live.mentions(room,comment,thread,subject)
          SELECT change.room,change.id,${thread}::uuid,m.subject
          FROM change,written,jsonb_array_elements_text(${JSON.stringify(mentions)}::jsonb) AS m(subject)
          WHERE m.subject<>${subject} AND maktab_live.role_of(written.policy,m.subject,clock_timestamp()) IS NOT NULL
          ON CONFLICT DO NOTHING RETURNING subject)
        SELECT written.policy,(SELECT coalesce(jsonb_agg(subject),'[]') FROM named) AS mentions FROM change,written`)
        :restoredFrom!==undefined?join(sql,change,part`,
        version AS (INSERT INTO maktab_live.versions(room,rev,kind,subject,restored_from)
          SELECT room,rev,'restore',${subject}::text,${restoredFrom}::bigint FROM change RETURNING rev)
        SELECT written.policy FROM change,written,version`)
        :join(sql,change,part` SELECT written.policy FROM change,written`));
      return row?{policy:row.policy,mentions:row.mentions??[]}:null;
    },
    async conflicts(limit) {
      const rows=await sql`SELECT c.rev,c.subject,jsonb_agg(x.value ORDER BY x.ordinality) AS conflicts
        FROM maktab_live.changes c,jsonb_array_elements(c.event->'conflicts') WITH ORDINALITY x
        WHERE c.room=${room} AND c.event->'conflicts' IS NOT NULL AND NOT EXISTS(SELECT 1 FROM maktab_live.changes r
          WHERE r.room=c.room AND r.rev>c.rev AND r.event->'restored' IS NOT NULL
          AND r.event->'restored' @> jsonb_build_array(x.value-'kept'))
        GROUP BY c.rev,c.subject ORDER BY c.rev DESC LIMIT ${limit}`;
      return rows.map(row=>({rev:Number(row.rev),subject:row.subject,conflicts:row.conflicts}));
    },
    async contested() {
      const rows=await sql`SELECT x->>'target' AS target,x->>'cell' AS cell,max(c.rev) AS rev
        FROM maktab_live.changes c,jsonb_array_elements(c.event->'conflicts') x
        WHERE c.room=${room} AND c.event->'conflicts' IS NOT NULL GROUP BY 1,2`;
      return rows.map(({target,cell,rev})=>({target,cell,rev:Number(rev)}));
    },
    async revisions(ops) {
      const rows=await sql`SELECT coalesce((SELECT c.rev FROM maktab_live.changes c
          WHERE c.room=${room} AND c.peer=o.peer AND c.counter<=o.counter ORDER BY c.counter DESC LIMIT 1),0) AS rev
        FROM ROWS FROM(jsonb_to_recordset(${JSON.stringify(ops)}::jsonb) AS (peer bigint,counter bigint)) WITH ORDINALITY o(peer,counter,at)
        ORDER BY o.at`;
      return rows.map(row=>Number(row.rev));
    },
    async versions(limit,before) {
      const rows=await sql`SELECT rev,kind,label,subject,restored_from,created_at FROM maktab_live.versions
        WHERE room=${room} AND (${before??null}::bigint IS NULL OR rev<${before??null}::bigint) ORDER BY rev DESC LIMIT ${limit}`;
      return rows.map(row=>({rev:Number(row.rev),kind:row.kind,label:row.label??undefined,subject:row.subject??undefined,
        restoredFrom:row.restored_from===null?undefined:Number(row.restored_from),at:new Date(row.created_at).getTime()}));
    },
    /** A name replaces an older one of the same version. A version that is there already is none anew. */
    async keepVersion({rev,label,subject}) {
      await (label?sql`INSERT INTO maktab_live.versions(room,rev,kind,label,subject) VALUES(${room},${rev},'named',${label},${subject})
          ON CONFLICT(room,rev) DO UPDATE SET label=EXCLUDED.label,subject=EXCLUDED.subject,
            kind=CASE WHEN versions.kind='restore' THEN 'restore' ELSE 'named' END`
        :sql`INSERT INTO maktab_live.versions(room,rev,kind) VALUES(${room},${rev},'auto') ON CONFLICT DO NOTHING`);
    },
    async later(rev) {
      const rows=await sql`SELECT peer,min(counter) AS counter FROM maktab_live.changes WHERE room=${room} AND rev>${rev} GROUP BY peer`;
      return rows.map(row=>({peer:Number(row.peer),counter:Number(row.counter)}));
    },
    async mentioned(subject,limit,last) {
      const at=last?.at??null, comment=last?.comment??null;
      const rows=await sql`SELECT thread,comment,(extract(epoch FROM created_at)*1000000)::bigint::text AS at FROM maktab_live.mentions
        WHERE room=${room} AND subject=${subject} AND seen_at IS NULL AND (${at}::bigint IS NULL
          OR (created_at,comment)<(timestamptz 'epoch'+${at}::bigint*interval '1 microsecond',${comment}::uuid))
        ORDER BY created_at DESC,comment DESC LIMIT ${limit}`;
      return rows.map(({thread,comment,at})=>({thread,comment,at}));
    },
    async seen(subject,comment) {
      await sql`UPDATE maktab_live.mentions SET seen_at=now()
        WHERE room=${room} AND subject=${subject} AND comment=${comment} AND seen_at IS NULL`;
    },
    async checkpoint(mark:Mark,bytes,previous) {
      await blobs.put(blob(room,mark.rev),bytes);
      await sql`UPDATE maktab_live.rooms SET checkpoint=${JSON.stringify(mark)}::jsonb WHERE id=${room} AND purge_after IS NULL`;
      if(previous) await blobs.delete(blob(room,previous));
    },
    /** In an organization, a change of access and its record in the audit log are one statement. */
    async policy(policy,rev,event) {
      const tenant=event && organizationOf(policy.owner);
      const change=part`WITH changed AS (UPDATE maktab_live.rooms SET policy=${JSON.stringify(policy)}::jsonb,
        purge_after=CASE WHEN ${!!policy.stopped}::boolean THEN now() ELSE NULL END
        WHERE id=${room} AND rev=${rev} AND purge_after IS NULL RETURNING id)`;
      const rows=await (tenant?logged(sql,tenant,{...event,outcome:"success",target:room},r=>join(sql,change,part`,
        logged AS (INSERT INTO maktab_live.audit_events(tenant,seq,prev,time_ms,actor,event,target,outcome,policy,op,hash)
          SELECT ${tenant}::uuid,${r.seq}::bigint,decode(${r.prev},'hex'),${r.time_ms}::bigint,${r.actor}::uuid,${r.event}::text,${r.target}::uuid,
            ${r.outcome}::text,${r.policy}::integer,${r.op}::uuid,decode(${r.hash},'hex') FROM changed)
        SELECT id FROM changed`)):join(sql,change,part` SELECT id FROM changed`));
      return rows.length===1;
    },
  };
}

/** Put a new document up. The key is noted first, so a request that breaks off leaves nothing behind. */
export async function share(sql:Sql,blobs:Blobs,id:string,owner:string,app:string,bytes:number,copy:Uint8Array,mark:Mark,source?:Source & {bytes:Uint8Array}) {
  const policy={owner,grants:{},links:{}};
  await sql`INSERT INTO maktab_live.uploads(id) VALUES(${id})`;
  await blobs.put(blob(id,0),copy);
  if(source && !await blobs.put("source/"+id,source.bytes,{onlyIf:{etagDoesNotMatch:"*"}})) throw Error("conflict");
  try {
    const [created]=await sql`INSERT INTO maktab_live.rooms(id,owner,state,policy,bytes,checkpoint,
        source_sha256,source_format,manifest_digest,import_profile,source_bytes)
      SELECT id,${owner}::text,${JSON.stringify({app})}::jsonb,${JSON.stringify(policy)}::jsonb,${bytes}::bigint,${JSON.stringify(mark)}::jsonb,
        ${source?.sha256??null},${source?.format??null},${source?.manifest??null},${source?"native-review":"visible-only"},${source?.bytes.length??null}::bigint
      FROM maktab_live.uploads WHERE id=${id} AND created_at>now()-interval '1 hour' RETURNING id`;
    if(!created) throw Error("expired");
  } catch(error:any) {
    // Only a definitive refusal permits immediate deletion. After an unknown SQL
    // outcome the sweeper looks for a committed room first.
    if(error.code==="MK413" || error.code==="MK429") {
      await blobs.delete(blob(id,0));
      if(source) await blobs.delete("source/"+id);
      await sql`DELETE FROM maktab_live.uploads WHERE id=${id}`;
    }
    throw error;
  }
  await sql`DELETE FROM maktab_live.uploads WHERE id=${id}`.catch(()=>console.warn("live.upload.cleanup.pending"));
}

/** Every hour: sessions that ended, uploads that broke off, and rooms whose time in Trash is over. */
export async function sweep(sql:Sql,blobs:Blobs) {
  await sql`DELETE FROM maktab_live.sessions WHERE expires<=now()`;
  await sql`DELETE FROM maktab_live.recovery_envelopes e USING maktab_live.rooms r
    WHERE r.id=e.room AND r.owner<>e.subject AND maktab_live.role_of(r.policy,e.subject,now()) IS DISTINCT FROM 'editor'`;
  const abandoned=await sql`SELECT u.id,r.id IS NULL AS orphan FROM maktab_live.uploads u
    LEFT JOIN maktab_live.rooms r ON r.id=u.id WHERE u.created_at<now()-interval '24 hours' LIMIT 100`;
  for(const {id,orphan} of abandoned) {
    if(orphan) await blobs.delete([blob(id,0),"source/"+id]);
    await sql`DELETE FROM maktab_live.uploads WHERE id=${id}`;
  }
  const due=await sql`SELECT id FROM maktab_live.rooms WHERE purge_after<=now() LIMIT 100`;
  for(const {id} of due) {
    const copies=await blobs.list({prefix:"checkpoint/"+id+"/"});
    await blobs.delete([blob(id,0),"source/"+id,...copies.objects.map(({key})=>key)]);
    await sql`DELETE FROM maktab_live.rooms WHERE id=${id} AND purge_after<=now()`;
  }
}
