// Entry module of the rosoom worker. It loads only the rosoom build.
// The three specifiers below are rewritten to pinned, hashed asset paths at staging.
import { boot } from "./bootstrap.mjs";
import init from "./maktab-wasm-rosoom.js";

await boot(init, new URL("./maktab-wasm-rosoom_bg.wasm", import.meta.url));
