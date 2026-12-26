// Builds the five independent document workers.
//
// Each engine is its own single-threaded wasm32 build of `maktab-wasm` with exactly
// one engine feature, followed by `wasm-bindgen --target web`. The outputs are staged,
// content-addressed and pinned by `workers/edge-gateway/scripts/stage-release.ts`.
//
// Usage: node scripts/web/build-workers.mjs <out-dir>
import { execFileSync } from "node:child_process";
import { mkdirSync, readFileSync } from "node:fs";
import { join } from "node:path";

export const ENGINES = ["nosos", "wathaeq", "jadawel", "rosoom", "shara2e7"];

const out = process.argv[2];
if (!out) throw Error("Expected an output directory");
mkdirSync(out, { recursive: true });
const run = (command, args) => execFileSync(command, args, { stdio: "inherit" });
// Whoever types in a document waits for its page to be drawn at every letter, and whoever drags
// in a diagram or edits a sheet/slide/PDF waits on the engine's layout and raster path. Build
// those hot crates for speed across all five workers, keeping everything else for size.
const FAST = {
  nosos: [
    "maktab-wasm", "nosos-core", "nosos-render", "nosos-text",
    "rustybuzz", "tiny-skia", "tiny-skia-path", "ttf-parser", "sha2",
  ],
  rosoom: [
    "maktab-wasm", "rosoom-core", "rosoom-render", "nosos-text",
    "rustybuzz", "tiny-skia", "tiny-skia-path", "ttf-parser", "sha2",
  ],
  shara2e7: [
    "maktab-wasm", "shara2e7-core", "shara2e7-render", "nosos-text",
    "rustybuzz", "tiny-skia", "tiny-skia-path", "ttf-parser", "sha2",
  ],
  jadawel: [
    "maktab-wasm", "jadawel-core", "jadawel-render", "nosos-text",
    "rustybuzz", "tiny-skia", "tiny-skia-path", "ttf-parser", "sha2",
  ],
  wathaeq: [
    "maktab-wasm", "wathaeq-core", "wathaeq-render",
    "tiny-skia", "tiny-skia-path", "ttf-parser", "sha2",
  ],
};
const wasm = "target/wasm32-unknown-unknown/wasm-release/maktab-wasm.wasm";

for (const engine of ENGINES) {
  run("cargo", ["build", "-p", "maktab-wasm", "--bin", "maktab-wasm", "--features", engine,
    "--profile", "wasm-release", "--target", "wasm32-unknown-unknown",
    ...(FAST[engine] ?? []).flatMap(name => ["--config", `profile.wasm-release.package.${name}.opt-level=3`])]);
  run("wasm-bindgen", ["--target", "web", "--out-dir", out, "--out-name", "maktab-wasm-" + engine, wasm]);
  const code = readFileSync(join(out, `maktab-wasm-${engine}_bg.wasm`));
  if (!WebAssembly.validate(code)) throw Error("Invalid worker WASM: " + engine);
  // Single-threaded MVP workers: no shared memory, so no cross-origin isolation.
  const module = new WebAssembly.Module(code);
  const shared = WebAssembly.Module.imports(module).some(entry => entry.kind === "memory");
  if (shared) throw Error("Worker must own its memory: " + engine);
  console.log(`${engine}: ${code.length} bytes`);
}
