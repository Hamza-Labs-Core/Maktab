// Makes the launcher smaller to download without changing the code that runs.
//
// Compression finds repeated bytes only when they are close to each other. So functions that
// look alike are put side by side, and the random hash in the name of each function that the
// WebAssembly takes from JavaScript becomes a number.
//
// Usage: node scripts/web/pack-launcher.mjs <wasm-opt> <directory> <name>
import { execFileSync } from "node:child_process";
import { readFileSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { gzipSync } from "node:zlib";

// Those of the step in web.yml that optimizes the launcher.
const FEATURES = ["bulk-memory", "mutable-globals", "nontrapping-float-to-int", "sign-ext", "reference-types", "multivalue"]
  .map(name => "--enable-" + name);
const CUSTOM = 0, IMPORT = 2, CODE = 10;

function reader(bytes, at = 0) {
  const byte = () => {
    if (at >= bytes.length) throw Error("The WebAssembly ends too early");
    return bytes[at++];
  };
  const number = () => {
    let value = 0, scale = 1;
    for (;;) {
      const next = byte();
      value += (next & 127) * scale;
      if (next < 128) return value;
      scale *= 128;
    }
  };
  const take = length => {
    if (at + length > bytes.length) throw Error("The WebAssembly ends too early");
    return bytes.subarray(at, at += length);
  };
  return { byte, number, take, isDone: () => at >= bytes.length };
}

function sections(wasm) {
  const from = reader(wasm, 8), found = [];
  while (!from.isDone()) {
    const id = from.byte();
    found.push({ id, body: from.take(from.number()) });
  }
  return found;
}

function importedFunctions(body) {
  const from = reader(body);
  let functions = 0;
  for (let left = from.number(); left > 0; left--) {
    from.take(from.number());
    from.take(from.number());
    const kind = from.byte();
    if (kind === 0) {
      functions++;
      from.number();
    } else if (kind === 3) {
      from.take(2);
    } else if (kind === 1 || kind === 2) {
      if (kind === 1) from.byte();
      const hasMaximum = from.number() & 1;
      from.number();
      if (hasMaximum) from.number();
    } else {
      throw Error("Unknown kind of import: " + kind);
    }
  }
  return functions;
}

/** The functions that the file defines, as bytes, and how many it imports before them. */
export function functions(wasm) {
  const all = sections(wasm);
  const imports = all.find(section => section.id === IMPORT), code = all.find(section => section.id === CODE);
  const from = reader(code.body);
  const bodies = Array.from({ length: from.number() }, () => from.take(from.number()));
  return { imported: imports ? importedFunctions(imports.body) : 0, bodies };
}

/** Every run of six bytes, of large functions only a part of them. */
function runs(body) {
  const found = new Set();
  for (let at = 0; at + 6 <= body.length; at++) {
    const run = body.readUIntBE(at, 6);
    if (body.length < 400 || run % 4 === 0) found.add(run);
  }
  return [...found];
}

/** An order in which each function follows one that it shares much with. The same input always
 * gives the same order. */
export function similarOrder(bodies) {
  const parts = bodies.map(body => runs(Buffer.from(body)));
  const users = new Map();
  parts.forEach((part, index) => part.forEach(run => {
    const list = users.get(run);
    if (list) list.push(index); else users.set(run, [index]);
  }));
  // What only one function has says nothing, and what very many have says little.
  for (const [run, list] of users) if (list.length < 2 || list.length > 60) users.delete(run);
  const largest = bodies.map((_, index) => index).sort((a, b) => bodies[b].length - bodies[a].length || a - b);
  const isPlaced = new Uint8Array(bodies.length), order = [];
  let next = 0;
  while (order.length < bodies.length) {
    const shared = new Map();
    [1, 0.6, 0.4].forEach((weight, back) => {
      const before = order[order.length - 1 - back];
      if (before === undefined) return;
      for (const run of parts[before]) {
        for (const index of users.get(run) ?? []) {
          if (!isPlaced[index]) shared.set(index, (shared.get(index) ?? 0) + weight);
        }
      }
    });
    let best = -1, most = 0;
    for (const [index, amount] of shared) {
      const share = amount / (parts[index].length + 20);
      if (share > most || (share === most && index < best)) [best, most] = [index, share];
    }
    if (best < 0) {
      while (isPlaced[largest[next]]) next++;
      best = largest[next];
    }
    isPlaced[best] = 1;
    order.push(best);
  }
  return order;
}

function leb(value) {
  const bytes = [];
  do {
    bytes.push((value % 128) | (value >= 128 ? 128 : 0));
    value = Math.floor(value / 128);
  } while (value);
  return Buffer.from(bytes);
}

const sized = bytes => Buffer.concat([leb(bytes.length), bytes]);

/** The file with a name for each function that sorts as `order` says. The imported ones come
 * first and keep their order. */
export function named(wasm, imported, order) {
  const rank = Array.from({ length: imported }, (_, index) => index);
  order.forEach((index, place) => { rank[imported + index] = imported + place; });
  const names = rank.map((place, index) =>
    Buffer.concat([leb(index), sized(Buffer.from(String(place).padStart(6, "0")))]));
  const list = Buffer.concat([leb(names.length), ...names]);
  const body = Buffer.concat([sized(Buffer.from("name")), Buffer.from([1]), sized(list)]);
  return Buffer.concat([withoutNames(wasm), Buffer.from([CUSTOM]), sized(body)]);
}

function withoutNames(wasm) {
  const kept = sections(wasm).filter(({ id, body }) => {
    if (id !== CUSTOM) return true;
    const from = reader(body);
    return Buffer.from(from.take(from.number())).toString() !== "name";
  });
  return Buffer.concat([wasm.subarray(0, 8), ...kept.map(({ id, body }) => Buffer.concat([Buffer.from([id]), sized(body)]))]);
}

const HASHED = /__wbg_\w+?_[0-9a-f]{16}(?![0-9A-Za-z_])/g;

/** The two files with a number in place of each hash, just as long, so nothing else moves. */
export function withoutHashes(wasm, glue) {
  const text = wasm.toString("latin1");
  const known = new Set(glue.match(HASHED));
  const names = [...known].sort();
  const short = new Map(names.map((name, index) => [name, name.slice(0, -16) + index.toString(16).padStart(16, "0")]));
  for (const name of short.values()) if (known.has(name)) throw Error("A name would be there twice: " + name);
  const swap = found => {
    if (!short.has(found)) throw Error("Only the WebAssembly knows " + found);
    return short.get(found);
  };
  // In the file a name is followed by the kind of import, never by a letter.
  return { wasm: Buffer.from(text.replace(HASHED, swap), "latin1"), glue: glue.replace(HASHED, swap) };
}

/** All that a file takes and gives. JavaScript finds it by name, so the order says nothing. */
export function interfaceOf(wasm) {
  const module = new WebAssembly.Module(wasm);
  const all = [["takes", WebAssembly.Module.imports(module)], ["gives", WebAssembly.Module.exports(module)]];
  return all.flatMap(([way, list]) => list.map(({ module: from = "", name, kind }) => [way, kind, from, name].join(" "))).sort();
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const [, , wasmOpt, dir, name] = process.argv;
  if (!name) throw Error("Expected wasm-opt, a directory and the name of the launcher");
  const wasmPath = join(dir, name + "_bg.wasm"), gluePath = join(dir, name + ".js");
  const wasm = readFileSync(wasmPath), glue = readFileSync(gluePath, "utf8");
  const { imported, bodies } = functions(wasm);
  writeFileSync(wasmPath + ".named", named(wasm, imported, similarOrder(bodies)));
  // This moves the functions and every reference to them, and optimizes nothing.
  execFileSync(wasmOpt, [...FEATURES, "--reorder-functions-by-name", wasmPath + ".named", "-o", wasmPath + ".sorted"], { stdio: "inherit" });
  const sorted = withoutNames(readFileSync(wasmPath + ".sorted"));
  const [before, after] = [interfaceOf(wasm), interfaceOf(sorted)];
  const changed = [...before.filter(x => !after.includes(x)), ...after.filter(x => !before.includes(x))];
  const count = functions(sorted).bodies.length;
  if (count !== bodies.length || before.length !== after.length || changed.length) {
    throw Error(`Sorting changed the launcher: ${bodies.length} -> ${count} functions, ${before.length} -> ${after.length} names, ${changed.join(", ")}`);
  }
  const packed = withoutHashes(sorted, glue);
  if (!WebAssembly.validate(packed.wasm)) throw Error("Invalid launcher WASM");
  writeFileSync(wasmPath, packed.wasm);
  writeFileSync(gluePath, packed.glue);
  const size = data => gzipSync(data, { level: 9 }).length;
  console.log(`WebAssembly, compressed: ${size(wasm)} -> ${size(packed.wasm)}`);
  console.log(`JavaScript, compressed: ${size(glue)} -> ${size(packed.glue)}`);
}
