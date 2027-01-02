// Loaded into the process of every suite that failure-tail.mjs reports on, with --import. It notes where in
// the suite an error was made, as numbers from the engine, while the stack is being made. The text of a stack
// cannot say that: a message comes before the frames, can look just like them, and can be cut afterwards.
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";

export function witness(suite) {
  const made = new WeakMap();
  const own = site => {
    const name = site.getFileName(), line = site.getLineNumber(), column = site.getColumnNumber();
    if (typeof name !== "string" || !line || !column) return [];
    return (name.startsWith("file:") ? fileURLToPath(name) : name) === suite ? [[line, column]] : [];
  };

  // What Node writes as well, and on the way the places of this very error.
  function format(error, sites) {
    let stack = "Error";
    try { stack = Error.prototype.toString.call(error); } catch { /* It has no words. */ }
    if (sites.length) stack += "\n    at " + sites.join("\n    at ");
    try { made.set(error, sites.flatMap(own)); } catch { /* Then no place is reported. */ }
    return stack;
  }

  // Where in the suite this error comes from, innermost first. Playwright makes its errors where the answer
  // arrives, outside the suite, and then writes the frames of the call into the text. Nothing but that text ties
  // these to the error, so it has no place here. A message that was cut could pass for the frames of any call.
  function places(error) {
    void error.stack;
    return made.get(error) ?? [];
  }
  return { format, places };
}

// Node hands the properties of an error to the reporter, those of its prototype too, and asks getters first.
if (process.argv[1]) {
  const { format, places } = witness(resolve(process.argv[1]));
  Error.prepareStackTrace = format;
  Object.defineProperty(Error.prototype, "suiteSites", { configurable: true, get() { return places(this); } });
}
