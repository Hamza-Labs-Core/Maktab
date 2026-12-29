import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import test from "node:test";
import assert from "node:assert/strict";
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
