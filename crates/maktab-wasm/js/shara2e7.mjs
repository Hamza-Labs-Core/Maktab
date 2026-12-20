// Entry module of the shara2e7 worker. It loads only the shara2e7 build.
// The three specifiers below are rewritten to pinned, hashed asset paths at staging,
// and the digest placeholder to the full SHA-256 of this engine's WASM.
import { boot } from "./bootstrap.mjs";
import init from "./maktab-wasm-shara2e7.js";

await boot(init, new URL("./maktab-wasm-shara2e7_bg.wasm", import.meta.url), "sha256-WASM_DIGEST");
