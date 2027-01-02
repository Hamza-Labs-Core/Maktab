// The sole node --test reporter for shared-nosos and cloud-dry-run. Keep Node in
// charge of exit status. Never forward names, diagnostics, stdio or error text.
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";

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

// The frames of an error, without its message. A message can have lines that look like frames, with any
// path and number, so the stack counts only if it begins with just this message, and up to the first line
// that is no frame. Playwright puts the message first, and everything else a name and perhaps a code.
function frames({ message, stack }) {
  if (typeof message !== "string" || typeof stack !== "string") return [];
  const name = /^[\w$.]*(?: \[\w+\])?(?:: )?/.exec(stack)[0].length;
  const start = [0, name].find(at => stack.startsWith(message, at) && ["\n", undefined].includes(stack[at + message.length]));
  if (start === undefined) return [];
  const lines = stack.slice(start + message.length, start + message.length + 8000).split("\n").slice(1);
  const end = lines.findIndex(line => !/^\s+at /.test(line));
  return end < 0 ? lines : lines.slice(0, end);
}

// How long each line of a suite is. Nothing else of it is kept. Without it no position can be checked.
const lengths = new Map();
function exists(path, line, column) {
  if (!lengths.has(path)) {
    let lines = [];
    try { lines = readFileSync(path, "utf8").split(/\r\n|[\n\r\u2028\u2029]/).map(text => text.length); } catch { /* No positions. */ }
    lengths.set(path, lines);
  }
  return line > 0 && column > 0 && column <= lengths.get(path)[line - 1] + 1;
}

// Where in the suite itself it stopped, innermost first: numbers from the frames of this very file, and
// one of three words. Node also names the place where the test is `declared`, which the row has already.
// Messages, selectors, values and paths are read for nothing else. `path` is the whole path of the suite.
// The message of an error can have been cut after the stack was made. If it was cut right before lines that
// look like frames, they pass for frames. So if the suite does not have one of the places, none of that stack
// counts.
function site(error, path, declared) {
  const at = [], own = [path, pathToFileURL(path).href];
  let kind = "error";
  for (let depth = 0; depth < 4 && error && typeof error === "object"; depth++, error = error.cause) {
    if (error.code === "ERR_ASSERTION") kind = "assert";
    else if (kind === "error" && (error.name === "TimeoutError" || error.failureType === "testTimeoutFailure")) kind = "timeout";
    const places = [];
    for (const line of frames(error)) {
      const frame = /^\s+at (.*):(\d+):(\d+)\)?$/.exec(line);
      if (!frame || !own.some(name => [name, "async " + name].includes(frame[1]) || frame[1].endsWith(" (" + name))) continue;
      places.push([Number(frame[2]), Number(frame[3])]);
    }
    if (!places.every(([line, column]) => exists(path, line, column))) continue;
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
    const where = file && kind === "case" ? site(data.details?.error, data.file, `${data.line}:${data.column}`) : "";
    rows.push(`FAIL ${engine ? engine + " " : ""}${kind} #${number(data.testNumber)} ${location}${where}\n`);
  }
  if (counts) {
    const fields = ["tests", "passed", "failed", "cancelled", "skipped", "todo"];
    yield fields.map(field => `${field} ${number(counts[field])}`).join(" ") + "\n";
  }
  if (failures > limit) yield `${failures - limit} more failures omitted\n`;
  yield* rows;
}
