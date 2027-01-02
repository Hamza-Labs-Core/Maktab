// Builds the five independent document workers.
//
// Each engine is its own single-threaded wasm32 build of `maktab-wasm` with exactly
// one engine feature, followed by `wasm-bindgen --target web`. The outputs are staged,
// content-addressed and pinned by `workers/edge-gateway/scripts/stage-release.ts`.
//
// Usage: node scripts/web/build-workers.mjs <out-dir> [path-to-wasm-opt]
import { execFileSync } from "node:child_process";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { gzipSync } from "node:zlib";
import { shorten } from "./shorten-imports.mjs";
import { sortFunctions } from "./sort-functions.mjs";

export const ENGINES = ["nosos", "wathaeq", "jadawel", "rosoom", "shara2e7"];

const out = process.argv[2];
const wasmOpt = process.argv[3] ?? "wasm-opt";
if (!out) throw Error("Expected an output directory");
mkdirSync(out, { recursive: true });
const run = (command, args) => execFileSync(command, args, { stdio: "inherit" });
// Whoever types in a document waits for its page to be drawn at every letter, and whoever drags
// in a diagram or edits a sheet/slide/PDF waits on the engine's layout and raster path. Build
// those hot crates for speed as far as the worker stays small enough, and the rest for size.
const FAST = {
  // The document worker also carries the vector, metafile, spreadsheet and compound-file
  // readers. Keep shaping, rasterization and hashing at full speed and build the rest for size.
  nosos: [
    "nosos-render", "nosos-text",
    "rustybuzz", "tiny-skia", "tiny-skia-path", "ttf-parser", "sha2",
  ],
  rosoom: [
    "rosoom-render", "nosos-text",
    "rustybuzz", "tiny-skia", "tiny-skia-path", "ttf-parser", "sha2",
  ],
  // The slide worker also carries the vector and metafile readers. Use the
  // workspace size profile for it except for rasterization and hashing.
  shara2e7: ["tiny-skia", "tiny-skia-path", "sha2"],
  // The sheet worker is the largest one. With its text shaping, font reading and sheet
  // rendering built for speed, a first sheet is over the 4 MiB limit, so they use the size
  // profile too.
  jadawel: ["tiny-skia", "tiny-skia-path", "sha2"],
  // `wathaeq-core` reads, changes and writes files. Drawing a page does not wait for it, so it
  // is built for size, like `jadawel-core`.
  wathaeq: [
    "maktab-wasm", "wathaeq-render",
    "tiny-skia", "tiny-skia-path", "ttf-parser", "sha2",
  ],
};
const wasm = "target/wasm32-unknown-unknown/wasm-release/maktab-wasm.wasm";

// Optimize every worker before staging computes its integrity pins.
// Use the same WebAssembly features and gzip measurement as the launcher.
function optimizeWorker(engine, path, script) {
  const packed = code => gzipSync(code, { level: 9 }).length;
  const original = readFileSync(path);
  const before = packed(original);
  const optimize = (...passes) => {
    run(wasmOpt, [...passes, "--one-caller-inline-max-function-size=40",
      "--merge-similar-functions", "--reorder-functions", "--optimize-stack-ir",
      "--strip-debug", "--strip-producers", "--strip-target-features",
      "--enable-bulk-memory", "--enable-mutable-globals", "--enable-nontrapping-float-to-int",
      "--enable-sign-ext", "--enable-reference-types", "--enable-multivalue", path, "-o", path]);
    return readFileSync(path);
  };
  let optimized = optimize("-Oz", "--converge");
  let afterOpt = packed(optimized);
  // A first sheet is the closest to the 4 MiB limit. So its worker is gone through once more, by what
  // can get to each place in the whole module, and that is taken only if it is smaller to download.
  if (engine === "jadawel") {
    const again = optimize("--gufa-optimizing", "-Oz"), size = packed(again);
    console.log(engine + " gzip bytes: " + afterOpt + " after one pass, " + size + " after another");
    if (size < afterOpt) [optimized, afterOpt] = [again, size];
  }
  // Large engine modules have many similar functions. The launcher sorter checks
  // that the permutation is reversible and keeps it only if gzip gets smaller.
  const sorted = sortFunctions(optimized, console.warn, engine === "jadawel");
  const afterSort = packed(sorted);
  const best = afterSort <= before ? sorted : original;
  // Short names for what the module takes from its script, as in the launcher.
  const glue = readFileSync(script, "utf8"), [text, named] = shorten(glue, best);
  writeFileSync(script, text);
  writeFileSync(path, named);
  console.log(engine + " gzip bytes: " + before + " before, " + afterOpt +
    " after wasm-opt, " + afterSort + " sorted, " + packed(named) + " staged, and its script " +
    packed(glue) + " before, " + packed(text) + " staged");
}

for (const engine of ENGINES) {
  run("cargo", ["build", "-p", "maktab-wasm", "--bin", "maktab-wasm", "--features", engine,
    "--profile", "wasm-release", "--target", "wasm32-unknown-unknown",
    ...(FAST[engine] ?? []).flatMap(name => ["--config", `profile.wasm-release.package.${name}.opt-level=3`])]);
  run("wasm-bindgen", ["--target", "web", "--remove-name-section", "--remove-producers-section",
    "--out-dir", out, "--out-name", "maktab-wasm-" + engine, wasm]);
  const path = join(out, `maktab-wasm-${engine}_bg.wasm`);
  optimizeWorker(engine, path, join(out, `maktab-wasm-${engine}.js`));
  const code = readFileSync(path);
  if (!WebAssembly.validate(code)) throw Error("Invalid worker WASM: " + engine);
  // Single-threaded MVP workers: no shared memory, so no cross-origin isolation.
  const module = new WebAssembly.Module(code);
  const shared = WebAssembly.Module.imports(module).some(entry => entry.kind === "memory");
  if (shared) throw Error("Worker must own its memory: " + engine);
  console.log(`${engine}: ${code.length} bytes`);
}
