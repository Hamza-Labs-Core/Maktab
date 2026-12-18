import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { describe, it } from "node:test";
import {
  CANONICAL_HOST,
  DEFAULT_MANIFEST,
  STRICT_CSP,
  handleRequest,
  type AssetsBinding,
  type EdgeEnv,
} from "../src/index.ts";

function makeMockEnv(
  store: Record<string, { body: Uint8Array | string; etag?: string; encoding?: string }>,
  onFetch?: (req: Request) => void,
): EdgeEnv {
  const ASSETS: AssetsBinding = {
    async fetch(request: Request): Promise<Response> {
      onFetch?.(request);
      const url = new URL(request.url);
      const item = store[url.pathname];
      if (!item) {
        return new Response("<html>fallback</html>", {
          status: 404,
          headers: { "Content-Type": "text/html" },
        });
      }
      const headers = new Headers();
      if (item.etag) headers.set("ETag", item.etag);
      if (item.encoding) headers.set("Content-Encoding", item.encoding);
      headers.set("Vary", "Accept-Encoding");
      if (item.etag && request.headers.get("if-none-match") === item.etag) {
        return new Response(null, { status: 304, headers });
      }
      return new Response(request.method === "HEAD" ? null : item.body, {
        status: 200,
        headers,
      });
    },
  };
  return { ASSETS, MANIFEST: DEFAULT_MANIFEST };
}

function assertSecurityHeaders(res: Response): void {
  assert.equal(res.headers.get("Content-Security-Policy"), STRICT_CSP);
  assert.equal(res.headers.get("Referrer-Policy"), "no-referrer");
  assert.equal(res.headers.get("X-Content-Type-Options"), "nosniff");
}

describe("maktab edge-gateway anonymous static host", () => {
  const baseStore = {
    "/": { body: "<!doctype html><html lang='ar' dir='rtl'></html>", etag: '"html-v1"' },
    "/manifest.json": { body: JSON.stringify(DEFAULT_MANIFEST), etag: '"man-v1"' },
    "/assets/style.css": { body: "body{background:#f8f5f8}", etag: '"css-v1"' },
    "/assets/maktab-web.js": { body: "export function boot(){}", etag: '"js-v1"' },
    "/assets/maktab-web_bg.wasm": {
      body: new Uint8Array([0x00, 0x61, 0x73, 0x6d]),
      etag: '"wasm-v1"',
      encoding: "br",
    },
    "/assets/fonts/ui-ar-en.woff2": {
      body: new Uint8Array([0x77, 0x4f, 0x46, 0x32]),
      etag: '"woff2-v1"',
    },
    "/assets/packs/base-doc-pack.br": {
      body: new Uint8Array([0x01, 0x02, 0x03]),
      etag: '"pack-v1"',
    },
  };

  it("serves GET and HEAD for `/` and allowlisted hashed assets with exact MIME, cache, and CSP", async () => {
    let seenCookie: string | null = "unset";
    const env = makeMockEnv(baseStore, (req) => {
      seenCookie = req.headers.get("cookie");
    });

    // Ambient cookies must be dropped before ASSETS lookup.
    const rootRes = await handleRequest(
      new Request(`https://${CANONICAL_HOST}/`, {
        method: "GET",
        headers: { Cookie: "__Host-maktab_session=SENSITIVE_COOKIE" },
      }),
      env,
    );
    assert.equal(rootRes.status, 200);
    assert.equal(seenCookie, null);
    assert.equal(rootRes.headers.get("Content-Type"), "text/html; charset=utf-8");
    assert.equal(rootRes.headers.get("Cache-Control"), "no-cache");
    assert.equal(rootRes.headers.get("ETag"), '"html-v1"');
    assertSecurityHeaders(rootRes);

    // HEAD preserves headers with empty body.
    const headRes = await handleRequest(
      new Request(`https://${CANONICAL_HOST}/assets/maktab-web_bg.wasm`, { method: "HEAD" }),
      env,
    );
    assert.equal(headRes.status, 200);
    assert.equal(headRes.headers.get("Content-Type"), "application/wasm");
    assert.equal(headRes.headers.get("Cache-Control"), "public, max-age=31536000, immutable");
    assert.equal(headRes.headers.get("Content-Encoding"), "br");
    assertSecurityHeaders(headRes);
    assert.equal(await headRes.text(), "");

    // Verify WOFF2, JS module, and opaque pack MIME types.
    const fontRes = await handleRequest(
      new Request(`https://${CANONICAL_HOST}/assets/fonts/ui-ar-en.woff2`),
      env,
    );
    assert.equal(fontRes.status, 200);
    assert.equal(fontRes.headers.get("Content-Type"), "font/woff2");
    assert.equal(fontRes.headers.get("Cache-Control"), "public, max-age=31536000, immutable");
    assertSecurityHeaders(fontRes);

    const packRes = await handleRequest(
      new Request(`https://${CANONICAL_HOST}/assets/packs/base-doc-pack.br`),
      env,
    );
    assert.equal(packRes.status, 200);
    assert.equal(packRes.headers.get("Content-Type"), "application/octet-stream");
    assert.equal(packRes.headers.get("Content-Encoding"), null);
    assertSecurityHeaders(packRes);

    // Conditional revalidation preserves 304 and security headers.
    const notMod = await handleRequest(
      new Request(`https://${CANONICAL_HOST}/`, {
        headers: { "If-None-Match": '"html-v1"' },
      }),
      env,
    );
    assert.equal(notMod.status, 304);
    assert.equal(notMod.headers.get("Cache-Control"), "no-cache");
    assertSecurityHeaders(notMod);
  });

  it("rejects invalid methods without echo or redirect", async () => {
    let fetched = false;
    const env = makeMockEnv(baseStore, () => {
      fetched = true;
    });
    for (const method of ["POST", "PUT", "DELETE", "PATCH", "OPTIONS"]) {
      const res = await handleRequest(
        new Request(`https://${CANONICAL_HOST}/`, { method }),
        env,
      );
      assert.equal(res.status, 405, method);
      assert.equal(res.headers.get("Allow"), "GET, HEAD");
      assert.equal(res.headers.get("Cache-Control"), "no-store");
      assert.equal(res.headers.get("Location"), null);
      assertSecurityHeaders(res);
      assert.equal(fetched, false);
    }
  });

  it("rejects noncanonical hosts, HTTP, credentials, Authorization headers, and query strings", async () => {
    const env = makeMockEnv(baseStore);

    for (const badUrl of [
      "https://evil.example/",
      "https://me.maktab.hamzalabs.dev/",
      "http://maktab.hamzalabs.dev/",
      "https://maktab.hamzalabs.dev:8443/",
    ]) {
      const res = await handleRequest(new Request(badUrl), env);
      assert.equal(res.status, 403, badUrl);
      assert.equal(res.headers.get("Cache-Control"), "no-store");
      assertSecurityHeaders(res);
      const body = await res.text();
      assert.ok(!body.includes("evil.example"));
      assert.ok(!body.includes("me.maktab"));
    }

    // Mismatched Host header rejected.
    const badHostHdr = await handleRequest(
      new Request(`https://${CANONICAL_HOST}/`, {
        headers: { Host: "attacker.example" },
      }),
      env,
    );
    assert.equal(badHostHdr.status, 403);
    assertSecurityHeaders(badHostHdr);

    // Authorization header rejected without echo.
    const authRes = await handleRequest(
      new Request(`https://${CANONICAL_HOST}/`, {
        headers: { Authorization: "Bearer SECRET_TOKEN_123" },
      }),
      env,
    );
    assert.equal(authRes.status, 403);
    assert.equal(authRes.headers.get("Cache-Control"), "no-store");
    assertSecurityHeaders(authRes);
    assert.ok(!(await authRes.text()).includes("SECRET_TOKEN_123"));

    // Query parameters rejected without echoing query data.
    for (const qUrl of [
      `https://${CANONICAL_HOST}/?doc=SECRET_DOC_ID`,
      `https://${CANONICAL_HOST}/?`,
      `https://${CANONICAL_HOST}/assets/style.css?v=1`,
    ]) {
      const res = await handleRequest(new Request(qUrl), env);
      assert.equal(res.status, 400, qUrl);
      assert.equal(res.headers.get("Cache-Control"), "no-store");
      assertSecurityHeaders(res);
      const body = await res.text();
      assert.ok(!body.includes("SECRET_DOC_ID"));
      assert.ok(!body.includes("?"));
    }
  });

  it("rejects traversal, missing WASM, and forbidden regional/auth/share paths without HTML fallback", async () => {
    const env = makeMockEnv(baseStore);

    for (const badPath of [
      "/../secret",
      "/assets/%2e%2e/secret",
      "/assets/%2fsecret",
      "/assets/..%5csecret",
      "//assets/style.css",
      "/s/abc123",
      "/sign/env-999",
      "/auth/callback",
      "/api/v1/session",
      "/assets/missing-engine.wasm",
      "/unknown-route",
    ]) {
      const res = await handleRequest(
        new Request(`https://${CANONICAL_HOST}${badPath}`),
        env,
      );
      assert.ok(res.status === 400 || res.status === 404, `${badPath} -> ${res.status}`);
      assert.equal(res.headers.get("Cache-Control"), "no-store");
      assert.equal(res.headers.get("Content-Type"), "text/plain; charset=utf-8");
      assert.equal(res.headers.get("Location"), null);
      assertSecurityHeaders(res);
      const body = await res.text();
      assert.ok(!body.includes("<html"), "must never return HTML fallback");
      assert.ok(!body.includes("secret"), "must never echo rejected path");
      assert.ok(!body.includes("env-999"), "must never echo rejected path");
    }

    // Missing upstream asset during mixed-release skew returns plain 404 no-store, never HTML.
    const skewedEnv = makeMockEnv({ "/": baseStore["/"] });
    const missingWasm = await handleRequest(
      new Request(`https://${CANONICAL_HOST}/assets/maktab-web_bg.wasm`),
      skewedEnv,
    );
    assert.equal(missingWasm.status, 404);
    assert.equal(missingWasm.headers.get("Content-Type"), "text/plain; charset=utf-8");
    assert.equal(missingWasm.headers.get("Cache-Control"), "no-store");
    assertSecurityHeaders(missingWasm);
    assert.ok(!(await missingWasm.text()).includes("<html"));
  });

  it("wrangler.jsonc binds only ASSETS with run_worker_first and zero R2/KV/D1/auth bindings", () => {
    const raw = readFileSync(new URL("../wrangler.jsonc", import.meta.url), "utf8");
    const cfg = JSON.parse(raw);
    assert.equal(cfg.workers_dev, false);
    assert.equal(cfg.preview_urls, false);
    assert.equal(cfg.observability?.enabled, false);
    assert.equal(cfg.assets?.binding, "ASSETS");
    assert.equal(cfg.assets?.run_worker_first, true);
    assert.equal(cfg.assets?.not_found_handling, "none");
    assert.equal(cfg.r2_buckets, undefined);
    assert.equal(cfg.kv_namespaces, undefined);
    assert.equal(cfg.d1_databases, undefined);
    assert.equal(cfg.vars, undefined);
  });
});
