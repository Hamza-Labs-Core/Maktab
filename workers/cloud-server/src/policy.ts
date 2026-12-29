// Built by the CI job from maktab-server/examples/cloud_policy.rs. Wrangler
// supplies a WebAssembly.Module, so no dynamic code compilation is required.
import { initSync, allows } from "../generated/cloud_policy.js";
import wasm from "../generated/cloud_policy_bg.wasm";
initSync({module:wasm});
export { allows };
