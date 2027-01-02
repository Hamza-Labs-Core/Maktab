// Loaded into the process of every suite that failure-tail.mjs reports on, with --import. It notes where in
// the suite an error was made, as numbers from the engine, while the stack is being made. The text of a stack
// cannot say that: a message comes before the frames, can look just like them, and can be cut afterwards.
import { resolve, sep } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const playwright = `${sep}node_modules${sep}playwright-core${sep}`;
const limit = 1000;

function place(site) {
  const name = site.getFileName(), line = site.getLineNumber(), column = site.getColumnNumber();
  if (typeof name !== "string" || name.startsWith("node:") || !line || !column) return null;
  return { path: name.startsWith("file:") ? fileURLToPath(name) : name, line, column };
}

// Whether a line that Playwright wrote is for this very place.
function names(text, { path, line, column }) {
  return [path, pathToFileURL(path).href].some(name => {
    const at = `${name}:${line}:${column}`;
    return text === "    at " + at || text === "    at async " + at || (text.startsWith("    at ") && text.endsWith(` (${at})`));
  });
}

export function witness(suite) {
  const made = new WeakMap(), calls = new Map();
  const own = places => places.filter(({ path }) => path === suite).map(({ line, column }) => [line, column]);

  // What Node writes as well, and on the way the places of this error.
  function format(error, sites) {
    let stack = "Error";
    try { stack = Error.prototype.toString.call(error); } catch { /* It has no words. */ }
    if (sites.length) stack += "\n    at " + sites.join("\n    at ");
    try {
      const all = sites.map(place).filter(Boolean);
      made.set(error, own(all));
      // Playwright makes an error at the start of each call only for its frames, and keeps those outside itself.
      if (all[0]?.path.includes(playwright)) {
        const places = all.filter(({ path }) => !path.includes(playwright));
        const key = places.map(({ path, line, column }) => `${path}:${line}:${column}`).join("\n");
        if (own(places).length) {
          calls.delete(key);
          calls.set(key, places);
          if (calls.size > limit) calls.delete(calls.keys().next().value);
        }
      }
    } catch { /* Then there is no evidence, and no place is reported. */ }
    return stack;
  }

  // Where in the suite this error comes from, innermost first. Once a call failed, Playwright replaces the
  // stack by the message and the frames from its start. Those count only if all there is behind the message
  // is, line by line, one call that was seen here. With a message that was cut there is more, so nothing counts.
  function places(error) {
    const { message, stack } = error;
    const direct = made.get(error);
    if (direct?.length) return direct;
    if (typeof message !== "string" || typeof stack !== "string" || !stack.startsWith(message + "\n")) return [];
    const lines = stack.slice(message.length + 1).split("\n");
    for (const call of calls.values())
      if (call.length === lines.length && call.every((at, i) => names(lines[i], at))) return own(call);
    return [];
  }
  return { format, places };
}

// Node hands the properties of an error to the reporter, those of its prototype too, and asks getters first.
if (process.argv[1]) {
  const { format, places } = witness(resolve(process.argv[1]));
  Error.prepareStackTrace = format;
  Object.defineProperty(Error.prototype, "suiteSites", { configurable: true, get() { return places(this); } });
}
