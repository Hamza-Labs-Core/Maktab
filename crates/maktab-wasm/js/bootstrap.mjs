// Shared bootstrap for every Maktab document worker.
//
// Each engine has its own entry module that imports only its own wasm-bindgen glue by
// a pinned, content-addressed URL. This file never imports an engine and never builds
// a URL from input.
//
// The shell waits for `booted` before it sends anything, because a module worker can
// receive messages while its top-level await is still pending. On failure only a
// fixed code is posted: the exception text and stack stay in this realm.
//
// The WASM is fetched here, not by the glue, so the browser checks its bytes against
// the full SHA-256 that staging pinned in the entry module before they are compiled.
// The same digest is listed for the asset in the release manifest.
export async function boot(init, wasm, integrity) {
  try {
    if (typeof integrity !== "string" || !/^sha256-[A-Za-z0-9+/]{43}=$/.test(integrity)) throw 0;
    const response = await fetch(wasm, { integrity, credentials: "omit" });
    if (!response.ok) throw 0;
    await init({ module_or_path: await response.arrayBuffer() });
  } catch {
    self.postMessage({ fatal: "bootstrap" });
    self.close();
    return;
  }
  self.postMessage({ booted: 1 });
}
