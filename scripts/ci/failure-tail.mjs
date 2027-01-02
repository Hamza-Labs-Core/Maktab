// The sole node --test reporter for shared-nosos and cloud-dry-run. Keep Node in
// charge of exit status. Never forward names, diagnostics, stdio or error text.
import { resolve } from "node:path";

const live = "live.spec.mjs";
const panel = "live-panel.spec.ts";
const files = new Map([
  [resolve("tests/shared-notes", live), live],
  [resolve("tests/shared-notes", panel), panel],
]);
for (const suite of [
  "access", "audit", "auth", "collaboration", "device", "document", "files", "host",
  "launcher", "live-parity", "migration", "room", "versions", "wire",
]) {
  const label = suite + ".test.ts";
  files.set(resolve("workers/cloud-server/tests", label), label);
}

const engines = ["chromium", "firefox", "webkit"];
const number = value => Number.isSafeInteger(value) && value >= 0 ? value : "?";
const limit = 32;

// Where in the suite itself it stopped, innermost first: numbers that error-sites.mjs took from the engine in
// the process of the suite, and one of three words. Node also names the place where the test is `declared`,
// which the row has already. The text of a stack is never read: a message can look just like frames, and no
// parser can tell them apart once it was cut. Without that evidence the row has no place.
function site(error, declared) {
  const at = [];
  let kind = "error";
  for (let depth = 0; depth < 4 && error && typeof error === "object"; depth++, error = error.cause) {
    if (error.code === "ERR_ASSERTION") kind = "assert";
    else if (kind === "error" && (error.name === "TimeoutError" || error.failureType === "testTimeoutFailure")) kind = "timeout";
    const places = Object.hasOwn(error, "suiteSites") ? error.suiteSites : [];
    if (!Array.isArray(places) || !places.every(place => Array.isArray(place) && place.length === 2 && place.every(value => Number.isSafeInteger(value) && value > 0))) continue;
    for (const place of places.map(([line, column]) => line + ":" + column))
      if (at.length < 4 && place !== declared && !at.includes(place)) at.push(place);
  }
  return at.length ? ` ${kind} at ${at.join(" ")}` : "";
}

export default async function* failureTail(events) {
  const rows = [];
  let browser, counts;
  let failures = 0;
  for await (const { type, data } of events) {
    // start/pass/fail are in declaration order. Panel tests nest under a
    // browser, while live.spec puts the browser first in each top-level name.
    if (type === "test:start" && data.nesting === 0 && files.get(data.file) === panel) {
      browser = engines.find(engine => data.name === engine);
    }
    if (type === "test:summary" && !data.file) counts = data.counts;
    if (type !== "test:fail" || data.todo !== undefined || data.skip !== undefined) continue;
    failures++;
    if (rows.length === limit) continue;

    const file = files.get(data.file);
    let engine;
    if (file === panel && (data.nesting > 0 || data.name === browser)) engine = browser;
    if (file === live && typeof data.name === "string") {
      engine = engines.find(value => data.name.startsWith(value + " "));
    }
    // The ordinal distinguishes parameterized cases declared on the same line.
    const location = file ? `${file}:${number(data.line)}:${number(data.column)}` : "unknown";
    const kind = data.details?.error?.failureType === "subtestsFailed" ? "group" : "case";
    const where = file && kind === "case" ? site(data.details?.error, `${data.line}:${data.column}`) : "";
    rows.push(`FAIL ${engine ? engine + " " : ""}${kind} #${number(data.testNumber)} ${location}${where}\n`);
  }
  if (counts) {
    const fields = ["tests", "passed", "failed", "cancelled", "skipped", "todo"];
    yield fields.map(field => `${field} ${number(counts[field])}`).join(" ") + "\n";
  }
  if (failures > limit) yield `${failures - limit} more failures omitted\n`;
  yield* rows;
}
