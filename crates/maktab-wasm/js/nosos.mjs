// Entry module of the nosos worker. It loads only the nosos build.
// The three specifiers below are rewritten to pinned, hashed asset paths at staging.
import { boot } from "./bootstrap.mjs";
import init from "./maktab-wasm-nosos.js";

await boot(init, new URL("./maktab-wasm-nosos_bg.wasm", import.meta.url));
