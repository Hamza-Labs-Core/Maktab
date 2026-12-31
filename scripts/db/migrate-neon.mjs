import { readFileSync } from "node:fs";
import { createRequire } from "node:module";

const root = new URL("../../workers/cloud-server/",import.meta.url);
const sql = readFileSync(new URL("schema.sql",root),"utf8");

/** The names of the columns in the body of a CREATE TABLE. Several can stand on one line, and a
    comma inside of parentheses separates nothing. */
function columnsOf(body) {
  const parts = [""];
  let depth = 0;
  for (const char of body.replace(/--.*/g,"")) {
    if (char==="(") depth++;
    if (char===")") depth--;
    if (char==="," && !depth) parts.push(""); else parts[parts.length-1] += char;
  }
  return parts.map(part => part.trim()).filter(part => part && !/^(PRIMARY|UNIQUE|CHECK|FOREIGN|CONSTRAINT|EXCLUDE)\b/i.test(part))
    .map(part => /^\w+/.exec(part)[0]);
}

/** One SELECT that names everything of schema.sql that a database does not have: one row for each.
    It is made from schema.sql, so it cannot fall behind. A function has to have the same body, or
    an older rule would pass for the new one. */
function lacks() {
  const found = [];
  const add = (kind,name,place,body) => found.push([kind,name,place,body]);
  const plain = sql.replaceAll("\r","");
  for (const [,table] of plain.matchAll(/CREATE TABLE IF NOT EXISTS maktab_live\.(\w+)/g)) add("table",table);
  for (const [,table,body] of plain.matchAll(/CREATE TABLE IF NOT EXISTS maktab_live\.(\w+)\s*\(([\s\S]*?)\n\);/g))
    for (const column of columnsOf(body)) add("column",column,table);
  for (const [,table,columns] of plain.matchAll(/ALTER TABLE maktab_live\.(\w+)([^;]*);/g))
    for (const [,column] of columns.matchAll(/ADD COLUMN IF NOT EXISTS (\w+)/g)) add("column",column,table);
  for (const [,index,table] of plain.matchAll(/CREATE (?:UNIQUE )?INDEX IF NOT EXISTS (\w+) ON maktab_live\.(\w+)/g)) add("index",index,table);
  for (const [,name,body] of plain.matchAll(/CREATE OR REPLACE FUNCTION maktab_live\.(\w+)\([^)]*\)[^$]*\$\$([\s\S]*?)\$\$/g)) add("function",name,undefined,body);
  for (const [,trigger,table] of plain.matchAll(/CREATE OR REPLACE TRIGGER (\w+)[^;]*? ON maktab_live\.(\w+)/g)) add("trigger",trigger,table);
  const text = value => value===undefined?"NULL::text":"'"+value.replaceAll("'","''")+"'";
  return `WITH needed(kind,name,place,body) AS (VALUES
${found.map(row => "  ("+Array.from({length:4},(_,i) => text(row[i])).join(",")+")").join(",\n")}),
rel AS (SELECT c.oid,c.relname,c.relkind FROM pg_catalog.pg_class c JOIN pg_catalog.pg_namespace s ON s.oid=c.relnamespace WHERE s.nspname='maktab_live')
SELECT n.kind||' '||coalesce(n.place||'.','')||n.name AS missing FROM needed n WHERE NOT CASE n.kind
  WHEN 'table' THEN EXISTS(SELECT 1 FROM rel WHERE relname=n.name AND relkind='r')
  -- Of a table that is missing, only the table is named.
  WHEN 'column' THEN NOT EXISTS(SELECT 1 FROM rel WHERE relname=n.place) OR EXISTS(SELECT 1 FROM rel JOIN pg_catalog.pg_attribute a ON a.attrelid=rel.oid
    WHERE relname=n.place AND attname=n.name AND NOT attisdropped)
  WHEN 'index' THEN EXISTS(SELECT 1 FROM rel JOIN pg_catalog.pg_index i ON i.indexrelid=rel.oid JOIN rel t ON t.oid=i.indrelid
    WHERE rel.relname=n.name AND t.relname=n.place AND i.indisvalid)
  WHEN 'trigger' THEN EXISTS(SELECT 1 FROM rel JOIN pg_catalog.pg_trigger t ON t.tgrelid=rel.oid
    WHERE relname=n.place AND tgname=n.name AND tgenabled<>'D')
  WHEN 'function' THEN EXISTS(SELECT 1 FROM pg_catalog.pg_proc p JOIN pg_catalog.pg_namespace s ON s.oid=p.pronamespace
    WHERE s.nspname='maktab_live' AND proname=n.name AND replace(prosrc,chr(13),'')=n.body) END
ORDER BY 1`;
}

const [mode,...rest] = process.argv.slice(2);
if (rest.length || !["--dry-run","--apply","--check","--check-sql"].includes(mode)) {
  console.error("Choose --dry-run, --apply, --check or --check-sql");
  process.exitCode=2;
} else if (mode==="--dry-run") {
  console.log("-- No connection. Estimated cost $0 for this dry run.");
  console.log("-- Apply estimate at $0.106/CU-hour, assuming 1 CU for 60 s, $0.00177 plus storage.");
  process.stdout.write(sql);
} else if (mode==="--check-sql") {
  // What --check asks, for psql. No connection.
  process.stdout.write(lacks()+";\n");
} else {
  // Load the driver only in the modes that connect. Never log the URL or SQL errors.
  const name = mode==="--check"?"schema.check":"migration";
  try {
    const url = new URL(process.env.DATABASE_URL);
    if (!["postgres:","postgresql:"].includes(url.protocol) || !url.hostname.endsWith(".neon.tech")) throw Error();
    const { Client } = createRequire(new URL("package.json",root))("@neondatabase/serverless");
    const client = new Client({connectionString:url.href});
    await client.connect();
    try {
      if (mode==="--apply") await client.query(sql);
      else {
        await client.query("BEGIN READ ONLY");
        const {rows} = await client.query(lacks());
        await client.query("ROLLBACK");
        // Names from schema.sql, and nothing that the database answered.
        for (const {missing} of rows) console.error("missing "+missing);
        if (rows.length) throw Error();
      }
    } finally { await client.end(); }
    console.log(name+".complete");
  } catch {
    console.error(name+".failed");
    process.exitCode=1;
  }
}
