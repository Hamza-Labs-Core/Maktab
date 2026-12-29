declare module "*.wasm" {
  const module: WebAssembly.Module;
  export default module;
}

// The wasm-bindgen output takes precedence when the generated files are present.
declare module "*cloud_policy.js" {
  export function initSync(options: {module: WebAssembly.Module}): unknown;
  export function allows(role: string, method: string, path: string): boolean;
}
