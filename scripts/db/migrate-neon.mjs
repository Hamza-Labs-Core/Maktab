import { readFileSync } from "node:fs";
import { createRequire } from "node:module";

const root = new URL("../../workers/cloud-server/",import.meta.url);
const sql = readFileSync(new URL("schema.sql",root),"utf8");
const [mode,...rest] = process.argv.slice(2);
if (rest.length || !["--dry-run","--apply"].includes(mode)) {
  console.error("Choose --dry-run or --apply");
  process.exitCode=2;
} else if (mode==="--dry-run") {
  console.log("-- No connection. Estimated cost $0 for this dry run.");
  console.log("-- Apply estimate at $0.106/CU-hour, assuming 1 CU for 60 s, $0.00177 plus storage.");
  process.stdout.write(sql);
} else {
  // Load the driver only in explicit apply mode. Never log the URL or SQL errors.
  try {
    const url = new URL(process.env.DATABASE_URL);
    if (!["postgres:","postgresql:"].includes(url.protocol) || !url.hostname.endsWith(".neon.tech")) throw Error();
    const { Client } = createRequire(new URL("package.json",root))("@neondatabase/serverless");
    const client = new Client({connectionString:url.href});
    await client.connect();
    try { await client.query(sql); } finally { await client.end(); }
    console.log("migration.complete");
  } catch {
    console.error("migration.failed");
    process.exitCode=1;
  }
}
