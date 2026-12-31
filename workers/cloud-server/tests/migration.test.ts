import { execFileSync, spawnSync } from "node:child_process";
import { readFileSync } from "node:fs";
import test from "node:test";
import assert from "node:assert/strict";

const script="scripts/db/migrate-neon.mjs";
/** Run the script. `lacking` is what a database in place of Neon says is missing. */
function run(mode:string,lacking?:string[]) {
  const driver=`import M from "node:module"; const load=M._load;
    class Client{ async connect(){} async end(){} async query(q){ console.log("QUERY "+q.split("\\n")[0]); return {rows:q.startsWith("WITH")?JSON.parse(process.env.LACKING):[]}; } }
    M._load=(name,...rest)=>name==="@neondatabase/serverless"?{Client}:load(name,...rest);`;
  const LACKING=JSON.stringify((lacking??[]).map(missing=>({missing})));
  const {status,stdout,stderr}=spawnSync(process.execPath,[...lacking?["--import","data:text/javascript,"+encodeURIComponent(driver)]:[],script,mode],{
    encoding:"utf8",env:{...process.env,LACKING,DATABASE_URL:lacking?"postgresql://do-not-print@x.neon.tech/db":"invalid://do-not-print"}});
  assert.doesNotMatch(stdout+stderr,/do-not-print/);
  return {status,stdout,stderr};
}
test("the check before a deploy asks for every object of the schema, and only reads",() => {
  const {status,stdout}=run("--check-sql");
  assert.equal(status,0);
  for(const [kind,name,place] of [["table","mentions"],["index","live_mentioned","mentions"],["index","live_conflicts","changes"],
    ["index","live_restored","changes"],["trigger","change_guard","changes"],["trigger","live_limit","rooms"],["column","offer","changes"]])
    assert.ok(stdout.includes(`('${kind}','${name}',${place?`'${place}'`:"NULL::text"},`),name);
  // One that takes arguments is asked for like the others.
  assert.match(stdout,/\('function','role_of',NULL::text,/);
  // The rule itself, so that an older one does not pass.
  assert.match(stdout,/\('function','guard_change',NULL::text,'[^;]*;[\s\S]*editor_only/);
  const questions=stdout.replace(/'(?:[^']|'')*'/g,"''");
  assert.doesNotMatch(questions,/INSERT|UPDATE|DELETE|CREATE|ALTER|DROP/);
  assert.match(questions,/^WITH[^;]*;\s*$/);
});
test("the check knows every column, however the schema writes them",() => {
  const {stdout}=run("--check-sql");
  const columns:Record<string,string[]>={};
  for(const [,column,table] of stdout.matchAll(/^  \('column','(\w+)','(\w+)',/gm)) (columns[table]??=[]).push(column);
  assert.deepEqual(columns,{
    settings:["singleton","documents","file_bytes","trash_days"],
    organizations:["id","handle","issuer","client_id","domains","admins","enabled"],
    sessions:["digest","subject","expires","tenant","mfa"],
    audit_events:["tenant","seq","prev","time_ms","actor","event","target","outcome","policy","op","hash"],
    owners:["subject","active"],
    uploads:["id","created_at"],
    rooms:["id","owner","rev","state","policy","bytes","purge_after",
      "checkpoint","import_profile","source_format","source_sha256","manifest_digest","source_bytes"],
    changes:["room","rev","id","subject","event","committed_at","peer","counter","offer","data"],
    mentions:["room","comment","thread","subject","created_at","seen_at"],
    versions:["room","rev","kind","label","subject","restored_from","created_at"],
    recovery_envelopes:["room","subject","generation","material"],
    recovery_branches:["room","subject","generation","branch","ciphertext"],
  });
});
test("a database that lacks something fails the check, and one that cannot be asked does too",() => {
  const good=run("--check",[]);
  assert.deepEqual([good.status,good.stderr],[0,""]);
  assert.match(good.stdout,/^QUERY BEGIN READ ONLY\nQUERY WITH .*\nQUERY ROLLBACK\nschema\.check\.complete\n$/);
  const bad=run("--check",["table mentions","function guard_change"]);
  assert.equal(bad.status,1);
  assert.equal(bad.stderr,"missing table mentions\nmissing function guard_change\nschema.check.failed\n");
  assert.deepEqual(run("--check"),{status:1,stdout:"",stderr:"schema.check.failed\n"});
  assert.equal(run("--chekc").status,2);
});
test("a deploy checks the schema first",() => {
  const {scripts}=JSON.parse(readFileSync("workers/cloud-server/package.json","utf8"));
  assert.equal(scripts["check-schema"],"node ../../scripts/db/migrate-neon.mjs --check");
  assert.match(scripts.deploy,/^npm run check-schema && wrangler deploy /);
});
test("dry run prints the deployed schema verbatim without a database", () => {
  const sql = readFileSync("workers/cloud-server/schema.sql","utf8");
  const output = execFileSync(process.execPath,["scripts/db/migrate-neon.mjs","--dry-run"],{
    encoding:"utf8",env:{...process.env,DATABASE_URL:"invalid://do-not-connect"}
  });
  assert.ok(output.includes(sql));
  assert.match(output,/estimated cost/i);
  assert.match(sql,/IF NOT EXISTS/i);
  assert.match(sql,/25000000/);
  assert.doesNotMatch(output,/do-not-connect/);
});
