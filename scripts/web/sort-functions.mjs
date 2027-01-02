/**
 * Put functions of the launcher that look alike next to each other, so that it is smaller to
 * download. What packs a file for the way finds only repeats that are at most 32 KB back, and
 * the launcher has many copies of nearly the same code. No instruction changes: functions are
 * called by number, and each call gets the new number of the same function.
 *
 *   node sort-functions.mjs <module>      after wasm-opt, which sorts them by name
 *
 * To be sure that nothing else changed, the old order is made again from the new module: that
 * must give the old one, byte for byte. Anything this does not know stops the build.
 */

import { readFileSync, writeFileSync } from "node:fs";
import { pathToFileURL } from "node:url";
import { gzipSync } from "node:zlib";
import { leb, sections, sized, toLeb } from "./shorten-imports.mjs";

/** How far back a repeat is found. */
const WINDOW = 32_000;
/** Code is alike where it has the same runs of this many instructions. */
const RUNS = [3, 4];

const CALL = 0x10, RETURN_CALL = 0x12, REF_FUNC = 0xd2;
const TYPES = [0x7f, 0x7e, 0x7d, 0x7c, 0x70, 0x6f];
const unknown = what => Error("Not known in the launcher: " + what);

const past = (bytes, at) => leb(bytes, at)[1];
function pastType(bytes, at) {
  if (!TYPES.includes(bytes[at])) throw unknown("type " + bytes[at]);
  return at + 1;
}

/** Where the instruction at `at` ends. */
function pastInstruction(bytes, at) {
  const code = bytes[at++];
  // Nothing after it: control, drop, select, all arithmetic and comparisons, ref.is_null.
  if ([0x00, 0x01, 0x05, 0x0b, 0x0f, 0x1a, 0x1b, 0xd1].includes(code) || (code >= 0x45 && code <= 0xc4)) return at;
  // One number: a block and its type, a branch, a call, a local, a global, a table, the size
  // of the memory, a whole number, the type of a null.
  if ([0x02, 0x03, 0x04, 0x0c, 0x0d, CALL, RETURN_CALL, 0x3f, 0x40, 0x41, 0x42, 0xd0, REF_FUNC].includes(code)
    || (code >= 0x20 && code <= 0x26)) return past(bytes, at);
  // Two: a call through a table, and reading and writing the memory.
  if (code === 0x11 || (code >= 0x28 && code <= 0x3e)) return past(bytes, past(bytes, at));
  if (code === 0x43) return at + 4;
  if (code === 0x44) return at + 8;
  if (code === 0x0e) {
    let [count, next] = leb(bytes, at);
    for (; count >= 0; count--) next = past(bytes, next);
    return next;
  }
  if (code === 0x1c) {
    let [count, next] = leb(bytes, at);
    for (; count > 0; count--) next = pastType(bytes, next);
    return next;
  }
  if (code === 0xfc) {
    const [kind, next] = leb(bytes, at);
    if (kind < 8) return next;
    if ([9, 11, 13, 15, 16, 17].includes(kind)) return past(bytes, next);
    if ([8, 10, 12, 14].includes(kind)) return past(bytes, past(bytes, next));
    throw unknown("instruction 0xfc " + kind);
  }
  throw unknown("instruction 0x" + code.toString(16));
}

/** The instructions of a function, each as where it starts and ends. */
function instructions(body) {
  let [locals, at] = leb(body, 0);
  for (; locals > 0; locals--) at = pastType(body, past(body, at));
  const list = [];
  while (at < body.length) {
    const end = pastInstruction(body, at);
    list.push([at, end]);
    at = end;
  }
  if (at !== body.length) throw Error("A function does not end where it should");
  return list;
}

/** A list of the module that starts with how many there are. `one` gives where each ends. */
function entries(bytes, one) {
  let [count, at] = leb(bytes, 0);
  const list = [];
  for (; count > 0; count--) {
    const end = one(at);
    list.push(bytes.subarray(at, end));
    at = end;
  }
  if (at !== bytes.length) throw Error("More in a part of the module than it says");
  return list;
}

const listed = list => Buffer.concat([toLeb(list.length), ...list]);

function bodiesOf(wasm) {
  const code = [...sections(wasm)].find(([kind]) => kind === 10)[1];
  return entries(code, at => {
    const [size, start] = leb(code, at);
    return start + size;
  }).map(entry => entry.subarray(past(entry, 0)));
}

/** The module with its functions in this order. `order` has the old place of each. */
export function reorder(wasm, order) {
  for (const [kind, body] of sections(wasm)) {
    // Even an otherwise valid extension may carry function references.
    if (![0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12].includes(kind)) throw unknown("section " + kind);
    if (kind === 4) {
      entries(body, at => {
        if (![0x70, 0x6f].includes(body[at])) throw unknown("a table with an initializer or unknown type");
        const flags = body[at + 1];
        if (flags !== 0 && flags !== 1) throw unknown("table limits");
        const min = past(body, at + 2);
        return flags ? past(body, min) : min;
      });
    }
  }
  const imported = WebAssembly.Module.imports(new WebAssembly.Module(wasm)).filter(({ kind }) => kind === "function").length;
  const place = new Map(order.map((old, index) => [imported + old, imported + index]));
  if (place.size !== bodiesOf(wasm).length || order.length !== place.size) throw Error("Not every function has one place");
  const moved = number => {
    if (number < imported) return toLeb(number);
    if (!place.has(number)) throw Error("No function " + number);
    return toLeb(place.get(number));
  };
  const parts = [wasm.subarray(0, 8)];
  for (const [kind, body] of sections(wasm)) {
    let content = body;
    if (kind === 0) {
      throw unknown("a part with names or notes");
    } else if (kind === 3) {
      const types = entries(body, at => past(body, at));
      content = listed(order.map(old => types[old]));
    } else if (kind === 6) {
      // The start value of each is a plain number or nothing. A function here would need a new one.
      entries(body, at => {
        const start = pastType(body, at) + 1;
        if (![0x41, 0x42, 0x43, 0x44, 0xd0].includes(body[start])) throw unknown("a value of a global");
        const end = pastInstruction(body, start);
        if (body[end] !== 0x0b) throw unknown("a value of a global");
        return end + 1;
      });
    } else if (kind === 7) {
      content = listed(entries(body, at => {
        const [size, name] = leb(body, at);
        return past(body, name + size + 1);
      }).map(entry => {
        const [size, name] = leb(entry, 0);
        const what = name + size;
        return entry[what] === 0 ? Buffer.concat([entry.subarray(0, what + 1), moved(leb(entry, what + 1)[0])]) : entry;
      }));
    } else if (kind === 8) {
      content = moved(leb(body, 0)[0]);
    } else if (kind === 9) {
      // The functions that are called through the table.
      const from = at => {
        if (body[at] !== 0 || body[at + 1] !== 0x41) throw unknown("a table that is filled another way");
        const end = past(body, at + 2);
        if (body[end] !== 0x0b) throw unknown("a table that is filled another way");
        return end + 1;
      };
      const [count, first] = leb(body, 0);
      const out = [toLeb(count)];
      let at = first;
      for (let index = 0; index < count; index++) {
        const start = from(at);
        let [functions, next] = leb(body, start);
        out.push(body.subarray(at, next));
        for (; functions > 0; functions--) {
          const [number, end] = leb(body, next);
          out.push(moved(number));
          next = end;
        }
        at = next;
      }
      if (at !== body.length) throw Error("More in the table than it says");
      content = Buffer.concat(out);
    } else if (kind === 10) {
      const bodies = bodiesOf(wasm);
      content = listed(order.map(old => {
        const code = bodies[old], out = [];
        let kept = 0;
        for (const [at, end] of instructions(code)) {
          if (![CALL, RETURN_CALL, REF_FUNC].includes(code[at])) continue;
          out.push(code.subarray(kept, at + 1), moved(leb(code, at + 1)[0]));
          kept = end;
        }
        return sized(Buffer.concat([...out, code.subarray(kept)]));
      }));
    }
    parts.push(Buffer.from([kind]), sized(content));
  }
  return Buffer.concat(parts);
}

/** An order where each function is the one most like those just before it. */
export const alikeOrder = wasm => alikeOrders(wasm, [0.6])[0];

/** One such order for each of `powers`: how much less the code of a long function counts. */
export function alikeOrders(wasm, powers) {
  const order = alikeOrdering(wasm);
  return powers.map(power => order(power));
}

/** Makes such an order for a power and how far back a function is compared. */
function alikeOrdering(wasm) {
  const bodies = bodiesOf(wasm);
  // Each run of instructions that occurs: how long it is, and the functions that have it.
  const numbers = new Map(), long = [], having = [];
  const runsOf = bodies.map((body, index) => {
    const words = instructions(body).map(([at, end]) => body.toString("latin1", at, end));
    const runs = new Set();
    for (const length of RUNS) {
      for (let at = 0; at + length <= words.length; at++) {
        const text = words.slice(at, at + length).join("\u0001");
        let run = numbers.get(text);
        if (run === undefined) {
          numbers.set(text, run = having.length);
          long.push(text.length);
          having.push([]);
        }
        if (!runs.has(run)) having[run].push(index);
        runs.add(run);
      }
    }
    return [...runs];
  });
  // A long function has much in common with everything, so what it has counts for less.
  const sizes = runsOf.map(runs => runs.reduce((sum, run) => sum + long[run], 0) + 20);
  return (power, window = WINDOW) => placed(bodies, runsOf, having, long, sizes.map(size => size ** power), window);
}

function placed(bodies, runsOf, having, long, weight, window) {
  // For each function how much of it is in the window, which holds the last ones placed.
  const common = new Float64Array(bodies.length);
  const inWindow = new Int32Array(having.length);
  const count = (run, sign) => {
    for (const index of having[run]) common[index] += sign * long[run];
  };
  const order = [], left = new Set(bodies.keys());
  let oldest = 0, size = 0;
  for (let next = 0; left.size;) {
    left.delete(next);
    order.push(next);
    size += bodies[next].length;
    for (const run of runsOf[next]) if (inWindow[run]++ === 0) count(run, 1);
    while (size > window && oldest < order.length - 1) {
      const gone = order[oldest++];
      size -= bodies[gone].length;
      for (const run of runsOf[gone]) if (--inWindow[run] === 0) count(run, -1);
    }
    let best = -1;
    for (const index of left) {
      const alike = common[index] / weight[index];
      if (alike > best) [best, next] = [alike, index];
    }
  }
  return order;
}

function checkedOrder(wasm, order) {
  const out = reorder(wasm, order);
  const back = [];
  order.forEach((old, index) => (back[old] = index));
  if (!reorder(out, back).equals(wasm)) throw Error("The old order does not give the old module");
  return out;
}

/** Keep wasm-opt's short indices for frequent calls, grouping the rest by similarity. */
export function shortCallOrder(wasm, order) {
  const imports = WebAssembly.Module.imports(new WebAssembly.Module(wasm));
  const slots = 128 - imports.filter(entry => entry.kind === "function").length;
  if (slots <= 0 || slots >= order.length) return null;
  const prefix = Array.from({ length: slots }, (_, index) => index);
  return prefix.concat(order.filter(old => old >= slots));
}

/** The module with functions that look alike side by side, if that makes it smaller. `large` is for
    the launcher and the largest worker, which every first sheet needs: then a few such orders are tried,
    and the smallest module is taken. */
export function sortFunctions(wasm, warn = console.warn, large = false) {
  if (!bodiesOf(wasm).length) return wasm;
  const packed = bytes => gzipSync(bytes, { level: 9 }).length;
  let best = wasm, size = packed(wasm);
  const ordering = alikeOrdering(wasm);
  let power = 0.6;
  const consider = (next, window) => {
    const order = ordering(next, window);
    for (const one of [order, large && shortCallOrder(wasm, order)]) {
      if (!one) continue;
      const candidate = checkedOrder(wasm, one), now = packed(candidate);
      if (now < size) [best, size, power] = [candidate, now, next];
    }
  };
  for (const next of large ? [0.6, 0.5, 0.75, 0.4, 0.9] : [0.6]) consider(next);
  // A repeat that is nearer takes fewer bits. So the best of these is also tried with less to look back at.
  if (large) for (const window of [24_000, 16_000]) consider(power, window);
  if (best === wasm) warn("Warning: function sorting gave no gain in gzip size. Keeping the original module.");
  return best;
}

/** What a module takes from its script. */
const takes = wasm => JSON.stringify(WebAssembly.Module.imports(new WebAssembly.Module(wasm))
  .map(({ module, name, kind }) => [module, name, kind].join(" ")).sort());

/** Of `variants` of one module, the one that is the smallest once its functions are sorted. One that
    takes something else from the script than the first one does not fit the script, and is left out. */
export function smallestSorted(variants, warn = console.warn, large = false, log = _text => {}) {
  const packed = bytes => gzipSync(bytes, { level: 9 }).length;
  let best = null, fits = null;
  for (const { name, code } of variants) {
    const taken = takes(code);
    fits ??= taken;
    if (taken !== fits) {
      log(name + ": left out, for it takes something else from the script");
      continue;
    }
    const sorted = sortFunctions(code, warn, large);
    const unsorted = packed(code), size = packed(sorted);
    log(name + ": " + unsorted + " after wasm-opt, " + size + " sorted");
    if (!best || size < best.size) best = { name, code: sorted, size, unsorted };
  }
  if (!best) throw Error("No module to sort");
  return best;
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) {
  const path = process.argv[2];
  const wasm = readFileSync(path);
  const sorted = sortFunctions(wasm, console.warn, true);
  writeFileSync(path, sorted);
  const packed = bytes => gzipSync(bytes, { level: 9 }).length;
  console.log(`Packed: ${packed(wasm)} bytes before, ${packed(sorted)} after`);
}
