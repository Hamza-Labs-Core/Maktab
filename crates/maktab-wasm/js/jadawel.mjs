// Entry module of the jadawel worker. It loads only the jadawel build.
// The three specifiers below are rewritten to pinned, hashed asset paths at staging,
// and the digest placeholder to the full SHA-256 of this engine's WASM.
import { boot } from "./bootstrap.mjs";
import init from "./maktab-wasm-jadawel.js";

await boot(init, new URL("./maktab-wasm-jadawel_bg.wasm", import.meta.url), "sha256-WASM_DIGEST");
