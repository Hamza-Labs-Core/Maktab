/**
 * Fail if a module of the web release has instructions for several numbers at once (SIMD).
 * Safari has them since 16.4. An older one refuses such a module as a whole, so nobody could
 * open a document in it. It reads the files as they are sent, after everything else is done.
 *
 *   node no-simd.mjs <folder of the staged release>
 */

import { readFileSync, readdirSync } from "node:fs";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { leb, sections } from "./shorten-imports.mjs";

/** The type of 16 bytes that SIMD works on. */
const V128 = 0x7b;
/** How many numbers follow the instructions 8 to 17 after 0xfc, for memory and tables. */
const BULK = [2, 1, 2, 1, 2, 1, 2, 1, 1, 1];

/** Where the instructions end that start at `at`, or -1 if one of them is SIMD. One that is not
 * known here stops the check: nothing after it can be read, and it may be too new as well. */
function past(code, at) {
  const skip = count => {
    for (; count > 0; count--) while (code[at++] >= 128);
  };
  for (let depth = 1; depth > 0;) {
    const from = at;
    const op = code[at++];
    if (op === 0x0b) depth -= 1;
    else if (op >= 0x02 && op <= 0x04) {
      // A block, and the type of what it gives.
      if (code[at] === V128) return -1;
      depth += 1;
      skip(1);
    } else if (op <= 0x01 || op === 0x05 || op === 0x0f || op === 0x1a || op === 0x1b || (op >= 0x45 && op <= 0xc4) || op === 0xd1) {
      // Nothing follows.
    } else if (op === 0x0c || op === 0x0d || op === 0x10 || (op >= 0x20 && op <= 0x26) || (op >= 0x3f && op <= 0x42) || op === 0xd0 || op === 0xd2) skip(1);
    else if (op === 0x11 || (op >= 0x28 && op <= 0x3e)) skip(2);
    else if (op === 0x43) at += 4;
    else if (op === 0x44) at += 8;
    else if (op === 0x0e) {
      const [count, next] = leb(code, at);
      at = next;
      skip(count + 1);
    } else if (op === 0x1c) {
      const [count, next] = leb(code, at);
      if (code.subarray(next, next + count).includes(V128)) return -1;
      at = next + count;
    } else if (op === 0xfd) return -1;
    else if (op === 0xfc && code[at] <= 17) {
      const more = code[at++];
      skip(BULK[more - 8] ?? 0);
    } else throw Error(`Unknown instruction ${op?.toString(16)} at ${from}`);
  }
  return at;
}

/** What in a module needs SIMD. Nothing if it can do without. */
export function simdIn(wasm) {
  const found = [];
  for (const [kind, body] of sections(wasm)) {
    // The types of functions, the values all of them share, and what they do.
    if (![1, 6, 10].includes(kind)) continue;
    let [count, at] = leb(body, 0);
    for (let index = 0; index < count; index++) {
      let isSimd = false;
      if (kind === 1) {
        if (body[at++] !== 0x60) throw Error("Unknown kind of type: " + index);
        for (let part = 0; part < 2; part++) {
          const [size, from] = leb(body, at);
          at = from + size;
          isSimd ||= body.subarray(from, at).includes(V128);
        }
        if (isSimd) found.push("type " + index);
      } else if (kind === 6) {
        // The type, whether it changes, and how it begins.
        const end = body[at] === V128 ? -1 : past(body, at + 2);
        if (end < 0) {
          found.push("global " + index);
          // Where the next one starts is not known.
          break;
        }
        at = end;
      } else {
        const [size, from] = leb(body, at);
        at = from + size;
        const code = body.subarray(from, at);
        let [locals, start] = leb(code, 0);
        for (; locals > 0; locals--) {
          const type = leb(code, start)[1];
          isSimd ||= code[type] === V128;
          start = type + 1;
        }
        const end = isSimd ? -1 : past(code, start);
        if (end < 0) found.push("function " + index);
        else if (end !== size) throw Error("More in a function than its instructions: " + index);
      }
    }
  }
  return found;
}

/** Look at every module of a staged release. Each of `engines` must have one there. */
export function checkRelease(dir, engines) {
  const assets = join(dir, "assets");
  const names = readdirSync(assets).filter(name => name.endsWith(".wasm"));
  for (const stem of ["maktab-web_bg", ...engines.map(engine => `maktab-wasm-${engine}_bg`)]) {
    if (!names.some(name => name.startsWith(stem + "."))) throw Error("Not in the release: " + stem);
  }
  const bad = [];
  for (const name of names) {
    const found = simdIn(readFileSync(join(assets, name)));
    console.log(`${name}: ${found.length ? `SIMD in ${found.length} places` : "no SIMD"}`);
    if (found.length) bad.push(`${name}: ${found.slice(0, 20).join(", ")}`);
  }
  if (bad.length) throw Error("Safari before 16.4 cannot open these, as they have SIMD in them:\n" + bad.join("\n"));
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) {
  if (!process.argv[2]) throw Error("Expected the folder of the staged release");
  checkRelease(process.argv[2], ["nosos", "wathaeq", "jadawel", "rosoom", "shara2e7"]);
}
