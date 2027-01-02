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
  "access", "audit", "auth", "collaboration", "document", "files", "host",
  "launcher", "live-parity", "migration", "room", "versions", "wire",
]) {
  const label = suite + ".test.ts";
  files.set(resolve("workers/cloud-server/tests", label), label);
}

const engines = ["chromium", "firefox", "webkit"];
const number = value => Number.isSafeInteger(value) && value >= 0 ? value : "?";
const limit = 32;

// Where in the suite itself it stopped, innermost first: numbers from the frames of this very file, and
// one of three words. Node also names the place where the test is `declared`, which the row has already.
// Messages, selectors, values and paths are read for nothing else.
function site(error, file, declared) {
  const at = [];
  let kind = "error";
  for (let depth = 0; file && depth < 4 && error && typeof error === "object"; depth++, error = error.cause) {
    if (error.code === "ERR_ASSERTION") kind = "assert";
    else if (kind === "error" && (error.name === "TimeoutError" || error.failureType === "testTimeoutFailure")) kind = "timeout";
    if (typeof error.stack !== "string") continue;
    for (const line of error.stack.slice(-8000).split("\n")) {
      const frame = /^\s*at .*?([\w.-]+):(\d{1,6}):(\d{1,6})\)?$/.exec(line);
      if (frame?.[1] !== file) continue;
      const place = Number(frame[2]) + ":" + Number(frame[3]);
      if (at.length < 4 && place !== declared && !at.includes(place)) at.push(place);
    }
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
    const where = kind === "case" ? site(data.details?.error, file, `${data.line}:${data.column}`) : "";
    rows.push(`FAIL ${engine ? engine + " " : ""}${kind} #${number(data.testNumber)} ${location}${where}\n`);
  }
  if (counts) {
    const fields = ["tests", "passed", "failed", "cancelled", "skipped", "todo"];
    yield fields.map(field => `${field} ${number(counts[field])}`).join(" ") + "\n";
  }
  if (failures > limit) yield `${failures - limit} more failures omitted\n`;
  yield* rows;
}
