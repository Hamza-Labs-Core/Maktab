/**
 * Make the launcher smaller to download without changing what it does. wasm-bindgen gives
 * every function that the module takes from its script a long name with a random ending, which
 * is written in both files and does not compress. Here they get names of one to three letters.
 * The notes about the build that are left in the module, and the comments and the space at the
 * start of the lines of the script, go too. A comment with a license may not go: with one the
 * build stops, and it needs a place where people can read it.
 *
 *   node shorten-imports.mjs <folder with maktab-web.js and maktab-web_bg.wasm>
 */

import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

/** The parts of a module: the kind of each, and what is in it. */
export function* sections(wasm) {
  let at = 8;
  while (at < wasm.length) {
    const kind = wasm[at];
    const [size, start] = leb(wasm, at + 1);
    yield [kind, wasm.subarray(start, start + size)];
    at = start + size;
  }
}

/** A number of the module, and where it ends. */
export function leb(bytes, at) {
  let value = 0;
  for (let shift = 0; ; shift += 7) {
    const byte = bytes[at++];
    value += (byte & 127) * 2 ** shift;
    if (byte < 128) return [value, at];
  }
}

export function toLeb(value) {
  const out = [];
  do {
    out.push((value & 127) | (value > 127 ? 128 : 0));
    value >>>= 7;
  } while (value);
  return Buffer.from(out);
}

export const sized = bytes => Buffer.concat([toLeb(bytes.length), bytes]);

/** Where the type of an import ends that starts at `at`, after its names. */
function pastType(bytes, at) {
  const kind = bytes[at++];
  if (kind === 0) return leb(bytes, at)[1];
  if (kind === 3) return at + 2;
  // A table says first what is in it.
  if (kind === 1) at += 1;
  else if (kind !== 2) throw Error("Unknown kind of import: " + kind);
  const [limits, from] = leb(bytes, at);
  const past = leb(bytes, from)[1];
  return limits & 1 ? leb(bytes, past)[1] : past;
}

/** The script and the module with short names for what one takes from the other. */
export function shorten(script, wasm) {
  const license = /^.*(?:\/\*!|@license|@preserve|spdx-license-identifier|licensed under|copyright).*$/im.exec(script);
  if (license) throw Error("A license in the script: " + license[0].trim());
  const module = new WebAssembly.Module(wasm);
  const names = [...new Set(WebAssembly.Module.imports(module).map(({ name }) => name))];
  const taken = names.filter(name => name.startsWith("__wb"));
  const short = new Map(taken.map((name, index) => [name, "_" + index.toString(36)]));
  for (const name of short.values()) if (names.includes(name)) throw Error("Taken already: " + name);
  const seen = new Set();
  const text = script
    .replace(/^ *\/\*\*?[^]*?\*\/\n/gm, "")
    .replace(/^ +/gm, "")
    .replace(/(?<![\w$.])__wb\w+(?=: function\(|: WebAssembly\.)/g, name => {
      if (!short.has(name)) throw Error("The module does not take " + name);
      if (seen.has(name)) throw Error("Twice in the script: " + name);
      seen.add(name);
      return short.get(name);
    });
  for (const name of taken) if (!seen.has(name)) throw Error("Not in the script: " + name);

  const parts = [wasm.subarray(0, 8)];
  for (const [kind, body] of sections(wasm)) {
    // Notes about the build. Nothing reads them.
    if (kind === 0) continue;
    let content = body;
    if (kind === 2) {
      let [count, at] = leb(body, 0);
      const entries = [toLeb(count)];
      for (; count > 0; count--) {
        const [from, module] = leb(body, at);
        const [size, name] = leb(body, module + from);
        const end = pastType(body, name + size);
        const old = body.subarray(name, name + size).toString();
        entries.push(body.subarray(at, module + from), sized(Buffer.from(short.get(old) ?? old)), body.subarray(name + size, end));
        at = end;
      }
      if (at !== body.length) throw Error("More in the list of imports than imports");
      content = Buffer.concat(entries);
    }
    parts.push(Buffer.from([kind]), sized(content));
  }
  const out = Buffer.concat(parts);

  // What it takes and gives is the same, but for the names.
  const is = new WebAssembly.Module(out);
  const list = of => JSON.stringify([WebAssembly.Module.imports(of), WebAssembly.Module.exports(of)]);
  const renamed = JSON.parse(list(module));
  for (const entry of renamed[0]) entry.name = short.get(entry.name) ?? entry.name;
  if (JSON.stringify(renamed) !== list(is)) throw Error("The module takes something else than before");
  return [text, out];
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) {
  const [script, wasm] = ["maktab-web.js", "maktab-web_bg.wasm"].map(name => join(process.argv[2], name));
  const [text, module] = shorten(readFileSync(script, "utf8"), readFileSync(wasm));
  writeFileSync(script, text);
  writeFileSync(wasm, module);
}
