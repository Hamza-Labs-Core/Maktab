// Local fixture only. Cache immutable code, never a document, ticket or socket.
const cacheName = "local-shell-v1";
const files = [
  "/",
  "/assets/style.css",
  "/alexandria.woff2",
  "/open.mjs",
  "/shell.js",
  "/shell_bg.wasm",
  "/cursor.mjs",
  "/ranges.mjs",
  "/worker.mjs",
  "/replica.js",
  "/replica_bg.wasm",
  "/journal.mjs",
];
self.oninstall = (e) =>
  e.waitUntil(caches.open(cacheName).then((cache) => cache.addAll(files)));
self.onactivate = (e) => e.waitUntil(self.clients.claim());
self.onfetch = (e) => {
  const url = new URL(e.request.url);
  if (url.origin === location.origin && files.includes(url.pathname)) {
    e.respondWith(
      caches
        .match(url.pathname)
        .then((response) => response || fetch(e.request)),
    );
  }
};
