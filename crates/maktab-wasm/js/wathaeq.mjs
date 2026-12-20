// Entry module of the wathaeq worker. It loads only the wathaeq build.
// The three specifiers below are rewritten to pinned, hashed asset paths at staging.
import { boot } from "./bootstrap.mjs";
import init from "./maktab-wasm-wathaeq.js";

await boot(init, new URL("./maktab-wasm-wathaeq_bg.wasm", import.meta.url));
