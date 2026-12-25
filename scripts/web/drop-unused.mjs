/**
 * Take out of the launcher what no page can reach. `wasm-streams`, which comes with Leptos,
 * gives the script three classes. Nothing here uses them, but whatever a module gives its
 * script stays in it, with all the code behind it.
 *
 *   node drop-unused.mjs classes <folder>   before wasm-opt, which then leaves that code out
 *   node drop-unused.mjs imports <folder>   after it: what only that code took from the script
 *
 * The folder has maktab-web.js and maktab-web_bg.wasm. Anything unexpected stops the build.
 */

import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { leb, sections, sized, toLeb } from "./shorten-imports.mjs";

const UNUSED = ["IntoUnderlyingByteSource", "IntoUnderlyingSink", "IntoUnderlyingSource"];

/** The script and the module without the classes that nothing uses. */
export function dropClasses(script, wasm) {
  let text = script;
  const cut = (pattern, what) => {
    const found = [...text.matchAll(pattern)];
    if (found.length !== 1) throw Error(`${found.length} times in the script: ${what}`);
    text = text.replace(pattern, "");
  };
  for (const name of UNUSED) {
    cut(new RegExp(String.raw`(?:^/\*\*(?:(?!\*/)[^])*\*/\n)?^export class ${name} \{\n[^]*?^\}\n`, "gm"), "class " + name);
    cut(new RegExp(String.raw`^if \(Symbol\.dispose\) ${name}\.[^\n]*;\n`, "gm"), name + " at its end");
    cut(new RegExp(String.raw`^const ${name}Finalization = [^;]*;\n`, "gm"), name + "Finalization");
  }
  // What still names one of them uses it.
  const used = /^.*IntoUnderlying.*$/im.exec(text);
  if (used) throw Error("Still used: " + used[0].trim());

  const isUnused = name => UNUSED.some(of => name.replace(/^__wbg_/, "").startsWith(of.toLowerCase() + "_"));
  const before = WebAssembly.Module.exports(new WebAssembly.Module(wasm));
  for (const of of UNUSED) {
    if (!before.some(({ name }) => name === `__wbg_${of.toLowerCase()}_free`)) throw Error("Not in the module: " + of);
  }
  const parts = [wasm.subarray(0, 8)];
  for (const [kind, body] of sections(wasm)) {
    let content = body;
    if (kind === 7) {
      let [count, at] = leb(body, 0);
      const kept = [];
      for (; count > 0; count--) {
        const [size, start] = leb(body, at);
        // After the name comes one byte for what it is, and its number.
        const end = leb(body, start + size + 1)[1];
        if (!isUnused(body.subarray(start, start + size).toString())) kept.push(body.subarray(at, end));
        at = end;
      }
      if (at !== body.length) throw Error("More in the list of exports than exports");
      content = Buffer.concat([toLeb(kept.length), ...kept]);
    }
    parts.push(Buffer.from([kind]), sized(content));
  }
  const out = Buffer.concat(parts);
  const after = WebAssembly.Module.exports(new WebAssembly.Module(out));
  if (JSON.stringify(after) !== JSON.stringify(before.filter(({ name }) => !isUnused(name)))) {
    throw Error("The module gives something else than before");
  }
  return [text, out];
}

/** The script without the functions that the module does not take from it any more. */
export function dropImports(script, wasm) {
  const taken = new Set(WebAssembly.Module.imports(new WebAssembly.Module(wasm)).map(({ name }) => name));
  const kept = [];
  let end = null;
  for (const line of script.split("\n")) {
    if (end !== null) {
      // The function ends where a line is as far in as its first one.
      if (line.startsWith(end + "}")) {
        if (!line.endsWith(",")) throw Error("No end of a function: " + line);
        end = null;
      }
      continue;
    }
    const [, space, name] = /^( +)(__wb\w+): function\(.*\{$/.exec(line) ?? [];
    if (name && !taken.has(name)) end = space;
    else kept.push(line);
  }
  if (end !== null) throw Error("A function without an end");
  return kept.join("\n");
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) {
  const [, , what, dir] = process.argv;
  const [script, wasm] = ["maktab-web.js", "maktab-web_bg.wasm"].map(name => join(dir, name));
  const [text, module] = [readFileSync(script, "utf8"), readFileSync(wasm)];
  if (what === "classes") {
    const [kept, made] = dropClasses(text, module);
    writeFileSync(script, kept);
    writeFileSync(wasm, made);
  } else if (what === "imports") {
    writeFileSync(script, dropImports(text, module));
  } else {
    throw Error("Expected classes or imports");
  }
}
