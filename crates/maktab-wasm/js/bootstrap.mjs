// Shared bootstrap for every Maktab document worker.
//
// Each engine has its own entry module that imports only its own wasm-bindgen glue by
// a pinned, content-addressed URL. This file never imports an engine and never builds
// a URL from input.
//
// The shell waits for `booted` before it sends anything, because a module worker can
// receive messages while its top-level await is still pending. On failure only a
// fixed code is posted: the exception text and stack stay in this realm.
export async function boot(init, wasm) {
  try {
    await init({ module_or_path: wasm });
  } catch {
    self.postMessage({ fatal: "bootstrap" });
    self.close();
    return;
  }
  self.postMessage({ booted: 1 });
}
