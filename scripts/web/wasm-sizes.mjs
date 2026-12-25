/**
 * What the launcher consists of: the bytes of its code for each crate and each function, the
 * largest first. It only reads the module, which must still have the names of its functions, so
 * it is the one before wasm-opt. The shipped one is smaller, but in much the same proportions.
 *
 *   node wasm-sizes.mjs <module>
 */

import { readFileSync } from "node:fs";
import { pathToFileURL } from "node:url";
import { leb, sections } from "./shorten-imports.mjs";

/** The crate a function is from. A generic one of the standard library counts for its user. */
export function crateOf(name) {
  const crates = [...name.matchAll(/([A-Za-z_]\w*)\[[0-9a-f]+\]/g)].map(([, crate]) => crate);
  return crates.find(crate => !["core", "alloc", "std"].includes(crate)) ?? crates[0] ?? "other";
}

/** The name and the size of each function, the largest first. */
export function functionSizes(wasm) {
  const module = new WebAssembly.Module(wasm);
  const first = WebAssembly.Module.imports(module).filter(({ kind }) => kind === "function").length;
  const sizes = [];
  const names = new Map();
  for (const [kind, body] of sections(wasm)) {
    if (kind === 10) {
      let [count, at] = leb(body, 0);
      for (; count > 0; count--) {
        const [size, start] = leb(body, at);
        sizes.push(size);
        at = start + size;
      }
    } else if (kind === 0) {
      const [length, from] = leb(body, 0);
      if (body.subarray(from, from + length).toString() !== "name") continue;
      for (let at = from + length; at < body.length;) {
        const part = body[at];
        const [size, start] = leb(body, at + 1);
        at = start + size;
        if (part !== 1) continue;
        let [count, place] = leb(body, start);
        for (; count > 0; count--) {
          const [index, next] = leb(body, place);
          const [long, text] = leb(body, next);
          names.set(index, body.subarray(text, text + long).toString());
          place = text + long;
        }
      }
    }
  }
  return sizes
    .map((size, index) => [names.get(first + index) ?? "function " + (first + index), size])
    .sort((a, b) => b[1] - a[1]);
}

export function sizeList(wasm) {
  const functions = functionSizes(wasm);
  const crates = new Map();
  for (const [name, size] of functions) {
    const crate = crateOf(name);
    crates.set(crate, (crates.get(crate) ?? 0) + size);
  }
  const lines = list => list.map(([name, size]) => `${String(size).padStart(9)}  ${name}`).join("\n");
  return `Crates\n${lines([...crates].sort((a, b) => b[1] - a[1]))}\n\nFunctions\n${lines(functions)}\n`;
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) {
  process.stdout.write(sizeList(readFileSync(process.argv[2])));
}
